//! Per-client named-pipe transport, bounded NDJSON framing and handle cleanup.

use super::{apply_dongle_command, dongle_health, log, security, unix_millis, wide, Ctx};
use ntpods_ipc::{
    to_line, Command, HeartRateAction, HeartRateEvent, HeartRateTarget, PIPE_CMDS, PIPE_EVENTS,
};
use std::sync::{mpsc::SyncSender, Arc, Weak};
use std::thread;
use std::time::Duration;
use std::{io, ptr};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

/// Owns a pipe HANDLE until its server and client worker release their Arcs.
struct Pipe(HANDLE);
impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
// Win32 handles can cross threads; Arc keeps each connection alive for its I/O worker.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

// The server retains the first handle for name ownership. Its client must
// still see a disconnect if the worker exits, e.g. after event queue overflow.
struct Connection {
    pipe: Arc<Pipe>,
}

impl Connection {
    fn handle(&self) -> HANDLE {
        self.pipe.0
    }

    fn client_pid(&self) -> u32 {
        let mut pid = 0;
        if unsafe { GetNamedPipeClientProcessId(self.handle(), &mut pid) } == 0 {
            return 0;
        }
        pid
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { DisconnectNamedPipe(self.handle()) };
    }
}

/// Write the whole buffer to a pipe handle. Returns false if the client is gone.
unsafe fn write_all(h: HANDLE, buf: &[u8]) -> bool {
    let mut off = 0usize;
    while off < buf.len() {
        let mut written = 0u32;
        let ok = WriteFile(
            h,
            buf[off..].as_ptr(),
            (buf.len() - off) as u32,
            &mut written,
            ptr::null_mut(),
        );
        if ok == 0 || written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

fn decode_command_chunk(acc: &mut Vec<u8>, bytes: &[u8]) -> Option<Vec<Command>> {
    let mut commands = Vec::new();
    // A read can end one command and start another. Bound each line independently.
    for part in bytes.split_inclusive(|&byte| byte == b'\n') {
        if acc.len() + part.len() > 16 * 1024 {
            return None;
        }
        acc.extend_from_slice(part);
        if part.ends_with(b"\n") {
            if let Ok(command) = serde_json::from_slice::<Command>(acc) {
                commands.push(command);
            }
            acc.clear();
        }
    }
    Some(commands)
}

struct HeartRateView {
    target: HeartRateTarget,
    owner: u32,
    events: Weak<SyncSender<QueuedEvent>>,
}

// The two pipes connect independently. Refuse ambiguous clients and never
// follow a replacement events connection, even from the same process.
fn private_events(ctx: &Ctx, pid: u32) -> Option<Arc<SyncSender<QueuedEvent>>> {
    let clients = ctx.clients.lock().unwrap();
    let mut matching = clients.iter().filter(|client| pid != 0 && client.pid == pid);
    let client = matching.next()?;
    matching.next().is_none().then(|| client.sender.clone())
}

fn stop_view(ctx: &Ctx, view: &mut Option<HeartRateView>) {
    if let Some(view) = view.take() {
        dongle_health::stop_heart_rate(ctx, &view.target, view.owner);
    }
}

fn heart_rate_command(
    ctx: &Ctx,
    view: &mut Option<HeartRateView>,
    pid: u32,
    target: HeartRateTarget,
    action: HeartRateAction,
    sent_at_ms: u64,
) {
    if target.session == 0
        || target.generation == 0
        || target.pair_token == 0
        || target.request_id == 0
        || view.as_ref().is_some_and(|active| active.target != target)
    {
        return;
    }
    let events = match view {
        Some(active) => active.events.upgrade(),
        None => private_events(ctx, pid),
    };
    let Some(events) = events else {
        stop_view(ctx, view);
        return;
    };
    // A stalled command writer must not start or extend an abandoned view.
    let fresh = unix_millis()
        .checked_sub(sent_at_ms)
        .is_some_and(|age| age < 1_000)
        && !ctx.shutting_down.load(std::sync::atomic::Ordering::Acquire);
    let reading = match (action, view.as_ref()) {
        (HeartRateAction::Start, None) if fresh => {
            dongle_health::start_heart_rate(ctx, &target).map(|owner| {
                *view = Some(HeartRateView {
                    target,
                    owner,
                    events: Arc::downgrade(&events),
                });
                (None, 0)
            })
        }
        (HeartRateAction::Renew, Some(active)) if fresh => {
            dongle_health::renew_heart_rate(ctx, &target, active.owner)
        }
        _ => None,
    };
    let (bpm, age_ms) = reading.unwrap_or_default();
    let reply = HeartRateEvent {
        target,
        active: reading.is_some(),
        bpm,
        age_ms,
        as_of_ms: unix_millis(),
    };
    let message = if let (Some(active), Some(_)) = (view.as_ref(), reading) {
        QueuedEvent::HeartRate(reply, active.owner, ctx.dongle_health.clone())
    } else {
        stop_view(ctx, view);
        QueuedEvent::Control(to_line(&reply).into_bytes())
    };
    if events.try_send(message).is_err() {
        stop_view(ctx, view);
    }
}

/// Per-client reader: parse NDJSON commands and apply them until it disconnects.
fn client_reader(pipe: Connection, ctx: Ctx) {
    let h = pipe.handle();
    let pid = pipe.client_pid();
    let mut heart_rate = None;
    let mut buf = [0u8; 4096];
    let mut acc = Vec::new();
    let mut nearby_finder_owner: Option<(String, u64)> = None;
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                h,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break; // disconnected
        }
        let Some(commands) = decode_command_chunk(&mut acc, &buf[..read as usize]) else {
            break; // Commands have a bounded input buffer.
        };
        for cmd in commands {
            match cmd {
                Command::HeartRate { target, action, sent_at_ms } => {
                    heart_rate_command(&ctx, &mut heart_rate, pid, target, action, sent_at_ms);
                }
                Command::StartNearbyFinder { device_id } => {
                    if let Some(owner) = dongle_health::start_finder(&ctx, &device_id) {
                        nearby_finder_owner = Some((device_id, owner));
                    }
                }
                Command::StopNearbyFinder { device_id } => {
                    if nearby_finder_owner
                        .as_ref()
                        .is_some_and(|(id, _)| id == &device_id)
                    {
                        if let Some((id, owner)) = nearby_finder_owner.take() {
                            dongle_health::stop_finder(&ctx, &id, owner);
                        }
                    }
                }
                cmd => apply_dongle_command(&ctx, cmd),
            }
        }
    }
    stop_view(&ctx, &mut heart_rate);
    if let Some((device_id, owner)) = nearby_finder_owner {
        dongle_health::stop_finder(&ctx, &device_id, owner);
    }
}

