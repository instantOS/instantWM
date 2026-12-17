use crate::client::PendingLaunch;
use crate::config::ModeConfig;
use crate::config::appearance::ColorConfig;
use crate::model::WmModel;
use crate::types::*;
use std::collections::{BTreeSet, HashMap, VecDeque};

mod hot_corner;
mod interactions;
mod keyboard_state;
mod mode;
mod wm_core;
pub use hot_corner::*;
pub use interactions::*;
pub use keyboard_state::*;
pub use mode::*;
pub use wm_core::WmCore;

// ---------------------------------------------------------------------------
// Effective configuration
// ---------------------------------------------------------------------------

/// Display/screen dimensions.
///
/// `width`/`height` span from the layout origin (`x`, `y`) to the far edge,
/// so negative output positions (an output placed above or left with `x < 0`
/// or `y < 0`) are represented without shrinking the size. The origin is
/// tracked alongside the size because `width`/`height` alone cannot place the
/// global screen rect used for interactive window clamping.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DisplayConfig {
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl DisplayConfig {
    /// Global screen rectangle covering every output, origin included.
    pub fn screen_rect(&self) -> crate::types::Rect {
        crate::types::Rect::new(self.x, self.y, self.width, self.height)
    }
}

/// Window behaviour settings.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub border_width_px: i32,
    pub snap_threshold: i32,
    pub resize_hints: bool,
    pub decor_hints: bool,
    /// Pointer-focus policy: `"off"`, `"normal"`, or `"force"`.
    ///
    /// `instantwmctl config set window.focus_follows_mouse <mode>` overrides
    /// this for the session; `reload` restores the configured value.
    pub focus_follows_mouse: FocusFollowsMouseMode,
    /// Whether hover focus also applies to floating windows.
    pub focus_follows_float_mouse: bool,
    /// Raise a floating window when its client area is left-clicked.
    ///
    /// Focus and stacking are otherwise independent; move/resize and bar-title
    /// interactions always raise explicitly.
    pub raise_floating_on_click: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            border_width_px: crate::config::mod_consts::BORDER_PX,
            snap_threshold: 32,
            resize_hints: true,
            decor_hints: true,
            focus_follows_mouse: FocusFollowsMouseMode::Normal,
            focus_follows_float_mouse: true,
            raise_floating_on_click: false,
        }
    }
}

impl WindowConfig {
    pub fn validated(self) -> Result<Self, String> {
        if self.border_width_px < 0 {
            return Err(format!(
                "window.border_width_px must be non-negative, got {}",
                self.border_width_px
            ));
        }
        if self.snap_threshold < 0 {
            return Err(format!(
                "window.snap_threshold must be non-negative, got {}",
                self.snap_threshold
            ));
        }
        Ok(self)
    }
}

/// Measurements derived from the active backend and rendering resources.
///
/// These values are runtime state rather than user configuration, so config
/// replacement must not copy or preserve them specially.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DerivedState {
    pub display: DisplayConfig,
    /// Sanitized `[monitors]` policy, rebuilt whenever monitor config applies.
    #[serde(skip)]
    pub monitor_policy: crate::output_mirror::MonitorPolicy,
}

/// Backend presenting the hosted StatusNotifier context menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrayMenuBackend {
    /// Prefer instantMENU when the binary is available, otherwise the bar.
    #[default]
    Auto,
    /// Render the menu inline in the status bar.
    StatusBar,
    /// Delegate the menu to an external instantMENU process.
    InstantMenu,
}

impl TrayMenuBackend {
    /// Lowercase name for serialization and IPC round-trips.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::StatusBar => "statusbar",
            Self::InstantMenu => "instantmenu",
        }
    }
}

/// System tray settings.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SystrayConfig {
    pub show: bool,
    /// Tray monitor position (1-based); zero follows the selected monitor.
    pub pinning: usize,
    pub spacing: i32,
    /// How the tray item context menu is presented.
    pub menu_backend: TrayMenuBackend,
    /// Icon theme override. None follows GTK/KDE settings, then Adwaita.
    pub icon_theme: Option<String>,
}

impl Default for SystrayConfig {
    fn default() -> Self {
        Self {
            show: true,
            pinning: 0,
            spacing: 0,
            menu_backend: TrayMenuBackend::default(),
            icon_theme: None,
        }
    }
}

/// Keybindings, mouse buttons, modes, and client rules.
#[derive(Clone, Default)]
pub struct BindingConfig {
    pub keys: Vec<Key>,
    pub desktop_keybinds: Vec<Key>,
    pub modes: HashMap<String, ModeConfig>,
    pub buttons: Vec<Button>,
    pub rules: Vec<Rule>,
}

