use crate::config::config_toml::MonitorConfig;
use crate::contexts::WmCtx;
use crate::ipc_types::{MonitorCommand, Response};
use crate::monitor::focus_monitor;
use crate::output_mirror::{MirrorConfigError, MirrorMap};
use crate::types::{MonitorDirection, MonitorSelector};
use std::collections::HashMap;
pub fn handle_monitor_command(ctx: &mut WmCtx<'_>, cmd: MonitorCommand) -> Response {
    match cmd {
        MonitorCommand::List => list_monitors(ctx),
        MonitorCommand::Switch { monitor } => switch_monitor(ctx, monitor),
        MonitorCommand::Next { count } => step_monitor(ctx, MonitorDirection::Next, count),
        MonitorCommand::Prev { count } => step_monitor(ctx, MonitorDirection::Prev, count),
        MonitorCommand::Set { identifier, config } => {
            set_monitor_config(ctx, identifier, config, false)
        }
        MonitorCommand::Modes { identifier } => list_modes(ctx, identifier),
    }
}

fn list_monitors(ctx: &mut WmCtx<'_>) -> Response {
    let outputs = ctx.get_outputs();
    let selected_id = ctx.core().state.model.selected_monitor_id();
    let mirror_map = &ctx.core().state.derived.monitor_policy.mirrors;
    // The same discovery the monitor layout uses, so each monitor finds its
    // own output (with the heads presenting it) by name.
    let output_info: HashMap<_, _> =
        crate::monitor::logical_outputs(outputs, mirror_map, &ctx.core().state.model)
            .into_iter()
            .map(|output| (output.name.clone(), output))
            .collect();

    let monitors: Vec<crate::ipc_types::MonitorInfo> = ctx
        .core()
        .state
        .model
        .monitors_iter()
        .enumerate()
        .map(|(pos, (id, m))| {
            let output = output_info.get(&m.name);
            let requested_mirrors: Vec<String> = mirror_map
                .iter()
                .filter(|(_, target)| target.source == m.name)
                .map(|(name, _)| name.clone())
                .collect();
            crate::ipc_types::MonitorInfo {
                id: id.get(),
                position: pos,
                backend_index: m.num,
                name: m.name.clone(),
                width: m.monitor_rect.w,
                height: m.monitor_rect.h,
                x: m.monitor_rect.x,
                y: m.monitor_rect.y,
                is_selected: id == selected_id,
                vrr_support: output
                    .map(|o| o.vrr_support)
                    .unwrap_or(crate::backend::BackendVrrSupport::Unsupported),
                vrr_mode: output.and_then(|o| o.vrr_mode),
                vrr_enabled: output.is_some_and(|o| o.vrr_enabled),
                mirrors: output.map(|o| o.mirrors.clone()).unwrap_or_default(),
                requested_mirrors,
            }
        })
        .collect();

    Response::MonitorList(monitors)
}

fn switch_monitor(ctx: &mut WmCtx<'_>, selector: MonitorSelector) -> Response {
    match crate::monitor::resolve_concrete_monitor(
        &ctx.core().state.model,
        &selector,
        "monitor switch",
    ) {
        Ok(target) => {
            let changed = crate::focus::select_monitor(ctx, target);
            if changed {
                crate::mouse::warp::warp_pointer_to_monitor(ctx, target);
            }
            Response::ok()
        }
        Err(error) => Response::err(error),
    }
}

fn step_monitor(ctx: &mut WmCtx<'_>, direction: MonitorDirection, count: u32) -> Response {
    for _ in 0..count.max(1) {
        focus_monitor(ctx, direction);
    }
    Response::ok()
}

