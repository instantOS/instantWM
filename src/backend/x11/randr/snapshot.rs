//! Snapshot of the RandR screen resources.

use super::mode::mode_refresh_millihertz;
use crate::backend::output::OutputMode;
use crate::backend::{BackendOutputInfo, BackendVrrSupport};
use crate::types::Rect;
use std::collections::{HashMap, HashSet};
use x11rb::protocol::randr::{self, ConnectionExt as RandrExt};
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

pub(super) struct RandrOutput {
    pub(super) id: randr::Output,
    pub(super) name: String,
    pub(super) info: randr::GetOutputInfoReply,
}

/// One consistent view of the RandR screen resources: every output, every
/// CRTC and the mode table, all fetched against one config timestamp.
pub struct RandrSnapshot {
    pub(super) config_timestamp: u32,
    pub(super) modes: Vec<randr::ModeInfo>,
    pub(super) outputs: Vec<RandrOutput>,
    pub(super) crtcs: HashMap<randr::Crtc, randr::GetCrtcInfoReply>,
}

impl RandrSnapshot {
    /// Fetch the current resources, falling back to the hardware-probing
    /// legacy request only when the cheap one reports no connected output
    /// (the server has not probed yet).
    pub fn fetch(conn: &RustConnection, root: Window) -> Option<Self> {
        let current = conn
            .randr_get_screen_resources_current(root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|r| Self::resolve(conn, r.config_timestamp, &r.outputs, &r.crtcs, r.modes));
        if current
            .as_ref()
            .is_some_and(|snapshot| snapshot.connected().next().is_some())
        {
            return current;
        }
        conn.randr_get_screen_resources(root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|r| Self::resolve(conn, r.config_timestamp, &r.outputs, &r.crtcs, r.modes))
            .or(current)
    }

    /// Pipeline every output and CRTC query before collecting any reply.
    fn resolve(
        conn: &RustConnection,
        config_timestamp: u32,
        output_ids: &[randr::Output],
        crtc_ids: &[randr::Crtc],
        modes: Vec<randr::ModeInfo>,
    ) -> Self {
        let output_cookies: Vec<_> = output_ids
            .iter()
            .filter_map(|&id| Some((id, conn.randr_get_output_info(id, config_timestamp).ok()?)))
            .collect();
        let crtc_cookies: Vec<_> = crtc_ids
            .iter()
            .filter_map(|&id| Some((id, conn.randr_get_crtc_info(id, config_timestamp).ok()?)))
            .collect();
        let outputs = output_cookies
            .into_iter()
            .filter_map(|(id, cookie)| {
                let info = cookie.reply().ok()?;
                Some(RandrOutput {
                    id,
                    name: String::from_utf8_lossy(&info.name).into_owned(),
                    info,
                })
            })
            .collect();
        let crtcs = crtc_cookies
            .into_iter()
            .filter_map(|(id, cookie)| Some((id, cookie.reply().ok()?)))
            .collect();
        Self {
            config_timestamp,
            modes,
            outputs,
            crtcs,
        }
    }

    pub(super) fn connected(&self) -> impl Iterator<Item = &RandrOutput> {
        self.outputs
            .iter()
            .filter(|output| output.info.connection == randr::Connection::CONNECTED)
    }

    pub(super) fn output(&self, name: &str) -> Option<&RandrOutput> {
        self.connected().find(|output| output.name == name)
    }

    pub(super) fn mode(&self, id: randr::Mode) -> Option<&randr::ModeInfo> {
        self.modes.iter().find(|mode| mode.id == id)
    }

    /// Physical connector identity, independent of CRTC state.
    pub fn connected_names(&self) -> HashSet<String> {
        self.connected().map(|output| output.name.clone()).collect()
    }

