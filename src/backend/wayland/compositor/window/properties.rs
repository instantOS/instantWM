use crate::backend::wayland::compositor::WaylandNativeState;
use smithay::desktop::{PopupKind, Window};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as ToplevelState;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{get_parent, get_role};
use smithay::wayland::input_method::INPUT_POPUP_SURFACE_ROLE;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::{ToplevelSurface, XDG_POPUP_ROLE};

use crate::backend::wayland::compositor::WaylandState;
use crate::backend::wayland::compositor::state::WindowIdMarker;
use crate::types::WindowId;

impl WaylandNativeState {
    /// Get the title of a window.
    ///
    /// For XWayland (X11) surfaces the title comes from the X11 property;
    /// for native Wayland toplevels it comes from `xdg_toplevel::set_title`.
    pub fn window_title(&self, window: WindowId) -> Option<String> {
        let element = self.window_index.get(&window)?;

        if let Some(x11) = element.x11_surface() {
            return Some(x11.title());
        }

        let wl_surface = element.wl_surface()?;
        smithay::wayland::compositor::with_states(&wl_surface, |states| {
            states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()?
                .lock()
                .ok()?
                .title
                .clone()
        })
    }

    /// Get the app_id (desktop file ID) of a window.
    pub fn window_app_id(&self, window: WindowId) -> Option<String> {
        let element = self.window_index.get(&window)?;

        if let Some(x11) = element.x11_surface() {
            let wm_class = x11.class();
            return Some(wm_class);
        }

        let wl_surface = element.wl_surface()?;
        smithay::wayland::compositor::with_states(&wl_surface, |states| {
            states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()?
                .lock()
                .ok()?
                .app_id
                .clone()
        })
    }

    /// Return the protocol/surface family that owns this window.
    pub(crate) fn window_protocol(&self, window: WindowId) -> crate::backend::WindowProtocol {
        let Some(element) = self.window_index.get(&window) else {
            return crate::backend::WindowProtocol::Unknown;
        };

        if element.x11_surface().is_some() {
            crate::backend::WindowProtocol::XWayland
        } else if element.wl_surface().is_some() {
            crate::backend::WindowProtocol::Wayland
        } else {
            crate::backend::WindowProtocol::Unknown
        }
    }

    /// Create a foreign toplevel handle for a window.
    pub(crate) fn create_foreign_toplevel(&mut self, window: WindowId) {
        let title = self.window_title(window).unwrap_or_default();
        let app_id = self.window_app_id(window).unwrap_or_default();
        let handle = self
            .foreign_toplevel_list_state
            .new_toplevel::<WaylandState>(title, app_id);
        self.foreign_toplevel_handles.insert(window, handle);
    }

    /// Update the foreign toplevel handle for a window (title/app_id changed).
    pub fn update_foreign_toplevel(&mut self, window: WindowId) {
        let Some(handle) = self.foreign_toplevel_handles.get(&window) else {
            return;
        };
        if let Some(title) = self.window_title(window) {
            handle.send_title(&title);
        }
        if let Some(app_id) = self.window_app_id(window) {
            handle.send_app_id(&app_id);
        }
        handle.send_done();
    }

    /// Close the foreign toplevel handle for a window.
    pub(crate) fn close_foreign_toplevel(&mut self, window: WindowId) {
        if let Some(handle) = self.foreign_toplevel_handles.remove(&window) {
            self.foreign_toplevel_list_state.remove_toplevel(&handle);
        }
        self.foreign_toplevel_management_state
            .remove_toplevel::<WaylandState>(window);
    }

