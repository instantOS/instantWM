//! RandR mode timing math and mode selection.

use crate::backend::output::MonitorModeRequest;
use x11rb::protocol::randr;

/// The mode's refresh rate in millihertz.
///
/// Interlaced modes scan out twice per frame and double-scan modes repeat
/// every line, so the raw clock/totals ratio is corrected for both.
pub(super) fn mode_refresh_millihertz(mode: &randr::ModeInfo) -> Option<u32> {
    let mut numerator = u64::from(mode.dot_clock).saturating_mul(1000);
    let mut divisor = u64::from(mode.htotal).checked_mul(u64::from(mode.vtotal))?;
    if numerator == 0 || divisor == 0 {
        return None;
    }

    let flags = u32::from(mode.mode_flags);
    if flags & u32::from(randr::ModeFlag::INTERLACE) != 0 {
        numerator = numerator.saturating_mul(2);
    }
    if flags & u32::from(randr::ModeFlag::DOUBLE_SCAN) != 0 {
        divisor = divisor.saturating_mul(2);
    }

    u32::try_from(numerator / divisor).ok()
}

/// How a CRTC request chooses its mode. Every variant falls back to the
/// output's current mode, then its preferred mode, so an unavailable request
/// never switches to an unexpected resolution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ModeRequest {
    Current,
    Preferred,
    Match(MonitorModeRequest),
}

/// The [`randr::ModeInfo`] an output should scan out for `request`.
pub(super) fn select_output_mode(
    output_info: &randr::GetOutputInfoReply,
    current_mode: Option<randr::Mode>,
    request: ModeRequest,
    modes: &[randr::ModeInfo],
) -> Option<randr::ModeInfo> {
    let current = || current_mode.and_then(|id| modes.iter().find(|mode| mode.id == id).copied());
    let preferred = || find_preferred_mode(output_info, modes);
    match request {
        ModeRequest::Match(request) => find_mode_by_resolution(output_info, modes, request)
            .or_else(current)
            .or_else(preferred),
        ModeRequest::Current => current().or_else(preferred),
        ModeRequest::Preferred => preferred().or_else(current),
    }
}

/// The EDID-preferred mode: the first one the output advertises.
fn find_preferred_mode(
    output_info: &randr::GetOutputInfoReply,
    modes: &[randr::ModeInfo],
) -> Option<randr::ModeInfo> {
    output_info
        .modes
        .first()
        .and_then(|mode_id| modes.iter().find(|m| &m.id == mode_id).copied())
}

/// The first mode advertised by the output that matches the request.
fn find_mode_by_resolution(
    output_info: &randr::GetOutputInfoReply,
    modes: &[randr::ModeInfo],
    request: MonitorModeRequest,
) -> Option<randr::ModeInfo> {
    output_info
        .modes
        .iter()
        .filter_map(|id| modes.iter().find(|mode| mode.id == *id))
        .find(|mode| {
            request.matches(
                i32::from(mode.width),
                i32::from(mode.height),
                mode_refresh_millihertz(mode),
            )
        })
        .copied()
}

#[cfg(test)]
mod tests {
    use super::super::crtc::CrtcRequest;
    use super::super::test_support::test_mode;
    use super::{
        ModeRequest, find_mode_by_resolution, mode_refresh_millihertz, select_output_mode,
    };
    use crate::backend::output::MonitorModeRequest;
    use crate::config::config_toml::MonitorConfig;
    use x11rb::protocol::randr;

    #[test]
    fn calculates_standard_and_high_refresh_modes() {
        assert_eq!(
            mode_refresh_millihertz(&test_mode(1, 1920, 1080, 148_500_000, 2200, 1125)),
            Some(60_000)
        );
        assert_eq!(
            mode_refresh_millihertz(&test_mode(2, 2560, 1440, 585_953_280, 2720, 1496)),
            Some(144_000)
        );
    }

    #[test]
    fn adjusts_refresh_for_interlaced_and_doublescan_modes() {
        let mut mode = test_mode(1, 1920, 1080, 74_250_000, 2200, 1125);
        mode.mode_flags = randr::ModeFlag::INTERLACE;
        assert_eq!(mode_refresh_millihertz(&mode), Some(60_000));

        mode.dot_clock = 148_500_000;
        mode.mode_flags = randr::ModeFlag::DOUBLE_SCAN;
        assert_eq!(mode_refresh_millihertz(&mode), Some(30_000));
    }