/// Merge a `monitor set` patch onto a stored monitor config.
///
/// `Some` patch fields overwrite the stored value, `None` keeps it. The
/// `mirror` field follows the IPC sentinel protocol: `None` keeps the
/// current mirror, `Some("")` (the CLI `--mirror none` mapping) clears it,
/// and `Some(target)` declares a new mirror, dropping the shadowed `position`
/// and `scale`: a mirror head presents its source's region and owns neither.
/// Its mode and transform stay, since they describe the physical head.
///
/// `mirror_fit` merges like the other kept fields and is deliberately NOT
/// part of the shadowed set, so it survives mirror re-declarations. Clearing
/// the mirror also clears the fit: a fit without a mirror is meaningless
/// (apply-time sanitization would drop it anyway).
fn merge_monitor_config(existing: Option<&MonitorConfig>, patch: MonitorConfig) -> MonitorConfig {
    let mut candidate = existing.cloned().unwrap_or_default();
    if patch.tag_slots.is_some() {
        candidate.tag_slots = patch.tag_slots;
    }
    if patch.resolution.is_some() {
        candidate.resolution = patch.resolution;
    }
    if patch.refresh_rate.is_some() {
        candidate.refresh_rate = patch.refresh_rate;
    }
    if patch.position.is_some() {
        candidate.position = patch.position;
    }
    if patch.scale.is_some() {
        candidate.scale = patch.scale;
    }
    if patch.transform.is_some() {
        candidate.transform = patch.transform;
    }
    if patch.enable.is_some() {
        candidate.enable = patch.enable;
    }
    if patch.vrr.is_some() {
        candidate.vrr = patch.vrr;
    }
    if patch.mirror_fit.is_some() {
        candidate.mirror_fit = patch.mirror_fit;
    }
    match patch.mirror {
        None => {}
        Some(target) if target.is_empty() => {
            candidate.mirror = None;
            candidate.mirror_fit = None;
        }
        Some(target) => {
            candidate.mirror = Some(target);
            candidate.position = None;
            candidate.scale = None;
        }
    }
    candidate
}

/// Merge `patch` into the stored entry for `identifier` and validate the
/// result before committing it.
///
/// Validation runs against the prospective config map: fatal
/// [`MirrorConfigError`]s keyed to the edited entry (including the wildcard
/// `"*"` entry when the identifier resolves to it) reject the command, and a
/// mirror target declared by the patch must name a connected output. Nothing
/// is stored and no apply is queued until both checks pass; fatal findings
/// about *other* entries are left to degrade at apply time, where
/// sanitization logs them.
pub(super) fn set_monitor_config(
    ctx: &mut WmCtx<'_>,
    identifier: String,
    mut patch: MonitorConfig,
    persist: bool,
) -> Response {
    if patch
        .mirror
        .as_deref()
        .is_some_and(|m| m.trim().is_empty() || m.eq_ignore_ascii_case("none"))
    {
        patch.mirror = Some(String::new());
    }
    let core_state = &ctx.core().state;
    let resolved_id = if identifier == "focused" {
        let name = core_state.model.expect_selected_monitor().name.clone();
        if name.is_empty() {
            "*".to_string()
        } else {
            name
        }
    } else {
        identifier
    };

    // The merge consumes the patch; remember whether it declares a mirror,
    // since only that case is connectivity-checked below.
    let declared_mirror = patch.mirror.clone();
    let candidate =
        merge_monitor_config(core_state.config.monitors.get(&resolved_id), patch.clone());

    let mut prospective = core_state.config.monitors.clone();
    prospective.insert(resolved_id.clone(), candidate.clone());
    if let Err(error) = candidate.validated(&resolved_id) {
        return Response::err(error);
    }
    let (_, errors) = MirrorMap::build(&prospective);
    for error in errors {
        if error.is_fatal() && error.declaration_key() == resolved_id.as_str() {
            return Response::err(format!("{error}"));
        }
    }

    // Only a target declared by this patch is checked for connectivity: a
    // command that leaves the mirror untouched or clears it must keep
    // working while the current source is unplugged.
    if let Some(target) = declared_mirror.as_deref()
        && !target.is_empty()
    {
        let connected = ctx.connected_output_names();
        if !connected.iter().any(|name| name == target) {
            let error = MirrorConfigError::SourceNotConnected {
                output: resolved_id.clone(),
                r#source: target.to_string(),
            };
            return Response::err(format!("{error} (connected: {})", connected.join(", ")));
        }
    }

    if persist {
        let mut fields = serde_json::json!(patch);
        let mut edits = Vec::new();
        for (field, v) in fields.as_object_mut().unwrap() {
            let cleared = match declared_mirror.as_deref() {
                Some("") => matches!(field.as_str(), "mirror" | "mirror_fit"),
                Some(_) => matches!(field.as_str(), "position" | "scale"),
                None => false,
            };
            if cleared || !v.is_null() {
                edits.push((
                    format!("monitors.{resolved_id}.{field}"),
                    (!cleared).then(|| v.take()),
                ));
            }
        }
        if let Err(e) = crate::config::persist::save(ctx.backend_kind(), edits, |disk| {
            let (_, errors) = MirrorMap::build(&disk.monitors);
            if let Some(e) = errors
                .into_iter()
                .find(|e| e.is_fatal() && e.declaration_key() == resolved_id)
            {
                return Err(e.to_string());
            }
            if declared_mirror.as_deref() == Some("")
                && disk
                    .monitors
                    .get(&resolved_id)
                    .is_some_and(|m| m.mirror.is_some())
            {
                return Err("cannot clear an inherited mirror".into());
            }
            Ok(())
        }) {
            return Response::err(e);
        }
    }
    ctx.core_mut()
        .state
        .config
        .monitors
        .insert(resolved_id, candidate);
    ctx.core_mut().work.queue_monitor_config_apply();
    Response::ok()
}

