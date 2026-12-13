use crate::contexts::WmCtx;
use crate::ipc_types::{IpcCommand, IpcRequest, Response};
use crate::reload::reload_config;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_PENDING_CLIENTS: usize = 128;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const PENDING_CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub mod config;
pub mod general;
pub mod input;
pub mod keybinds;
pub mod keyboard;
pub mod layout;
pub mod mode;
pub mod monitor;
pub mod pending_tmp_rule;
pub mod scratchpad;
pub mod tag;
pub mod test;
pub mod theme;
pub mod window;

pub struct IpcServer {
    listener: UnixListener,
    readiness: IpcReadiness,
    path: PathBuf,
    clients: Vec<PendingClient>,
}

/// Aggregate listener and accepted-client readiness into one event-loop fd.
/// Watching only the listener loses wakeups when request data arrives after accept.
struct IpcReadiness(Arc<OwnedFd>);

impl IpcReadiness {
    fn new(listener: &UnixListener) -> io::Result<Self> {
        let readiness = Self(Arc::new(rustix::event::epoll::create(
            rustix::event::epoll::CreateFlags::CLOEXEC,
        )?));
        readiness.watch(listener)?;
        Ok(readiness)
    }

    fn watch(&self, fd: impl AsFd) -> io::Result<()> {
        rustix::event::epoll::add(
            &self.0,
            fd,
            rustix::event::epoll::EventData::new_u64(0),
            rustix::event::epoll::EventFlags::IN,
        )?;
        Ok(())
    }
}

