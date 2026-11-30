//! Pending tmp rules — runtime-added one-shot window rules.
//!
//! A pending tmp rule is a normal [`Rule`] that has been queued at runtime
//! (via `instantwmctl pending-tmp-rule add ...`) and is consumed on the
//! first matching window's initial rule application. Each entry has an
//! absolute deadline and is dropped lazily when it expires.
//!
//! See [`crate::client::rules`] for the matching/consumption path.

use crate::ipc_types::{PendingTmpRuleCmd, PendingTmpRuleInfo, Response};
use crate::types::{MonitorSelector, Rule, RuleFloat, TagMask};
use std::borrow::Cow;
use std::time::{Duration, Instant};

/// Maximum accepted TTL. Caps nonsense inputs from CLI scripts.
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1_000;

/// Holds the next id assigned to an added entry.
static NEXT_PENDING_TMP_RULE_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Dispatch a `PendingTmpRuleCmd` IPC request.
pub fn handle_pending_tmp_rule(
    state: &mut crate::core_state::CoreState,
    cmd: PendingTmpRuleCmd,
) -> Response {
    match cmd {
        PendingTmpRuleCmd::Add {
            class,
            instance,
            title,
            is_floating,
            tag,
            on_monitor,
            geometry,
            borderless,
            timeout_ms,
        } => {
            if timeout_ms == 0 {
                return Response::err("timeout-ms must be greater than zero");
            }
            if timeout_ms > MAX_TIMEOUT_MS {
                return Response::err(format!("timeout-ms must be <= {MAX_TIMEOUT_MS} (24h)"));
            }

            // A rule with no matcher and no effect would match every window
            // and change nothing — while still suppressing the config-rule
            // pass for that window (see client/rules.rs). Require at least one
            // of either so a typo'd or empty `add` is rejected up front.
            let has_matcher = class.is_some() || instance.is_some() || title.is_some();
            let has_effect = is_floating.is_some()
                || tag.is_some()
                || on_monitor
                    .as_ref()
                    .is_some_and(|selector| !matches!(selector, MonitorSelector::Any))
                || geometry.is_some()
                || borderless;
            if !has_matcher && !has_effect {
                return Response::err(
                    "pending-tmp-rule needs at least one matcher \
                     (class/instance/title) or effect (floating/tag/on-monitor/geometry/borderless)",
                );
            }

            if let Some(geometry) = geometry {
                if !geometry.is_valid() {
                    return Response::err("geometry must have positive width and height");
                }
                if is_floating == Some(false) {
                    return Response::err(
                        "geometry implies floating mode; drop --tile or the geometry",
                    );
                }
            }

            // Validate the 1-indexed tag against the *runtime* tag count, not
            // MAX_TAGS: a tag beyond num_tags is masked out to nothing at apply
            // time and the window silently lands on the monitor's current tags
            // — while the one-shot rule is still consumed.
            let num_tags = state.model.tags.num_tags;
            if let Some(n) = tag
                && (n == 0 || n as usize > num_tags)
            {
                return Response::err(format!("tag must be in 1..={num_tags}"));
            }

            // Reject monitor selectors that no present monitor owns, so the
            // one-shot isn't silently consumed by a no-op move at apply time
            // (`apply_monitor_rule` can only target existing monitors).
            if let Some(selector) = &on_monitor
                && !matches!(selector, MonitorSelector::Any)
                && crate::monitor::resolve_monitor_selector(&state.model, selector).is_none()
            {
                return Response::err(format!(
                    "on-monitor {selector} does not match any connected monitor"
                ));
            }

            let rule = Rule {
                class: class.map(Cow::Owned),
                instance: instance.map(Cow::Owned),
                title: title.map(Cow::Owned),
                tags: tag
                    .and_then(|n| TagMask::single(n as usize))
                    .unwrap_or(TagMask::EMPTY),
                is_floating: is_floating.map(|f| {
                    if f {
                        RuleFloat::Float
                    } else {
                        RuleFloat::Tiled
                    }
                }),
                monitor: on_monitor.unwrap_or_default(),
                geometry,
                borderless,
                scratchpad: None,
            };

            let id = NEXT_PENDING_TMP_RULE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let entry = crate::types::PendingTmpRule {
                id,
                rule,
                deadline: Instant::now() + Duration::from_millis(timeout_ms),
            };

            state.behavior.pending_tmp_rules.push(entry);

            Response::PendingTmpRuleAdded { id, timeout_ms }
        }
        PendingTmpRuleCmd::List => {
            let now = Instant::now();
            // Drop expired entries so `list` never reports already-inert rules
            // (clamped to 0ms remaining). They would otherwise linger until the
            // next window spawn sweeps them on the apply path.
            let rules = &mut state.behavior.pending_tmp_rules;
            rules.retain(|p| p.deadline > now);
            let entries: Vec<PendingTmpRuleInfo> = rules
                .iter()
                .map(|p| PendingTmpRuleInfo {
                    id: p.id,
                    class: p.rule.class.as_ref().map(|c| c.to_string()),
                    instance: p.rule.instance.as_ref().map(|i| i.to_string()),
                    title: p.rule.title.as_ref().map(|t| t.to_string()),
                    is_floating: match p.rule.is_floating {
                        Some(RuleFloat::Tiled) => Some(false),
                        Some(_) => Some(true),
                        None => None,
                    },
                    tag: p.rule.tags.first_tag().map(|i| i as u32),
                    on_monitor: match &p.rule.monitor {
                        MonitorSelector::Any => None,
                        selector => Some(selector.to_string()),
                    },
                    geometry: p.rule.geometry.map(|g| g.to_string()),
                    borderless: p.rule.borderless,
                    ms_remaining: p
                        .deadline
                        .checked_duration_since(now)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                })
                .collect();
            Response::PendingTmpRuleList(entries)
        }
        PendingTmpRuleCmd::Cancel { id } => {
            let now = Instant::now();
            let rules = &mut state.behavior.pending_tmp_rules;
            // Sweep expired entries first so cancelling an id that already
            // expired reports "not found" rather than a spurious success.
            rules.retain(|p| p.deadline > now);
            let before = rules.len();
            rules.retain(|p| p.id != id);
            if rules.len() != before {
                Response::Message(format!("pending-tmp-rule {id} cancelled"))
            } else {
                Response::err(format!("pending-tmp-rule {id} not found"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestWm as Wm;

    use crate::test_support::MonitorBuilder;
    use crate::types::{MonitorSelector, PendingTmpRule, Rule, TagMask};

    /// Build a Wm with `num_tags` tags and a single monitor reporting `num=0`.
    fn wm_with(num_tags: usize) -> Wm {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.model.tags.num_tags = num_tags;
        wm.core
            .state
            .model
            .monitors
            .push(MonitorBuilder::new().configure(|m| m.num = 0).build());
        wm
    }

    /// Minimal Add command: only the given knobs are set, rest left to defaults.
    fn add(
        class: Option<&str>,
        tag: Option<u32>,
        on_monitor: Option<MonitorSelector>,
    ) -> PendingTmpRuleCmd {
        PendingTmpRuleCmd::Add {
            class: class.map(str::to_owned),
            instance: None,
            title: None,
            is_floating: None,
            tag,
            on_monitor,
            geometry: None,
            borderless: false,
            timeout_ms: 5_000,
        }
    }

    /// Push an expired entry directly, bypassing Add validation.
    fn inject_expired(behavior: &mut crate::core_state::WmBehavior, id: u64) {
        behavior.pending_tmp_rules.push(PendingTmpRule {
            id,
            rule: Rule {
                class: None,
                instance: None,
                title: None,
                tags: TagMask::EMPTY,
                is_floating: None,
                monitor: MonitorSelector::Any,
                geometry: None,
                borderless: false,
                scratchpad: None,
            },
            deadline: Instant::now() - Duration::from_secs(1),
        });
    }

    #[test]
    fn bare_add_without_matcher_or_effect_is_rejected() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(&mut wm.core_mut().state, add(None, None, None))
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn tag_beyond_runtime_num_tags_is_rejected() {
        let mut wm = wm_with(3);
        // 3 is the last valid tag with num_tags=3; 4 exceeds it.
        assert!(matches!(
            wm.with_ctx(|wm| handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(Some("x"), Some(3), None)
            )),
            Response::PendingTmpRuleAdded { .. }
        ));
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(&mut wm.core_mut().state, add(Some("x"), Some(4), None))
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn on_monitor_with_no_matching_monitor_is_rejected() {
        let mut wm = wm_with(9); // only monitor num 0 exists
        assert!(matches!(
            wm.with_ctx(|wm| handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(Some("x"), None, Some(MonitorSelector::Index(0)))
            )),
            Response::PendingTmpRuleAdded { .. }
        ));
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(Some("x"), None, Some(MonitorSelector::Index(1))),
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn on_monitor_name_resolves_against_connected_monitors() {
        let mut wm = wm_with(9);
        wm.core
            .state
            .model
            .monitors
            .push(MonitorBuilder::new().named("DP-1").build());
        assert!(matches!(
            wm.with_ctx(|wm| handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(
                    Some("x"),
                    None,
                    Some(MonitorSelector::Name("DP-1".to_owned()))
                )
            )),
            Response::PendingTmpRuleAdded { .. }
        ));
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(
                    Some("x"),
                    None,
                    Some(MonitorSelector::Name("HDMI-9".to_owned())),
                ),
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn geometry_add_is_valid_and_counts_as_effect() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                PendingTmpRuleCmd::Add {
                    class: Some("pin-me".to_owned()),
                    instance: None,
                    title: None,
                    is_floating: None,
                    tag: None,
                    on_monitor: None,
                    geometry: Some(crate::types::RuleGeometry {
                        x: 100,
                        y: 50,
                        width: 800,
                        height: 600,
                    }),
                    borderless: false,
                    timeout_ms: 5_000,
                },
            )
        });
        assert!(
            matches!(resp, Response::PendingTmpRuleAdded { .. }),
            "{resp:?}"
        );
    }

    #[test]
    fn geometry_with_degenerate_size_is_rejected() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                PendingTmpRuleCmd::Add {
                    class: Some("pin-me".to_owned()),
                    instance: None,
                    title: None,
                    is_floating: None,
                    tag: None,
                    on_monitor: None,
                    geometry: Some(crate::types::RuleGeometry {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 600,
                    }),
                    borderless: false,
                    timeout_ms: 5_000,
                },
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn tile_conflicts_with_geometry() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                PendingTmpRuleCmd::Add {
                    class: Some("pin-me".to_owned()),
                    instance: None,
                    title: None,
                    is_floating: Some(false),
                    tag: None,
                    on_monitor: None,
                    geometry: Some(crate::types::RuleGeometry {
                        x: 0,
                        y: 0,
                        width: 800,
                        height: 600,
                    }),
                    borderless: false,
                    timeout_ms: 5_000,
                },
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn borderless_only_add_counts_as_effect() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                PendingTmpRuleCmd::Add {
                    class: None,
                    instance: None,
                    title: None,
                    is_floating: None,
                    tag: None,
                    on_monitor: None,
                    geometry: None,
                    borderless: true,
                    timeout_ms: 5_000,
                },
            )
        });
        assert!(
            matches!(resp, Response::PendingTmpRuleAdded { .. }),
            "{resp:?}"
        );
    }

    #[test]
    fn any_monitor_without_a_matcher_or_other_effect_is_rejected() {
        let mut wm = wm_with(9);
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                add(None, None, Some(MonitorSelector::Any)),
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn list_omits_and_drops_expired_entries() {
        let mut wm = wm_with(9);
        wm.with_ctx(|wm| inject_expired(&mut wm.core_mut().state.behavior, 7));
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(&mut wm.core_mut().state, PendingTmpRuleCmd::List)
        });
        let Response::PendingTmpRuleList(entries) = resp else {
            panic!("unexpected response {resp:?}");
        };
        assert!(entries.is_empty());
        // The entry is actually removed, not just hidden from the listing.
        assert!(
            wm.test_ctx()
                .core()
                .state
                .behavior
                .pending_tmp_rules
                .is_empty()
        );
    }

    #[test]
    fn cancel_of_expired_entry_reports_not_found() {
        let mut wm = wm_with(9);
        wm.with_ctx(|wm| inject_expired(&mut wm.core_mut().state.behavior, 7));
        let resp = wm.with_ctx(|wm| {
            handle_pending_tmp_rule(
                &mut wm.core_mut().state,
                PendingTmpRuleCmd::Cancel { id: 7 },
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }
}
