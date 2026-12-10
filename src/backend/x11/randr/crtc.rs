//! CRTC requests: planning, framing and application.

use super::mode::{ModeRequest, select_output_mode};
use super::snapshot::{RandrOutput, RandrSnapshot};
use crate::backend::output::{MonitorModeRequest, position_after};
use crate::config::config_toml::MonitorConfig;
use crate::types::{MonitorPosition, Point, Size};
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as RandrExt};
use x11rb::protocol::xproto::{ConnectionExt as XprotoExt, Window};
use x11rb::rust_connection::RustConnection;

/// Typed desired state for one output's CRTC.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CrtcRequest {
    pub(super) enable: bool,
    pub(super) mode: ModeRequest,
    /// `None` keeps the output's current position, or places a newly
    /// enabled output right of the layout.
    pub(super) position: Option<MonitorPosition>,
    /// `None` preserves the CRTC's current rotation, so a user or session
    /// `xrandr --rotate` survives policy passes. Mirrors request the
    /// rotation used to match the source's framebuffer region.
    pub(super) rotation: Option<randr::Rotation>,
}

impl CrtcRequest {
    pub(super) const DISABLE: Self = Self {
        enable: false,
        mode: ModeRequest::Current,
        position: None,
        rotation: None,
    };

    pub(super) fn from_config(config: &MonitorConfig) -> Self {
        Self {
            enable: config.enable != Some(false),
            mode: config
                .resolution
                .as_deref()
                .and_then(|resolution| MonitorModeRequest::parse(resolution, config.refresh_rate))
                .map_or(ModeRequest::Current, ModeRequest::Match),
            position: config.position.as_deref().map(|position| {
                MonitorPosition::parse(position).unwrap_or_else(|| {
                    log::warn!("invalid monitor position {position:?}, using 0,0");
                    MonitorPosition::Absolute(Point::default())
                })
            }),
            rotation: None,
        }
    }

    pub(super) fn at(position: Point) -> Self {
        Self {
            enable: true,
            mode: ModeRequest::Current,
            position: Some(MonitorPosition::Absolute(position)),
            rotation: None,
        }
    }
}

/// One `SetCrtcConfig` request.
#[derive(Clone)]
pub(in crate::backend::x11) struct CrtcChange {
    pub(super) crtc: randr::Crtc,
    pub(super) x: i16,
    pub(super) y: i16,
    pub(super) mode: randr::Mode,
    pub(super) rotation: randr::Rotation,
    pub(super) outputs: Vec<randr::Output>,
    /// Bottom-right corner the framebuffer must contain first.
    pub(super) extent: Option<Point>,
}

/// Applies CRTC requests against a snapshot that is refetched only after a
/// CRTC actually changed.
pub(super) struct RandrConfigurator<'a> {
    conn: &'a RustConnection,
    root: Window,
    snapshot: RandrSnapshot,
    stale: bool,
}

impl<'a> RandrConfigurator<'a> {
    pub(super) fn new(conn: &'a RustConnection, root: Window) -> Option<Self> {
        Some(Self {
            conn,
            root,
            snapshot: RandrSnapshot::fetch(conn, root)?,
            stale: false,
        })
    }

    pub(super) fn snapshot(&mut self) -> &RandrSnapshot {
        if self.stale
            && let Some(snapshot) = RandrSnapshot::fetch(self.conn, self.root)
        {
            self.snapshot = snapshot;
            self.stale = false;
        }
        &self.snapshot
    }

    pub(super) fn configure(&mut self, name: &str, request: &CrtcRequest) {
        let Some(change) = plan_crtc_change(self.snapshot(), name, request) else {
            return;
        };
        self.apply_change(name, change);
    }

    pub(super) fn apply_change(&mut self, name: &str, change: CrtcChange) {
        if let Some(extent) = change.extent {
            self.grow_framebuffer(extent.x, extent.y);
        }
        let status = self
            .conn
            .randr_set_crtc_config(
                change.crtc,
                x11rb::CURRENT_TIME,
                self.snapshot.config_timestamp,
                change.x,
                change.y,
                change.mode,
                change.rotation,
                &change.outputs,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.status);
        if status == Some(randr::SetConfig::SUCCESS) {
            self.stale = true;
        } else {
            log::warn!("RandR rejected the configuration of output {name}: {status:?}");
        }
    }

    /// Resize the framebuffer to exactly contain all active outputs, so
    /// unplugging an edge output does not leave applications observing a
    /// permanently oversized root window.
    pub(super) fn fit_framebuffer(&mut self) {
        let rects = self.snapshot().active_rects();
        let (Some(right), Some(bottom)) = (
            rects.iter().map(|(_, rect)| rect.right()).max(),
            rects.iter().map(|(_, rect)| rect.bottom()).max(),
        ) else {
            return;
        };
        let (Ok(width), Ok(height)) = (u16::try_from(right.max(1)), u16::try_from(bottom.max(1)))
        else {
            return;
        };
        if self
            .screen_size()
            .is_some_and(|size| size != (width, height))
        {
            self.set_framebuffer_size(width, height);
        }
    }

