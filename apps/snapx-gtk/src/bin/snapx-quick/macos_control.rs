//! Owner-only control socket for the macOS single-instance lifecycle.
//!
//! GApplication cannot forward `--toggle`, `--status` or `--quit` without a
//! session bus. The primary instance binds `$TMPDIR/Snapx-$UID/control.sock`;
//! later CLI starts connect, send one small JSON command and exit.
//!
//! Ownership is claimed before GTK starts. A socket that refuses connections is
//! stale and may be replaced; a socket that answers, times out, or speaks the
//! wrong protocol fails closed so a second UI can never be started by accident.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{json, Value};

const MAX_COMMAND: usize = 4096;
const MAX_REPLY: usize = 64 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
const ACCEPT_POLL: Duration = Duration::from_millis(25);
/// One request never holds more than this many handler threads.
const MAX_CLIENT_HANDLERS: usize = 16;
/// A lock holder that has not bound yet is still a live candidate; keep the
/// compatibility probe short so a second start fails over quickly.
const LOCK_BUSY_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

enum Command {
    Toggle,
    Settings,
    Clipboard,
    Onboarding,
    Query { history: bool, text: String },
    SetupShortcut(Sender<Result<String, String>>),
    Quit,
    Status(Sender<Value>),
}

/// Process-lifetime advisory lock. `flock` is released by the kernel when the
/// process dies, so a stale lock file can never block a future start.
struct ControlLock {
    _file: std::fs::File,
}

enum LockAttempt {
    Acquired(ControlLock),
    Busy,
}

impl ControlLock {
    fn try_acquire(path: &Path) -> io::Result<LockAttempt> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC)
            .open(path)?;
        let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if locked == 0 {
            return Ok(LockAttempt::Acquired(Self { _file: file }));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error().is_some_and(|code| code == libc::EWOULDBLOCK || code == libc::EAGAIN) {
            Ok(LockAttempt::Busy)
        } else {
            Err(error)
        }
    }
}

/// Decrements the in-flight handler count on every exit path, including spawn
/// failure and panic.
struct HandlerSlot {
    active: Arc<AtomicUsize>,
}

impl HandlerSlot {
    fn try_acquire(active: &Arc<AtomicUsize>) -> Option<Self> {
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= MAX_CLIENT_HANDLERS {
                return None;
            }
            match active.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(Self { active: Arc::clone(active) }),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for HandlerSlot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Why the socket could not be claimed. Every variant refuses to start a
/// second UI; only `Busy` means a live owner answered.
#[derive(Debug)]
pub(super) enum AcquireError {
    Busy,
    Io(io::Error),
    Protocol(String),
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(formatter, "another Snapx instance is already running"),
            Self::Io(error) => write!(formatter, "control socket: {error}"),
            Self::Protocol(error) => write!(formatter, "control socket: {error}"),
        }
    }
}

/// Client-side failures. Transport failures are kept apart so `--status` can
/// say "not running" only when no owner was reachable, and otherwise report an
/// honest error without claiming the owner is gone.
#[derive(Debug)]
enum ClientError {
    NoOwner,
    Connect(io::Error),
    Write(io::Error),
    Read(io::Error),
    Timeout(io::Error),
    Closed,
    Protocol(String),
}

impl ClientError {
    fn is_no_owner(&self) -> bool {
        matches!(self, Self::NoOwner)
    }

    fn describe(&self) -> String {
        match self {
            Self::NoOwner => "no Snapx instance is running".into(),
            Self::Connect(error) => format!("could not connect to the control socket: {error}"),
            Self::Write(error) => format!("could not write the control command: {error}"),
            Self::Read(error) => format!("could not read the control reply: {error}"),
            Self::Timeout(error) => format!("control socket timed out after {CONTROL_TIMEOUT:?}: {error}"),
            Self::Closed => "control socket closed without a reply".into(),
            Self::Protocol(error) => format!("control protocol error: {error}"),
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.describe())
    }
}

fn socket_path() -> PathBuf {
    snapx::paths::runtime().join("control.sock")
}

