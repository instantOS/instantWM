use log::debug;
use smithay::desktop::Window;
use smithay::utils::{Logical, Point};
use smithay::wayland::shell::xdg::ToplevelSurface;

use crate::backend::wayland::compositor::WaylandState;
use crate::backend::wayland::compositor::state::WindowIdMarker;
use crate::types::WindowId;

impl WaylandState {
    /// Forget state that only describes the current on-screen presentation.
    ///
    /// Protocol/configure state deliberately survives this operation because
    /// tag visibility is independent from the lifetime of the client surface.
    fn clear_window_presentation_state(&mut self, window: WindowId) {
        self.native.drop_window_animation(window);
        self.native.placed_border.remove(&window);
    }

    /// Forget state whose lifetime is tied to a managed client surface.
    fn clear_window_protocol_state(&mut self, window: WindowId) {
        self.native.geometry_sync.remove(&window);
    }

    pub(crate) fn setup_managed_window(&mut self, surface: ToplevelSurface) -> WindowId {
        let window_id = self.register_toplevel(surface, false);
        self.native.create_foreign_toplevel(window_id);
        window_id
    }

    pub(crate) fn setup_native_systray_menu(
        &mut self,
        surface: ToplevelSurface,
        request: crate::systray::status_notifier::NativeMenuRequest,
    ) -> Result<WindowId, Box<ToplevelSurface>> {
        let Some(monitor) = self
            .wm
            .core
            .state
            .model
            .monitors
            .monitor_at_pointer(request.anchor)
        else {
            return Err(Box::new(surface));
        };
        let (monitor_id, opened_tags, work_rect) =
            (monitor.id(), monitor.selected_tags(), monitor.work_rect());

        let window_id = self.register_toplevel(surface, true);
        let window = self
            .native
            .find_window(window_id)
            .expect("a newly registered toplevel must be indexed")
            .clone();
        let geometry = window.geometry();
        let requested =
            crate::types::Rect::new(0, 0, geometry.size.w.max(1), geometry.size.h.max(1));
        let rect = crate::systray::native_menu_rect(work_rect, requested, request.anchor);
        let location = (
            rect.x.saturating_sub(geometry.loc.x),
            rect.y.saturating_sub(geometry.loc.y),
        );
        self.native
            .space
            .map_element(window.clone(), location, false);
        self.native.space.raise_element(&window, true);

        if let Some(previous) = self.native.runtime.active_systray_menu.replace(
            crate::systray::status_notifier::ActiveNativeMenu {
                win: window_id,
                service: request.service,
                path: request.path,
                monitor_id,
                opened_tags,
                close_requested: false,
            },
        ) && !previous.close_requested
        {
            self.close_window(previous.win);
        }

        self.focus_window(window_id, None);
        self.native.request_visible_window_render(&window);
        self.native.request_render();
        Ok(window_id)
    }

    /// Register a toplevel in compositor space without assigning desktop policy.
    ///
    /// The element is intentionally left unmapped here. Mapping into Smithay
    /// space is a WM visibility decision. The following arrange transaction
    /// maps it at the current logical geometry, assigns its layout target, and
    /// replaces that provisional geometry with the explicit spawn transition
    /// before rendering. Registering it at a hard-coded (0,0) leaks backend
    /// placeholder geometry into that transition.
    fn register_toplevel(&mut self, surface: ToplevelSurface, is_overlay: bool) -> WindowId {
        let window = Window::new_wayland_window(surface);
        let window_id = self.native.alloc_window_id();
        // This is a write, not a lazy cache: `window` was constructed on the line
        // above, so an already-present marker would mean the window carries an id
        // that disagrees with the `window_index` key inserted below.
        let marker_inserted = window
            .user_data()
            .insert_if_missing_threadsafe(|| WindowIdMarker {
                id: window_id,
                is_overlay,
            });
        debug_assert!(
            marker_inserted,
            "fresh Window already carries a WindowIdMarker; its id would diverge from window_index"
        );

        self.native.window_index.insert(window_id, window.clone());
        self.native.geometry_sync.entry(window_id).or_default();

        // Refresh the Window's internal geometry cache.
        window.on_commit();

        window_id
    }

    /// Add a tracked window to Smithay Space, making it visible.
    ///
    /// This is compositor-space visibility only; it does not begin a new
    /// Wayland or XWayland protocol lifecycle.
    pub fn map_window_in_space(&mut self, window: WindowId) {
        // Get the location from the space if the element is already mapped,
        // otherwise use the client's stored geometry to avoid animating from (0,0)
        let is_already_mapped = self
            .native
            .find_window(window)
            .is_some_and(|w| self.native.space.elements().any(|e| e == w));

        // If the window is already mapped, calling `map_element` will unnecessarily
        // pull it to the top of the stack and disrupt the Z-order.
        if is_already_mapped {
            debug!("map_window_in_space({window:?}): no-op, already mapped");
            return;
        }

        if let Some(element) = self.native.window_index.get(&window).cloned() {
            let is_mapped = self.native.space.elements().any(|w| w == &element);
            if !is_mapped {
                let Some((loc, border_width)): Option<(Point<i32, Logical>, i32)> =
                    self.wm.core.state.model.client(window).map(|c| {
                        (
                            Point::from((c.geo.x + c.border_width, c.geo.y + c.border_width)),
                            c.border_width,
                        )
                    })
                else {
                    return;
                };
                self.native.placed_border.insert(window, border_width);
                self.native.drop_window_animation(window);
                self.native.space.map_element(element.clone(), loc, false);
                self.native.request_visible_window_render(&element);

                // If this window was the pending focus target (selected by the
                // focus path before arrange/show_hide ran), re-apply keyboard
                // focus now that the window is actually in the space and
                // reachable by focus_window.
                if self.wm.core.state.model.selected_win() == Some(window) {
                    self.focus_window(window, None);
                }
            }
        }
    }

