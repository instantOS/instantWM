use crate::contexts::WmCtx;
use crate::core_state::ActiveWmMode;
use crate::types::*;

fn toggle_mode_name(current: &ActiveWmMode, name: &str) -> ActiveWmMode {
    if current.as_str() == name {
        ActiveWmMode::Default
    } else {
        ActiveWmMode::from_name(name)
    }
}

pub fn toggle_sticky(ctx: &mut WmCtx, win: WindowId) {
    let Some(monitor_id) = ctx.core().state.model.monitor_of_client(win) else {
        return;
    };
    if let Some(client) = ctx.core_mut().state.model.client_mut(win) {
        if client.is_scratchpad() {
            return;
        }
        client.is_sticky = !client.is_sticky;
    } else {
        return;
    }
    ctx.sync_client_tag_props(win);
    ctx.core_mut().queue_layout_for_monitor_urgent(monitor_id);
}

pub fn toggle_locked(ctx: &mut WmCtx, win: WindowId) {
    if let Some(client) = ctx.core_mut().state.model.client_mut(win) {
        client.is_locked = !client.is_locked;
    } else {
        return;
    }

    ctx.core_mut().bar.invalidate_content();
}

pub fn unhide_all(ctx: &mut WmCtx) {
    let clients_to_unhide: Vec<WindowId> = ctx
        .core()
        .state
        .model
        .clients_iter_all()
        .filter_map(|(_, client)| {
            (client.is_hidden && !client.is_scratchpad()).then_some(client.win)
        })
        .collect();

    for win in clients_to_unhide {
        crate::client::show_window(ctx, win);
    }
}

pub fn toggle_mode(ctx: &mut WmCtx, name: &str) {
    if name == crate::core_state::PLACEMENT_SESSION_MODE_NAME {
        if matches!(
            &ctx.core().state.behavior.current_mode,
            ActiveWmMode::PlacementSession(_)
        ) {
            ctx.reset_mode();
        }
        return;
    }
    let next_mode = toggle_mode_name(&ctx.core().state.behavior.current_mode, name);
    // Overview exit is handled by `exit_overview` (which updates
    // `current_mode` directly) rather than `set_current_mode` to avoid
    // calling `handle_mode_transition` a second time — the exit logic
    // runs inside `exit_overview` itself.
    if name == crate::overview::OVERVIEW_MODE_NAME && next_mode == ActiveWmMode::Default {
        crate::overview::exit_overview(ctx, crate::overview::ExitMode::RestorePrevious);
    } else {
        ctx.set_current_mode(next_mode);
    }
}

pub fn toggle_bar(ctx: &mut WmCtx) {
    let selmon_idx = {
        let selected_monitor = ctx.core_mut().state.model.expect_selected_monitor_mut();
        let current = selected_monitor.show_bar_for_mask(selected_monitor.selected_tags());
        // A per-view session override; the configured default is untouched.
        selected_monitor.per_tag_state().show_bar = Some(!current);
        ctx.core().state.model.selected_monitor_id()
    };

    ctx.core_mut()
        .bar
        .invalidate(crate::bar::BarChange::Presentation);

    ctx.core_mut().queue_layout_for_monitor_urgent(selmon_idx);
}

/// Set the bottom bar visibility everywhere.
///
/// The bottom bar state is a single global setting, so toggling it applies
/// to every monitor and survives tag switches.
///
/// Shared by the hotkey toggle and the IPC toggle command (which can also
/// force on/off).
pub fn set_bottom_bar_shown(ctx: &mut WmCtx, shown: bool) {
    let changed_monitors: Vec<MonitorId> = ctx
        .core_mut()
        .state
        .model
        .monitors_iter_mut()
        .filter(|(_, monitor)| monitor.show_bottom_bar != shown)
        .map(|(monitor_id, _)| monitor_id)
        .collect();
    if changed_monitors.is_empty() {
        return;
    }

    for monitor in ctx.core_mut().state.model.monitors_iter_all_mut() {
        monitor.show_bottom_bar = shown;
    }

    ctx.core_mut()
        .bar
        .invalidate(crate::bar::BarChange::Presentation);
    for monitor_id in changed_monitors {
        ctx.core_mut().queue_layout_for_monitor_urgent(monitor_id);
    }
}

#[cfg(test)]
mod tests {
    use super::{set_bottom_bar_shown, toggle_mode_name, unhide_all};
    use crate::core_state::ActiveWmMode;
    use crate::test_support::TestWm as Wm;
    use crate::test_support::{add_client, add_selected_client};
    use crate::types::{Client, Monitor, TagMask, WindowId};

    /// A WM with one output whose configured bar visibility is `show`.
    fn wm_with_bar(show: bool) -> Wm {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        wm.core.state.model.monitors.set_selected(monitor_id);
        wm.core
            .state
            .model
            .monitor_mut(monitor_id)
            .unwrap()
            .bar_default_show = show;
        wm
    }

    fn bar_visible(wm: &Wm) -> bool {
        wm.core.state.model.expect_selected_monitor().shows_bar()
    }

    #[test]
    fn toggle_bar_is_a_per_view_override_that_leaves_the_default_alone() {
        let mut wm = wm_with_bar(true);

        super::toggle_bar(&mut wm.test_ctx());
        assert!(!bar_visible(&wm));
        // The configured default is untouched; only the view overrides it.
        assert!(
            wm.core
                .state
                .model
                .expect_selected_monitor()
                .bar_default_show
        );

        super::toggle_bar(&mut wm.test_ctx());
        assert!(bar_visible(&wm));
    }

