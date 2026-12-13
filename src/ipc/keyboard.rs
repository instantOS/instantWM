use crate::contexts::WmCtx;
use crate::ipc_types::{KeyboardCommand, KeyboardLayoutInfo, Response};
use crate::keyboard_layout;
use crate::types::StackDirection;

pub fn handle_keyboard_command(ctx: &mut WmCtx<'_>, cmd: KeyboardCommand) -> Response {
    let core_state = &ctx.core().state;
    match cmd {
        KeyboardCommand::Status => {
            let status = core_state.interaction.keyboard_layout.status();
            Response::Message(status)
        }
        KeyboardCommand::List => {
            let state = &core_state.interaction.keyboard_layout;
            let layouts: Vec<KeyboardLayoutInfo> = state
                .layouts
                .iter()
                .enumerate()
                .map(|(i, l)| KeyboardLayoutInfo {
                    name: l.name.clone(),
                    variant: l.variant.clone(),
                    is_active: i == state.current,
                })
                .collect();
            Response::KeyboardLayoutList(layouts)
        }
        KeyboardCommand::Next | KeyboardCommand::Prev => {
            let direction = if matches!(cmd, KeyboardCommand::Next) {
                StackDirection::Next
            } else {
                StackDirection::Previous
            };
            keyboard_layout::cycle_keyboard_layout(ctx, direction);
            Response::ok()
        }
        other => edit(ctx, other, false),
    }
}
pub(super) fn edit(ctx: &mut WmCtx<'_>, cmd: KeyboardCommand, persist: bool) -> Response {
    let mut kb = ctx.core().state.interaction.keyboard_layout.clone();
    let mut select = None;
    let (field, value) = match cmd {
        KeyboardCommand::Set { layouts } => {
            select = Some(0);
            ("layouts", serde_json::json!(layouts))
        }
        KeyboardCommand::SwapEscape { enabled } => ("swapescape", serde_json::json!(enabled)),
        KeyboardCommand::Add { layout } => {
            match kb.add_layout(layout) {
                Ok(idx) => select = Some(idx),
                Err(e) => return Response::err(e),
            }
            ("layouts", serde_json::json!(kb.layouts))
        }
        KeyboardCommand::Remove { layout } => {
            let index = layout
                .strip_prefix('#')
                .and_then(|i| i.parse::<usize>().ok())
                .and_then(|i| i.checked_sub(1))
                .or_else(|| kb.find_layout_index(&layout));
            let Some(i) = index.filter(|i| *i < kb.len()) else {
                return Response::err(format!("layout '{layout}' not found"));
            };
            if let Err(e) = kb.remove_layout(i) {
                return Response::err(e);
            }
            select = Some(kb.current);
            ("layouts", serde_json::json!(kb.layouts))
        }
        _ => return Response::err("--persist requires a keyboard edit"),
    };
    let result = super::config::edit(
        ctx,
        crate::ipc_types::ConfigCommand::Set {
            key: format!("keyboard.{field}"),
            value: value.to_string(),
        },
        persist,
    );
    if matches!(result, Response::Ok)
        && let Some(index) = select
        && index != ctx.core().state.interaction.keyboard_layout.current
    {
        keyboard_layout::set_keyboard_layout(ctx, index);
    }
    result
}