    /// Compute the protocol-visible presentation of a managed window for
    /// wlr-foreign-toplevel-management. `None` while the window is not yet in
    /// the managed model (freshly registered surface awaiting its map work).
    pub(crate) fn foreign_toplevel_snapshot(
        &self,
        core_view: &crate::core_state::CoreState,
        window: WindowId,
    ) -> Option<crate::backend::wayland::compositor::protocols::foreign_toplevel::ToplevelSnapshot>
    {
        use crate::backend::wayland::compositor::protocols::foreign_toplevel::ToplevelSnapshot;

        let core = core_view;
        let client = core.model.client(window)?;
        Some(ToplevelSnapshot {
            title: self.window_title(window).unwrap_or_default(),
            app_id: self.window_app_id(window).unwrap_or_default(),
            activated: core.model.selected_win() == Some(window),
            minimized: client.is_minimized(),
            maximized: client.mode().is_maximized(),
            fullscreen: client.mode().is_true_fullscreen(),
            parent: client.transient_for,
            outputs: self
                .find_window(window)
                .map(|element| self.outputs_for_window_geometry(element))
                .unwrap_or_default(),
        })
    }

    /// Push the current presentation of one window to managing clients
    /// (advertises it on first sight; diffs afterwards). Cheap when nothing
    /// changed.
    pub fn refresh_foreign_toplevel(
        &mut self,
        core_view: &crate::core_state::CoreState,
        window: WindowId,
    ) {
        if !self.foreign_toplevel_handles.contains_key(&window) {
            return;
        }
        if let Some(snapshot) = self.foreign_toplevel_snapshot(core_view, window) {
            self.foreign_toplevel_management_state
                .sync_toplevel::<WaylandState>(window, &snapshot);
        }
    }

    /// Refresh every managed window's advertised presentation.
    pub fn refresh_all_foreign_toplevels(&mut self, core_view: &crate::core_state::CoreState) {
        let windows: Vec<WindowId> = self.foreign_toplevel_handles.keys().copied().collect();
        for window in windows {
            self.refresh_foreign_toplevel(core_view, window);
        }
    }

    /// Reconcile the protocol's activated projection after a complete core
    /// runtime tick.
    pub fn reconcile_foreign_toplevel_selection(
        &mut self,
        core_view: &crate::core_state::CoreState,
        transition: Option<crate::client::focus::SelectionTransition>,
    ) {
        let selected = core_view.model.selected_win();
        debug_assert!(
            transition.is_none_or(|change| change.current == selected),
            "core selection changed outside the focus transaction boundary"
        );
        let advertised = self
            .foreign_toplevel_management_state
            .advertised_selection();
        if selected == advertised {
            return;
        }

        // The core transition is the normal source of dirty windows. The
        // protocol checkpoint remains a correctness boundary when a manager
        // binds late or lifecycle teardown has already removed a model node.
        let transitioned_from = transition.and_then(|change| change.previous);
        let mut previous_windows = Vec::with_capacity(2);
        for candidate in [transitioned_from, advertised].into_iter().flatten() {
            if Some(candidate) != selected && !previous_windows.contains(&candidate) {
                previous_windows.push(candidate);
            }
        }
        for previous in previous_windows {
            self.refresh_foreign_toplevel(core_view, previous);
        }
        if let Some(selected) = selected {
            self.refresh_foreign_toplevel(core_view, selected);
        }
        self.foreign_toplevel_management_state
            .set_advertised_selection(selected);
    }

    /// Get properties for rule matching.
    pub fn window_properties(&self, window: WindowId) -> crate::client::WindowProperties {
        crate::client::WindowProperties {
            class: self.window_app_id(window).unwrap_or_default(),
            instance: String::new(), // Wayland doesn't really have instance vs class
            title: self.window_title(window).unwrap_or_default(),
            size_hints: self.native_size_hints(window),
        }
    }

    fn native_size_hints(&self, window: WindowId) -> Option<crate::types::SizeHints> {
        let element = self.window_index.get(&window)?;
        if element.x11_surface().is_some() {
            return None;
        }
        let surface = element.wl_surface()?;
        smithay::wayland::compositor::with_states(&surface, |states| {
            use smithay::wayland::shell::xdg::SurfaceCachedState;
            let mut guard = states.cached_state.get::<SurfaceCachedState>();
            let current = *guard.current();
            Some(crate::types::SizeHints {
                min_width: current.min_size.w.max(0),
                min_height: current.min_size.h.max(0),
                max_width: current.max_size.w.max(0),
                max_height: current.max_size.h.max(0),
                ..Default::default()
            })
        })
    }

