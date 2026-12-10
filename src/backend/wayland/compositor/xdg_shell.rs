use crate::backend::wayland::compositor::WaylandNativeState;
use std::os::unix::io::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as ToplevelState;
use smithay::{
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy,
        find_popup_root_surface, get_popup_toplevel_coords,
    },
    input::{
        SeatHandler,
        dnd::{DnDGrab, GrabType, Source},
        pointer::Focus,
        tablet::TabletSeatHandler,
    },
    reexports::wayland_server::{
        Resource,
        protocol::{wl_seat, wl_surface::WlSurface},
    },
    wayland::{
        compositor,
        seat::WaylandFocus,
        selection::{
            SelectionHandler, SelectionSource, SelectionTarget,
            data_device::{
                DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
            },
            ext_data_control::{
                DataControlHandler as ExtDataControlHandler,
                DataControlState as ExtDataControlState,
            },
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{
                DataControlHandler as WlrDataControlHandler,
                DataControlState as WlrDataControlState,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
            XdgToplevelSurfaceData,
            decoration::XdgDecorationHandler,
            dialog::{ToplevelDialogHint, XdgDialogHandler},
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
};

use super::{
    focus::KeyboardFocusTarget, state::WaylandState, window::properties::pending_size_is_usable,
};

/// Per-toplevel xdg-decoration state, retained across the deferred window
/// creation between an initial commit and the first buffer.
#[derive(Debug, Default)]
struct ClientSideDecorations(AtomicBool);

fn set_client_side_decorations(toplevel: &ToplevelSurface, client_side: bool) {
    compositor::with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get_or_insert_threadsafe(ClientSideDecorations::default)
            .0
            .store(client_side, Ordering::Release);
    });
}

pub(crate) fn client_side_decorations(surface: &WlSurface) -> bool {
    compositor::with_states(surface, |states| {
        states
            .data_map
            .get::<ClientSideDecorations>()
            .is_some_and(|state| state.0.load(Ordering::Acquire))
    })
}

fn xdg_toplevel_policy_wants_floating(has_parent: bool, has_fixed_size: bool) -> bool {
    // xdg-dialog-v1 explicitly has no effect on an unattached toplevel. GTK
    // creates an xdg_dialog_v1 object for ordinary, non-modal windows too, so
    // the dialog object itself must not be used as a floating hint.
    has_parent || has_fixed_size
}

impl WaylandState {
    fn initialize_pending_toplevel_presentation(surface: &ToplevelSurface) {
        compositor::with_states(surface.wl_surface(), |states| {
            let _ = states.data_map.get_or_insert_threadsafe(|| {
                std::sync::Mutex::new(crate::client::mode::InitialPresentationIntent::default())
            });
        });
    }

    /// Provisional size for a pending toplevel that requested a
    /// compositor-owned presentation before its first buffer.
    ///
    /// A maximize/fullscreen request means the compositor owns the geometry,
    /// not the client, so sending the state without a size would be
    /// misleading. The map transaction remains authoritative; this is the
    /// best-known target until monitor assignment and initial rules run.
    fn pending_presentation_size(
        &self,
        surface: &ToplevelSurface,
        presentation: crate::client::mode::InitialPresentationIntent,
    ) -> Option<smithay::utils::Size<i32, smithay::utils::Logical>> {
        if !presentation.fullscreen && !presentation.maximized {
            return None;
        }

        let model = &self.wm.core.state.model;
        let monitor = surface
            .parent()
            .and_then(|parent| self.native.window_id_for_surface(&parent))
            .and_then(|win| model.client_view(win))
            .map(|view| view.monitor)
            .or_else(|| model.selected_monitor())?;
        let rect = if presentation.fullscreen {
            monitor.monitor_rect
        } else {
            monitor.work_rect()
        };
        Some(smithay::utils::Size::from((rect.w.max(1), rect.h.max(1))))
    }

