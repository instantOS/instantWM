use smithay::{
    utils::SERIAL_COUNTER,
    wayland::selection::SelectionTarget,
    xwayland::{
        X11Surface, XwmHandler,
        xwm::{SpaceAssignment, WmWindowProperty},
    },
};
use std::os::unix::io::OwnedFd;

use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

use crate::core_state::CoreState;
use crate::types::{ResizeDirection, WindowId};

use super::{
    focus::KeyboardFocusTarget,
    state::{WaylandNativeState, WaylandState, WindowIdMarker},
    window::{WindowType, is_unmanaged_x11_overlay},
};

/// Lazy X11 connection to the session's XWayland server, used only for
/// property queries Smithay's `X11Surface` API cannot answer.
pub(crate) struct X11PropertyQuery {
    display: u32,
    net_wm_desktop: u32,
    conn: x11rb::rust_connection::RustConnection,
}

fn open_x11_property_query(display: u32) -> Option<X11PropertyQuery> {
    let (conn, _) = x11rb::connect(Some(&format!(":{display}"))).ok()?;
    let net_wm_desktop = conn
        .intern_atom(false, b"_NET_WM_DESKTOP")
        .ok()?
        .reply()
        .ok()?
        .atom;
    Some(X11PropertyQuery {
        display,
        net_wm_desktop,
        conn,
    })
}

impl WaylandNativeState {
    /// Close the cached XWayland property connection (for example on server
    /// shutdown); the next query reopens it against the replacement server.
    pub(crate) fn reset_x11_property_query(&mut self) {
        self.x11_property_query = None;
    }

    /// Whether the client explicitly set `_NET_WM_DESKTOP` before mapping.
    ///
    /// Smithay's `X11Surface::space_assignment()` reports `Single(0)` both when
    /// the property is absent and when the client requested desktop 0. Query
    /// the raw property so an absent hint leaves normal placement untouched.
    pub(crate) fn has_explicit_net_wm_desktop(&mut self, window_id: u32) -> bool {
        let Some(display) = self.xdisplay else {
            return false;
        };
        if self
            .x11_property_query
            .as_ref()
            .is_none_or(|query| query.display != display)
        {
            self.x11_property_query = open_x11_property_query(display);
            if self.x11_property_query.is_none() {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| {
                    log::warn!(
                        "could not query _NET_WM_DESKTOP on Xwayland display :{display}; treating desktop 0 hints as unset"
                    );
                });
            }
        }
        let result: Result<bool, ()> = match self.x11_property_query.as_ref() {
            Some(query) => (|| {
                let cookie = query
                    .conn
                    .get_property(
                        false,
                        window_id,
                        query.net_wm_desktop,
                        AtomEnum::CARDINAL,
                        0,
                        1,
                    )
                    .map_err(|_| ())?;
                let reply = cookie.reply().map_err(|_| ())?;
                Ok(reply.type_ != x11rb::NONE
                    && reply
                        .value32()
                        .is_some_and(|mut values| values.next().is_some()))
            })(),
            None => Err(()),
        };
        match result {
            Ok(present) => present,
            Err(()) => {
                self.x11_property_query = None;
                false
            }
        }
    }

    /// Mirror `win`'s model tag placement into its XWayland `_NET_WM_DESKTOP`.
    ///
    /// Sticky and scratchpad windows appear on every desktop (`u32::MAX`), as
    /// in the native X11 backend.
    pub(crate) fn sync_space_assignment(&self, core_state: &CoreState, win: WindowId) {
        let Some(view) = core_state.model.client_view(win) else {
            return;
        };
        let Some(surface) = self
            .window_index
            .get(&win)
            .and_then(|window| window.x11_surface())
        else {
            return;
        };
        let assignment = if view.client.is_sticky || view.client.is_scratchpad() {
            SpaceAssignment::All
        } else {
            SpaceAssignment::Single(crate::backend::x11::properties::ewmh_desktop(
                core_state,
                view.monitor,
                view.client,
            ))
        };
        if let Err(error) = surface.set_space_assignment(assignment) {
            log::debug!("failed to mirror _NET_WM_DESKTOP for {win:?}: {error}");
        }
    }

    /// Refresh `_NET_WM_DESKTOP` on every managed XWayland window.
    ///
    /// Desktop numbers are derived from monitor order and tag count, so monitor
    /// or tag topology changes can renumber existing windows.
    pub(crate) fn sync_all_space_assignments(&self, core_state: &CoreState) {
        let windows: Vec<WindowId> = self
            .window_index
            .iter()
            .filter_map(|(&win, window)| window.x11_surface().map(|_| win))
            .collect();
        for win in windows {
            self.sync_space_assignment(core_state, win);
        }
    }
}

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