    pub(crate) fn native_size_hints_changed(&mut self, window: WindowId) -> bool {
        let Some(current) = self.native_size_hints(window) else {
            return false;
        };
        self.native_size_hints.insert(window, current) != Some(current)
    }

    /// Get the window ID for a toplevel surface.
    pub(crate) fn window_id_for_toplevel(&self, surface: &ToplevelSurface) -> Option<WindowId> {
        let wl_surface = surface.wl_surface();
        self.window_index
            .values()
            .find(|w| w.wl_surface().as_deref() == Some(wl_surface))
            .and_then(|w| w.user_data().get::<WindowIdMarker>().map(|m| m.id))
    }

    /// Get the window ID for an X11 surface.
    pub(crate) fn window_id_for_x11_surface(
        &self,
        surface: &smithay::xwayland::X11Surface,
    ) -> Option<WindowId> {
        self.window_index
            .values()
            .find(|w| w.x11_surface().is_some_and(|x11| x11 == surface))
            .and_then(|w| w.user_data().get::<WindowIdMarker>().map(|m| m.id))
    }

    pub(crate) fn window_id_for_x11_window(&self, window: u32) -> Option<WindowId> {
        self.window_index
            .values()
            .find(|w| w.x11_surface().is_some_and(|x11| x11.window_id() == window))
            .and_then(|w| w.user_data().get::<WindowIdMarker>().map(|m| m.id))
    }

    /// Resolve the root surface of the tree that owns `surface`.
    ///
    /// `Window::with_surfaces` defines window ownership as the toplevel's
    /// subsurface tree plus every popup tree tracked by `PopupManager`. Walking
    /// the same relationships in reverse therefore identifies the window's
    /// root surface without visiting unrelated windows.
    ///
    /// Popups are deliberately not part of Smithay's compositor parent tree, so
    /// they have to be unwrapped through `PopupManager` instead of
    /// `compositor::get_parent`.
    fn surface_root(&self, surface: &WlSurface) -> Option<WlSurface> {
        let mut current = surface.clone();

        loop {
            if let Some(parent) = get_parent(&current) {
                current = parent;
                continue;
            }

            let role = get_role(&current);
            if role == Some(XDG_POPUP_ROLE) || role == Some(INPUT_POPUP_SURFACE_ROLE) {
                current = match self.popups.find_popup(&current)? {
                    PopupKind::Xdg(popup) => popup.get_parent_surface()?,
                    PopupKind::InputMethod(popup) => popup.get_parent()?.surface.clone(),
                };
                continue;
            }

            return Some(current);
        }
    }

    /// Get the window ID for a surface.
    pub(crate) fn window_id_for_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        // A window owns a surface exactly when the surface's root is the
        // window's root. Resolving the root first keeps the remaining lookup a
        // direct comparison instead of a tree walk per window.
        let root = self.surface_root(surface)?;

