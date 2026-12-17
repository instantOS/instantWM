//! Translation of queued Wayland protocol and input commands into WM operations.

use crate::backend::wayland::compositor::WaylandState;
use crate::contexts::WmCtx;
use smithay::wayland::seat::WaylandFocus;

pub(crate) fn drain_command_queue(state: &mut WaylandState) {
    use crate::backend::wayland::commands::WmCommand;
    use crate::backend::wayland::input::pointer::axis::{PointerAxisInput, handle_pointer_axis};
    use crate::backend::wayland::input::pointer::button::{
        PointerButtonInput, handle_pointer_button,
    };

    let commands = std::mem::take(&mut *state.native.command_queue.borrow_mut());
    let mut commands = commands.into_iter().peekable();
    let mut pointer_hit_cache = None;

    // Borrow shared policy per command, then release it before native follow-up.
    // A batch-wide context would hide the boundary needed for root callbacks.
    while let Some(command) = commands.next() {
        let next_is_pointer_motion = matches!(commands.peek(), Some(WmCommand::PointerMotion(_)));
        if !matches!(&command, WmCommand::PointerMotion(_)) {
            pointer_hit_cache = None;
        }
        match command {
            WmCommand::FocusWindow(win) => {
                handle_focus_window(&mut state.ctx(), Some(win));
            }
            WmCommand::RaiseWindow(win) => handle_raise_window(&mut state.ctx(), win),
            WmCommand::MapWindow(params) => handle_map_window(state, params),
            WmCommand::UnmapWindow(_) => {}
            WmCommand::UnmanageWindow(win) => handle_unmanage_window(&mut state.ctx(), win),
            WmCommand::ActivateWindow(win) => {
                handle_activate_window(&mut state.ctx(), win);
            }
            WmCommand::ActivateForeignToplevel(win) => {
                handle_foreign_toplevel_activation(&mut state.ctx(), win);
            }
            WmCommand::PointerMotion(motion) => {
                if let (Some(pointer), Some(keyboard)) = (
                    state.native.seat.get_pointer(),
                    state.native.seat.get_keyboard(),
                ) {
                    let update_active_drag = should_update_active_drag(
                        state
                            .wm
                            .core
                            .state
                            .interaction
                            .pointer
                            .active_interaction()
                            .is_some(),
                        next_is_pointer_motion,
                    );
                    pointer_hit_cache = Some(
                        crate::backend::wayland::input::pointer::motion::process_pointer_motion_command_cached(state,
                            &pointer,
                            &keyboard,
                            motion,
                            pointer_hit_cache.take(),
                            update_active_drag,
                        ),
                    );
                }
            }
            WmCommand::PointerButton(event) => {
                if let (Some(pointer), Some(keyboard)) = (
                    state.native.seat.get_pointer(),
                    state.native.seat.get_keyboard(),
                ) {
                    let loc = state.native.runtime.pointer_location;
                    handle_pointer_button(
                        state,
                        &pointer,
                        &keyboard,
                        PointerButtonInput {
                            event,
                            location: loc,
                        },
                    );
                }
            }
            WmCommand::PointerAxis(event) => {
                if let (Some(pointer), Some(keyboard)) = (
                    state.native.seat.get_pointer(),
                    state.native.seat.get_keyboard(),
                ) {
                    let loc = state.native.runtime.pointer_location;
                    handle_pointer_axis(
                        state,
                        &pointer,
                        &keyboard,
                        PointerAxisInput {
                            event,
                            location: loc,
                        },
                    );
                }
            }
            WmCommand::BeginMove(win) => {
                handle_begin_move(state, win);
            }
            WmCommand::BeginResize { win, dir } => handle_begin_resize(state, win, dir),
            WmCommand::CancelInteractiveDrag(reason) => cancel_interactive_drag(state, reason),
            WmCommand::UpdateProperties { win, properties } => {
                handle_update_properties(&mut state.ctx(), win, &properties);
                state
                    .native
                    .refresh_foreign_toplevel(&state.wm.core.state, win);
            }
            WmCommand::UpdateTransientFor { win, parent } => {
                handle_update_transient_for(&mut state.ctx(), win, parent);
                state
                    .native
                    .refresh_foreign_toplevel(&state.wm.core.state, win);
            }
            WmCommand::SetModal { win, modal } => {
                crate::focus::update_modality(&mut state.ctx(), win, modal);
            }
            WmCommand::UpdateXWaylandPolicy { win, update } => {
                handle_update_xwayland_policy(&mut state.ctx(), win, update);
            }
            WmCommand::UpdateXWaylandDecorations { win, decorated } => {
                handle_xwayland_decorations(state, win, decorated);
            }
            WmCommand::ConfigureXWaylandWindow {
                win,
                x,
                y,
                width,
                height,
            } => {
                handle_xwayland_configure(state, win, x, y, width, height);
            }
            WmCommand::ObserveCommittedSize {
                win,
                size,
                acknowledged_configure,
            } => {
                handle_committed_size_observation(state, win, size, acknowledged_configure);
            }
            WmCommand::SetMaximized { win, maximized } => {
                handle_set_maximized(state, win, maximized);
                state
                    .native
                    .refresh_foreign_toplevel(&state.wm.core.state, win);
            }
            WmCommand::SetFullscreen { win, fullscreen } => {
                handle_set_fullscreen(state, win, fullscreen);
                state
                    .native
                    .refresh_foreign_toplevel(&state.wm.core.state, win);
            }
            WmCommand::SetMinimized { win, minimized } => {
                handle_set_minimized(&mut state.ctx(), win, minimized);
                state
                    .native
                    .refresh_foreign_toplevel(&state.wm.core.state, win);
            }
            WmCommand::CloseWindow(win) => {
                let mut ctx = state.ctx();
                // Same funnel as IPC and keybindings: a locked window refuses
                // to close, no matter which client asks.
                crate::client::close_client(&mut ctx, win);
            }
            WmCommand::ShowScratchpad(name) => {
                let mut ctx = state.ctx();
                let _ = crate::floating::scratchpad_show_name(&mut ctx, &name);
            }
            WmCommand::SetWindowGeometry { win, rect } => {
                state.wm.core.state.model.record_client_geometry(win, rect);
            }
            WmCommand::RequestSpaceSync => {
                state.wm.core.work.layout.mark_all();
                // Output membership for foreign-toplevel clients is
                // refreshed *after* the pending layout has been applied and
                // the space synced (see
                // `engine::process_animations_and_request_render`); doing it
                // here would advertise pre-arrange geometry.
                state.native.request_space_sync();
            }
            WmCommand::RequestBarRedraw => {
                state.wm.core.bar.invalidate_content();
            }
            WmCommand::ClearSeatFocusIfFocused(win) => {
                state.clear_seat_focus_if_focused(win);
            }
            WmCommand::RestoreFocus => {
                handle_focus_window(&mut state.ctx(), None);
            }
            WmCommand::SyncLayerExclusiveZones => {
                if crate::backend::wayland::compositor::layer_shell::apply_available_rects(state) {
                    state.wm.core.work.layout.mark_all_urgent();
                    state.wm.core.bar.invalidate_content();
                    state.native.request_render();
                }
            }
            WmCommand::SelectTag {
                monitor_name,
                tag_index,
            } => {
                handle_select_tag(&mut state.ctx(), &monitor_name, tag_index);
            }
        }
    }
}