fn list_modes(ctx: &mut WmCtx<'_>, identifier: String) -> Response {
    let display_names: Vec<String> = match identifier.as_str() {
        "all" => ctx.connected_output_names(),
        "focused" => {
            let name = ctx
                .core()
                .state
                .model
                .expect_selected_monitor()
                .name
                .clone();
            if name.is_empty() {
                // List all displays
                if ctx.backend_kind() == crate::backend::BackendKind::Wayland {
                    ctx.connected_output_names()
                } else {
                    // For X11, get names from monitor list
                    ctx.core()
                        .state
                        .model
                        .monitors_iter()
                        .map(|(_, m)| m.name.clone())
                        .filter(|n| !n.is_empty())
                        .collect()
                }
            } else {
                vec![name]
            }
        }
        name => vec![name.to_string()],
    };

    let mut all_modes = Vec::new();

    for display_name in &display_names {
        let modes = ctx.list_display_modes(display_name);

        all_modes.push(crate::ipc_types::DisplayModes {
            name: display_name.clone(),
            modes,
        });
    }

    Response::MonitorModes(all_modes)
}

#[cfg(test)]
mod tests {
    use super::list_monitors;
    use crate::test_support::TestWm as Wm;

    use crate::ipc_types::{MonitorCommand, Response};
    use crate::test_support::MonitorBuilder;
    use crate::types::Monitor;

    #[test]
    fn monitor_ipc_separates_stable_id_from_spatial_position() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let first = wm.core.state.model.monitors.push(Monitor::default());
        let second = wm.core.state.model.monitors.push(Monitor::default());

        let Response::MonitorList(monitors) = wm.with_ctx(list_monitors) else {
            panic!("monitor list response");
        };

