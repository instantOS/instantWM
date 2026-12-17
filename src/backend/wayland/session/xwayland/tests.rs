use super::*;
use smithay::reexports::calloop::EventLoop;
use std::sync::mpsc;
use x11rb::{
    connection::Connection,
    properties::{WmSizeHints, WmSizeHintsSpecification},
    protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, CreateWindowAux,
        EventMask, PropMode, WindowClass,
    },
    wrapper::ConnectionExt as _,
};

type Loop = EventLoop<'static, WaylandState>;

fn drive_until(
    event_loop: &mut Loop,
    state: &mut WaylandState,
    timeout: Duration,
    mut done: impl FnMut(&WaylandState) -> bool,
) {
    let deadline = Instant::now() + timeout;
    while !done(state) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Xwayland lifecycle transition"
        );
        event_loop
            .dispatch(Some(Duration::from_millis(10)), state)
            .unwrap();
        state.native.display_handle.flush_clients().unwrap();
        crate::backend::wayland::runtime::dispatch::drain_command_queue(state);
    }
}

fn pending_connection(
    display: &str,
) -> mpsc::Receiver<Result<x11rb::rust_connection::RustConnection, x11rb::errors::ConnectError>> {
    let display = display.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = x11rb::connect(Some(&display)).map(|(conn, _)| conn);
        let _ = tx.send(result);
    });
    rx
}

fn finish_connect(
    event_loop: &mut Loop,
    state: &mut WaylandState,
    rx: mpsc::Receiver<Result<x11rb::rust_connection::RustConnection, x11rb::errors::ConnectError>>,
) -> x11rb::rust_connection::RustConnection {
    let mut result = None;
    drive_until(event_loop, state, Duration::from_secs(10), |_| {
        result = rx.try_recv().ok();
        result.is_some()
    });
    result.unwrap().unwrap()
}

fn connect(
    event_loop: &mut Loop,
    state: &mut WaylandState,
    display: &str,
) -> x11rb::rust_connection::RustConnection {
    finish_connect(event_loop, state, pending_connection(display))
}

#[test]
fn reserving_a_display_starts_no_server_and_drop_releases_the_address() {
    let (mut event_loop, mut state) = crate::test_support::new_compositor();
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let display = XWaylandDisplay::new(None, true).unwrap();
    let number = display.display_number();
    XWaylandSession::reserve(&mut state, display).unwrap();
    for _ in 0..5 {
        event_loop
            .dispatch(Some(Duration::ZERO), &mut state)
            .unwrap();
    }
    assert!(
        state
            .native
            .xwayland_session
            .as_ref()
            .unwrap()
            .server
            .is_none()
    );
    assert!(state.native.xwm.is_none());
    assert_eq!(state.native.xdisplay, Some(number));
    drop(state.native.xwayland_session.take());
    assert!(XWaylandDisplay::new(Some(number), true).is_ok());
}