fn should_update_active_drag(active: bool, next_is_pointer_motion: bool) -> bool {
    !active || !next_is_pointer_motion
}

fn handle_focus_window(ctx: &mut WmCtx, win: Option<crate::types::WindowId>) {
    crate::focus::focus(ctx, win);
}

fn handle_raise_window(ctx: &mut WmCtx, win: crate::types::WindowId) {
    ctx.raise_client(win);
}

fn handle_begin_move(state: &mut WaylandState, win: crate::types::WindowId) {
    let point = state.native.runtime.pointer_location;
    let mut ctx = state.ctx();
    let root = crate::types::Point::from_f64_round(point.x, point.y);
    crate::mouse::drag::title::title_drag_begin(
        &mut ctx,
        win,
        crate::types::MouseButton::Left,
        crate::core_state::ArmedDragOrigin::Client,
        crate::types::InteractionSource::Pointer,
        root,
        true,
    );
}

fn handle_update_properties(
    ctx: &mut WmCtx,
    win: crate::types::WindowId,
    properties: &crate::client::WindowProperties,
) {
    let previous_focus = ctx.core().state.model.selected_win();
    if crate::client::update_window_properties(ctx.core_mut(), win, properties) {
        crate::focus::refresh_focus_after_selection(ctx, previous_focus, None);
    }
    // Rule refreshes can retag or move a client after its original map.
    ctx.sync_client_tag_props(win);
}

fn handle_update_transient_for(
    ctx: &mut WmCtx,
    win: crate::types::WindowId,
    parent: Option<crate::types::WindowId>,
) {
    let Some(monitor_id) = crate::client::update_transient_for(ctx, win, parent) else {
        return;
    };
    ctx.core_mut().queue_layout_for_monitor(monitor_id);
    ctx.core_mut()
        .bar
        .invalidate(crate::bar::BarChange::Presentation);
    crate::layouts::sync_z_order(ctx);
}

