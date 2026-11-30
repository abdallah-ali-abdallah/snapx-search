//! Responsive stdio control plane; one worker owns all tool/engine state.
use super::*;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

const MAX_PENDING: usize = 8;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// The pipe is nonblocking so a child that stops reading cannot defeat cancellation.
pub(super) fn write_request(
    input: &mut (impl Write + AsRawFd),
    bytes: &[u8],
    control: &CallControl,
    mut check_access: impl FnMut() -> Result<()>,
) -> Result<()> {
    let mut written = 0;
    while written < bytes.len() {
        control.check()?;
        match input.write(&bytes[written..]) {
            Ok(0) => bail!("the search engine stopped reading requests"),
            Ok(count) => written += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                let mut ready = libc::pollfd {
                    fd: input.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                unsafe {
                    libc::poll(&mut ready, 1, 50);
                }
                check_access()?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) struct CallControl {
    cancelled: AtomicBool,
    deadline: Instant,
}
impl CallControl {
    fn new(timeout: Duration) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + timeout,
        }
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            bail!("Snapx MCP request cancelled");
        }
        if Instant::now() >= self.deadline {
            bail!("Snapx MCP request timed out; try again");
        }
        Ok(())
    }
}
struct Job {
    id: Value,
    params: Value,
    control: Arc<CallControl>,
}
enum Event {
    Line(std::io::Result<String>),
    End,
    Done(Value, std::result::Result<Value, (i64, String)>),
}

pub(super) fn run(args: &Arguments) -> Result<()> {
    let timeout = match args.values.get("--timeout-ms") {
        Some(value) => Duration::from_millis(
            value
                .parse::<u64>()
                .ok()
                .filter(|ms| (1..=3_600_000).contains(ms))
                .context("--timeout-ms must be between 1 and 3600000")?,
        ),
        None => DEFAULT_TIMEOUT,
    };
    let (events, input) = mpsc::sync_channel(16);
    let reader = events.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if reader.send(Event::Line(line)).is_err() {
                return;
            }
        }
        let _ = reader.send(Event::End);
    });
    let (jobs, work) = mpsc::sync_channel::<Job>(1);
    let args = args.clone();
    let worker = std::thread::spawn(move || {
        // Rc/RefCell settings and SQLite engine ownership never cross threads.
        let file = Rc::new(RefCell::new(FileCache::new(
            paths::settings_file(),
            McpSettings::default(),
            |bytes| serde_json::from_slice(bytes).map_err(|error| error.to_string()),
        )));
        let mut session = Session {
            args: &args,
            file,
            engine: None,
            last_handle: 0,
        };
        loop {
            let next = if session.engine.is_some() {
                work.recv_timeout(POLICY_INTERVAL)
            } else {
                work.recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            };
            match next {
                Ok(job) => {
                    let outcome = call(&mut session, &job.params, job.control);
                    if events.send(Event::Done(job.id, outcome)).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let settings = read_settings(&session.file);
                    session.reconcile(settings.as_deref().ok());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    let mut active: Option<(Value, Arc<CallControl>)> = None;
    let mut pending: VecDeque<Job> = VecDeque::new();
    let outcome = (|| -> Result<()> {
        while let Ok(event) = input.recv() {
            match event {
                Event::End => break,
                Event::Done(id, result) => {
                    if let Some((current, control)) = active.take() {
                        debug_assert_eq!(id, current);
                        if !control.cancelled.load(Ordering::Acquire) {
                            match result {
                                Ok(value) => reply(Some(id), value),
                                Err((code, error)) => refuse(Some(id), code, error),
                            }
                        }
                    }
                }
                Event::Line(line) => {
                    let line = line?;
                    let request: Value = match serde_json::from_str(line.trim()) {
                        Ok(value) => value,
                        Err(error) => {
                            eprintln!("not a JSON-RPC message: {error}");
                            continue;
                        }
                    };
                    let id = request.get("id").filter(|id| !id.is_null()).cloned();
                    match request["method"].as_str() {
                        Some("initialize") => reply(id, handshake(&request)),
                        Some("tools/list") => reply(id, json!({"tools":tools()})),
                        Some("ping") => reply(id, json!({})),
                        Some("notifications/cancelled") => {
                            if let Some(cancelled) = request["params"].get("requestId") {
                                if let Some((current, control)) = &active {
                                    if current == cancelled {
                                        control.cancel();
                                    }
                                }
                                pending.retain(|job| &job.id != cancelled);
                            }
                        }
                        Some("tools/call") => {
                            if let Some(id) = id {
                                if active.as_ref().is_some_and(|(current, _)| current == &id)
                                    || pending.iter().any(|job| job.id == id)
                                {
                                    refuse(Some(id), -32600, "request id is already in use".into());
                                } else if pending.len() >= MAX_PENDING {
                                    refuse(
                                        Some(id),
                                        -32000,
                                        "Snapx MCP is busy; retry after the pending calls finish"
                                            .into(),
                                    );
                                } else {
                                    pending.push_back(Job {
                                        id,
                                        params: request["params"].clone(),
                                        control: Arc::new(CallControl::new(timeout)),
                                    });
                                }
                            }
                        }
                        Some(_) if id.is_none() => {}
                        Some(method) => refuse(id, -32601, format!("unknown method: {method}")),
                        None => refuse(id, -32600, "no method".into()),
                    }
                }
            }
            if active.is_none() {
                if let Some(job) = pending.pop_front() {
                    active = Some((job.id.clone(), job.control.clone()));
                    jobs.send(job).context("Snapx MCP worker stopped")?;
                }
            }
        }
        Ok(())
    })();
    if let Some((_, control)) = active {
        control.cancel();
    }
    drop(jobs);
    // Do not block a worker publishing its final reply after stdin closed.
    drop(input);
    worker
        .join()
        .map_err(|_| anyhow!("Snapx MCP worker stopped unexpectedly"))?;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;

    #[test]
    fn pipe_backpressure_does_not_prevent_cancellation_or_deadlines() {
        for cancel in [true, false] {
            let mut descriptors = [0; 2];
            assert_eq!(unsafe { libc::pipe(descriptors.as_mut_ptr()) }, 0);
            for fd in descriptors {
                assert_eq!(
                    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
                    0
                );
            }
            let _reader = unsafe { std::fs::File::from_raw_fd(descriptors[0]) };
            let mut writer = unsafe { std::fs::File::from_raw_fd(descriptors[1]) };
            let flags = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETFL) };
            assert_eq!(
                unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
                0
            );
            let control = Arc::new(CallControl::new(if cancel {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(50)
            }));
            let canceller = cancel.then(|| {
                let control = control.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(50));
                    control.cancel();
                })
            });
            let started = Instant::now();
            let error = write_request(&mut writer, &vec![0; 2 * 1024 * 1024], &control, || Ok(()))
                .unwrap_err();
            assert!(error
                .to_string()
                .contains(if cancel { "cancelled" } else { "timed out" }));
            assert!(started.elapsed() < Duration::from_secs(1));
            if let Some(canceller) = canceller {
                canceller.join().unwrap();
            }
        }
    }
}
