//! Command queue for the Wayland backend.
//!
//! This module defines the [`WmCommand`] enum, which represents window
//! manager intents requested by the Wayland compositor. Most commands are
//! processed asynchronously during the event loop tick. Protocol state that a
//! configure immediately advertises must first be committed synchronously via
//! the transaction helpers in this module, so the model remains the sole
//! authority for every configure generated in the meantime.

use crate::types::WindowId;
use smithay::backend::input::InputTime;

/// Commit a fullscreen protocol request to authoritative WM state.
///
/// Returning a transition means the window is managed and the compositor may
/// acknowledge the requested state in an XDG/XWayland configure. The caller
/// must also project any synchronous geometry carried by that transition.
/// Layout is urgent because delaying it behind an existing animation would
/// leave protocol state and fullscreen geometry out of sync.
pub(crate) fn apply_fullscreen_request(
    core: &mut crate::core_state::CoreState,
    work: &mut crate::core_state::PendingWork,
    bar: &mut crate::bar::BarState,
    win: WindowId,
    fullscreen: bool,
) -> Option<crate::client::mode::FullscreenTransition> {
    let transition = core.model.set_fullscreen(win, fullscreen)?;

    if transition.changed() {
        work.layout.mark_monitor_urgent(transition.monitor_id);
        bar.invalidate_content();
    }
    Some(transition)
}

/// Commit a client maximize request to authoritative WM state.
pub(crate) fn apply_maximized_request(
    core: &mut crate::core_state::CoreState,
    work: &mut crate::core_state::PendingWork,
    bar: &mut crate::bar::BarState,
    win: WindowId,
    maximized: bool,
) -> Option<crate::client::mode::ClientMaximizeIntentTransition> {
    let transition = core.model.apply_client_maximize_intent(win, maximized)?;
    if transition.changed() {
        work.layout.mark_monitor_urgent(transition.monitor_id);
        bar.invalidate_content();
    }
    Some(transition)
}

/// Immediately project geometry that must accompany a fullscreen state
/// configure.
///
/// In particular, native clients must receive the restored floating size in
/// the same dispatch as the unfullscreen state. Deferring that resize until
/// layout would let a final fullscreen-sized commit look authoritative after
/// the model had already returned to floating mode.
pub(crate) fn apply_fullscreen_geometry(
    core_view: &crate::core_state::CoreState,
    state: &mut crate::backend::wayland::compositor::WaylandNativeState,
    win: WindowId,
    transition: crate::client::mode::FullscreenTransition,
) {
    apply_transition_geometry(core_view, state, win, transition.presentation_rect());
}

/// Project geometry carried by a synchronous maximize transition.
pub(crate) fn apply_maximized_geometry(
    core_view: &crate::core_state::CoreState,
    state: &mut crate::backend::wayland::compositor::WaylandNativeState,
    win: WindowId,
    transition: crate::client::mode::ClientMaximizeIntentTransition,
) {
    apply_transition_geometry(core_view, state, win, transition.presentation_rect());
}

/// Resize `win` to the rectangle its presentation transition prescribes.
fn apply_transition_geometry(
    core_view: &crate::core_state::CoreState,
    state: &mut crate::backend::wayland::compositor::WaylandNativeState,
    win: WindowId,
    rect: Option<crate::types::Rect>,
) {
    if let Some(rect) = rect {
        state.resize_window(core_view, win, rect);
    }
}