#[test]
#[ignore = "requires Xwayland; runs an isolated headless server"]
fn floating_window_honors_client_position_and_decoration_requests() {
    use crate::types::{ClientPlacement, Rect, Size};

    let (mut event_loop, mut state) = crate::test_support::new_compositor();
    state
        .native
        .create_output("TEST", Size::new(1920, 1080), None);
    state.wm.core.state.model.monitors.push(
        crate::test_support::MonitorBuilder::new()
            .monitor_rect(Rect::new(0, 0, 1920, 1080))
            .build(),
    );
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let display = XWaylandDisplay::new(None, true).unwrap();
    let address = format!(":{}", display.display_number());
    XWaylandSession::reserve(&mut state, display).unwrap();
    let conn = connect(&mut event_loop, &mut state, &address);
    let root = conn.setup().roots[0].root;
    let window = conn.generate_id().unwrap();
    let motif = conn
        .intern_atom(false, b"_MOTIF_WM_HINTS")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    conn.create_window(
        0,
        window,
        root,
        0,
        33,
        420,
        160,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    WmSizeHints {
        position: Some((WmSizeHintsSpecification::UserSpecified, 0, 33)),
        min_size: Some((420, 160)),
        max_size: Some((420, 160)),
        ..WmSizeHints::new()
    }
    .set_normal_hints(&conn, window)
    .unwrap();
    let decoration_flag = crate::backend::x11::constants::MWM_HINTS_DECORATIONS;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        motif,
        motif,
        &[decoration_flag, 0, 0, 0, 0],
    )
    .unwrap();
    conn.map_window(window).unwrap();
    conn.flush().unwrap();

    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.native
            .window_id_for_x11_window(window)
            .is_some_and(|win| s.wm.core.state.model.client(win).is_some())
    });
    let win = state.native.window_id_for_x11_window(window).unwrap();
    let client = state.wm.core.state.model.client(win).unwrap();
    assert_eq!(client.placement(), ClientPlacement::Floating);
    assert_eq!(client.border_width, 0);
    assert_eq!(client.old_border_width, 0);

    let target = Rect::new(1162, 92, 420, 160);
    conn.configure_window(window, &ConfigureWindowAux::new().x(target.x).y(target.y))
        .unwrap();
    conn.flush().unwrap();
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.wm.core
            .state
            .model
            .client(win)
            .is_some_and(|client| client.geo == target)
    });
    let actual = conn
        .translate_coordinates(window, root, 0, 0)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(
        (i32::from(actual.dst_x), i32::from(actual.dst_y)),
        (target.x, target.y)
    );

    let decorations = crate::backend::x11::constants::MWM_DECOR_ALL;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        motif,
        motif,
        &[decoration_flag, 0, decorations, 0, 0],
    )
    .unwrap();
    conn.flush().unwrap();
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.wm.core.state.model.client(win).is_some_and(|client| {
            client.border_width == s.wm.core.state.config.window.border_width_px
        })
    });
}

#[test]
#[ignore = "requires Xwayland; runs an isolated headless server"]
fn lazy_start_idle_shutdown_and_crash_recovery_keep_the_same_display() {
    let (mut event_loop, mut state) = crate::test_support::new_compositor();
    state
        .native
        .create_output("TEST", crate::types::Size::new(1024, 768), None);
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let display = XWaylandDisplay::new(None, true).unwrap();
    let number = display.display_number();
    XWaylandSession::reserve(&mut state, display).unwrap();
    let address = format!(":{number}");
    smithay::wayland::selection::data_device::set_data_device_selection(
        &state.native.display_handle,
        &state.native.seat,
        vec!["text/plain".into()],
        (),
    );
    let first = pending_connection(&address);
    let second = pending_connection(&address);
    let first = finish_connect(&mut event_loop, &mut state, first);
    let second = finish_connect(&mut event_loop, &mut state, second);
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.native.xwm.is_some()
    });
    // A selection that existed before startup must be offered to X11 clients.
    let clipboard = first
        .intern_atom(false, b"CLIPBOARD")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        first
            .get_selection_owner(clipboard)
            .unwrap()
            .reply()
            .unwrap()
            .owner
            != x11rb::NONE
    });
    assert_eq!(
        state.native.xwayland_session.as_ref().unwrap().generation,
        1
    );
    assert!(state.native.xwm.is_some());
    // A client without windows must keep Xwayland alive beyond its idle timeout.
    drive_until(&mut event_loop, &mut state, Duration::from_secs(15), |s| {
        s.native
            .xwayland_session
            .as_ref()
            .unwrap()
            .server
            .as_ref()
            .unwrap()
            .started
            .elapsed()
            > Duration::from_secs(11)
    });
    assert!(state.native.xwm.is_some());
    drop(first);
    drop(second);
    drive_until(&mut event_loop, &mut state, Duration::from_secs(15), |s| {
        s.native.xwayland_session.as_ref().unwrap().server.is_none()
    });
    assert_eq!(state.native.xdisplay, Some(number));
    let client = connect(&mut event_loop, &mut state, &address);
    let generation = state.native.xwayland_session.as_ref().unwrap().generation;
    assert_eq!(generation, 2);
    // Verify an override-redirect launcher maps and is removed on server death.
    let root = client.setup().roots[0].root;
    let window = client.generate_id().unwrap();
    client
        .create_window(
            0,
            window,
            root,
            0,
            0,
            500,
            30,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().override_redirect(1),
        )
        .unwrap();
    client.map_window(window).unwrap();
    client.flush().unwrap();
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.native.space.elements().any(|w| w.x11_surface().is_some())
    });
    let pidfd = {
        let server = state
            .native
            .xwayland_session
            .as_ref()
            .unwrap()
            .server
            .as_ref()
            .unwrap();
        server
            .client
            .get_data::<smithay::xwayland::XWaylandClientData>()
            .and_then(|data| data.pidfd())
            .expect("pidfd for the Xwayland child")
            .try_clone_to_owned()
            .expect("clone the Xwayland pidfd")
    };
    // Kill through the pidfd Smithay opened for the child at spawn.
    // SO_PEERCRED cannot identify Xwayland: Smithay creates the socketpair in
    // this process and the child merely inherits one end, so peer credentials
    // would name this test process, not Xwayland.
    assert!(rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL).is_ok());
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.native.xwayland_session.as_ref().unwrap().server.is_none()
    });
    assert!(
        !state
            .native
            .space
            .elements()
            .any(|w| w.x11_surface().is_some())
    );
    assert!(state.native.xwm.is_none());
    assert_eq!(state.native.xdisplay, Some(number));
    drop(client);
    let replacement = connect(&mut event_loop, &mut state, &address);
    assert_eq!(
        state.native.xwayland_session.as_ref().unwrap().generation,
        3
    );
    // A delayed callback from the old process cannot tear down the replacement.
    stop(&mut state, generation, true);
    assert!(state.native.xwm.is_some());
    drop(replacement);
}