    #[test]
    fn rejects_incomplete_mode_timings() {
        assert_eq!(
            mode_refresh_millihertz(&test_mode(1, 1920, 1080, 0, 2200, 1125)),
            None
        );
        assert_eq!(
            mode_refresh_millihertz(&test_mode(1, 1920, 1080, 148_500_000, 0, 1125)),
            None
        );
    }

    #[test]
    fn refresh_rate_tolerance_matches_wayland_backend() {
        let sixty = test_mode(1, 1920, 1080, 148_500_000, 2200, 1125);
        let matches = |refresh| {
            MonitorModeRequest::parse("1920x1080", refresh)
                .unwrap()
                .matches(1920, 1080, mode_refresh_millihertz(&sixty))
        };
        assert!(matches(Some(60.0)));
        assert!(matches(Some(59.94)));
        assert!(!matches(Some(165.0)));
        assert!(matches(None));
        let broken = test_mode(2, 1920, 1080, 0, 2200, 1125);
        assert!(
            !MonitorModeRequest::parse("1920x1080", Some(60.0))
                .unwrap()
                .matches(1920, 1080, mode_refresh_millihertz(&broken))
        );
    }

    #[test]
    fn refresh_rate_request_selects_matching_mode() {
        // 1920x1080 timings sharing the same blanking: 148.5 MHz is 60 Hz,
        // 356.4 MHz is 144 Hz.
        let modes = vec![
            test_mode(1, 1920, 1080, 148_500_000, 2200, 1125),
            test_mode(2, 1920, 1080, 356_400_000, 2200, 1125),
        ];
        let output_info = randr::GetOutputInfoReply {
            modes: vec![1, 2],
            ..Default::default()
        };
        assert_eq!(
            find_mode_by_resolution(
                &output_info,
                &modes,
                MonitorModeRequest::parse("1920x1080", Some(144.0)).unwrap()
            )
            .map(|mode| mode.id),
            Some(2)
        );
        assert_eq!(
            find_mode_by_resolution(
                &output_info,
                &modes,
                MonitorModeRequest::parse("1920x1080", Some(60.0)).unwrap()
            )
            .map(|mode| mode.id),
            Some(1)
        );
    }

    #[test]
    fn unset_refresh_rate_keeps_first_match_and_unknown_rate_falls_back() {
        let modes = vec![
            test_mode(1, 1920, 1080, 148_500_000, 2200, 1125),
            test_mode(2, 1920, 1080, 356_400_000, 2200, 1125),
        ];
        let output_info = randr::GetOutputInfoReply {
            modes: vec![1, 2],
            ..Default::default()
        };
        assert_eq!(
            find_mode_by_resolution(
                &output_info,
                &modes,
                MonitorModeRequest::parse("1920x1080", None).unwrap()
            )
            .map(|mode| mode.id),
            Some(1)
        );
        assert_eq!(
            find_mode_by_resolution(
                &output_info,
                &modes,
                MonitorModeRequest::parse("1920x1080", Some(165.0)).unwrap()
            )
            .map(|mode| mode.id),
            None
        );
    }

    #[test]
    fn requested_mode_must_be_advertised_by_the_output() {
        let modes = vec![
            test_mode(1, 1920, 1080, 148_500_000, 2200, 1125),
            test_mode(2, 2560, 1440, 585_953_280, 2720, 1496),
        ];
        let output_info = randr::GetOutputInfoReply {
            modes: vec![2],
            ..Default::default()
        };
        let request = MonitorModeRequest::parse("1920x1080", None).unwrap();
        assert!(find_mode_by_resolution(&output_info, &modes, request).is_none());
    }

    #[test]
    fn unavailable_requested_mode_preserves_current_mode() {
        let modes = vec![
            test_mode(1, 1920, 1080, 148_500_000, 2200, 1125),
            test_mode(2, 3840, 2160, 594_000_000, 4400, 2250),
        ];
        let output_info = randr::GetOutputInfoReply {
            modes: vec![2, 1],
            ..Default::default()
        };
        let request = CrtcRequest::from_config(&MonitorConfig {
            resolution: Some("1920x1080".to_string()),
            refresh_rate: Some(165.0),
            ..Default::default()
        })
        .mode;

        assert_eq!(
            select_output_mode(&output_info, Some(1), request, &modes).map(|mode| mode.id),
            Some(1)
        );
        assert_eq!(
            select_output_mode(&output_info, None, request, &modes).map(|mode| mode.id),
            Some(2)
        );
        assert_eq!(
            select_output_mode(&output_info, Some(1), ModeRequest::Preferred, &modes)
                .map(|mode| mode.id),
            Some(2)
        );
    }
}