/// Role-based font configuration shared by every bar backend.
///
/// Sizes are logical pixels. Keeping the text and icon faces explicit avoids
/// making font-list order carry rendering semantics and lets both Xft and
/// cosmic-text apply the same metrics.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub text_family: String,
    pub text_size: f32,
    pub icon_family: String,
    pub icon_size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarMetrics {
    pub height: i32,
    pub horizontal_padding: i32,
}

impl FontConfig {
    pub fn validated(self) -> Result<Self, String> {
        for (field, family) in [
            ("text_family", self.text_family.as_str()),
            ("icon_family", self.icon_family.as_str()),
        ] {
            if family.trim().is_empty() {
                return Err(format!("fonts.{field} must not be empty"));
            }
        }
        for (field, size) in [("text_size", self.text_size), ("icon_size", self.icon_size)] {
            if !size.is_finite() || size <= 0.0 {
                return Err(format!(
                    "fonts.{field} must be finite and positive, got {size}"
                ));
            }
        }
        Ok(self)
    }

    /// Return a copy at the native rasterizer's pixel density.
    pub fn scaled(&self, scale: f32) -> Self {
        let mut scaled = self.clone();
        scaled.text_size = (scaled.text_size * scale).max(1.0);
        scaled.icon_size = (scaled.icon_size * scale).max(1.0);
        scaled
    }

    /// Calculate a comfortable line/cell height for the configured font size.
    pub fn line_height(&self) -> i32 {
        let size = self.text_size.max(self.icon_size);
        ((size * 1.3).ceil() as i32).max(size.ceil() as i32 + 2)
    }

    /// Resolve backend-independent bar geometry from the configured font.
    pub fn bar_metrics(&self, configured_height: i32) -> BarMetrics {
        let font_height = self.line_height();
        let min_height = crate::types::CLOSE_BUTTON_WIDTH + crate::types::CLOSE_BUTTON_DETAIL + 2;
        let height = if configured_height > 0 {
            configured_height.max(min_height)
        } else {
            (font_height + 12).max(min_height)
        };
        BarMetrics {
            height,
            horizontal_padding: font_height,
        }
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            text_family: "Inter".to_string(),
            text_size: 12.0,
            icon_family: "Symbols Nerd Font".to_string(),
            icon_size: 16.0,
        }
    }
}

#[cfg(test)]
mod tray_menu_backend_tests {
    use super::{SystrayConfig, TrayMenuBackend};

    #[test]
    fn backend_names_round_trip_through_serde() {
        for (backend, name) in [
            (TrayMenuBackend::Auto, "auto"),
            (TrayMenuBackend::StatusBar, "statusbar"),
            (TrayMenuBackend::InstantMenu, "instantmenu"),
        ] {
            assert_eq!(backend.as_str(), name);
            assert_eq!(
                serde_json::to_string(&backend).unwrap(),
                format!("\"{name}\"")
            );
            assert_eq!(
                serde_json::from_str::<TrayMenuBackend>(&format!("\"{name}\"")).unwrap(),
                backend
            );
        }
    }

    #[test]
    fn default_backend_is_auto_and_partial_sections_keep_defaults() {
        assert_eq!(SystrayConfig::default().menu_backend, TrayMenuBackend::Auto);
        let config: SystrayConfig = toml::from_str("menu_backend = \"statusbar\"\n").unwrap();
        assert_eq!(config.menu_backend, TrayMenuBackend::StatusBar);
        assert!(config.show, "show keeps its non-derive default");
    }
}

#[cfg(test)]
mod font_config_tests {
    use super::FontConfig;
    #[test]
    fn bar_metrics_are_shared_and_respect_the_visual_minimum() {
        let fonts = FontConfig {
            text_size: 12.0,
            ..FontConfig::default()
        };

        let automatic = fonts.bar_metrics(0);
        assert_eq!(
            fonts.line_height(),
            21,
            "the 16px icon face sets the line height"
        );
        assert_eq!(automatic.horizontal_padding, fonts.line_height());
        assert_eq!(automatic.height, fonts.line_height() + 12);

        let too_small = fonts.bar_metrics(1);
        assert_eq!(
            too_small.height,
            crate::types::CLOSE_BUTTON_WIDTH + crate::types::CLOSE_BUTTON_DETAIL + 2
        );
    }

    #[test]
    fn rejects_invalid_role_configuration() {
        assert!(
            FontConfig {
                icon_size: 0.0,
                ..FontConfig::default()
            }
            .validated()
            .is_err()
        );
        assert!(
            FontConfig {
                text_family: " ".into(),
                ..FontConfig::default()
            }
            .validated()
            .is_err()
        );
    }
}