    fn record_pending_toplevel_presentation(
        &self,
        surface: &ToplevelSurface,
        update: impl FnOnce(&mut crate::client::mode::InitialPresentationIntent),
    ) {
        let presentation = compositor::with_states(surface.wl_surface(), |states| {
            let presentation = states.data_map.get_or_insert_threadsafe(|| {
                std::sync::Mutex::new(crate::client::mode::InitialPresentationIntent::default())
            });
            let mut presentation = presentation.lock().unwrap();
            update(&mut presentation);
            *presentation
        });

        // A client may wait for the requested state before drawing its first
        // buffer. Acknowledge the state now; authoritative geometry follows
        // once monitor assignment and initial rules run in the map transaction.
        // If the client asked for maximize/fullscreen, that authoritative
        // geometry is compositor-owned, so carry its provisional size in this
        // configure instead of leaving the client to choose.
        let size = self.pending_presentation_size(surface, presentation);
        surface.with_pending_state(|state| {
            if let Some(size) = size {
                state.size = Some(size);
            }
            // Mirror the managed configure invariant: a compositor-owned
            // state without a usable size is a contradictory (and
            // Chromium-crashing) configure, so *setting* fullscreen/maximized
            // requires one. Clearing always applies. If no monitor is
            // available yet there is also no prior flag to clear, so in
            // practice nothing is advertised and `send_pending_configure`
            // below deduplicates; the intent stays recorded above and the
            // map transaction advertises it together with real geometry.
            let has_size = pending_size_is_usable(state.size);
            if presentation.fullscreen && has_size {
                state.states.set(ToplevelState::Fullscreen);
            } else {
                state.states.unset(ToplevelState::Fullscreen);
            }
            if presentation.maximized && has_size {
                state.states.set(ToplevelState::Maximized);
            } else {
                state.states.unset(ToplevelState::Maximized);
            }
        });
        surface.send_pending_configure();
    }

    /// Apply the xdg-positioner's constraint adjustments against the outputs
    /// occupied by the popup's toplevel.  Popup geometry is parent-relative;
    /// the output union therefore has to be translated into that coordinate
    /// space before Smithay evaluates flip/slide/resize constraints.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root_surface) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(window) = self
            .native
            .space
            .elements()
            .find(|window| window.wl_surface().as_deref() == Some(&root_surface))
        else {
            return;
        };

        let mut outputs = self.native.space.outputs_for_element(window);
        if outputs.is_empty() {
            return;
        }
        let Some(mut target) = outputs
            .pop()
            .and_then(|output| self.native.space.output_geometry(&output))
        else {
            return;
        };
        for output in outputs {
            if let Some(geometry) = self.native.space.output_geometry(&output) {
                target = target.merge(geometry);
            }
        }

        let Some(window_geometry) = self.native.space.element_geometry(window) else {
            return;
        };
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= window_geometry.loc;

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }

    fn on_surface_metadata_changed(&mut self, surface: ToplevelSurface) {
        let Some(win) = self.native.window_id_for_toplevel(&surface) else {
            return;
        };
        let properties = self.native.window_properties(win);
        self.native
            .push_command(super::super::commands::WmCommand::UpdateProperties { win, properties });
        self.native.apply_floating_policy(&surface);
        self.native.update_foreign_toplevel(win);
    }

    /// Commit native XDG state before acknowledging it to the client.
    ///
    /// A queued model update is too late here: activation and resize paths can
    /// emit another configure before the next WM tick. Those configures derive
    /// their states from the model and would otherwise advertise the old state,
    /// making the client treat its fullscreen request as rejected.
    fn commit_native_fullscreen_request(
        &mut self,
        win: crate::types::WindowId,
        fullscreen: bool,
    ) -> Option<crate::client::mode::FullscreenTransition> {
        // Protocol dispatch and the runtime body borrow the WM in separate
        // calloop phases. Commit only shared policy while this borrow is held;
        // project native geometry afterward using an explicit read-only view.
        let wm = &mut self.wm;
        crate::backend::wayland::commands::apply_fullscreen_request(
            &mut wm.core.state,
            &mut wm.core.work,
            &mut wm.core.bar,
            win,
            fullscreen,
        )
    }

    fn commit_native_maximized_request(
        &mut self,
        win: crate::types::WindowId,
        maximized: bool,
    ) -> Option<crate::client::mode::ClientMaximizeIntentTransition> {
        // Same borrow boundary as commit_native_fullscreen_request.
        let wm = &mut self.wm;
        crate::backend::wayland::commands::apply_maximized_request(
            &mut wm.core.state,
            &mut wm.core.work,
            &mut wm.core.bar,
            win,
            maximized,
        )
    }
}

impl SeatHandler for WaylandState {
    type KeyboardFocus = KeyboardFocusTarget;
    type PointerFocus = super::focus::PointerFocusTarget;
    type TouchFocus = super::focus::PointerFocusTarget;