unsafe fn create_pipe(
    name: &[u16],
    sa: *const SECURITY_ATTRIBUTES,
    first: bool,
) -> io::Result<Arc<Pipe>> {
    let h = CreateNamedPipeW(
        name.as_ptr(),
        PIPE_ACCESS_DUPLEX
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            },
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
        16,
        4096,
        4096,
        0,
        sa,
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(Arc::new(Pipe(h)))
}

unsafe fn accept(pipe: Arc<Pipe>) -> io::Result<Connection> {
    // ERROR_PIPE_CONNECTED = the client beat us to it (still a success).
    let ok = ConnectNamedPipe(pipe.0, ptr::null_mut());
    if ok == 0 && GetLastError() != ERROR_PIPE_CONNECTED {
        return Err(io::Error::last_os_error());
    }
    Ok(Connection { pipe })
}

unsafe fn serve(name: &str, mut connected: impl FnMut(Connection)) {
    let name = wide(name);
    let Ok(mut security) = security::PipeSecurity::new() else {
        log("IPC: cannot establish the current-user ACL; refusing connections");
        return;
    };
    let sa = security.attributes();
    // Keep the first server handle alive so another account cannot replace the pipe ACL.
    let first = match create_pipe(&name, &sa, true) {
        Ok(pipe) => pipe,
        Err(error) => {
            log(&format!(
                "IPC: cannot claim pipe ownership; refusing connections: {error}"
            ));
            return;
        }
    };
    // An unused anchor could take a real client's connection without serving it.
    match accept(first.clone()) {
        Ok(pipe) => connected(pipe),
        // A client can close before ConnectNamedPipe; the broken handle still owns the name.
        Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
        Err(error) => {
            log(&format!("IPC: first connection failed: {error}"));
            return;
        }
    }
    loop {
        match create_pipe(&name, &sa, false).and_then(|pipe| accept(pipe)) {
            Ok(pipe) => connected(pipe),
            Err(_) => thread::sleep(Duration::from_secs(1)),
        };
    }
}