fn prepare_runtime_dir() -> std::io::Result<PathBuf> {
    let dir = snapx::paths::runtime();
    std::fs::create_dir_all(&dir)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

#[cfg(target_os = "macos")]
fn peer_is_owner(stream: &UnixStream) -> bool {
    use std::os::unix::io::AsRawFd;
    let mut uid = 0;
    let mut gid = 0;
    (unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) }) == 0
        && uid == unsafe { libc::geteuid() }
}

#[cfg(target_os = "linux")]
fn peer_is_owner(stream: &UnixStream) -> bool {
    use std::os::unix::io::AsRawFd;
    let mut credentials = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    result == 0 && credentials.uid == unsafe { libc::geteuid() }
}

fn classify_connect(error: io::Error) -> ClientError {
    match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::BrokenPipe => ClientError::NoOwner,
        _ => ClientError::Connect(error),
    }
}

fn classify_read(error: io::Error) -> ClientError {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => ClientError::Timeout(error),
        _ => ClientError::Read(error),
    }
}

fn send_stream(stream: UnixStream, command: &Value) -> Result<Value, ClientError> {
    send_stream_with_timeout(stream, command, CONTROL_TIMEOUT)
}

fn send_stream_with_timeout(mut stream: UnixStream, command: &Value, timeout: Duration) -> Result<Value, ClientError> {
    stream.set_write_timeout(Some(timeout)).map_err(ClientError::Write)?;
    stream.set_read_timeout(Some(timeout)).map_err(ClientError::Read)?;
    writeln!(stream, "{command}").map_err(ClientError::Write)?;
    stream.flush().map_err(ClientError::Write)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut limited = reader.by_ref().take((MAX_REPLY + 1) as u64);
    let bytes = limited.read_line(&mut line).map_err(classify_read)?;
    if bytes == 0 {
        return Err(ClientError::Closed);
    }
    if line.len() > MAX_REPLY {
        return Err(ClientError::Protocol(format!("reply exceeded {MAX_REPLY} bytes")));
    }
    serde_json::from_str(line.trim()).map_err(|error| ClientError::Protocol(error.to_string()))
}

fn send_to(path: &Path, command: Value) -> Result<Value, ClientError> {
    let stream = UnixStream::connect(path).map_err(classify_connect)?;
    send_stream(stream, &command)
}

fn send(command: Value) -> Result<Value, ClientError> {
    send_to(&socket_path(), command)
}

/// Probe an existing socket path. `Ok(true)` is a live owner that answered the
/// status handshake. `Ok(false)` means there is no file, or the file is a stale
/// socket that refuses connections. Timeouts, permission failures and malformed
/// replies are errors so the caller never unlinks a socket it cannot prove stale.
fn probe_owner(path: &Path) -> Result<bool, AcquireError> {
    probe_owner_with_timeout(path, CONTROL_TIMEOUT)
}

fn probe_owner_with_timeout(path: &Path, timeout: Duration) -> Result<bool, AcquireError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_socket() => {
            return Err(AcquireError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a control socket", path.display()),
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(AcquireError::Io(error)),
    }
    match UnixStream::connect(path) {
        Ok(stream) => match send_stream_with_timeout(stream, &json!({"command": "status"}), timeout) {
            Ok(reply) => {
                if reply.get("running").and_then(Value::as_bool) == Some(true) {
                    Ok(true)
                } else {
                    Err(AcquireError::Protocol("control socket answered without a running owner".into()))
                }
            }
            Err(error) => Err(AcquireError::Protocol(error.describe())),
        },
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(false),
        Err(error) => Err(AcquireError::Io(error)),
    }
}

fn decode_request(buffer: &[u8]) -> io::Result<Value> {
    if buffer.len() > MAX_COMMAND {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("control command exceeds {MAX_COMMAND} bytes"),
        ));
    }
    let line = std::str::from_utf8(buffer)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if line.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty control command"));
    }
    serde_json::from_str(line.trim())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

