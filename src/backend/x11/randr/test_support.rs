//! Fixtures shared by the RandR sub-module tests.

use super::crtc::CrtcRequest;
use super::mode::ModeRequest;
use super::snapshot::{RandrOutput, RandrSnapshot};
use crate::backend::output::{MonitorModeRequest, OutputMode};
use crate::config::config_toml::MonitorConfig;
use crate::output_mirror::MonitorPolicy;
use crate::types::{MonitorPosition, Point, Rect, Size};
use std::collections::HashMap;
use x11rb::protocol::randr;

/// `eDP-1` scanning out at 40,20 and `DP-1` at 1960,20, each active when
/// requested.
pub(super) fn lid_snapshot(panel_active: bool, dock_active: bool) -> RandrSnapshot {
    let outputs = [("eDP-1", 1, panel_active), ("DP-1", 2, dock_active)]
        .into_iter()
        .map(|(name, id, active)| RandrOutput {
            id,
            name: name.into(),
            info: randr::GetOutputInfoReply {
                connection: randr::Connection::CONNECTED,
                crtc: if active { id } else { 0 },
                crtcs: vec![id],
                modes: vec![1],
                ..Default::default()
            },
        })
        .collect();
    let crtcs = [(1, panel_active), (2, dock_active)]
        .into_iter()
        .map(|(id, active)| {
            (
                id,
                randr::GetCrtcInfoReply {
                    x: if id == 1 { 40 } else { 1960 },
                    y: 20,
                    width: 1920,
                    height: 1080,
                    mode: if active { 1 } else { 0 },
                    rotation: randr::Rotation::ROTATE0,
                    outputs: if active { vec![id] } else { vec![] },
                    ..Default::default()
                },
            )
        })
        .collect();
    RandrSnapshot {
        config_timestamp: 1,
        modes: vec![test_mode(1, 1920, 1080, 148_500_000, 2200, 1125)],
        outputs,
        crtcs,
    }
}

/// The panel scans out a 1920x1080 mode rotated left at 40,20.
pub(super) fn rotated_snapshot() -> RandrSnapshot {
    let mut snapshot = lid_snapshot(true, false);
    snapshot.outputs.retain(|output| output.name == "eDP-1");
    let crtc = snapshot.crtcs.get_mut(&1).unwrap();
    crtc.width = 1080;
    crtc.height = 1920;
    crtc.rotation = randr::Rotation::ROTATE90;
    snapshot
}

pub(super) fn test_mode(
    id: u32,
    width: u16,
    height: u16,
    dot_clock: u32,
    htotal: u16,
    vtotal: u16,
) -> randr::ModeInfo {
    randr::ModeInfo {
        id,
        width,
        height,
        dot_clock,
        htotal,
        vtotal,
        ..Default::default()
    }
}

pub(super) fn output(name: &str, rect: Rect) -> (String, Rect) {
    (name.to_string(), rect)
}

pub(super) fn mode(width: i32, height: i32, refresh_millihertz: i32) -> OutputMode {
    OutputMode {
        width,
        height,
        refresh_millihertz,
    }
}

pub(super) fn clone_region(width: i32, height: i32, x: i32, y: i32) -> CrtcRequest {
    CrtcRequest {
        enable: true,
        mode: ModeRequest::Match(MonitorModeRequest::size(Size::new(width, height))),
        position: Some(MonitorPosition::Absolute(Point::new(x, y))),
        rotation: Some(randr::Rotation::ROTATE0),
    }
}

/// `DP-1` declares `mirror = "eDP-1"` unless overridden by the caller.
pub(super) fn mirror_configs(
    extra: impl IntoIterator<Item = (&'static str, MonitorConfig)>,
) -> MonitorPolicy {
    let mut configs: HashMap<String, MonitorConfig> = extra
        .into_iter()
        .map(|(name, config)| (name.to_string(), config))
        .collect();
    configs.entry("DP-1".to_string()).or_insert(MonitorConfig {
        mirror: Some("eDP-1".to_string()),
        ..MonitorConfig::default()
    });
    MonitorPolicy::new(&configs)
}