fn handle_xwayland_configure(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<u32>,
    height: Option<u32>,
) {
    let core = &state.wm.core.state;
    let Some(view) = core.model.client_view(win) else {
        return;
    };
    let client = view.client;
    let current = client.geo;
    let being_dragged = core
        .interaction
        .pointer
        .active_interaction()
        .is_some_and(|drag| drag.win() == win);
    if being_dragged
        || state.native.is_interactive_resize(win)
        || !client.client_size_is_authoritative()
    {
        // A denied request still needs a configure response with the WM's
        // current geometry. This also handles requests queued before a drag
        // began but consumed after the pointer took ownership.
        state
            .native
            .resize_window(&state.wm.core.state, win, current);
        return;
    }

    let mut target = current;
    let monitor = view.monitor.monitor_rect;
    if let Some(width) = width {
        target.w = i32::try_from(width)
            .unwrap_or(i32::MAX)
            .clamp(1, monitor.w.max(1));
    }
    if let Some(height) = height {
        target.h = i32::try_from(height)
            .unwrap_or(i32::MAX)
            .clamp(1, monitor.h.max(1));
    }
    if client.snap_status == crate::types::SnapPosition::None {
        let work_area = view.monitor.work_rect();
        let work_area = if work_area.is_valid() {
            work_area
        } else {
            monitor
        };
        if let Some(x) = x {
            target.x = crate::types::Rect::clamp_fully_contained_axis(
                x,
                target.total_width(client.border_width),
                work_area.x,
                work_area.w,
            );
        }
        if let Some(y) = y {
            target.y = crate::types::Rect::clamp_fully_contained_axis(
                y,
                target.total_height(client.border_width),
                work_area.y,
                work_area.h,
            );
        }
    }
    state
        .ctx()
        .move_resize(win, target, crate::geometry::MoveResizeOptions::immediate());
}

fn handle_xwayland_decorations(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    decorated: bool,
) {
    let core = &mut state.wm.core;
    if !core.state.config.window.decor_hints {
        return;
    }
    let width = core.state.config.window.border_width_px;
    let Some(monitor) = core.state.model.client_owner_mut(win) else {
        return;
    };
    let monitor_id = monitor.id();
    let client = monitor
        .client_mut(win)
        .expect("owner was resolved from client membership");
    let previous_width = client.border_width;
    if !client.apply_decoration_preference(width, decorated) {
        return;
    }
    let rect = client.geo;
    let border_changed = previous_width != client.border_width;
    core.queue_layout_for_monitor(monitor_id);
    if border_changed {
        state.native.resize_window(&state.wm.core.state, win, rect);
    }
}

fn handle_committed_size_observation(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    size: crate::types::Size,
    acknowledged_configure: Option<smithay::utils::Serial>,
) {
    let client = state.wm.core.state.model.client(win);
    let client_size_is_authoritative =
        client.is_some_and(|client| client.client_size_is_authoritative());
    let committed_rect = client.and_then(|client| committed_window_rect(client, size));
    let accepted = state.native.native_commit_may_update_model(
        win,
        size,
        acknowledged_configure,
        client_size_is_authoritative,
    );
    // The observation above settles the configure this commit answers. Release
    // a completed animation now that its resize transaction is over, even when
    // the client answered with a size the WM did not request.
    state.native.finish_settled_animation(win);
    if !accepted {
        return;
    }
    if let Some(rect) = committed_rect {
        state.wm.core.state.model.record_client_geometry(win, rect);
    }
}

/// Geometry a committed client size implies, or `None` when the commit must
/// not change the model.
fn committed_window_rect(
    client: &crate::types::Client,
    size: crate::types::Size,
) -> Option<crate::types::Rect> {
    // Tiled, maximized, fullscreen, and scratchpad geometry is owned by the
    // WM. In particular, a native Wayland client may commit a stale startup
    // buffer after layout selected its final size; copying that size back
    // here would overwrite the layout or scratchpad target.
    (client.client_size_is_authoritative() && client.geo.size() != size).then_some(
        crate::types::Rect {
            x: client.geo.x,
            y: client.geo.y,
            w: size.w,
            h: size.h,
        },
    )
}

fn handle_set_fullscreen(state: &mut WaylandState, win: crate::types::WindowId, fullscreen: bool) {
    let Some(transition) = crate::backend::wayland::commands::apply_fullscreen_request(
        &mut state.wm.core.state,
        &mut state.wm.core.work,
        &mut state.wm.core.bar,
        win,
        fullscreen,
    ) else {
        return;
    };
    crate::backend::wayland::commands::apply_fullscreen_geometry(
        &state.wm.core.state,
        &mut state.native,
        win,
        transition,
    );
    state
        .native
        .sync_window_presentation(&state.wm.core.state, win);
    state.native.request_space_sync();
    state.native.request_render();
}

fn handle_set_minimized(ctx: &mut WmCtx, win: crate::types::WindowId, minimized: bool) {
    if minimized {
        crate::client::hide(ctx, win);
    } else {
        crate::client::show_window(ctx, win);
    }
}

fn handle_select_tag(ctx: &mut WmCtx, monitor_name: &str, tag_index: usize) {
    let monitor_id = ctx
        .core()
        .state
        .model
        .monitors
        .iter()
        .find(|(_, monitor)| monitor.name == monitor_name)
        .map(|(id, _)| id);
    let Some(monitor_id) = monitor_id else {
        return;
    };

    crate::overview::exit_overview(ctx, crate::overview::ExitMode::RestorePrevious);
    crate::focus::select_monitor(ctx, monitor_id);

    // ext-workspace-v1 uses zero-based indices; TagMask performs the conversion
    // to its one-based external tag numbering.
    if let Some(mask) = crate::types::TagMask::from_index(tag_index) {
        crate::tags::view::view_tags(ctx, mask);
    }
}