fn remaining(deadline: Instant, label: &str) -> io::Result<Duration> {
    match deadline.checked_duration_since(Instant::now()) {
        Some(duration) if !duration.is_zero() => Ok(duration),
        _ => Err(io::Error::new(io::ErrorKind::TimedOut, format!("control {label} deadline exceeded"))),
    }
}

/// Read one newline-terminated request under a single total deadline. `poll`
/// bounds every wait; each ready chunk is read immediately and the deadline is
/// rechecked, so a client dribbling bytes cannot extend the request.
fn read_request_by_deadline(stream: &mut UnixStream, deadline: Instant) -> io::Result<Value> {
    let fd = stream.as_raw_fd();
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let wait = remaining(deadline, "request")?;
        let mut descriptor = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let timeout = wait.as_millis().min(i32::MAX as u128).max(1) as i32;
        let ready = unsafe { libc::poll(&mut descriptor, 1, timeout) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "control request deadline exceeded"));
        }
        if descriptor.revents & libc::POLLNVAL != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "control socket became invalid"));
        }
        let mut chunk = [0_u8; 512];
        let read = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if read < 0 {
            let error = io::Error::last_os_error();
            if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                continue;
            }
            return Err(error);
        }
        if read == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "control request closed before a newline"));
        }
        let bytes = &chunk[..read as usize];
        if let Some(newline) = bytes.iter().position(|&byte| byte == b'\n') {
            buffer.extend_from_slice(&bytes[..=newline]);
            break;
        }
        buffer.extend_from_slice(bytes);
        if buffer.len() > MAX_COMMAND {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("control command exceeds {MAX_COMMAND} bytes"),
            ));
        }
    }
    decode_request(&buffer)
}

fn write_reply_by_deadline(stream: &mut UnixStream, reply: &Value, deadline: Instant) -> io::Result<()> {
    let wait = remaining(deadline, "reply")?;
    stream.set_write_timeout(Some(wait))?;
    writeln!(stream, "{reply}")?;
    stream.flush()
}

fn stopped_status(error: &str) -> Value {
    super::app::status_without_native(None, None, false, Some(error))
}

fn status_timeout_reply() -> Value {
    super::app::status_without_native(None, None, true, Some("status timed out"))
}

/// Forward a one-shot CLI command to the running instance. Returns an exit code
/// when the command was answered locally or by the primary instance.
#[cfg(target_os = "macos")]
pub(super) fn forward_cli() -> Option<glib::ExitCode> {
    use super::legacy_cli::{parse, Command};
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, query) = if args == ["--prepare-uninstall"] {
        ("prepare-uninstall", None)
    } else {
        match parse(&args).ok()? {
            Command::Toggle if args.is_empty() => return None,
            Command::Toggle => ("toggle", None),
            Command::Settings => ("settings", None),
            Command::Clipboard => ("clipboard", None),
            Command::Quit => ("quit", None),
            Command::Status => ("status", None),
            Command::Onboarding => ("onboarding", None),
            Command::History => ("history", None),
            Command::Search(query) => ("search", Some(query)),
            Command::SetupShortcut => ("setup-shortcut", None),
            Command::Background => return None,
        }
    };
    match send(json!({"command": command, "query": query})) {
        Ok(reply) => {
            if command == "status" {
                println!("{reply}");
            } else if let Some(error) = reply.get("error").and_then(Value::as_str) {
                eprintln!("Snapx: {error}");
                return Some(glib::ExitCode::FAILURE);
            } else if let Some(message) = reply.get("message").and_then(Value::as_str) {
                println!("{message}");
            }
            Some(glib::ExitCode::SUCCESS)
        }
        Err(error) if command == "status" => {
            println!("{}", stopped_status(&error.describe()));
            // A definitive "no owner" answer is success; a live-but-unreachable
            // owner keeps a failing exit code so scripts do not read "stopped".
            Some(if error.is_no_owner() { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE })
        }
        Err(error) if command == "prepare-uninstall" && error.is_no_owner() => {
            Some(match super::macos_services::unregister_login_item() {
                Ok(()) => glib::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("Snapx login item: {error}");
                    glib::ExitCode::FAILURE
                }
            })
        }
        Err(error) if command == "quit" => {
            // Nothing to quit is success. Any other transport failure is a real
            // failure: an owner existed but did not accept the quit.
            match error {
                ClientError::NoOwner => Some(glib::ExitCode::SUCCESS),
                error => {
                    eprintln!("Snapx quit: {error}");
                    Some(glib::ExitCode::FAILURE)
                }
            }
        }
        // No owner: let the normal startup path create the panel.
        Err(error) if error.is_no_owner() => None,
        Err(error) => {
            eprintln!("Snapx: {error}");
            Some(glib::ExitCode::FAILURE)
        }
    }
}

