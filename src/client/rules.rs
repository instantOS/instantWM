//! Window rule application and matching logic.

use crate::client::LaunchContext;
use crate::core_state::CoreState;
use crate::core_state::WmCore;
use crate::types::{
    Client, ClientMode, ClientPlacement, MonitorId, MonitorSelector, Rect, RuleFloat, RuleGeometry,
    SizeHints, TagMask, WindowId,
};

/// Properties used for rule matching.
#[derive(Debug, Clone, Default)]
pub struct WindowProperties {
    pub class: String,
    pub instance: String,
    pub title: String,
    /// Native protocol size constraints. X11/XWayland populate the same
    /// client field through their richer WM_NORMAL_HINTS path instead.
    pub size_hints: Option<SizeHints>,
}

/// Positioning instruction produced by an initial window rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InitialRulePosition {
    /// Keep the backend-derived tiled/floating policy.
    ///
    /// A rule may adjust geometry without claiming the position, and this is
    /// that variant. [`RuleFloat::Float`] is the case in point: it pins
    /// `geo.y` to the top of the work area so a client-requested position
    /// cannot open a window under the bar, but leaves the x axis and the spawn
    /// policy alone.
    ///
    /// That is only sound because the value it writes is derived from the work
    /// area, and is therefore already sane whether or not the backend's
    /// position wins. A rule that needs its position to survive regardless
    /// reports [`Self::Preserve`] instead — as `FloatFullscreen` and an
    /// explicit `RuleGeometry` both do.
    #[default]
    Default,
    /// Center the new floating window even if X11 supplied a position.
    Center,
    /// Preserve geometry explicitly assigned by the rule.
    Preserve,
}