fn handle_map_window(
    wl_state: &mut WaylandState,
    params: crate::backend::wayland::commands::MapWindowParams,
) {
    use crate::backend::wayland::commands::MapWindowParams;

    let MapWindowParams {
        win,
        properties,
        initial_geo,
        initial_position_is_explicit,
        launch_pid,
        launch_startup_id,
        x11_hints,
        x11_size_hints,
        parent,
        is_modal,
    } = params;

    let core = &mut wl_state.wm.core;
    let state = &mut core.state;

    if state.model.client(win).is_some() {
        return;
    }

    // X11 map/unmap/destroy events can all arrive in one dispatch batch.
    // Teardown removes native tracking immediately, before this queued map
    // runs. Do not resurrect a dead surface in the model and arrange/focus it.
    let Some(element) = wl_state.native.find_window(win).cloned() else {
        return;
    };
    let initial_space_assignment = element.x11_surface().and_then(|surface| {
        let assignment = surface.space_assignment();
        match assignment {
            smithay::xwayland::xwm::SpaceAssignment::Single(0) => wl_state
                .native
                .has_explicit_net_wm_desktop(surface.window_id())
                .then_some(assignment),
            _ => Some(assignment),
        }
    });
    let client_side_decorations = element.wl_surface().is_some_and(|surface| {
        crate::backend::wayland::compositor::client_side_decorations(&surface)
    });
    let launch_context = take_wayland_launch_context(
        state,
        Some(&element),
        launch_pid,
        launch_startup_id.as_deref(),
    );
    let Some((monitor_id, mut client)) = build_initial_wayland_client(
        state,
        win,
        &properties,
        initial_geo,
        parent,
        launch_context,
        (x11_hints, x11_size_hints),
    ) else {
        return;
    };
    if client_side_decorations {
        client.client_side_decorations = true;
        client.apply_decoration_preference(state.config.window.border_width_px, false);
    }

    client.is_modal = is_modal;
    if !state.model.add_client(monitor_id, client) {
        return;
    }
    let rule_outcome = crate::client::apply_initial_rules(state, win, &properties, launch_context);
    let position_is_explicit = rule_outcome
        .position
        .position_is_explicit(initial_position_is_explicit);
    if let Some(assignment) = initial_space_assignment {
        apply_initial_space_assignment(state, win, assignment);
    }

    if state.config.window.decor_hints
        && let Some(decorated) = element
            .x11_surface()
            .and_then(crate::backend::x11::policy::motif_decoration_preference)
        && let Some(client) = state.model.client_mut(win)
    {
        client.apply_decoration_preference(state.config.window.border_width_px, decorated);
    }

    apply_wayland_surface_policy(state, &mut wl_state.native, Some(&element), win, parent);
    apply_initial_surface_presentation(state, Some(&element), win);
    position_new_wayland_floating_window(
        state,
        &mut wl_state.native,
        Some(&element),
        win,
        parent,
        position_is_explicit,
    );

    let Some((monitor_id, should_focus)) = finalize_wayland_client(state, win) else {
        return;
    };
    wl_state
        .wm
        .core
        .queue_initial_window_layout(win, monitor_id);
    let state = &wl_state.wm.core.state;

    if should_focus {
        wl_state
            .native
            .push_command(crate::backend::wayland::commands::WmCommand::FocusWindow(
                win,
            ));
    }
    wl_state.native.sync_window_presentation(state, win);
    wl_state.native.refresh_foreign_toplevel(state, win);
    wl_state.native.sync_space_assignment(state, win);
    wl_state.native.request_space_sync();
}

/// Apply an X11 client's pre-map `_NET_WM_DESKTOP` hint, matching the native
/// X11 backend: scratchpad roles established by rules take precedence, and the
/// hint overrides rule-assigned tags/monitors otherwise.
fn apply_initial_space_assignment(
    state: &mut crate::core_state::CoreState,
    win: crate::types::WindowId,
    assignment: smithay::xwayland::xwm::SpaceAssignment,
) {
    use smithay::xwayland::xwm::SpaceAssignment;

    let Some(view) = state.model.client_view(win) else {
        return;
    };
    if view.client.is_scratchpad() {
        return;
    }

    match assignment {
        SpaceAssignment::All => {
            if let Some(client) = state.model.client_mut(win) {
                client.is_sticky = true;
            }
        }
        SpaceAssignment::Single(desktop) => {
            let Some((monitor_id, tag_index)) =
                crate::backend::x11::properties::monitor_tag_for_desktop(&state.model, desktop)
            else {
                return;
            };
            let Some(tags) = crate::types::TagMask::single(tag_index) else {
                return;
            };
            let Some(client) = state.model.client_mut(win) else {
                return;
            };
            client.is_sticky = false;
            client.set_tag_mask(tags);
            let _ = state.model.reassign_client_monitor(win, monitor_id);
        }
    }
}

