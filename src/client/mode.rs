//! Backend-neutral presentation-mode transactions.
//!
//! Each transaction resolves the client and its monitor exactly once, commits
//! the complete authoritative model change, and returns an owned snapshot for
//! backend I/O, layout scheduling, and animation after the model borrow ends.

use crate::layouts::PresentationMode;
use crate::model::WmModel;
use crate::types::{Client, ClientPlacement, Monitor, MonitorId, Rect, WindowId};

/// Presentation state requested by a client before its backend has completed
/// the authoritative window-management transaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InitialPresentationIntent {
    pub fullscreen: bool,
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "the transition contains required backend and scheduling work"]
pub(crate) struct FullscreenTransition {
    pub monitor_id: MonitorId,
    pub change: FullscreenChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FullscreenChange {
    Unchanged,
    Entered {
        monitor_rect: Rect,
        projection: FullscreenEntryProjection,
    },
    Exited {
        restore_rect: Option<Rect>,
    },
    FakeEntered {
        restore_rect: Option<Rect>,
    },
    /// Fake-fullscreen policy changed without advertising any new protocol
    /// state. Used when arming or disarming while the client is windowed.
    PolicyChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FullscreenEntryProjection {
    Animated,
    BackendOnly,
}

impl FullscreenTransition {
    pub(crate) fn changed(self) -> bool {
        self.change != FullscreenChange::Unchanged
    }

    pub(crate) fn presentation_rect(self) -> Option<Rect> {
        match self.change {
            FullscreenChange::Entered { monitor_rect, .. } => Some(monitor_rect),
            FullscreenChange::Exited { restore_rect }
            | FullscreenChange::FakeEntered { restore_rect } => restore_rect,
            FullscreenChange::Unchanged | FullscreenChange::PolicyChanged => None,
        }
    }

    pub(crate) fn entered(self) -> bool {
        matches!(self.change, FullscreenChange::Entered { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "the transition contains required geometry and scheduling work"]
pub(crate) struct MaximizedTransition {
    pub monitor_id: MonitorId,
    pub change: MaximizedChange,
}

/// Visible effect of a maximize-state change. A fullscreen client only has
/// its restore mode updated, which is `Unchanged` from the outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaximizedChange {
    Unchanged,
    Entered { work_rect: Rect },
    Exited { restore_rect: Option<Rect> },
}

impl MaximizedChange {
    pub(crate) fn changed(self) -> bool {
        self != Self::Unchanged
    }

    pub(crate) fn presentation_rect(self) -> Option<Rect> {
        match self {
            Self::Entered { work_rect } => Some(work_rect),
            Self::Exited { restore_rect } => restore_rect,
            Self::Unchanged => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "client maximize intent requires geometry, layout, and protocol projection"]
pub(crate) struct ClientMaximizeIntentTransition {
    pub monitor_id: MonitorId,
    pub outcome: ClientMaximizeIntentOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientMaximizeIntentOutcome {
    Placement {
        placement: ClientPlacement,
        changed: bool,
        visible_restore_rect: Option<Rect>,
    },
    FloatingPresentation(MaximizedChange),
    Rejected,
}

impl ClientMaximizeIntentTransition {
    pub(crate) fn changed(self) -> bool {
        match self.outcome {
            ClientMaximizeIntentOutcome::Placement { changed, .. } => changed,
            ClientMaximizeIntentOutcome::FloatingPresentation(change) => change.changed(),
            ClientMaximizeIntentOutcome::Rejected => false,
        }
    }

    pub(crate) fn entered_floating_presentation(self) -> bool {
        matches!(
            self.outcome,
            ClientMaximizeIntentOutcome::FloatingPresentation(MaximizedChange::Entered { .. })
        )
    }

    pub(crate) fn presentation_rect(self) -> Option<Rect> {
        match self.outcome {
            ClientMaximizeIntentOutcome::Placement {
                visible_restore_rect,
                ..
            } => visible_restore_rect,
            ClientMaximizeIntentOutcome::FloatingPresentation(change) => change.presentation_rect(),
            ClientMaximizeIntentOutcome::Rejected => None,
        }
    }
}

/// Geometry a client leaving fullscreen or maximization returns to: the work
/// area when still maximized, its restored floating rectangle when floating,
/// and nothing when the layout owns it.
fn restore_rect_after_leaving(client: &mut Client, work_rect: Rect) -> Option<Rect> {
    if client.mode().is_maximized() {
        Some(work_rect)
    } else if client.placement() == ClientPlacement::Floating {
        let restore_rect = crate::client::geometry::resolve_floating_transition(
            client,
            work_rect,
            crate::client::geometry::FloatingGeometryIntent::RestoreOrCenter,
            client.border_width,
        );
        client.update_geometry(restore_rect);
        Some(restore_rect)
    } else {
        None
    }
}

/// Enter real fullscreen while preserving the presentation and floating
/// geometry to restore later.
fn enter_real_fullscreen(
    client: &mut Client,
    monitor_rect: Rect,
    work_rect: Rect,
) -> FullscreenChange {
    let previous_mode = client.mode();
    if previous_mode.is_normal_floating() {
        client.save_floating_geometry(client.geo, work_rect);
    }
    let projection = if previous_mode.is_normal_floating() && !previous_mode.is_fake_fullscreen() {
        FullscreenEntryProjection::BackendOnly
    } else {
        FullscreenEntryProjection::Animated
    };
    client.enter_fullscreen();
    client.save_border_width();
    client.border_width = 0;
    FullscreenChange::Entered {
        monitor_rect,
        projection,
    }
}

/// Leave real fullscreen and restore the base presentation/border.
fn leave_real_fullscreen(client: &mut Client, work_rect: Rect) -> Option<Rect> {
    client.restore_mode();
    client.restore_border_width();
    restore_rect_after_leaving(client, work_rect)
}

/// Whether the application should perceive its window as maximized.
///
/// In a tiling presentation the compositor owns the size and the
/// maximize/restore control is used as the tile/float switch, so every tiled
/// window is presented as maximized (the same lie Hyprland uses for CSD
/// suppression). This is intentional protocol compatibility, not a geometry
/// claim — it must always be accompanied by a positive size.
///
/// In a global floating presentation the window is free-positioned, so
/// maximization retains its literal full-work-area meaning for whichever
/// placement it has.
pub(crate) fn protocol_maximized(monitor: &Monitor, client: &Client) -> bool {
    if monitor.current_layout() == PresentationMode::Floating {
        client.mode().has_maximized_presentation()
    } else {
        client.placement() == ClientPlacement::Tiling
    }
}

/// Whether the application should be told its edges are tiled.
///
/// True only for a window that is actually in the tiling placement of a
/// non-floating presentation. Floating windows are never tiled, even on a
/// monitor whose layout is floating.
pub(crate) fn protocol_tiled(monitor: &Monitor, client: &Client) -> bool {
    monitor.current_layout() != PresentationMode::Floating
        && client.placement() == ClientPlacement::Tiling
}

/// Reach a client through the monitor already resolved as its owner.
fn owned_client_mut(monitor: &mut Monitor, win: WindowId) -> &mut Client {
    monitor
        .client_mut(win)
        .expect("monitor was resolved as the client's owner")
}

/// Commit the client-local portion of a maximize-state change.
fn set_client_maximized(client: &mut Client, work_rect: Rect, maximized: bool) -> MaximizedChange {
    let previous_mode = client.mode();
    client.set_maximized_presentation(maximized);
    let current_mode = client.mode();

    if current_mode == previous_mode || current_mode.is_true_fullscreen() {
        MaximizedChange::Unchanged
    } else if current_mode.is_maximized() {
        MaximizedChange::Entered { work_rect }
    } else {
        MaximizedChange::Exited {
            restore_rect: restore_rect_after_leaving(client, work_rect),
        }
    }
}

fn set_fullscreen_on(
    monitor: &mut Monitor,
    win: WindowId,
    fullscreen: bool,
) -> FullscreenTransition {
    let monitor_id = monitor.id();
    let monitor_rect = monitor.monitor_rect;
    let work_rect = monitor.work_rect();
    let client = owned_client_mut(monitor, win);
    let mode = client.mode();

    let change = if fullscreen {
        if mode.is_fullscreen() {
            FullscreenChange::Unchanged
        } else if mode.is_fake_armed() {
            // Keep the current geometry and any saved floating rectangle.
            client.enter_fake_fullscreen();
            FullscreenChange::FakeEntered { restore_rect: None }
        } else {
            enter_real_fullscreen(client, monitor_rect, work_rect)
        }
    } else if mode.is_true_fullscreen() {
        FullscreenChange::Exited {
            restore_rect: leave_real_fullscreen(client, work_rect),
        }
    } else if mode.is_fake_fullscreen() {
        client.arm_fake_fullscreen();
        FullscreenChange::Exited {
            // The window already occupies the right geometry. A free-positioned
            // client can receive that size with the windowed protocol state.
            restore_rect: mode.is_free_positioned().then_some(client.geo),
        }
    } else {
        FullscreenChange::Unchanged
    };

    FullscreenTransition { monitor_id, change }
}

fn set_maximized_on(monitor: &mut Monitor, win: WindowId, maximized: bool) -> MaximizedTransition {
    let monitor_id = monitor.id();
    let work_rect = monitor.work_rect();
    let change = set_client_maximized(owned_client_mut(monitor, win), work_rect, maximized);
    MaximizedTransition { monitor_id, change }
}

fn apply_maximize_intent_on(
    monitor: &mut Monitor,
    win: WindowId,
    maximized: bool,
) -> ClientMaximizeIntentTransition {
    let monitor_id = monitor.id();
    let floating_presentation = monitor.current_layout() == PresentationMode::Floating;
    let work_rect = monitor.work_rect();
    let client = owned_client_mut(monitor, win);

    let rejected = client.is_fixed_size || client.transient_for.is_some() || client.is_scratchpad();
    if maximized && rejected {
        return ClientMaximizeIntentTransition {
            monitor_id,
            outcome: ClientMaximizeIntentOutcome::Rejected,
        };
    }

    if floating_presentation {
        let was_client_maximized = client.mode().has_maximized_presentation();
        if maximized && !was_client_maximized && !client.mode().is_true_fullscreen() {
            // Global floating presentation makes even persistently tiled
            // clients free-positioned, so literal maximization must save
            // their current visible rectangle too.
            client.save_floating_geometry(client.geo, work_rect);
        }
        let mut change = set_client_maximized(client, work_rect, maximized);
        if change == (MaximizedChange::Exited { restore_rect: None }) {
            let restore_rect = crate::client::geometry::resolve_floating_transition(
                client,
                work_rect,
                crate::client::geometry::FloatingGeometryIntent::RestoreOrCenter,
                client.border_width,
            );
            client.update_geometry(restore_rect);
            change = MaximizedChange::Exited {
                restore_rect: Some(restore_rect),
            };
        }
        if matches!(change, MaximizedChange::Entered { .. }) {
            monitor.raise_client(win);
        }
        return ClientMaximizeIntentTransition {
            monitor_id,
            outcome: ClientMaximizeIntentOutcome::FloatingPresentation(change),
        };
    }

    let target = if maximized {
        ClientPlacement::Tiling
    } else {
        ClientPlacement::Floating
    };
    let before_mode = client.mode();
    let before_geo = client.geo;
    let before_border = client.border_width;

    // A client-maximized presentation can survive a layout-presentation
    // switch. Once tiling is available, collapse it into the tiled policy before
    // applying the new intent.
    if before_mode.has_maximized_presentation() {
        client.set_maximized_presentation(false);
    }

    let mut visible_restore_rect = None;
    match target {
        ClientPlacement::Tiling => {
            if client.placement() == ClientPlacement::Floating {
                if client.mode().is_normal_floating() {
                    client.save_floating_geometry(client.geo, work_rect);
                }
                client.set_placement(ClientPlacement::Tiling);
            }
        }
        ClientPlacement::Floating => {
            if client.placement() != ClientPlacement::Floating {
                let restored = crate::client::geometry::resolve_floating_transition(
                    client,
                    work_rect,
                    crate::client::geometry::FloatingGeometryIntent::RestoreOrCenter,
                    client.restored_border_width(),
                );
                client.set_placement(ClientPlacement::Floating);
                client.save_floating_geometry(restored, work_rect);
                if client.mode().is_normal_floating() {
                    client.restore_border_width();
                    client.update_geometry(restored);
                    visible_restore_rect = Some(restored);
                }
            } else if client.mode().is_normal_floating() {
                visible_restore_rect = Some(client.geo);
            }
        }
    }

    ClientMaximizeIntentTransition {
        monitor_id,
        outcome: ClientMaximizeIntentOutcome::Placement {
            placement: target,
            changed: client.mode() != before_mode
                || client.geo != before_geo
                || client.border_width != before_border,
            visible_restore_rect,
        },
    }
}

impl WmModel {
    /// Apply coalesced initial presentation intent after rules and backend
    /// placement policy has established the client's restore mode.
    pub(crate) fn apply_initial_presentation_intent(
        &mut self,
        win: WindowId,
        intent: InitialPresentationIntent,
    ) {
        let Some(monitor) = self.client_owner_mut(win) else {
            return;
        };
        // Maximization establishes the mode restored after fullscreen, so it
        // must be applied first regardless of protocol request ordering.
        if intent.maximized {
            let _ = apply_maximize_intent_on(monitor, win, true);
        }
        if intent.fullscreen {
            let _ = set_fullscreen_on(monitor, win, true);
        }
    }

    /// Whether the application should perceive `win` as maximized.
    ///
    /// Callers already holding a [`crate::model::ClientView`] use
    /// [`protocol_maximized`] directly.
    pub(crate) fn client_protocol_maximized(&self, win: WindowId) -> Option<bool> {
        let view = self.client_view(win)?;
        Some(protocol_maximized(view.monitor, view.client))
    }

    /// Apply an application fullscreen request through the per-window fake
    /// fullscreen policy.
    ///
    /// A client request while fake fullscreen is armed enters fake active
    /// fullscreen instead of real fullscreen. An unfullscreen request keeps
    /// the policy armed so the next request is intercepted again.
    pub(crate) fn set_fullscreen(
        &mut self,
        win: WindowId,
        fullscreen: bool,
    ) -> Option<FullscreenTransition> {
        Some(set_fullscreen_on(
            self.client_owner_mut(win)?,
            win,
            fullscreen,
        ))
    }

    /// Toggle the per-window fake-fullscreen policy.
    ///
    /// * Windowed: arm or disarm the policy without touching protocol state.
    /// * Real fullscreen: switching the policy on demotes the window to fake
    ///   active fullscreen immediately.
    /// * Fake active fullscreen: switching the policy off promotes the window
    ///   back to real fullscreen so the application stays fullscreen.
    pub(crate) fn toggle_fake_fullscreen(&mut self, win: WindowId) -> Option<FullscreenTransition> {
        let monitor = self.client_owner_mut(win)?;
        let monitor_id = monitor.id();
        let monitor_rect = monitor.monitor_rect;
        let work_rect = monitor.work_rect();
        let client = owned_client_mut(monitor, win);
        let mode = client.mode();

        let change = if mode.is_fake_fullscreen() {
            enter_real_fullscreen(client, monitor_rect, work_rect)
        } else if mode.is_true_fullscreen() {
            let restore_rect = leave_real_fullscreen(client, work_rect);
            client.save_border_width();
            client.enter_fake_fullscreen();
            FullscreenChange::FakeEntered { restore_rect }
        } else if mode.is_fake_armed() {
            client.restore_mode();
            FullscreenChange::PolicyChanged
        } else {
            client.arm_fake_fullscreen();
            FullscreenChange::PolicyChanged
        };

        Some(FullscreenTransition { monitor_id, change })
    }

    /// Interpret an application's maximize/restore control.
    ///
    /// In tiling presentations it controls the tiled/floating policy. In the
    /// global floating presentation it controls a literal work-area maximize.
    pub(crate) fn apply_client_maximize_intent(
        &mut self,
        win: WindowId,
        maximized: bool,
    ) -> Option<ClientMaximizeIntentTransition> {
        Some(apply_maximize_intent_on(
            self.client_owner_mut(win)?,
            win,
            maximized,
        ))
    }

    /// Collapse literal client maximization into the tiled policy when a
    /// monitor leaves the global floating presentation.
    pub(crate) fn reconcile_client_maximization_for_tiling(
        &mut self,
        monitor_id: MonitorId,
    ) -> Vec<WindowId> {
        let Some(monitor) = self.monitors.get_mut(monitor_id) else {
            return Vec::new();
        };
        let work_rect = monitor.work_rect();
        let changed: Vec<WindowId> = monitor
            .clients()
            .values()
            .filter(|client| client.mode().has_maximized_presentation())
            .map(|client| client.win)
            .collect();

        for &win in &changed {
            let client = owned_client_mut(monitor, win);
            let _ = set_client_maximized(client, work_rect, false);
            client.set_placement(ClientPlacement::Tiling);
        }
        changed
    }

    /// Leave the client's maximized presentation.
    pub(crate) fn leave_maximized(&mut self, win: WindowId) -> Option<MaximizedTransition> {
        let monitor = self.client_owner_mut(win)?;
        if !owned_client_mut(monitor, win).mode().is_maximized() {
            return None;
        }
        if monitor.current_layout() != PresentationMode::Floating {
            return Some(set_maximized_on(monitor, win, false));
        }
        let intent = apply_maximize_intent_on(monitor, win, false);
        match intent.outcome {
            ClientMaximizeIntentOutcome::FloatingPresentation(change) => {
                Some(MaximizedTransition {
                    monitor_id: intent.monitor_id,
                    change,
                })
            }
            _ => unreachable!("floating presentation must use literal client maximization"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MonitorBuilder;
    use crate::types::{Client, ClientMode};

    fn model_with_client(mode: ClientMode) -> (WmModel, WindowId, MonitorId) {
        let mut model = WmModel::default();
        let monitor_id = model.monitors.push(
            MonitorBuilder::new()
                .rect(Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1080))
                .build(),
        );
        let win = WindowId(1);
        let mut client = Client {
            win,
            border_width: 2,
            old_border_width: 2,
            geo: Rect::new(10, 20, 800, 600),
            old_geo: Rect::new(30, 40, 640, 480),
            ..Client::default()
        };
        client.set_mode_for_test(mode);
        assert!(model.add_client(monitor_id, client));
        (model, win, monitor_id)
    }

    #[test]
    fn fake_fullscreen_policy_arms_without_sending_protocol_state() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let original = model.client(win).unwrap().geo;
        model.client_mut(win).unwrap().border_width = 7;

        let transition = model.toggle_fake_fullscreen(win).unwrap();

        assert_eq!(
            transition,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::PolicyChanged,
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_fake_armed());
        assert!(!client.mode().is_fullscreen());
        assert_eq!(client.geo, original);
        assert_eq!(client.border_width, 7);
    }

    #[test]
    fn armed_policy_intercepts_the_next_client_fullscreen_request() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let original = model.client(win).unwrap().geo;
        model.client_mut(win).unwrap().border_width = 7;
        let _ = model.toggle_fake_fullscreen(win).unwrap();

        let entered = model.set_fullscreen(win, true).unwrap();

        assert_eq!(
            entered,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::FakeEntered { restore_rect: None },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_fake_fullscreen());
        assert_eq!(client.geo, original);
        assert_eq!(client.border_width, 7);
        assert!(!model.set_fullscreen(win, true).unwrap().changed());

        let exited = model.set_fullscreen(win, false).unwrap();

        assert_eq!(
            exited,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Exited {
                    restore_rect: Some(original)
                },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_fake_armed());
        assert_eq!(client.geo, original);

        let disarmed = model.toggle_fake_fullscreen(win).unwrap();
        assert_eq!(
            disarmed,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::PolicyChanged,
            }
        );
        assert!(model.client(win).unwrap().mode().is_normal_floating());
    }

    #[test]
    fn fake_fullscreen_preserves_the_size_a_maximized_window_restores_to() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let monitor = model.monitor_mut(monitor_id).unwrap();
        monitor.per_tag_state().presentation = PresentationMode::Floating;
        let work_rect = monitor.work_rect();
        let original = model.client(win).unwrap().geo;
        let _ = model.apply_client_maximize_intent(win, true).unwrap();
        model.record_client_geometry(win, work_rect);

        let _ = model.toggle_fake_fullscreen(win).unwrap();
        let _ = model.set_fullscreen(win, true).unwrap();
        assert!(model.client(win).unwrap().mode().is_maximized());
        model.record_client_geometry(win, work_rect);
        let _ = model.set_fullscreen(win, false).unwrap();
        let _ = model.apply_client_maximize_intent(win, true).unwrap();
        let restored = model.apply_client_maximize_intent(win, false).unwrap();

        assert_eq!(restored.presentation_rect(), Some(original));
        let client = model.client(win).unwrap();
        assert_eq!(client.geo, original);
        assert!(client.mode().is_fake_armed());
    }

    #[test]
    fn fake_fullscreen_preserves_a_snap_and_its_unsnapped_geometry() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let work_rect = model.monitor(monitor_id).unwrap().work_rect();
        let floating = model.client(win).unwrap().geo;
        let snapped = Rect::new(work_rect.x, work_rect.y, work_rect.w / 2, work_rect.h);
        let client = model.client_mut(win).unwrap();
        client.save_floating_geometry(floating, work_rect);
        client.snap_status = crate::types::SnapPosition::Left;
        client.update_geometry(snapped);

        let _ = model.toggle_fake_fullscreen(win).unwrap();
        let _ = model.set_fullscreen(win, true).unwrap();
        let exited = model.set_fullscreen(win, false).unwrap();

        assert_eq!(exited.presentation_rect(), Some(snapped));
        let client = model.client(win).unwrap();
        assert_eq!(client.geo, snapped);
        assert_eq!(client.saved_floating_rect(), Some(floating));
    }

    #[test]
    fn leaving_maximized_keeps_active_fake_fullscreen_and_restores_geometry() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::tiled());
        let monitor = model.monitor_mut(monitor_id).unwrap();
        monitor.per_tag_state().presentation = PresentationMode::Floating;
        let work_rect = monitor.work_rect();
        let original = model.client(win).unwrap().geo;
        let _ = model.toggle_fake_fullscreen(win).unwrap();
        let _ = model.set_fullscreen(win, true).unwrap();

        let entered = model.apply_client_maximize_intent(win, true).unwrap();
        assert_eq!(entered.presentation_rect(), Some(work_rect));
        model.record_client_geometry(win, work_rect);
        let left = model.leave_maximized(win).unwrap();
        assert_eq!(left.change.presentation_rect(), Some(original));
        let client = model.client(win).unwrap();
        assert_eq!(client.geo, original);
        assert!(client.mode().is_fake_fullscreen());
        assert!(client.mode().is_normal_tiling());
        assert_eq!(model.client_protocol_maximized(win), Some(false));
    }

    #[test]
    fn toggling_fake_off_promotes_active_fake_to_real_fullscreen() {
        let (mut model, win, monitor_id) =
            model_with_client(ClientMode::tiled().as_fake_fullscreen());
        model.client_mut(win).unwrap().border_width = 7;

        let transition = model.toggle_fake_fullscreen(win).unwrap();

        assert_eq!(
            transition,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Entered {
                    monitor_rect: Rect::new(0, 0, 1920, 1080),
                    projection: FullscreenEntryProjection::Animated,
                },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_true_fullscreen());
        assert_eq!(client.border_width, 0);
    }

    #[test]
    fn toggling_fake_on_during_real_fullscreen_demotes_immediately() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::tiled());
        let _ = model.set_fullscreen(win, true).unwrap();

        let transition = model.toggle_fake_fullscreen(win).unwrap();

        assert_eq!(
            transition,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::FakeEntered { restore_rect: None },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_fake_fullscreen());
        assert!(!client.mode().is_true_fullscreen());
        assert_eq!(client.border_width, 2);
    }

