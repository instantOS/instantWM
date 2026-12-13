use clap::{Parser, Subcommand};
use instantwm::actions::NamedAction;
use instantwm::ipc_types::{
    ColorTheme, ConfigCommand, InputCommand, IpcCommand, KeyboardCommand, MonitorCommand,
    PendingTmpRuleCmd, ScratchpadCommand, TagCommand, TestCommand, WindowCommand,
};
use instantwm::layouts::LayoutCommand;
use instantwm::types::MonitorDirection;

#[derive(Debug, Clone, Subcommand)]
pub enum KeyboardAction {
    /// List installed XKB layouts on this host without contacting the compositor.
    Available,
    #[command(flatten)]
    Remote(KeyboardCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum LayoutAction {
    /// Choose a remembered layout or reset the arrangement using instantMENU.
    Menu,
    /// Reset the active layout to its preset geometry.
    Reset,
    /// List every layout, marking the selected monitor's active one.
    List,
    /// Show the selected monitor's full layout state.
    Status,
    /// Activate a layout (repeat to reset it to stock geometry).
    Set {
        #[arg(value_parser = parse_layout)]
        layout: LayoutCommand,
    },
    /// Step to the next layout in the cycle.
    Next,
    /// Step to the previous layout in the cycle.
    Prev,
}

fn parse_layout(name: &str) -> Result<LayoutCommand, String> {
    LayoutCommand::from_name(name).ok_or_else(|| format!("invalid layout '{name}'"))
}

#[derive(Debug, Clone, Subcommand)]
pub enum TestAction {
    #[command(flatten)]
    Remote(TestCommand),
    /// Interpolate a pointer path. Points use the form X,Y.
    PointerPath {
        #[arg(required = true, num_args = 2..)]
        points: Vec<String>,
        #[arg(long, default_value_t = 1000)]
        duration_ms: u64,
        #[arg(long, default_value_t = 30)]
        hz: u32,
        /// Treat coordinates as 0..1 fractions of the focused monitor.
        #[arg(long)]
        normalized: bool,
    },
    /// Wait until at least COUNT windows are mapped.
    WaitWindows {
        count: usize,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long, default_value_t = 25)]
        poll_ms: u64,
        /// Require exactly COUNT rather than at least COUNT.
        #[arg(long)]
        exact: bool,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum TagAction {
    /// View a tag by number.
    View { number: u32 },
    #[command(flatten)]
    Remote(TagCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum ModeAction {
    /// List available window modes.
    List,
    /// Set the current window mode.
    Set { name: String },
    /// Toggle a window mode.
    Toggle { name: String },
}

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigAction {
    /// Print a commented-out default config to stdout
    Default,
    #[command(flatten)]
    Remote(ConfigCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum CommandKind {
    /// Run a named compositor action, or list available actions.
    Action {
        #[arg(required_unless_present = "list")]
        name: Option<String>,
        args: Vec<String>,
        #[arg(long, short = 'l')]
        list: bool,
    },
    /// Show compositor status and last configuration load errors.
    Status,
    /// Reload the compositor configuration.
    Reload,
    /// List, switch, and configure monitors.
    Monitor {
        #[command(subcommand)]
        action: MonitorCommand,
    },
    /// Inspect, resize, or close windows.
    Window {
        #[command(subcommand)]
        action: WindowCommand,
    },
    /// View, list, and name tags.
    Tag {
        #[command(subcommand)]
        action: TagAction,
    },
    /// Launch a command through the compositor.
    Spawn {
        #[arg(required = true)]
        command: Vec<String>,
    },
    /// Warp the pointer to the focused window.
    WarpFocus,
    /// Move the focused client to another monitor without following.
    SendMon {
        #[arg(default_value = "next")]
        direction: MonitorDirection,
    },
    /// Follow focus to a neighboring monitor.
    FollowMon {
        #[arg(default_value = "next")]
        direction: MonitorDirection,
    },
    /// Query or set the window layout.
    Layout {
        #[command(subcommand)]
        action: LayoutAction,
    },
    /// Get or set the colour theme. With no argument, prints the current theme.
    Theme {
        #[arg(conflicts_with = "list")]
        name: Option<ColorTheme>,
        /// List the built-in themes.
        #[arg(long, short = 'l')]
        list: bool,
    },
    /// Set the border width for windows.
    Border { width: Option<u32> },
    /// Add, list, or cancel runtime-added one-shot window rules.
    ///
    /// Pending tmp rules apply to the next matching window's initial rule
    /// application and are then consumed. Each entry has a TTL (default
    /// 30 seconds) and is dropped if the deadline passes first.
    PendingTmpRule {
        #[command(subcommand)]
        action: PendingTmpRuleCmd,
    },
    /// Manage keyboard layouts and input settings.
    Keyboard {
        #[command(subcommand)]
        action: KeyboardAction,
    },
    /// Manage scratchpad windows.
    Scratchpad {
        #[command(subcommand)]
        action: ScratchpadCommand,
    },
    /// Manage pointer and input-device settings.
    #[command(alias = "input")]
    Mouse {
        #[command(subcommand)]
        action: InputCommand,
    },
    /// Manage named window modes.
    Mode {
        #[command(subcommand)]
        action: ModeAction,
    },
    /// Set the status-bar text ("-" reads lines from stdin).
    UpdateStatus { text: String },
    /// Set the wallpaper image path.
    Wallpaper { path: String },
    /// Read or update runtime configuration values.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Unstable profiling/test API. Requires INSTANTWM_TEST=1 on the compositor.
    Test {
        #[command(subcommand)]
        action: TestAction,
    },
    /// List active keybindings (global, desktop, and per-mode).
    Keybinds,
    /// Exit the compositor.
    Quit,
}

#[derive(Debug, Parser)]
pub struct Cli {
    /// Save a config, keyboard, mouse or monitor edit in instantwm/config.toml.
    #[arg(long, global = true)]
    pub persist: bool,
    #[arg(long)]
    pub ignore_version_mismatches: bool,
    #[arg(long, short = 'j')]
    pub json: bool,
    #[command(subcommand)]
    pub command: CommandKind,
}

fn run(action: NamedAction) -> IpcCommand {
    IpcCommand::RunAction {
        name: action.name().to_string(),
        args: action.args(),
    }
}

impl CommandKind {
    /// The IPC request for this command, or the command itself when the
    /// client handles it alone (host keyboard layouts, action/config listings,
    /// test paths and waits).
    pub fn into_ipc(self) -> Result<IpcCommand, Box<Self>> {
        Ok(match self {
            Self::Action { list: true, .. }
            | Self::Keyboard {
                action: KeyboardAction::Available,
            }
            | Self::Config {
                action: ConfigAction::Default,
            }
            | Self::Test {
                action: TestAction::PointerPath { .. } | TestAction::WaitWindows { .. },
            } => return Err(Box::new(self)),
            Self::Action { name, args, .. } => IpcCommand::RunAction {
                name: name.expect("clap requires a name without --list"),
                args,
            },
            Self::Status => IpcCommand::Status,
            Self::Reload => IpcCommand::Reload,
            Self::Monitor { action } => IpcCommand::Monitor(action),
            Self::Window { action } => IpcCommand::Window(action),
            Self::Tag {
                action: TagAction::View { number },
            } => run(NamedAction::ViewTag(number)),
            Self::Tag {
                action: TagAction::Remote(command),
            } => IpcCommand::Tag(command),
            Self::Spawn { command } => run(NamedAction::Spawn(command)),
            Self::WarpFocus => run(NamedAction::WarpFocus),
            Self::SendMon { direction } => run(NamedAction::SendMon(direction)),
            Self::FollowMon { direction } => run(NamedAction::FollowMon(direction)),
            Self::Layout { action } => match action {
                LayoutAction::Menu => run(NamedAction::LayoutMenu),
                LayoutAction::Reset => run(NamedAction::ResetLayout),
                LayoutAction::List => IpcCommand::LayoutList,
                LayoutAction::Status => IpcCommand::LayoutStatus,
                LayoutAction::Set { layout } => run(NamedAction::SetLayout(layout)),
                LayoutAction::Next => run(NamedAction::CycleLayoutNext),
                LayoutAction::Prev => run(NamedAction::CycleLayoutPrev),
            },
            Self::Theme { list: true, .. } => IpcCommand::ListThemes,
            Self::Theme {
                name: Some(theme), ..
            } => IpcCommand::SetTheme(theme),
            Self::Theme { name: None, .. } => IpcCommand::GetTheme,
            Self::Border { width } => run(NamedAction::SetBorder(width)),
            Self::PendingTmpRule { action } => IpcCommand::PendingTmpRule(action),
            Self::Keyboard {
                action: KeyboardAction::Remote(command),
            } => IpcCommand::Keyboard(command),
            Self::Scratchpad { action } => IpcCommand::Scratchpad(action),
            Self::Mouse { action } => IpcCommand::Input(action),
            Self::Mode { action } => match action {
                ModeAction::List => IpcCommand::ListModes,
                ModeAction::Set { name } => run(NamedAction::SetMode(name)),
                ModeAction::Toggle { name } => run(NamedAction::ModeToggle(name)),
            },
            Self::Wallpaper { path } => IpcCommand::Wallpaper(path),
            Self::UpdateStatus { text } => IpcCommand::UpdateStatus(text),
            Self::Config {
                action: ConfigAction::Remote(command),
            } => IpcCommand::Config(command),
            Self::Test {
                action: TestAction::Remote(command),
            } => IpcCommand::Test(command),
            Self::Keybinds => IpcCommand::ListKeybinds,
            Self::Quit => run(NamedAction::Quit),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use instantwm::ipc_types::WindowCommand;
    use instantwm::types::WindowId;

    #[test]
    fn layout_menu_commands_use_the_same_named_action() {
        for args in [
            ["instantwmctl", "layout", "menu"],
            ["instantwmctl", "action", "layout_menu"],
        ] {
            let command = Cli::try_parse_from(args)
                .unwrap()
                .command
                .into_ipc()
                .unwrap();
            assert!(matches!(command, IpcCommand::RunAction { name, args }
                if name == "layout_menu" && args.is_empty()));
        }
    }

    #[test]
    fn window_cli_parses_typed_ids_without_changing_numeric_syntax() {
        let cli = Cli::try_parse_from(["instantwmctl", "window", "info", "4294967295"]).unwrap();
        assert!(matches!(
            cli.command.into_ipc().unwrap(),
            IpcCommand::Window(WindowCommand::Info {
                window_id: Some(WindowId(u32::MAX))
            })
        ));
        for id in ["-1", "4294967296", "invalid"] {
            assert!(Cli::try_parse_from(["instantwmctl", "window", "info", id]).is_err());
        }
    }
}
