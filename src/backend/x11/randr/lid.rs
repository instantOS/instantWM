//! Lid-switch suppression projection.

use super::crtc::{CrtcChange, RandrConfigurator, available_crtc};
use super::snapshot::RandrSnapshot;
use crate::backend::output::{LidOutput, OutputConnectorKind};
use crate::backend::x11::X11RuntimeConfig;
use crate::output_mirror::MonitorPolicy;
use crate::types::Point;
use std::collections::HashSet;

/// Overlay transient suppression without changing the user's monitor policy.
pub(super) fn project_lid_policy(
    randr: &mut RandrConfigurator<'_>,
    runtime: &mut X11RuntimeConfig,
    policy: &MonitorPolicy,
) -> MonitorPolicy {
    let suppressed = lid_suppressed_outputs(randr.snapshot(), runtime, policy);
    let restore: Vec<_> = runtime
        .lid_restore
        .keys()
        .filter(|name| !suppressed.contains(*name))
        .cloned()
        .collect();
    for name in restore {
        let Some(mut change) = runtime.lid_restore.get(&name).cloned() else {
            continue;
        };
        if !policy.is_explicitly_disabled(&name) && !randr.snapshot().active_names().contains(&name)
        {
            // The old CRTC may now belong to another head after docking.
            let snapshot = randr.snapshot();
            if let Some(output) = snapshot.output(&name)
                && let Some(crtc) = available_crtc(snapshot, output)
            {
                change.crtc = crtc;
                randr.apply_change(&name, change);
            }
            if !randr.snapshot().active_names().contains(&name) {
                continue;
            }
        }
        runtime.lid_restore.remove(&name);
    }
    let mut effective = policy.clone();
    for name in suppressed {
        let mut config = policy.effective(&name).cloned().unwrap_or_default();
        config.enable = Some(false);
        effective.configs.insert(name, config);
    }
    effective
}

/// Capture only active panel scanout state; repeated RandR events must never
/// replace restoration intent with the disabled CRTC state.
fn lid_suppressed_outputs(
    snapshot: &RandrSnapshot,
    runtime: &mut X11RuntimeConfig,
    policy: &MonitorPolicy,
) -> HashSet<String> {
    let connected = snapshot.connected_names();
    runtime
        .lid_restore
        .retain(|name, _| connected.contains(name));
    let heads = snapshot.connected().map(|output| {
        let internal = is_internal_connector(&output.name);
        let crtc = snapshot.crtcs.get(&output.info.crtc);
        LidOutput {
            id: output.name.clone().into(),
            connector: if internal {
                OutputConnectorKind::Internal
            } else {
                OutputConnectorKind::External
            },
            enabled: !policy.is_explicitly_disabled(&output.name)
                && (crtc.is_some_and(|c| c.mode != 0)
                    || runtime.lid_restore.contains_key(&output.name)
                    || (internal
                        && policy
                            .effective(&output.name)
                            .is_some_and(|c| c.enable != Some(false)))),
        }
    });
    let projected = runtime.lid_output_policy.evaluate(heads);
    let suppressed: HashSet<String> = projected.suppressed.into_iter().map(|id| id.0).collect();
    for name in &suppressed {
        if runtime.lid_restore.contains_key(name) {
            continue;
        }
        let Some(output) = snapshot.output(name) else {
            continue;
        };
        let Some(crtc) = snapshot
            .crtcs
            .get(&output.info.crtc)
            .filter(|crtc| crtc.mode != 0)
        else {
            continue;
        };
        runtime.lid_restore.insert(
            name.clone(),
            CrtcChange {
                crtc: output.info.crtc,
                x: crtc.x,
                y: crtc.y,
                mode: crtc.mode,
                rotation: crtc.rotation,
                outputs: vec![output.id],
                extent: Some(Point::new(
                    i32::from(crtc.x) + i32::from(crtc.width),
                    i32::from(crtc.y) + i32::from(crtc.height),
                )),
            },
        );
    }
    suppressed
}