/// Pointer motion data queued from backend input sources.
///
/// Backends must not update compositor pointer location before this command is
/// processed. Wayland pointer constraints can only be applied correctly when
/// the original motion and the current pointer location are evaluated together.
#[derive(Debug)]
pub enum PointerMotionCommand {
    Relative {
        dx: f64,
        dy: f64,
        dx_unaccel: f64,
        dy_unaccel: f64,
        time: InputTime,
    },
    Absolute {
        x: f64,
        y: f64,
        time: InputTime,
    },
    Warp {
        x: f64,
        y: f64,
        time: InputTime,
    },
    Refresh {
        time: InputTime,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct PointerButtonCommand {
    pub code: u32,
    pub state: smithay::backend::input::ButtonState,
    pub time: InputTime,
}

#[derive(Debug, Clone, Copy)]
pub struct PointerAxis {
    pub amount: Option<f64>,
    pub v120: Option<f64>,
    pub relative_direction: smithay::backend::input::AxisRelativeDirection,
}

#[derive(Debug, Clone, Copy)]
pub struct PointerAxisCommand {
    pub source: smithay::backend::input::AxisSource,
    pub horizontal: PointerAxis,
    pub vertical: PointerAxis,
    pub time: InputTime,
}

/// Parameters for mapping a new window into the WM.
#[derive(Debug)]
pub struct MapWindowParams {
    pub win: WindowId,
    pub properties: crate::client::WindowProperties,
    pub initial_geo: Option<crate::types::Rect>,
    /// Whether the initial x/y came from an explicit X11 USPosition or
    /// PPosition hint. Native Wayland toplevel positions are always
    /// compositor-owned.
    pub initial_position_is_explicit: bool,
    pub launch_pid: Option<u32>,
    pub launch_startup_id: Option<String>,
    pub x11_hints: Option<x11rb::properties::WmHints>,
    pub x11_size_hints: Option<x11rb::properties::WmSizeHints>,
    pub parent: Option<WindowId>,
    pub is_modal: bool,
}

/// Commands sent from the Wayland compositor to the core Window Manager.
#[derive(Debug)]
pub enum WmCommand {
    /// Request focus for a specific window.
    FocusWindow(WindowId),
    /// Raise a window in the Z-order.
    RaiseWindow(WindowId),
    /// Map a new window that was just created.
    MapWindow(MapWindowParams),
    /// Unmap/destroy a window.
    UnmapWindow(WindowId),
    /// Stop managing a window (e.g. it was closed).
    UnmanageWindow(WindowId),
    /// Request activation with an xdg-activation token.
    ActivateWindow(WindowId),
    /// Activate a window from an explicit external request such as a
    /// foreign-toplevel client or an Xwayland `_NET_ACTIVE_WINDOW` message.
    ///
    /// Unlike [`Self::ActivateWindow`], this restores minimized windows and
    /// always reveals the window's tags instead of marking an invisible target
    /// urgent.
    ActivateExplicit(WindowId),
    /// Pointer motion event.
    PointerMotion(PointerMotionCommand),
    /// Pointer button event.
    PointerButton(PointerButtonCommand),
    /// Pointer axis event.
    PointerAxis(PointerAxisCommand),
    /// Request an interactive move drag.
    BeginMove(WindowId),
    /// Request an interactive resize drag.
    BeginResize {
        win: WindowId,
        dir: crate::types::ResizeDirection,
    },
    /// Cancel any compositor-driven move or resize interaction.
    CancelInteractiveDrag(crate::core_state::DragCancelReason),
    /// Update a window's properties (title, class, etc.).
    UpdateProperties {
        win: WindowId,
        properties: crate::client::WindowProperties,
    },
    /// Update the backend-neutral transient-parent relationship.
    UpdateTransientFor {
        win: WindowId,
        parent: Option<WindowId>,
    },
    SetModal {
        win: WindowId,
        modal: bool,
    },
    /// Reconcile one complete XWayland policy snapshot.
    UpdateXWaylandPolicy {
        win: WindowId,
        update: crate::backend::x11::policy::XWaylandPolicyUpdate,
    },
    UpdateXWaylandDecorations {
        win: WindowId,
        decorated: bool,
    },
    /// The configure mask remains intact until the WM can resolve omitted
    /// coordinates and dimensions against its current geometry.
    ConfigureXWaylandWindow {
        win: WindowId,
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
    },
    /// Observe a native Wayland surface's committed size and the configure it
    /// answered. This is never an X11 client resize request.
    ObserveCommittedSize {
        win: WindowId,
        size: crate::types::Size,
        /// Serial of the xdg configure acknowledged by the surface commit this
        /// observation reports. `None` means there is no outstanding xdg
        /// configure transaction.
        acknowledged_configure: Option<smithay::utils::Serial>,
    },
    /// Request to change a window's maximized state.
    SetMaximized {
        win: WindowId,
        maximized: bool,
    },
    /// Request to change a window's fullscreen state.
    SetFullscreen {
        win: WindowId,
        fullscreen: bool,
    },
    /// Request to change a window's minimized/hidden state.
    SetMinimized {
        win: WindowId,
        minimized: bool,
    },
    /// Gracefully close a window (WM-initiated, e.g. from
    /// wlr-foreign-toplevel-management's `close` request).
    CloseWindow(WindowId),
    /// Request to show a scratchpad by name.
    ShowScratchpad(String),
    /// Update a window's floating geometry.
    SetWindowGeometry {
        win: WindowId,
        rect: crate::types::Rect,
    },
    /// Request a space sync (refresh layout and visibility).
    RequestSpaceSync,
    /// Request a bar redraw.
    RequestBarRedraw,
    /// Clear seat focus if the window still holds it.
    ///
    /// Deferred out of protocol destructors: when a client disconnects, its
    /// resources are torn down while the client is already detached, and
    /// sending `wl_keyboard.leave` from `destroyed` would target a dead client.
    ClearSeatFocusIfFocused(WindowId),
    /// Request to restore focus (e.g. after an overlay closed).
    RestoreFocus,
    /// Re-read layer-shell exclusive zones for every output and refresh each
    /// monitor's `available_rect`, `work_rect` and bar position. Triggers a
    /// layout pass and bar redraw if any monitor changed.
    SyncLayerExclusiveZones,
    /// Select a tag/workspace on a specific monitor by name and tag index (0-indexed).
    SelectTag {
        monitor_name: String,
        tag_index: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::{apply_fullscreen_request, apply_maximized_request};
    use crate::bar::BarState;
    use crate::core_state::{CoreState, PendingWork};
    use crate::test_support::{add_client, push_monitor, push_monitor_with};
    use crate::types::{Client, ClientPlacement, Rect, WindowId};

    #[test]
    fn fullscreen_request_updates_authoritative_state_before_acknowledgement() {
        let mut core = CoreState::default();
        let monitor_id = push_monitor(&mut core.model);
        let win = WindowId(40);
        add_client(
            &mut core.model,
            monitor_id,
            Client {
                win,
                ..Client::default()
            },
        );
        let mut work = PendingWork::default();
        work.layout.clear();
        let mut bar = BarState::default();

        assert!(apply_fullscreen_request(&mut core, &mut work, &mut bar, win, true).is_some());

        assert!(core.model.client(win).unwrap().mode().is_true_fullscreen());
        assert!(work.layout.is_pending());
        assert!(work.layout.is_urgent());
        assert!(bar.needs_redraw());
    }

    #[test]
    fn fullscreen_request_rejects_unknown_window_without_side_effects() {
        let mut core = CoreState::default();
        let mut work = PendingWork::default();
        work.layout.clear();
        let mut bar = BarState::default();

        assert!(
            apply_fullscreen_request(&mut core, &mut work, &mut bar, WindowId(404), true).is_none()
        );
        assert!(!work.layout.is_pending());
        assert!(!bar.needs_redraw());
    }

    #[test]
    fn maximize_request_updates_model_and_schedules_projection_atomically() {
        let mut core = CoreState::default();
        let monitor_id = push_monitor(&mut core.model);
        let win = WindowId(42);
        let mut client = Client {
            win,
            ..Client::default()
        };
        client.set_placement(ClientPlacement::Floating);
        add_client(&mut core.model, monitor_id, client);
        let mut work = PendingWork::default();
        work.layout.clear();
        let mut bar = BarState::default();

        assert!(apply_maximized_request(&mut core, &mut work, &mut bar, win, true).is_some());

        let mode = core.model.client(win).unwrap().mode();
        assert!(mode.is_normal_tiling());
        assert_eq!(core.model.client_protocol_maximized(win), Some(true));
        assert!(work.layout.is_pending());
        assert!(work.layout.is_urgent());
        assert!(bar.needs_redraw());
    }

    #[test]
    fn unfullscreen_request_restores_floating_geometry_before_layout() {
        let mut core = CoreState::default();
        let monitor_id = push_monitor_with(&mut core.model, |monitor| {
            monitor.monitor_rect = Rect::new(0, 0, 1920, 1080);
            monitor.available_rect = Rect::new(0, 0, 1920, 1080);
        });
        let win = WindowId(41);
        let floating_rect = Rect::new(200, 150, 960, 540);
        let fullscreen_rect = Rect::new(0, 0, 1920, 1080);
        let mut client = Client {
            win,
            geo: floating_rect,
            old_geo: floating_rect,
            border_width: 2,
            old_border_width: 2,
            ..Client::default()
        };
        client.set_placement(ClientPlacement::Floating);
        add_client(&mut core.model, monitor_id, client);
        let mut work = PendingWork::default();
        let mut bar = BarState::default();

        assert!(apply_fullscreen_request(&mut core, &mut work, &mut bar, win, true).is_some());
        core.model.record_client_geometry(win, fullscreen_rect);
        assert!(apply_fullscreen_request(&mut core, &mut work, &mut bar, win, false).is_some());

        let client = core.model.client(win).unwrap();
        assert!(client.mode().is_normal_floating());
        assert_eq!(client.geo, floating_rect);
        assert_eq!(client.saved_floating_rect(), Some(floating_rect));
    }
}
