//! Event-driven instantMENU presentation of hosted D-Bus tray menus.
//! D-Bus sessions and submenu navigation stay in the tray worker. Each process
//! receives an immutable presentation snapshot; replacements invalidate its
//! generation so late output cannot select from, or dismiss, a newer menu.
use std::process::Command;

use crate::contexts::WmCtx;
use crate::core_state::{TrayMenuBackend, WmCore};
use crate::menu::{
    INSTANTMENU_BIN, MAX_MENU_LABEL_CHARS, MenuChoice, MenuColor, MenuOptions, MenuPosition,
    menu_input, sanitize_label,
};
use crate::menu_presenter::{self, MenuHost};
use crate::systray::{MenuAction, MenuEntry, MenuView, TrayMenuPresentation};

const MENU_WIDTH: i32 = 340;

fn instantmenu_on_path() -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(INSTANTMENU_BIN).is_file()))
        .unwrap_or(false)
}

#[derive(Default)]
pub(crate) struct InstantMenuHost {
    presenter: MenuHost<TrayMenuPresentation>,
    /// The view revision and position already submitted, including while a
    /// selection is awaiting its asynchronous D-Bus response.
    presented: Option<(u64, i32)>,
    last_backend: TrayMenuBackend,
    available: Option<bool>,
}

impl InstantMenuHost {
    pub(crate) fn hosting(&self, backend: TrayMenuBackend) -> bool {
        backend != TrayMenuBackend::StatusBar && self.available == Some(true)
    }

    fn refresh_availability(&mut self, backend: TrayMenuBackend) {
        if backend != self.last_backend {
            self.last_backend = backend;
            self.available = None;
        }
        if backend != TrayMenuBackend::StatusBar && self.available.is_none() {
            self.available = Some(instantmenu_on_path());
        }
    }
}

pub(crate) fn install<T: 'static>(
    handle: calloop::LoopHandle<'static, T>,
    host: &mut crate::systray::SystrayHost,
    context: for<'a> fn(&'a mut T) -> WmCtx<'a>,
) {
    menu_presenter::install(handle, &mut host.instantmenu.presenter, context, finish);
    host.menu.invalidate_presentation();
}

/// Called only when the tray view or bar presentation changes. There is no
/// per-tick channel drain, menu cloning, process-ID lock, or child polling.
pub(crate) fn reconcile(wm: &mut WmCore) -> bool {
    let host = &mut wm.bar.systray_host.instantmenu;
    // X11 builds its first bars before installing event-loop sources.
    if !host.presenter.is_installed() {
        return false;
    }
    let backend = wm.state.config.systray.menu_backend;
    let was_hosting = host.hosting(backend);
    host.refresh_availability(backend);
    let hosting = host.hosting(backend);
    let revision = wm.bar.systray_host.menu.revision();
    let height = wm.state.config.bar_metrics().height;
    let host = &mut wm.bar.systray_host.instantmenu;
    if !hosting || !wm.bar.systray_host.menu.is_presented() {
        let was_presented = host.presented.take().is_some();
        host.presenter.cancel();
        return was_presented || was_hosting != hosting;
    }
    if host.presented == Some((revision, height)) {
        return false;
    }
    let presentation = wm
        .bar
        .systray_host
        .menu
        .presentation()
        .expect("open tray view");
    let choices = choices(&presentation.view);
    if choices.is_empty() {
        host.presenter.cancel();
        host.presented = None;
        crate::systray::close_menu(wm);
        return true;
    }
    let command = instantmenu_command(choices.len().try_into().unwrap_or(u32::MAX), height);
    start_menu(host, command, presentation, menu_input(&choices), height);

    true
}

fn start_menu(
    host: &mut InstantMenuHost,
    command: Command,
    presentation: TrayMenuPresentation,
    input: String,
    bar_height: i32,
) {
    host.presented = None;
    let revision = presentation.revision;
    match menu_presenter::start(&mut host.presenter, command, presentation, input) {
        Ok(()) => host.presented = Some((revision, bar_height)),
        Err(error) => {
            log::warn!("systray menu: {error}");
            // Retain the model for bar-native fallback. Retry only after the
            // backend setting changes, rather than on every frame.
            host.available = Some(false);
        }
    }
}

