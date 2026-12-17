//! X11 client property management.
//!
//! This module owns the X11-specific property reads and writes that describe a
//! managed client's state on the X server.

use crate::backend::x11::X11BackendRef;
use crate::backend::x11::X11RuntimeConfig;
use crate::backend::x11::constants::{
    BROKEN, MWM_HINTS_DECORATIONS, MWM_HINTS_DECORATIONS_FIELD, MWM_HINTS_FLAGS_FIELD,
};
use crate::client::rules::WindowProperties;
use crate::client::set_fullscreen;
use crate::contexts::{WmCtx, WmCtxX11};
use crate::geometry::MoveResizeOptions;
use crate::types::{Client, Monitor, MonitorId, Rect, TagMask, WindowId};
use x11rb::connection::Connection;
use x11rb::properties::WmHints;
use x11rb::protocol::xproto::ConnectionExt;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

pub fn set_client_state(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
    state: i32,
) {
    let x11_win: Window = win.into();
    let data: [u32; 2] = [state as u32, 0u32];
    let _ = x11.conn.change_property32(
        PropMode::REPLACE,
        x11_win,
        x11_runtime.wmatom.state,
        x11_runtime.wmatom.state,
        &data,
    );
}

/// Mirror a client's tags, owning monitor, and desktop into its X11
/// properties. Resolves the client once; callers that already hold the
/// resolved data publish through [`write_client_tag_props`].
pub fn set_client_tag_prop(
    state: &crate::core_state::CoreState,
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
) {
    let Some(view) = state.model.client_view(win) else {
        return;
    };
    let desktop = ewmh_desktop(state, view.monitor, view.client);
    write_client_tag_props(
        x11,
        x11_runtime,
        win,
        view.client.tags,
        view.monitor.num as u32,
        desktop,
    );
}

/// Publish `_NET_CLIENT_INFO` (tag mask plus monitor number) and a
/// caller-computed `_NET_WM_DESKTOP` for `win`.
///
/// Callers that have not resolved the client yet use [`set_client_tag_prop`],
/// which performs the resolve and the desktop computation in one scan; this
/// entry exists for callers that already hold the resolved data.
pub fn write_client_tag_props(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
    tags: TagMask,
    monitor_num: u32,
    desktop: u32,
) {
    write_client_info(x11, x11_runtime, win, tags, monitor_num);
    set_wm_desktop_prop(x11, x11_runtime, win, desktop);
    let _ = x11.conn.flush();
}

fn write_client_info(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
    tags: TagMask,
    monitor_num: u32,
) {
    let x11_win: Window = win.into();
    // `_NET_CLIENT_INFO` is a pair of CARDINAL values. The reader (and external
    // tools) expect format 32, so encode both fields in that representation.
    let _ = x11.conn.change_property32(
        PropMode::REPLACE,
        x11_win,
        x11_runtime.netatom.client_info,
        AtomEnum::CARDINAL,
        &[tags.bits(), monitor_num],
    );
}

/// EWMH desktop index of `client`'s first tag on `monitor`, or `u32::MAX` for
/// clients that are present on every desktop.
pub(crate) fn ewmh_desktop(
    state: &crate::core_state::CoreState,
    monitor: &Monitor,
    client: &Client,
) -> u32 {
    if client.is_sticky || client.is_scratchpad() {
        return u32::MAX;
    }
    let tag = client.tags.first_tag().unwrap_or(1);
    desktop_for_monitor_tag(state, monitor.id(), tag).unwrap_or(0)
}

pub fn desktop_count(state: &crate::core_state::CoreState) -> u32 {
    let monitors = state.model.monitors.len().max(1);
    let tags = state.model.tags.count().max(1);
    monitors.saturating_mul(tags) as u32
}

pub fn desktop_for_monitor_tag(
    state: &crate::core_state::CoreState,
    monitor_id: MonitorId,
    tag_index: usize,
) -> Option<u32> {
    let tag_count = state.model.tags.count().max(1);
    if tag_index == 0 || tag_index > tag_count {
        return None;
    }
    let position = state.model.monitors.position_of(monitor_id)?;

    Some((position * tag_count + (tag_index - 1)) as u32)
}

pub fn monitor_tag_for_desktop(
    model: &crate::model::WmModel,
    desktop: u32,
) -> Option<(MonitorId, usize)> {
    let tag_count = model.tags.count().max(1);
    let desktop = desktop as usize;
    let monitor_id = model.monitors.id_at_position(desktop / tag_count)?;
    let tag_index = desktop % tag_count + 1;

    if tag_index == 0 || tag_index > tag_count {
        return None;
    }

    Some((monitor_id, tag_index))
}