/// Fully resolved, validated configuration consumed by core and backends.
#[derive(Clone)]
pub struct EffectiveConfig {
    pub window: WindowConfig,
    pub bar: crate::config::config_toml::BarConfig,
    pub systray: SystrayConfig,
    pub tags: crate::config::config_toml::TagsConfig,
    pub layout: crate::config::config_toml::LayoutConfig,
    pub animations: crate::config::config_toml::AnimationConfig,
    pub colors: ColorConfig,
    /// Active built-in colour theme (the base `colors` was derived from).
    pub theme: crate::config::config_toml::ColorTheme,
    pub bindings: BindingConfig,
    pub fonts: FontConfig,
    /// Template tag list cloned into every new monitor.
    pub tag_template: Vec<crate::types::Tag>,
    /// Resolved keyboard settings. The current layout index remains runtime
    /// interaction state in [`KeyboardLayoutState`].
    pub keyboard: crate::config::config_toml::KeyboardConfig,
    pub input: HashMap<String, crate::config::config_toml::InputConfig>,
    pub monitors: HashMap<String, crate::config::config_toml::MonitorConfig>,
    pub status_command: Option<String>,
    pub cursor: crate::config::config_toml::CursorConfig,
    /// Boundary policy for directional focus movement.
    pub focus: crate::config::config_toml::FocusConfig,
    pub exec_once: Vec<String>,
    pub exec: Vec<String>,
    pub hooks: Vec<crate::config::hooks::Hook>,
    pub tablet_buttons: Vec<crate::config::tablet_buttons::TabletButton>,
}

impl EffectiveConfig {
    pub fn bar_metrics(&self) -> BarMetrics {
        self.fonts.bar_metrics(self.bar.height)
    }
}

impl Default for EffectiveConfig {
    fn default() -> Self {
        crate::config::default_config(crate::backend::BackendKind::Wayland)
    }
}

/// Ephemeral pointer/keyboard/outline state that changes at input frequency.
///
/// Grouping it separately from `model`/`config`/`derived` makes the
/// god-object boundary explicit: `model` is the persistent client graph,
/// `interaction` is per-frame input state. New transient fields (e.g. future
/// gesture previews) belong here, not as flat `CoreState` fields.
#[derive(Default, Debug, Clone)]
pub struct InteractionState {
    /// Captured pointer/touch sequences plus passive hover and hit-test offers.
    pub pointer: PointerInteractionState,
    pub hot_corner: HotCornerState,
    pub keyboard_layout: KeyboardLayoutState,
    /// Backend-neutral outer rectangle of the active compositor interaction
    /// outline (placement session or destructive overview gesture).
    pub layout_preview: Option<Rect>,
    pub layout_preview_style: InteractionOutlineStyle,
    /// Lazily solved trigger zones for the active pointer tree-insertion drag.
    /// Authoritative arrange passes invalidate the cached layout/constraints;
    /// source, monitor, tag view, and edge policy are checked before reuse.
    pub(crate) pointer_insertion_cache:
        Option<crate::layouts::manager::PointerInsertionPreviewCache>,
}

