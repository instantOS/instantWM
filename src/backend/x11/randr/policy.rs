//! Policy passes that reconcile every RandR output.

use super::crtc::{CrtcRequest, RandrConfigurator};
use super::lid::project_lid_policy;
use super::mirror::{gluable_mirrors, mirror_policy_for, preferred_mirror_rotation};
use super::mode::ModeRequest;
use crate::backend::output::{
    OutputPosition, OutputPositionSource, plan_automatic_output_positions, position_after,
};
use crate::backend::x11::X11RuntimeConfig;
use crate::config::config_toml::MonitorConfig;
use crate::output_mirror::MonitorPolicy;
use crate::types::{MonitorPosition, Point, Rect};
use std::collections::{HashMap, HashSet};
use x11rb::rust_connection::RustConnection;

/// Apply the complete monitor policy and settle the layout.
pub fn apply_output_policy(
    conn: &RustConnection,
    runtime: &mut X11RuntimeConfig,
    policy: &MonitorPolicy,
) {
    if let Some(mut randr) = RandrConfigurator::new(conn, runtime.root) {
        apply_policy(&mut randr, runtime, policy);
    }
}

/// Pass 1 configures every output that is not about to mirror a presenting
/// source, pass 2 glues declared mirrors onto the state pass 1 produced and
/// releases heads that stopped mirroring, then automatic outputs are
/// compacted (re-gluing mirrors whose source moved) and the framebuffer is
/// fitted to the result.
pub(super) fn apply_policy(
    randr: &mut RandrConfigurator<'_>,
    runtime: &mut X11RuntimeConfig,
    policy: &MonitorPolicy,
) {
    let effective = project_lid_policy(randr, runtime, policy);
    let policy = &effective;
    apply_monitor_configs(randr, policy);
    apply_mirror_configs(
        randr,
        policy,
        &mut runtime.mirror_heads,
        &mut runtime.automatic_outputs,
    );
    if compact_automatic_output_layout(
        randr,
        policy,
        &runtime.automatic_outputs,
        &runtime.mirror_heads,
    ) {
        apply_mirror_configs(
            randr,
            policy,
            &mut runtime.mirror_heads,
            &mut runtime.automatic_outputs,
        );
    }
    randr.fit_framebuffer();
    // The active CRTC set (and therefore the fastest scanout rate) may have
    // changed. Keep animation pacing in sync for the next timer tick.
    runtime.set_active_refresh_millihertz(randr.snapshot().max_active_refresh_millihertz());
}

/// Pass 1: apply exactly one effective policy per connected output. A named
/// entry shadows the wildcard instead of relying on two order-dependent
/// modesets.
fn apply_monitor_configs(randr: &mut RandrConfigurator<'_>, policy: &MonitorPolicy) {
    let connected = randr.snapshot().connected_names();
    let gluable = gluable_mirrors(policy, &connected);
    let mut names: Vec<_> = connected.difference(&gluable).collect();
    names.sort();
    for name in names {
        if let Some(config) = policy.effective(name) {
            randr.configure(name, &CrtcRequest::from_config(config));
        }
    }
}

/// Pass 2: point declared mirrors at their presenting source and release the
/// heads that stopped mirroring.
///
/// `mirror_heads` records the heads this policy glued, so only those are ever
/// released; outputs cloned by other tools (`xrandr --same-as`) are left
/// alone and merely fold into one monitor. A mirror whose source is not
/// presenting behaves as an ordinary output until the source returns.
fn apply_mirror_configs(
    randr: &mut RandrConfigurator<'_>,
    policy: &MonitorPolicy,
    mirror_heads: &mut HashSet<String>,
    automatic_outputs: &mut HashSet<String>,
) {
    if policy.mirrors.is_empty() && mirror_heads.is_empty() {
        return;
    }
    // Sources are never mirrors, so this pass does not move them: one
    // snapshot answers every source and mode lookup.
    let snapshot = randr.snapshot();
    let connected = snapshot.connected_names();
    let sources: HashMap<_, _> = snapshot
        .active()
        .map(|(output, rect)| {
            let rotation = snapshot.crtcs[&output.info.crtc].rotation;
            (output.name.clone(), (rect, rotation))
        })
        .collect();
    let glued: Vec<(String, CrtcRequest)> = policy
        .mirrors
        .iter()
        .filter(|(mirror, _)| connected.contains(*mirror))
        .filter_map(|(mirror, target)| {
            let &(rect, source_rotation) = sources.get(target.source.as_str())?;
            let output = snapshot.output(mirror)?;
            let rotation = preferred_mirror_rotation(snapshot, output, source_rotation);
            let modes = snapshot.modes_of(mirror);
            let request = mirror_policy_for(policy, mirror, &target.source, rect, rotation, &modes);
            Some((mirror.clone(), request))
        })
        .collect();
    mirror_heads.retain(|name| connected.contains(name));

    for (mirror, request) in glued {
        randr.configure(&mirror, &request);
        automatic_outputs.remove(&mirror);
        if request.enable {
            mirror_heads.insert(mirror);
        } else {
            mirror_heads.remove(&mirror);
        }
    }

    let mut released: Vec<String> = mirror_heads
        .iter()
        .filter(|name| {
            policy
                .mirrors
                .source_of(name)
                .is_none_or(|source| !sources.contains_key(source))
        })
        .cloned()
        .collect();
    released.sort();
    for name in released {
        mirror_heads.remove(&name);
        release_mirror_head(randr, policy, &name, mirror_heads, automatic_outputs);
    }
}