    fn seat_state(&mut self) -> &mut smithay::input::SeatState<WaylandState> {
        &mut self.native.seat_state
    }

    fn focus_changed(
        &mut self,
        seat: &smithay::input::Seat<Self>,
        target: Option<&KeyboardFocusTarget>,
    ) {
        let wl_surface = target.and_then(WaylandFocus::wl_surface);
        let client = wl_surface
            .as_ref()
            .and_then(|s| self.native.display_handle.get_client(s.id()).ok());
        set_data_device_focus(&self.native.display_handle, seat, client);
        self.shortcut_recovery_focus_changed(wl_surface.as_deref());
    }

    fn cursor_image(
        &mut self,
        _seat: &smithay::input::Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.native.cursor_image_status = image;
        self.native.request_render();
    }

    fn led_state_changed(
        &mut self,
        _seat: &smithay::input::Seat<Self>,
        led_state: smithay::input::keyboard::LedState,
    ) {
        if let Some(tx) = &self.native.runtime.led_state_tx {
            let _ = tx.send(led_state);
        }
    }
}

impl TabletSeatHandler for WaylandState {
    type ToolFocus = smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
}

impl XdgForeignHandler for WaylandState {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.native.xdg_foreign_state
    }
}

impl XdgDialogHandler for WaylandState {
    fn dialog_hint_changed(&mut self, toplevel: ToplevelSurface, hint: ToplevelDialogHint) {
        if let Some(win) = self.native.window_id_for_toplevel(&toplevel) {
            self.native
                .push_command(super::super::commands::WmCommand::SetModal {
                    win,
                    modal: hint == ToplevelDialogHint::Modal,
                });
        }
    }
}

impl SelectionHandler for WaylandState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: smithay::input::Seat<Self>,
    ) {
        if let Some(xwm) = self.native.xwm.as_mut()
            && let Err(err) = xwm.new_selection(ty, source.map(|s| s.mime_types()))
        {
            log::warn!("Failed to notify XWayland of new selection: {:?}", err);
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: smithay::input::Seat<Self>,
        _user_data: &Self::SelectionUserData,
    ) {
        if let Some(xwm) = self.native.xwm.as_mut()
            && let Err(err) = xwm.send_selection(ty, mime_type, fd)
        {
            log::warn!("Failed to send selection to XWayland: {:?}", err);
        }
    }
}

impl DataDeviceHandler for WaylandState {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.native.data_device_state
    }
}

impl PrimarySelectionHandler for WaylandState {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.native.primary_selection_state
    }
}

impl ExtDataControlHandler for WaylandState {
    fn data_control_state(&mut self) -> &mut ExtDataControlState {
        &mut self.native.ext_data_control_state
    }
}

impl WlrDataControlHandler for WaylandState {
    fn data_control_state(&mut self) -> &mut WlrDataControlState {
        &mut self.native.wlr_data_control_state
    }
}

impl WaylandDndGrabHandler for WaylandState {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
        seat: smithay::input::Seat<Self>,
        serial: smithay::utils::Serial,
        type_: GrabType,
    ) {
        self.native.runtime.dnd_icon = icon;
        self.native.request_render();

        match type_ {
            GrabType::Pointer => {
                let Some(pointer) = seat.get_pointer() else {
                    source.cancel();
                    self.native.runtime.dnd_icon = None;
                    self.native.request_render();
                    return;
                };
                let Some(start_data) = pointer.grab_start_data() else {
                    source.cancel();
                    self.native.runtime.dnd_icon = None;
                    self.native.request_render();
                    return;
                };

                pointer.set_grab(
                    self,
                    DnDGrab::new_pointer(&self.native.display_handle, start_data, source, seat),
                    serial,
                    Focus::Keep,
                );
            }
            GrabType::Touch => {
                let Some(touch) = seat.get_touch() else {
                    source.cancel();
                    self.native.runtime.dnd_icon = None;
                    self.native.request_render();
                    return;
                };
                let Some(start_data) = touch.grab_start_data() else {
                    source.cancel();
                    self.native.runtime.dnd_icon = None;
                    self.native.request_render();
                    return;
                };

                touch.set_grab(
                    self,
                    DnDGrab::new_touch(&self.native.display_handle, start_data, source, seat),
                    serial,
                );
            }
        }
    }
}