        assert_eq!(monitors[0].id, first.get());
        assert_eq!(monitors[0].position, 0);
        assert_eq!(monitors[1].id, second.get());
        assert_eq!(monitors[1].position, 1);
    }

    #[test]
    fn monitor_switch_resolves_output_name() {
        use crate::ipc_types::MonitorCommand;
        use crate::types::MonitorSelector;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.model.monitors.push(Monitor::default());
        let side_id = wm
            .core
            .state
            .model
            .monitors
            .push(MonitorBuilder::new().named("DP-1").build());

        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(
                wm,
                MonitorCommand::Switch {
                    monitor: MonitorSelector::Name("DP-1".to_owned()),
                },
            )
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        assert_eq!(wm.core.state.model.selected_monitor_id(), side_id);

        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(
                wm,
                MonitorCommand::Switch {
                    monitor: MonitorSelector::Name("HDMI-9".to_owned()),
                },
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    #[test]
    fn focused_switch_requires_a_connected_monitor() {
        use crate::ipc_types::MonitorCommand;
        use crate::types::MonitorSelector;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(
                wm,
                MonitorCommand::Switch {
                    monitor: MonitorSelector::Focused,
                },
            )
        });
        assert!(matches!(resp, Response::Err(_)), "{resp:?}");
    }

    /// `monitor set` command with just the fields the tests vary.
    fn set_cmd(
        identifier: &str,
        resolution: Option<&str>,
        scale: Option<f32>,
        mirror: Option<&str>,
    ) -> MonitorCommand {
        MonitorCommand::Set {
            identifier: identifier.to_owned(),
            config: crate::config::config_toml::MonitorConfig {
                resolution: resolution.map(str::to_string),
                scale,
                mirror: mirror.map(str::to_string),
                ..Default::default()
            },
        }
    }

    /// `monitor set` command varying only the mirror fields.
    fn set_mirror_cmd(
        identifier: &str,
        mirror: Option<&str>,
        mirror_fit: Option<crate::ipc_types::MirrorFit>,
    ) -> MonitorCommand {
        MonitorCommand::Set {
            identifier: identifier.to_owned(),
            config: crate::config::config_toml::MonitorConfig {
                mirror: mirror.map(str::to_string),
                mirror_fit,
                ..Default::default()
            },
        }
    }

    #[test]
    fn monitor_set_merges_instead_of_replacing() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());

        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, Some(2.0), None))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", Some("2560x1440"), None, None))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");

        let config = wm.core.state.config.monitors.get("DP-1").expect("entry");
        assert_eq!(config.resolution.as_deref(), Some("2560x1440"));
        assert_eq!(config.scale, Some(2.0), "omitted field was dropped");
        assert!(wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_mirror_to_unplugged_output_is_rejected() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, Some(2.0), None))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        wm.core.work.monitor_config = false;

        // A fresh WaylandBackend reports no outputs, so no target connects.
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, None, Some("HDMI-1")))
        });
        let Response::Err(message) = resp else {
            panic!("expected error, got {resp:?}");
        };
        assert!(message.contains("not connected"), "{message}");
        assert!(message.contains("connected:"), "{message}");

        // The rejected command must not touch config or queue an apply.
        let config = wm.core.state.config.monitors.get("DP-1").expect("entry");
        assert_eq!(config.mirror, None);
        assert_eq!(config.scale, Some(2.0));
        assert!(!wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_keeps_working_while_a_stored_mirror_source_is_unplugged() {
        use crate::config::config_toml::MonitorConfig;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.config.monitors.insert(
            "DP-1".to_owned(),
            MonitorConfig {
                mirror: Some("HDMI-1".to_owned()),
                ..MonitorConfig::default()
            },
        );
        wm.core.work.monitor_config = false;

        // The stored source is unplugged (a fresh WaylandBackend reports no
        // outputs), but this command leaves the mirror untouched: only a
        // patch declaring a mirror target is connectivity-checked, so an
        // unrelated field set must still succeed.
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, Some(2.0), None))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        let config = wm.core.state.config.monitors.get("DP-1").expect("entry");
        assert_eq!(config.mirror.as_deref(), Some("HDMI-1"));
        assert_eq!(config.scale, Some(2.0));
        assert!(wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_self_reference_is_rejected() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());

        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, None, Some("DP-1")))
        });
        let Response::Err(message) = resp else {
            panic!("expected error, got {resp:?}");
        };
        // Fatal build error keyed to the edited entry, reported before the
        // connectivity check ever runs.
        assert!(message.contains("cannot mirror itself"), "{message}");
        assert!(!wm.core.state.config.monitors.contains_key("DP-1"));
        assert!(!wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_clear_sentinel_drops_an_existing_mirror() {
        use crate::config::config_toml::MonitorConfig;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.config.monitors.insert(
            "DP-1".to_owned(),
            MonitorConfig {
                mirror: Some("HDMI-1".to_owned()),
                ..MonitorConfig::default()
            },
        );

        // Clearing skips the connectivity check: the source may simply be
        // unplugged right now.
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_cmd("DP-1", None, None, Some("none")))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        assert_eq!(wm.core.state.config.monitors["DP-1"].mirror, None);
        assert!(wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_mirror_fit_survives_unrelated_sets() {
        use crate::config::config_toml::{MirrorFit, MonitorConfig};

        // Stored mirror + fit, then an unrelated field arrives. Merge-level:
        // the unplugged-source IPC path has its own regression test
        // (`monitor_set_keeps_working_while_a_stored_mirror_source_is_unplugged`).
        let mirrored = MonitorConfig {
            mirror: Some("HDMI-1".into()),
            mirror_fit: Some(MirrorFit::Cover),
            ..MonitorConfig::default()
        };

        // An unrelated field set keeps both the mirror and its fit.
        let merged = super::merge_monitor_config(
            Some(&mirrored),
            MonitorConfig {
                scale: Some(2.0),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror.as_deref(), Some("HDMI-1"));
        assert_eq!(merged.mirror_fit, Some(MirrorFit::Cover));
        assert_eq!(merged.scale, Some(2.0));

        // A fit-only patch overwrites just the fit, keeping the mirror.
        let merged = super::merge_monitor_config(
            Some(&mirrored),
            MonitorConfig {
                mirror_fit: Some(MirrorFit::Contain),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror.as_deref(), Some("HDMI-1"));
        assert_eq!(merged.mirror_fit, Some(MirrorFit::Contain));
    }

    #[test]
    fn monitor_set_fit_without_mirror_is_stored_at_the_ipc_layer() {
        use crate::ipc_types::MirrorFit;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());

        // A fit on a non-mirror output is allowed (non-fatal by design);
        // sanitization clears it later at apply time, so the IPC layer must
        // store, not reject, it.
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_mirror_cmd("DP-1", None, Some(MirrorFit::Cover)))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        let config = wm.core.state.config.monitors.get("DP-1").expect("entry");
        assert_eq!(config.mirror, None);
        assert_eq!(config.mirror_fit, Some(MirrorFit::Cover));
        assert!(wm.core.work.monitor_config);
    }

    #[test]
    fn monitor_set_clear_sentinel_also_drops_the_mirror_fit() {
        use crate::config::config_toml::MonitorConfig;
        use crate::ipc_types::MirrorFit;

        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.config.monitors.insert(
            "DP-1".to_owned(),
            MonitorConfig {
                mirror: Some("HDMI-1".to_owned()),
                mirror_fit: Some(MirrorFit::Cover),
                ..MonitorConfig::default()
            },
        );
        wm.core.work.monitor_config = false;

        // The clear sentinel takes the now-meaningless fit with it; this
        // keeps working while the source is unplugged (no connectivity check).
        let resp = wm.with_ctx(|wm| {
            super::handle_monitor_command(wm, set_mirror_cmd("DP-1", Some(""), None))
        });
        assert!(matches!(resp, Response::Ok), "{resp:?}");
        let config = wm.core.state.config.monitors.get("DP-1").expect("entry");
        assert_eq!(config.mirror, None);
        assert_eq!(config.mirror_fit, None);
        assert!(wm.core.work.monitor_config);
    }

    #[test]
    fn merge_keeps_unset_fields_and_mirror_shadows_presentation() {
        use crate::config::config_toml::{MirrorFit, MonitorConfig, VrrMode};

        let existing = MonitorConfig {
            resolution: Some("2560x1440".into()),
            refresh_rate: Some(144.0),
            position: Some("0,0".into()),
            scale: Some(2.0),
            transform: Some(crate::config::config_toml::Transform::Rotate90),
            enable: Some(false),
            vrr: Some(VrrMode::On),
            mirror: None,
            mirror_fit: None,
            tag_slots: None,
        };

        // Some overwrites, None keeps.
        let merged = super::merge_monitor_config(
            Some(&existing),
            MonitorConfig {
                resolution: Some("1920x1080".into()),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.resolution.as_deref(), Some("1920x1080"));
        assert_eq!(merged.scale, Some(2.0));
        assert_eq!(merged.position.as_deref(), Some("0,0"));
        assert_eq!(merged.refresh_rate, Some(144.0));

        // mirror_fit merges like the other kept fields.
        let merged = super::merge_monitor_config(
            Some(&existing),
            MonitorConfig {
                mirror_fit: Some(MirrorFit::Cover),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror_fit, Some(MirrorFit::Cover));
        let merged = super::merge_monitor_config(
            Some(&existing),
            MonitorConfig {
                mirror_fit: None,
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror_fit, None);

        // Mirror and fit land together in a single patch; the fit is not
        // shadowed by the mirror declaration.
        let merged = super::merge_monitor_config(
            Some(&existing),
            MonitorConfig {
                mirror: Some("eDP-1".into()),
                mirror_fit: Some(MirrorFit::Cover),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror.as_deref(), Some("eDP-1"));
        assert_eq!(merged.mirror_fit, Some(MirrorFit::Cover));
        assert_eq!(merged.position, None);
        assert_eq!(merged.scale, None);

        // Declaring a mirror clears the shadowed position and scale on the
        // candidate. The head's own mode and transform and the policy fields
        // (including mirror_fit) stay.
        let mirrored_existing = MonitorConfig {
            mirror_fit: Some(MirrorFit::Cover),
            ..existing
        };
        let merged = super::merge_monitor_config(
            Some(&mirrored_existing),
            MonitorConfig {
                mirror: Some("eDP-1".into()),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror.as_deref(), Some("eDP-1"));
        assert_eq!(merged.position, None);
        assert_eq!(merged.scale, None);
        assert_eq!(merged.resolution.as_deref(), Some("2560x1440"));
        assert_eq!(merged.refresh_rate, Some(144.0));
        assert_eq!(
            merged.transform,
            Some(crate::config::config_toml::Transform::Rotate90)
        );
        assert_eq!(merged.enable, Some(false));
        assert_eq!(merged.vrr, Some(VrrMode::On));
        assert_eq!(merged.mirror_fit, Some(MirrorFit::Cover));

        // The clear sentinel drops an existing mirror — and its fit, which
        // would be meaningless without it — and nothing else.
        let mirrored = MonitorConfig {
            mirror: Some("eDP-1".into()),
            mirror_fit: Some(MirrorFit::Cover),
            scale: Some(2.0),
            ..MonitorConfig::default()
        };
        let merged = super::merge_monitor_config(
            Some(&mirrored),
            MonitorConfig {
                mirror: Some(String::new()),
                ..MonitorConfig::default()
            },
        );
        assert_eq!(merged.mirror, None);
        assert_eq!(merged.mirror_fit, None);
        assert_eq!(merged.scale, Some(2.0));

        // No stored entry starts from the default.
        let merged = super::merge_monitor_config(None, MonitorConfig::default());
        assert_eq!(merged.mirror, None);
    }
}
