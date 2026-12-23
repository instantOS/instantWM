use smithay::{
    utils::SERIAL_COUNTER,
    wayland::selection::SelectionTarget,
    xwayland::{X11Surface, XwmHandler, xwm::WmWindowProperty},
};
use std::os::unix::io::OwnedFd;

use crate::types::{ResizeDirection, WindowId};

use super::{
    focus::KeyboardFocusTarget,
    state::{WaylandState, WindowIdMarker},
    window::{WindowType, is_unmanaged_x11_overlay},
};

/// Focus an overlay window if it's a launcher (dmenu, instantmenu).
///
/// This gives launchers immediate keyboard focus so they can receive
/// input right away.
pub(super) fn focus_overlay_if_launcher(
    state: &mut WaylandState,
    element: &smithay::desktop::Window,
) {
    let typ = state.native.classify_window(element);
    if typ != WindowType::Launcher && typ != WindowType::Unmanaged {
        return;
    }

    let serial = SERIAL_COUNTER.next_serial();
    // Session-lock aware: while locked this re-anchors to the lock surface
    // instead of the launcher.
    state.set_keyboard_focus(Some(KeyboardFocusTarget::Window(element.clone())), serial);
}

/// Map a Smithay XWayland resize edge to a [`ResizeDirection`].
pub(super) fn xwayland_resize_edge_to_direction(
    edge: smithay::xwayland::xwm::ResizeEdge,
) -> ResizeDirection {
    use smithay::xwayland::xwm::ResizeEdge as E;
    match edge {
        E::Top => ResizeDirection::Top,
        E::Bottom => ResizeDirection::Bottom,
        E::Left => ResizeDirection::Left,
        E::Right => ResizeDirection::Right,
        E::TopLeft => ResizeDirection::TopLeft,
        E::TopRight => ResizeDirection::TopRight,
        E::BottomLeft => ResizeDirection::BottomLeft,
        E::BottomRight => ResizeDirection::BottomRight,
    }
}

/// Map an `xdg_toplevel` resize edge to a [`ResizeDirection`].
///
/// Returns `None` for `xdg_toplevel::ResizeEdge::None` or any unknown
/// future variant.
pub(super) fn xdg_resize_edge_to_direction(
    edge: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
) -> Option<ResizeDirection> {
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge as E;
    Some(match edge {
        E::Top => ResizeDirection::Top,
        E::Bottom => ResizeDirection::Bottom,
        E::Left => ResizeDirection::Left,
        E::Right => ResizeDirection::Right,
        E::TopLeft => ResizeDirection::TopLeft,
        E::TopRight => ResizeDirection::TopRight,
        E::BottomLeft => ResizeDirection::BottomLeft,
        E::BottomRight => ResizeDirection::BottomRight,
        _ => return None,
    })
}

/// Begin an interactive move drag triggered by a client request
/// (`_NET_WM_MOVERESIZE` move on X11, `xdg_toplevel.move` on Wayland).
///
/// The drag is started in the same "pre-threshold" state as a title bar
/// click: `active = true`, `dragging = false`. The next pointer motion
/// event will exceed the threshold and promote it to an actual drag via
/// the existing title-drag motion handler.
pub(super) fn begin_app_move_drag(state: &mut WaylandState, win: WindowId) {
    state.request_window_focus(win);
    state
        .native
        .push_command(super::super::commands::WmCommand::BeginMove(win));
}

/// Begin an interactive resize drag triggered by a client request
/// (`_NET_WM_MOVERESIZE` resize on X11, `xdg_toplevel.resize` on Wayland).
///
/// Unlike app-initiated move, the user is already actively grabbing a
/// resize handle, so this skips the click-vs-drag threshold and engages
/// the resize immediately (`dragging = true`). The unified
/// [`crate::mouse::drag::apply_active_drag_motion`]
/// handler then drives the resize from subsequent pointer motion events.
pub(super) fn begin_app_resize_drag(state: &mut WaylandState, win: WindowId, dir: ResizeDirection) {
    state.request_window_focus(win);
    state
        .native
        .push_command(super::super::commands::WmCommand::BeginResize { win, dir });
}