/// Turn a head that stopped mirroring back into an ordinary output: its own
/// policy, its preferred mode unless configured, and, without a configured
/// position, an automatic place right of the layout.
fn release_mirror_head(
    randr: &mut RandrConfigurator<'_>,
    policy: &MonitorPolicy,
    name: &str,
    mirror_heads: &HashSet<String>,
    automatic_outputs: &mut HashSet<String>,
) {
    let default = MonitorConfig::default();
    let config = policy.effective(name).unwrap_or(&default);
    let mut request = CrtcRequest::from_config(config);
    if !request.enable {
        automatic_outputs.remove(name);
        randr.configure(name, &request);
        return;
    }
    if config.resolution.is_none() {
        request.mode = ModeRequest::Preferred;
    }
    if request.position.is_none() {
        let position = position_after(
            randr
                .snapshot()
                .active()
                .filter(|(output, _)| output.name != name && !mirror_heads.contains(&output.name))
                .map(|(_, rect)| rect),
        );
        request.position = Some(MonitorPosition::Absolute(position));
        automatic_outputs.insert(name.to_string());
    }
    log::info!("output {name} stopped mirroring and becomes an independent output");
    randr.configure(name, &request);
}

/// Attempt automatic activation only for connectors that the runtime has
/// identified as physically new. Returns the newly active outputs whose
/// positioning is owned by the automatic policy.
///
/// Declared mirrors of a connected source are left to [`apply_policy`],
/// which glues them onto their source instead of giving them a position.
pub(super) fn configure_new_outputs(
    randr: &mut RandrConfigurator<'_>,
    policy: &MonitorPolicy,
    candidates: &HashSet<String>,
) -> HashSet<String> {
    let snapshot = randr.snapshot();
    let gluable = gluable_mirrors(policy, &snapshot.connected_names());
    let inactive: Vec<String> = snapshot
        .connected()
        .filter(|output| {
            output.info.crtc == 0
                && candidates.contains(&output.name)
                && !gluable.contains(&output.name)
        })
        .map(|output| output.name.clone())
        .collect();
    let default = MonitorConfig::default();
    for name in inactive {
        let request = CrtcRequest::from_config(policy.effective(&name).unwrap_or(&default));
        if request.enable {
            randr.configure(&name, &request);
        }
    }

    let active = randr.snapshot().active_names();
    candidates
        .iter()
        .filter(|name| active.contains(*name) && !gluable.contains(*name))
        .filter(|name| {
            policy
                .effective(name)
                .is_none_or(|config| config.position.is_none())
        })
        .cloned()
        .collect()
}

pub(super) fn new_auto_enable_candidates(
    previous_connected: &HashSet<String>,
    connected: &HashSet<String>,
    active: &HashSet<String>,
    policy: &MonitorPolicy,
) -> HashSet<String> {
    connected
        .difference(previous_connected)
        .filter(|name| !active.contains(*name) && !policy.is_explicitly_disabled(name))
        .cloned()
        .collect()
}

/// Close holes left by removed automatically positioned outputs. Outputs with
/// an explicit named or wildcard position anchor the layout and are never
/// moved by this policy. Returns whether any output moved.
fn compact_automatic_output_layout(
    randr: &mut RandrConfigurator<'_>,
    policy: &MonitorPolicy,
    automatic_outputs: &HashSet<String>,
    mirror_heads: &HashSet<String>,
) -> bool {
    let outputs = randr.snapshot().active_rects();
    let moves = planned_automatic_positions(&outputs, policy, automatic_outputs, mirror_heads);
    for (name, position) in &moves {
        randr.configure(name, &CrtcRequest::at(*position));
    }
    !moves.is_empty()
}