    fn screen_size(&self) -> Option<(u16, u16)> {
        let geometry = self.conn.get_geometry(self.root).ok()?.reply().ok()?;
        Some((geometry.width, geometry.height))
    }

    fn grow_framebuffer(&self, right: i32, bottom: i32) {
        let Some((width, height)) = self.screen_size() else {
            return;
        };
        let (Ok(required_width), Ok(required_height)) = (
            u16::try_from(right.max(i32::from(width))),
            u16::try_from(bottom.max(i32::from(height))),
        ) else {
            return;
        };
        if (required_width, required_height) != (width, height) {
            self.set_framebuffer_size(required_width, required_height);
        }
    }

    fn set_framebuffer_size(&self, width: u16, height: u16) {
        let Some(screen) = self
            .conn
            .setup()
            .roots
            .iter()
            .find(|screen| screen.root == self.root)
        else {
            return;
        };
        let mm_width = u32::from(screen.width_in_millimeters)
            .saturating_mul(u32::from(width))
            .checked_div(u32::from(screen.width_in_pixels).max(1))
            .unwrap_or(u32::from(screen.width_in_millimeters));
        let mm_height = u32::from(screen.height_in_millimeters)
            .saturating_mul(u32::from(height))
            .checked_div(u32::from(screen.height_in_pixels).max(1))
            .unwrap_or(u32::from(screen.height_in_millimeters));
        if let Ok(cookie) = self
            .conn
            .randr_set_screen_size(self.root, width, height, mm_width, mm_height)
        {
            let _ = cookie.check();
        }
    }
}

/// Whether a RandR rotation swaps the framebuffer region's dimensions.
fn rotation_swaps_dimensions(rotation: randr::Rotation) -> bool {
    rotation.intersects(randr::Rotation::ROTATE90 | randr::Rotation::ROTATE270)
}

pub(super) fn rotated_size(size: Size, rotation: randr::Rotation) -> Size {
    if rotation_swaps_dimensions(rotation) {
        Size::new(size.h, size.w)
    } else {
        size
    }
}

/// The first CRTC the output can drive that no output is scanning out,
/// optionally restricted to CRTCs supporting `rotation`.
pub(super) fn free_crtc(
    snapshot: &RandrSnapshot,
    output: &RandrOutput,
    exclude: randr::Crtc,
    rotation: Option<randr::Rotation>,
) -> Option<randr::Crtc> {
    output.info.crtcs.iter().copied().find(|&candidate| {
        candidate != exclude
            && snapshot.crtcs.get(&candidate).is_some_and(|info| {
                info.outputs.is_empty()
                    && rotation.is_none_or(|rotation| info.rotations.contains(rotation))
            })
    })
}

/// The CRTC a saved configuration can be replayed on: the output's current
/// CRTC if it still has one, else the first free CRTC it can drive.
pub(super) fn available_crtc(
    snapshot: &RandrSnapshot,
    output: &RandrOutput,
) -> Option<randr::Crtc> {
    if output.info.crtc != 0 {
        return Some(output.info.crtc);
    }
    free_crtc(snapshot, output, 0, None)
}

/// Whether `current` already scans out `output` at this position, mode and
/// rotation.
fn crtc_shows(
    current: &randr::GetCrtcInfoReply,
    x: i16,
    y: i16,
    mode: randr::Mode,
    rotation: randr::Rotation,
    output: randr::Output,
) -> bool {
    current.x == x
        && current.y == y
        && current.mode == mode
        && current.rotation == rotation
        && current.outputs.contains(&output)
}