        self.window_index.iter().find_map(|(win, window)| {
            (window.wl_surface().as_deref() == Some(&root)).then_some(*win)
        })
    }

    /// Send a configure event to a toplevel surface with the specified size.
    /// This is a helper to avoid repeating the same configure pattern.
    ///
    /// Returns the serial of the configure that was actually sent. Every
    /// size-bearing configure is registered here as the window's latest
    /// outstanding request, so commits acknowledging an older serial are
    /// always classified against it.
    pub(crate) fn send_toplevel_configure(
        &mut self,
        core_view: &crate::core_state::CoreState,
        window: &Window,
        size: Option<smithay::utils::Size<i32, smithay::utils::Logical>>,
    ) -> Option<smithay::utils::Serial> {
        let presentation = window
            .user_data()
            .get::<WindowIdMarker>()
            .and_then(|marker| protocol_presentation(&core_view.model, marker.id));
        self.send_toplevel_configure_with_presentation(window, size, presentation)
    }

    /// Send a configure using an explicit core presentation view.
    ///
    /// Shared actions already borrow the WM; native projection consumes their
    /// view instead of trying to borrow the WM owner again.
    ///
    /// `presentation: None` means the caller has no presentation update (for
    /// example an activation-only change) and the current protocol state is
    /// preserved. Compositor-owned states are only set when the same
    /// configure carries a positive size, as required by xdg-shell. Tiled
    /// windows are additionally advertised maximized (the tile/float switch)
    /// together with all four `tiled_*` edge states; floating windows get
    /// neither `maximized` nor `tiled_*` unless literally maximized.
    pub(crate) fn send_toplevel_configure_with_presentation(
        &mut self,
        window: &Window,
        size: Option<smithay::utils::Size<i32, smithay::utils::Logical>>,
        presentation: Option<(bool, bool, bool)>,
    ) -> Option<smithay::utils::Serial> {
        let toplevel = window.toplevel()?;
        let is_resizing = window
            .user_data()
            .get::<WindowIdMarker>()
            .is_some_and(|marker| self.active_resize == Some(marker.id));
        toplevel.with_pending_state(|state| {
            if let Some(size) = size {
                state.size = Some(size);
            }
            // A compositor-owned presentation (maximized/fullscreen) means the
            // compositor also owns the size. Advertising it without one makes
            // the client treat its bounds as empty: Chromium asserts in
            // xdg_surface.set_window_geometry and SIGTRAPs, and other clients
            // may commit zero-sized buffers. Keep the state pending until a
            // real size can accompany it. Smithay initializes the pending
            // size from the last sent/acked state, so a state-only configure
            // after a sized one still carries the size the client will see.
            let has_size = pending_size_is_usable(state.size);
            if is_resizing {
                state.states.set(ToplevelState::Resizing);
            } else {
                state.states.unset(ToplevelState::Resizing);
            }
            // `None` means the caller only has an activation update and the
            // current protocol presentation must be preserved. Resolving it as
            // "not maximized/fullscreen" would flap every tiled window through
            // a normal-state configure whenever focus moves.
            if let Some((is_fullscreen, is_maximized, is_tiled)) = presentation {
                if is_fullscreen && has_size {
                    state.states.set(ToplevelState::Fullscreen);
                } else {
                    state.states.unset(ToplevelState::Fullscreen);
                }
                if is_maximized && has_size {
                    state.states.set(ToplevelState::Maximized);
                } else {
                    state.states.unset(ToplevelState::Maximized);
                }
                // Advertise all four tiled edges for every tiled window,
                // regardless of gaps or actual adjacency (Hyprland does the
                // same for every window). This is CSD suppression, not a
                // geometry claim: instantWM draws its own borders and no
                // shadows, and decorations/shadows outside the window
                // geometry would overlap neighbouring tiles. Unlike
                // maximized/fullscreen they carry no size requirement, so a
                // tiled window may legally receive them on a state-only
                // configure. GTK ignores tiled_*; maximized above is what
                // it conforms to.
                for edge in [
                    ToplevelState::TiledLeft,
                    ToplevelState::TiledRight,
                    ToplevelState::TiledTop,
                    ToplevelState::TiledBottom,
                ] {
                    if is_tiled {
                        state.states.set(edge);
                    } else {
                        state.states.unset(edge);
                    }
                }
            }
        });
        // Explicit geometry dispatch always needs a correlation serial,
        // even if Smithay's pending state happens to have the same size.
        // State-only configures retain their normal de-duplication.
        let serial = if size.is_some() {
            Some(toplevel.send_configure())
        } else {
            toplevel.send_pending_configure()
        };
        if let (Some(serial), Some(size), Some(marker)) =
            (serial, size, window.user_data().get::<WindowIdMarker>())
        {
            self.geometry_sync
                .entry(marker.id)
                .or_default()
                .sent(crate::types::Size::new(size.w, size.h), Some(serial));
        }
        serial
    }

    /// Re-project the authoritative WM presentation to the surface protocol.
    ///
    /// This is needed for state-only transitions whose resulting geometry may
    /// equal the previous geometry. Relying on a resize to incidentally send a
    /// configure would otherwise allow the protocol and model to drift.
    pub(crate) fn sync_window_presentation(
        &mut self,
        core_view: &crate::core_state::CoreState,
        win: WindowId,
    ) {
        let Some(window) = self.find_window(win).cloned() else {
            return;
        };
        let Some(presentation @ (is_fullscreen, maximized, _)) =
            protocol_presentation(&core_view.model, win)
        else {
            return;
        };

        if let Some(surface) = window.x11_surface() {
            let _ = surface.set_maximized(maximized);
            let _ = surface.set_fullscreen(is_fullscreen);
        } else {
            self.send_toplevel_configure_with_presentation(&window, None, Some(presentation));
        }
    }
}