/// Backend-neutral state owned by the window manager.
///
/// The authoritative client/monitor/tag graph lives in `model`; configuration
/// and transient interaction state are deliberately kept alongside it rather
/// than inside it. Keeping these categories in one aggregate gives `WmCore`
/// a single borrow boundary without mixing backend resources into core state.
#[derive(Default)]
pub struct CoreState {
    pub(crate) shortcuts: crate::shortcuts::Shortcuts,
    pub model: WmModel,
    pub config: EffectiveConfig,
    /// Errors that prevented the most recent startup or reload configuration
    /// from being installed. Later backend sanitizer warnings are not included.
    pub config_errors: Vec<String>,
    pub derived: DerivedState,
    pub behavior: WmBehavior,
    pub interaction: InteractionState,
    pub pending_launches: VecDeque<PendingLaunch>,
    /// Extra environment for processes spawned while a hook runs, so hook
    /// commands can see which event and monitor triggered them.
    pub(crate) hook_env: Vec<(&'static str, String)>,
}

impl CoreState {
    /// Atomically install a fully resolved configuration.
    ///
    /// Parsing, default resolution and validation happen before this boundary.
    /// Installation replaces policy and synchronizes model/interaction state
    /// that intentionally mirrors part of that policy.
    pub fn apply_config(&mut self, next: EffectiveConfig) -> Result<(), String> {
        let new_count = next.tags.count;
        let allowed = TagMask::all(new_count);
        for (_monitor_id, client) in self.model.clients_iter_all() {
            let ordinary_tags = client
                .scratchpad()
                .map_or(client.tags, |scratchpad| scratchpad.original_tags());
            if !(ordinary_tags & !allowed).is_empty() {
                let detail = if client.is_scratchpad() {
                    "saved scratchpad tags"
                } else {
                    "tags"
                };
                return Err(format!(
                    "cannot reduce tags.count to {new_count}: window {} has removed {detail}",
                    client.win.0
                ));
            }
        }
        for monitor in self.model.monitors_iter_all() {
            if !(monitor.selected_tags() & !allowed).is_empty() {
                return Err(format!(
                    "cannot reduce tags.count to {new_count}: output '{}' has a removed tag selected",
                    monitor.name
                ));
            }
        }
        let show_bottom_bar = next.bar.show_bottom;
        let tag_template = next.tag_template.clone();
        let tag_colors = next.colors.tag.clone();

        self.interaction.keyboard_layout.reconfigure(
            next.keyboard.layouts.clone(),
            next.keyboard.options.clone(),
            next.keyboard.model.clone(),
            next.keyboard.swapescape,
        );
        self.config = next;
        self.model.tags.colors = tag_colors;
        self.model.tags.num_tags = tag_template.len();

        // Re-seed the session state each output derives from configuration.
        // Reloading resets interactive toggles so existing outputs
        // immediately match newly created outputs; per-output tag display
        // is resolved through the one policy (see `bar::policy`).
        for (_id, monitor) in self.model.monitors_iter_mut() {
            monitor.show_bottom_bar = show_bottom_bar;
            let policy = crate::bar::policy::TagBarPolicy::resolve(&self.config, &monitor.name);
            policy.apply_to(monitor);
            crate::config::runtime::clear_bar_overrides(monitor);
            monitor.retain_tag_count(new_count);
            monitor.init_tags(&tag_template);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlacementSessionInputs {
    pub tree: crate::layouts::tree::LayoutTreeSnapshot,
    pub work_rect: Rect,
    pub minimums: HashMap<WindowId, Size>,
    pub edge_fraction_bits: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePlacementSession {
    pub source: WindowId,
    /// The tree is owned by this exact monitor/tag view. Capturing both keeps
    /// a modal placement session from being applied to a different tree after
    /// a view or monitor change.
    pub monitor_id: MonitorId,
    pub tags: TagMask,
    targets: Vec<crate::layouts::tree::InsertionTarget>,
    selected: usize,
    pub(crate) inputs: Option<Box<PlacementSessionInputs>>,
}

impl TreePlacementSession {
    pub fn new(
        source: WindowId,
        monitor_id: MonitorId,
        tags: TagMask,
        targets: Vec<crate::layouts::tree::InsertionTarget>,
        selected: usize,
    ) -> Option<Self> {
        targets.get(selected)?;
        Some(Self {
            source,
            monitor_id,
            tags,
            targets,
            selected,
            inputs: None,
        })
    }

    pub fn new_nearest(
        source: WindowId,
        monitor_id: MonitorId,
        tags: TagMask,
        targets: Vec<crate::layouts::tree::InsertionTarget>,
        point: Point,
    ) -> Option<Self> {
        let selected = Self::nearest_target_index(&targets, point);
        Self::new(source, monitor_id, tags, targets, selected)
    }

    pub fn targets(&self) -> &[crate::layouts::tree::InsertionTarget] {
        &self.targets
    }

    pub fn selected_target(&self) -> crate::layouts::tree::InsertionTarget {
        // Only the validating constructor and replacement method can create
        // this state, so a selected target always exists.
        self.targets[self.selected]
    }

    /// Whether the monitor/tag/tree context captured at entry is still the
    /// authoritative context in which this session may operate.
    pub fn is_current_for(&self, model: &WmModel) -> bool {
        if model.selected_monitor_id() != self.monitor_id {
            return false;
        }
        let monitor = model.expect_selected_monitor();
        monitor.current_layout() == crate::layouts::PresentationMode::Tiled
            && monitor.selected_tags() == self.tags
            && model.client_view(self.source).is_some_and(|view| {
                view.monitor.id() == self.monitor_id
                    && view.client.mode().is_normal_tiling()
                    && view.client.is_visible(self.tags)
            })
            && monitor
                .per_tag()
                .is_some_and(|tag| tag.layout_tree.leaves().contains(&self.source))
    }

    fn nearest_target_index(
        targets: &[crate::layouts::tree::InsertionTarget],
        point: Point,
    ) -> usize {
        targets
            .iter()
            .enumerate()
            .min_by_key(|(_, target)| {
                let dx = i64::from(target.position.x - point.x);
                let dy = i64::from(target.position.y - point.y);
                dx * dx + dy * dy
            })
            .map_or(0, |(index, _)| index)
    }

    /// Select the best candidate lying visually in `side` from the current
    /// candidate. At a visual edge, wrap to the opposite edge and use
    /// cross-axis alignment to break ties. This keeps a
    /// directional key productive without requiring users to understand the
    /// exact insertion-target topology.
    pub fn select_direction(&mut self, side: crate::layouts::tree::Side) -> bool {
        let current = self.selected_target().position;
        let selected = self.selected;
        let candidates = || {
            self.targets
                .iter()
                .enumerate()
                .filter(move |(index, _)| *index != selected)
        };
        let next = candidates()
            .filter_map(|(index, target)| {
                let (primary, cross) = directional_distances(current, target.position, side);
                if primary <= 0 {
                    return None;
                }
                let score = primary
                    .saturating_add(cross.saturating_mul(2))
                    .saturating_add(cross.saturating_mul(cross) / (primary + 1));
                Some((index, score))
            })
            .min_by_key(|(index, score)| (*score, *index))
            .map(|(index, _)| index)
            .or_else(|| {
                // No target lies farther in the requested direction. Treat
                // that as an edge and wrap to the far side. Candidates on the
                // opposite edge are preferred first, then the one closest to
                // the current cross-axis lane, so repeated presses traverse
                // the complete spatial ordering instead of getting trapped.
                let opposite_edge = candidates()
                    .map(|(_, target)| directional_coordinate(target.position, side))
                    .min()?;
                candidates()
                    .map(|(index, target)| {
                        let coordinate = directional_coordinate(target.position, side);
                        let cross = cross_axis_distance(current, target.position, side);
                        let depth = coordinate - opposite_edge;
                        (index, cross, depth)
                    })
                    .min_by_key(|(index, cross, depth)| (*depth, *cross, *index))
                    .map(|(index, _, _)| index)
            });
        next.is_some_and(|index| self.select(index))
    }

    pub fn select_center_of_current_window(&mut self) -> bool {
        let window = self.selected_target().target;
        let Some(index) = self
            .targets
            .iter()
            .position(|target| target.target == window && target.side.is_none())
        else {
            return false;
        };
        self.select(index)
    }

    pub fn select(&mut self, selected: usize) -> bool {
        if selected >= self.targets.len() {
            return false;
        }
        self.selected = selected;
        true
    }

    pub fn cycle(&mut self, backwards: bool) {
        let len = self.targets.len();
        self.selected = if backwards {
            (self.selected + len - 1) % len
        } else {
            (self.selected + 1) % len
        };
    }

    pub fn replace_targets(
        &mut self,
        targets: Vec<crate::layouts::tree::InsertionTarget>,
        selected: usize,
    ) -> bool {
        if targets.get(selected).is_none() {
            return false;
        }
        self.targets = targets;
        self.selected = selected;
        true
    }

    pub fn replace_targets_near(
        &mut self,
        targets: Vec<crate::layouts::tree::InsertionTarget>,
        point: Point,
    ) -> bool {
        let selected = Self::nearest_target_index(&targets, point);
        self.replace_targets(targets, selected)
    }
}

fn directional_distances(
    current: Point,
    candidate: Point,
    side: crate::layouts::tree::Side,
) -> (i64, i64) {
    let dx = i64::from(candidate.x) - i64::from(current.x);
    let dy = i64::from(candidate.y) - i64::from(current.y);
    match side {
        crate::layouts::tree::Side::Left => (-dx, dy.abs()),
        crate::layouts::tree::Side::Right => (dx, dy.abs()),
        crate::layouts::tree::Side::Top => (-dy, dx.abs()),
        crate::layouts::tree::Side::Bottom => (dy, dx.abs()),
    }
}

fn directional_coordinate(point: Point, side: crate::layouts::tree::Side) -> i64 {
    match side {
        crate::layouts::tree::Side::Left => -i64::from(point.x),
        crate::layouts::tree::Side::Right => i64::from(point.x),
        crate::layouts::tree::Side::Top => -i64::from(point.y),
        crate::layouts::tree::Side::Bottom => i64::from(point.y),
    }
}

fn cross_axis_distance(current: Point, candidate: Point, side: crate::layouts::tree::Side) -> i64 {
    match side {
        crate::layouts::tree::Side::Left | crate::layouts::tree::Side::Right => {
            (i64::from(candidate.y) - i64::from(current.y)).abs()
        }
        crate::layouts::tree::Side::Top | crate::layouts::tree::Side::Bottom => {
            (i64::from(candidate.x) - i64::from(current.x)).abs()
        }
    }
}

/// Transient WM session state.
///
/// Deliberately holds no user preferences: every tunable a user may want as a
/// standing default lives in [`EffectiveConfig`] (read live) and is restored
/// by config reload. This struct only carries per-session state that has no
/// meaningful persisted form.
#[derive(Debug, Clone)]
pub struct WmBehavior {
    /// Runtime-added one-shot rules waiting to match the next matching window.
    /// Each entry has an absolute deadline; see [`crate::client::rules`] for
    /// the matching/consumption path.
    pub pending_tmp_rules: Vec<crate::types::PendingTmpRule>,
    /// Current active mode (sway-like modes).
    pub current_mode: ActiveWmMode,
}

impl Default for WmBehavior {
    fn default() -> Self {
        Self {
            pending_tmp_rules: Vec::new(),
            current_mode: ActiveWmMode::Default,
        }
    }
}

impl WmBehavior {
    pub fn normalize_current_mode(&mut self, modes: &HashMap<String, ModeConfig>) {
        let mode_exists = match &self.current_mode {
            ActiveWmMode::Named(name) => modes.contains_key(name),
            ActiveWmMode::Default | ActiveWmMode::Overview | ActiveWmMode::PlacementSession(_) => {
                true
            }
        };
        if !mode_exists {
            self.current_mode = ActiveWmMode::Default;
        }
    }
}

/// Batched layout targets waiting to be arranged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutWorkTargets {
    AllMonitors,
    Monitors(Vec<MonitorId>),
}

/// Pending layout invalidation with per-monitor granularity.
#[derive(Debug, Clone, Default)]
pub struct PendingLayoutWork {
    all_monitors: bool,
    monitors: BTreeSet<MonitorId>,
    urgent: bool,
}

impl PendingLayoutWork {
    pub fn mark_all(&mut self) {
        self.all_monitors = true;
        self.monitors.clear();
    }

    pub fn mark_all_urgent(&mut self) {
        self.mark_all();
        self.urgent = true;
    }

    pub fn mark_monitor(&mut self, monitor_id: MonitorId) {
        if !self.all_monitors {
            self.monitors.insert(monitor_id);
        }
    }

    pub fn mark_monitor_urgent(&mut self, monitor_id: MonitorId) {
        self.mark_monitor(monitor_id);
        self.urgent = true;
    }

    pub fn is_pending(&self) -> bool {
        self.all_monitors || !self.monitors.is_empty()
    }

    pub fn is_urgent(&self) -> bool {
        self.urgent
    }

    pub fn clear(&mut self) {
        self.all_monitors = false;
        self.monitors.clear();
        self.urgent = false;
    }

    /// Consume and return pending layout targets.
    pub fn take_targets(&mut self) -> Option<LayoutWorkTargets> {
        if self.all_monitors {
            self.clear();
            return Some(LayoutWorkTargets::AllMonitors);
        }
        if self.monitors.is_empty() {
            self.urgent = false;
            return None;
        }
        let monitors = self.monitors.iter().copied().collect();
        self.clear();
        Some(LayoutWorkTargets::Monitors(monitors))
    }
}

/// Work queue consumed by runtime ticks.
#[derive(Debug, Clone)]
pub struct PendingWork {
    /// Whether input configuration has changed and needs to be re-applied.
    pub input_config: bool,
    /// Whether monitor configuration has changed and needs to be re-applied.
    pub monitor_config: bool,
    /// Whether the Wayland cursor theme or size needs to be reloaded.
    pub cursor_config: bool,
    /// Pending layout work.
    pub layout: PendingLayoutWork,
    /// Monitor topology last observed by `[[hooks]]`; empty until the first
    /// tick with monitors records the startup topology.
    pub(crate) hooked_monitors: Vec<crate::hooks::MonitorSnapshot>,
    /// Newly managed windows waiting for their first authoritative arrange
    /// before the one-time spawn transition can be started.
    pub(crate) spawn_animations: BTreeSet<WindowId>,
    /// Edge scratchpads whose slide-out animation is still playing.
    ///
    /// The logical hide (conceal, focus hand-off, layout) is deferred until
    /// the backend reports the exit animation finished, so the overlay slides
    /// out instead of vanishing on the first frame.
    pending_scratchpad_hides: BTreeSet<WindowId>,
    /// Window whose press already ended and whose region-selection tool this
    /// tick should start.
    ///
    /// Deferred rather than spawned from the release handler because backends
    /// still own pointer transport while that handler runs, and the tool grabs
    /// the pointer itself. Main-thread only, like the rest of this queue.
    pending_region_selection: Option<WindowId>,
}

impl Default for PendingWork {
    fn default() -> Self {
        let mut layout = PendingLayoutWork::default();
        layout.mark_all();
        Self {
            input_config: false,
            monitor_config: false,
            cursor_config: false,
            layout,
            hooked_monitors: Vec::new(),
            spawn_animations: BTreeSet::new(),
            pending_scratchpad_hides: BTreeSet::new(),
            pending_region_selection: None,
        }
    }
}

impl PendingWork {
    /// Track an edge scratchpad whose logical hide waits for its exit animation.
    pub fn queue_pending_scratchpad_hide(&mut self, win: WindowId) {
        self.pending_scratchpad_hides.insert(win);
    }

    /// Whether a deferred hide is waiting on this window's exit animation.
    pub fn has_pending_scratchpad_hide(&self, win: WindowId) -> bool {
        self.pending_scratchpad_hides.contains(&win)
    }

    /// Cancel a tracked pending hide (the scratchpad is being shown again).
    pub fn cancel_pending_scratchpad_hide(&mut self, win: WindowId) {
        self.pending_scratchpad_hides.remove(&win);
    }

    /// Snapshot the windows with a deferred hide awaiting their animation.
    pub fn pending_scratchpad_hide_windows(&self) -> Vec<WindowId> {
        self.pending_scratchpad_hides.iter().copied().collect()
    }

    /// Queue the region-selection tool start for `win`.
    ///
    /// A press that has not been started yet is replaced rather than queued
    /// behind: only the most recent request can still be what the user meant,
    /// and the tool already kills a superseded selection when it starts.
    pub fn queue_region_selection(&mut self, win: WindowId) {
        self.pending_region_selection = Some(win);
    }

    /// Claim the queued region-selection start, if any.
    pub fn take_region_selection(&mut self) -> Option<WindowId> {
        self.pending_region_selection.take()
    }

    /// The window whose region-selection tool this tick would start.
    #[cfg(test)]
    pub fn region_selection(&self) -> Option<WindowId> {
        self.pending_region_selection
    }
}

#[cfg(test)]
mod keyboard_config_reload_tests {
    use super::*;
    use crate::backend::BackendKind;
    use crate::config::{config_toml::UserConfig, resolve_config};
    use crate::wm::WaylandWm as Wm;

    fn config_with_layouts(layouts: Vec<KeyboardLayout>) -> EffectiveConfig {
        let mut user = UserConfig::default();
        user.keyboard.layouts = layouts;
        resolve_config(user, BackendKind::Wayland).unwrap()
    }

    #[test]
    fn applying_config_keeps_the_active_keyboard_layout() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core
            .state
            .apply_config(config_with_layouts(vec![
                KeyboardLayout::new("us"),
                KeyboardLayout::with_variant("de", "nodeadkeys"),
            ]))
            .unwrap();
        wm.core.state.interaction.keyboard_layout.current = 1;

        // Reload inserts a layout before the active one. Identity, not the
        // index, decides what stays active.
        wm.core
            .state
            .apply_config(config_with_layouts(vec![
                KeyboardLayout::new("fr"),
                KeyboardLayout::new("us"),
                KeyboardLayout::with_variant("de", "nodeadkeys"),
            ]))
            .unwrap();

        let keyboard = &wm.core.state.interaction.keyboard_layout;
        assert_eq!(keyboard.current, 2);
        assert_eq!(keyboard.current_layout(), Some("de"));
        assert_eq!(keyboard.current_variant(), "nodeadkeys");
    }

    #[test]
    fn applying_config_falls_back_when_the_active_layout_was_removed() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core
            .state
            .apply_config(config_with_layouts(vec![
                KeyboardLayout::new("us"),
                KeyboardLayout::new("de"),
            ]))
            .unwrap();
        wm.core.state.interaction.keyboard_layout.current = 1;

        wm.core
            .state
            .apply_config(config_with_layouts(vec![
                KeyboardLayout::new("us"),
                KeyboardLayout::new("fr"),
            ]))
            .unwrap();

        let keyboard = &wm.core.state.interaction.keyboard_layout;
        assert_eq!(keyboard.current, 0);
        assert_eq!(keyboard.current_layout(), Some("us"));
    }
}

#[cfg(test)]
mod tag_count_reload_tests {
    use super::*;
    use crate::backend::BackendKind;
    use crate::config::{config_toml::UserConfig, resolve_config};
    use crate::wm::WaylandWm as Wm;