/// Trigger a pointer focus update to ensure hover state is correct.
pub(super) fn trigger_pointer_focus_update(state: &mut WaylandState) {
    state
        .native
        .push_command(super::super::commands::WmCommand::PointerMotion(
            super::super::commands::PointerMotionCommand::Refresh {
                time: smithay::backend::input::InputTime::now(),
            },
        ));
}

fn sync_surface_metadata(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    surface: &X11Surface,
) {
    let properties = crate::backend::x11::policy::window_properties_from_x11_surface(surface);
    state
        .native
        .push_command(super::super::commands::WmCommand::UpdateProperties { win, properties });
    state.native.update_foreign_toplevel(win);
}

fn apply_surface_policy(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    surface: &X11Surface,
) {
    state
        .native
        .push_command(super::super::commands::WmCommand::UpdateXWaylandPolicy {
            win,
            update: crate::backend::x11::policy::XWaylandPolicyUpdate {
                hints: surface.hints(),
                size_hints: surface.size_hints(),
                is_fullscreen: surface.is_fullscreen(),
                is_maximized: surface.is_maximized(),
                is_hidden: surface.is_hidden(),
                is_above: surface.is_above(),
            },
        });
}

impl XwmHandler for WaylandState {
    fn xwm_state(&mut self, _xwm: smithay::xwayland::xwm::XwmId) -> &mut smithay::xwayland::X11Wm {
        self.native
            .xwm
            .as_mut()
            .expect("XWayland is not initialized")
    }

    fn new_window(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        _window: smithay::xwayland::X11Surface,
    ) {
    }

    fn new_override_redirect_window(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        _window: smithay::xwayland::X11Surface,
    ) {
    }

    fn map_window_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let _ = window.set_mapped(true);
        // `geometry()` is surface-local in current Smithay and therefore has
        // a `(0, 0)` location. `last_configure()` retains the X11 root
        // coordinates requested by clients such as centered dmenu forks.
        let geo = window.last_configure();

        if is_unmanaged_x11_overlay(&window) {
            let window_id = window.window_id();
            let existing = self
                .native
                .space
                .elements()
                .find(|w| {
                    w.x11_surface()
                        .is_some_and(|x11| x11.window_id() == window_id)
                })
                .cloned();
            if let Some(existing) = existing {
                self.native.request_visible_window_render(&existing);
                self.native
                    .space
                    .map_element(existing.clone(), geo.loc, false);
                self.native.space.raise_element(&existing, false);
                focus_overlay_if_launcher(self, &existing);
                trigger_pointer_focus_update(self);
                self.native.request_visible_window_render(&existing);
            } else {
                let element = smithay::desktop::Window::new_x11_window(window);
                self.native
                    .space
                    .map_element(element.clone(), geo.loc, false);
                self.native.space.raise_element(&element, false);
                focus_overlay_if_launcher(self, &element);
                trigger_pointer_focus_update(self);
                self.native.request_visible_window_render(&element);
            }
            return;
        }