/// Apply an EWMH `_NET_WM_DESKTOP` request to the model.
///
/// Mirrors the native X11 backend's `handle_wm_desktop`: `All` makes ordinary
/// windows sticky, and `Single` moves ordinary windows to the resolved
/// monitor/tag or restores a scratchpad there.
pub(crate) fn apply_space_assignment_request(
    ctx: &mut crate::contexts::WmCtx,
    win: WindowId,
    assignment: SpaceAssignment,
) {
    let Some(view) = ctx.core().state.model.client_view(win) else {
        return;
    };
    let is_scratchpad = view.client.is_scratchpad();
    let previous_monitor = view.monitor.id();

    match assignment {
        SpaceAssignment::All => {
            if !is_scratchpad {
                let Some(client) = ctx.core_mut().state.model.client_mut(win) else {
                    return;
                };
                client.is_sticky = true;
                ctx.sync_client_tag_props(win);
                ctx.core_mut().queue_layout_for_all_monitors_urgent();
            } else {
                ctx.sync_client_tag_props(win);
            }
        }
        SpaceAssignment::Single(desktop) => {
            let Some((target_monitor, tag_index)) =
                crate::backend::x11::properties::monitor_tag_for_desktop(
                    &ctx.core().state.model,
                    desktop,
                )
            else {
                return;
            };
            let Some(target_tags) = crate::types::TagMask::single(tag_index) else {
                return;
            };

            if is_scratchpad {
                let _ = crate::floating::scratchpad::scratchpad_restore_window(
                    ctx,
                    win,
                    Some((target_monitor, target_tags)),
                );
                return;
            }

            let previous_focus = ctx.core().state.model.selected_win();
            let reassigned = ctx.core_mut().mutate_selection(|model| {
                let Some(client) = model.client_mut(win) else {
                    return false;
                };
                client.is_sticky = false;
                client.set_tag_mask(target_tags);
                model.reassign_client_monitor(win, target_monitor)
            });
            if !reassigned {
                return;
            }

            ctx.sync_client_tag_props(win);
            crate::focus::refresh_focus_after_selection(ctx, previous_focus, None);
            if previous_monitor == target_monitor {
                ctx.core_mut()
                    .queue_layout_for_monitor_urgent(target_monitor);
            } else {
                ctx.core_mut().queue_layout_for_all_monitors_urgent();
            }
        }
    }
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

    fn space_assignment_request(
        &mut self,
        _xwm: smithay::xwayland::xwm::XwmId,
        window: smithay::xwayland::X11Surface,
        assignment: SpaceAssignment,
    ) {
        let Some(win) = self.native.window_id_for_x11_surface(&window) else {
            return;
        };
        let mut ctx = self.ctx();
        apply_space_assignment_request(&mut ctx, win, assignment);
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

#[cfg(test)]
mod tests {
    use super::apply_space_assignment_request;
    use crate::test_support::{MonitorBuilder, TestWm as Wm, add_client, add_selected_client};
    use crate::types::{Client, MonitorId, Rect, TagMask, WindowId};
    use smithay::xwayland::xwm::SpaceAssignment;

    /// Two monitors with three tags each: left owns desktops 0..=2, right 3..=5.
    fn two_monitor_wm() -> (Wm, MonitorId, MonitorId) {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.model.tags.num_tags = 3;
        let left = wm.core.state.model.monitors.push(
            MonitorBuilder::new()
                .named("LEFT")
                .monitor_rect(Rect::new(0, 0, 1920, 1080))
                .bar(0, false)
                .tag_count(3)
                .selected_tags(TagMask::single(1).unwrap())
                .build(),
        );
        let right = wm.core.state.model.monitors.push(
            MonitorBuilder::new()
                .named("RIGHT")
                .monitor_rect(Rect::new(1920, 0, 1920, 1080))
                .bar(0, false)
                .tag_count(3)
                .selected_tags(TagMask::single(1).unwrap())
                .build(),
        );
        wm.core.state.model.monitors.set_selected(left);
        (wm, left, right)
    }

    fn ordinary_client(id: u32, monitor: MonitorId, tags: TagMask) -> (Client, MonitorId) {
        (
            Client {
                win: WindowId(id),
                tags,
                ..Client::default()
            },
            monitor,
        )
    }

    #[test]
    fn desktop_request_moves_ordinary_window_across_monitors_and_tags() {
        let (mut wm, left, right) = two_monitor_wm();
        let (client, monitor) = ordinary_client(1, left, TagMask::single(1).unwrap());
        let win = add_selected_client(&mut wm.core.state.model, monitor, client);

        {
            let mut ctx = wm.test_ctx();
            apply_space_assignment_request(&mut ctx, win, SpaceAssignment::Single(4));
        }

        assert_eq!(wm.core.state.model.monitor_of_client(win), Some(right));
        let client = wm.core.state.model.client(win).unwrap();
        assert_eq!(client.tags, TagMask::single(2).unwrap());
        assert!(!client.is_sticky);
    }

    #[test]
    fn all_desktops_marks_sticky_and_single_clears_it() {
        let (mut wm, left, _right) = two_monitor_wm();
        let (client, monitor) = ordinary_client(1, left, TagMask::single(1).unwrap());
        let win = add_selected_client(&mut wm.core.state.model, monitor, client);

        {
            let mut ctx = wm.test_ctx();
            apply_space_assignment_request(&mut ctx, win, SpaceAssignment::All);
        }
        assert!(wm.core.state.model.client(win).unwrap().is_sticky);

        {
            let mut ctx = wm.test_ctx();
            apply_space_assignment_request(&mut ctx, win, SpaceAssignment::Single(1));
        }
        let client = wm.core.state.model.client(win).unwrap();
        assert!(!client.is_sticky);
        assert_eq!(client.tags, TagMask::single(2).unwrap());
    }

    #[test]
    fn out_of_range_desktop_and_unknown_window_are_ignored() {
        let (mut wm, left, _right) = two_monitor_wm();
        let (client, monitor) = ordinary_client(1, left, TagMask::single(1).unwrap());
        let win = add_selected_client(&mut wm.core.state.model, monitor, client);

        {
            let mut ctx = wm.test_ctx();
            apply_space_assignment_request(&mut ctx, win, SpaceAssignment::Single(99));
            apply_space_assignment_request(&mut ctx, WindowId(404), SpaceAssignment::All);
        }

        assert_eq!(wm.core.state.model.monitor_of_client(win), Some(left));
        let client = wm.core.state.model.client(win).unwrap();
        assert_eq!(client.tags, TagMask::single(1).unwrap());
        assert!(!client.is_sticky);
    }

    #[test]
    fn desktop_request_restores_scratchpad_to_requested_place() {
        let (mut wm, left, right) = two_monitor_wm();
        let mut client = Client {
            win: WindowId(1),
            tags: TagMask::single(1).unwrap(),
            ..Client::default()
        };
        client
            .promote_to_scratchpad(left, "notes", None, 1920, 1080)
            .unwrap();
        let win = add_client(&mut wm.core.state.model, left, client);

        {
            let mut ctx = wm.test_ctx();
            apply_space_assignment_request(&mut ctx, win, SpaceAssignment::Single(4));
        }

        assert_eq!(wm.core.state.model.monitor_of_client(win), Some(right));
        let client = wm.core.state.model.client(win).unwrap();
        assert!(!client.is_scratchpad());
        assert_eq!(client.tags, TagMask::single(2).unwrap());
    }
}