    fn config_with_count(count: usize) -> EffectiveConfig {
        let mut user = UserConfig::default();
        user.tags.count = count;
        resolve_config(user, BackendKind::Wayland).unwrap()
    }

    #[test]
    fn reducing_tag_count_rejects_a_window_on_a_removed_tag_without_mutation() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.apply_config(config_with_count(5)).unwrap();
        let id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        let win = WindowId(42);
        wm.core.state.model.add_client(
            id,
            Client {
                win,
                tags: TagMask::single(5).unwrap(),
                ..Client::default()
            },
        );

        let error = wm
            .core
            .state
            .apply_config(config_with_count(4))
            .unwrap_err();
        assert!(error.contains("window 42"), "{error}");
        assert_eq!(wm.core.state.model.tags.num_tags, 5);
        assert_eq!(
            wm.core.state.model.client(win).unwrap().tags,
            TagMask::single(5).unwrap()
        );
    }

    #[test]
    fn reducing_tag_count_rejects_a_scratchpad_with_a_removed_restore_tag() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.apply_config(config_with_count(5)).unwrap();
        let id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        let win = WindowId(43);
        let mut client = Client {
            win,
            tags: TagMask::single(5).unwrap(),
            ..Client::default()
        };
        client
            .promote_to_scratchpad(id, "test", None, 800, 600)
            .unwrap();
        wm.core.state.model.add_client(id, client);

