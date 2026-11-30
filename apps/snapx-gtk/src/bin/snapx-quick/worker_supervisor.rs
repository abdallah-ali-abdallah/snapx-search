//! One owner for every child process the panel keeps alive.
//!
//! The index service, the single `snapx serve` connection, the managed decision runtime, the face
//! scanner and the emoji worker are started here and reaped here. Face matching reuses the search
//! connection instead of spawning a `snapx serve` per photo.
use super::*;
use std::collections::HashMap;
use std::io::BufReader;
use std::sync::Mutex;

use futures_channel::oneshot;

/// The emoji encoder is one child per UI session; a signature change replaces it.
struct EmojiWorker {
    child: Child,
    input: ChildStdin,
    output: BufReader<std::process::ChildStdout>,
    signature: String,
}

impl Drop for EmojiWorker {
    fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }
}

/// The sendable half of the emoji worker: a background thread asks, the main loop never blocks.
#[derive(Clone)]
pub(super) struct EmojiPool {
    program: PathBuf,
    worker: std::sync::Arc<Mutex<Option<EmojiWorker>>>,
}

impl EmojiPool {
    fn new(program: PathBuf) -> Self {
        Self { program, worker: std::sync::Arc::new(Mutex::new(None)) }
    }

    pub(super) fn search(&self, query: &str, config: &embedding_settings::Embedding)
        -> anyhow::Result<Vec<snapx_app::quick::emoji::Emoji>> {
        use anyhow::Context;
        let mut slot = self.worker.lock().map_err(|_| anyhow::anyhow!("emoji worker lock poisoned"))?;
        let signature = config.signature();
        let replace = match slot.as_mut() {
            Some(worker) => worker.signature != signature || !matches!(worker.child.try_wait(), Ok(None)),
            None => true,
        };
        if replace {
            *slot = None;
            let mut command = Command::new(&self.program);
            command.arg("emoji-worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            config.apply(&mut command);
            let mut child = command.spawn()?;
            let input = child.stdin.take().context("emoji worker stdin")?;
            let output = BufReader::new(child.stdout.take().context("emoji worker stdout")?);
            *slot = Some(EmojiWorker { child, input, output, signature });
        }
        let result = (|| -> anyhow::Result<_> {
            let worker = slot.as_mut().unwrap();
            writeln!(worker.input, "{}", serde_json::json!({"query":query}))?;
            worker.input.flush()?;
            let mut line = String::new();
            if worker.output.read_line(&mut line)? == 0 { anyhow::bail!("emoji worker stopped"); }
            let value: Value = serde_json::from_str(&line)?;
            if let Some(error) = value.get("error").and_then(Value::as_str) { anyhow::bail!("{error}"); }
            Ok(value["rows"].as_array().context("invalid emoji worker response")?.iter().filter_map(|row| {
                Some(snapx_app::quick::emoji::Emoji { character: row["char"].as_str()?.to_string(), name: row["name"].as_str()?.to_string() })
            }).collect())
        })();
        if result.is_err() { *slot = None; }
        result
    }

    fn close(&self) {
        if let Ok(mut slot) = self.worker.lock() { *slot = None; }
    }
}

pub(super) struct WorkerSupervisor {
    index: Rc<index_supervisor::Supervisor>,
    scanner: settings_faces::Scanner,
    serve: RefCell<Option<Search>>,
    face_waiters: RefCell<HashMap<u64, oneshot::Sender<Result<Vec<snapx::faces::ImageFaceMatch>, String>>>>,
    emoji: EmojiPool,
    decision: Mutex<Option<std::thread::JoinHandle<()>>>,
    closed: Cell<bool>,
}

impl WorkerSupervisor {
    /// The one supervisor for a session: it creates and owns the index service.
    pub(super) fn new(program: PathBuf, settings: PathBuf, index: PathBuf, log: fn() -> Stdio) -> Rc<Self> {
        let index = Rc::new(index_supervisor::Supervisor::new(program.clone(), settings, index, log));
        Self::adopt(program, index)
    }

    /// Wrap an index supervisor someone else created (test harnesses).
    #[cfg(test)]
    pub(super) fn from_index(supervisor: Rc<index_supervisor::Supervisor>) -> Rc<Self> {
        Self::adopt(snapx_program(), supervisor)
    }

    fn adopt(program: PathBuf, index: Rc<index_supervisor::Supervisor>) -> Rc<Self> {
        Rc::new(Self {
            emoji: EmojiPool::new(program),
            index,
            scanner: settings_faces::Scanner::default(),
            serve: RefCell::new(None),
            face_waiters: RefCell::new(HashMap::new()),
            decision: Mutex::new(None),
            closed: Cell::new(false),
        })
    }

