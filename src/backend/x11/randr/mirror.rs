//! Mirror policy: which heads mirror, how they rotate and which mode crops
//! their source.

use super::crtc::{CrtcRequest, free_crtc, rotated_size};
use super::mode::ModeRequest;
use super::snapshot::{RandrOutput, RandrSnapshot};
use crate::backend::output::{MonitorModeRequest, OutputMode};
use crate::config::config_toml::MirrorFit;
use crate::output_mirror::MonitorPolicy;
use crate::types::{MonitorPosition, Point, Rect, Size};
use std::collections::HashSet;
use x11rb::protocol::randr;

/// Declared mirrors whose source will present after pass 1 (connected and
/// not disabled by policy). Pass 2 owns their policy; every other head,
/// including a mirror of an absent or disabled source, is configured by
/// pass 1 as an ordinary output.
pub(super) fn gluable_mirrors(
    policy: &MonitorPolicy,
    connected: &HashSet<String>,
) -> HashSet<String> {
    policy
        .mirrors
        .active_pairs(|name| connected.contains(name) && !policy.is_explicitly_disabled(name))
        .map(|(mirror, _)| mirror.to_string())
        .collect()
}

/// The rotation a mirror should request: the source's rotation when the
/// mirror's CRTC already has it, or a free CRTC supports it.
pub(super) fn preferred_mirror_rotation(
    snapshot: &RandrSnapshot,
    output: &RandrOutput,
    source_rotation: randr::Rotation,
) -> randr::Rotation {
    let current = snapshot.crtcs.get(&output.info.crtc);
    let usable = current.is_some_and(|crtc| {
        crtc.rotation == source_rotation
            || (crtc.outputs.len() == 1 && crtc.rotations.contains(source_rotation))
    }) || free_crtc(snapshot, output, output.info.crtc, Some(source_rotation))
        .is_some();
    if usable {
        source_rotation
    } else {
        randr::Rotation::ROTATE0
    }
}

/// Pure policy for one declared mirror whose source presents `source_rect`:
/// the configuration the mirror must run to show the source.
///
/// X11 cannot scale mirrored content: Xorg shares one framebuffer across
/// CRTCs and instantWM never touches RandR output transforms, so a mirror
/// CRTC always scans out a 1:1 pixel region of the framebuffer at its
/// position. The policy is therefore a best-effort ladder over the mirror's
/// advertised modes, compared against the source's pixel size:
///
/// - An explicit `enable = false` on the mirror's effective policy wins over
///   mirroring.
/// - An exact source-sized mode clones the source rectangle (the panel's own
///   scaler fills a non-native mode, so this is a true scaled mirror).
/// - Otherwise the same-aspect mode with the nearest pixel area that is no
///   larger than the source (tie: higher refresh) shows a centered 1:1 crop
///   of the framebuffer region the source occupies.
/// - Otherwise only larger same-aspect or different-aspect modes exist,
///   which would display source pixels plus neighboring framebuffer
///   garbage; the mirror head is disabled instead. The source is presenting,
///   so this cannot leave a headless desktop.
///
/// The mirror's own `resolution`, `refresh_rate` and `mirror_fit` select a
/// scanout mode and fit on Wayland; X11 has to derive the mode from the
/// source and ignores them.
pub(super) fn mirror_policy_for(
    policy: &MonitorPolicy,
    mirror: &str,
    source: &str,
    source_rect: Rect,
    preferred_rotation: randr::Rotation,
    mirror_modes: &[OutputMode],
) -> CrtcRequest {
    let config = policy.effective(mirror);
    if config.is_some_and(|config| config.enable == Some(false)) {
        return CrtcRequest::DISABLE;
    }
    if config.is_some_and(|config| {
        config.resolution.is_some() || config.mirror_fit == Some(MirrorFit::Cover)
    }) {
        log::debug!(
            "mirror output {mirror} configures a mode or fit, which X11 ignores: RandR mirrors follow the source 1:1"
        );
    }

    let clone_region = |mode: &OutputMode, rotation, position: Point| CrtcRequest {
        enable: true,
        mode: ModeRequest::Match(MonitorModeRequest::size(Size::new(mode.width, mode.height))),
        position: Some(MonitorPosition::Absolute(position)),
        rotation: Some(rotation),
    };

    // Rung 1: an exact mode clones the source rectangle. The panel's scaler
    // fills a non-native mode, so this mirrors the source scaled.
    let rect = source_rect;
    let rotations = [preferred_rotation, randr::Rotation::ROTATE0];
    for rotation in rotations {
        let size = rotated_size(rect.size(), rotation);
        if let Some(mode) = mirror_modes
            .iter()
            .find(|mode| mode.width == size.w && mode.height == size.h)
        {
            return clone_region(mode, rotation, Point::new(rect.x, rect.y));
        }
    }

    // Rung 2: X11 cannot scale, so the closest lossless approximation is a
    // centered 1:1 crop of the framebuffer region the source occupies.
    let best_crop = rotations
        .into_iter()
        .filter_map(|rotation| {
            let size = rotated_size(rect.size(), rotation);
            let mode = find_same_aspect_crop_mode(mirror_modes, size.w, size.h)?;
            let unused_area = i64::from(rect.w) * i64::from(rect.h)
                - i64::from(mode.width) * i64::from(mode.height);
            Some((unused_area, mode, rotation))
        })
        .min_by_key(|(unused_area, _, _)| *unused_area);
    let (source_width, source_height) = (rect.w, rect.h);
    if let Some((_, mode, rotation)) = best_crop {
        let Size {
            w: crop_width,
            h: crop_height,
        } = rotated_size(Size::new(mode.width, mode.height), rotation);
        log::warn!(
            "mirror output {mirror} has no {source_width}x{source_height} mode for source {source}; running {crop_width}x{crop_height} as an unscaled center crop (X11 mirrors cannot scale)"
        );
        return clone_region(
            mode,
            rotation,
            Point::new(
                rect.x + (source_width - crop_width) / 2,
                rect.y + (source_height - crop_height) / 2,
            ),
        );
    }

    // Rung 3: any remaining mode would show source pixels plus neighboring
    // framebuffer garbage, so switch the mirror head off instead.
    log::error!(
        "mirror output {mirror} has no mode compatible with source {source} ({source_width}x{source_height}); disabling it because X11 cannot scale a larger or different-aspect mode"
    );
    CrtcRequest::DISABLE
}