        let error = wm
            .core
            .state
            .apply_config(config_with_count(4))
            .unwrap_err();
        assert!(error.contains("window 43"), "{error}");
        assert_eq!(wm.core.state.model.tags.num_tags, 5);
        let scratchpad = wm.core.state.model.client(win).unwrap();
        assert_eq!(scratchpad.tags, TagMask::SCRATCHPAD);
        assert_eq!(
            scratchpad.scratchpad().unwrap().original_tags(),
            TagMask::single(5).unwrap()
        );
    }

    #[test]
    fn reducing_tag_count_keeps_a_scratchpad_with_valid_restore_tags() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.apply_config(config_with_count(5)).unwrap();
        let id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        let win = WindowId(44);
        let mut client = Client {
            win,
            tags: TagMask::single(2).unwrap(),
            ..Client::default()
        };
        client
            .promote_to_scratchpad(id, "test", None, 800, 600)
            .unwrap();
        wm.core.state.model.add_client(id, client);

        wm.core.state.apply_config(config_with_count(4)).unwrap();
        let scratchpad = wm.core.state.model.client(win).unwrap();
        assert_eq!(scratchpad.tags, TagMask::SCRATCHPAD);
        assert_eq!(
            scratchpad.scratchpad().unwrap().original_tags(),
            TagMask::single(2).unwrap()
        );
    }

    #[test]
    fn reducing_tag_count_rejects_an_active_removed_view() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.apply_config(config_with_count(5)).unwrap();
        let id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        wm.core
            .state
            .model
            .monitor_mut(id)
            .unwrap()
            .set_selected_tags(TagMask::single(5).unwrap());

        let error = wm
            .core
            .state
            .apply_config(config_with_count(4))
            .unwrap_err();
        assert!(error.contains("selected"), "{error}");
        assert_eq!(wm.core.state.model.tags.num_tags, 5);
    }

    #[test]
    fn reducing_tag_count_prunes_inactive_view_history() {
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        wm.core.state.apply_config(config_with_count(5)).unwrap();
        let id = wm
            .core
            .state
            .model
            .monitors
            .push(Monitor::new_with_values());
        let monitor = wm.core.state.model.monitor_mut(id).unwrap();
        monitor.tag_set[1] = TagMask::single(5).unwrap();
        monitor.prev_tag = Some(5);
        monitor
            .per_tag
            .insert(TagMask::single(5).unwrap(), Default::default());

        wm.core.state.apply_config(config_with_count(4)).unwrap();
        let monitor = wm.core.state.model.monitor(id).unwrap();
        assert_eq!(monitor.tag_set[1], TagMask::single(1).unwrap());
        assert_eq!(monitor.prev_tag, None);
        assert!(!monitor.per_tag.contains_key(&TagMask::single(5).unwrap()));
    }
}

impl PendingWork {
    /// Queue applying the monitor configuration.
    pub fn queue_monitor_config_apply(&mut self) {
        self.monitor_config = true;
    }

    /// Queue applying the input configuration.
    pub fn queue_input_config_apply(&mut self) {
        self.input_config = true;
    }

    /// Queue reloading the Wayland cursor theme and size.
    pub fn queue_cursor_config_apply(&mut self) {
        self.cursor_config = true;
    }
}
