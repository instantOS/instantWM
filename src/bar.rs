pub mod canvas;
pub mod image;
pub(crate) mod layout_menu;
pub(crate) mod model;
pub mod paint;
pub(crate) mod policy;
pub(crate) mod scene;
pub mod status;
pub(crate) mod text;

use crate::contexts::WmCtx;
use crate::core_state::ActiveWmMode;
use crate::core_state::WmCore;
use crate::types::*;
use std::collections::HashMap;

/// Bar-owned runtime data shared by both render backends.
#[derive(Debug, Clone, Default)]
pub struct BarRuntime {
    pub(crate) status: status::StatusBlocks,
    /// Whether the active i3bar protocol stream advertised click events.
    pub status_click_events: bool,
    /// Width reserved at the right edge of the tray monitor's bar for
    /// content rendered outside the scene (legacy XEmbed icon windows).
    pub external_tray_width: i32,
}

/// The strongest stale part of the bar projection. Higher changes include
/// the work of lower changes, so bursts coalesce without preserving event order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BarChange {
    Content,
    /// Native surface existence, geometry, visibility and tray reservation.
    Presentation,
    /// Fonts, colors and other backend drawing configuration.
    Appearance,
}

#[derive(Default)]
pub struct BarState {
    pending_change: Option<BarChange>,
    bar_update_seq: u64,
    last_drawn_seq: u64,
    /// Per-monitor hit-test geometry built during bar rendering.
    hit_cache: HashMap<MonitorId, MonitorHitCache>,
    pub runtime: BarRuntime,
    pub(crate) status_sources: status::StatusSources,
    pub hover: BarHoverState,
    /// StatusNotifier tray integration: worker handle plus the item and
    /// hosted-menu models the scene renders and the click paths dispatch to.
    pub(crate) systray_host: crate::systray::SystrayHost,
}

/// Pointer hover presentation for the built-in bar.
///
/// There is one pointer, so this state is global, but retaining the monitor ID
/// prevents a selection change from painting the gesture on another output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BarHoverState {
    pub monitor_id: Option<MonitorId>,
    pub gesture: Gesture,
    pub drag_active: bool,
}

impl BarHoverState {
    pub fn set(&mut self, monitor_id: MonitorId, gesture: Gesture, drag_active: bool) -> bool {
        let next = Self {
            monitor_id: Some(monitor_id),
            gesture,
            drag_active,
        };
        if *self == next {
            return false;
        }
        *self = next;
        true
    }

    pub fn clear(&mut self) -> bool {
        if *self == Self::default() {
            return false;
        }
        *self = Self::default();
        true
    }

    pub fn gesture_on(self, monitor_id: MonitorId) -> Gesture {
        if self.monitor_id == Some(monitor_id) {
            self.gesture
        } else {
            Gesture::None
        }
    }