fn apply_initial_surface_presentation(
    state: &mut crate::core_state::CoreState,
    element: Option<&smithay::desktop::Window>,
    win: crate::types::WindowId,
) {
    let Some(element) = element else {
        return;
    };
    let presentation = if let Some(toplevel) = element.toplevel() {
        smithay::wayland::compositor::with_states(toplevel.wl_surface(), |surface_states| {
            surface_states
                .data_map
                .get::<std::sync::Mutex<crate::client::mode::InitialPresentationIntent>>()
                .map(|state| *state.lock().unwrap())
                .unwrap_or_default()
        })
    } else if let Some(x11) = element.x11_surface() {
        crate::client::mode::InitialPresentationIntent {
            fullscreen: x11.is_fullscreen(),
            maximized: x11.is_maximized(),
        }
    } else {
        return;
    };

    state
        .model
        .apply_initial_presentation_intent(win, presentation);
}

fn take_wayland_launch_context(
    state: &mut crate::core_state::CoreState,
    element: Option<&smithay::desktop::Window>,
    launch_pid: Option<u32>,
    launch_startup_id: Option<&str>,
) -> Option<crate::client::LaunchContext> {
    crate::client::lifecycle::take_pending_launch(
        &mut state.pending_launches,
        launch_pid,
        launch_startup_id,
    )
    .or_else(|| {
        element?.wl_surface().and_then(|wl_surface| {
            smithay::wayland::compositor::with_states(&wl_surface, |states| {
                states
                    .data_map
                    .get::<crate::backend::wayland::compositor::PendingLaunchContextMarker>()
                    .map(|marker| marker.context)
            })
        })
    })
}

fn build_initial_wayland_client(
    state: &crate::core_state::CoreState,
    win: crate::types::WindowId,
    properties: &crate::client::WindowProperties,
    initial_geo: Option<crate::types::Rect>,
    parent: Option<crate::types::WindowId>,
    launch_context: Option<crate::client::LaunchContext>,
    x11_policy_hints: (
        Option<x11rb::properties::WmHints>,
        Option<x11rb::properties::WmSizeHints>,
    ),
) -> Option<(crate::types::MonitorId, crate::types::Client)> {
    let mut client = crate::types::Client::new(win);
    client.title = properties.title.clone();
    client.transient_for = parent;
    if let Some(size_hints) = properties.size_hints {
        client.size_hints = size_hints;
        client.size_hints_valid = true;
    }
    client.border_width = state.config.window.border_width_px;
    client.old_border_width = state.config.window.border_width_px;

    let monitor_id = crate::client::lifecycle::assign_initial_monitor_and_tags(
        &state.model,
        &mut client,
        parent,
        launch_context,
    )?;

    crate::backend::x11::policy::apply_wm_hints_to_client(&mut client, x11_policy_hints.0);
    crate::backend::x11::policy::apply_size_hints_to_client(&mut client, x11_policy_hints.1);

    if let Some(geo) = initial_geo {
        client.geo = geo;
        client.set_preferred_floating_size(geo.size());
    } else {
        let work_rect = state.model.monitor(monitor_id)?.work_rect();
        client.geo = work_rect;
        client.geo = crate::client::geometry::resolve_floating_transition(
            &client,
            work_rect,
            crate::client::geometry::FloatingGeometryIntent::RestoreOrCenter,
            client.border_width,
        );
    }
    Some((monitor_id, client))
}

fn apply_wayland_surface_policy(
    state: &mut crate::core_state::CoreState,
    wl_state: &mut crate::backend::wayland::compositor::WaylandNativeState,
    element: Option<&smithay::desktop::Window>,
    win: crate::types::WindowId,
    parent: Option<crate::types::WindowId>,
) {
    let Some(monitor) = state.model.client_owner_mut(win) else {
        return;
    };
    let client = monitor
        .client_mut(win)
        .expect("owner was resolved from client membership");

    if let Some(toplevel) = element.and_then(|element| element.toplevel())
        && wl_state.xdg_toplevel_has_fixed_size_constraints(toplevel)
    {
        client.is_fixed_size = true;
    }

    client.keep_above = element
        .and_then(|element| element.x11_surface())
        .is_some_and(|surface| surface.is_above());

    let should_float = element.is_some_and(|element| {
        if let Some(toplevel) = element.toplevel() {
            wl_state.xdg_toplevel_wants_floating(toplevel)
        } else if let Some(x11) = element.x11_surface() {
            parent.is_some()
                || client.is_fixed_size
                || crate::backend::x11::policy::should_float_for_x11_type(x11.window_type())
        } else {
            false
        }
    });

    if should_float {
        client.set_placement(crate::types::ClientPlacement::Floating);
        monitor.raise_client(win);
    }

    if let Some(toplevel) = element.and_then(|element| element.toplevel()) {
        wl_state.apply_floating_policy(toplevel);
    }
}

