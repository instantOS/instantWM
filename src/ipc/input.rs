use crate::contexts::WmCtx;
use crate::ipc_types::{InputCommand, Response};
pub fn handle_input_command(ctx: &mut WmCtx<'_>, cmd: InputCommand, persist: bool) -> Response {
    let inputs = &ctx.core().state.config.input;
    if persist && matches!(cmd, InputCommand::List { .. } | InputCommand::Devices) {
        return Response::err("--persist requires a mouse edit");
    }
    let (id, field, value) = match cmd {
        InputCommand::List { identifier } => {
            let mut entries: Vec<(String, &crate::config::config_toml::InputConfig)> =
                match &identifier {
                    Some(id) => inputs
                        .iter()
                        .filter(|(k, _)| k.as_str() == id.as_str())
                        .map(|(k, v)| (k.clone(), v))
                        .collect(),
                    None => inputs.iter().map(|(k, v)| (k.clone(), v)).collect(),
                };

            let show_defaults = match &identifier {
                Some(id) => id == "*" && entries.is_empty(),
                None => entries.is_empty(),
            };

            let default_cfg = crate::config::config_toml::InputConfig::default();
            if show_defaults {
                entries.push(("*".to_string(), &default_cfg));
            }

            if entries.is_empty() {
                return Response::Message(format!(
                    "no input configuration found for '{}'\n\nHint: Use 'instantwmctl mouse devices' to see connected physical devices.\n      Common identifiers are 'type:pointer', 'type:touchpad', 'type:touch', or '*'.",
                    identifier.unwrap_or_default()
                ));
            }
            let info: Vec<String> = entries
                .iter()
                .map(|(id, cfg)| format!("[{}]\n{}", id, cfg))
                .collect();
            return Response::Message(info.join("\n\n"));
        }
        InputCommand::Devices => {
            let devices = ctx.get_input_devices();
            if devices.is_empty() {
                return Response::Message(
                    "no input devices detected (or not supported by backend)".to_string(),
                );
            }
            return Response::Message(devices.join("\n"));
        }
        InputCommand::PointerAccel { identifier, value } if value.is_finite() => (
            identifier,
            "pointer_accel",
            value.clamp(-1., 1.).to_string(),
        ),
        InputCommand::AccelProfile {
            identifier,
            profile,
        } => (
            identifier,
            "accel_profile",
            serde_json::json!(profile).to_string(),
        ),
        InputCommand::Tap { identifier, state } => {
            (identifier, "tap", serde_json::json!(state).to_string())
        }
        InputCommand::NaturalScroll { identifier, state } => (
            identifier,
            "natural_scroll",
            serde_json::json!(state).to_string(),
        ),
        InputCommand::LeftHanded { identifier, state } => (
            identifier,
            "left_handed",
            serde_json::json!(state).to_string(),
        ),
        InputCommand::ScrollFactor { identifier, value } if value.is_finite() => {
            (identifier, "scroll_factor", value.to_string())
        }
        _ => return Response::err("expected a finite number"),
    };
    let key = format!("input.{}.{field}", id.as_deref().unwrap_or("*"));
    super::config::edit(
        ctx,
        crate::ipc_types::ConfigCommand::Set { key, value },
        persist,
    )
}