/// The `SetCrtcConfig` that realizes `request` for connected output `name`,
/// or `None` when nothing needs to change (or nothing can).
pub(super) fn plan_crtc_change(
    snapshot: &RandrSnapshot,
    name: &str,
    request: &CrtcRequest,
) -> Option<CrtcChange> {
    let output = snapshot.output(name)?;
    if !request.enable {
        let current_crtc = output.info.crtc;
        if current_crtc == 0 {
            return None;
        }
        // RandR replaces a CRTC's entire outputs array; keep any other head
        // sharing this CRTC scanning out.
        let current = snapshot.crtcs.get(&current_crtc);
        let remaining: Vec<_> = current
            .map(|info| {
                info.outputs
                    .iter()
                    .copied()
                    .filter(|&other| other != output.id)
                    .collect()
            })
            .unwrap_or_default();
        let (x, y, mode, rotation) = match current {
            Some(info) if !remaining.is_empty() => (info.x, info.y, info.mode, info.rotation),
            _ => (0, 0, 0, randr::Rotation::ROTATE0),
        };
        return Some(CrtcChange {
            crtc: current_crtc,
            x,
            y,
            mode,
            rotation,
            outputs: remaining,
            extent: None,
        });
    }

    let mut crtc = if output.info.crtc != 0 {
        output.info.crtc
    } else {
        free_crtc(snapshot, output, 0, request.rotation)?
    };
    let current = snapshot.crtcs.get(&crtc);
    let mode = select_output_mode(
        &output.info,
        current.map(|current| current.mode),
        request.mode,
        &snapshot.modes,
    )?;
    let rotation = request
        .rotation
        .or_else(|| current.map(|current| current.rotation))
        .unwrap_or(randr::Rotation::ROTATE0);
    let framebuffer_size = rotated_size(
        Size::new(i32::from(mode.width), i32::from(mode.height)),
        rotation,
    );
    let known = snapshot.active_rects();
    let position = match &request.position {
        Some(position) => position
            .resolve(
                framebuffer_size,
                known.iter().map(|(name, rect)| (name.as_str(), *rect)),
            )
            .unwrap_or_default(),
        None => known
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, rect)| Point::new(rect.x, rect.y))
            .unwrap_or_else(|| position_after(known.iter().map(|(_, rect)| *rect))),
    };
    let (Ok(x), Ok(y)) = (i16::try_from(position.x), i16::try_from(position.y)) else {
        log::warn!("RandR output position is outside the protocol range: {position:?}");
        return None;
    };

    if let Some(current) = current {
        if crtc == output.info.crtc && crtc_shows(current, x, y, mode.id, rotation, output.id) {
            return None;
        }
        if current.outputs.len() > 1
            || (request.rotation.is_some() && !current.rotations.contains(rotation))
        {
            // Move this output to a free compatible CRTC before changing its
            // mode or location, so the other heads keep scanning out.
            let Some(spare) = free_crtc(snapshot, output, crtc, Some(rotation)) else {
                log::warn!(
                    "cannot reconfigure output {name}: no free CRTC compatible with the requested rotation"
                );
                return None;
            };
            crtc = spare;
        }
    }

    Some(CrtcChange {
        crtc,
        x,
        y,
        mode: mode.id,
        rotation,
        outputs: vec![output.id],
        extent: Some(Point::new(
            position.x.saturating_add(framebuffer_size.w),
            position.y.saturating_add(framebuffer_size.h),
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{lid_snapshot, rotated_snapshot};
    use super::{CrtcRequest, crtc_shows, plan_crtc_change};
    use crate::config::config_toml::MonitorConfig;
    use crate::types::Point;
    use x11rb::protocol::randr;

    #[test]
    fn an_unconfigured_policy_pass_keeps_a_rotated_crtc_untouched() {
        let snapshot = rotated_snapshot();
        let request = CrtcRequest::from_config(&MonitorConfig::default());
        assert!(plan_crtc_change(&snapshot, "eDP-1", &request).is_none());
    }

    #[test]
    fn reconfiguring_a_rotated_output_preserves_rotation_and_uses_rotated_extent() {
        let snapshot = rotated_snapshot();
        let change =
            plan_crtc_change(&snapshot, "eDP-1", &CrtcRequest::at(Point::new(2000, 0))).unwrap();
        assert_eq!(change.rotation, randr::Rotation::ROTATE90);
        assert_eq!((change.x, change.y), (2000, 0));
        assert_eq!(change.extent, Some(Point::new(2000 + 1080, 1920)));
    }

    #[test]
    fn suppressing_a_panel_on_a_shared_crtc_keeps_the_external_scanout() {
        let mut snapshot = lid_snapshot(true, true);
        snapshot.outputs[1].info.crtc = 1;
        snapshot.crtcs.get_mut(&1).unwrap().outputs = vec![1, 2];
        let change = plan_crtc_change(&snapshot, "eDP-1", &CrtcRequest::DISABLE).unwrap();
        assert_eq!(change.outputs, vec![2]);
        assert_eq!((change.x, change.y, change.mode), (40, 20, 1));
    }

    #[test]
    fn unchanged_crtc_configuration_is_a_noop() {
        let current = randr::GetCrtcInfoReply {
            status: randr::SetConfig::SUCCESS,
            sequence: 0,
            length: 0,
            timestamp: 0,
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
            mode: 7,
            rotation: randr::Rotation::ROTATE0,
            rotations: randr::Rotation::ROTATE0,
            outputs: vec![9],
            possible: vec![9],
        };

        let rotate0 = randr::Rotation::ROTATE0;
        assert!(crtc_shows(&current, 1920, 0, 7, rotate0, 9));
        assert!(!crtc_shows(&current, 0, 0, 7, rotate0, 9));
        assert!(!crtc_shows(&current, 1920, 0, 8, rotate0, 9));
        assert!(!crtc_shows(&current, 1920, 0, 7, rotate0, 10));

        let mut rotated = current.clone();
        rotated.rotation = randr::Rotation::ROTATE90;
        assert!(crtc_shows(
            &rotated,
            1920,
            0,
            7,
            randr::Rotation::ROTATE90,
            9
        ));
        assert!(!crtc_shows(&rotated, 1920, 0, 7, rotate0, 9));
    }
}
