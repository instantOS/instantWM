//! Real Wayland pointer delivery and grabs without a GPU or running desktop.

use crate::backend::wayland::commands::{PointerButtonCommand, PointerMotionCommand, WmCommand};
use crate::backend::wayland::compositor::KeyboardFocusTarget;
use crate::backend::wayland::compositor::{WaylandClientState, WaylandState};
use crate::backend::wayland::input::pointer::motion::process_pointer_motion_command;
use crate::backend::wayland::runtime::dispatch::drain_command_queue;
use crate::test_support::{MonitorBuilder, add_client};
use crate::types::{Client, ClientMode, MonitorId, Rect, Size, TagMask, WindowId};
use smithay::backend::input::InputTime;
use smithay::backend::input::{ButtonState, KeyState, Keycode};
use smithay::input::keyboard::{GrabStartData, KeyboardGrab, KeyboardInnerHandle, ModifiersState};
use smithay::input::pointer::{CursorIcon, CursorImageStatus};
use smithay::output::Output;
use smithay::utils::Serial;
use smithay::utils::{Point, SERIAL_COUNTER};
use smithay::wayland::pointer_constraints::with_pointer_constraint;
use smithay::wayland::seat::WaylandFocus;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat,
    wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

type EventLoop = smithay::reexports::calloop::EventLoop<'static, WaylandState>;