fn headless_xwayland_with_selected_tag(
    selected_tag: usize,
) -> (
    Loop,
    WaylandState,
    x11rb::rust_connection::RustConnection,
    u32,
    crate::types::MonitorId,
) {
    use crate::types::{Rect, Size, TagMask};
    let (mut event_loop, mut state) = crate::test_support::new_compositor();
    state
        .native
        .create_output("TEST", Size::new(1920, 1080), None);
    state.wm.core.state.model.tags.num_tags = 4;
    let monitor = state.wm.core.state.model.monitors.push(
        crate::test_support::MonitorBuilder::new()
            .monitor_rect(Rect::new(0, 0, 1920, 1080))
            .bar(0, false)
            .tag_count(4)
            .selected_tags(TagMask::single(selected_tag).unwrap())
            .build(),
    );
    state.wm.core.state.model.monitors.set_selected(monitor);
    std::fs::create_dir_all("/tmp/.X11-unix").unwrap();
    let display = XWaylandDisplay::new(None, true).unwrap();
    let address = format!(":{}", display.display_number());
    XWaylandSession::reserve(&mut state, display).unwrap();
    let conn = connect(&mut event_loop, &mut state, &address);
    let root = conn.setup().roots[0].root;
    (event_loop, state, conn, root, monitor)
}

fn desktop_atom(conn: &x11rb::rust_connection::RustConnection) -> u32 {
    conn.intern_atom(false, b"_NET_WM_DESKTOP")
        .unwrap()
        .reply()
        .unwrap()
        .atom
}

fn desktop_property(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    atom: u32,
) -> Option<u32> {
    let reply = conn
        .get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    (reply.type_ != x11rb::NONE)
        .then(|| reply.value32().and_then(|mut values| values.next()))
        .flatten()
}

fn map_x11_window(
    conn: &x11rb::rust_connection::RustConnection,
    root: u32,
    desktop_atom: Option<(u32, u32)>,
) -> u32 {
    let window = conn.generate_id().unwrap();
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        640,
        480,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    if let Some((atom, desktop)) = desktop_atom {
        conn.change_property32(
            PropMode::REPLACE,
            window,
            atom,
            AtomEnum::CARDINAL,
            &[desktop],
        )
        .unwrap();
    }
    conn.map_window(window).unwrap();
    conn.flush().unwrap();
    window
}

