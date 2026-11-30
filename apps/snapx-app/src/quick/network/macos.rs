//! One cancellable nettop stream, owned by a network-view subscription.
use super::collector::{Metadata, Parser};
use crate::quick::{apps::AppEntry, launcher::Row, process_macos};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
    Arc, Mutex, OnceLock, Weak,
};
use std::time::{Duration, Instant};

pub struct Monitor {
    control: Arc<Control>,
    receiver: Receiver<Result<Vec<Row>, String>>,
}

struct Control {
    stop: AtomicBool,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

static CONTROLS: OnceLock<Mutex<Vec<Weak<Control>>>> = OnceLock::new();

/// Normal application shutdown must join readers before its event loop exits.
pub fn shutdown() {
    let controls: Vec<_> = CONTROLS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    for control in &controls {
        control.stop.store(true, Ordering::Release);
    }
    for control in controls {
        if let Some(worker) = control
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = worker.join();
        }
    }
}

impl Monitor {
    pub fn start() -> Result<Self, String> {
        let mut command = Command::new("/usr/bin/nettop");
        command
            .args([
                "-c",
                "-n",
                "-x",
                "-d",
                "-L",
                "0",
                "-s",
                "1",
                "-J",
                "time,interface,state,bytes_in,bytes_out",
            ])
            .env("LC_ALL", "C")
            .env("NSUnbufferedIO", "YES");
        Self::with_command(command)
    }