/// Whether a pending xdg-toplevel size is a real size a client can use,
/// rather than the `(0, 0)` "no suggestion" placeholder. Compositor-owned
/// states (maximized/fullscreen) must only be advertised together with a
/// usable size; see `send_toplevel_configure_with_presentation`.
pub(crate) fn pending_size_is_usable(
    size: Option<smithay::utils::Size<i32, smithay::utils::Logical>>,
) -> bool {
    size.is_some_and(|size| size.w > 0 && size.h > 0)
}

/// Protocol-visible `(fullscreen, maximized, tiled)` flags of a managed
/// window.
///
/// `None` means the window is not (or no longer) managed.
pub(crate) fn protocol_presentation(
    model: &crate::model::WmModel,
    win: WindowId,
) -> Option<(bool, bool, bool)> {
    model.client_view(win).map(|view| {
        (
            view.client.mode().is_fullscreen(),
            crate::client::mode::protocol_maximized(view.monitor, view.client),
            crate::client::mode::protocol_tiled(view.monitor, view.client),
        )
    })
}

#[cfg(test)]
mod tests {

    use crate::test_support::{add_client, push_monitor};
    use crate::types::{Client, WindowId};

    #[test]
    fn foreign_toplevel_selection_reconciles_across_tick_boundaries() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();

        let first = WindowId(1);
        let second = WindowId(2);
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        state.wm.core.state.model.monitors.set_selected(monitor_id);
        for win in [first, second] {
            add_client(
                &mut state.wm.core.state.model,
                monitor_id,
                Client {
                    win,
                    ..Client::default()
                },
            );
        }
        state
            .wm
            .core
            .state
            .model
            .monitor_mut(monitor_id)
            .unwrap()
            .set_selected(Some(first));

        state
            .native
            .reconcile_foreign_toplevel_selection(&state.wm.core.state, None);
        assert_eq!(
            state
                .native
                .foreign_toplevel_management_state
                .advertised_selection(),
            Some(first)
        );

        // This mutation represents a direct keyboard/IPC focus action between
        // compositor queue drains. The next synchronization must still know
        // which previously advertised window needs deactivation.
        state
            .wm
            .core
            .state
            .model
            .monitor_mut(monitor_id)
            .unwrap()
            .set_selected(Some(second));
        let transition = crate::client::focus::SelectionTransition {
            previous: Some(first),
            current: Some(second),
        };
        state
            .native
            .reconcile_foreign_toplevel_selection(&state.wm.core.state, Some(transition));
        assert_eq!(
            state
                .native
                .foreign_toplevel_management_state
                .advertised_selection(),
            Some(second)
        );
    }
}