fn wait_managed(
    event_loop: &mut Loop,
    state: &mut WaylandState,
    x11_window: u32,
) -> crate::types::WindowId {
    drive_until(event_loop, state, Duration::from_secs(5), |s| {
        s.native
            .window_id_for_x11_window(x11_window)
            .is_some_and(|win| s.wm.core.state.model.client(win).is_some())
    });
    state.native.window_id_for_x11_window(x11_window).unwrap()
}

#[test]
#[ignore = "requires Xwayland; runs an isolated headless server"]
fn initial_desktop_hint_and_outbound_desktop_mirror() {
    use crate::types::TagMask;

    // Selected tag 2: an absent _NET_WM_DESKTOP must not be misread as an
    // explicit desktop 0 request and pull the window to tag 1.
    let (mut event_loop, mut state, conn, root, monitor) = headless_xwayland_with_selected_tag(2);
    let desktop = desktop_atom(&conn);

    let first = map_x11_window(&conn, root, None);
    let first_win = wait_managed(&mut event_loop, &mut state, first);
    assert_eq!(
        state.wm.core.state.model.monitor_of_client(first_win),
        Some(monitor)
    );
    assert_eq!(
        state.wm.core.state.model.client(first_win).unwrap().tags,
        TagMask::single(2).unwrap()
    );
    // Single monitor, four tags: tag 2 mirrors desktop 1.
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, first, desktop) == Some(1)
    });

    // An explicit pre-map request for desktop 3 (monitor 0, tag 4) is honored.
    let second = map_x11_window(&conn, root, Some((desktop, 3)));
    let second_win = wait_managed(&mut event_loop, &mut state, second);
    assert_eq!(
        state.wm.core.state.model.client(second_win).unwrap().tags,
        TagMask::single(4).unwrap()
    );
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, second, desktop) == Some(3)
    });

    // An explicit desktop 0 request is distinguished from an absent hint.
    let third = map_x11_window(&conn, root, Some((desktop, 0)));
    let third_win = wait_managed(&mut event_loop, &mut state, third);
    assert_eq!(
        state.wm.core.state.model.client(third_win).unwrap().tags,
        TagMask::single(1).unwrap()
    );
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, third, desktop) == Some(0)
    });
}

#[test]
#[ignore = "requires Xwayland; runs an isolated headless server"]
fn client_message_moves_window_between_tags_and_sticky() {
    use crate::types::TagMask;

    let (mut event_loop, mut state, conn, root, monitor) = headless_xwayland_with_selected_tag(1);
    let desktop = desktop_atom(&conn);
    let window = map_x11_window(&conn, root, None);
    let win = wait_managed(&mut event_loop, &mut state, window);
    assert_eq!(
        state.wm.core.state.model.client(win).unwrap().tags,
        TagMask::single(1).unwrap()
    );
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, window, desktop) == Some(0)
    });

    let send_desktop_request = |desktop_value: u32| {
        let message = ClientMessageEvent::new(32, window, desktop, [desktop_value, 1, 0, 0, 0]);
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            message,
        )
        .unwrap();
        conn.flush().unwrap();
    };

    send_desktop_request(3);
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.wm.core
            .state
            .model
            .client(win)
            .is_some_and(|client| client.tags == TagMask::single(4).unwrap())
    });
    assert_eq!(
        state.wm.core.state.model.monitor_of_client(win),
        Some(monitor)
    );
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, window, desktop) == Some(3)
    });

    send_desktop_request(u32::MAX);
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.wm.core
            .state
            .model
            .client(win)
            .is_some_and(|client| client.is_sticky)
    });
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, window, desktop) == Some(u32::MAX)
    });

    send_desktop_request(2);
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |s| {
        s.wm.core
            .state
            .model
            .client(win)
            .is_some_and(|client| !client.is_sticky && client.tags == TagMask::single(3).unwrap())
    });
    drive_until(&mut event_loop, &mut state, Duration::from_secs(5), |_| {
        desktop_property(&conn, window, desktop) == Some(2)
    });
}