    #[test]
    fn a_bar_override_applies_only_to_the_view_it_was_set_on() {
        let mut wm = wm_with_bar(true);
        wm.core
            .state
            .model
            .expect_selected_monitor_mut()
            .set_selected_tags(TagMask::single(1).unwrap());

        super::toggle_bar(&mut wm.test_ctx());
        assert!(!bar_visible(&wm));

        // Switching to another view falls back to the configured value.
        wm.core
            .state
            .model
            .expect_selected_monitor_mut()
            .set_selected_tags(TagMask::single(2).unwrap());
        assert!(bar_visible(&wm));

        // …and coming back restores the override.
        wm.core
            .state
            .model
            .expect_selected_monitor_mut()
            .set_selected_tags(TagMask::single(1).unwrap());
        assert!(!bar_visible(&wm));
    }

    #[test]
    fn reloading_restores_the_configured_bar_visibility() {
        let mut wm = wm_with_bar(true);
        super::toggle_bar(&mut wm.test_ctx());
        assert!(!bar_visible(&wm));

        // A reload is "restore every configured value", overrides included.
        let config = wm.core.state.config.clone();
        wm.core.state.apply_config(config).unwrap();
        assert!(bar_visible(&wm));
        assert!(
            wm.core
                .state
                .model
                .expect_selected_monitor()
                .per_tag()
                .unwrap()
                .show_bar
                .is_none(),
            "reload drops the session override entirely"
        );
    }

    #[test]
    fn toggle_mode_name_toggles_back_to_default() {
        assert_eq!(
            toggle_mode_name(&ActiveWmMode::Default, "resize"),
            ActiveWmMode::Named("resize".to_string())
        );
        assert_eq!(
            toggle_mode_name(&ActiveWmMode::Named("resize".to_string()), "resize"),
            ActiveWmMode::Default
        );
    }

    #[test]
    fn unhide_all_reveals_hidden_windows_without_moving_focus() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = wm.core.state.model.monitors.push(Monitor::default());
        wm.core.state.model.monitors.set_selected(monitor_id);

        let focused = WindowId(1);
        let hidden = WindowId(2);
        let also_hidden = WindowId(3);
        // Adoption prepends to the monitor's focus stack, so the hidden windows
        // are adopted first and the focused one lands on top — the order the
        // explicit list used to give.
        for (win, is_hidden) in [(also_hidden, true), (hidden, true)] {
            add_client(
                &mut wm.core.state.model,
                monitor_id,
                Client {
                    win,
                    is_hidden,
                    ..Client::default()
                },
            );
        }
        add_selected_client(
            &mut wm.core.state.model,
            monitor_id,
            Client {
                win: focused,
                ..Client::default()
            },
        );

        unhide_all(&mut wm.test_ctx());

        assert!(!wm.core.state.model.client(hidden).unwrap().is_hidden);
        assert!(!wm.core.state.model.client(also_hidden).unwrap().is_hidden);
        assert_eq!(wm.core.state.model.selected_win(), Some(focused));
    }

    #[test]
    fn set_bottom_bar_shown_applies_to_every_monitor_and_tag() {
        // The bottom bar is one global session setting. A toggle must reach
        // every monitor and survive tag switches; historically it was stored
        // per selected monitor and per tag mask, so other monitors kept the
        // bar and switching tags resurrected it.
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());

        let first = wm.core.state.model.monitors.push(Monitor::default());
        let second = wm.core.state.model.monitors.push(Monitor::default());
        for monitor in wm.core.state.model.monitors_iter_all_mut() {
            monitor.show_bottom_bar = true;
        }
        wm.core.state.model.set_selected_monitor(second);

        let tag_a = TagMask::single(1).unwrap();
        let tag_b = TagMask::single(2).unwrap();
        // Seed per-tag state on two different tags of both monitors so a
        // per-tag-scoped implementation would leave stale entries behind.
        for id in [first, second] {
            let monitor = wm.core.state.model.monitor_mut(id).unwrap();
            monitor.set_selected_tags_with_history(tag_a);
            monitor.per_tag_state();
            monitor.set_selected_tags_with_history(tag_b);
            monitor.per_tag_state();
            monitor.set_selected_tags_with_history(tag_a);
            assert!(monitor.shows_bottom_bar());
        }

        // Toggle off while viewing tag_a of the second monitor.
        set_bottom_bar_shown(&mut wm.test_ctx(), false);

        let all_hidden = |wm: &Wm| {
            [first, second]
                .iter()
                .all(|id| !wm.core.state.model.monitor(*id).unwrap().shows_bottom_bar())
        };
        assert!(all_hidden(&wm));

        // Switching tags must not resurrect the bar.
        for id in [first, second] {
            let monitor = wm.core.state.model.monitor_mut(id).unwrap();
            monitor.set_selected_tags_with_history(tag_b);
            assert!(!monitor.shows_bottom_bar());
        }
        assert!(all_hidden(&wm));

        // Toggling back on re-enables it everywhere again.
        set_bottom_bar_shown(&mut wm.test_ctx(), true);
        assert!(
            [first, second].iter().all(|id| wm
                .core
                .state
                .model
                .monitor(*id)
                .unwrap()
                .shows_bottom_bar())
        );
    }
}