/// The [`OutputMode`] a mirror runs for a centered 1:1 crop: the same-aspect
/// mode with the pixel area nearest to the source's, among modes no larger
/// than the source, with the higher refresh breaking area ties.
///
/// The aspect test is an integer cross-multiplication on raw pixel sizes —
/// X11 has no transform or fractional-scale concept (scale is hardcoded to
/// 1.0), so unlike the Wayland ladder there is nothing transform-adjusted to
/// compare. Equal aspect plus an area no larger than the source's forces
/// both mode dimensions to be no larger than the source's, which keeps the
/// crop's centering offset non-negative.
fn find_same_aspect_crop_mode(
    mirror_modes: &[OutputMode],
    source_width: i32,
    source_height: i32,
) -> Option<&OutputMode> {
    let source_area = i64::from(source_width) * i64::from(source_height);
    mirror_modes
        .iter()
        .filter(|mode| {
            i64::from(mode.width) * i64::from(source_height)
                == i64::from(mode.height) * i64::from(source_width)
        })
        .filter(|mode| i64::from(mode.width) * i64::from(mode.height) <= source_area)
        .min_by_key(|mode| {
            (
                (i64::from(mode.width) * i64::from(mode.height)).abs_diff(source_area),
                std::cmp::Reverse(mode.refresh_millihertz),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::super::crtc::{CrtcRequest, plan_crtc_change};
    use super::super::test_support::{clone_region, lid_snapshot, mirror_configs, mode};
    use super::{find_same_aspect_crop_mode, mirror_policy_for};
    use crate::config::config_toml::{MirrorFit, MonitorConfig};
    use crate::types::{Point, Rect};
    use x11rb::protocol::randr;

    #[test]
    fn mirror_policy_explicit_disable_wins() {
        let configs = mirror_configs([(
            "DP-1",
            MonitorConfig {
                mirror: Some("eDP-1".to_string()),
                enable: Some(false),
                ..MonitorConfig::default()
            },
        )]);
        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            Rect::new(0, 0, 1920, 1080),
            randr::Rotation::ROTATE0,
            &[mode(1920, 1080, 60_000)],
        );
        assert_eq!(policy, CrtcRequest::DISABLE);
    }

    #[test]
    fn mirror_policy_follows_the_source_rectangle() {
        let configs = mirror_configs([]);
        let modes = [mode(1920, 1080, 60_000), mode(2560, 1440, 144_000)];

        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            Rect::new(1920, 40, 2560, 1440),
            randr::Rotation::ROTATE0,
            &modes,
        );
        assert_eq!(policy, clone_region(2560, 1440, 1920, 40));
    }

    #[test]
    fn portrait_source_uses_a_rotated_landscape_mirror_mode() {
        let mut snapshot = lid_snapshot(true, false);
        snapshot.crtcs.get_mut(&2).unwrap().rotations =
            randr::Rotation::ROTATE0 | randr::Rotation::ROTATE90;
        let source = Rect::new(40, 20, 1080, 1920);
        let request = mirror_policy_for(
            &mirror_configs([]),
            "DP-1",
            "eDP-1",
            source,
            randr::Rotation::ROTATE90,
            &snapshot.modes_of("DP-1"),
        );

        let change = plan_crtc_change(&snapshot, "DP-1", &request).unwrap();
        assert_eq!(change.mode, 1);
        assert_eq!(change.rotation, randr::Rotation::ROTATE90);
        assert_eq!(
            change.extent,
            Some(Point::new(source.right(), source.bottom()))
        );
    }

    #[test]
    fn portrait_source_centers_a_smaller_rotated_mirror_mode() {
        let request = mirror_policy_for(
            &mirror_configs([]),
            "DP-1",
            "eDP-1",
            Rect::new(40, 20, 1080, 1920),
            randr::Rotation::ROTATE90,
            &[mode(1280, 720, 60_000)],
        );

        let mut expected = clone_region(1280, 720, 220, 340);
        expected.rotation = Some(randr::Rotation::ROTATE90);
        assert_eq!(request, expected);
    }

    #[test]
    fn mirror_policy_crops_centered_when_only_smaller_same_aspect_modes_exist() {
        let configs = mirror_configs([]);
        let modes = [mode(1280, 720, 144_000), mode(1920, 1080, 60_000)];

        // X11 cannot scale, so the nearest smaller 16:9 mode shows a
        // centered 1:1 crop of the framebuffer region the source occupies:
        // (1920, 40) + ((2560 - 1920) / 2, (1440 - 1080) / 2).
        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            Rect::new(1920, 40, 2560, 1440),
            randr::Rotation::ROTATE0,
            &modes,
        );
        assert_eq!(policy, clone_region(1920, 1080, 2240, 220));
    }

    #[test]
    fn mirror_policy_disables_mirror_without_a_compatible_mode() {
        let configs = mirror_configs([]);

        // Only larger same-aspect modes: a 1:1 CRTC would also show
        // neighboring framebuffer content, so the head is switched off.
        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            Rect::new(0, 0, 1600, 900),
            randr::Rotation::ROTATE0,
            &[mode(1920, 1080, 60_000)],
        );
        assert_eq!(policy, CrtcRequest::DISABLE);

        // No same-aspect mode at all: same outcome.
        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            Rect::new(0, 0, 2560, 1440),
            randr::Rotation::ROTATE0,
            &[mode(1920, 1200, 60_000)],
        );
        assert_eq!(policy, CrtcRequest::DISABLE);
    }

    #[test]
    fn mirror_policy_ignores_mode_and_fit_on_x11() {
        // A mirror's own mode and fit apply on Wayland only; on X11 they
        // must neither change the ladder's outcome nor error.
        let configs = mirror_configs([(
            "DP-1",
            MonitorConfig {
                mirror: Some("eDP-1".to_string()),
                mirror_fit: Some(MirrorFit::Cover),
                resolution: Some("1280x720".to_string()),
                ..MonitorConfig::default()
            },
        )]);
        let source = Rect::new(0, 0, 2560, 1440);

        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            source,
            randr::Rotation::ROTATE0,
            &[mode(1280, 720, 60_000), mode(2560, 1440, 60_000)],
        );
        assert_eq!(policy, clone_region(2560, 1440, 0, 0));

        let policy = mirror_policy_for(
            &configs,
            "DP-1",
            "eDP-1",
            source,
            randr::Rotation::ROTATE0,
            &[mode(1280, 720, 60_000)],
        );
        assert_eq!(policy, clone_region(1280, 720, 640, 360));
    }

    #[test]
    fn crop_mode_picker_prefers_nearest_area_then_higher_refresh() {
        // The nearest area wins even against a smaller higher-refresh mode.
        let modes = vec![mode(1280, 720, 144_000), mode(1920, 1080, 60_000)];
        let picked = find_same_aspect_crop_mode(&modes, 2560, 1440).unwrap();
        assert_eq!((picked.width, picked.height), (1920, 1080));

        // Area ties (duplicate resolution at two refresh rates) resolve to
        // the higher refresh.
        let modes = vec![mode(1280, 720, 60_000), mode(1280, 720, 144_000)];
        let picked = find_same_aspect_crop_mode(&modes, 2560, 1440).unwrap();
        assert_eq!(picked.refresh_millihertz, 144_000);
    }
}