impl InitialRulePosition {
    /// Merge a rule's position instruction with the position information
    /// supplied by the backend.
    pub(crate) fn position_is_explicit(self, backend_position_is_explicit: bool) -> bool {
        match self {
            Self::Default => backend_position_is_explicit,
            Self::Center => false,
            Self::Preserve => true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InitialRuleOutcome {
    pub changed: bool,
    pub position: InitialRulePosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleApplication {
    Initial,
    PropertyRefresh,
}

/// Apply rules while retaining the spawn-position instruction needed during
/// initial window management.
pub fn apply_initial_rules(
    state: &mut CoreState,
    win: WindowId,
    props: &WindowProperties,
    launch_context: Option<LaunchContext>,
) -> InitialRuleOutcome {
    let Some(before) = state
        .model
        .client_view(win)
        .map(|view| RuleStateSnapshot::capture(view.client, view.monitor.id()))
    else {
        return InitialRuleOutcome::default();
    };
    let applied = apply_rules_impl(state, win, props, launch_context, RuleApplication::Initial)
        .expect("client was resolved before rule application");
    let after = RuleStateSnapshot::capture(
        owned_client(state, applied.monitor_id, win),
        applied.monitor_id,
    );
    InitialRuleOutcome {
        changed: before != after,
        position: applied.position,
    }
}

/// Result of one rule application pass.
#[derive(Debug, Clone, Copy)]
struct RulesApplied {
    position: InitialRulePosition,
    /// Monitor owning the client once rules ran; a monitor rule may move it.
    monitor_id: MonitorId,
    /// Tags the client had before rule application cleared them.
    ///
    /// Scratchpad promotion snapshots this value as the restore target, so a
    /// later `scratchpad restore` returns the window to its pre-rule tags.
    original_tags: TagMask,
}

/// Apply rules to `win`; `None` means `win` is not managed.
fn apply_rules_impl(
    state: &mut CoreState,
    win: WindowId,
    props: &WindowProperties,
    launch_context: Option<LaunchContext>,
    application: RuleApplication,
) -> Option<RulesApplied> {
    // `ins` and the other compositor integrations launch scratchpad terminals
    // with a stable `org.instantos.scratchpad.<name>` class/app-id. Classify that protocol
    // role before clearing inherited tags or running ordinary window rules, so
    // the client can never occupy a tiling leaf for its first arrange. A name
    // already held by another scratchpad is left to the ordinary rules.
    let new_scratchpad_name = (application == RuleApplication::Initial)
        .then(|| {
            crate::floating::scratchpad::name_from_window_identity(&props.class, &props.instance)
        })
        .flatten()
        .filter(|name| state.model.scratchpad_find(name).is_none())
        .map(str::to_owned);
    let initial_policy = if launch_context.is_some_and(|ctx| ctx.is_floating) {
        ClientPlacement::Floating
    } else {
        ClientPlacement::Tiling
    };

    let monitor = state.model.client_owner_mut(win)?;
    let monitor_id = monitor.id();
    let content = monitor.visible_content_rect();
    let restore_focus = monitor.selected.filter(|&selected| selected != win);
    let client = monitor
        .client_mut(win)
        .expect("monitor was resolved as the client's owner");

    // Title and an already-established runtime role survive rule refreshes.
    if !props.title.is_empty() {
        client.title = props.title.clone();
    }

    // Scratchpad state is a runtime role assigned after manage. On Wayland we
    // may see later title/app_id updates that re-run this function; do not
    // let those rule refreshes retag an existing scratchpad back into a
    // normal window.
    if client.is_scratchpad() {
        return Some(RulesApplied {
            position: InitialRulePosition::Default,
            monitor_id,
            original_tags: client.tags,
        });
    }

    if let Some(name) = new_scratchpad_name {
        // Launcher identity owns this initial role. Generic backend
        // stickiness is not an ordinary preference to restore later.
        let original_tags = client.tags;
        client.is_sticky = false;
        let _ = client.promote_to_scratchpad(monitor_id, &name, None, content.w, content.h);
        if let Ok(rect) = crate::floating::scratchpad::default_regular_scratchpad_rect(
            content,
            client.border_width,
        ) {
            client.geo = rect;
            client.set_preferred_floating_size(rect.size());
        }
        if let Some(scratchpad) = client.scratchpad_mut() {
            scratchpad.remember_focus(restore_focus);
        }
        return Some(RulesApplied {
            position: InitialRulePosition::Center,
            monitor_id,
            original_tags,
        });
    }

    // --- Initialise fields we are about to set -------------------------------
    let original_tags = client.tags;
    client.set_placement(initial_policy);
    client.set_tag_mask(TagMask::EMPTY);

    let tag_mask = state.model.tags.mask();
    let mut applied = RulesApplied {
        position: InitialRulePosition::Default,
        monitor_id,
        original_tags,
    };

    // Pending tmp rules are tried before config rules, only on initial
    // application (not on property refreshes). On a match the rule is
    // removed from the pending list; expired entries are dropped lazily.
    let mut matched_pending = false;
    if application == RuleApplication::Initial && !state.behavior.pending_tmp_rules.is_empty() {
        let now = std::time::Instant::now();
        // Sweep expired entries, then locate the first match by index.
        // Removing that index yields an owned entry, so `apply_rule` can
        // borrow `state` mutably without first cloning every pending rule
        // into a snapshot (important on this hot path: most users never queue
        // any pending rules).
        state
            .behavior
            .pending_tmp_rules
            .retain(|p| p.deadline > now);
        let matched_idx = state
            .behavior
            .pending_tmp_rules
            .iter()
            .position(|p| p.rule.matches(&props.class, &props.instance, &props.title));
        if let Some(idx) = matched_idx {
            let entry = state.behavior.pending_tmp_rules.remove(idx);
            apply_rule(state, win, &entry.rule, application, &mut applied);
            matched_pending = true;
        }
    }

    // Fall through to config-loaded rules when no pending rule consumed.
    if !matched_pending {
        let matched_rule = state
            .config
            .bindings
            .rules
            .iter()
            .find(|rule| rule.matches(&props.class, &props.instance, &props.title))
            .cloned();
        if let Some(rule) = matched_rule {
            apply_rule(state, win, &rule, application, &mut applied);
        }
    }

    // --- Clamp tags to the valid tag mask ------------------------------------
    // A scratchpad owns its role tag; clamping would strip it and fall back to
    // the monitor's ordinary tags.
    let is_scratchpad = state
        .model
        .client(win)
        .is_some_and(|client| client.is_scratchpad());
    if !is_scratchpad {
        clamp_client_tags(state, win, applied.monitor_id, tag_mask, launch_context);
    }

    Some(applied)
}

/// Reach `win` through the monitor rule application reported as its owner.
fn owned_client(state: &CoreState, monitor_id: MonitorId, win: WindowId) -> &Client {
    state
        .model
        .monitor(monitor_id)
        .and_then(|monitor| monitor.client(win))
        .expect("rule application reports the client's owning monitor")
}

/// Refresh rule-derived metadata after a backend property update.
///
/// Backend callbacks such as Wayland `title_changed` / `app_id_changed`
/// and X11 `PropertyNotify` handlers should route through this shared WM
/// entry point instead of mutating client metadata directly.
///
/// Once a client has been promoted to a scratchpad, later protocol metadata
/// churn must not retag it back into a normal window.
fn apply_property_change(
    state: &mut CoreState,
    win: WindowId,
    props: &WindowProperties,
) -> Option<PropertyUpdateOutcome> {
    let (before, existing_context) = {
        let monitor = state.model.client_owner_mut(win)?;
        let monitor_id = monitor.id();
        let client = monitor
            .client_mut(win)
            .expect("monitor was resolved as the client's owner");
        let before = PropertyStateSnapshot::capture(client, monitor_id);
        if let Some(hints) = props.size_hints {
            client.size_hints = hints;
            client.size_hints_valid = true;
        }
        (
            before,
            LaunchContext {
                monitor_id,
                tags: client.tags,
                is_floating: client.placement() == ClientPlacement::Floating,
            },
        )
    };

    let applied = apply_rules_impl(
        state,
        win,
        props,
        Some(existing_context),
        RuleApplication::PropertyRefresh,
    )
    .expect("client was resolved before rule application");

    let after = PropertyStateSnapshot::capture(
        owned_client(state, applied.monitor_id, win),
        applied.monitor_id,
    );
    Some(PropertyUpdateOutcome::between(before, after))
}

/// Update backend-provided window metadata and queue all derived WM work.
///
/// Backends should use this entry point rather than applying rules and
/// remembering layout/bar invalidation independently.
pub fn update_window_properties(
    core: &mut WmCore,
    win: WindowId,
    props: &WindowProperties,
) -> bool {
    let previous_selection = core.state.model.selected_win();
    let Some(outcome) =
        core.mutate_state_selection(|state| apply_property_change(state, win, props))
    else {
        return false;
    };

    if outcome.layout_changed {
        core.queue_layout_for_monitor(outcome.previous_monitor);
        core.queue_layout_for_monitor(outcome.current_monitor);
    }
    if outcome.bar_changed {
        core.bar.invalidate_content();
    }
    core.state.model.selected_win() != previous_selection
}

/// Record a backend-reported transient parent and float a client that just
/// became transient.
///
/// Returns the client's monitor so the backend can schedule its layout
/// follow-up, or `None` when `win` is not managed.
pub fn update_transient_for(
    ctx: &mut crate::contexts::WmCtx<'_>,
    win: WindowId,
    parent: Option<WindowId>,
) -> Option<crate::types::MonitorId> {
    let monitor = ctx.core_mut().state.model.client_owner_mut(win)?;
    let monitor_id = monitor.id();
    let client = monitor
        .client_mut(win)
        .expect("owner was resolved from client membership");
    let needs_float = parent.is_some() && client.placement() != ClientPlacement::Floating;
    let modal_parent_changed = client.is_modal && client.transient_for != parent;
    client.transient_for = parent;

    if needs_float {
        let _ = crate::floating::set_window_placement_from_policy(
            ctx,
            win,
            crate::floating::WindowModeRequest::Floating(
                crate::client::geometry::FloatingGeometryIntent::RestoreOrCenter,
            ),
        );
    }
    if modal_parent_changed {
        crate::focus::reconcile_modal_focus(ctx);
    }
    Some(monitor_id)
}

/// Monitor geometry available to rule application.
///
/// Only the monitor's own derived rectangles travel this far, and rules must
/// read "below the bar" from [`Self::work_rect`] rather than rebuilding it from
/// `monitor_rect` and `bar_height`.
///
/// The bar's own state is deliberately absent. A rule is applied while the
/// client is still on [`TagMask::EMPTY`] — `clamp_client_tags` only assigns the
/// real mask afterwards — so any bar lookup keyed on the client's tags would
/// miss the tag the window is about to land on and silently fall back to the
/// monitor-wide default. `work_rect` is resolved against the monitor's selected
/// tags instead, so it cannot disagree with the position resolved moments
/// later.
#[derive(Debug, Clone, Copy)]
struct RuleMonitorGeo {
    monitor_rect: Rect,
    work_rect: Rect,
}

/// Apply a `RuleFloat` variant to `client`, optionally adjusting its geometry
/// using the supplied monitor geometry.
///
/// Both geometry-writing arms read [`RuleMonitorGeo::work_rect`], which already
/// accounts for the built-in bar, for an external layer-shell bar reserving the
/// same edge, and for bar hiding under true fullscreen.
fn apply_float_rule(
    client: &mut crate::types::client::Client,
    float_rule: &RuleFloat,
    geo: RuleMonitorGeo,
) {
    match float_rule {
        RuleFloat::FloatCenter => {
            client.set_placement(ClientPlacement::Floating);
        }
        RuleFloat::FloatFullscreen => {
            client.set_placement(ClientPlacement::Floating);
            // Full monitor width, work-area height: span under the bar
            // horizontally, never vertically.
            client.geo = Rect::new(
                geo.monitor_rect.x,
                geo.work_rect.y,
                geo.monitor_rect.w,
                geo.work_rect.h,
            );
        }
        RuleFloat::Scratchpad => {
            client.set_placement(ClientPlacement::Floating);
        }
        RuleFloat::Float => {
            client.set_placement(ClientPlacement::Floating);
            // Pin the top edge to the work area so a client-requested position
            // cannot open a window underneath the bar. The x axis and the
            // spawn policy are left alone — see
            // [`InitialRulePosition::Default`].
            client.geo.y = geo.work_rect.y;
        }
        RuleFloat::Tiled => {
            client.set_placement(ClientPlacement::Tiling);
        }
    }
}

/// Apply a single [`Rule`] (whether config-loaded or pending tmp) to a window.
///
/// Used both for the fallback config-rule pass and the leading pending-tmp-rule
/// pass in [`apply_rules_impl`]. Extracted so the matching-class override,
/// monitor selection, floating geometry, and tag assignment use the same code
/// path regardless of rule origin. `applied.monitor_id` must name the client's
/// owner on entry and is updated when a monitor rule moves it.
fn apply_rule(
    state: &mut CoreState,
    win: WindowId,
    rule: &crate::types::Rule,
    application: RuleApplication,
    applied: &mut RulesApplied,
) {
    applied.monitor_id = apply_monitor_rule(state, win, applied.monitor_id, rule);

    // Scratchpad role assignment is a first-manage transition. Resolve the
    // requested name before borrowing the monitor mutably: a name already held
    // by an existing scratchpad is left to the fallback below. Property refreshes
    // still keep the window floating, but never grant the role retroactively.
    let scratchpad_requested = rule.scratchpad.is_some();
    let requested_scratchpad = (application == RuleApplication::Initial)
        .then_some(rule.scratchpad.as_deref())
        .flatten();
    let scratchpad_name =
        requested_scratchpad.filter(|name| state.model.scratchpad_find(name).is_none());
    if let Some(name) = requested_scratchpad
        && scratchpad_name.is_none()
    {
        log::warn!(
            "window {}: scratchpad '{}' is already in use; leaving the window floating",
            win.0,
            name
        );
    }

    let monitor = state
        .model
        .monitor_mut(applied.monitor_id)
        .expect("rule application reports the client's owning monitor");
    // Derived monitor geometry for the float / geometry rule arms. Both
    // rectangles are the monitor's own; the client's tag mask is still empty
    // here, so nothing about this lookup may depend on it.
    let geo = RuleMonitorGeo {
        monitor_rect: monitor.monitor_rect,
        work_rect: monitor.work_rect(),
    };
    let restore_focus = monitor.selected.filter(|&selected| selected != win);
    let content = monitor.visible_content_rect();
    let c = monitor
        .client_mut(win)
        .expect("rule application reports the client's owning monitor");

    // Special case: Onboard (on-screen keyboard) is always sticky.
    if rule.class.as_deref() == Some("Onboard") {
        c.is_sticky = true;
    }

    let mut promoted = false;
    if let Some(name) = scratchpad_name {
        // `apply_rules_impl` clears inherited tags before matching. Restore
        // the pre-rule value so promotion snapshots the window's real tags as
        // the target for a later `scratchpad restore`.
        c.set_tag_mask(applied.original_tags);
        if let Err(error) =
            c.promote_to_scratchpad(applied.monitor_id, name, None, content.w, content.h)
        {
            c.set_tag_mask(TagMask::EMPTY);
            log::warn!(
                "window {}: could not promote to scratchpad '{}': {}; leaving the window floating",
                win.0,
                name,
                error
            );
        } else {
            if rule.geometry.is_none()
                && let Ok(rect) = crate::floating::scratchpad::default_regular_scratchpad_rect(
                    content,
                    if rule.borderless { 0 } else { c.border_width },
                )
            {
                c.geo = rect;
                c.set_preferred_floating_size(rect.size());
            }
            if let Some(scratchpad) = c.scratchpad_mut() {
                scratchpad.remember_focus(restore_focus);
            }
            promoted = true;
        }
    }

    if scratchpad_requested {
        // A scratchpad owns its placement. When promotion was skipped (taken
        // or empty name), keep the window floating rather than letting
        // `is_floating` put it back into the tiling layout.
        if !promoted {
            c.set_placement(ClientPlacement::Floating);
        }
        applied.position = InitialRulePosition::Center;
    } else {
        // A geometry is a floating-mode instruction even when the rule
        // does not spell out `is_floating`.
        let effective_float = rule
            .is_floating
            .or_else(|| rule.geometry.is_some().then_some(RuleFloat::Float));
        if let Some(ref float_rule) = effective_float {
            apply_float_rule(c, float_rule, geo);
            applied.position = match float_rule {
                RuleFloat::FloatCenter => InitialRulePosition::Center,
                RuleFloat::FloatFullscreen => InitialRulePosition::Preserve,
                _ => InitialRulePosition::Default,
            };
        }
    }
    if let Some(geometry) = rule.geometry {
        apply_geometry_rule(c, geometry, geo);
        applied.position = InitialRulePosition::Preserve;
    }
    if rule.borderless {
        c.is_borderless = true;
        c.border_width = 0;
        c.old_border_width = 0;
    }
    if !promoted {
        c.update_tag_mask(|tags| tags | rule.tags);
    }
}

/// Move `win` from `current` to the monitor named in `rule.monitor`, if any,
/// and return the monitor that owns it afterwards.
fn apply_monitor_rule(
    state: &mut CoreState,
    win: WindowId,
    current: MonitorId,
    rule: &crate::types::Rule,
) -> MonitorId {
    if matches!(rule.monitor, MonitorSelector::Any) {
        return current;
    }

    let Some(target_mid) = crate::monitor::resolve_monitor_selector(&state.model, &rule.monitor)
    else {
        return current;
    };

    let moved = state.model.reassign_client_monitor(win, target_mid);
    debug_assert!(moved, "rule target must be a valid managed monitor");
    if moved { target_mid } else { current }
}

/// Pin a floating window to an exact rectangle relative to the target
/// monitor's work area, mirroring the geometry `FloatFullscreen` assigns.
fn apply_geometry_rule(
    client: &mut crate::types::client::Client,
    geometry: RuleGeometry,
    geo: RuleMonitorGeo,
) {
    client.set_placement(ClientPlacement::Floating);
    client.geo = Rect::new(
        geo.work_rect.x + geometry.x,
        geo.work_rect.y + geometry.y,
        geometry.width.max(1),
        geometry.height.max(1),
    );
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RuleStateSnapshot {
    mode: ClientMode,
    is_sticky: bool,
    is_borderless: bool,
    border_width: i32,
    old_border_width: i32,
    monitor_id: MonitorId,
    tags: TagMask,
    geo: Rect,
}

impl RuleStateSnapshot {
    fn capture(c: &Client, monitor_id: MonitorId) -> Self {
        Self {
            mode: c.mode(),
            is_sticky: c.is_sticky,
            is_borderless: c.is_borderless,
            border_width: c.border_width,
            old_border_width: c.old_border_width,
            monitor_id,
            tags: c.tags,
            geo: c.geo,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PropertyStateSnapshot {
    rule: RuleStateSnapshot,
    title: String,
    size_hints: SizeHints,
    size_hints_valid: bool,
}

impl PropertyStateSnapshot {
    fn capture(c: &Client, monitor_id: MonitorId) -> Self {
        Self {
            rule: RuleStateSnapshot::capture(c, monitor_id),
            title: c.title.clone(),
            size_hints: c.size_hints,
            size_hints_valid: c.size_hints_valid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "the outcome reports required layout and bar invalidation"]
struct PropertyUpdateOutcome {
    previous_monitor: MonitorId,
    current_monitor: MonitorId,
    layout_changed: bool,
    bar_changed: bool,
}

impl PropertyUpdateOutcome {
    fn between(before: PropertyStateSnapshot, after: PropertyStateSnapshot) -> Self {
        let layout_changed = before.rule != after.rule
            || before.size_hints != after.size_hints
            || before.size_hints_valid != after.size_hints_valid;
        Self {
            previous_monitor: before.rule.monitor_id,
            current_monitor: after.rule.monitor_id,
            layout_changed,
            bar_changed: before.title != after.title || layout_changed,
        }
    }
}

/// Clamp `win`'s tag mask to valid bits and fall back to its monitor's active
/// tags when no rule-assigned tag is currently visible.
fn clamp_client_tags(
    state: &mut CoreState,
    win: WindowId,
    monitor_id: MonitorId,
    tag_mask: TagMask,
    launch_context: Option<LaunchContext>,
) {
    let monitor = state
        .model
        .monitor_mut(monitor_id)
        .expect("rule application reports the client's owning monitor");
    let monitor_tags = monitor.selected_tags();
    let client = monitor
        .client_mut(win)
        .expect("rule application reports the client's owning monitor");

    let mut final_tags = client.tags & tag_mask;
    if final_tags.is_empty() {
        final_tags = launch_context
            .map(|ctx| ctx.tags & tag_mask)
            .filter(|tags| !tags.is_empty())
            .unwrap_or(monitor_tags);
    }
    client.set_tag_mask(final_tags);
}

#[cfg(test)]
mod tests {
    use super::{
        InitialRulePosition, WindowProperties, apply_initial_rules, apply_property_change,
        update_window_properties,
    };
    use crate::test_support::TestWm as Wm;

    use crate::core_state::{CoreState, LayoutWorkTargets};
    use crate::test_support::{
        MonitorBuilder, add_client, add_selected_client, push_monitor, push_monitor_with,
    };
    use crate::types::{Client, ClientMode, Monitor, Rect, RuleFloat, TagMask, WindowId};

    /// Rule state with one 1200x800 monitor and three tags (tag 2 selected).
    fn scratchpad_rule_setup(rule: crate::types::Rule) -> (CoreState, crate::types::MonitorId) {
        let mut state = CoreState::default();
        state.model.tags.num_tags = 3;
        let mut monitor = Monitor::new_with_values();
        monitor.monitor_rect = Rect::new(0, 0, 1200, 800);
        monitor.available_rect = monitor.monitor_rect;
        monitor.set_selected_tags(TagMask::single(2).unwrap());
        let monitor_id = state.model.monitors.push(monitor);
        state.config.bindings.rules = vec![rule];
        (state, monitor_id)
    }

    /// A rule that turns `notes-app` windows into the `notes` scratchpad.
    fn notes_scratchpad_rule() -> crate::types::Rule {
        crate::types::Rule {
            class: Some(std::borrow::Cow::Borrowed("notes-app")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: None,
            monitor: crate::types::MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: Some(std::borrow::Cow::Borrowed("notes")),
        }
    }

    #[test]
    fn property_title_change_dirties_bar_without_queueing_layout() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut wm.core.state.model);
        let win = WindowId(41);
        add_client(
            &mut wm.core.state.model,
            monitor_id,
            Client {
                win,
                title: "before".to_string(),
                ..Default::default()
            },
        );
        wm.core.work.layout.clear();
        let bar_seq = wm.core.bar.update_seq();

        let mut ctx = wm.test_ctx();
        update_window_properties(
            ctx.core_mut(),
            win,
            &WindowProperties {
                title: "after".to_string(),
                ..Default::default()
            },
        );

        assert!(!wm.core.work.layout.is_pending());
        assert_ne!(wm.core.bar.update_seq(), bar_seq);
    }

    #[test]
    fn first_native_constraint_snapshot_queues_layout_even_when_values_are_default() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut wm.core.state.model);
        let win = WindowId(47);
        add_client(
            &mut wm.core.state.model,
            monitor_id,
            Client {
                win,
                size_hints_valid: false,
                ..Default::default()
            },
        );
        wm.core.work.layout.clear();

        let mut ctx = wm.test_ctx();
        update_window_properties(
            ctx.core_mut(),
            win,
            &WindowProperties {
                size_hints: Some(Default::default()),
                ..Default::default()
            },
        );

        assert_eq!(
            wm.core.work.layout.take_targets(),
            Some(LayoutWorkTargets::Monitors(vec![monitor_id]))
        );
        assert!(wm.core.state.model.client(win).unwrap().size_hints_valid);
    }

    #[test]
    fn property_rule_change_queues_layout_for_old_and_new_monitors() {
        use crate::types::{MonitorSelector, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let old_monitor = push_monitor_with(&mut wm.core.state.model, |monitor| monitor.num = 0);
        let new_monitor = push_monitor_with(&mut wm.core.state.model, |monitor| monitor.num = 1);
        wm.core.state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("tile-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::Tiled),
            monitor: MonitorSelector::Index(1),
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];
        let win = WindowId(42);
        add_client(
            &mut wm.core.state.model,
            old_monitor,
            Client {
                win,
                mode: ClientMode::floating(),
                ..Default::default()
            },
        );
        wm.core.work.layout.clear();

        let mut ctx = wm.test_ctx();
        update_window_properties(
            ctx.core_mut(),
            win,
            &WindowProperties {
                class: "tile-me".to_string(),
                ..Default::default()
            },
        );

        assert_eq!(
            wm.core.work.layout.take_targets(),
            Some(LayoutWorkTargets::Monitors(vec![old_monitor, new_monitor]))
        );
        assert!(
            !wm.core
                .state
                .model
                .client(win)
                .unwrap()
                .mode()
                .is_normal_floating()
        );
        assert_eq!(
            wm.core.state.model.monitor_of_client(win),
            Some(new_monitor)
        );
    }

    #[test]
    fn property_change_preserves_existing_tags_without_matching_rule() {
        let mut state = CoreState::default();
        state.model.tags.num_tags = 9;

        let mut mon = Monitor::new_with_values();
        mon.set_selected_tags(TagMask::single(1).unwrap());
        let monitor_id = state.model.monitors.push(mon);

        let win = WindowId(42);
        let client = Client {
            win,
            tags: TagMask::single(2).unwrap(),
            ..Default::default()
        };
        add_client(&mut state.model, monitor_id, client);

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                title: "updated".to_string(),
                ..Default::default()
            },
        );

        let client = state.model.client(win).expect("client should still exist");
        assert_eq!(client.tags, TagMask::single(2).unwrap());
        assert_eq!(client.title, "updated");
    }

    #[test]
    fn property_change_preserves_manual_floating_state() {
        let mut state = CoreState::default();
        let monitor_id = push_monitor(&mut state.model);
        let win = WindowId(42);
        let client = Client {
            win,
            mode: ClientMode::floating(),
            ..Default::default()
        };
        add_client(&mut state.model, monitor_id, client);

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                title: "updated".to_string(),
                ..Default::default()
            },
        );

        let client = state.model.client(win).expect("client should still exist");
        assert!(client.mode().is_normal_floating());
    }

    #[test]
    fn property_change_preserves_fullscreen_and_its_restore_mode() {
        let mut state = CoreState::default();
        let monitor_id = push_monitor(&mut state.model);
        let win = WindowId(43);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                mode: ClientMode::floating().as_fullscreen(),
                ..Default::default()
            },
        );

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                title: "YouTube — Full Screen".to_string(),
                ..Default::default()
            },
        );

        let client = state.model.client(win).expect("client should still exist");
        assert!(client.mode().is_true_fullscreen());
        assert_eq!(
            client.mode().placement(),
            crate::types::ClientPlacement::Floating
        );
        assert_eq!(client.title, "YouTube — Full Screen");
    }