fn selected_entry<'a>(view: &'a MenuView, answer: &str) -> Option<&'a MenuEntry> {
    if let Ok(index) = answer.parse::<usize>() {
        view.entries.get(index)
    } else {
        // Separators are never rendered as choices, so their empty display
        // label must not match an answer.
        view.entries
            .iter()
            .filter(|entry| !entry.separator)
            .find(|entry| sanitize_label(&entry.display_label(), MAX_MENU_LABEL_CHARS) == answer)
    }
}

fn finish(ctx: &mut WmCtx<'_>, generation: u64, presentation: TrayMenuPresentation, answer: &str) {
    let wm = ctx.core_mut();
    let host = &mut wm.bar.systray_host.instantmenu;
    if !host
        .presenter
        .complete(generation, crate::util::reap_child_async)
    {
        return;
    }
    // A D-Bus update can arrive before reconciliation cancels the old source.
    // Validate the model revision as well as the process generation.
    if presentation.revision != wm.bar.systray_host.menu.revision()
        || !host.hosting(wm.state.config.systray.menu_backend)
    {
        return;
    }
    // instantMENU writes no line when the menu is dismissed (a click outside,
    // Escape, or the output closing). Empty output is a dismissal, never a
    // selection: separators have an empty display label, so label matching
    // would otherwise turn dismissals into an immediate re-presentation.
    if answer.is_empty() {
        crate::systray::close_menu(wm);
        return;
    }
    let Some(entry) = selected_entry(&presentation.view, answer) else {
        crate::systray::close_menu(wm);
        return;
    };
    if entry.separator || !entry.enabled {
        host.presented = None;
        wm.bar.systray_host.menu.invalidate_presentation();
        return;
    }
    let Some(runtime) = wm.bar.systray_host.runtime.as_ref() else {
        crate::systray::close_menu(wm);
        return;
    };
    runtime.dispatch_menu_action(presentation.session_id, entry.action, &presentation.view);
    // Keep the presentation stamp until the worker acknowledges the action.
    // This prevents respawning the previous level while a submenu is loading.
}

fn instantmenu_command(count: u32, bar_height: i32) -> Command {
    MenuOptions {
        position: MenuPosition::TopRight,
        border_width: 3,
        insensitive: false,
        reject_no_match: false,
        lines: Some(count),
        width: Some(MENU_WIDTH.to_string()),
        // Anchor below the top bar on the keyboard-focused output.
        y_offset: Some(bar_height.max(0)),
        monitor: Some("auto".into()),
        ..Default::default()
    }
    .command(INSTANTMENU_BIN)
}

/// Values are indexes into the original view, including skipped separators.
fn choices(view: &MenuView) -> Vec<MenuChoice> {
    view.entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.separator)
        .map(|(index, entry)| {
            let mut choice = MenuChoice::item(index.to_string(), entry.display_label());
            if !entry.enabled {
                choice = choice.color(MenuColor::Fade);
            }
            if let Some(icon) = icon_for_entry(entry) {
                choice = choice.icon(icon);
            }
            choice
        })
        .collect()
}

/// Keyword-to-icon mapping for entry labels, consulted in order. Every name
/// must exist in instantMENU's catalog: an unknown `icon=` value would make
/// instantMENU render the whole attribute block as literal text. Substring
/// hazards drive the order — e.g. "restart" must win over "start", and
/// "display" over "play" ("display" contains "play").
const LABEL_ICONS: &[(&str, &str)] = &[
    ("restart", "restart"),
    ("reboot", "restart"),
    ("display", "monitor"),
    ("screen", "monitor"),
    ("monitor", "monitor"),
    ("settings", "settings"),
    ("preferences", "settings"),
    ("options", "settings"),
    ("configure", "settings"),
    ("check for updates", "refresh"),
    ("update", "refresh"),
    ("refresh", "refresh"),
    ("reload", "refresh"),
    ("sync", "refresh"),
    ("documentation", "book"),
    ("manual", "book"),
    ("help", "help-circle"),
    ("support", "help-circle"),
    ("about", "information"),
    ("sign out", "logout"),
    ("logout", "logout"),
    ("log off", "logout"),
    ("quit", "logout"),
    ("exit", "exit-to-app"),
    ("shut down", "poweroff"),
    ("shutdown", "poweroff"),
    ("power off", "poweroff"),
    ("power", "poweroff"),
    ("suspend", "power-sleep"),
    ("sleep", "power-sleep"),
    ("lock", "lock"),
    ("new", "plus"),
    ("create", "plus"),
    ("add", "plus"),
    ("open", "open-in-new"),
    ("launch", "open-in-new"),
    ("notifications", "bell"),
    ("mute", "mute"),
    ("unmute", "volume"),
    ("volume", "volume"),
    ("audio", "volume"),
    ("sound", "volume"),
    ("pause", "pause"),
    ("play", "play"),
    ("resume", "play"),
    ("start", "play"),
    ("enable", "toggle-switch"),
    ("disable", "toggle-switch"),
    ("toggle", "toggle-switch"),
    ("close", "window-close"),
    ("hide", "window-close"),
    ("keyboard", "keyboard"),
    ("network", "wifi"),
    ("wifi", "wifi"),
    ("wlan", "wifi"),
    ("bluetooth", "bluetooth"),
    ("battery", "battery"),
    ("folder", "folder"),
    ("directory", "folder"),
    ("file", "file"),
];