impl smithay::input::dnd::DndGrabHandler for WaylandState {
    fn dropped(
        &mut self,
        _target: Option<smithay::input::dnd::DndTarget<'_, Self>>,
        _validated: bool,
        _seat: smithay::input::Seat<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        self.native.runtime.dnd_icon = None;
        self.native.request_render();
    }
}

impl XdgShellHandler for WaylandState {
    fn xdg_shell_state(&mut self) -> &mut smithay::wayland::shell::xdg::XdgShellState {
        &mut self.native.xdg_shell_state
    }

    fn ack_configure(
        &mut self,
        _surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        _configure: smithay::wayland::shell::xdg::Configure,
    ) {
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Defer window creation until the surface commits its first buffer.
        Self::initialize_pending_toplevel_presentation(&surface);
        if !surface.is_initial_configure_sent() {
            let _ = surface.send_configure();
        }
        self.native.runtime.pending_toplevels.push(surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.on_surface_metadata_changed(surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.on_surface_metadata_changed(surface);
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if let Some(win) = self.native.window_id_for_toplevel(&surface) {
            let parent = surface
                .parent()
                .and_then(|parent| self.native.window_id_for_surface(&parent));
            self.native
                .push_command(super::super::commands::WmCommand::UpdateTransientFor {
                    win,
                    parent,
                });
        }
        self.native.apply_floating_policy(&surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let kind = smithay::desktop::PopupKind::Xdg(surface);
        if let Err(error) = self.native.popups.track_popup(kind) {
            log::warn!("failed to track xdg popup: {error}");
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        // If the surface was still pending (never committed a buffer),
        // just remove it — no window management state was ever created.
        if let Some(pos) = self
            .native
            .runtime
            .pending_toplevels
            .iter()
            .position(|t: &ToplevelSurface| t.wl_surface() == surface.wl_surface())
        {
            self.native.runtime.pending_toplevels.swap_remove(pos);
            return;
        }

        let Some(win) = self.native.window_id_for_toplevel(&surface) else {
            return;
        };
        let is_overlay = self
            .native
            .find_window(win)
            .and_then(|window| window.user_data().get::<super::state::WindowIdMarker>())
            .is_some_and(|marker| marker.is_overlay);
        self.remove_window_tracking(win);
        if !is_overlay {
            self.native
                .push_command(super::super::commands::WmCommand::UnmanageWindow(win));
        }

        // Recover mon.sel if it was cleared by detach_z_order, then re-apply seat focus.
        self.restore_focus_after_overlay();
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        // Smithay keeps popup grabs in PopupManager until it is explicitly
        // cleaned.  Restore focus only after removing dead popup entries;
        // otherwise KeyboardHandle::is_grabbed() remains true and suppresses
        // compositor keybindings after the popup has closed.
        self.native.popups.cleanup();

        if let Some(old_id) = self.focused_window() {
            if self.native.window_index.contains_key(&old_id) {
                self.focus_window(old_id, None);
            } else {
                self.restore_focus_after_overlay();
            }
        }
    }

    fn grab(
        &mut self,
        surface: PopupSurface,
        _seat: wl_seat::WlSeat,
        serial: smithay::utils::Serial,
    ) {
        if self.native.is_locked() {
            return;
        }
        let kind = PopupKind::Xdg(surface);
        let root_surface = match find_popup_root_surface(&kind) {
            Ok(s) => s,
            Err(_) => return,
        };
        let root = match self
            .native
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(&root_surface))
            .cloned()
        {
            Some(w) => KeyboardFocusTarget::Window(w),
            None => return,
        };

        let mut grab = match self
            .native
            .popups
            .grab_popup(root, kind, &self.native.seat, serial)
        {
            Ok(g) => g,
            Err(_) => return,
        };

        if let Some(keyboard) = self.native.seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            self.set_popup_keyboard_focus(grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = self.native.seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Clear);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        _serial: smithay::utils::Serial,
    ) {
        let Some(win) = self.native.window_id_for_toplevel(&surface) else {
            return;
        };
        super::xwayland::begin_app_move_drag(self, win);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        _serial: smithay::utils::Serial,
        edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
        let Some(win) = self.native.window_id_for_toplevel(&surface) else {
            return;
        };
        let Some(dir) = super::xwayland::xdg_resize_edge_to_direction(edges) else {
            // ResizeEdge::None or unknown edge — fall back to focusing the
            // window so the client at least knows we acknowledged it.
            self.request_window_focus(win);
            return;
        };
        super::xwayland::begin_app_resize_drag(self, win, dir);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        if let Some(win) = self.native.window_id_for_toplevel(&surface)
            && let Some(transition) = self.commit_native_fullscreen_request(win, true)
        {
            let wm_view = &self.wm;
            crate::backend::wayland::commands::apply_fullscreen_geometry(
                &wm_view.core.state,
                &mut self.native,
                win,
                transition,
            );
            self.native
                .sync_window_presentation(&wm_view.core.state, win);
            self.native.request_space_sync();
            self.native.request_render();
        } else {
            self.record_pending_toplevel_presentation(&surface, |state| state.fullscreen = true);
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(win) = self.native.window_id_for_toplevel(&surface)
            && let Some(transition) = self.commit_native_fullscreen_request(win, false)
        {
            let wm_view = &self.wm;
            crate::backend::wayland::commands::apply_fullscreen_geometry(
                &wm_view.core.state,
                &mut self.native,
                win,
                transition,
            );
            self.native
                .sync_window_presentation(&wm_view.core.state, win);
            self.native.request_space_sync();
            self.native.request_render();
        } else {
            self.record_pending_toplevel_presentation(&surface, |state| state.fullscreen = false);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(win) = self.native.window_id_for_toplevel(&surface)
            && let Some(transition) = self.commit_native_maximized_request(win, true)
        {
            let wm_view = &self.wm;
            crate::backend::wayland::commands::apply_maximized_geometry(
                &wm_view.core.state,
                &mut self.native,
                win,
                transition,
            );
            if transition.entered_floating_presentation() {
                let stack = crate::layouts::global_z_order(&self.wm.core.state.model);
                self.native.apply_z_order(&stack);
            }
            self.native
                .sync_window_presentation(&wm_view.core.state, win);
            self.native.request_space_sync();
            self.native.request_render();
        } else {
            self.record_pending_toplevel_presentation(&surface, |state| state.maximized = true);
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(win) = self.native.window_id_for_toplevel(&surface)
            && let Some(transition) = self.commit_native_maximized_request(win, false)
        {
            let wm_view = &self.wm;
            crate::backend::wayland::commands::apply_maximized_geometry(
                &wm_view.core.state,
                &mut self.native,
                win,
                transition,
            );
            if transition.entered_floating_presentation() {
                let stack = crate::layouts::global_z_order(&self.wm.core.state.model);
                self.native.apply_z_order(&stack);
            }
            self.native
                .sync_window_presentation(&wm_view.core.state, win);
            self.native.request_space_sync();
            self.native.request_render();
        } else {
            self.record_pending_toplevel_presentation(&surface, |state| state.maximized = false);
        }
    }
}

impl WaylandState {
    fn apply_xdg_decoration_mode(&mut self, toplevel: &ToplevelSurface, client_side: bool) {
        set_client_side_decorations(toplevel, client_side);
        let Some(win) = self.native.window_id_for_toplevel(toplevel) else {
            return;
        };
        let core = &mut self.wm.core;
        let width = core.state.config.window.border_width_px;
        let Some(monitor) = core.state.model.client_owner_mut(win) else {
            return;
        };
        let monitor_id = monitor.id();
        let Some(client) = monitor.client_mut(win) else {
            return;
        };
        if client.client_side_decorations == client_side {
            return;
        }
        client.client_side_decorations = client_side;
        let previous_width = client.border_width;
        if !client.apply_decoration_preference(width, !client_side) {
            return;
        }
        let rect = client.geo;
        let border_changed = previous_width != client.border_width;
        core.queue_layout_for_monitor(monitor_id);
        if border_changed {
            self.native.resize_window(&self.wm.core.state, win, rect);
        }
    }
}

impl XdgDecorationHandler for WaylandState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.apply_xdg_decoration_mode(&toplevel, false);
        let _ = toplevel.send_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(mode);
        });
        self.apply_xdg_decoration_mode(&toplevel, matches!(mode, DecorationMode::ClientSide));
        let _ = toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.apply_xdg_decoration_mode(&toplevel, false);
        let _ = toplevel.send_configure();
    }

    fn decoration_destroyed(&mut self, toplevel: ToplevelSurface) {
        // The client destroyed its decoration object and switches back to CSD.
        self.apply_xdg_decoration_mode(&toplevel, true);
    }
}

impl smithay::wayland::xdg_activation::XdgActivationHandler for WaylandState {
    fn activation_state(&mut self) -> &mut smithay::wayland::xdg_activation::XdgActivationState {
        &mut self.native.xdg_activation_state
    }

    fn token_created(
        &mut self,
        _token: smithay::wayland::xdg_activation::XdgActivationToken,
        token_data: smithay::wayland::xdg_activation::XdgActivationTokenData,
    ) -> bool {
        {
            let state = &self.wm.core.state;
            let context = token_data
                .surface
                .as_ref()
                .and_then(|surface| self.native.window_id_for_surface(surface))
                .and_then(|source_win| state.model.client_view(source_win))
                .map(|view| crate::client::LaunchContext {
                    monitor_id: view.monitor.id(),
                    tags: view.client.tags,
                    is_floating: view.client.placement() == crate::types::ClientPlacement::Floating,
                })
                .unwrap_or_else(|| crate::client::current_launch_context(&state.model));
            let _ = token_data
                .user_data
                .insert_if_missing_threadsafe(|| context);
        }
        true
    }

    fn request_activation(
        &mut self,
        _token: smithay::wayland::xdg_activation::XdgActivationToken,
        token_data: smithay::wayland::xdg_activation::XdgActivationTokenData,
        surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        let launch_context = token_data
            .user_data
            .get::<crate::client::LaunchContext>()
            .copied();
        if let Some(win) = self.native.window_id_for_surface(&surface) {
            self.native
                .push_command(super::super::commands::WmCommand::ActivateWindow(win));
            self.native.request_bar_redraw();

            // Visibility is decided by the activation command itself; this
            // log must not pay for a model resolve.
            log::debug!(
                "xdg_activation: requested activation for window {:?} (app_id: {:?})",
                win,
                token_data.app_id
            );
        }

        if let Some(context) = launch_context {
            smithay::wayland::compositor::with_states(&surface, |states| {
                let _ = states.data_map.insert_if_missing_threadsafe(|| {
                    crate::backend::wayland::compositor::state::PendingLaunchContextMarker {
                        context,
                    }
                });
            });
            log::debug!(
                "xdg_activation: stored launch context for pending surface (app_id: {:?})",
                token_data.app_id
            );
        } else {
            log::warn!(
                "xdg_activation: missing launch context for pending surface (app_id: {:?})",
                token_data.app_id
            );
        }
    }
}

impl WaylandNativeState {
    pub(crate) fn toplevel_is_modal(surface: &ToplevelSurface) -> bool {
        compositor::with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .is_some_and(|role| role.lock().unwrap().dialog_hint == ToplevelDialogHint::Modal)
        })
    }