#[derive(Default)]
struct ClientEvents {
    configured_size: (i32, i32),
    globals: Vec<(u32, String)>,
    syncs: usize,
    enters: usize,
    motions: usize,
    pointer_surface: Option<wl_surface::WlSurface>,
    presses: Vec<(u32, wl_surface::WlSurface)>,
    locks: usize,
    unlocks: usize,
    relative: usize,
    show_cursor: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            state.globals.push((name, interface));
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.syncs += 1;
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial, surface, ..
            } => {
                state.enters += 1;
                state.pointer_surface = Some(surface);
                if !state.show_cursor {
                    pointer.set_cursor(serial, None, 0, 0);
                }
            }
            wl_pointer::Event::Leave { .. } => state.pointer_surface = None,
            wl_pointer::Event::Motion { .. } => state.motions += 1,
            wl_pointer::Event::Button {
                serial,
                state: wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                if let Some(surface) = &state.pointer_surface {
                    state.presses.push((serial, surface.clone()));
                }
            }
            _ => {}
        }
    }
}
impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => state.locks += 1,
            zwp_locked_pointer_v1::Event::Unlocked => state.unlocks += 1,
            _ => {}
        }
    }
}
impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        _: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.relative += 1;
    }
}
delegate_noop!(ClientEvents: ignore wl_compositor::WlCompositor);
delegate_noop!(ClientEvents: ignore wl_surface::WlSurface);
delegate_noop!(ClientEvents: ignore wl_region::WlRegion);
delegate_noop!(ClientEvents: ignore wl_shm::WlShm);
delegate_noop!(ClientEvents: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ClientEvents: ignore wl_buffer::WlBuffer);
delegate_noop!(ClientEvents: ignore wl_output::WlOutput);
delegate_noop!(ClientEvents: ignore wl_seat::WlSeat);
delegate_noop!(ClientEvents: ignore xdg_wm_base::XdgWmBase);
impl Dispatch<xdg_surface::XdgSurface, ()> for ClientEvents {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ClientEvents {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.configured_size = (width, height);
        }
    }
}
delegate_noop!(ClientEvents: ignore xdg_positioner::XdgPositioner);
delegate_noop!(ClientEvents: ignore xdg_popup::XdgPopup);
delegate_noop!(ClientEvents: ignore xdg_wm_dialog_v1::XdgWmDialogV1);
delegate_noop!(ClientEvents: ignore xdg_dialog_v1::XdgDialogV1);
delegate_noop!(ClientEvents: ignore zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(ClientEvents: ignore zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);

struct Fixture {
    event_loop: EventLoop,
    state: WaylandState,
    conn: Connection,
    queue: EventQueue<ClientEvents>,
    events: ClientEvents,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    seat: wl_seat::WlSeat,
    pointer: wl_pointer::WlPointer,
    constraints: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    _relative: zwp_relative_pointer_v1::ZwpRelativePointerV1,
    xdg: xdg_wm_base::XdgWmBase,
    dialogs: xdg_wm_dialog_v1::XdgWmDialogV1,
    outputs: Vec<(Output, wl_output::WlOutput, MonitorId)>,
}

impl Fixture {
    fn new(output_count: usize) -> Self {
        let (event_loop, mut state) = crate::test_support::new_compositor();
        state.wm.core.state.config.animations.enabled = false;
        let mut outputs = Vec::new();
        for index in 0..output_count {
            let name = format!("test-{index}");
            let x = index as i32 * 200;
            let monitor = state.wm.core.state.model.monitors.push(
                MonitorBuilder::new()
                    .named(&name)
                    .monitor_rect(Rect::new(x, 0, 200, 200))
                    .bar(0, false)
                    .tag_count(2)
                    .selected_tags(TagMask::single(1).unwrap())
                    .build(),
            );
            let output = state.native.create_output(&name, Size::new(200, 200), None);
            state.native.space.map_output(&output, (x, 0));
            outputs.push((output, monitor));
        }
        state
            .wm
            .core
            .state
            .model
            .monitors
            .set_selected(outputs[0].1);
        let (client_socket, server_socket) = UnixStream::pair().unwrap();
        state
            .native
            .display_handle
            .insert_client(server_socket, Arc::new(WaylandClientState::default()))
            .unwrap();
        let conn = Connection::from_socket(client_socket).unwrap();
        let mut queue = conn.new_event_queue();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut events = ClientEvents::default();
        let mut event_loop = event_loop;
        Self::roundtrip(&mut event_loop, &mut state, &conn, &mut queue, &mut events);
        let global = |interface: &str| {
            events
                .globals
                .iter()
                .find(|(_, name)| name == interface)
                .unwrap()
                .0
        };
        let compositor = registry.bind(global("wl_compositor"), 1, &queue.handle(), ());
        let shm = registry.bind(global("wl_shm"), 1, &queue.handle(), ());
        let seat: wl_seat::WlSeat = registry.bind(global("wl_seat"), 1, &queue.handle(), ());
        let pointer = seat.get_pointer(&queue.handle(), ());
        let constraints =
            registry.bind(global("zwp_pointer_constraints_v1"), 1, &queue.handle(), ());
        let manager: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 = registry.bind(
            global("zwp_relative_pointer_manager_v1"),
            1,
            &queue.handle(),
            (),
        );
        let relative = manager.get_relative_pointer(&pointer, &queue.handle(), ());
        let xdg = registry.bind(global("xdg_wm_base"), 1, &queue.handle(), ());
        let dialogs = registry.bind(global("xdg_wm_dialog_v1"), 1, &queue.handle(), ());
        let globals: Vec<_> = events
            .globals
            .iter()
            .filter(|(_, name)| name == "wl_output")
            .map(|(id, _)| *id)
            .collect();
        let outputs = outputs
            .into_iter()
            .zip(globals)
            .map(|((output, monitor), global)| {
                (
                    output,
                    registry.bind(global, 1, &queue.handle(), ()),
                    monitor,
                )
            })
            .collect();
        Self {
            event_loop,
            state,
            conn,
            queue,
            events,
            compositor,
            shm,
            seat,
            pointer,
            constraints,
            _relative: relative,
            xdg,
            dialogs,
            outputs,
        }
    }

    fn roundtrip(
        event_loop: &mut EventLoop,
        state: &mut WaylandState,
        conn: &Connection,
        queue: &mut EventQueue<ClientEvents>,
        events: &mut ClientEvents,
    ) {
        let target = events.syncs + 1;
        conn.display().sync(&queue.handle(), ());
        conn.flush().unwrap();
        event_loop
            .dispatch(Some(Duration::from_millis(250)), state)
            .unwrap();
        state.dispatch_pending_commits();
        state.native.display_handle.flush_clients().unwrap();
        while events.syncs < target {
            queue.blocking_dispatch(events).unwrap();
        }
    }
    fn pump(&mut self) {
        Self::roundtrip(
            &mut self.event_loop,
            &mut self.state,
            &self.conn,
            &mut self.queue,
            &mut self.events,
        );
    }
    fn attach(&mut self, surface: &wl_surface::WlSurface) {
        self.attach_sized(surface, 200, 200);
    }
    fn attach_sized(&mut self, surface: &wl_surface::WlSurface, width: i32, height: i32) {
        let byte_len = width * height * 4;
        let file = tempfile::tempfile().unwrap();
        file.set_len(byte_len as u64).unwrap();
        let pool = self
            .shm
            .create_pool(file.as_fd(), byte_len, &self.queue.handle(), ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            &self.queue.handle(),
            (),
        );
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.pump();
        buffer.destroy();
        pool.destroy();
    }
    fn window(&mut self) -> (WindowId, wl_surface::WlSurface) {
        let surface = self.compositor.create_surface(&self.queue.handle(), ());
        let xdg = self.xdg.get_xdg_surface(&surface, &self.queue.handle(), ());
        let _toplevel = xdg.get_toplevel(&self.queue.handle(), ());
        surface.commit();
        self.pump();
        let native = self.state.native.runtime.pending_toplevels.pop().unwrap();
        let win = self.state.setup_managed_window(native);
        add_client(
            &mut self.state.wm.core.state.model,
            self.outputs[0].2,
            Client {
                win,
                geo: Rect::new(0, 0, 200, 200),
                tags: TagMask::single(1).unwrap(),
                ..Client::default()
            },
        );
        self.state.map_window_in_space(win);
        self.attach(&surface);
        (win, surface)
    }
}

impl Fixture {
    fn managed_toplevel(
        &mut self,
        geometry: Rect,
        parent: Option<&xdg_toplevel::XdgToplevel>,
    ) -> (
        WindowId,
        wl_surface::WlSurface,
        xdg_surface::XdgSurface,
        xdg_toplevel::XdgToplevel,
        Option<xdg_dialog_v1::XdgDialogV1>,
    ) {
        let qh = self.queue.handle();
        let surface = self.compositor.create_surface(&qh, ());
        let xdg = self.xdg.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        let dialog = parent.map(|parent| {
            toplevel.set_parent(Some(parent));
            let dialog = self.dialogs.get_xdg_dialog(&toplevel, &qh, ());
            dialog.set_modal();
            dialog
        });
        surface.commit();
        self.pump();
        self.attach_sized(&surface, geometry.w, geometry.h);
        drain_command_queue(&mut self.state);
        drain_command_queue(&mut self.state);
        let win = self.state.focused_window().unwrap();
        let window = self.state.native.find_window(win).unwrap();
        // Fix the test geometry without depending on which layout is configured.
        self.state.wm.core.state.model.client_mut(win).unwrap().geo = geometry;
        self.state
            .native
            .space
            .map_element(window.clone(), (geometry.x, geometry.y), false);
        (win, surface, xdg, toplevel, dialog)
    }

    fn move_pointer(&mut self, x: f64, y: f64) {
        self.motion(PointerMotionCommand::Absolute {
            x,
            y,
            time: InputTime::now(),
        });
    }

    fn client_button(&mut self, state: ButtonState) {
        self.state
            .native
            .push_command(WmCommand::PointerButton(PointerButtonCommand {
                code: 0x110, // BTN_LEFT
                state,
                time: InputTime::now(),
            }));
        drain_command_queue(&mut self.state);
        self.pump();
    }

    fn click(&mut self, x: f64, y: f64) {
        self.move_pointer(x, y);
        self.client_button(ButtonState::Pressed);
        self.client_button(ButtonState::Released);
    }

    fn motion(&mut self, command: PointerMotionCommand) {
        let pointer = self.state.native.seat.get_pointer().unwrap();
        let keyboard = self.state.native.seat.get_keyboard().unwrap();
        process_pointer_motion_command(&mut self.state, &pointer, &keyboard, command);
        self.pump();
        self.pump(); // process the client's set_cursor response to enter
    }
    fn refresh(&mut self) {
        self.motion(PointerMotionCommand::Refresh {
            time: InputTime::now(),
        });
    }
    fn relative(&mut self) {
        self.motion(PointerMotionCommand::Relative {
            dx: 1.0,
            dy: 0.0,
            dx_unaccel: 1.0,
            dy_unaccel: 0.0,
            time: InputTime::now(),
        });
    }
    fn lock(
        &mut self,
        surface: &wl_surface::WlSurface,
        lifetime: zwp_pointer_constraints_v1::Lifetime,
    ) -> zwp_locked_pointer_v1::ZwpLockedPointerV1 {
        let lock = self.constraints.lock_pointer(
            surface,
            &self.pointer,
            None,
            lifetime,
            &self.queue.handle(),
            (),
        );
        self.pump();
        lock
    }
}

#[test]
fn stationary_pointer_refresh_does_not_echo_duplicate_motion() {
    let mut f = Fixture::new(1);
    f.window();
    f.move_pointer(50.0, 50.0);
    f.move_pointer(100.0, 100.0);
    let motions = f.events.motions;
    assert!(motions > 0, "real pointer movement must carry motion");

    f.refresh();

    assert_eq!(
        f.events.motions, motions,
        "a refresh without pointer or surface movement must not resend wl_pointer.motion"
    );
}

#[test]
fn stationary_pointer_refresh_still_enters_a_surface_that_appears_under_it() {
    let mut f = Fixture::new(1);
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    assert_eq!(f.events.enters, 0);

    f.window();
    f.refresh();

    assert_eq!(
        f.events.enters, 1,
        "a scene-change refresh must deliver enter to a new surface under the cursor"
    );
}

#[test]
fn stationary_pointer_refresh_after_surface_movement_still_sends_motion() {
    let mut f = Fixture::new(1);
    let (win, _) = f.window();
    f.move_pointer(50.0, 50.0);
    f.move_pointer(100.0, 100.0);
    let motions = f.events.motions;

    let window = f.state.native.find_window(win).unwrap().clone();
    f.state.native.space.map_element(window, (40, 0), false);
    f.refresh();

    assert_eq!(
        f.events.motions,
        motions + 1,
        "moving a surface under a stationary pointer must deliver new surface-local coordinates"
    );
}

#[test]
fn native_modal_dialog_receives_clicks_inside_its_surface() {
    let mut f = Fixture::new(1);
    let (parent, parent_surface, _, parent_toplevel, _) =
        f.managed_toplevel(Rect::new(0, 0, 200, 200), None);
    let (dialog, dialog_surface, _, _, _) =
        f.managed_toplevel(Rect::new(60, 60, 80, 80), Some(&parent_toplevel));
    assert_eq!(
        f.state
            .wm
            .core
            .state
            .model
            .client(dialog)
            .unwrap()
            .transient_for,
        Some(parent)
    );
    f.click(30.0, 30.0);
    assert_eq!(&f.events.presses.last().unwrap().1, &parent_surface);
    assert_eq!(f.events.presses.len(), 1);
    f.click(100.0, 100.0);
    assert_eq!(&f.events.presses.last().unwrap().1, &dialog_surface);
    assert_eq!(f.events.presses.len(), 2);
    assert!(f.state.is_seat_focused_on(dialog));
}

#[test]
fn native_modal_dialog_keeps_keyboard_focus_when_parent_is_clicked() {
    let mut f = Fixture::new(1);
    f.state.wm.core.state.config.window.focus_follows_mouse =
        crate::types::FocusFollowsMouseMode::Off;
    let (parent, _, _, parent_toplevel, _) = f.managed_toplevel(Rect::new(0, 0, 200, 200), None);
    let (dialog, _, _, _, modal_hint) =
        f.managed_toplevel(Rect::new(60, 60, 80, 80), Some(&parent_toplevel));
    let modal_hint = modal_hint.unwrap();
    assert!(f.state.is_seat_focused_on(dialog), "initial dialog focus");

    f.move_pointer(30.0, 30.0);
    assert!(f.state.is_seat_focused_on(dialog), "focus before press");
    f.client_button(ButtonState::Pressed);
    assert!(
        f.state.is_seat_focused_on(dialog),
        "clicking the exposed parent moved keyboard focus away from the modal dialog (parent focused: {})",
        f.state.is_seat_focused_on(parent),
    );
    f.client_button(ButtonState::Released);

    modal_hint.unset_modal();
    f.pump();
    drain_command_queue(&mut f.state);
    f.click(30.0, 30.0);
    assert!(f.state.is_seat_focused_on(parent));

    modal_hint.set_modal();
    f.pump();
    drain_command_queue(&mut f.state);
    assert!(f.state.is_seat_focused_on(dialog));

    modal_hint.destroy();
    f.pump();
    drain_command_queue(&mut f.state);
    f.click(30.0, 30.0);
    assert!(f.state.is_seat_focused_on(parent));
}

#[test]
fn grabbed_xdg_popup_receives_clicks_over_its_parent() {
    let mut f = Fixture::new(1);
    let (_, parent_surface, parent_xdg, _, _) = f.managed_toplevel(Rect::new(0, 0, 200, 200), None);
    f.move_pointer(30.0, 30.0);
    f.client_button(ButtonState::Pressed);
    let (serial, target) = f.events.presses.last().unwrap();
    assert_eq!(target, &parent_surface);

    let qh = f.queue.handle();
    let popup_surface = f.compositor.create_surface(&qh, ());
    let popup_xdg = f.xdg.get_xdg_surface(&popup_surface, &qh, ());
    let positioner = f.xdg.create_positioner(&qh, ());
    positioner.set_size(60, 60);
    positioner.set_anchor_rect(60, 60, 10, 10);
    positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let popup = popup_xdg.get_popup(Some(&parent_xdg), &positioner, &qh, ());
    popup.grab(&f.seat, *serial);
    popup_surface.commit();
    f.pump();
    f.attach_sized(&popup_surface, 60, 60);
    assert!(f.state.native.pointer.is_grabbed());
    f.client_button(ButtonState::Released);

    f.click(90.0, 90.0);
    assert_eq!(f.events.presses.len(), 2);
    assert_eq!(&f.events.presses.last().unwrap().1, &popup_surface);
}

#[test]
fn floating_resize_cursor_follows_outward_motion_and_clears_beyond_the_band() {
    use crate::backend::wayland::input::pointer::button::{
        PointerButtonInput, handle_pointer_button,
    };

    let mut f = Fixture::new(2);
    let (win, _) = f.window();
    f.state.wm.core.state.model.client_mut(win).unwrap().mode = ClientMode::floating();

    for (x, cursor) in [
        (240.0, None),
        (210.0, None),
        (190.0, None),
        (210.0, Some(CursorIcon::EResize)),
        (240.0, None),
        (210.0, None),
        (190.0, None),
        (210.0, Some(CursorIcon::EResize)),
    ] {
        f.motion(PointerMotionCommand::Absolute {
            x,
            y: 115.0,
            time: InputTime::now(),
        });
        assert_eq!(
            f.state.native.cursor_icon_override, cursor,
            "pointer x = {x}"
        );
    }

    let pointer = f.state.native.seat.get_pointer().unwrap();
    let keyboard = f.state.native.seat.get_keyboard().unwrap();
    handle_pointer_button(
        &mut f.state,
        &pointer,
        &keyboard,
        PointerButtonInput {
            event: PointerButtonCommand {
                code: 0x110, // BTN_LEFT
                state: ButtonState::Pressed,
                time: InputTime::now(),
            },
            location: Point::from((210.0, 115.0)),
        },
    );
    assert_eq!(
        f.state
            .wm
            .core
            .state
            .interaction
            .pointer
            .projection()
            .active_resize_window,
        Some(win)
    );
}

#[test]
fn game_lock_recovers_after_leaving_and_returning_to_a_tag() {
    let mut f = Fixture::new(1);
    let (win, surface) = f.window();
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    let _lock = f.lock(&surface, zwp_pointer_constraints_v1::Lifetime::Persistent);
    assert_eq!(f.events.locks, 1);
    assert_eq!(
        f.state.native.cursor_image_status,
        CursorImageStatus::Hidden
    );
    f.relative();
    let before = f.events.relative;
    assert!(before > 0);
    let monitor = f.outputs[0].2;
    f.state
        .wm
        .core
        .state
        .model
        .monitor_mut(monitor)
        .unwrap()
        .set_selected_tags(TagMask::single(2).unwrap());
    f.state.ctx().apply_window_state_plan();
    f.state.sync_space();
    f.refresh();
    assert_eq!(f.events.unlocks, 1);
    assert!(
        f.state
            .native
            .seat
            .get_pointer()
            .unwrap()
            .current_focus()
            .is_none()
    );
    f.state
        .wm
        .core
        .state
        .model
        .monitor_mut(monitor)
        .unwrap()
        .set_selected_tags(TagMask::single(1).unwrap());
    f.state.ctx().apply_window_state_plan();
    f.state.sync_space();
    f.state.focus_window(win, None);
    let root = f
        .state
        .native
        .find_window(win)
        .unwrap()
        .wl_surface()
        .unwrap()
        .into_owned();
    let pointer = f.state.native.seat.get_pointer().unwrap();
    assert!(
        !with_pointer_constraint(&root, &pointer, |c| c.unwrap().is_active()),
        "keyboard focus must not activate a lock before pointer enter"
    );
    // The very first device event must restore enter, activation, and relative
    // delivery. A subsequent refresh cannot be required to unstrand the lock.
    f.relative();
    assert_eq!(f.events.enters, 2);
    assert_eq!(f.events.locks, 2);
    assert_eq!(f.events.relative, before + 1);
    assert_eq!(
        f.state.native.cursor_image_status,
        CursorImageStatus::Hidden
    );
    assert!(pointer.current_focus().is_some());
    let location = f.state.native.runtime.pointer_location;
    f.relative();
    assert_eq!(f.state.native.runtime.pointer_location, location);
    assert_eq!(f.events.relative, before + 2);
}

#[test]
fn a_constraint_on_another_surface_of_the_same_client_waits_for_pointer_enter() {
    let mut f = Fixture::new(1);
    let (first, _) = f.window();
    let (second, surface) = f.window();
    let second_window = f.state.native.find_window(second).unwrap().clone();
    // Both surfaces stay mapped to exercise the same-client activation gate;
    // XWayland's distinct X11 windows all share one Wayland connection.
    f.state.wm.core.state.model.client_mut(second).unwrap().geo = Rect::new(250, 0, 200, 200);
    f.state
        .native
        .space
        .map_element(second_window, (250, 0), false);
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    let _lock = f.lock(&surface, zwp_pointer_constraints_v1::Lifetime::Persistent);
    assert_eq!(f.events.locks, 0);
    f.state.focus_window(second, None);
    f.pump();
    assert_eq!(f.events.locks, 0);
    assert!(f.state.is_seat_focused_on(second));
    assert_ne!(first, second);
}

/// Models the XWayland grab: reject focus changes and re-anchor the keyboard
/// to the grab owner on the next key event.
struct StickyGrab(GrabStartData<WaylandState>);
impl KeyboardGrab<WaylandState> for StickyGrab {
    fn input(
        &mut self,
        state: &mut WaylandState,
        handle: &mut KeyboardInnerHandle<'_, WaylandState>,
        key: Keycode,
        pressed: KeyState,
        modifiers: Option<ModifiersState>,
        serial: Serial,
        time: InputTime,
    ) {
        handle.set_focus(state, self.0.focus.clone(), serial);
        handle.input(state, key, pressed, modifiers, serial, time);
    }
    fn input_repeat(
        &mut self,
        state: &mut WaylandState,
        handle: &mut KeyboardInnerHandle<'_, WaylandState>,
        keycode: Keycode,
        serial: Serial,
        time: InputTime,
    ) {
        handle.set_focus(state, self.0.focus.clone(), serial);
        handle.input_repeat(state, keycode, serial, time);
    }
    fn set_focus(
        &mut self,
        _: &mut WaylandState,
        _: &mut KeyboardInnerHandle<'_, WaylandState>,
        _: Option<KeyboardFocusTarget>,
        _: Serial,
    ) {
    }
    fn start_data(&self) -> &GrabStartData<WaylandState> {
        &self.0
    }
    fn unset(&mut self, _: &mut WaylandState) {}
}

impl Fixture {
    fn grab_keyboard(&mut self, win: WindowId) {
        self.state.focus_window(win, None);
        let keyboard = self.state.native.seat.get_keyboard().unwrap();
        keyboard.set_grab(
            &mut self.state,
            StickyGrab(GrabStartData {
                focus: keyboard.current_focus(),
            }),
            SERIAL_COUNTER.next_serial(),
        );
        assert!(keyboard.is_grabbed());
    }
    fn key(&mut self) {
        let keyboard = self.state.native.seat.get_keyboard().unwrap();
        keyboard.input::<(), _>(
            &mut self.state,
            Keycode::from(38u32),
            KeyState::Pressed,
            SERIAL_COUNTER.next_serial(),
            InputTime::now(),
            |_, _, _| smithay::input::keyboard::FilterResult::Forward,
        );
    }
}

#[test]
fn leaving_a_game_for_an_empty_tag_cancels_its_keyboard_grab() {
    let mut f = Fixture::new(1);
    let (game, _) = f.window();
    f.grab_keyboard(game);
    f.state.clear_seat_focus();
    let keyboard = f.state.native.seat.get_keyboard().unwrap();
    assert!(!keyboard.is_grabbed());
    assert!(keyboard.current_focus().is_none());
    f.key();
    assert!(
        keyboard.current_focus().is_none(),
        "the next key must not restore the hidden game"
    );
    f.state.focus_window(game, None);
    f.key();
    assert!(f.state.is_seat_focused_on(game));
}

#[test]
fn a_floating_overlay_can_take_the_keyboard_from_a_grabbed_game() {
    let mut f = Fixture::new(1);
    let (game, _) = f.window();
    let (dialog, _) = f.window();
    f.state
        .wm
        .core
        .state
        .model
        .client_mut(dialog)
        .unwrap()
        .set_mode_for_test(ClientMode::floating());
    f.grab_keyboard(game);
    let target = KeyboardFocusTarget::Window(f.state.native.find_window(dialog).unwrap().clone());
    f.state
        .set_keyboard_focus(Some(target), SERIAL_COUNTER.next_serial());
    f.key();
    assert!(f.state.is_seat_focused_on(dialog));
    f.state.focus_window(game, None);
    f.key();
    assert!(f.state.is_seat_focused_on(game));
}

#[test]
fn popup_navigation_preserves_the_existing_grab() {
    let mut f = Fixture::new(1);
    let (game, _) = f.window();
    let (popup, _) = f.window();
    f.grab_keyboard(game);
    let target = KeyboardFocusTarget::Window(f.state.native.find_window(popup).unwrap().clone());
    f.state
        .set_popup_keyboard_focus(Some(target), SERIAL_COUNTER.next_serial());
    assert!(f.state.native.seat.get_keyboard().unwrap().is_grabbed());
}

#[test]
fn a_hidden_game_cursor_does_not_leak_into_a_floating_window() {
    let mut f = Fixture::new(1);
    let (_, surface) = f.window();
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    let _lock = f.lock(&surface, zwp_pointer_constraints_v1::Lifetime::Persistent);
    assert_eq!(
        f.state.native.cursor_image_status,
        CursorImageStatus::Hidden
    );
    f.events.show_cursor = true;
    let (dialog, _) = f.window();
    f.state
        .wm
        .core
        .state
        .model
        .client_mut(dialog)
        .unwrap()
        .set_mode_for_test(ClientMode::floating());
    f.state
        .native
        .space
        .raise_element(&f.state.native.find_window(dialog).unwrap().clone(), false);
    f.refresh();
    assert_eq!(f.events.unlocks, 1);
    assert_eq!(
        f.state.native.cursor_image_status,
        CursorImageStatus::default_named()
    );
}

impl Fixture {
    fn button(&mut self, state: smithay::backend::input::ButtonState) {
        let pointer = self.state.native.pointer.clone();
        pointer.button(
            &mut self.state,
            &smithay::input::pointer::ButtonEvent {
                button: 0x110,
                state,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(&mut self.state);
        self.pump();
        self.pump();
    }
}

#[test]
fn relative_motion_preserves_focus_when_a_pointer_grab_restores_it() {
    use smithay::backend::input::ButtonState;

    let mut f = Fixture::new(1);
    let (_, surface) = f.window();
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    let _lock = f.lock(&surface, zwp_pointer_constraints_v1::Lifetime::Persistent);
    f.button(ButtonState::Pressed);
    f.relative();
    let pointer = f.state.native.pointer.clone();
    pointer.unset_grab(&mut f.state, SERIAL_COUNTER.next_serial(), InputTime::now());
    f.button(ButtonState::Released);
    assert!(f.state.native.pointer.current_focus().is_some());
    assert_eq!(f.events.unlocks, 0);
    let location = f.state.native.runtime.pointer_location;
    let before = f.events.relative;
    f.relative();
    assert_eq!(f.state.native.runtime.pointer_location, location);
    assert_eq!(f.events.relative, before + 1);
}

#[test]
fn pointer_grab_activates_a_constraint_only_when_its_owner_receives_enter() {
    use smithay::backend::input::ButtonState;

    let mut f = Fixture::new(1);
    let (first, _) = f.window();
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    f.button(ButtonState::Pressed);
    let (second, surface) = f.window();
    f.state
        .native
        .space
        .raise_element(&f.state.native.find_window(second).unwrap().clone(), false);
    let _lock = f.lock(&surface, zwp_pointer_constraints_v1::Lifetime::Persistent);
    f.relative();
    assert_eq!(f.events.enters, 1);
    assert_eq!(f.events.locks, 0);
    assert_eq!(
        f.state.native.pointer.current_focus().unwrap().wl_surface(),
        f.state.native.find_window(first).unwrap().wl_surface()
    );

    // Restoring focus on grab cancellation delivers enter internally, outside
    // the WM motion path. Activate at that boundary without another device event.
    let pointer = f.state.native.pointer.clone();
    pointer.unset_grab(&mut f.state, SERIAL_COUNTER.next_serial(), InputTime::now());
    f.button(ButtonState::Released);
    assert_eq!(f.events.enters, 2);
    assert_eq!(f.events.locks, 1);
    assert_eq!(
        f.state.native.pointer.current_focus().unwrap().wl_surface(),
        f.state.native.find_window(second).unwrap().wl_surface()
    );
}

#[test]
fn pointer_callbacks_activate_constraints_using_surface_local_coordinates() {
    let mut f = Fixture::new(1);
    let (win, surface) = f.window();
    let window = f.state.native.find_window(win).unwrap().clone();
    let root = window.wl_surface().unwrap().into_owned();
    f.state.native.space.map_element(window, (50, 50), false);
    f.state.wm.core.state.model.client_mut(win).unwrap().geo = Rect::new(50, 50, 200, 200);
    let region = f.compositor.create_region(&f.queue.handle(), ());
    region.add(10, 10, 20, 20);
    let _lock = f.constraints.lock_pointer(
        &surface,
        &f.pointer,
        Some(&region),
        zwp_pointer_constraints_v1::Lifetime::Persistent,
        &f.queue.handle(),
        (),
    );
    f.pump();
    assert_eq!(f.events.locks, 0);
    let pointer = f.state.native.pointer.clone();
    // Invoke Smithay directly: touch, buttons, and grab release also use this
    // route without traversing the normal WM motion transaction.
    pointer.motion(
        &mut f.state,
        Some((
            crate::backend::wayland::compositor::PointerFocusTarget::WlSurface(root.clone()),
            Point::from((50.0, 50.0)),
        )),
        &smithay::input::pointer::MotionEvent {
            location: Point::from((90.0, 90.0)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
        },
    );
    f.pump();
    assert_eq!(f.events.enters, 1);
    assert_eq!(f.events.locks, 0);
    pointer.motion(
        &mut f.state,
        Some((
            crate::backend::wayland::compositor::PointerFocusTarget::WlSurface(root),
            Point::from((50.0, 50.0)),
        )),
        &smithay::input::pointer::MotionEvent {
            location: Point::from((65.0, 65.0)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
        },
    );
    pointer.frame(&mut f.state);
    f.pump();
    assert_eq!(f.events.enters, 1);
    assert_eq!(f.events.locks, 1);
}

#[test]
fn relative_motion_keeps_bar_focus_exclusion_when_a_grab_restores_focus() {
    let mut f = Fixture::new(1);
    let _ = f.window();
    f.state.native.runtime.pointer_location = Point::from((100.0, 100.0));
    f.refresh();
    let monitor = f
        .state
        .wm
        .core
        .state
        .model
        .monitor_mut(f.outputs[0].2)
        .unwrap();
    monitor.bar_default_show = true;
    monitor.bar_height = 30;
    f.motion(PointerMotionCommand::Relative {
        dx: 0.0,
        dy: -90.0,
        dx_unaccel: 0.0,
        dy_unaccel: -90.0,
        time: InputTime::now(),
    });
    assert!(f.state.native.pointer.current_focus().is_none());
    let pointer = f.state.native.pointer.clone();
    pointer.unset_grab(&mut f.state, SERIAL_COUNTER.next_serial(), InputTime::now());
    assert!(
        pointer.current_focus().is_none(),
        "relative motion must retain the resolved target, including compositor exclusions"
    );
}

#[test]
fn refresh_corrects_surface_origin_after_direct_motion() {
    let mut f = Fixture::new(1);
    let (win, _) = f.window();
    f.move_pointer(80.0, 80.0);
    let root = f
        .state
        .native
        .find_window(win)
        .unwrap()
        .wl_surface()
        .unwrap()
        .into_owned();
    let pointer = f.state.native.pointer.clone();
    assert_eq!(
        pointer
            .current_focus()
            .unwrap()
            .wl_surface()
            .unwrap()
            .as_ref(),
        &root
    );

    pointer.motion(
        &mut f.state,
        Some((
            crate::backend::wayland::compositor::PointerFocusTarget::WlSurface(root),
            Point::from((10.0, 10.0)),
        )),
        &smithay::input::pointer::MotionEvent {
            location: Point::from((80.0, 80.0)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
        },
    );
    pointer.frame(&mut f.state);
    f.pump();
    let motions_before_refresh = f.events.motions;
    f.refresh();
    assert_eq!(f.events.motions, motions_before_refresh + 1);
}

#[test]
fn initial_maximize_uses_normal_floating_geometry_on_restore() {
    let mut f = Fixture::new(1);
    let monitor = f.outputs[0].2;
    let mon = f.state.wm.core.state.model.monitor_mut(monitor).unwrap();
    mon.per_tag_state().presentation = crate::layouts::PresentationMode::Floating;
    let work = mon.work_rect();
    let qh = f.queue.handle();
    let surface = f.compositor.create_surface(&qh, ());
    let xdg = f.xdg.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_maximized();
    surface.commit();
    f.pump();
    assert_eq!(f.events.configured_size, (work.w, work.h));
    f.attach_sized(&surface, work.w, work.h);
    drain_command_queue(&mut f.state);
    drain_command_queue(&mut f.state);
    let win = f.state.focused_window().unwrap();
    toplevel.unset_maximized();
    f.pump();
    drain_command_queue(&mut f.state);
    let client = f.state.wm.core.state.model.client(win).unwrap();
    assert!(!client.mode().is_maximized());
    assert!(
        client.geo.w < work.w - 20 && client.geo.h < work.h - 20,
        "restored to {:?}",
        client.geo
    );
}