    /// Remove a tracked window from Smithay Space, hiding it.
    ///
    /// This is compositor-space visibility only; it does not withdraw or
    /// unmanage the underlying Wayland/XWayland surface. Clears Smithay seat
    /// focus if this window holds it, but does **not** touch `mon.sel`. The WM
    /// layer will reconcile focus after the show/hide pass.
    pub fn unmap_window_from_space(&mut self, window: WindowId) {
        let Some(element) = self.native.window_index.get(&window).cloned() else {
            debug!("unmap_window_from_space({window:?}): no-op, window not found");
            return;
        };
        // Hiding removes the animation timer, not the client's protocol
        // lifecycle. Finish its current pending intent without remapping it.
        if let Some(target) = self
            .wm
            .core
            .state
            .model
            .client(window)
            .map(|client| client.geo)
        {
            self.native
                .dispatch_window_resize(&self.wm.core.state, window, &element, target);
        }
        let is_mapped = self.native.space.elements().any(|w| w == &element);
        if !is_mapped {
            self.clear_window_presentation_state(window);
            debug!("unmap_window_from_space({window:?}): no-op, already unmapped");
            return;
        }

        // Invalidate its old outputs before removing the geometry from Space.
        self.native.request_visible_window_render(&element);
        self.native.space.unmap_elem(&element);
        self.clear_window_presentation_state(window);

        // Hiding a tag is presentation-only. Keep the latest configured size
        // and outstanding protocol transactions alive: the client may commit
        // in response to a configure after it has left Space, and remapping
        // must be able to present that retained buffer without forcing another
        // resize/configure round trip. Full protocol cleanup belongs exclusively
        // to `remove_window_tracking`.
        self.clear_seat_focus_if_focused(window);
        self.native.request_space_sync();
    }

    /// Remove all tracking for a window.
    ///
    /// Clears seat focus if this window holds it, but does **not** touch
    /// `mon.sel`. The caller is responsible for WM focus reconciliation.
    pub(crate) fn remove_window_tracking(&mut self, window: WindowId) {
        self.clear_active_systray_menu(window);
        if let Some(element) = self.native.window_index.get(&window).cloned()
            && self
                .native
                .space
                .elements()
                .any(|mapped| mapped == &element)
        {
            // Invalidate its old outputs before removing the geometry from Space.
            self.native.request_visible_window_render(&element);
            self.native.space.unmap_elem(&element);
        }
        self.native.window_index.remove(&window);
        self.native.native_size_hints.remove(&window);
        if self.native.active_resize == Some(window) {
            self.native.active_resize = None;
        }
        self.clear_window_presentation_state(window);
        self.clear_window_protocol_state(window);
        // `remove_window_tracking` runs from resource destructors during client
        // teardown. Send the keyboard leave only after protocol dispatch has
        // finished; at that point a dead client's resources are gone and the
        // event is discarded instead of targeting a detached client.
        self.native.push_command(
            crate::backend::wayland::commands::WmCommand::ClearSeatFocusIfFocused(window),
        );
        self.native.close_foreign_toplevel(window);
        self.native
            .push_command(crate::backend::wayland::commands::WmCommand::RequestSpaceSync);
    }

    /// Close a window.
    pub fn close_window(&mut self, window: WindowId) -> bool {
        let Some(element) = self.native.find_window(window).cloned() else {
            return false;
        };
        if let Some(x11) = element.x11_surface() {
            let _ = x11.close();
            return true;
        }
        if let Some(toplevel) = element.toplevel() {
            toplevel.send_close();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use smithay::utils::Serial;

    use crate::types::WindowId;

    #[test]
    fn presentation_hide_preserves_protocol_transactions() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        let win = WindowId(42);
        let configured = (1280, 720);
        let serial = Serial::from(17);

        state.native.geometry_sync.entry(win).or_default().sent(
            crate::types::Size::new(configured.0, configured.1),
            Some(serial),
        );
        state
            .native
            .geometry_sync
            .get_mut(&win)
            .unwrap()
            .schedule(crate::types::Size::new(640, 360));
        let transaction = state.native.geometry_sync.get(&win).unwrap().clone();
        state.native.placed_border.insert(win, 2);

        state.clear_window_presentation_state(win);

        assert_eq!(state.native.geometry_sync.get(&win), Some(&transaction));
        assert!(!state.native.placed_border.contains_key(&win));
    }

    #[test]
    fn protocol_state_is_cleared_only_at_end_of_lifecycle() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        let win = WindowId(42);

        state
            .native
            .geometry_sync
            .entry(win)
            .or_default()
            .sent(crate::types::Size::new(1280, 720), Some(Serial::from(17)));
        state.clear_window_protocol_state(win);

        assert!(!state.native.geometry_sync.contains_key(&win));
        assert!(!state.native.native_commit_may_update_model(
            win,
            crate::types::Size::new(1280, 720),
            Some(Serial::from(17)),
            true
        ));
        assert!(!state.native.geometry_sync.contains_key(&win));
    }
}