pub fn update_ewmh_desktop_props(
    state: &crate::core_state::CoreState,
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
) {
    publish_desktop_props(state, x11, x11_runtime, false);
}

pub(crate) fn update_desktop_topology(
    state: &crate::core_state::CoreState,
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
) {
    // Startup can apply monitor policy before the X11 atoms are initialized.
    if x11_runtime.netatom.client_info != 0 {
        publish_desktop_props(state, x11, x11_runtime, true);
    }
}

fn publish_desktop_props(
    state: &crate::core_state::CoreState,
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    topology_changed: bool,
) {
    let conn = x11.conn;
    let netatom = x11_runtime.netatom;
    let count = desktop_count(state);
    let current = current_desktop(state).unwrap_or(0);
    let names = desktop_names(state);
    let viewport = vec![0u32; count as usize * 2];
    let geometry = [
        state.derived.display.width.max(1) as u32,
        state.derived.display.height.max(1) as u32,
    ];
    let workarea = desktop_workarea(state);
    let utf8_atom = x11_runtime.xatom.utf8_string;

    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.number_of_desktops,
        AtomEnum::CARDINAL,
        &[count],
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.current_desktop,
        AtomEnum::CARDINAL,
        &[current],
    );
    let _ = conn.change_property8(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.desktop_names,
        utf8_atom,
        &names,
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.desktop_viewport,
        AtomEnum::CARDINAL,
        &viewport,
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.desktop_geometry,
        AtomEnum::CARDINAL,
        &geometry,
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        netatom.workarea,
        AtomEnum::CARDINAL,
        &workarea,
    );

    // EWMH mirrors the tag of every managed client; the monitor is already
    // known from the iteration, so no client needs to be resolved again.
    for monitor in state.model.monitors_iter_all() {
        for client in monitor.clients().values() {
            let desktop = ewmh_desktop(state, monitor, client);
            if topology_changed {
                write_client_info(
                    x11,
                    x11_runtime,
                    client.win,
                    client.tags,
                    monitor.num as u32,
                );
            }
            set_wm_desktop_prop(x11, x11_runtime, client.win, desktop);
        }
    }

    let _ = conn.flush();
}

fn current_desktop(state: &crate::core_state::CoreState) -> Option<u32> {
    let mon = state.model.expect_selected_monitor();
    let tag = mon.selected_tags().first_tag().unwrap_or(1);
    desktop_for_monitor_tag(state, mon.id(), tag)
}

fn desktop_names(state: &crate::core_state::CoreState) -> Vec<u8> {
    let mut names = Vec::new();

    for (pos, (_monitor_id, monitor)) in state.model.monitors_iter().enumerate() {
        for tag_index in 1..=state.model.tags.count().max(1) {
            let tag_name = monitor
                .tags
                .get(tag_index - 1)
                .map(|tag| tag.name.as_str())
                .unwrap_or("");
            let name = if state.model.monitors.len() > 1 {
                format!("{}:{}", pos + 1, tag_name)
            } else {
                tag_name.to_string()
            };
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
    }

    names
}

fn desktop_workarea(state: &crate::core_state::CoreState) -> Vec<u32> {
    let tag_count = state.model.tags.count().max(1);
    let mut workarea = Vec::with_capacity(state.model.monitors.len().max(1) * tag_count * 4);

    for (_monitor_id, monitor) in state.model.monitors_iter() {
        for _tag_index in 1..=tag_count {
            workarea.extend_from_slice(&[
                monitor.work_rect().x.max(0) as u32,
                monitor.work_rect().y.max(0) as u32,
                monitor.work_rect().w.max(1) as u32,
                monitor.work_rect().h.max(1) as u32,
            ]);
        }
    }

    if workarea.is_empty() {
        workarea.extend_from_slice(&[
            0,
            0,
            state.derived.display.width.max(1) as u32,
            state.derived.display.height.max(1) as u32,
        ]);
    }

    workarea
}

fn set_wm_desktop_prop(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
    desktop: u32,
) {
    let x11_win: Window = win.into();
    let _ = x11.conn.change_property32(
        PropMode::REPLACE,
        x11_win,
        x11_runtime.netatom.wm_desktop,
        AtomEnum::CARDINAL,
        &[desktop],
    );
}

pub fn update_client_list(
    state: &crate::core_state::CoreState,
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
) {
    // `_NET_CLIENT_LIST` is published in each monitor's focus order, which is the
    // order its stack preserves; the owning map itself is unordered.
    let windows: Vec<Window> = state
        .model
        .monitors_iter_all()
        .flat_map(|mon| mon.iter_clients().map(|(win, _client)| Window::from(win)))
        .collect();
    let conn = x11.conn;
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_runtime.root,
        x11_runtime.netatom.client_list,
        AtomEnum::WINDOW,
        &windows,
    );
    let _ = conn.flush();
}