fn is_internal_connector(name: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|prefix| {
        name.strip_prefix(prefix).is_some_and(|suffix| {
            suffix.is_empty()
                || suffix.starts_with('-')
                || suffix.starts_with(|c: char| c.is_ascii_digit())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::mirror::gluable_mirrors;
    use super::super::test_support::{lid_snapshot, mirror_configs};
    use super::{is_internal_connector, lid_suppressed_outputs};
    use crate::backend::x11::X11RuntimeConfig;
    use crate::config::config_toml::MonitorConfig;
    use crate::output_mirror::MonitorPolicy;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn lid_projection_keeps_scanout_intent_across_disabled_crtc_notifications() {
        let mut runtime = X11RuntimeConfig::default();
        runtime.lid_output_policy.set_closed(true);
        let policy = MonitorPolicy::default();
        assert_eq!(
            lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &policy),
            HashSet::from(["eDP-1".into()])
        );
        let saved = &runtime.lid_restore["eDP-1"];
        assert_eq!((saved.x, saved.y, saved.mode), (40, 20, 1));
        assert_eq!(
            lid_suppressed_outputs(&lid_snapshot(false, true), &mut runtime, &policy),
            HashSet::from(["eDP-1".into()])
        );
        assert_eq!(runtime.lid_restore["eDP-1"].mode, 1);
        runtime.lid_output_policy.set_closed(false);
        assert!(
            lid_suppressed_outputs(&lid_snapshot(false, true), &mut runtime, &policy).is_empty()
        );
    }

    #[test]
    fn undocking_keeps_panel_suppressed_until_lid_opens() {
        let mut runtime = X11RuntimeConfig::default();
        runtime.lid_output_policy.set_closed(true);
        let policy = MonitorPolicy::default();
        lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &policy);
        let mut unplugged = lid_snapshot(false, false);
        unplugged.outputs.retain(|output| output.name == "eDP-1");
        assert!(lid_suppressed_outputs(&unplugged, &mut runtime, &policy).contains("eDP-1"));
        assert!(runtime.lid_restore.contains_key("eDP-1"));
        runtime.lid_output_policy.set_closed(false);
        assert!(lid_suppressed_outputs(&unplugged, &mut runtime, &policy).is_empty());
        runtime.lid_output_policy.set_closed(true);
        assert!(
            lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &policy)
                .contains("eDP-1")
        );
    }

    #[test]
    fn lid_suppresses_the_only_display_without_enabling_an_explicitly_disabled_panel() {
        let mut runtime = X11RuntimeConfig::default();
        runtime.lid_output_policy.set_closed(true);
        let policy = MonitorPolicy::default();
        assert!(
            lid_suppressed_outputs(&lid_snapshot(true, false), &mut runtime, &policy)
                .contains("eDP-1")
        );
        let mut runtime = X11RuntimeConfig::default();
        runtime.lid_output_policy.set_closed(true);
        assert!(
            lid_suppressed_outputs(&lid_snapshot(false, true), &mut runtime, &policy).is_empty()
        );
        let disabled = MonitorPolicy::new(&HashMap::from([(
            "eDP-1".into(),
            MonitorConfig {
                enable: Some(false),
                ..Default::default()
            },
        )]));
        assert!(
            lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &disabled).is_empty()
        );
        assert!(runtime.lid_restore.is_empty());
    }

    #[test]
    fn lid_suppression_releases_external_mirror_even_when_external_policy_disables_it() {
        let mut runtime = X11RuntimeConfig::default();
        runtime.lid_output_policy.set_closed(true);
        let policy = mirror_configs([]);
        let suppressed = lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &policy);
        let mut effective = policy.clone();
        for name in suppressed {
            effective.configs.insert(
                name,
                MonitorConfig {
                    enable: Some(false),
                    ..Default::default()
                },
            );
        }
        assert!(
            gluable_mirrors(&effective, &HashSet::from(["DP-1".into(), "eDP-1".into()])).is_empty()
        );
        let policy = MonitorPolicy::new(&HashMap::from([(
            "DP-1".into(),
            MonitorConfig {
                enable: Some(false),
                ..Default::default()
            },
        )]));
        assert!(
            lid_suppressed_outputs(&lid_snapshot(true, true), &mut runtime, &policy)
                .contains("eDP-1")
        );
    }

    #[test]
    fn connector_classification_accepts_xorg_names_only() {
        for name in ["eDP", "eDP-1", "eDP1", "LVDS-1-1", "DSI-1"] {
            assert!(is_internal_connector(name));
        }
        for name in ["DP-1", "HDMI-1", "eDPfake", "LVDSfake"] {
            assert!(!is_internal_connector(name));
        }
    }
}