fn position_new_wayland_floating_window(
    state: &mut crate::core_state::CoreState,
    wl_state: &mut crate::backend::wayland::compositor::WaylandNativeState,
    element: Option<&smithay::desktop::Window>,
    win: crate::types::WindowId,
    parent: Option<crate::types::WindowId>,
    position_is_explicit: bool,
) {
    let Some(rect) =
        crate::client::sane_floating_spawn_rect(&state.model, win, parent, position_is_explicit)
    else {
        return;
    };
    state.model.record_client_geometry(win, rect);

    let Some(element) = element else {
        return;
    };
    if element.toplevel().is_some() {
        wl_state.send_toplevel_configure(
            state,
            element,
            Some(smithay::utils::Size::from((rect.w, rect.h))),
        );
    } else if let Some(x11) = element.x11_surface() {
        let _ = x11.configure(Some(smithay::utils::Rectangle::new(
            (rect.x, rect.y).into(),
            (rect.w.max(1), rect.h.max(1)).into(),
        )));
    }
}

/// Record the freshly managed client's final floating geometry and resolve
/// where it ended up and whether it should be focused.
///
/// The client is already owned by its monitor by the time this runs:
/// `WmModel::add_client` is the single point where a client enters the model,
/// so there is no separate attach step left to perform here.
fn finalize_wayland_client(
    state: &mut crate::core_state::CoreState,
    win: crate::types::WindowId,
) -> Option<(crate::types::MonitorId, bool)> {
    let monitor = state.model.client_owner_mut(win);
    debug_assert!(
        monitor.is_some(),
        "managed Wayland client must still be in the model"
    );
    let monitor = monitor?;
    let monitor_id = monitor.id();
    let work_area = monitor.work_rect();
    let visible_tags = monitor.visible_tags();
    let client = monitor
        .client_mut(win)
        .expect("owner was resolved from client membership");

    // Spawn positioning may have left the current rectangle unrecorded;
    // a normal floating client restores to where it first appeared.
    if client.mode().is_normal_floating() && client.snap_status == crate::types::SnapPosition::None
    {
        client.save_floating_geometry(client.geo, work_area);
    }

    Some((monitor_id, client.is_visible(visible_tags)))
}

fn handle_unmanage_window(ctx: &mut WmCtx, win: crate::types::WindowId) {
    crate::client::lifecycle::remove_managed_client(ctx, win);
}

fn cancel_interactive_drag(state: &mut WaylandState, reason: crate::core_state::DragCancelReason) {
    let mut ctx = state.ctx();
    let _ = crate::mouse::interaction::handle(
        &mut ctx,
        crate::mouse::interaction::InteractionEvent::pointer_cancel(reason),
    );
}

fn handle_activate_window(ctx: &mut WmCtx, win: crate::types::WindowId) {
    // One owner resolution decides both outcomes: a visible window is
    // activated, an invisible one is only marked urgent.
    let activate = {
        let Some(monitor) = ctx.core_mut().state.model.client_owner_mut(win) else {
            return;
        };
        let visible_tags = monitor.visible_tags();
        let Some(client) = monitor.client_mut(win) else {
            return;
        };
        if client.is_visible(visible_tags) {
            true
        } else {
            client.is_urgent = true;
            false
        }
    };
    if activate {
        crate::focus::activate_client(ctx, win);
    }
}

fn handle_foreign_toplevel_activation(ctx: &mut WmCtx, win: crate::types::WindowId) {
    let Some(client) = ctx.core().state.model.client(win) else {
        return;
    };
    if client.is_scratchpad() && !client.is_scratchpad_visible() {
        return;
    }
    if client.is_minimized() {
        crate::client::show_window(ctx, win);
    }
    crate::focus::activate_client(ctx, win);
}

fn handle_begin_resize(
    state: &mut WaylandState,
    win: crate::types::WindowId,
    dir: crate::types::ResizeDirection,
) {
    let point = state.native.runtime.pointer_location;
    let mut ctx = state.ctx();
    crate::client::fullscreen::leave_maximized(&mut ctx, win);
    let start = crate::types::Point::from_f64_round(point.x, point.y);
    let Some(geometry) = ctx.core().client_geo(win) else {
        return;
    };
    let _ = ctx.transition_pointer_interaction(|pointer| {
        crate::mouse::drag::lifecycle::begin_resize(
            pointer,
            crate::core_state::DirectResizeStart {
                win,
                button: crate::types::MouseButton::Left,
                source: crate::types::InteractionSource::Pointer,
                direction: dir,
                start,
                geometry,
                policy: crate::core_state::ResizePolicy::Free,
            },
        )
    });
}

fn handle_update_xwayland_policy(
    ctx: &mut WmCtx,
    win: crate::types::WindowId,
    update: crate::backend::x11::policy::XWaylandPolicyUpdate,
) {
    let outcome = crate::backend::x11::policy::apply_xwayland_policy(
        &mut ctx.core_mut().state.model,
        win,
        update,
    );
    if let Some(outcome) = outcome {
        if let Some(rect) = outcome.presentation_rect() {
            ctx.move_resize(win, rect, crate::geometry::MoveResizeOptions::immediate());
        }
        if outcome.should_raise() {
            ctx.raise_client(win);
        }
        crate::client::fullscreen::sync_client_maximized_signal(ctx, win);
        if outcome.layout_changed() {
            crate::layouts::sync_z_order(ctx);
            ctx.core_mut()
                .queue_layout_for_monitor(outcome.monitor_id());
        }
        if outcome.bar_changed() {
            ctx.core_mut().bar.invalidate_content();
        }
    }
}