pub fn window_properties(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
) -> WindowProperties {
    read_window_properties(x11, x11_runtime, win, false).0
}

pub(crate) fn initial_window_properties(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
) -> (WindowProperties, crate::backend::x11::X11ClientProtocols) {
    read_window_properties(x11, x11_runtime, win, true)
}

fn read_window_properties(
    x11: &X11BackendRef,
    x11_runtime: &X11RuntimeConfig,
    win: WindowId,
    include_protocols: bool,
) -> (WindowProperties, crate::backend::x11::X11ClientProtocols) {
    let conn = x11.conn;
    let x11_win: Window = win.into();
    // These properties are an atomic-enough snapshot for rule matching. Queue
    // all reads first so the common refresh path costs one round trip.
    let class_cookie = conn.get_property(
        false,
        x11_win,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        0,
        1024,
    );
    let net_title_cookie = conn.get_property(
        false,
        x11_win,
        x11_runtime.netatom.wm_name,
        AtomEnum::ANY,
        0,
        1024,
    );
    let legacy_title_cookie =
        conn.get_property(false, x11_win, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 1024);
    let protocols_cookie = include_protocols.then(|| {
        conn.get_property(
            false,
            x11_win,
            x11_runtime.wmatom.protocols,
            AtomEnum::ATOM,
            0,
            1024,
        )
    });
    let (class_bytes, instance_bytes) = class_cookie
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(parse_wm_class)
        .unwrap_or_else(broken_wm_class);
    let title = net_title_cookie
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .and_then(parse_string_property)
        .or_else(|| {
            legacy_title_cookie
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .and_then(parse_string_property)
        })
        .unwrap_or_else(|| BROKEN.to_string());

    let protocols = protocols_cookie
        .and_then(Result::ok)
        .and_then(|cookie| cookie.reply().ok())
        .map(parse_atom_property)
        .map(crate::backend::x11::X11ClientProtocols::Known)
        .unwrap_or_default();

    (
        WindowProperties {
            class: String::from_utf8_lossy(&class_bytes).into_owned(),
            instance: String::from_utf8_lossy(&instance_bytes).into_owned(),
            title,
            size_hints: None,
        },
        protocols,
    )
}

pub fn update_window_type(ctx_x11: &mut WmCtxX11<'_>, win: WindowId) {
    let conn = ctx_x11.x11.conn;
    let x11_win: Window = win.into();
    let [state, wtype] = get_atom_props(
        conn,
        x11_win,
        [
            ctx_x11.x11_runtime.netatom.wm_state,
            ctx_x11.x11_runtime.netatom.wm_window_type,
        ],
    );

    let atom_fullscreen = ctx_x11.x11_runtime.netatom.wm_fullscreen;
    let atom_dialog = ctx_x11.x11_runtime.netatom.wm_window_type_dialog;

    if let Some(client) = ctx_x11.core.state.model.client_mut(win) {
        client.is_modal = state.contains(&ctx_x11.x11_runtime.netatom.wm_modal);
    }

    if state.contains(&atom_fullscreen) {
        set_fullscreen(&mut WmCtx::X11(ctx_x11.reborrow()), win, true);
    }
    if state.contains(&ctx_x11.x11_runtime.netatom.wm_maximized_vert)
        || state.contains(&ctx_x11.x11_runtime.netatom.wm_maximized_horz)
    {
        crate::client::fullscreen::apply_client_maximize_intent(
            &mut WmCtx::X11(ctx_x11.reborrow()),
            win,
            true,
        );
    }

    if wtype.contains(&atom_dialog)
        && let Some(client) = ctx_x11.core.state.model.client_mut(win)
    {
        client.set_placement(
            if crate::backend::x11::policy::should_float_for_x11_type(Some(
                smithay::xwayland::xwm::WmWindowType::Dialog,
            )) {
                crate::types::ClientPlacement::Floating
            } else {
                crate::types::ClientPlacement::Tiling
            },
        );
    }
}

pub fn update_wm_hints(ctx: &mut WmCtxX11<'_>, win: WindowId) {
    let hints = match WmHints::get(ctx.x11.conn, win.into()) {
        Ok(cookie) => cookie.reply_unchecked().unwrap_or_default(),
        Err(_) => None,
    };

    if let Some(client) = ctx.core.state.model.client_mut(win) {
        crate::backend::x11::policy::apply_wm_hints_to_client(client, hints);
    }
}