pub(super) enum QueuedEvent {
    Control(Vec<u8>),
    Motion(Arc<std::sync::Mutex<Vec<u8>>>),
    HeartRate(HeartRateEvent, u32, Arc<dongle_health::Controller>),
}

fn heart_rate_bytes(mut reply: HeartRateEvent, now: u64) -> Vec<u8> {
    let Some(elapsed) = now.checked_sub(reply.as_of_ms).filter(|age| *age < 2_500) else {
        return Vec::new();
    };
    // The sample can expire before its lease. Acknowledge the renewal without a value.
    if elapsed + u64::from(reply.age_ms) >= 2_500 {
        reply.bpm = None;
        reply.age_ms = 0;
    }
    to_line(&reply).into_bytes()
}

impl QueuedEvent {
    pub(super) fn bytes(self) -> Vec<u8> {
        match self {
            Self::Control(bytes) => bytes,
            Self::Motion(slot) => std::mem::take(&mut *slot.lock().unwrap()),
            Self::HeartRate(reply, owner, health) => {
                // The worker can revoke a view while a slow writer drains its queue.
                if dongle_health::heart_rate_live(&health, &reply.target, owner) {
                    heart_rate_bytes(reply, unix_millis())
                } else {
                    Vec::new()
                }
            }
        }
    }
}

pub(super) struct ClientTx {
    pid: u32,
    sender: Arc<SyncSender<QueuedEvent>>,
    pending: Weak<std::sync::Mutex<Vec<u8>>>,
}

impl ClientTx {
    fn new(sender: SyncSender<QueuedEvent>, pid: u32) -> Self {
        Self { pid, sender: Arc::new(sender), pending: Default::default() }
    }