    /// Cursor required by the current hover target, if any.
    pub fn cursor(self) -> Option<AltCursor> {
        self.gesture.cursor()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TagHitRange {
    pub start: i32,
    pub end: i32,
    pub tag_index: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TitleHitRange {
    pub start: i32,
    pub end: i32,
    pub win: WindowId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystrayHitSlot {
    pub idx: usize,
    pub start: i32,
    pub end: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuHit {
    pub start: i32,
    pub end: i32,
    pub slots: Vec<SystrayHitSlot>,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorHitCache {
    pub tag_ranges: Vec<TagHitRange>,
    pub title_ranges: Vec<TitleHitRange>,
    pub layout_start: i32,
    pub layout_end: i32,
    pub shutdown_end: i32,
    pub status_hit_x: i32,
    /// StatusNotifier item hit slots for compositor-rendered bars.
    pub systray_slots: Vec<SystrayHitSlot>,
    /// Hosted tray menu, the topmost hit layer. Coordinates covered by it
    /// never fall through to normal bar controls.
    pub tray_menu: Option<TrayMenuHit>,
    pub(crate) status_click_targets: Vec<status::StatusClickTarget>,
}

impl BarState {
    /// Record stale derived state; reconciliation always reads the latest model.
    pub fn invalidate(&mut self, change: BarChange) {
        if change >= BarChange::Presentation {
            self.systray_host.menu.invalidate_presentation();
        }
        self.pending_change = Some(
            self.pending_change
                .map_or(change, |pending| pending.max(change)),
        );
        self.bar_update_seq = self.bar_update_seq.wrapping_add(1);
    }

    pub fn invalidate_content(&mut self) {
        self.invalidate(BarChange::Content);
    }

    pub(crate) fn take_pending_change(&mut self) -> Option<BarChange> {
        self.pending_change.take()
    }

    /// Current bar invalidation sequence.
    pub fn update_seq(&self) -> u64 {
        self.bar_update_seq
    }

    pub fn needs_redraw(&self) -> bool {
        self.bar_update_seq != self.last_drawn_seq
    }

    pub fn mark_drawn(&mut self) {
        self.last_drawn_seq = self.bar_update_seq;
    }

    pub fn monitor_hit_cache(
        &self,
        monitor_id: crate::types::MonitorId,
    ) -> Option<&MonitorHitCache> {
        self.hit_cache.get(&monitor_id)
    }

    pub fn replace_hit_cache(&mut self, monitor_id: crate::types::MonitorId, hit: MonitorHitCache) {
        self.hit_cache.insert(monitor_id, hit);
    }

    fn status_hover_gesture(&self, monitor_id: MonitorId, bar_position: Point) -> Gesture {
        if !self.runtime.status_click_events {
            return Gesture::None;
        }
        self.monitor_hit_cache(monitor_id)
            .and_then(|hit| {
                status::hit_test_i3_click_target(&hit.status_click_targets, bar_position)
            })
            .map_or(Gesture::None, Gesture::StatusBlock)
    }
}

/// Update the bar hover target and reconcile the cursor derived from it.
///
/// Returns whether the paint-visible hover state changed.
pub fn set_hover(
    ctx: &mut WmCtx,
    monitor_id: MonitorId,
    gesture: Gesture,
    drag_active: bool,
) -> bool {
    if !ctx
        .core_mut()
        .bar
        .hover
        .set(monitor_id, gesture, drag_active)
    {
        return false;
    }
    ctx.core_mut().bar.invalidate_content();
    ctx.sync_interaction_projection();
    true
}

pub fn clear_hover(ctx: &mut WmCtx) {
    if ctx.core_mut().bar.hover.clear() {
        ctx.core_mut().bar.invalidate_content();
        ctx.sync_interaction_projection();
    }
}

/// Classify a root-space pointer position against the monitor bar beneath it.
#[derive(Debug, Clone, Copy)]
pub enum RootBarTarget<'core> {
    /// The point belongs to this monitor but is outside its visible bar.
    OutsideBar(&'core Monitor),
    /// The point is on this monitor's visible bar at this logical position.
    OnBar {
        monitor: &'core Monitor,
        position: BarPosition,
    },
}

impl<'core> RootBarTarget<'core> {
    pub fn monitor(&self) -> &'core Monitor {
        match self {
            Self::OutsideBar(monitor) | Self::OnBar { monitor, .. } => monitor,
        }
    }
}

/// Resolve the monitor under `root` and classify whether the point is on its
/// visible bar. `None` means no connected monitor contains the point.
pub fn root_bar_target_at<'core>(core: &'core WmCore, root: Point) -> Option<RootBarTarget<'core>> {
    let rect = crate::mouse::pointer::point_rect(root);
    let monitor = core.state.model.monitors.monitor_intersecting_rect(rect)?;
    if monitor.bar_contains_y(root.y) {
        Some(RootBarTarget::OnBar {
            monitor,
            position: model::bar_position_at_x(monitor, core, monitor.local_work_point(root).x),
        })
    } else {
        Some(RootBarTarget::OutsideBar(monitor))
    }
}

pub fn update_hover(
    ctx: &mut WmCtx,
    root: Point,
    reset_start_menu: bool,
    sync_selected_monitor: bool,
) -> Option<BarPosition> {
    if sync_selected_monitor
        && let Some(monitor_id) = ctx
            .core()
            .state
            .model
            .monitors
            .monitor_intersecting_rect(crate::mouse::pointer::point_rect(root))
            .map(Monitor::id)
    {
        crate::focus::select_monitor(ctx, monitor_id);
    }
    let Some(RootBarTarget::OnBar {
        monitor,
        position: pos,
    }) = root_bar_target_at(ctx.core(), root)
    else {
        clear_hover(ctx);
        return None;
    };
    let (monitor_id, status_position) = {
        let monitor_id = monitor.id();
        let status_position = Point::new(root.x - monitor.work_rect().x, root.y - monitor.bar_y());
        (monitor_id, status_position)
    };

    if reset_start_menu && pos == BarPosition::StartMenu {
        clear_hover(ctx);
    }

    let gesture = if pos == BarPosition::StatusText && ctx.core().bar.runtime.status_click_events {
        ctx.core()
            .bar
            .status_hover_gesture(monitor_id, status_position)
    } else {
        pos.to_gesture()
    };
    set_hover(ctx, monitor_id, gesture, false);

    Some(pos)
}

pub fn handle_status_text_click(
    ctx: &mut WmCtx,
    root: Point,
    button_code: u8,
    clean_state: ModMask,
) {
    if ctx.core().state.model.is_overview_active() {
        ctx.reset_mode();
        return;
    }

    if !matches!(
        &ctx.core().state.behavior.current_mode,
        ActiveWmMode::Default
    ) {
        ctx.reset_mode();
        return;
    }

    if !ctx.core().bar.runtime.status_click_events {
        return;
    }

    let (monitor_id, bar_rect, output_origin) = {
        let monitor = ctx.core().state.model.expect_selected_monitor();
        (
            monitor.id(),
            Rect::new(
                monitor.work_rect().x,
                monitor.bar_y(),
                monitor.work_rect().w,
                monitor.bar_height,
            ),
            monitor.monitor_rect.position(),
        )
    };
    let bar_position = Point::new(root.x - bar_rect.x, root.y - bar_rect.y);
    let output_position = Point::new(root.x - output_origin.x, root.y - output_origin.y);
    let bar = &ctx.core().bar;
    let click_targets = bar
        .monitor_hit_cache(monitor_id)
        .map(|h| h.status_click_targets.as_slice())
        .unwrap_or(&[]);
    if let Some(event) = status::i3_click_event(
        &bar.runtime.status,
        click_targets,
        status::StatusClickGeometry {
            root_position: root,
            output_position,
            bar_position,
        },
        button_code,
        clean_state,
    ) {
        bar.status_sources.send_click(event);
    }
}

/// Record hit geometry as if every bar had been rendered, using a fixed-width
/// font.
#[cfg(test)]
pub(crate) fn render_hit_caches_for_test(core: &mut WmCore) {
    struct FixedWidthPainter;

    impl paint::BarPainter for FixedWidthPainter {
        fn text_width(&mut self, text: &str) -> i32 {
            text.chars().count() as i32 * 8
        }

        fn set_scheme(&mut self, _scheme: crate::types::ColorScheme) {}

        fn rect(&mut self, _bounds: Rect, _color: paint::SchemeColor) {}

        fn text(
            &mut self,
            bounds: Rect,
            _lpad: i32,
            _text: &str,
            _color: paint::SchemeColor,
            _detail_height: i32,
        ) -> i32 {
            bounds.right()
        }

        fn blit_rgba(
            &mut self,
            _destination: Rect,
            _source_size: Size,
            _src_rgba: &std::sync::Arc<[u8]>,
        ) {
        }
    }

    for snapshot in
        scene::build_monitor_snapshots(core, 0, crate::bar::scene::BarSnapshotScope::Visible)
    {
        let hit = scene::render_monitor_snapshot(&snapshot, &mut FixedWidthPainter);
        core.bar.replace_hit_cache(snapshot.monitor_id, hit);
    }
}

#[cfg(test)]
mod tests {
    use super::{BarHoverState, BarState, MonitorHitCache};
    use crate::bar::status::StatusClickTarget;
    use crate::types::{Gesture, MonitorId, Point, Rect};

    #[test]
    fn invalidations_coalesce_without_losing_later_content_changes() {
        use super::BarChange;
        let mut bar = BarState::default();
        bar.invalidate_content();
        bar.invalidate(BarChange::Appearance);
        bar.invalidate(BarChange::Presentation);
        bar.invalidate_content();
        assert_eq!(bar.take_pending_change(), Some(BarChange::Appearance));
        assert_eq!(bar.take_pending_change(), None);
        // Consuming projection work does not claim async pixels are finished.
        assert!(bar.needs_redraw());
        bar.mark_drawn();
        let drawn = bar.update_seq();
        bar.invalidate_content();
        assert_ne!(bar.update_seq(), drawn);
        assert!(bar.needs_redraw());
        assert_eq!(bar.take_pending_change(), Some(BarChange::Content));
    }

    #[test]
    fn hover_is_only_visible_on_its_own_monitor() {
        let first = MonitorId::from_raw(1);
        let second = MonitorId::from_raw(2);
        let mut hover = BarHoverState::default();

        assert!(hover.set(first, Gesture::Tag(3), true));
        assert_eq!(hover.gesture_on(first), Gesture::Tag(3));
        assert_eq!(hover.gesture_on(second), Gesture::None);
        assert!(hover.drag_active);

        assert!(hover.clear());
        assert_eq!(hover, BarHoverState::default());
        assert!(!hover.clear());
    }

    #[test]
    fn status_hover_requires_click_events_and_uses_rendered_block_bounds() {
        let monitor_id = MonitorId::from_raw(1);
        let mut bar = BarState::default();
        bar.replace_hit_cache(
            monitor_id,
            MonitorHitCache {
                status_click_targets: vec![StatusClickTarget {
                    bounds: Rect::new(80, 0, 40, 24),
                    block_index: 3,
                }],
                ..MonitorHitCache::default()
            },
        );

        assert_eq!(
            bar.status_hover_gesture(monitor_id, Point::new(90, 10)),
            Gesture::None
        );
        bar.runtime.status_click_events = true;
        assert_eq!(
            bar.status_hover_gesture(monitor_id, Point::new(90, 10)),
            Gesture::StatusBlock(3)
        );
        assert_eq!(
            bar.status_hover_gesture(monitor_id, Point::new(120, 10)),
            Gesture::None
        );
    }
}