pub fn update_motif_hints(ctx: &mut WmCtxX11<'_>, win: WindowId) {
    if !ctx.core.state.config.window.decor_hints {
        return;
    }

    let motif_atom = ctx.x11_runtime.motifatom;
    let border_px = ctx.core.state.config.window.border_width_px;
    let conn = ctx.x11.conn;
    let x11_win: Window = win.into();

    let Some(motif) = conn
        .get_property(false, x11_win, motif_atom, motif_atom, 0, 5)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(parse_atom_property)
    else {
        return;
    };
    if motif.len() <= MWM_HINTS_DECORATIONS_FIELD
        || (motif[MWM_HINTS_FLAGS_FIELD] & MWM_HINTS_DECORATIONS) == 0
    {
        return;
    }

    let decorations = motif[MWM_HINTS_DECORATIONS_FIELD];
    let new_bw = if super::policy::motif_decorations_include_frame(decorations) {
        border_px
    } else {
        0
    };

    // One resolve samples the pre-change outer size (it still includes the old
    // border) and applies the new border width; the resize below must not run
    // before that sample.
    let (c_w, c_h, c_x, c_y) = {
        let Some(client) = ctx.core.state.model.client_mut(win) else {
            return;
        };
        let outer = (
            client.total_width(),
            client.total_height(),
            client.geo.x,
            client.geo.y,
        );
        client.border_width = new_bw;
        client.old_border_width = new_bw;
        outer
    };

    let mut tmp_ctx = ctx.wm_ctx();
    tmp_ctx.move_resize(
        win,
        Rect {
            x: c_x,
            y: c_y,
            w: c_w - 2 * new_bw,
            h: c_h - 2 * new_bw,
        },
        MoveResizeOptions::hinted_immediate(false),
    );
}

/// Read ATOM-list properties of `win`, all requested before any reply is
/// awaited.
pub fn get_atom_props<const N: usize>(
    conn: &x11rb::rust_connection::RustConnection,
    win: Window,
    properties: [u32; N],
) -> [Vec<u32>; N] {
    properties
        .map(|property| conn.get_property(false, win, property, AtomEnum::ATOM, 0, u32::MAX))
        .map(|cookie| {
            cookie
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(parse_atom_property)
                .unwrap_or_default()
        })
}

pub(crate) fn parse_atom_property(reply: GetPropertyReply) -> Vec<u32> {
    reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default()
}

pub(crate) fn read_modal_hint(
    x11: &X11BackendRef<'_>,
    runtime: &X11RuntimeConfig,
    win: WindowId,
) -> bool {
    let [state] = get_atom_props(x11.conn, win.into(), [runtime.netatom.wm_state]);
    state.contains(&runtime.netatom.wm_modal)
}

/// Add or remove atoms from the window's `_NET_WM_STATE` list.
pub(super) fn update_wm_state_atoms(
    x11: &X11BackendRef<'_>,
    runtime: &X11RuntimeConfig,
    win: WindowId,
    atoms: &[Atom],
    present: bool,
) {
    let x11_win: Window = win.into();
    let wm_state = runtime.netatom.wm_state;
    let [mut state] = get_atom_props(x11.conn, x11_win, [wm_state]);
    if present {
        for &atom in atoms {
            if !state.contains(&atom) {
                state.push(atom);
            }
        }
    } else {
        state.retain(|atom| !atoms.contains(atom));
    }
    write_net_wm_state_atoms(x11.conn, x11_win, wm_state, &state);
}

pub fn write_net_wm_state_atoms(
    conn: &x11rb::rust_connection::RustConnection,
    x11_win: Window,
    wm_state_atom: u32,
    atoms: &[u32],
) {
    let _ = conn.change_property32(
        PropMode::REPLACE,
        x11_win,
        wm_state_atom,
        AtomEnum::ATOM,
        atoms,
    );
}

pub(crate) fn parse_string_property(reply: GetPropertyReply) -> Option<String> {
    if reply.format != 8 || reply.value.is_empty() {
        return None;
    }
    let len = reply
        .value
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(reply.value.len());
    Some(String::from_utf8_lossy(&reply.value[..len]).into_owned())
        .filter(|title| !title.is_empty())
}

fn broken_wm_class() -> (Vec<u8>, Vec<u8>) {
    let broken = || BROKEN.as_bytes().to_vec();
    (broken(), broken())
}

fn parse_wm_class(reply: GetPropertyReply) -> (Vec<u8>, Vec<u8>) {
    let broken = || BROKEN.as_bytes().to_vec();
    let data: Vec<u8> = reply.value8().map(|v| v.collect()).unwrap_or_default();
    let parts: Vec<&[u8]> = data.split(|&b| b == 0).filter(|s| !s.is_empty()).collect();

    let instance = parts.first().map(|s| s.to_vec()).unwrap_or_else(broken);
    let class = parts.get(1).map(|s| s.to_vec()).unwrap_or_else(broken);

    (class, instance)
}