    pub(super) fn enqueue(&mut self, bytes: &[u8], motion: bool) -> bool {
        use std::sync::mpsc::TrySendError;
        if !motion {
            self.pending = Default::default();
            return self.sender.try_send(QueuedEvent::Control(bytes.to_vec())).is_ok();
        }
        if let Some(slot) = self.pending.upgrade() {
            let mut pending = slot.lock().unwrap();
            if !pending.is_empty() {
                pending.clear();
                pending.extend_from_slice(bytes);
                return true;
            }
        }
        let slot = Arc::new(std::sync::Mutex::new(bytes.to_vec()));
        self.pending = Arc::downgrade(&slot);
        match self.sender.try_send(QueuedEvent::Motion(slot)) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

/// Separate event writers avoid serialization with command reads on synchronous handles.
/// Each client has a bounded queue and its own writer thread.
pub(super) unsafe fn events_server(ctx: Ctx) {
    serve(PIPE_EVENTS, |pipe| {
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let n = {
            let mut cl = ctx.clients.lock().unwrap();
            cl.push(ClientTx::new(tx, pipe.client_pid()));
            cl.len()
        };
        log(&format!("events: client connected ({n} total)"));
        thread::spawn(move || {
            for msg in rx {
                if !unsafe { write_all(pipe.handle(), &msg.bytes()) } {
                    break;
                }
            }
        });
        ctx.push_state(); // greet the newcomer
    });
}

/// Read each client's commands on a separate connection.
pub(super) unsafe fn cmds_server(ctx: Ctx) {
    serve(PIPE_CMDS, |pipe| {
        log("cmds: client connected");
        let c = ctx.clone();
        thread::spawn(move || client_reader(pipe, c));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};

    #[test]
    fn a_live_renewal_can_outlast_its_sample_on_a_slow_pipe() {
        let reply = || HeartRateEvent {
            target: HeartRateTarget { session: 8, generation: 7, pair_token: 6, request_id: 5 },
            active: true,
            bpm: Some(72),
            age_ms: 2_000,
            as_of_ms: 1_000,
        };
        let read = |now| serde_json::from_slice::<serde_json::Value>(&heart_rate_bytes(reply(), now)).unwrap();
        assert_eq!(read(1_499)["bpm"], 72);
        let stale = read(1_500);
        assert!(stale["bpm"].is_null() && stale["age_ms"] == 0 && stale["active"] == true);
        assert!(heart_rate_bytes(reply(), 3_500).is_empty());
        assert!(heart_rate_bytes(reply(), 999).is_empty());
    }

    #[test]
    fn heart_rate_replies_stay_on_one_pipe_and_pending_samples_expire() {
        let ctx = Ctx::for_test();
        let (sender, receiver) = std::sync::mpsc::sync_channel(3);
        let (other, observer) = std::sync::mpsc::sync_channel(1);
        ctx.clients.lock().unwrap().extend([ClientTx::new(sender, 1), ClientTx::new(other, 2)]);
        let events = private_events(&ctx, 1).unwrap();
        assert!(private_events(&ctx, 0).is_none());
        let target = HeartRateTarget { session: 8, generation: 7, pair_token: 6, request_id: 5 };
        let mut view = Some(HeartRateView { target, owner: 4, events: Arc::downgrade(&events) });
        let sample = HeartRateEvent {
            target, active: true, bpm: Some(72), age_ms: 0, as_of_ms: unix_millis(),
        };
        assert!(events.try_send(QueuedEvent::HeartRate(sample, 4, ctx.dongle_health.clone())).is_ok());
        let old_view = HeartRateTarget { request_id: 3, ..target };
        heart_rate_command(&ctx, &mut view, 1, old_view, HeartRateAction::Stop, 0);
        assert!(view.is_some());
        heart_rate_command(&ctx, &mut view, 1, target, HeartRateAction::Stop, 0);
        assert!(view.is_none());
        assert!(receiver.try_recv().unwrap().bytes().is_empty());
        let stopped: serde_json::Value = serde_json::from_slice(&receiver.try_recv().unwrap().bytes()).unwrap();
        assert_eq!(stopped["active"], false);
        assert!(stopped["bpm"].is_null() && observer.try_recv().is_err());
        let (duplicate, _receiver) = std::sync::mpsc::sync_channel(1);
        ctx.clients.lock().unwrap().push(ClientTx::new(duplicate, 1));
        assert!(private_events(&ctx, 1).is_none());
    }

    #[test]
    fn get_state_refreshes_dongle_clients_without_another_device_event() {
        let ctx = Ctx::for_test();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        ctx.clients.lock().unwrap().push(ClientTx::new(sender, 1));
        for generation in [7, 8] {
            ctx.state.lock().unwrap().dongle.generation = generation;
            apply_dongle_command(&ctx, Command::GetState);
            let bytes = receiver.try_recv().unwrap().bytes();
            let event: ntpods_ipc::Event = serde_json::from_slice(&bytes).unwrap();
            assert!(matches!(event, ntpods_ipc::Event::State(s) if s.dongle.generation == generation));
        }
    }

    #[test]
    fn slow_motion_reader_receives_latest_pose_and_ordered_controls() {
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        let mut client = ClientTx::new(sender, 1);
        for pose in 1..100 { assert!(client.enqueue(&[pose], true)); }
        assert!(client.enqueue(b"stop", false));
        assert!(client.enqueue(b"obsolete", true));
        assert_eq!(receiver.recv().unwrap().bytes(), vec![99]);
        assert!(client.enqueue(b"fresh", true));
        assert_eq!(receiver.recv().unwrap().bytes(), b"stop");
        assert_eq!(receiver.recv().unwrap().bytes(), b"fresh");
        drop(receiver);
        assert!(!client.enqueue(b"gone", true));
    }

    fn test_pipe_name() -> Vec<u16> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        wide(&format!(
            "\\\\.\\pipe\\ntpods-ownership-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    unsafe fn client(name: &[u16]) -> Pipe {
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        assert_ne!(
            handle,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        Pipe(handle)
    }

    #[test]
    fn preexisting_pipe_is_refused_even_when_it_allows_another_instance() {
        unsafe {
            let name = test_pipe_name();
            let mut security = security::PipeSecurity::new().unwrap();
            let sa = security.attributes();
            let existing = create_pipe(&name, ptr::null(), false).unwrap();
            let secondary = create_pipe(&name, &sa, false).unwrap();
            let error = create_pipe(&name, &sa, true)
                .err()
                .expect("must refuse existing name");
            assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
            drop(secondary);
            drop(existing);
            assert!(create_pipe(&name, &sa, true).is_ok());
        }
    }

    #[test]
    fn retained_first_instance_serves_clients_and_keeps_ownership_after_disconnect() {
        unsafe {
            for early_close in [false, true] {
                let name = test_pipe_name();
                let mut security = security::PipeSecurity::new().unwrap();
                let sa = security.attributes();
                let first = create_pipe(&name, &sa, true).unwrap();
                let connection = client(&name);
                if early_close {
                    drop(connection);
                    let error = accept(first.clone()).err().expect("client already closed");
                    assert_eq!(error.raw_os_error(), Some(ERROR_NO_DATA as i32));
                } else {
                    let accepted = accept(first.clone()).unwrap();
                    assert_eq!(accepted.client_pid(), std::process::id());
                    assert!(write_all(accepted.handle(), b"hello"));
                    let mut bytes = [0u8; 5];
                    let mut read = 0;
                    assert_ne!(
                        ReadFile(
                            connection.0,
                            bytes.as_mut_ptr(),
                            5,
                            &mut read,
                            ptr::null_mut()
                        ),
                        0
                    );
                    assert_eq!((bytes, read), (*b"hello", 5));
                    drop(accepted);
                    assert!(!write_all(connection.0, b"worker gone"));
                }
                for _ in 0..2 {
                    let error = create_pipe(&name, &sa, true)
                        .err()
                        .expect("name must remain owned");
                    assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
                    let next = create_pipe(&name, &sa, false).unwrap();
                    let connection = client(&name);
                    let accepted = accept(next).unwrap();
                    assert!(write_all(accepted.handle(), b"next"));
                    let mut bytes = [0u8; 4];
                    let mut read = 0;
                    assert_ne!(
                        ReadFile(
                            connection.0,
                            bytes.as_mut_ptr(),
                            4,
                            &mut read,
                            ptr::null_mut()
                        ),
                        0
                    );
                    assert_eq!((bytes, read), (*b"next", 4));
                }
            }
        }
    }

    #[test]
    fn fragmented_commands_preserve_non_ascii_names() {
        let name = "Zoë's 耳機 🎵";
        let line = ntpods_ipc::to_line(&super::Command::SetName {
            name: name.into(),
            request_id: 42,
        });
        for split in 0..line.len() {
            let mut buffer = Vec::new();
            let mut commands =
                super::decode_command_chunk(&mut buffer, &line.as_bytes()[..split]).unwrap();
            commands.extend(
                super::decode_command_chunk(&mut buffer, &line.as_bytes()[split..]).unwrap(),
            );
            assert!(
                matches!(&commands[..], [super::Command::SetName { name: actual, request_id: 42 }]
                if actual == name),
                "split at byte {split}"
            );
            assert!(buffer.is_empty());
        }
    }

    #[test]
    fn adjacent_commands_do_not_share_a_line_limit() {
        let line = b"{\"cmd\":\"ping\"}\n";
        let mut buffer = vec![b' '; 16 * 1024 - line.len()];
        let commands = decode_command_chunk(&mut buffer, &line.repeat(2)).unwrap();
        assert!(matches!(&commands[..], [Command::Ping, Command::Ping]));
        assert!(buffer.is_empty());
    }

    #[test]
    fn command_chunks_reject_invalid_utf8_and_keep_the_input_bound() {
        let mut buffer = Vec::new();
        let commands = super::decode_command_chunk(
            &mut buffer,
            b"{\"cmd\":\"set_name\",\"name\":\"\xff\"}\n{\"cmd\":\"ping\"}\n",
        )
        .unwrap();
        assert!(matches!(&commands[..], [super::Command::Ping]));
        assert!(
            super::decode_command_chunk(&mut buffer, &vec![b' '; 16 * 1024])
                .unwrap()
                .is_empty()
        );
        assert!(super::decode_command_chunk(&mut buffer, b"x").is_none());
        assert_eq!(buffer.len(), 16 * 1024);
    }
}