/// The position moves that compact the automatic outputs around the anchored
/// ones.
fn planned_automatic_positions(
    outputs: &[(String, Rect)],
    policy: &MonitorPolicy,
    automatic_outputs: &HashSet<String>,
    mirror_heads: &HashSet<String>,
) -> Vec<(String, Point)> {
    let mut positions: Vec<_> = outputs
        .iter()
        // A mirror head presents its source's region; planning it as a
        // positioning would mark that region occupied and shift the source.
        .filter(|(name, _)| !mirror_heads.contains(name))
        .map(|(name, rect)| {
            let automatic = automatic_outputs.contains(name)
                && policy
                    .effective(name)
                    .is_none_or(|config| config.position.is_none());
            OutputPosition {
                id: name.clone(),
                rect: *rect,
                source: if automatic {
                    OutputPositionSource::Automatic
                } else {
                    OutputPositionSource::ClientManaged
                },
            }
        })
        .collect();
    plan_automatic_output_positions(&mut positions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::output;
    use super::{new_auto_enable_candidates, planned_automatic_positions};
    use crate::config::config_toml::MonitorConfig;
    use crate::output_mirror::MonitorPolicy;
    use crate::types::{Point, Rect};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn automatic_layout_closes_holes_but_preserves_explicit_anchors() {
        let outputs = vec![
            output("DP-1", Rect::new(1920, 0, 1920, 1080)),
            output("HDMI-1", Rect::new(5000, 0, 1920, 1080)),
        ];
        let automatic: HashSet<_> = ["DP-1".to_string(), "HDMI-1".to_string()]
            .into_iter()
            .collect();
        assert_eq!(
            planned_automatic_positions(
                &outputs,
                &MonitorPolicy::default(),
                &automatic,
                &HashSet::new()
            ),
            vec![
                ("DP-1".to_string(), Point::new(0, 0)),
                ("HDMI-1".to_string(), Point::new(1920, 0)),
            ]
        );

        let mut configs = HashMap::new();
        configs.insert(
            "DP-1".to_string(),
            MonitorConfig {
                position: Some("1920,0".to_string()),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(
            planned_automatic_positions(
                &outputs,
                &MonitorPolicy::new(&configs),
                &automatic,
                &HashSet::new()
            ),
            vec![("HDMI-1".to_string(), Point::new(3840, 0))]
        );
    }

    #[test]
    fn planned_positions_exclude_mirror_heads_so_the_source_keeps_its_rect() {
        // The mirror shares its source's rectangle and sorts before it, so
        // planning it would mark the rectangle occupied and shift the source
        // right, displacing whatever sits under the cursor.
        let outputs = vec![
            output("DP-1", Rect::new(0, 0, 1920, 1080)),
            output("eDP-1", Rect::new(0, 0, 1920, 1080)),
            output("HDMI-1", Rect::new(3840, 0, 1920, 1080)),
        ];
        let automatic: HashSet<_> = ["DP-1", "eDP-1", "HDMI-1"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let mirror_heads: HashSet<_> = ["DP-1".to_string()].into_iter().collect();

        assert_eq!(
            planned_automatic_positions(
                &outputs,
                &MonitorPolicy::default(),
                &automatic,
                &mirror_heads
            ),
            vec![("HDMI-1".to_string(), Point::new(1920, 0))]
        );
    }

    #[test]
    fn a_released_mirror_takes_part_in_positioning_again() {
        // Once released, a former mirror is an ordinary automatic output.
        let outputs = vec![
            output("eDP-1", Rect::new(0, 0, 1920, 1080)),
            output("DP-1", Rect::new(3840, 0, 1920, 1080)),
        ];
        let automatic: HashSet<_> = ["DP-1".to_string()].into_iter().collect();

        assert_eq!(
            planned_automatic_positions(
                &outputs,
                &MonitorPolicy::default(),
                &automatic,
                &HashSet::new()
            ),
            vec![("DP-1".to_string(), Point::new(1920, 0))]
        );
    }

    #[test]
    fn external_crtc_disable_is_not_a_new_connector() {
        let connected: HashSet<_> = ["DP-1".to_string()].into_iter().collect();
        assert!(
            new_auto_enable_candidates(
                &connected,
                &connected,
                &HashSet::new(),
                &MonitorPolicy::default()
            )
            .is_empty()
        );
        assert_eq!(
            new_auto_enable_candidates(
                &HashSet::new(),
                &connected,
                &HashSet::new(),
                &MonitorPolicy::default(),
            ),
            connected
        );
    }
}