fn handle_set_maximized(state: &mut WaylandState, win: crate::types::WindowId, maximized: bool) {
    let Some(transition) = crate::backend::wayland::commands::apply_maximized_request(
        &mut state.wm.core.state,
        &mut state.wm.core.work,
        &mut state.wm.core.bar,
        win,
        maximized,
    ) else {
        return;
    };
    crate::backend::wayland::commands::apply_maximized_geometry(
        &state.wm.core.state,
        &mut state.native,
        win,
        transition,
    );
    if transition.entered_floating_presentation() {
        let stack = crate::layouts::global_z_order(&state.wm.core.state.model);
        state.native.apply_z_order(&stack);
    }
    state
        .native
        .sync_window_presentation(&state.wm.core.state, win);
    state.native.request_space_sync();
    state.native.request_render();
}

#[cfg(test)]
mod tests {
    use super::{
        committed_window_rect, drain_command_queue, handle_set_minimized,
        handle_update_xwayland_policy, should_update_active_drag,
    };

    use crate::backend::wayland::commands::WmCommand;
    use crate::test_support::{add_client, push_monitor, push_monitor_with};
    use crate::types::{Client, ClientMode, ClientPlacement, Rect, WindowId};
    use crate::wm::WaylandWm as Wm;

    #[test]
    fn queued_map_does_not_manage_a_surface_destroyed_in_the_same_batch() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        push_monitor(&mut state.wm.core.state.model);
        let win = WindowId(90);
        state.native.push_command(WmCommand::MapWindow(
            crate::backend::wayland::commands::MapWindowParams {
                win,
                properties: crate::client::WindowProperties::default(),
                initial_geo: Some(Rect::new(100, 100, 800, 600)),
                initial_position_is_explicit: false,
                launch_pid: None,
                launch_startup_id: None,
                x11_hints: None,
                x11_size_hints: None,
                parent: None,
                is_modal: false,
            },
        ));
        drain_command_queue(&mut state);
        assert!(state.wm.core.state.model.client(win).is_none());
    }

    #[test]
    fn transient_parent_updates_reach_managed_dialogs_and_can_be_cleared() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        let monitor = push_monitor_with(&mut state.wm.core.state.model, |monitor| {
            monitor.monitor_rect = Rect::new(0, 0, 1920, 1080);
        });
        let parent = WindowId(90);
        let dialog = WindowId(91);
        for win in [parent, dialog] {
            add_client(
                &mut state.wm.core.state.model,
                monitor,
                Client {
                    win,
                    geo: Rect::new(100, 100, 800, 600),
                    mode: ClientMode::floating(),
                    ..Client::default()
                },
            );
        }
        state.native.push_command(WmCommand::UpdateTransientFor {
            win: dialog,
            parent: Some(parent),
        });
        drain_command_queue(&mut state);
        assert_eq!(
            state
                .wm
                .core
                .state
                .model
                .client(dialog)
                .unwrap()
                .transient_for,
            Some(parent)
        );

        state.native.push_command(WmCommand::UpdateTransientFor {
            win: dialog,
            parent: None,
        });
        drain_command_queue(&mut state);
        let client = state.wm.core.state.model.client(dialog).unwrap();
        assert_eq!(client.transient_for, None);
        assert_eq!(client.placement(), ClientPlacement::Floating);
    }

    #[test]
    fn only_the_last_consecutive_motion_updates_an_active_drag() {
        assert!(!should_update_active_drag(true, true));
        assert!(should_update_active_drag(true, false));
        assert!(should_update_active_drag(false, true));
        assert!(should_update_active_drag(false, false));
    }

    #[test]
    fn queued_xwayland_configure_respects_window_geometry_ownership() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor_with(&mut state.wm.core.state.model, |monitor| {
            monitor.monitor_rect = Rect::new(0, 0, 1920, 1080);
            monitor.available_rect = monitor.monitor_rect;
        });
        let win = WindowId(90);
        let initial = Rect::new(100, 100, 800, 600);
        add_client(
            &mut state.wm.core.state.model,
            monitor_id,
            Client {
                win,
                geo: initial,
                mode: ClientMode::floating(),
                ..Client::default()
            },
        );

        state
            .native
            .push_command(WmCommand::ConfigureXWaylandWindow {
                win,
                x: Some(300),
                y: None,
                width: Some(900),
                height: Some(700),
            });
        state
            .native
            .reconcile_interactive_resize(&state.wm.core.state, Some(win));
        drain_command_queue(&mut state);
        assert_eq!(state.wm.core.state.model.client(win).unwrap().geo, initial);

        state
            .native
            .reconcile_interactive_resize(&state.wm.core.state, None);
        state
            .native
            .push_command(WmCommand::ConfigureXWaylandWindow {
                win,
                x: Some(300),
                y: None,
                width: Some(900),
                height: Some(700),
            });
        drain_command_queue(&mut state);
        assert_eq!(
            state.wm.core.state.model.client(win).unwrap().geo,
            Rect::new(300, 100, 900, 700)
        );

        state
            .wm
            .core
            .state
            .model
            .client_mut(win)
            .unwrap()
            .set_placement(ClientPlacement::Tiling);
        state
            .native
            .push_command(WmCommand::ConfigureXWaylandWindow {
                win,
                x: Some(300),
                y: None,
                width: Some(1000),
                height: Some(800),
            });
        drain_command_queue(&mut state);
        assert_eq!(
            state.wm.core.state.model.client(win).unwrap().geo,
            Rect::new(300, 100, 900, 700)
        );
    }

    #[test]
    fn unminimizing_reveals_without_activating() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        state.wm.core.state.model.monitors.set_selected(monitor_id);
        let focused = WindowId(80);
        let minimized = WindowId(81);

        for (win, is_hidden) in [(focused, false), (minimized, true)] {
            add_client(
                &mut state.wm.core.state.model,
                monitor_id,
                Client {
                    win,
                    is_hidden,
                    ..Client::default()
                },
            );
        }
        state
            .wm
            .core
            .state
            .model
            .monitor_mut(monitor_id)
            .unwrap()
            .set_selected(Some(focused));

        handle_set_minimized(&mut state.ctx(), minimized, false);

        assert!(
            !state
                .wm
                .core
                .state
                .model
                .client(minimized)
                .unwrap()
                .is_hidden
        );
        assert_eq!(state.wm.core.state.model.selected_win(), Some(focused));
    }

    #[test]
    fn initial_fullscreen_intent_is_applied_after_window_creation() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        let win = WindowId(72);
        add_client(
            &mut state.wm.core.state.model,
            monitor_id,
            Client {
                win,
                ..Client::default()
            },
        );

        state.wm.core.state.model.apply_initial_presentation_intent(
            win,
            crate::client::mode::InitialPresentationIntent {
                fullscreen: true,
                maximized: false,
            },
        );

        assert!(
            state
                .wm
                .core
                .state
                .model
                .client(win)
                .unwrap()
                .mode()
                .is_true_fullscreen()
        );
    }

    #[test]
    fn initial_maximize_becomes_the_fullscreen_restore_mode() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        let win = WindowId(73);
        let mut client = Client {
            win,
            ..Client::default()
        };
        client.set_placement(ClientPlacement::Floating);
        add_client(&mut state.wm.core.state.model, monitor_id, client);

        state.wm.core.state.model.apply_initial_presentation_intent(
            win,
            crate::client::mode::InitialPresentationIntent {
                fullscreen: true,
                maximized: true,
            },
        );
        let mode = state.wm.core.state.model.client(win).unwrap().mode();

        assert!(mode.is_true_fullscreen());
        assert_eq!(mode.restored(), ClientMode::tiled());
    }

    #[test]
    fn xwayland_above_policy_preserves_fullscreen_restore_placement() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        let win = WindowId(70);
        let geo = Rect::new(20, 30, 800, 600);
        add_client(
            &mut state.wm.core.state.model,
            monitor_id,
            Client {
                win,
                geo,
                mode: ClientMode::tiled(),
                ..Client::default()
            },
        );
        state.wm.core.work.layout.clear();
        let bar_seq = state.wm.core.bar.update_seq();

        let update = || crate::backend::x11::policy::XWaylandPolicyUpdate {
            hints: None,
            size_hints: None,
            is_fullscreen: true,
            is_maximized: false,
            is_hidden: false,
            is_above: true,
        };
        handle_update_xwayland_policy(&mut state.ctx(), win, update());

        let client = state.wm.core.state.model.client(win).unwrap();
        assert!(client.mode().is_true_fullscreen());
        assert_eq!(client.placement(), ClientPlacement::Tiling);
        assert_eq!(client.mode().restored(), ClientMode::tiled());
        assert!(client.keep_above);
        assert!(state.wm.core.work.layout.is_pending());
        assert_ne!(state.wm.core.bar.update_seq(), bar_seq);

        state.wm.core.work.layout.clear();
        let bar_seq = state.wm.core.bar.update_seq();
        handle_update_xwayland_policy(&mut state.ctx(), win, update());
        assert!(!state.wm.core.work.layout.is_pending());
        assert_eq!(state.wm.core.bar.update_seq(), bar_seq);
    }

    #[test]
    fn stale_wayland_commit_does_not_override_scratchpad_geometry() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state.wm = Wm::new(crate::backend::WaylandBackendData::default());
        let monitor_id = push_monitor(&mut state.wm.core.state.model);
        let win = WindowId(71);
        let geo = Rect::new(480, 216, 960, 648);
        let mut client = Client {
            win,
            geo,
            mode: ClientMode::floating(),
            ..Client::default()
        };
        client
            .promote_to_scratchpad(monitor_id, "insmenu", None, 1920, 1080)
            .unwrap();
        add_client(&mut state.wm.core.state.model, monitor_id, client);

        let client = state.wm.core.state.model.client(win).unwrap();
        assert_eq!(
            committed_window_rect(client, crate::types::Size::new(1920, 1080)),
            None
        );
    }
}