fn handle(stream: UnixStream, commands: &Sender<Command>) -> std::io::Result<()> {
    handle_with_deadline(stream, commands, Instant::now() + CONTROL_TIMEOUT)
}

fn handle_with_deadline(mut stream: UnixStream, commands: &Sender<Command>, deadline: Instant) -> std::io::Result<()> {
    if !peer_is_owner(&stream) {
        return Err(std::io::Error::other("control socket peer is not the owner"));
    }
    let request = read_request_by_deadline(&mut stream, deadline)?;
    let command = request.get("command").and_then(Value::as_str).unwrap_or_default();
    let reply = match command {
        "status" => {
            let (sender, receiver) = mpsc::channel();
            commands.send(Command::Status(sender)).map_err(|_| std::io::Error::other("panel stopped"))?;
            let wait = remaining(deadline, "status")?;
            receiver.recv_timeout(wait).unwrap_or_else(|_| status_timeout_reply())
        }
        "prepare-uninstall" => match super::macos_services::unregister_login_item() {
            Ok(()) => json!({"ok": true}),
            Err(error) => json!({"ok": false, "error": error}),
        },
        "toggle" => { commands.send(Command::Toggle).map_err(|_| std::io::Error::other("panel stopped"))?; json!({"ok": true}) }
        "settings" => { commands.send(Command::Settings).map_err(|_| std::io::Error::other("panel stopped"))?; json!({"ok": true}) }
        "clipboard" => { commands.send(Command::Clipboard).map_err(|_| std::io::Error::other("panel stopped"))?; json!({"ok": true}) }
        "onboarding" => { commands.send(Command::Onboarding).map_err(|_| std::io::Error::other("panel stopped"))?; json!({"ok": true}) }
        "search" | "history" => {
            let history = command == "history";
            let text = if history { "" } else { request.get("query").and_then(Value::as_str).ok_or_else(|| std::io::Error::other("missing search query"))? };
            commands.send(Command::Query { history, text: text.into() }).map_err(|_| std::io::Error::other("panel stopped"))?;
            json!({"ok": true})
        }
        "setup-shortcut" => {
            let (sender, receiver) = mpsc::channel();
            commands.send(Command::SetupShortcut(sender)).map_err(|_| std::io::Error::other("panel stopped"))?;
            match receiver.recv_timeout(remaining(deadline, "setup shortcut")?) {
                Ok(Ok(message)) => json!({"ok": true, "message": message}),
                Ok(Err(error)) => json!({"ok": false, "error": error}),
                Err(_) => json!({"ok": false, "error": "shortcut registration timed out"}),
            }
        }
        "quit" => { commands.send(Command::Quit).map_err(|_| std::io::Error::other("panel stopped"))?; json!({"ok": true}) }
        other => json!({"ok": false, "error": format!("unknown control command: {other}")}),
    };
    write_reply_by_deadline(&mut stream, &reply, deadline)
}