    #[test]
    fn fullscreen_transaction_returns_backend_snapshot_and_saves_border() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::tiled());

        let transition = model.set_fullscreen(win, true).unwrap();

        assert_eq!(
            transition,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Entered {
                    monitor_rect: Rect::new(0, 0, 1920, 1080),
                    projection: FullscreenEntryProjection::Animated,
                },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_true_fullscreen());
        assert_eq!(client.border_width, 0);
        assert_eq!(client.old_border_width, 2);
    }

    #[test]
    fn fullscreen_transaction_is_idempotent() {
        let (mut model, win, _) = model_with_client(ClientMode::tiled());
        assert!(model.set_fullscreen(win, true).unwrap().changed());
        assert!(!model.set_fullscreen(win, true).unwrap().changed());
    }

    #[test]
    fn unfullscreen_transaction_restores_placement_and_border() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::tiled());
        let _ = model.set_fullscreen(win, true).unwrap();

        let transition = model.set_fullscreen(win, false).unwrap();

        assert_eq!(
            transition,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Exited { restore_rect: None },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_normal_tiling());
        assert_eq!(client.border_width, 2);
    }

    #[test]
    fn unfullscreen_atomically_restores_saved_floating_geometry() {
        let floating_rect = Rect::new(10, 20, 800, 600);
        let fullscreen_rect = Rect::new(0, 0, 1920, 1080);
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());

        let entered = model.set_fullscreen(win, true).unwrap();
        assert_eq!(
            entered,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Entered {
                    monitor_rect: fullscreen_rect,
                    projection: FullscreenEntryProjection::BackendOnly,
                },
            }
        );
        model
            .client_mut(win)
            .unwrap()
            .update_geometry(fullscreen_rect);

        let exited = model.set_fullscreen(win, false).unwrap();

        assert_eq!(
            exited,
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Exited {
                    restore_rect: Some(floating_rect)
                },
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_normal_floating());
        assert_eq!(client.geo, floating_rect);
        assert_eq!(client.old_geo, fullscreen_rect);
        assert_eq!(client.saved_floating_rect(), Some(floating_rect));
    }

    #[test]
    fn active_fake_fullscreen_ignores_client_fullscreen_requests() {
        let (mut model, win, _) = model_with_client(ClientMode::tiled().as_fake_fullscreen());

        let transition = model.set_fullscreen(win, true).unwrap();

        assert!(!transition.changed());
        assert!(model.client(win).unwrap().mode().is_fake_fullscreen());
        assert!(!model.client(win).unwrap().mode().is_true_fullscreen());
    }

    #[test]
    fn leaving_fake_fullscreen_does_not_restore_an_unrelated_border_snapshot() {
        let (mut model, win, _) = model_with_client(ClientMode::tiled().as_fake_fullscreen());
        let client = model.client_mut(win).unwrap();
        client.border_width = 3;
        client.old_border_width = 9;

        let _ = model.set_fullscreen(win, false).unwrap();

        assert_eq!(model.client(win).unwrap().border_width, 3);
    }

    #[test]
    fn tiled_placement_is_projected_as_client_maximized() {
        let (model, win, _) = model_with_client(ClientMode::tiled());

        assert_eq!(model.client_protocol_maximized(win), Some(true));
    }

    #[test]
    fn tiled_placement_is_tiled_and_floating_is_not() {
        let (model, tiled_win, _) = model_with_client(ClientMode::tiled());
        let view = model.client_view(tiled_win).unwrap();
        assert!(protocol_tiled(view.monitor, view.client));

        let (model, floating_win, _) = model_with_client(ClientMode::floating());
        let view = model.client_view(floating_win).unwrap();
        assert!(!protocol_tiled(view.monitor, view.client));

        // A tiling-placed window in the global floating presentation is
        // free-positioned, so it is not tiled either.
        let (mut model, tiled_win, monitor_id) = model_with_client(ClientMode::tiled());
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Floating;
        let view = model.client_view(tiled_win).unwrap();
        assert!(!protocol_tiled(view.monitor, view.client));
    }

    #[test]
    fn client_maximize_tiles_in_a_tiling_presentation() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());

        assert_eq!(
            model.apply_client_maximize_intent(win, true).unwrap(),
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::Placement {
                    placement: ClientPlacement::Tiling,
                    changed: true,
                    visible_restore_rect: None,
                },
            }
        );
        assert!(model.client(win).unwrap().mode().is_normal_tiling());
        assert_eq!(model.client_protocol_maximized(win), Some(true));
    }

    #[test]
    fn client_restore_floats_and_restores_geometry_in_a_tiling_presentation() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let floating = model.client(win).unwrap().geo;
        let _ = model.apply_client_maximize_intent(win, true).unwrap();
        model
            .client_mut(win)
            .unwrap()
            .update_geometry(Rect::new(0, 0, 1920, 1080));

        assert_eq!(
            model.apply_client_maximize_intent(win, false).unwrap(),
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::Placement {
                    placement: ClientPlacement::Floating,
                    changed: true,
                    visible_restore_rect: Some(floating),
                },
            }
        );
        assert!(model.client(win).unwrap().mode().is_normal_floating());
        assert_eq!(model.client(win).unwrap().geo, floating);
        assert_eq!(model.client_protocol_maximized(win), Some(false));
    }

    #[test]
    fn client_maximize_is_literal_in_the_global_floating_presentation() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Floating;

        assert_eq!(
            model.apply_client_maximize_intent(win, true).unwrap(),
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::FloatingPresentation(
                    MaximizedChange::Entered {
                        work_rect: Rect::new(0, 0, 1920, 1080),
                    },
                ),
            }
        );
        assert!(model.client(win).unwrap().mode().is_maximized());
        assert_eq!(model.client_protocol_maximized(win), Some(true));
    }

    #[test]
    fn global_floating_restore_preserves_tiled_placement_and_visible_geometry() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::tiled());
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Floating;
        let floating_rect = model.client(win).unwrap().geo;
        let _ = model.apply_client_maximize_intent(win, true).unwrap();
        model
            .client_mut(win)
            .unwrap()
            .update_geometry(Rect::new(0, 0, 1920, 1080));

        assert_eq!(
            model.apply_client_maximize_intent(win, false).unwrap(),
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::FloatingPresentation(
                    MaximizedChange::Exited {
                        restore_rect: Some(floating_rect),
                    },
                ),
            }
        );
        let client = model.client(win).unwrap();
        assert!(client.mode().is_normal_tiling());
        assert_eq!(client.geo, floating_rect);
        assert_eq!(model.client_protocol_maximized(win), Some(false));
    }

    #[test]
    fn fixed_size_client_rejects_tiling_maximize_intent() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        model.client_mut(win).unwrap().is_fixed_size = true;

        assert_eq!(
            model.apply_client_maximize_intent(win, true).unwrap(),
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::Rejected,
            }
        );
        assert!(model.client(win).unwrap().mode().is_normal_floating());
        assert_eq!(model.client_protocol_maximized(win), Some(false));
    }

    #[test]
    fn leaving_global_floating_collapses_client_maximize_into_tiling() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Floating;
        let _ = model.apply_client_maximize_intent(win, true).unwrap();
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Tiled;

        assert_eq!(
            model.reconcile_client_maximization_for_tiling(monitor_id),
            vec![win]
        );
        assert!(model.client(win).unwrap().mode().is_normal_tiling());
        assert_eq!(model.client_protocol_maximized(win), Some(true));
    }

    #[test]
    fn maximize_during_fullscreen_changes_the_tiling_restore_placement() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        let _ = model.set_fullscreen(win, true).unwrap();

        let transition = model.apply_client_maximize_intent(win, true).unwrap();

        assert_eq!(
            transition,
            ClientMaximizeIntentTransition {
                monitor_id,
                outcome: ClientMaximizeIntentOutcome::Placement {
                    placement: ClientPlacement::Tiling,
                    changed: true,
                    visible_restore_rect: None,
                },
            }
        );
        assert!(model.client(win).unwrap().mode().is_true_fullscreen());
        assert_eq!(
            model.set_fullscreen(win, false).unwrap(),
            FullscreenTransition {
                monitor_id,
                change: FullscreenChange::Exited { restore_rect: None },
            }
        );
    }

    #[test]
    fn leave_literal_client_maximize_restores_geometry() {
        let (mut model, win, monitor_id) = model_with_client(ClientMode::floating());
        model
            .monitor_mut(monitor_id)
            .unwrap()
            .per_tag_state()
            .presentation = crate::layouts::PresentationMode::Floating;
        let _ = model.apply_client_maximize_intent(win, true).unwrap();

        let left = model.leave_maximized(win).unwrap();

        assert!(matches!(
            left.change,
            MaximizedChange::Exited {
                restore_rect: Some(_)
            }
        ));
        assert!(model.client(win).unwrap().mode().is_normal_floating());
        assert_eq!(model.client_protocol_maximized(win), Some(false));
    }
}