struct PendingClient {
    stream: UnixStream,
    buffer: Vec<u8>,
    last_activity: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingRead {
    Pending,
    Complete,
    RequestTooLarge,
    Failed,
}

/// Drain every byte currently available from one nonblocking IPC client.
///
/// `instantwmctl` writes the complete request and closes its write half before
/// waiting for a response. Reading through EOF in one event-loop tick is
/// therefore part of the IPC scheduling contract: stopping after the first
/// successful `read` would require an unrelated display event to wake the loop
/// again, which is especially visible on an otherwise-idle X11 session.
fn drain_pending_client(client: &mut PendingClient) -> PendingRead {
    let mut chunk = [0u8; 1024];
    loop {
        match client.stream.read(&mut chunk) {
            Ok(0) => return PendingRead::Complete,
            Ok(n) => {
                client.last_activity = Instant::now();
                client.buffer.extend_from_slice(&chunk[..n]);
                if client.buffer.len() > MAX_REQUEST_BYTES {
                    return PendingRead::RequestTooLarge;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                return PendingRead::Pending;
            }
            Err(_) => return PendingRead::Failed,
        }
    }
}

fn prune_idle_clients(clients: &mut Vec<PendingClient>, now: Instant) {
    clients
        .retain(|client| now.duration_since(client.last_activity) <= PENDING_CLIENT_IDLE_TIMEOUT);
}

impl IpcServer {
    /// Share the readiness fd with the event source, which can outlive the server.
    pub(crate) fn event_fd(&self) -> Arc<OwnedFd> {
        Arc::clone(&self.readiness.0)
    }

    pub fn bind() -> io::Result<Self> {
        let path = get_available_socket_path();
        // The bind override is a launch-time input, not session state that
        // should leak into clients spawned by this compositor.
        unsafe { env::remove_var("INSTANTWM_SOCKET_BIND") };
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        unsafe { env::set_var("INSTANTWM_SOCKET", &path) };
        let readiness = IpcReadiness::new(&listener)?;
        Ok(Self {
            listener,
            readiness,
            path,
            clients: Vec::new(),
        })
    }

    /// Process all pending IPC connections and data. Returns `true` when at least one
    /// command was handled (callers can use this to decide whether to re-render).
    pub fn process_pending(&mut self, ctx: &mut WmCtx<'_>) -> bool {
        let now = Instant::now();
        prune_idle_clients(&mut self.clients, now);

        // 1. Accept new connections
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.clients.len() < MAX_PENDING_CLIENTS
                        && let Ok(()) = stream.set_nonblocking(true)
                        && let Ok(()) = self.readiness.watch(&stream)
                    {
                        self.clients.push(PendingClient {
                            stream,
                            buffer: Vec::new(),
                            last_activity: now,
                        });
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        // 2. Read from existing clients
        let mut handled = false;
        let mut i = 0;
        while i < self.clients.len() {
            match drain_pending_client(&mut self.clients[i]) {
                PendingRead::Complete => {
                    // Client closed their write half (EOF). Process the request.
                    let client = self.clients.remove(i);
                    if self.process_client_request(client, ctx) {
                        handled = true;
                    }
                    // Don't increment i, as we removed the current element.
                }
                PendingRead::Pending => i += 1,
                PendingRead::RequestTooLarge => {
                    let mut client = self.clients.remove(i);
                    let _ = send_response(&mut client.stream, &Response::err("request too large"));
                }
                PendingRead::Failed => {
                    self.clients.remove(i);
                }
            }
        }
        handled
    }

    fn process_client_request(&self, mut client: PendingClient, ctx: &mut WmCtx<'_>) -> bool {
        if client.buffer.is_empty() {
            let _ = send_response(&mut client.stream, &Response::err("empty request"));
            return false;
        }

        let request = match decode_request(&client.buffer) {
            Ok(request) => request,
            Err(error) => {
                let _ = send_response(
                    &mut client.stream,
                    &Response::err(format!("deserialize error: {error}")),
                );
                return false;
            }
        };

        // Validate protocol version (skip if ignore_version is set)
        if let Err(e) = request.validate_version() {
            let _ = send_response(&mut client.stream, &Response::err(e));
            return false;
        }

        let response = handle_command(ctx, request.command);
        let _ = send_response(&mut client.stream, &response);
        true
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn get_available_socket_path() -> PathBuf {
    // Tests and nested sessions need an exact socket so their controller
    // cannot accidentally connect to another compositor while this process
    // silently falls back to a suffixed path.
    if let Some(path) = env::var_os("INSTANTWM_SOCKET_BIND").filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if path.exists() && UnixStream::connect(&path).is_err() {
            let _ = fs::remove_file(&path);
        }
        return path;
    }

    let uid = rustix::process::geteuid().as_raw();
    let mut i = 0;
    loop {
        let path = if i == 0 {
            PathBuf::from(format!("/tmp/instantwm-{}.sock", uid))
        } else {
            PathBuf::from(format!("/tmp/instantwm-{}-{}.sock", uid, i))
        };

        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                i += 1;
                continue;
            } else {
                let _ = fs::remove_file(&path);
            }
        }
        return path;
    }
}

fn decode_request(bytes: &[u8]) -> Result<IpcRequest, String> {
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("request too large".into());
    }
    // Bound allocations from encoded lengths as well as the socket payload.
    // A short malformed request can otherwise claim an arbitrarily large string.
    match bincode::decode_from_slice(
        bytes,
        bincode::config::standard().with_limit::<MAX_REQUEST_BYTES>(),
    ) {
        Ok((request, consumed)) if consumed == bytes.len() => Ok(request),
        Ok(_) => Err("trailing bytes after request".into()),
        Err(_) => serde_json::from_slice(bytes).map_err(|error| error.to_string()),
    }
}

fn send_response(stream: &mut UnixStream, response: &Response) -> io::Result<()> {
    let data = bincode::encode_to_vec(response, bincode::config::standard()).unwrap_or_else(|_| {
        bincode::encode_to_vec(
            Response::err("serialization error"),
            bincode::config::standard(),
        )
        .unwrap()
    });
    match write_all_nonblocking(stream, &data) {
        Ok(()) => stream.flush(),
        Err(err) => {
            log::warn!("dropping IPC client whose response would block: {err}");
            Err(err)
        }
    }
}

/// Write a response without ever waiting for client-controlled backpressure.
///
/// IPC clients are disposable peers of the compositor event loop. If their
/// socket buffer cannot accept a response immediately, the caller drops the
/// stream instead of delaying display and input dispatch.
fn write_all_nonblocking(stream: &mut UnixStream, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "client socket accepted no bytes",
                ));
            }
            Ok(n) => data = &data[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn handle_command(ctx: &mut WmCtx<'_>, cmd: IpcCommand) -> Response {
    if let Some(exit_mode) = ipc_overview_exit(&cmd) {
        crate::overview::exit_overview(ctx, exit_mode);
    }
    match cmd {
        IpcCommand::Status => general::get_status(ctx.core(), ctx.backend_kind()),
        IpcCommand::Reload => match reload_config(ctx) {
            Ok(()) => Response::ok(),
            Err(err) => Response::err(err),
        },
        IpcCommand::RunAction { name, args } => general::run_action(ctx, name, args),
        IpcCommand::PendingTmpRule(cmd) => {
            pending_tmp_rule::handle_pending_tmp_rule(&mut ctx.core_mut().state, cmd)
        }
        IpcCommand::UpdateStatus(text) => general::update_status(&mut ctx.core_mut().bar, text),
        IpcCommand::Monitor(cmd) => monitor::handle_monitor_command(ctx, cmd),
        IpcCommand::Window(cmd) => window::handle_window_command(ctx, cmd),
        IpcCommand::Tag(cmd) => tag::handle_tag_command(ctx, cmd),
        IpcCommand::Scratchpad(cmd) => scratchpad::handle_scratchpad_command(ctx, cmd),
        IpcCommand::Keyboard(cmd) => keyboard::handle_keyboard_command(ctx, cmd),
        IpcCommand::Input(cmd) => input::handle_input_command(ctx, cmd, false),
        IpcCommand::PersistInput(cmd) => input::handle_input_command(ctx, cmd, true),
        IpcCommand::PersistKeyboard(cmd) => keyboard::edit(ctx, cmd, true),
        IpcCommand::PersistConfig(cmd) => config::edit(ctx, cmd, true),
        IpcCommand::PersistMonitor { identifier, config } => {
            monitor::set_monitor_config(ctx, identifier, config, true)
        }
        IpcCommand::LayoutList => layout::list_layouts(&ctx.core().state.model),
        IpcCommand::LayoutStatus => layout::layout_status(&ctx.core().state.model),
        IpcCommand::ListKeybinds => keybinds::list_keybinds(&ctx.core().state.config.bindings),
        IpcCommand::ListModes => mode::list_modes(&ctx.core().state),
        IpcCommand::Wallpaper(path) => general::set_wallpaper(ctx, path),
        IpcCommand::Config(cmd) => config::handle_config_command(ctx, cmd),
        IpcCommand::Test(cmd) => test::handle_test_command(ctx, cmd),
        IpcCommand::GetTheme => theme::get_theme(&ctx.core().state.config),
        IpcCommand::SetTheme(theme) => theme::set_theme(ctx, theme),
        IpcCommand::ListThemes => theme::list_themes(),
    }
}

/// Overview-exit policy for IPC commands that bypass the key/button action
/// machinery. Everything routed through [`crate::actions`] instead follows the
/// Preserve/Cancel/Confirm policy in [`crate::overview::prepare_key_action`]
/// (and its button/named counterparts) — including `RunAction`, which returns
/// `None` here precisely so it delegates to that machinery.
///
/// Keep the two policies aligned: workspace navigation cancels a projection,
/// mutations confirm it, cosmetic queries preserve it. The match below must
/// stay exhaustive over `IpcCommand` so new commands force an explicit decision.
fn ipc_overview_exit(cmd: &IpcCommand) -> Option<crate::overview::ExitMode> {
    use crate::ipc_types::{MonitorCommand, ScratchpadCommand, WindowCommand};
    use crate::overview::ExitMode::{RestorePrevious, ToSelectedWindow};

    match cmd {
        IpcCommand::PersistMonitor { .. } | IpcCommand::Monitor(MonitorCommand::Set { .. }) => {
            Some(RestorePrevious)
        }
        IpcCommand::Window(
            WindowCommand::Resize { .. }
            | WindowCommand::Close { window_id: None }
            | WindowCommand::Focus { .. },
        )
        | IpcCommand::Scratchpad(
            ScratchpadCommand::Create { .. }
            | ScratchpadCommand::Restore {
                name: None,
                window_id: None,
            },
        ) => Some(ToSelectedWindow),

        IpcCommand::Status
        | IpcCommand::Reload
        | IpcCommand::RunAction { .. }
        | IpcCommand::UpdateStatus(_)
        | IpcCommand::Monitor(
            MonitorCommand::List
            | MonitorCommand::Modes { .. }
            | MonitorCommand::Switch { .. }
            | MonitorCommand::Next { .. }
            | MonitorCommand::Prev { .. },
        )
        | IpcCommand::Scratchpad(
            ScratchpadCommand::Status { .. }
            | ScratchpadCommand::Toggle { .. }
            | ScratchpadCommand::Show { .. }
            | ScratchpadCommand::Hide { .. }
            | ScratchpadCommand::Resize { .. }
            | ScratchpadCommand::Restore { name: Some(_), .. }
            | ScratchpadCommand::Restore {
                window_id: Some(_), ..
            },
        )
        | IpcCommand::PersistInput(_)
        | IpcCommand::PersistKeyboard(_)
        | IpcCommand::PersistConfig(_)
        | IpcCommand::Keyboard(_)
        | IpcCommand::Tag(_)
        | IpcCommand::Window(
            WindowCommand::Info { .. }
            | WindowCommand::Close { window_id: Some(_) }
            | WindowCommand::List { .. },
        )
        | IpcCommand::Wallpaper(_)
        | IpcCommand::Input(_)
        | IpcCommand::LayoutList
        | IpcCommand::LayoutStatus
        | IpcCommand::ListModes
        | IpcCommand::Config(_)
        | IpcCommand::Test(_)
        | IpcCommand::PendingTmpRule(_)
        | IpcCommand::GetTheme
        | IpcCommand::SetTheme(_)
        | IpcCommand::ListThemes
        | IpcCommand::ListKeybinds => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestWm as Wm;

    use std::io::Write;
    use std::net::Shutdown;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn request_decoder_accepts_binary_and_json() {
        let request = IpcRequest::new(IpcCommand::GetTheme, false);
        for bytes in [
            bincode::encode_to_vec(&request, bincode::config::standard()).unwrap(),
            serde_json::to_vec(&request).unwrap(),
        ] {
            let decoded = decode_request(&bytes).unwrap();
            assert_eq!(decoded.version, request.version);
            assert!(matches!(decoded.command, IpcCommand::GetTheme));
        }
    }

    #[test]
    fn request_decoder_rejects_impossible_allocations_and_trailing_data() {
        // The first field is a string: this encodes its length, with no payload.
        let bytes = bincode::encode_to_vec(u64::MAX, bincode::config::standard()).unwrap();
        assert!(decode_request(&bytes).is_err());

        let mut bytes = bincode::encode_to_vec(
            IpcRequest::new(IpcCommand::GetTheme, false),
            bincode::config::standard(),
        )
        .unwrap();
        bytes.push(0);
        assert!(decode_request(&bytes).is_err());
    }

    #[test]
    fn monitor_navigation_defers_overview_exit_until_a_switch_succeeds() {
        use crate::ipc_types::MonitorCommand;
        use crate::types::MonitorSelector;

        for command in [
            MonitorCommand::Switch {
                monitor: MonitorSelector::Name("missing".to_owned()),
            },
            MonitorCommand::Next { count: 1 },
            MonitorCommand::Prev { count: 1 },
        ] {
            assert!(ipc_overview_exit(&IpcCommand::Monitor(command)).is_none());
        }
    }

    #[test]
    fn idle_pending_clients_are_pruned_without_dropping_active_clients() {
        let now = Instant::now();
        let (stale_stream, _stale_peer) = UnixStream::pair().unwrap();
        let (active_stream, _active_peer) = UnixStream::pair().unwrap();
        let mut clients = vec![
            PendingClient {
                stream: stale_stream,
                buffer: Vec::new(),
                last_activity: now - PENDING_CLIENT_IDLE_TIMEOUT - Duration::from_millis(1),
            },
            PendingClient {
                stream: active_stream,
                buffer: Vec::new(),
                last_activity: now,
            },
        ];

        prune_idle_clients(&mut clients, now);

        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].last_activity, now);
    }

    #[test]
    fn complete_client_request_is_drained_through_eof_in_one_tick() {
        let (server_stream, mut client_stream) = UnixStream::pair().unwrap();
        server_stream.set_nonblocking(true).unwrap();
        let request = vec![0x5a; 4096];
        client_stream.write_all(&request).unwrap();
        client_stream.shutdown(Shutdown::Write).unwrap();
        let mut client = PendingClient {
            stream: server_stream,
            buffer: Vec::new(),
            last_activity: Instant::now(),
        };

        assert_eq!(drain_pending_client(&mut client), PendingRead::Complete);
        assert_eq!(client.buffer, request);
    }

    fn poll_readiness(
        fd: &impl AsFd,
        timeout: &rustix::time::Timespec,
    ) -> (usize, rustix::event::PollFlags) {
        let mut fds = [rustix::event::PollFd::new(fd, rustix::event::PollFlags::IN)];
        let ready = rustix::event::poll(&mut fds, Some(timeout)).unwrap();
        (ready, fds[0].revents())
    }

    #[test]
    fn accepted_client_data_wakes_the_event_loop() {
        static NEXT_SOCKET: AtomicU64 = AtomicU64::new(0);
        let socket_path = std::env::temp_dir().join(format!(
            "instantwm-ipc-test-{}-{}.sock",
            std::process::id(),
            NEXT_SOCKET.fetch_add(1, Ordering::Relaxed)
        ));
        let listener = UnixListener::bind(&socket_path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let readiness = IpcReadiness::new(&listener).unwrap();
        let mut server = IpcServer {
            listener,
            readiness,
            path: socket_path,
            clients: Vec::new(),
        };
        let mut stream = UnixStream::connect(&server.path).unwrap();
        let mut wm = Wm::new(crate::backend::WaylandBackendData::default());
        assert!(!wm.with_ctx(|wm| server.process_pending(wm)));
        assert_eq!(server.clients.len(), 1);
        let readiness = server.event_fd();
        let zero = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let one_second = rustix::time::Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        assert_eq!(poll_readiness(&readiness, &zero).0, 0);
        let request = IpcRequest::new(IpcCommand::GetTheme, false);
        let bytes = bincode::encode_to_vec(&request, bincode::config::standard()).unwrap();
        stream.write_all(&bytes).unwrap();
        assert_eq!(poll_readiness(&readiness, &one_second).0, 1);
        assert!(!wm.with_ctx(|wm| server.process_pending(wm)));
        assert_eq!(server.clients.len(), 1);
        assert_eq!(poll_readiness(&readiness, &zero).0, 0);

        // EOF completes the request and must produce its own wakeup.
        stream.shutdown(Shutdown::Write).unwrap();
        let (ready, revents) = poll_readiness(&readiness, &one_second);
        assert_eq!(ready, 1);
        assert!(revents.contains(rustix::event::PollFlags::IN));

        assert!(wm.with_ctx(|wm| server.process_pending(wm)));
        assert_eq!(poll_readiness(&readiness, &zero).0, 0);
        assert!(server.clients.is_empty());

        drop(server);
        assert_eq!(poll_readiness(&readiness, &zero).0, 0);
    }

    #[test]
    fn nonblocking_response_write_transfers_payload_when_the_peer_is_ready() {
        let (mut server_stream, mut client_stream) = UnixStream::pair().unwrap();
        server_stream.set_nonblocking(true).unwrap();
        let payload = vec![0x42; 8192];
        write_all_nonblocking(&mut server_stream, &payload).unwrap();

        let mut received = vec![0u8; 8192];
        client_stream.read_exact(&mut received).unwrap();
        assert_eq!(received, payload);
    }
}