    /// Connected outputs being scanned out, with their framebuffer region.
    ///
    /// A connected output without a CRTC is a physical head, not a logical
    /// monitor: publishing it at an invented position would create a phantom
    /// monitor overlapping the real desktop.
    ///
    /// The CRTC's reported width and height already account for rotation,
    /// transform and border, so they describe the framebuffer region directly.
    /// The mode's dimensions are pre-rotation and would report a portrait CRTC
    /// as landscape.
    pub(super) fn active(&self) -> impl Iterator<Item = (&RandrOutput, Rect)> {
        self.connected().filter_map(|output| {
            let crtc = self.crtcs.get(&output.info.crtc)?;
            Some((
                output,
                Rect::new(
                    i32::from(crtc.x),
                    i32::from(crtc.y),
                    i32::from(crtc.width),
                    i32::from(crtc.height),
                ),
            ))
        })
    }

    pub fn active_names(&self) -> HashSet<String> {
        self.active()
            .map(|(output, _)| output.name.clone())
            .collect()
    }

    pub(super) fn active_rects(&self) -> Vec<(String, Rect)> {
        self.active()
            .map(|(output, rect)| (output.name.clone(), rect))
            .collect()
    }

    pub fn active_outputs(&self) -> Vec<BackendOutputInfo> {
        self.active()
            .map(|(output, rect)| BackendOutputInfo {
                name: output.name.clone(),
                rect,
                scale: 1.0,
                vrr_support: BackendVrrSupport::Unsupported,
                vrr_mode: None,
                vrr_enabled: false,
                mirrors: Vec::new(),
            })
            .collect()
    }

    /// Every mode advertised by connected output `name`.
    pub fn modes_of(&self, name: &str) -> Vec<OutputMode> {
        let Some(output) = self.output(name) else {
            return Vec::new();
        };
        let mut modes: Vec<_> = output
            .info
            .modes
            .iter()
            .filter_map(|&id| self.mode(id))
            .filter_map(|mode| {
                Some(OutputMode {
                    width: i32::from(mode.width),
                    height: i32::from(mode.height),
                    refresh_millihertz: i32::try_from(mode_refresh_millihertz(mode)?).ok()?,
                })
            })
            .collect();
        modes.sort_by_key(|mode| (mode.width, mode.height, mode.refresh_millihertz));
        modes.dedup();
        modes
    }

    /// The fastest refresh rate any connected output currently scans out.
    ///
    /// X11 has one geometry-update stream for all outputs, so pacing it for
    /// the fastest active output avoids undersampling animations on
    /// mixed-refresh desktops.
    pub fn max_active_refresh_millihertz(&self) -> Option<u32> {
        self.active()
            .filter_map(|(output, _)| {
                let crtc = self.crtcs.get(&output.info.crtc)?;
                mode_refresh_millihertz(self.mode(crtc.mode)?)
            })
            .max()
    }
}

/// Every mode advertised by a connected RandR output.
pub fn get_output_modes(conn: &RustConnection, root: Window, output_name: &str) -> Vec<OutputMode> {
    RandrSnapshot::fetch(conn, root)
        .map_or_else(Vec::new, |snapshot| snapshot.modes_of(output_name))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{lid_snapshot, rotated_snapshot, test_mode};
    use super::RandrSnapshot;
    use crate::types::Rect;
    use x11rb::protocol::randr;

    #[test]
    fn active_rects_use_the_rotation_adjusted_crtc_size() {
        let snapshot = rotated_snapshot();
        assert_eq!(
            snapshot.active_rects(),
            vec![("eDP-1".to_string(), Rect::new(40, 20, 1080, 1920))]
        );
        assert_eq!(
            snapshot.active_outputs()[0].rect,
            Rect::new(40, 20, 1080, 1920)
        );
    }

    #[test]
    fn max_active_refresh_uses_the_fastest_connected_scanout() {
        let mut snapshot: RandrSnapshot = lid_snapshot(true, true);
        assert_eq!(snapshot.max_active_refresh_millihertz(), Some(60_000));

        snapshot
            .modes
            .push(test_mode(2, 2560, 1440, 585_953_280, 2720, 1496));
        snapshot.crtcs.get_mut(&2).unwrap().mode = 2;
        assert_eq!(snapshot.max_active_refresh_millihertz(), Some(144_000));

        // A CRTC with no connected output no longer contributes, even if it
        // still reports a mode.
        snapshot.outputs[1].info.connection = randr::Connection::DISCONNECTED;
        assert_eq!(snapshot.max_active_refresh_millihertz(), Some(60_000));
    }
}