    fn with_command(mut command: Command) -> Result<Self, String> {
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            worker: Mutex::new(None),
        });
        let cancelled = control.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("snapx-network".into())
            .spawn(move || {
                if let Err(error) = stream(&mut command, &cancelled.stop, |rows| {
                    // Keep a bounded queue: a blocked UI must not accumulate old frames.
                    match sender.try_send(Ok(rows)) {
                        Ok(()) | Err(mpsc::TrySendError::Full(_)) => true,
                        Err(mpsc::TrySendError::Disconnected(_)) => false,
                    }
                }) {
                    let _ = sender.try_send(Err(error));
                }
            })
            .map_err(|e| format!("Could not start network worker: {e}"))?;
        *control.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker);
        let mut controls = CONTROLS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        controls.retain(|control| control.strong_count() > 0);
        controls.push(Arc::downgrade(&control));
        Ok(Self { control, receiver })
    }

    pub fn try_recv(&self) -> Result<Result<Vec<Row>, String>, TryRecvError> {
        self.receiver.try_recv()
    }

    /// Intended for bounded, non-UI callers and tests that need proof of reaping.
    fn finish(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(worker) = self
            .control
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = worker.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // The nonblocking reader observes this within 50ms. Its Child guard
        // kills and waits even on errors; no UI callback waits on a subprocess.
        self.control.stop.store(true, Ordering::Release);
    }
}

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn nonblocking(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(format!(
            "Could not configure nettop pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn metadata(pid: u32) -> Metadata {
    let Some((start, uid, executable)) = process_macos::network_details(pid) else {
        return Metadata::default();
    };
    let bundle = executable
        .as_deref()
        .and_then(process_macos::bundle_path)
        .map(|p| p.to_string_lossy().into_owned());
    Metadata {
        start: Some(start),
        uid: Some(uid),
        executable: executable.map(|p| p.to_string_lossy().into_owned()),
        bundle,
    }
}

fn stream(
    command: &mut Command,
    stop: &AtomicBool,
    mut publish: impl FnMut(Vec<Row>) -> bool,
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut child = OwnedChild(
        command
            // nettop also polls stdin in logging mode. /dev/null is always
            // readable at EOF and makes its event loop spin. Keep the write
            // end of an unused pipe alive in OwnedChild until cancellation.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start Apple's network monitor: {e}"))?,
    );
    let mut stdout = child.0.stdout.take().ok_or("nettop stdout unavailable")?;
    let mut stderr = child.0.stderr.take().ok_or("nettop stderr unavailable")?;
    nonblocking(stdout.as_raw_fd())?;
    nonblocking(stderr.as_raw_fd())?;
    let mut parser = Parser::default();
    let mut pending = Vec::new();
    let mut errors = Vec::new();
    let mut buffer = [0u8; 32_768];
    let mut sequence = 0;
    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let mut eof = false;
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    errors.extend_from_slice(
                        &buffer[..n.min(4096usize.saturating_sub(errors.len()))],
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        // Bound work per iteration as well as line size so cancellation remains
        // responsive even when a helper continuously writes malformed output.
        for _ in 0..64 {
            match stdout.read(&mut buffer) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    pending.extend_from_slice(&buffer[..n]);
                    if pending.len() > 8 * 1024 * 1024 {
                        return Err("nettop output exceeded the frame limit".into());
                    }
                    let mut consumed = 0;
                    while let Some(end) = pending[consumed..].iter().position(|b| *b == b'\n') {
                        let end = consumed + end;
                        let line = String::from_utf8_lossy(&pending[consumed..end]);
                        if let Some(frame) = parser.push(&line, Instant::now()) {
                            last_frame = Instant::now();
                            sequence += 1;
                            if !publish(super::collector::rows(frame, sequence, metadata)) {
                                return Ok(());
                            }
                        }
                        consumed = end + 1;
                    }
                    pending.drain(..consumed);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("Could not read network observations: {e}")),
            }
        }
        if eof || child.0.try_wait().map_err(|e| e.to_string())?.is_some() {
            let detail = String::from_utf8_lossy(&errors);
            return Err(if detail.trim().is_empty() {
                "macOS network monitoring stopped".into()
            } else {
                format!("macOS network monitoring unavailable: {}", detail.trim())
            });
        }
        if last_frame.elapsed() > Duration::from_secs(5) {
            return Err("macOS network monitor stopped returning samples".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

pub fn sample(_apps: &[AppEntry]) -> Vec<Row> {
    let result = (|| {
        let mut monitor = Monitor::start()?;
        let deadline = Instant::now() + Duration::from_secs(6);
        let result = loop {
            match monitor.receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(rows)) if rows.first().is_some_and(|r| matches!(&r.action,
                    crate::actions::Action::InspectProcesses { network: Some(n), .. } if !n.warming_up)) => break Ok(rows),
                Ok(Ok(_)) => continue,
                Ok(Err(error)) => break Err(error),
                Err(_) => break Err("Timed out waiting for macOS network observations".into()),
            }
        };
        monitor.finish();
        result
    })();
    result.unwrap_or_else(|error| super::super::resource::info("Network usage unavailable", &error))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_reaps_owned_helper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pid");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "echo $$ > \"$1\"; exec /bin/sleep 30",
                "network-fixture",
            ])
            .arg(&path);
        let mut monitor = Monitor::with_command(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        monitor.finish();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
    #[test]
    fn failed_helper_returns_its_error_and_is_reaped() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo 'fixture access denied' >&2; exit 2"]);
        let mut monitor = Monitor::with_command(command).unwrap();
        let result = monitor
            .receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert!(result.contains("fixture access denied"), "{result}");
        monitor.finish();
    }

    #[test]
    fn dropping_subscription_reaps_without_blocking_its_caller() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pid");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "echo $$ > \"$1\"; exec /bin/sleep 30",
                "network-fixture",
            ])
            .arg(&path);
        let monitor = Monitor::with_command(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        drop(monitor);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn logging_helper_input_remains_open_until_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ready");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "echo ready > \"$1\"; read line; echo 'unexpected stdin EOF' >&2; exit 3",
                "network-fixture",
            ])
            .arg(&path);
        let mut monitor = Monitor::with_command(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(path.exists(), "helper never started");
        assert!(matches!(
            monitor.receiver.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        monitor.finish();
    }

    #[test]
    #[ignore = "requires live macOS nettop access"]
    fn live_transfer_has_socket_directions_paths_and_listener() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let reader = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let mut buffer = [0; 65536];
            while !done.load(Ordering::Acquire) {
                match socket.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => (),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        ()
                    }
                    Err(_) => break,
                }
            }
        });
        let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_write_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let done = stop.clone();
        let writer = std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                if socket.write_all(&[7; 65536]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        let mut monitor = Monitor::start().unwrap();
        let deadline = Instant::now() + Duration::from_secs(7);
        let mut observed = false;
        while Instant::now() < deadline {
            let Ok(Ok(rows)) = monitor.receiver.recv_timeout(Duration::from_secs(2)) else {
                break;
            };
            let Some(crate::actions::Action::InspectProcesses {
                network: Some(data),
                ..
            }) = rows.first().map(|r| &r.action)
            else {
                continue;
            };
            if data.warming_up {
                continue;
            }
            let own: Vec<_> = data
                .connections
                .iter()
                .filter(|s| s.pid == std::process::id() && s.local.ends_with(&format!(":{port}")))
                .collect();
            observed = own
                .iter()
                .any(|s| s.rates.download.unwrap_or(0.0) > 0.0 && s.executable.is_some())
                && own
                    .iter()
                    .any(|s| s.state == "Listen" && s.rates.download.is_none())
                && data.connections.iter().any(|s| {
                    s.pid == std::process::id()
                        && s.remote.ends_with(&format!(":{port}"))
                        && s.rates.upload.unwrap_or(0.0) > 0.0
                });
            if observed {
                break;
            }
        }
        monitor.finish();
        stop.store(true, Ordering::Release);
        writer.join().unwrap();
        reader.join().unwrap();
        assert!(observed, "Expected receiver, sender, executable metadata and listening socket in a live delta frame");
    }
}