fn accept_loop(listener: UnixListener, commands: Sender<Command>, stop: Arc<AtomicBool>) {
    let active = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                // At the cap, stop accepting work for this connection: closing
                // it is the bounded, non-blocking refusal.
                let Some(slot) = HandlerSlot::try_acquire(&active) else {
                    drop(stream);
                    continue;
                };
                let commands = commands.clone();
                let stop = stop.clone();
                // Each request has its own bounded handler, so a client that
                // connects and stalls can never block the accept loop or quit.
                if let Err(error) = stream.set_nonblocking(false) {
                    eprintln!("Snapx control accept: {error}");
                    drop(slot);
                    continue;
                }
                let _ = thread::Builder::new().name("snapx-control-client".into()).spawn(move || {
                    let _slot = slot;
                    if let Err(error) = handle(stream, &commands) {
                        if !stop.load(Ordering::Acquire) {
                            eprintln!("Snapx control command: {error}");
                        }
                    }
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(error) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                eprintln!("Snapx control accept: {error}");
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
}

fn socket_identity(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path).ok().map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Owns a claimed control socket path, its listener and accept thread. Dropping
/// it stops the accept loop and removes only the exact socket inode it created.
pub(super) struct ControlSocket {
    path: PathBuf,
    identity: Option<(u64, u64)>,
    listener: Option<UnixListener>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    // Released by the kernel on process death and by field drop after our own
    // socket cleanup on a clean quit.
    _lock: ControlLock,
}

impl ControlSocket {
    pub(super) fn acquire() -> Result<Self, AcquireError> {
        let dir = prepare_runtime_dir().map_err(AcquireError::Io)?;
        Self::acquire_at(dir.join("control.sock"))
    }

    fn acquire_at(path: PathBuf) -> Result<Self, AcquireError> {
        // The advisory lock is claimed before any stale probe, unlink or bind,
        // so two processes can never both decide the socket is stale.
        let lock_path = path.with_file_name("control.lock");
        let lock = match ControlLock::try_acquire(&lock_path).map_err(AcquireError::Io)? {
            LockAttempt::Acquired(lock) => lock,
            LockAttempt::Busy => {
                // The lock itself is liveness proof; probe is compatibility
                // information only and must never lead to an unlink.
                let _ = probe_owner_with_timeout(&path, LOCK_BUSY_PROBE_TIMEOUT);
                return Err(AcquireError::Busy);
            }
        };
        if probe_owner(&path)? {
            return Err(AcquireError::Busy);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(AcquireError::Io(error)),
        }
        let listener = UnixListener::bind(&path).map_err(AcquireError::Io)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(AcquireError::Io)?;
        let identity = socket_identity(&path);
        Ok(Self {
            path,
            identity,
            listener: Some(listener),
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            _lock: lock,
        })
    }

    /// Start answering commands. `status` runs on the GTK main loop, where the
    /// panel and shortcut state live, so the control reply uses the same flat
    /// schema as the in-process `--status` command.
    pub(super) fn serve<F>(&mut self, app: gtk::Application, status: F)
    where
        F: Fn() -> Value + 'static,
    {
        let receiver = self.start_accept_loop();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            while let Ok(command) = receiver.try_recv() {
                match command {
                    Command::Toggle => app.activate(),
                    Command::Settings => { app.activate_action("settings", None); }
                    Command::Clipboard => { app.activate_action("clipboard-search", None); }
                    Command::Onboarding => { app.activate_action("onboarding", None); }
                    Command::Query { history, text } => { app.activate_action("query-panel", Some(&(history, text).to_variant())); }
                    Command::SetupShortcut(reply) => { let _ = reply.send(super::app::enable_configured_macos_shortcuts()); }
                    Command::Quit => app.quit(),
                    Command::Status(reply) => { let _ = reply.send(status()); }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn start_accept_loop(&mut self) -> Receiver<Command> {
        let Some(listener) = self.listener.take() else {
            let (_sender, receiver) = mpsc::channel();
            return receiver;
        };
        if let Err(error) = listener.set_nonblocking(true) {
            eprintln!("Snapx control socket: {error}");
        }
        let (commands, receiver) = mpsc::channel();
        let stop = self.stop.clone();
        match thread::Builder::new().name("snapx-control".into()).spawn(move || accept_loop(listener, commands, stop)) {
            Ok(thread) => self.thread = Some(thread),
            Err(error) => eprintln!("Snapx control thread: {error}"),
        }
        receiver
    }

    #[cfg(test)]
    fn serve_test(&mut self) -> Receiver<Command> {
        self.start_accept_loop()
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Remove before joining: a client handler may still be inside its
        // bounded read, and the socket path must disappear as soon as we quit.
        if let Some((device, inode)) = self.identity.take() {
            if let Ok(metadata) = std::fs::symlink_metadata(&self.path) {
                if metadata.dev() == device && metadata.ino() == inode {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    fn temp_socket() -> (PathBuf, PathBuf) {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("snapx-ctl-{}-{sequence}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("control.sock");
        (dir, path)
    }

    fn answer_status(receiver: Receiver<Command>) -> JoinHandle<()> {
        thread::spawn(move || {
            while let Ok(command) = receiver.recv() {
                if let Command::Status(reply) = command {
                    let _ = reply.send(json!({"running": true}));
                }
            }
        })
    }

    #[test]
    fn two_claims_yield_exactly_one_owner() {
        let (dir, path) = temp_socket();
        let mut first = ControlSocket::acquire_at(path.clone()).unwrap();
        let receiver = first.serve_test();
        let responder = answer_status(receiver);

        let second = ControlSocket::acquire_at(path.clone());
        match second {
            Err(AcquireError::Busy) => {}
            Err(error) => panic!("second claim must fail closed as Busy, got {error}"),
            Ok(_) => panic!("second claim must not acquire a live owner's socket"),
        }
        assert!(path.exists(), "a live owner's socket must never be unlinked");

        drop(first);
        assert!(!path.exists(), "the owner removes its own socket on drop");
        drop(responder);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_socket_is_recovered() {
        let (dir, path) = temp_socket();
        let stale = UnixListener::bind(&path).unwrap();
        drop(stale);
        assert!(path.exists());

        let socket = ControlSocket::acquire_at(path.clone()).unwrap();
        assert!(path.exists());
        drop(socket);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn drop_removes_the_socket_while_a_client_is_stalled() {
        let (dir, path) = temp_socket();
        let mut socket = ControlSocket::acquire_at(path.clone()).unwrap();
        let receiver = socket.serve_test();
        let responder = answer_status(receiver);

        let stalled = UnixStream::connect(&path).unwrap();
        // No command is written, so the client handler sits in its bounded read.
        let started = std::time::Instant::now();
        drop(socket);
        assert!(started.elapsed() < Duration::from_secs(1), "quit must not wait for stalled clients");
        assert!(!path.exists(), "quit removes the owned socket");
        drop(stalled);
        drop(responder);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_commands_are_rejected_instead_of_truncated() {
        let error = decode_request(&vec![b'a'; MAX_COMMAND + 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("exceeds"), "{error}");

        // A maximal command without a newline is still bounded; it fails as
        // JSON, not as an oversized request.
        let error = decode_request(&vec![b'a'; MAX_COMMAND]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains("exceeds"), "{error}");
    }

    #[test]
    fn concurrent_claims_leave_exactly_one_owner() {
        let (dir, path) = temp_socket();
        let barrier = Arc::new(Barrier::new(2));
        let claims: Vec<_> = (0..2)
            .map(|_| {
                let barrier = barrier.clone();
                let path = path.clone();
                thread::spawn(move || {
                    barrier.wait();
                    ControlSocket::acquire_at(path)
                })
            })
            .collect();

        let mut owner = None;
        let mut busy = 0;
        for claim in claims {
            match claim.join().expect("claim thread") {
                Ok(socket) => {
                    assert!(owner.is_none(), "two threads acquired the same socket");
                    owner = Some(socket);
                }
                Err(AcquireError::Busy) => busy += 1,
                Err(error) => panic!("unexpected claim error: {error}"),
            }
        }
        assert!(owner.is_some(), "exactly one thread must win the lock");
        assert_eq!(busy, 1, "exactly one thread must observe Busy");
        assert!(path.exists(), "the loser must never unlink the winner's socket");

        drop(owner);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn handler_slots_are_bounded() {
        let active = Arc::new(AtomicUsize::new(0));
        let mut slots = Vec::new();
        for _ in 0..MAX_CLIENT_HANDLERS {
            slots.push(HandlerSlot::try_acquire(&active).expect("handler slot"));
        }
        assert!(HandlerSlot::try_acquire(&active).is_none(), "handler cap must refuse");
        drop(slots.pop());
        let extra = HandlerSlot::try_acquire(&active).expect("slot after release");
        drop(extra);
        assert_eq!(active.load(Ordering::Acquire), MAX_CLIENT_HANDLERS - 1);
        drop(slots);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn total_deadline_expires_while_bytes_dribble() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let dribbler = thread::spawn(move || {
            for _ in 0..20 {
                if client.write_all(b" ").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let (commands, _commands_rx) = mpsc::channel::<Command>();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(300);
        let error = handle_with_deadline(server, &commands, deadline).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(started.elapsed() < Duration::from_secs(2), "deadline must cover the whole request");
        // The dribbler stops on EPIPE or after its bounded loop.
        let _ = dribbler;
    }

    #[test]
    fn stopped_and_running_status_share_the_flat_schema() {
        let stopped = stopped_status("no Snapx instance is running");
        let running = super::super::app::status_without_native(None, None, true, None);
        assert_eq!(stopped["running"], json!(false));
        assert_eq!(running["running"], json!(true));
        for key in ["running", "app_id", "version", "panel_visible", "panel_focused", "shortcut", "shortcut_bound", "clipboard_bound", "macos", "error"] {
            assert!(stopped.get(key).is_some(), "stopped status is missing {key}: {stopped}");
            assert!(running.get(key).is_some(), "running status is missing {key}: {running}");
        }
        let mut stopped_keys: Vec<_> = stopped.as_object().unwrap().keys().cloned().collect();
        let mut running_keys: Vec<_> = running.as_object().unwrap().keys().cloned().collect();
        stopped_keys.sort();
        running_keys.sort();
        assert_eq!(stopped_keys, running_keys, "both replies must use one flat schema");
        assert!(stopped.get("ok").is_none(), "status has no ok wrapper: {stopped}");
        assert_eq!(stopped["panel_visible"], json!(false));
        assert_eq!(stopped["panel_focused"], json!(false));
        assert_eq!(running["panel_visible"], json!(false));
        assert_eq!(running["panel_focused"], json!(false));
        assert!(running.get("macos").is_some());
        let maps = if cfg!(feature = "maps") { "available" } else { "unsupported" };
        for status in [&stopped, &running] {
            assert_eq!(status["features"]["maps"]["availability"], json!(maps));
        }
    }

    #[test]
    fn notify_is_unavailable_without_a_packaged_bundle() {
        use super::super::macos_services;
        assert_eq!(macos_services::notifications_available_for_test(), 0, "the test binary is not a packaged .app");
        let uses_before = macos_services::notification_center_uses_for_test();
        let error = macos_services::notify("Snapx tests", "this must not ask UserNotifications").unwrap_err();
        assert!(error.contains("packaged"), "{error}");
        assert_eq!(
            macos_services::notification_center_uses_for_test(),
            uses_before,
            "unavailable notifications must not touch UNUserNotificationCenter"
        );
    }

    #[test]
    fn completion_ignores_success_and_names_null_failures() {
        use super::super::macos_services::notification_failure_message;
        // A successful completion is never logged, even without a message.
        assert_eq!(notification_failure_message(1, std::ptr::null()), None);
        // A failure without native detail still gets the generic explanation.
        assert_eq!(
            notification_failure_message(0, std::ptr::null()),
            Some("macOS did not deliver the notification".to_string())
        );
        // A native failure detail is preserved verbatim.
        let detail = std::ffi::CString::new("notifications are disabled").unwrap();
        assert_eq!(
            notification_failure_message(0, detail.as_ptr()),
            Some("notifications are disabled".to_string())
        );
    }
}