    pub(super) fn index(&self) -> Rc<index_supervisor::Supervisor> { self.index.clone() }

    pub(super) fn face_scanner(&self) -> settings_faces::Scanner { self.scanner.clone() }

    pub(super) fn serve_present(&self) -> bool {
        self.serve.borrow_mut().as_mut().is_some_and(Search::alive)
    }

    pub(super) fn serve_compatible(&self, settings: &snapx::settings::SettingsSnapshot) -> bool {
        self.serve.borrow().as_ref().is_some_and(|search| search.compatible(settings))
    }

    /// Start the one search child if it is not running. False means it could not start.
    pub(super) fn ensure_serve(&self, settings: &snapx::settings::SettingsSnapshot, wake: Option<reply_wake::Wake>) -> bool {
        if self.closed.get() { return false; }
        {
            let mut serve = self.serve.borrow_mut();
            if let Some(search) = serve.as_mut() {
                if search.alive() { return true; }
                // The engine exited on its own: reap it and start a fresh child.
                *serve = None;
            }
        }
        let spawned = spawn_search(settings, wake);
        let present = spawned.is_some();
        *self.serve.borrow_mut() = spawned;
        present
    }

    /// Drop the search child (and every face request waiting on it).
    pub(super) fn close_serve(&self) {
        let waiting = std::mem::take(&mut *self.face_waiters.borrow_mut());
        *self.serve.borrow_mut() = None;
        for (_, sender) in waiting {
            let _ = sender.send(Err("The search engine was restarted.".into()));
        }
    }

    /// Borrow the live search child for one request. `None` when it is not running.
    pub(super) fn with_serve<T>(&self, request: impl FnOnce(&mut Search) -> T) -> Option<T> {
        self.serve.borrow_mut().as_mut().map(request)
    }

    /// Ask the supervised serve connection for one photo's faces. The reply arrives through
    /// `complete_face_reply` on the main loop, so no second engine process is started.
    pub(super) fn face_matches(&self, settings: &snapx::settings::SettingsSnapshot, wake: Option<reply_wake::Wake>, image: PathBuf)
        -> oneshot::Receiver<Result<Vec<snapx::faces::ImageFaceMatch>, String>> {
        let (sender, receiver) = oneshot::channel();
        if !self.ensure_serve(settings, wake) {
            let _ = sender.send(Err("The search engine is unavailable.".into()));
            return receiver;
        }
        let id = self.with_serve(|search| search.face_matches(&image)).flatten();
        match id {
            Some(id) => { self.face_waiters.borrow_mut().insert(id, sender); }
            None => { let _ = sender.send(Err("The search engine stopped before matching faces.".into())); }
        }
        receiver
    }

    /// Route one engine reply to a waiting face request. False leaves it to the search dispatcher.
    pub(super) fn complete_face_reply(&self, value: &Value) -> bool {
        let Some(id) = value.get("id").and_then(Value::as_u64) else { return false };
        if !self.face_waiters.borrow().contains_key(&id) { return false; }
        let Some(sender) = self.face_waiters.borrow_mut().remove(&id) else { return false };
        let answer = value.get("face_matches").cloned()
            .ok_or_else(|| value.get("error").and_then(Value::as_str).unwrap_or("Face matching failed").to_string())
            .and_then(|matches| serde_json::from_value::<Vec<snapx::faces::ImageFaceMatch>>(matches).map_err(|error| error.to_string()));
        let _ = sender.send(answer);
        true
    }

    /// Install a scripted engine for a test and mark the panel connected.
    #[cfg(test)]
    pub(super) fn install_fixture(&self, search: Search) {
        *self.serve.borrow_mut() = Some(search);
    }

    /// Read the live engine handle from a test (pid, next request id, configuration).
    #[cfg(test)]
    pub(super) fn serve_ref(&self) -> std::cell::Ref<'_, Option<Search>> { self.serve.borrow() }

    /// The emoji worker as a `Send` handle, for lookups on a background thread.
    pub(super) fn emoji_pool(&self) -> EmojiPool { self.emoji.clone() }

    /// Stop every child and the managed decision runtime. Idempotent.
    pub(super) fn shutdown(&self) {
        if self.closed.replace(true) { return; }
        self.reap();
        self.stop_decision();
    }

    /// Kill and reap children without touching the decision runtime.
    fn reap(&self) {
        self.index.shutdown();
        self.close_serve();
        self.emoji.close();
    }

    /// Stop the managed decision runtime off the GTK thread; `join_decision` waits for it.
    pub(super) fn stop_decision(&self) {
        let mut slot = self.decision.lock().unwrap_or_else(|error| error.into_inner());
        if slot.is_some() { return; }
        *slot = Some(std::thread::spawn(|| {
            snapx::launcher_runtime::decision_runtime::ManagedDecision::global().stop();
        }));
    }

