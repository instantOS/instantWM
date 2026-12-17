//! Tablet pad button bindings.
//!
//! Graphics tablets with pad buttons (Wacom ExpressKeys and similar) emit
//! `TabletPadButton` events from the libinput backend. Each button can run
//! the same actions as a keybind:
//!
//! ```toml
//! [[tablet_buttons]]
//! button = 0
//! device = "Wacom Intuos Pro"   # optional: libinput device name or sysname
//! action = "toggle_overview"
//! ```
//!
//! `device` matches either the libinput device name or its sysname
//! (`event12`). Without it, the binding applies to every tablet pad. A
//! device-specific binding takes priority over a generic one for the same
//! button.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::actions::KeyAction;
use crate::config::keybind_config::{ActionSpec, compile_action};

/// A `[[tablet_buttons]]` entry as written by the user.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TabletButtonSpec {
    /// Zero-based libinput pad button number.
    pub button: u32,
    /// Optional libinput device name or sysname to restrict this binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub action: ActionSpec,
}

/// A validated, executable tablet pad button binding.
#[derive(Debug, Clone)]
pub struct TabletButton {
    pub button: u32,
    pub device: Option<String>,
    pub action: KeyAction,
}

/// Validate and compile `[[tablet_buttons]]` entries.
pub fn resolve_tablet_buttons(specs: Vec<TabletButtonSpec>) -> Result<Vec<TabletButton>, String> {
    let mut seen = HashSet::new();
    specs
        .into_iter()
        .enumerate()
        .map(|(index, spec)| {
            let context = |error: String| {
                format!("tablet_buttons[{index}] (button {}): {error}", spec.button)
            };
            if let Some(device) = spec.device.as_deref()
                && device.trim().is_empty()
            {
                return Err(context("'device' must not be empty".to_string()));
            }
            if !seen.insert((spec.device.clone(), spec.button)) {
                return Err(context(
                    "duplicate binding for this button and device".to_string(),
                ));
            }
            let action = compile_action(&spec.action).map_err(context)?;
            Ok(TabletButton {
                button: spec.button,
                device: spec.device,
                action,
            })
        })
        .collect()
}

/// Find the binding for a pad button, preferring a device-specific match.
pub fn find_tablet_button<'a>(
    bindings: &'a [TabletButton],
    sysname: &str,
    name: &str,
    button: u32,
) -> Option<&'a TabletButton> {
    let matches_device = |binding: &TabletButton| match binding.device.as_deref() {
        Some(device) => device == sysname || device == name,
        None => false,
    };
    bindings
        .iter()
        .find(|binding| binding.button == button && matches_device(binding))
        .or_else(|| {
            bindings
                .iter()
                .find(|binding| binding.button == button && binding.device.is_none())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::config_toml::UserConfig;

    fn parse(source: &str) -> Result<Vec<TabletButton>, String> {
        let user: UserConfig = toml::from_str(source).map_err(|error| error.to_string())?;
        resolve_tablet_buttons(user.tablet_buttons)
    }

    #[test]
    fn tablet_buttons_accept_keybind_actions_and_device_selectors() {
        let bindings = parse(
            r#"
            [[tablet_buttons]]
            button = 0
            action = "toggle_overview"

            [[tablet_buttons]]
            button = 0
            device = "Wacom Intuos Pro"
            action = "toggle_bar"

            [[tablet_buttons]]
            button = 1
            device = "event7"
            action = ["spawn", "notify-send", "hi"]
            "#,
        )
        .unwrap();

        assert_eq!(bindings.len(), 3);

        // Device name wins over the generic binding for the same button.
        let by_name = find_tablet_button(&bindings, "event5", "Wacom Intuos Pro", 0).unwrap();
        assert_eq!(by_name.device.as_deref(), Some("Wacom Intuos Pro"));

        // Sysname matches too.
        let by_sysname = find_tablet_button(&bindings, "event7", "Other", 1).unwrap();
        assert_eq!(by_sysname.device.as_deref(), Some("event7"));

        // A different device falls back to the generic binding.
        let generic = find_tablet_button(&bindings, "event9", "Other", 0).unwrap();
        assert!(generic.device.is_none());

        // A different device with only a device-specific binding does not match.
        assert!(find_tablet_button(&bindings, "event9", "Other", 1).is_none());
    }

    #[test]
    fn invalid_tablet_buttons_are_errors() {
        for source in [
            // unknown field
            "[[tablet_buttons]]\nbutton = 0\naction = \"toggle_bar\"\ndevices = \"pad\"",
            // missing required fields
            "[[tablet_buttons]]\naction = \"toggle_bar\"",
            "[[tablet_buttons]]\nbutton = 0",
            // negative button number
            "[[tablet_buttons]]\nbutton = -1\naction = \"toggle_bar\"",
            // unknown action
            "[[tablet_buttons]]\nbutton = 0\naction = \"does_not_exist\"",
            // not executable
            "[[tablet_buttons]]\nbutton = 0\naction = \"none\"",
            // missing required action argument
            "[[tablet_buttons]]\nbutton = 0\naction = [\"spawn\"]",
            // empty device selector
            "[[tablet_buttons]]\nbutton = 0\ndevice = \"   \"\naction = \"toggle_bar\"",
            // duplicate generic binding
            "[[tablet_buttons]]\nbutton = 0\naction = \"toggle_bar\"\n\n[[tablet_buttons]]\nbutton = 0\naction = \"toggle_overview\"",
            // duplicate device-specific binding
            "[[tablet_buttons]]\nbutton = 0\ndevice = \"pad\"\naction = \"toggle_bar\"\n\n[[tablet_buttons]]\nbutton = 0\ndevice = \"pad\"\naction = \"toggle_overview\"",
        ] {
            assert!(parse(source).is_err(), "should reject: {source}");
        }
    }
}