    #[test]
    fn fullscreen_survives_property_refresh_and_remains_a_fullscreen_layout_target() {
        let mut state = CoreState::default();
        let tags = TagMask::single(1).unwrap();
        let mut monitor = Monitor::default();
        monitor.monitor_rect = Rect::new(0, 0, 1920, 1080);
        monitor.available_rect = monitor.monitor_rect;
        monitor.set_selected_tags(tags);
        let monitor_id = state.model.monitors.push(monitor);
        let win = WindowId(45);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                tags,
                mode: ClientMode::tiled().as_fullscreen(),
                ..Client::default()
            },
        );

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                title: "YouTube — Full Screen".to_string(),
                ..Default::default()
            },
        );

        let layout_cfg = state.config.layout;
        let plan = state
            .model
            .monitors
            .get_mut(monitor_id)
            .unwrap()
            .compute_arrange(&layout_cfg, false, false);
        assert!(plan.client_moves.iter().all(|output| output.win != win));
        assert_eq!(plan.fullscreen_moves.len(), 1);
        assert_eq!(plan.fullscreen_moves[0].win, win);
        assert_eq!(plan.fullscreen_moves[0].rect, Rect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn property_refresh_does_not_consume_pending_tmp_rule() {
        // Adding a pending tmp rule with a `--float` policy must not be
        // consumed by a property refresh — only by the next initial rule
        // application.
        let mut state = CoreState::default();
        let monitor_id = push_monitor(&mut state.model);
        let win = WindowId(46);
        add_client(&mut state.model, monitor_id, Client::new(win));
        let id = 0;
        state
            .behavior
            .pending_tmp_rules
            .push(crate::types::PendingTmpRule {
                id,
                rule: crate::types::Rule {
                    class: None,
                    instance: None,
                    title: None,
                    tags: TagMask::EMPTY,
                    is_floating: Some(RuleFloat::Float),
                    monitor: crate::types::MonitorSelector::Any,
                    geometry: None,
                    borderless: false,
                    scratchpad: None,
                },
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            });

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                title: "renamed".to_string(),
                ..Default::default()
            },
        );

        assert_eq!(state.behavior.pending_tmp_rules.len(), 1);
        assert_eq!(state.behavior.pending_tmp_rules[0].id, id);
        assert!(state.model.client(win).unwrap().mode().is_normal_tiling());
    }

    #[test]
    fn property_rule_changes_restore_mode_without_exiting_fullscreen() {
        use crate::types::{MonitorSelector, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        let monitor_id = state.model.monitors.push(Monitor::new_with_values());
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("tile-when-renamed")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::Tiled),
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];
        let win = WindowId(44);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                mode: ClientMode::floating().as_fullscreen(),
                ..Default::default()
            },
        );

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                class: "tile-when-renamed".to_string(),
                ..Default::default()
            },
        );

        let mode = state.model.client(win).unwrap().mode();
        assert!(mode.is_true_fullscreen());
        assert_eq!(mode.placement(), crate::types::ClientPlacement::Tiling);
        assert_eq!(mode.restored(), ClientMode::tiled());
    }

    #[test]
    fn rules_can_force_tiling_if_explicitly_specified() {
        use crate::types::{Monitor, MonitorSelector, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        // Add a monitor
        let monitor_id = state.model.monitors.push(Monitor::new_with_values());

        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("test")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::Tiled), // Explicitly Tiled
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];

        let win = WindowId(42);
        let client = Client {
            win,
            mode: ClientMode::floating(),
            ..Default::default()
        };
        add_client(&mut state.model, monitor_id, client);

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                class: "test".to_string(),
                title: "updated".to_string(),
                ..Default::default()
            },
        );

        let client = state.model.client(win).expect("client should still exist");
        assert!(!client.mode().is_normal_floating()); // Should be tiling now
    }

    #[test]
    fn initial_float_center_rule_overrides_backend_position() {
        use crate::types::{MonitorSelector, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 1;
        let mut monitor = Monitor::new_with_values();
        monitor.set_selected_tags(TagMask::single(1).unwrap());
        let monitor_id = state.model.monitors.push(monitor);
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("center-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::FloatCenter),
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];

        let win = WindowId(43);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "center-me".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(outcome.position, InitialRulePosition::Center);
        assert!(state.model.client(win).unwrap().mode().is_normal_floating());
    }

    #[test]
    fn scratchpad_identity_is_classified_before_the_first_layout() {
        use crate::types::Rect;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 3;
        let selected_tags = TagMask::single(2).unwrap();
        let mut monitor = Monitor::new_with_values();
        monitor.monitor_rect = Rect::new(0, 0, 1200, 800);
        monitor.available_rect = monitor.monitor_rect;
        monitor.set_selected_tags(selected_tags);
        let monitor_id = state.model.monitors.push(monitor);
        add_selected_client(
            &mut state.model,
            monitor_id,
            Client {
                win: WindowId(44),
                tags: selected_tags,
                ..Default::default()
            },
        );

        let win = WindowId(45);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                tags: selected_tags,
                mode: ClientMode::tiled(),
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "org.instantos.scratchpad.menu".to_string(),
                ..Default::default()
            },
            None,
        );

        let client = state.model.client(win).unwrap();
        assert_eq!(outcome.position, InitialRulePosition::Center);
        assert!(outcome.changed);
        assert!(client.mode().is_normal_floating());
        assert!(!client.is_sticky);
        assert_eq!(client.tags, TagMask::SCRATCHPAD);
        assert!(client.is_scratchpad_visible());
        assert_eq!(client.total_rect(), Rect::new(300, 160, 600, 480));
        let scratchpad = client.scratchpad().unwrap();
        assert_eq!(scratchpad.name(), "menu");
        assert_eq!(scratchpad.original_tags(), selected_tags);
        assert!(
            state
                .model
                .monitor(monitor_id)
                .unwrap()
                .collect_tiled()
                .iter()
                .all(|client| client.win != win),
            "an inferred scratchpad must never become a layout-tree leaf"
        );

        state
            .model
            .client_mut(win)
            .unwrap()
            .restore_from_scratchpad(None)
            .unwrap();
        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                class: "org.instantos.scratchpad.menu".to_string(),
                title: "updated title".to_string(),
                ..Default::default()
            },
        );
        let restored = state.model.client(win).unwrap();
        assert!(!restored.is_scratchpad());
        assert_eq!(restored.tags, selected_tags);
        assert!(restored.mode().is_normal_tiling());
    }

    #[test]
    fn scratchpad_rule_promotes_on_initial_manage() {
        let (mut state, monitor_id) = scratchpad_rule_setup(notes_scratchpad_rule());
        let win = WindowId(46);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                tags: TagMask::single(2).unwrap(),
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "notes-app".to_string(),
                ..Default::default()
            },
            None,
        );

        let client = state.model.client(win).unwrap();
        assert_eq!(outcome.position, InitialRulePosition::Center);
        assert!(outcome.changed);
        assert!(client.is_scratchpad());
        assert!(client.is_scratchpad_visible());
        assert_eq!(client.tags, TagMask::SCRATCHPAD);
        assert!(client.mode().is_normal_floating());
        let scratchpad = client.scratchpad().unwrap();
        assert_eq!(scratchpad.name(), "notes");
        assert_eq!(scratchpad.original_tags(), TagMask::single(2).unwrap());
    }

    #[test]
    fn scratchpad_rule_does_not_promote_on_property_refresh() {
        let (mut state, monitor_id) = scratchpad_rule_setup(notes_scratchpad_rule());
        let win = WindowId(47);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        apply_property_change(
            &mut state,
            win,
            &WindowProperties {
                class: "notes-app".to_string(),
                ..Default::default()
            },
        );

        let client = state.model.client(win).unwrap();
        assert!(!client.is_scratchpad());
        assert!(client.mode().is_normal_floating());
        assert_ne!(client.tags, TagMask::SCRATCHPAD);
    }

    #[test]
    fn scratchpad_rule_keeps_taken_name_floating() {
        let (mut state, monitor_id) = scratchpad_rule_setup(notes_scratchpad_rule());

        let existing = WindowId(48);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win: existing,
                ..Default::default()
            },
        );
        state
            .model
            .client_mut(existing)
            .unwrap()
            .promote_to_scratchpad(monitor_id, "notes", None, 1200, 800)
            .unwrap();

        let win = WindowId(49);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );
        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "notes-app".to_string(),
                ..Default::default()
            },
            None,
        );

        let client = state.model.client(win).unwrap();
        assert!(!client.is_scratchpad());
        assert!(client.mode().is_normal_floating());
        assert_eq!(outcome.position, InitialRulePosition::Center);
    }

    #[test]
    fn scratchpad_rule_empty_name_falls_back_to_floating() {
        let mut rule = notes_scratchpad_rule();
        rule.scratchpad = Some(std::borrow::Cow::Borrowed(""));
        let (mut state, monitor_id) = scratchpad_rule_setup(rule);
        let win = WindowId(51);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "notes-app".to_string(),
                ..Default::default()
            },
            None,
        );

        let client = state.model.client(win).unwrap();
        assert!(!client.is_scratchpad());
        assert!(client.mode().is_normal_floating());
        assert_ne!(client.tags, TagMask::SCRATCHPAD);
        assert_eq!(outcome.position, InitialRulePosition::Center);
    }

    #[test]
    fn scratchpad_rule_ignores_tags_and_honors_geometry() {
        let mut rule = notes_scratchpad_rule();
        rule.tags = TagMask::single(3).unwrap();
        rule.is_floating = Some(RuleFloat::Tiled);
        rule.geometry = Some(crate::types::RuleGeometry {
            x: 10,
            y: 20,
            width: 400,
            height: 300,
        });
        let (mut state, monitor_id) = scratchpad_rule_setup(rule);
        let win = WindowId(50);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "notes-app".to_string(),
                ..Default::default()
            },
            None,
        );

        let client = state.model.client(win).unwrap();
        let work = state.model.monitor(monitor_id).unwrap().work_rect();
        assert!(client.is_scratchpad());
        assert_eq!(client.tags, TagMask::SCRATCHPAD);
        assert!(client.mode().is_normal_floating());
        assert_eq!(client.geo, Rect::new(work.x + 10, work.y + 20, 400, 300));
        assert_eq!(outcome.position, InitialRulePosition::Preserve);
    }

    #[test]
    fn initial_fullscreen_float_rule_preserves_assigned_geometry() {
        use crate::types::{MonitorSelector, Rect, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 1;
        let mut monitor = Monitor::new_with_values();
        monitor.monitor_rect = Rect::new(1920, 0, 1920, 1080);
        monitor.available_rect = monitor.monitor_rect;
        monitor.bar_height = 32;
        monitor.set_selected_tags(TagMask::single(1).unwrap());
        let monitor_id = state.model.monitors.push(monitor);
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("fill-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::FloatFullscreen),
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];

        let win = WindowId(44);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "fill-me".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(outcome.position, InitialRulePosition::Preserve);
        assert_eq!(
            state.model.client(win).unwrap().geo,
            Rect::new(1920, 32, 1920, 1048)
        );
    }

    /// Build a single-monitor state with one `float`-rule and a client that
    /// already carries a backend-supplied position, then report where the rule
    /// left `geo.y` next to the work area it should have used.
    fn float_rule_y_against_work_area(configure: impl FnOnce(&mut Monitor)) -> (i32, i32) {
        use crate::types::{MonitorSelector, Rect, Rule, RuleFloat};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 2;
        let mut monitor = Monitor::new_with_values();
        monitor.monitor_rect = Rect::new(0, 0, 1920, 1080);
        monitor.available_rect = monitor.monitor_rect;
        monitor.bar_height = 32;
        monitor.bar_default_show = true;
        monitor.set_selected_tags(TagMask::single(1).unwrap());
        configure(&mut monitor);
        let work_rect = monitor.work_rect();
        let monitor_id = state.model.monitors.push(monitor);

        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("float-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: Some(RuleFloat::Float),
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];

        let win = WindowId(47);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                geo: Rect::new(400, 400, 500, 300),
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "float-me".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(outcome.position, InitialRulePosition::Default);
        (state.model.client(win).unwrap().geo.y, work_rect.y)
    }

    #[test]
    fn initial_float_rule_follows_the_work_area_when_the_target_tag_hides_the_bar() {
        // The client lands on the monitor's selected tag, whose bar the user
        // has toggled off. `work_rect` starts at the monitor's top edge, so the
        // rule must not reserve space for a bar that is not drawn.
        //
        // Regression: the rule used to consult `show_bar_for_mask`, keyed on a
        // client tag mask that `apply_rules_impl` had already blanked, and so
        // read the monitor-wide default and pushed the window `bar_height` too
        // low.
        let (rule_y, work_y) = float_rule_y_against_work_area(|monitor| {
            monitor.per_tag_state().show_bar = Some(false);
        });

        assert_eq!(work_y, 0);
        assert_eq!(rule_y, work_y);
    }

    #[test]
    fn initial_float_rule_agrees_with_the_work_area_when_the_bar_is_drawn() {
        let (rule_y, work_y) = float_rule_y_against_work_area(|monitor| {
            monitor.per_tag_state().show_bar = Some(true);
        });

        assert_eq!(work_y, 32);
        assert_eq!(rule_y, work_y);
    }

    #[test]
    fn initial_float_rule_clears_an_external_bar_reserving_the_same_edge() {
        // A layer-shell bar on the top edge shrinks `available_rect`, which
        // makes the built-in bar redundant and moves the work area down. The
        // rule must clear the external bar, not the built-in one.
        let (rule_y, work_y) = float_rule_y_against_work_area(|monitor| {
            monitor.set_available_rect(Rect::new(0, 40, 1920, 1040));
        });

        assert_eq!(work_y, 40);
        assert_eq!(rule_y, work_y);
    }

    #[test]
    fn initial_geometry_rule_pins_work_area_relative_geometry() {
        use crate::types::{ClientPlacement, MonitorSelector, Rect, Rule, RuleGeometry};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 1;
        let mut monitor = Monitor::new_with_values();
        monitor.monitor_rect = Rect::new(1920, 0, 1920, 1080);
        monitor.available_rect = monitor.monitor_rect;
        monitor.bar_height = 32;
        monitor.set_selected_tags(TagMask::single(1).unwrap());
        let work_area = monitor.work_rect();
        let monitor_id = state.model.monitors.push(monitor);
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("pin-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: None, // geometry implies floating
            monitor: MonitorSelector::Any,
            geometry: Some(RuleGeometry {
                x: 100,
                y: 50,
                width: 800,
                height: 600,
            }),
            borderless: true,
            scratchpad: None,
        }];

        let win = WindowId(45);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "pin-me".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(outcome.position, InitialRulePosition::Preserve);
        let client = state.model.client(win).unwrap();
        assert_eq!(client.placement(), ClientPlacement::Floating);
        assert!(client.is_borderless);
        assert_eq!(client.border_width, 0);
        assert_eq!(client.old_border_width, 0);
        assert_eq!(
            client.geo,
            Rect::new(work_area.x + 100, work_area.y + 50, 800, 600)
        );
    }

    #[test]
    fn borderless_rule_sets_flag_without_forcing_float() {
        use crate::types::{MonitorSelector, Rule};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 1;
        let monitor_id = push_monitor(&mut state.model);
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("naked")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: None,
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: true,
            scratchpad: None,
        }];

        let win = WindowId(46);
        add_client(
            &mut state.model,
            monitor_id,
            Client {
                win,
                ..Default::default()
            },
        );

        let outcome = apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "naked".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(outcome.position, InitialRulePosition::Default);
        let client = state.model.client(win).unwrap();
        assert!(client.is_borderless);
        assert_eq!(client.border_width, 0);
    }

    #[test]
    fn property_refresh_projects_and_preserves_borderless_rules() {
        use crate::types::{MonitorSelector, Rule};
        use std::borrow::Cow;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.model.tags.num_tags = 1;
        let monitor_id = push_monitor(&mut wm.core.state.model);
        let default_border = wm.core.state.config.window.border_width_px;
        wm.core.state.config.bindings.rules = vec![Rule {
            class: None,
            instance: None,
            title: Some(Cow::Borrowed("borderless-now")),
            tags: TagMask::EMPTY,
            is_floating: None,
            monitor: MonitorSelector::Any,
            geometry: None,
            borderless: true,
            scratchpad: None,
        }];
        let win = WindowId(49);
        add_client(
            &mut wm.core.state.model,
            monitor_id,
            Client {
                win,
                border_width: default_border,
                old_border_width: default_border,
                ..Default::default()
            },
        );

        {
            let mut ctx = wm.test_ctx();
            update_window_properties(
                ctx.core_mut(),
                win,
                &WindowProperties {
                    title: "borderless-now".to_owned(),
                    ..Default::default()
                },
            );
        }
        let client = wm.core.state.model.client(win).unwrap();
        assert!(client.is_borderless);
        assert_eq!(client.border_width, 0);
        assert!(wm.core.work.layout.is_pending());

        // Like floating/tag effects, a one-shot rule effect becomes client
        // state rather than disappearing on unrelated metadata churn.
        wm.core.work.layout.clear();
        {
            let mut ctx = wm.test_ctx();
            update_window_properties(
                ctx.core_mut(),
                win,
                &WindowProperties {
                    title: "ordinary-again".to_owned(),
                    ..Default::default()
                },
            );
        }
        let client = wm.core.state.model.client(win).unwrap();
        assert!(client.is_borderless);
        assert_eq!(client.old_border_width, 0);
        assert!(!wm.core.work.layout.is_pending());
    }

    #[test]
    fn initial_monitor_rule_resolves_output_name() {
        use crate::types::{MonitorSelector, Rule};
        use std::borrow::Cow;

        let mut state = CoreState::default();
        state.model.tags.num_tags = 1;
        push_monitor(&mut state.model);
        let side_id = state
            .model
            .monitors
            .push(MonitorBuilder::new().named("DP-1").build());
        state.config.bindings.rules = vec![Rule {
            class: Some(Cow::Borrowed("side-me")),
            instance: None,
            title: None,
            tags: TagMask::EMPTY,
            is_floating: None,
            monitor: MonitorSelector::Name("DP-1".to_owned()),
            geometry: None,
            borderless: false,
            scratchpad: None,
        }];

        let win = WindowId(48);
        let first_id = state.model.monitors.id_at_position(0).unwrap();
        add_client(
            &mut state.model,
            first_id,
            Client {
                win,
                ..Default::default()
            },
        );

        apply_initial_rules(
            &mut state,
            win,
            &WindowProperties {
                class: "side-me".to_string(),
                ..Default::default()
            },
            None,
        );

        assert_eq!(state.model.monitor_of_client(win), Some(side_id));
    }
}