        let parent = window
            .is_transient_for()
            .and_then(|w| self.native.window_id_for_x11_window(w));

        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            sync_surface_metadata(self, win, &window);
            apply_surface_policy(self, win, &window);
            self.native
                .push_command(super::super::commands::WmCommand::SetModal {
                    win,
                    modal: window.is_modal(),
                });
            let _wm_view = &self.wm;
            self.map_window_in_space(win);
            self.request_window_focus(win);
            return;
        }

        let element = smithay::desktop::Window::new_x11_window(window.clone());
        let win = self.native.alloc_window_id();
        let is_overlay = is_unmanaged_x11_overlay(&window);
        // This is a write, not a lazy cache: `element` was constructed on the line
        // above, so an already-present marker would mean the window carries an id
        // that disagrees with the `window_index` key inserted below.
        let marker_inserted = element
            .user_data()
            .insert_if_missing_threadsafe(|| WindowIdMarker {
                id: win,
                is_overlay,
            });
        debug_assert!(
            marker_inserted,
            "fresh X11 Window already carries a WindowIdMarker; its id would diverge from window_index"
        );

        self.native
            .space
            .map_element(element.clone(), geo.loc, false);
        self.native.window_index.insert(win, element);

        let properties = self.native.window_properties(win);
        let initial_geo = Some(crate::types::Rect {
            x: geo.loc.x,
            y: geo.loc.y,
            w: geo.size.w.max(1),
            h: geo.size.h.max(1),
        });
        let initial_position_is_explicit = window
            .size_hints()
            .is_some_and(|hints| hints.position.is_some());

        self.native
            .push_command(super::super::commands::WmCommand::MapWindow(
                super::super::commands::MapWindowParams {
                    win,
                    properties,
                    initial_geo,
                    initial_position_is_explicit,
                    launch_pid: window.pid(),
                    launch_startup_id: window.startup_id(),
                    x11_hints: window.hints(),
                    x11_size_hints: window.size_hints(),
                    parent,
                    is_modal: window.is_modal(),
                },
            ));

        self.native.create_foreign_toplevel(win);
        self.request_window_focus(win);
    }

    fn mapped_override_redirect_window(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let geo = window.last_configure();
        let element = smithay::desktop::Window::new_x11_window(window);
        self.native
            .space
            .map_element(element.clone(), geo.loc, false);
        self.native.space.raise_element(&element, false);
        focus_overlay_if_launcher(self, &element);
        trigger_pointer_focus_update(self);
        self.native.request_visible_window_render(&element);
    }

    fn unmapped_window(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let window_id = window.window_id();
        let was_focused = self.is_x11_surface_focused(window_id);

        // Clear seat focus from the dying surface *before* unmapping so
        // the Smithay seat never holds a dead target.
        if was_focused {
            self.clear_seat_focus();
        }

        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            // A managed X11 window unmapping itself is a withdrawal from WM
            // management, not one of instantWM's visibility-only Space
            // unmaps. Remove backend tracking now and let the normal
            // backend-neutral unmanage path reconcile model, focus, layout,
            // bar state, and decorations.
            self.remove_window_tracking(win);
            self.native
                .push_command(super::super::commands::WmCommand::UnmanageWindow(win));
        } else {
            let element = self
                .native
                .space
                .elements()
                .find(|w| {
                    w.x11_surface()
                        .is_some_and(|x11| x11.window_id() == window_id)
                })
                .cloned();
            if let Some(element) = element {
                self.native.request_visible_window_render(&element);
                self.native.space.unmap_elem(&element);
            }
        }
        trigger_pointer_focus_update(self);
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }

        if was_focused {
            self.restore_focus_after_overlay();
        }
    }

    fn destroyed_window(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let window_id = window.window_id();
        let is_overlay = self.native.window_id_for_x11_surface(&window).is_none();
        let was_focused = self.is_x11_surface_focused(window_id);

        // Clear seat focus from the dying surface *before* cleanup.
        if was_focused {
            self.clear_seat_focus();
        }

        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            self.remove_window_tracking(win);
            self.native
                .push_command(super::super::commands::WmCommand::UnmanageWindow(win));
        } else if is_overlay {
            let element = self
                .native
                .space
                .elements()
                .find(|w| {
                    w.x11_surface()
                        .is_some_and(|x11| x11.window_id() == window_id)
                })
                .cloned();
            if let Some(element) = element {
                self.native.request_visible_window_render(&element);
                self.native.space.unmap_elem(&element);
            }
        }
        trigger_pointer_focus_update(self);

        // Recover mon.sel if it was cleared by detach_z_order, then
        // re-apply seat focus.
        self.restore_focus_after_overlay();
    }

    fn configure_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<smithay::xwayland::xwm::Reorder>,
    ) {
        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            self.native
                .push_command(super::super::commands::WmCommand::ConfigureXWaylandWindow {
                    win,
                    x,
                    y,
                    width: w,
                    height: h,
                });
            return;
        }
        let mut geo = window.last_configure();
        if let Some(x) = x {
            geo.loc.x = x;
        }
        if let Some(y) = y {
            geo.loc.y = y;
        }
        if let Some(w) = w {
            geo.size.w = w as i32;
        }
        if let Some(h) = h {
            geo.size.h = h as i32;
        }
        let _ = window.configure(Some(geo));
    }

    fn configure_notify(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        geometry: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
        _above: Option<smithay::xwayland::xwm::X11Window>,
    ) {
        // A managed window's ConfigureNotify can answer an older WM request.
        // Its position and logical size remain owned by the WM model.
        if self.native.window_id_for_x11_surface(&window).is_some() {
            return;
        }

        let window_id = window.window_id();
        let element = self
            .native
            .space
            .elements()
            .find(|w| {
                w.x11_surface()
                    .is_some_and(|x11| x11.window_id() == window_id)
            })
            .cloned();
        if let Some(element) = element {
            // An unmanaged window owns its geometry and can cross outputs.
            self.native.request_visible_window_render(&element);
            self.native
                .space
                .map_element(element.clone(), geometry.loc, false);
            self.native.space.raise_element(&element, false);
            self.native.request_visible_window_render(&element);
        }
    }

    fn property_notify(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        property: WmWindowProperty,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };

        match property {
            WmWindowProperty::MotifHints => {
                if let Some(decorated) =
                    crate::backend::x11::policy::motif_decoration_preference(&window)
                {
                    self.native.push_command(
                        super::super::commands::WmCommand::UpdateXWaylandDecorations {
                            win,
                            decorated,
                        },
                    );
                }
            }
            WmWindowProperty::Title | WmWindowProperty::Class => {
                sync_surface_metadata(self, win, &window);
                apply_surface_policy(self, win, &window);
            }
            WmWindowProperty::Hints
            | WmWindowProperty::NormalHints
            | WmWindowProperty::TransientFor
            | WmWindowProperty::WindowType
            | WmWindowProperty::StartupId
            | WmWindowProperty::Pid
            | WmWindowProperty::Protocols
            | WmWindowProperty::Opacity
            | WmWindowProperty::FrameExtents => {
                apply_surface_policy(self, win, &window);
                if matches!(property, WmWindowProperty::TransientFor) {
                    let parent = window
                        .is_transient_for()
                        .and_then(|parent| self.native.window_id_for_x11_window(parent));
                    self.native.push_command(
                        super::super::commands::WmCommand::UpdateTransientFor { win, parent },
                    );
                }
                if matches!(
                    property,
                    WmWindowProperty::TransientFor | WmWindowProperty::WindowType
                ) {
                    self.native
                        .push_command(super::super::commands::WmCommand::RequestSpaceSync);
                }
                if matches!(property, WmWindowProperty::Hints) {
                    self.native.request_bar_redraw();
                }
            }
            WmWindowProperty::Other(_) => {}
        }
    }

    fn maximize_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_maximized(true);
        self.native
            .push_command(super::super::commands::WmCommand::SetMaximized {
                win,
                maximized: true,
            });
    }

    fn unmaximize_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_maximized(false);
        self.native
            .push_command(super::super::commands::WmCommand::SetMaximized {
                win,
                maximized: false,
            });
    }

    fn fullscreen_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_fullscreen(true);
        self.native
            .push_command(super::super::commands::WmCommand::SetFullscreen {
                win,
                fullscreen: true,
            });
    }

    fn unfullscreen_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_fullscreen(false);
        self.native
            .push_command(super::super::commands::WmCommand::SetFullscreen {
                win,
                fullscreen: false,
            });
    }

    fn modal_request(&mut self, _xwm: smithay::xwayland::xwm::XwmId, window: X11Surface) {
        self.set_xwayland_modal(&window, true);
    }

    fn unmodal_request(&mut self, _xwm: smithay::xwayland::xwm::XwmId, window: X11Surface) {
        self.set_xwayland_modal(&window, false);
    }

    fn above_request(&mut self, _xwm: smithay::xwayland::xwm::XwmId, window: X11Surface) {
        let _ = window.set_above(true);
        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            apply_surface_policy(self, win, &window);
        }
    }

    fn unabove_request(&mut self, _xwm: smithay::xwayland::xwm::XwmId, window: X11Surface) {
        let _ = window.set_above(false);
        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            apply_surface_policy(self, win, &window);
        }
    }

    fn minimize_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_hidden(true);
        self.native
            .push_command(super::super::commands::WmCommand::SetMinimized {
                win,
                minimized: true,
            });
    }

    fn unminimize_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let _ = window.set_hidden(false);
        self.native
            .push_command(super::super::commands::WmCommand::SetMinimized {
                win,
                minimized: false,
            });
    }

    fn resize_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        _button: u32,
        resize_edge: smithay::xwayland::xwm::ResizeEdge,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let dir = xwayland_resize_edge_to_direction(resize_edge);
        begin_app_resize_drag(self, win, dir);
    }

    fn move_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        _button: u32,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        begin_app_move_drag(self, win);
    }

    fn active_window_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        _serial: u32,
        _parent: Option<smithay::xwayland::X11Surface>,
    ) {
        if let Some(win) = self.native.window_id_for_x11_surface(&window) {
            // `_NET_ACTIVE_WINDOW` is an explicit activation request (for
            // example from a single-instance X11 app). Ordinary focus only
            // resolves targets on the selected monitor, so an Xwayland window
            // on another output would otherwise be ignored.
            self.native
                .push_command(super::super::commands::WmCommand::ActivateExplicit(win));
        }
    }

    fn allow_selection_access(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        _selection: SelectionTarget,
    ) -> bool {
        true
    }

    fn send_selection(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        use smithay::wayland::selection::data_device::request_data_device_client_selection;
        use smithay::wayland::selection::primary_selection::request_primary_client_selection;
        let seat = self.native.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                if let Err(err) = request_data_device_client_selection(&seat, mime_type, fd) {
                    log::warn!(
                        "Failed to request current wayland clipboard for XWayland: {:?}",
                        err
                    );
                }
            }
            SelectionTarget::Primary => {
                if let Err(err) = request_primary_client_selection(&seat, mime_type, fd) {
                    log::warn!(
                        "Failed to request current wayland primary selection for XWayland: {:?}",
                        err
                    );
                }
            }
        }
    }

    fn new_selection(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        selection: SelectionTarget,
        mime_types: Vec<String>,
    ) {
        use smithay::wayland::selection::data_device::set_data_device_selection;
        use smithay::wayland::selection::primary_selection::set_primary_selection;
        let seat = self.native.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.native.display_handle, &seat, mime_types, ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.native.display_handle, &seat, mime_types, ());
            }
        }
    }

    fn cleared_selection(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        selection: SelectionTarget,
    ) {
        use smithay::wayland::selection::data_device::{
            clear_data_device_selection, current_data_device_selection_userdata,
        };
        use smithay::wayland::selection::primary_selection::{
            clear_primary_selection, current_primary_selection_userdata,
        };
        let seat = self.native.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&seat).is_some() {
                    clear_data_device_selection(&self.native.display_handle, &seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&seat).is_some() {
                    clear_primary_selection(&self.native.display_handle, &seat);
                }
            }
        }
    }

    fn disconnected(&mut self, xwm: smithay::xwayland::xwm::XwmId) {
        crate::backend::wayland::session::xwayland::disconnected(self, xwm);
    }
}

impl WaylandState {
    fn set_xwayland_modal(&mut self, window: &X11Surface, modal: bool) {
        let _ = window.set_modal(modal);
        if let Some(win) = self.native.window_id_for_x11_surface(window) {
            self.native
                .push_command(super::super::commands::WmCommand::SetModal { win, modal });
        }
    }

    /// Include hidden managed windows as well as untracked override-redirect
    /// surfaces: server death must not leave either in the compositor model.
    pub(crate) fn cleanup_xwayland_windows(&mut self, id: smithay::xwayland::xwm::XwmId) {
        let mut seen = std::collections::HashSet::new();
        let windows: Vec<_> = self
            .native
            .window_index
            .values()
            .chain(self.native.space.elements())
            .filter_map(|window| window.x11_surface().cloned())
            .filter(|window| seen.insert(window.window_id()))
            .collect();
        for window in windows {
            XwmHandler::destroyed_window(self, id, window);
        }
        for target in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
            XwmHandler::cleared_selection(self, id, target);
        }
    }
}