    pub(crate) fn xdg_toplevel_has_fixed_size_constraints(
        &self,
        surface: &ToplevelSurface,
    ) -> bool {
        compositor::with_states(surface.wl_surface(), |states| {
            let mut guard = states.cached_state.get::<SurfaceCachedState>();
            let current = *guard.current();
            let min = current.min_size;
            let max = current.max_size;

            crate::types::constraints_prefer_floating(min.w, min.h, max.w, max.h)
        })
    }
    pub(crate) fn xdg_toplevel_wants_floating(&self, surface: &ToplevelSurface) -> bool {
        xdg_toplevel_policy_wants_floating(
            surface.parent().is_some(),
            self.xdg_toplevel_has_fixed_size_constraints(surface),
        )
    }
    pub(crate) fn apply_floating_policy(&mut self, surface: &ToplevelSurface) {
        if self.window_id_for_toplevel(surface).is_some()
            && self.xdg_toplevel_wants_floating(surface)
        {
            // Shared property reconciliation owns positioning and stacking.
            self.request_space_sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::xdg_toplevel_policy_wants_floating;

    #[test]
    fn standalone_resizable_toplevel_is_tiled() {
        // Whether the client created an xdg_dialog_v1 object is deliberately
        // not an input: without a parent the protocol says it has no effect.
        assert!(!xdg_toplevel_policy_wants_floating(false, false));
    }

    #[test]
    fn transient_or_fixed_size_toplevel_is_floating() {
        assert!(xdg_toplevel_policy_wants_floating(true, false));
        assert!(xdg_toplevel_policy_wants_floating(false, true));
    }
}