    pub(super) fn join_decision(&self) {
        if let Some(job) = self.decision.lock().unwrap_or_else(|error| error.into_inner()).take() {
            let _ = job.join();
        }
    }
}

impl Drop for WorkerSupervisor {
    fn drop(&mut self) {
        // Dropping a supervisor must not leave children behind, but it must not start a thread either.
        self.closed.set(true);
        self.reap();
    }
}

/// A detached replacement process: it waits for this one to exit, then starts the panel again.
pub(super) fn restart_detached() -> std::io::Result<()> {
    std::process::Command::new("sh")
        .arg("-c").arg("while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec \"$0\" background")
        .arg(std::env::current_exe()?)
        .arg(std::process::id().to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(directory: &Path, body: &str) -> PathBuf {
        let program = directory.join("fake-snapx");
        std::fs::write(&program, body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        program
    }

    fn settings(directory: &Path) -> PathBuf {
        let path = directory.join("settings.json");
        std::fs::write(&path, r#"{"roots":["/docs"]}"#).unwrap();
        path
    }

    fn supervisor(directory: &Path) -> Rc<WorkerSupervisor> {
        WorkerSupervisor::new(
            snapx_program(),
            directory.join("absent.json"),
            directory.join("index"),
            Stdio::null,
        )
    }

    fn pid_of(workers: &WorkerSupervisor) -> u32 {
        workers.serve_ref().as_ref().expect("serve child").child.id()
    }

    fn process_exists(pid: u32) -> bool {
        // Signal zero checks for a live process or an unreaped zombie on Linux and macOS.
        let status = unsafe { libc::kill(pid as libc::pid_t, 0) };
        status == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    #[test]
    fn one_serve_child_is_reused_restarted_and_reaped() {
        let directory = tempfile::tempdir().unwrap();
        let fake = script(directory.path(), "#!/bin/sh\nexec cat\n");
        query_session::with_file(settings(directory.path()), || with_test_program(fake, || {
            let workers = supervisor(directory.path());
            let snapshot = query_session::snapshot();
            assert!(workers.ensure_serve(&snapshot, None));
            let first = pid_of(&workers);
            assert!(process_exists(first), "the serve child is running");
            assert!(workers.ensure_serve(&snapshot, None), "an existing child answers");
            assert_eq!(pid_of(&workers), first, "one serve child per session");
            workers.close_serve();
            assert!(!workers.serve_present());
            assert!(!process_exists(first), "a closed serve child is killed and reaped");
            assert!(workers.ensure_serve(&snapshot, None));
            let second = pid_of(&workers);
            assert_ne!(second, first, "a restart starts a fresh child");
            assert!(process_exists(second), "the restarted serve child is running");
            workers.shutdown();
            assert!(!workers.serve_present());
            assert!(!process_exists(second), "shutdown kills and reaps the restarted child");
            assert!(!workers.ensure_serve(&snapshot, None), "a shut-down supervisor starts nothing");
        }));
    }

    #[test]
    fn face_requests_reuse_the_search_child() {
        let directory = tempfile::tempdir().unwrap();
        let fake = script(directory.path(), r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"op":"face_matches"'*)
      id=${line#*\"id\":}
      id=${id%%,*}
      id=${id%%[!0-9]*}
      printf '{"id":%s,"face_matches":[]}\n' "$id"
      ;;
  esac
done
"#);
        query_session::with_file(settings(directory.path()), || with_test_program(fake, || {
            let workers = supervisor(directory.path());
            let snapshot = query_session::snapshot();
            assert!(workers.ensure_serve(&snapshot, None));
            let search_pid = pid_of(&workers);
            let mut reply = workers.face_matches(&snapshot, None, PathBuf::from("/tmp/photo.jpg"));
            let line = workers.serve_ref().as_ref().unwrap().lines.recv_timeout(Duration::from_secs(5)).unwrap();
            let value: Value = serde_json::from_str(&line).unwrap();
            assert!(workers.complete_face_reply(&value), "the reply belongs to the face request");
            let matches = reply.try_recv().expect("face reply delivered").expect("no cancellation");
            assert!(matches.unwrap().is_empty());
            assert_eq!(pid_of(&workers), search_pid, "face matching must not start another engine");
            workers.shutdown();
        }));
    }

    #[test]
    fn shutdown_reaps_the_emoji_worker_and_is_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let workers = supervisor(directory.path());
        workers.shutdown();
        workers.shutdown();
        assert!(!workers.serve_present());
        assert!(workers.emoji_pool().worker.lock().unwrap().is_none());
    }
}