/// Icon for an entry: structural entries are fixed, otherwise the first
/// keyword hit in [`LABEL_ICONS`] wins.
fn icon_for_entry(entry: &MenuEntry) -> Option<&'static str> {
    match entry.action {
        MenuAction::Back => return Some("arrow-left"),
        MenuAction::OpenSubmenu(_) => return Some("chevron-right"),
        MenuAction::Activate(_) => {}
    }
    let label = entry.label.to_lowercase();
    LABEL_ICONS
        .iter()
        .find_map(|(needle, icon)| label.contains(needle).then_some(*icon))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systray::MenuToggle;

    /// Names verified against instantMENU's generated icon catalog
    /// (`src/icons/names.bin`, normalized to lowercase alphanumerics).
    const CATALOG: &[&str] = &[
        "arrowleft",
        "battery",
        "bell",
        "bluetooth",
        "book",
        "check",
        "chevronright",
        "circle",
        "close",
        "exittoapp",
        "file",
        "folder",
        "helpcircle",
        "information",
        "keyboard",
        "lock",
        "logout",
        "monitor",
        "mute",
        "openinnew",
        "pause",
        "play",
        "plus",
        "power",
        "poweroff",
        "powersleep",
        "refresh",
        "restart",
        "settings",
        "toggleswitch",
        "volume",
        "wifi",
        "windowclose",
    ];

    fn normalized(name: &str) -> String {
        name.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    }

    fn entry(label: &str) -> MenuEntry {
        MenuEntry {
            label: label.to_string(),
            width: label.chars().count() as i32 * 8 + 20,
            enabled: true,
            separator: false,
            toggle: MenuToggle::None,
            action: MenuAction::Activate(0),
        }
    }

    #[test]
    fn every_mapped_icon_exists_in_the_catalog() {
        assert!(normalized("arrow-left") == "arrowleft");
        for (_, icon) in LABEL_ICONS {
            assert!(
                CATALOG.contains(&normalized(icon).as_str()),
                "icon {icon:?} is not in the verified catalog"
            );
        }
        for icon in ["arrow-left", "chevron-right"] {
            assert!(CATALOG.contains(&normalized(icon).as_str()));
        }
    }

    #[test]
    fn keyword_order_resolves_substring_hazards() {
        assert_eq!(icon_for_entry(&entry("Restart now")), Some("restart"));
        assert_eq!(icon_for_entry(&entry("Display settings")), Some("monitor"));
        assert_eq!(icon_for_entry(&entry("Play file")), Some("play"));
        // "profile" contains "file"; the file icon is the accepted fallback.
        assert_eq!(icon_for_entry(&entry("Profile")), Some("file"));
    }

    #[test]
    fn structural_entries_get_fixed_icons() {
        let mut back = entry("‹ Back");
        back.action = MenuAction::Back;
        let mut submenu = entry("Preferences");
        submenu.action = MenuAction::OpenSubmenu(7);

        assert_eq!(icon_for_entry(&back), Some("arrow-left"));
        assert_eq!(icon_for_entry(&submenu), Some("chevron-right"));
    }

    #[test]
    fn display_label_composes_toggle_and_submenu_markers() {
        let mut checked = entry("Enabled");
        checked.toggle = MenuToggle::Check(true);
        let mut submenu = entry("Preferences");
        submenu.action = MenuAction::OpenSubmenu(3);

        assert_eq!(checked.display_label(), "✓ Enabled");
        assert_eq!(submenu.display_label(), "Preferences ›");
    }

    #[test]
    fn entry_lines_are_valid_markup_and_round_trip_to_display_labels() {
        let mut disabled = entry("Quit");
        disabled.enabled = false;
        let mut separator = entry("");
        separator.separator = true;
        let view = MenuView {
            entries: vec![entry("Open"), disabled, separator, entry("Settings")],
        };

        let lines: Vec<_> = choices(&view).iter().map(MenuChoice::to_line).collect();
        assert_eq!(lines.len(), 3, "separators produce no line");

        let expected = [
            "{icon=open-in-new value=0} Open".to_string(),
            "{fade icon=logout value=1} Quit".to_string(),
            "{icon=settings value=3} Settings".to_string(),
        ];
        assert_eq!(lines, expected);

        // Each line's payload after the attribute block is still the display label,
        // and the `value` attribute round-trips to the entry index.
        for line in &lines {
            let (attrs, payload) = line.split_once("} ").expect("attribute block");
            // attrs includes leading '{'
            let attrs = &attrs[1..];
            let value_str = attrs
                .split_whitespace()
                .find_map(|attr| attr.strip_prefix("value="))
                .expect("value attr present");
            // Quote handling: instantMENU may quote values containing spaces, strip quotes.
            let value_str = value_str.trim_matches('"');
            let index: usize = value_str.parse().expect("value is integer index");
            let entry = &view.entries[index];
            assert!(!entry.separator, "value must not point to separator");
            assert_eq!(payload, entry.display_label());
            // Also verify that parsing the instantMENU output (value) maps back correctly.
            let parsed: usize = value_str.parse().unwrap();
            assert_eq!(view.entries[parsed].label, entry.label);
        }

        // Duplicate labels get distinct values and round-trip correctly.
        let dup_view = MenuView {
            entries: vec![entry("Same"), entry("Same")],
        };
        let dup_lines: Vec<_> = choices(&dup_view).iter().map(MenuChoice::to_line).collect();
        assert_eq!(dup_lines.len(), 2);
        assert!(dup_lines[0].contains("value=0"));
        assert!(dup_lines[1].contains("value=1"));
        assert_ne!(dup_lines[0], dup_lines[1]);
        for line in &dup_lines {
            let (attrs, _) = line.split_once("} ").unwrap();
            let attrs = &attrs[1..];
            let v = attrs
                .split_whitespace()
                .find_map(|a| a.strip_prefix("value="))
                .unwrap()
                .trim_matches('"');
            let idx: usize = v.parse().unwrap();
            assert_eq!(dup_view.entries[idx].label, "Same");
        }
    }

    #[test]
    fn an_all_separator_level_has_no_lines() {
        let mut separator = entry("");
        separator.separator = true;
        let view = MenuView {
            entries: vec![separator],
        };
        assert!(choices(&view).is_empty());
    }

    #[test]
    fn hosting_depends_on_backend_and_availability() {
        let mut host = InstantMenuHost::default();
        assert!(!host.hosting(TrayMenuBackend::Auto), "not scanned yet");

        host.available = Some(true);
        assert!(host.hosting(TrayMenuBackend::Auto));
        assert!(host.hosting(TrayMenuBackend::InstantMenu));
        assert!(!host.hosting(TrayMenuBackend::StatusBar));

        host.refresh_availability(TrayMenuBackend::StatusBar);
        assert_eq!(host.available, None, "a backend change rescans");
    }

    #[test]
    fn command_arguments_have_valid_structure_and_numeric_values() {
        let count = 5;
        let bar_height = 32;
        let cmd = instantmenu_command(count, bar_height);
        let args: Vec<&str> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();

        // Ensure arguments are structured as valid (flag, value) pairs
        assert!(
            args.len().is_multiple_of(2),
            "arguments should be key-value pairs"
        );

        let mut map = std::collections::HashMap::new();
        for chunk in args.as_chunks::<2>().0 {
            let flag = chunk[0];
            let val = chunk[1];
            assert!(flag.starts_with("--"), "flag {flag} must start with '--'");
            assert!(
                !val.starts_with("--"),
                "option value {val:?} for {flag} must not start with '--' (malformed flag)"
            );
            map.insert(flag, val);
        }

        // Validate numeric flags parse as numbers
        assert_eq!(
            map.get("--lines").and_then(|v| v.parse::<u32>().ok()),
            Some(count)
        );
        assert_eq!(
            map.get("--y-offset").and_then(|v| v.parse::<i32>().ok()),
            Some(bar_height)
        );
        assert!(
            map.get("--border-width")
                .and_then(|v| v.parse::<i32>().ok())
                .is_some()
        );
        assert!(
            map.get("--width")
                .and_then(|v| v.parse::<i32>().ok())
                .is_some()
        );
        assert_eq!(map.get("--position"), Some(&"top-right"));
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::systray::MenuToggle;
    use crate::test_support::TestWm;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::time::Duration;

    fn entry(label: &str) -> MenuEntry {
        MenuEntry {
            label: label.into(),
            width: 80,
            enabled: true,
            separator: false,
            toggle: MenuToggle::None,
            action: MenuAction::Activate(7),
        }
    }

    fn view(label: &str) -> MenuView {
        MenuView {
            entries: vec![entry(label)],
        }
    }

    fn separator() -> MenuEntry {
        MenuEntry {
            label: String::new(),
            width: 24,
            enabled: false,
            separator: true,
            toggle: MenuToggle::None,
            action: MenuAction::Activate(0),
        }
    }

    fn fixture() -> (TestWm, calloop::EventLoop<'static, TestWm>) {
        let mut wm = TestWm::new(crate::backend::WaylandBackendData::default());
        let event_loop = calloop::EventLoop::<TestWm>::try_new().unwrap();
        install(event_loop.handle(), &mut wm.core.bar.systray_host, |wm| {
            wm.test_ctx()
        });
        wm.core.bar.systray_host.instantmenu.available = Some(true);
        (wm, event_loop)
    }

    fn open(wm: &mut TestWm, label: &str) -> TrayMenuPresentation {
        let menu = &mut wm.core.bar.systray_host.menu;
        menu.begin(4);
        menu.apply(4, Some(view(label)));
        menu.presentation().unwrap()
    }

    fn command(script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0);
        command
    }

    fn present(wm: &mut TestWm, command: Command) {
        let presentation = wm.core.bar.systray_host.menu.presentation().unwrap();
        let choices = choices(&presentation.view);
        let height = wm.core.state.config.bar_metrics().height;
        start_menu(
            &mut wm.core.bar.systray_host.instantmenu,
            command,
            presentation,
            menu_input(&choices),
            height,
        );
    }

    #[test]
    fn closed_and_unchanged_menus_have_no_repeated_presenter_work() {
        let (mut wm, _event_loop) = fixture();
        wm.with_ctx(|ctx| ctx.reconcile_bars());
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .source
                .is_none()
        );
        let generation = wm.core.bar.systray_host.instantmenu.presenter.generation;
        for _ in 0..100 {
            wm.core.bar.invalidate_content();
            wm.with_ctx(|ctx| ctx.reconcile_bars());
        }
        assert_eq!(
            generation,
            wm.core.bar.systray_host.instantmenu.presenter.generation
        );
        open(&mut wm, "Open");
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
        let generation = wm.core.bar.systray_host.instantmenu.presenter.generation;
        for _ in 0..100 {
            assert!(!reconcile(&mut wm.core));
        }
        assert_eq!(
            generation,
            wm.core.bar.systray_host.instantmenu.presenter.generation
        );
    }

    #[test]
    fn replacement_rejects_old_dismissal_and_old_selection() {
        let (mut wm, mut event_loop) = fixture();
        let old = open(&mut wm, "Old");
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
        let old_generation = wm.core.bar.systray_host.instantmenu.presenter.generation;
        wm.core.bar.systray_host.menu.apply(4, Some(view("New")));
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
        let host = &wm.core.bar.systray_host.instantmenu;
        let generation = host.presenter.generation;
        let child = host.presenter.child.as_ref().unwrap().id();
        for answer in ["", "0"] {
            wm.with_ctx(|ctx| finish(ctx, old_generation, old.clone(), answer));
            assert_eq!(
                wm.core.bar.systray_host.menu.presentation().unwrap().view,
                view("New")
            );
            assert_eq!(
                wm.core
                    .bar
                    .systray_host
                    .instantmenu
                    .presenter
                    .child
                    .as_ref()
                    .unwrap()
                    .id(),
                child
            );
        }
        assert_ne!(generation, old_generation);
        wm.core.bar.systray_host.menu.close();
        reconcile(&mut wm.core);
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .source
                .is_none()
        );
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .child
                .is_none()
        );
        event_loop.dispatch(Duration::ZERO, &mut wm).unwrap();
    }

    #[test]
    fn updates_before_reconciliation_also_reject_stale_results() {
        for answer in ["", "0"] {
            let (mut wm, _event_loop) = fixture();
            let old = open(&mut wm, "Old");
            let generation = wm.core.bar.systray_host.instantmenu.presenter.generation;
            wm.core.bar.systray_host.menu.apply(4, Some(view("New")));
            wm.with_ctx(|ctx| finish(ctx, generation, old, answer));
            assert_eq!(
                wm.core.bar.systray_host.menu.presentation().unwrap().view,
                view("New")
            );
        }
    }

    #[test]
    fn dismissal_via_output_readiness_closes_session_and_releases_source() {
        for script in ["cat >/dev/null", "cat >/dev/null; printf 'unknown\\n'"] {
            let (mut wm, mut event_loop) = fixture();
            open(&mut wm, "Open");
            present(&mut wm, command(script));
            event_loop
                .dispatch(Duration::from_secs(5), &mut wm)
                .unwrap();
            assert!(wm.core.bar.systray_host.menu.presentation().is_none());
            assert!(
                wm.core
                    .bar
                    .systray_host
                    .instantmenu
                    .presenter
                    .source
                    .is_none()
            );
            assert!(
                wm.core
                    .bar
                    .systray_host
                    .instantmenu
                    .presenter
                    .child
                    .is_none()
            );
        }
    }

    #[test]
    fn empty_dismissal_does_not_match_a_separator_and_reopen_the_menu() {
        let (mut wm, mut event_loop) = fixture();
        let menu = &mut wm.core.bar.systray_host.menu;
        menu.begin(4);
        menu.apply(
            4,
            Some(MenuView {
                entries: vec![entry("Open"), separator(), entry("Quit")],
            }),
        );
        present(&mut wm, command("cat >/dev/null"));
        event_loop
            .dispatch(Duration::from_secs(5), &mut wm)
            .unwrap();
        assert!(
            wm.core.bar.systray_host.menu.presentation().is_none(),
            "empty output is a dismissal, not a separator selection"
        );
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .source
                .is_none()
        );
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .child
                .is_none()
        );
    }

    #[test]
    fn spawn_failure_falls_back_and_backend_change_cancels_external_menu() {
        let (mut wm, _event_loop) = fixture();
        open(&mut wm, "Open");
        present(&mut wm, Command::new("/missing/instantmenu"));
        assert!(
            !wm.core
                .bar
                .systray_host
                .instantmenu
                .hosting(TrayMenuBackend::Auto)
        );
        assert!(
            wm.core.bar.systray_host.menu.presentation().is_some(),
            "native fallback retains the view"
        );
        assert!(!reconcile(&mut wm.core));
        wm.core.bar.systray_host.instantmenu.available = Some(true);
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
        wm.core.state.config.systray.menu_backend = TrayMenuBackend::StatusBar;
        wm.core.bar.invalidate(crate::bar::BarChange::Presentation);
        wm.with_ctx(|ctx| ctx.reconcile_bars());
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .source
                .is_none()
        );
        assert!(
            wm.core
                .bar
                .systray_host
                .instantmenu
                .presenter
                .child
                .is_none()
        );
        assert!(wm.core.bar.systray_host.menu.presentation().is_some());
    }

    #[test]
    fn acknowledgement_of_unchanged_view_advances_revision_and_redisplays() {
        let (mut wm, _event_loop) = fixture();
        let first = open(&mut wm, "Preferences");
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
        assert!(
            !wm.core
                .bar
                .systray_host
                .menu
                .apply(4, Some(first.view.clone()))
        );
        assert_ne!(wm.core.bar.systray_host.menu.revision(), first.revision);
        present(&mut wm, command("cat >/dev/null; exec sleep 30"));
    }

    #[test]
    fn selection_resolves_against_snapshot_and_disabled_rows_are_redisplayed() {
        let (mut wm, _event_loop) = fixture();
        let mut presentation = open(&mut wm, "Open");
        assert_eq!(
            selected_entry(&presentation.view, "0").unwrap().action,
            MenuAction::Activate(7)
        );
        presentation.view.entries[0].enabled = false;
        let generation = wm.core.bar.systray_host.instantmenu.presenter.generation;
        wm.core.bar.systray_host.menu.take_presentation_change();
        wm.with_ctx(|ctx| finish(ctx, generation, presentation, "0"));
        assert!(wm.core.bar.systray_host.menu.presentation().is_some());
        assert!(wm.core.bar.systray_host.menu.take_presentation_change());
    }
}
