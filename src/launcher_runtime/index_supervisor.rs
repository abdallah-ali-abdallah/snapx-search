//! Opt-in supervisor for background index passes. This module never prunes roots.
use std::{io::{BufRead, BufReader, Write}, path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::{atomic::{AtomicBool, AtomicU64, Ordering}, mpsc, Arc, Mutex}, time::{Duration, Instant}};
use serde_json::Value;
use super::{embedding_settings, folder_settings, index_activity, index_watch, note_settings};

pub type Status = Arc<Mutex<String>>;
pub type PowerProbe = Arc<dyn Fn(bool, bool) -> (Option<bool>, Option<bool>) + Send + Sync>;
pub struct Supervisor { pub queue: index_activity::QueueCache, pub activity: index_activity::Shared, pub status: Status, pub generation: Arc<AtomicU64>, pub paused: Arc<AtomicBool>, stop: Arc<AtomicBool>, done: Arc<AtomicBool>, manual: Arc<Mutex<ManualState>> }

#[derive(Default)]
struct ManualState { reserved: bool, ready: bool }

/// Reserves a manual pass until its helper has exited. The supervisor acknowledges the
/// reservation only after stopping and reaping its automatic helper, including on macOS.
/// Dropping the reservation restores automatic supervision without changing session pause.
pub struct ManualPass { state: Arc<Mutex<ManualState>>, paused: Arc<AtomicBool> }
impl ManualPass {
    pub fn is_ready(&self) -> bool { self.state.lock().unwrap().ready }
    /// A successful clear must stay empty until the user resumes or indexes again.
    pub fn keep_paused(&self) { self.paused.store(true, Ordering::SeqCst); }
}
impl Drop for ManualPass {
    fn drop(&mut self) { *self.state.lock().unwrap() = ManualState::default(); }
}
impl Supervisor {
    pub fn new(binary: PathBuf, settings: PathBuf, index: PathBuf, log: fn() -> Stdio) -> Self {
        Self::with_power_probe(binary, settings, index, Arc::new(|battery_ok, saver_ok| (
            if battery_ok { None } else { battery_state(Path::new("/sys/class/power_supply")) },
            if saver_ok { None } else { power_profile() },
        )), log)
    }
    /// Starts supervision with injected power and log providers, keeping desktop I/O outside the runtime.
    pub fn with_power_probe(binary: PathBuf, settings: PathBuf, index: PathBuf, power: PowerProbe, log: fn() -> Stdio) -> Self {
        let status = Arc::new(Mutex::new("Automatic indexing off".to_string()));
        let activity = index_activity::Shared::default();
        let worker_activity = activity.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let manual = Arc::new(Mutex::new(ManualState::default()));
        let worker_manual = manual.clone();
        let (worker_status, worker_stop, worker_generation, worker_paused) = (status.clone(), stop.clone(), generation.clone(), paused.clone());
        let worker_done = done.clone();
        let queue = index_activity::QueueCache::default();
        let worker_queue = queue.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(binary, settings, index, worker_status, worker_stop, worker_generation, worker_paused, power, worker_activity, worker_queue, worker_manual, log)));
            worker_done.store(true, Ordering::Release);
            if let Err(payload) = result { std::panic::resume_unwind(payload); }
        });
        Self { queue, activity, status, stop, generation, paused, done, manual }
    }
    pub fn shutdown(&self) { self.stop.store(true, Ordering::Relaxed); }
    pub fn shutdown_complete(&self) -> bool { self.done.load(Ordering::Acquire) }
    pub fn manual_pass(&self) -> Result<ManualPass, String> {
        if self.stop.load(Ordering::Relaxed) || self.shutdown_complete() {
            return Err("Index supervision is shutting down".into());
        }
        let mut state = self.manual.lock().unwrap();
        if state.reserved { return Err("A manual indexing pass is already in progress".into()); }
        *state = ManualState { reserved: true, ready: false };
        Ok(ManualPass { state: self.manual.clone(), paused: self.paused.clone() })
    }
}
impl Drop for Supervisor { fn drop(&mut self) { self.shutdown(); } }
fn report(status: &Status, text: &str) { if let Ok(mut value) = status.lock() { *value = text.to_string(); } }

struct Job { child: Child, stdin: ChildStdin, rx: mpsc::Receiver<String>, requests: Arc<Mutex<Option<Value>>>, saw_idle: bool, saw_exit: bool, failure: Option<String> }
impl Drop for Job { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }
fn halt(job: &mut Option<Job>, deadline: &mut Option<Instant>, now: Instant, activity: &index_activity::Shared) -> bool {
    let Some(running) = job.as_mut() else { *deadline = None; return false };
    if deadline.is_none() {
        let _ = writeln!(running.stdin, "stop").and_then(|()| running.stdin.flush());
        *deadline = Some(now + Duration::from_secs(3));
    }
    if running.child.try_wait().ok().flatten().is_some() || deadline.is_some_and(|end| now >= end) {
        job.take(); *deadline = None; if let Ok(mut tracker) = activity.lock() { tracker.finish(); } false
    } else { true }
}
fn spawn(binary: &Path, settings: &Value, index: &Path, log: fn() -> Stdio) -> Result<Job, String> {
    let args = folder_settings::args(settings, index)?;
    let mut command = Command::new(binary);
    command.args(args)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log());
    embedding_settings::Embedding::from_settings(settings).apply(&mut command);
    if let Some(limit) = settings.get("embedding_parallel_requests").and_then(|value| value.as_u64().or_else(|| value.as_str().and_then(|text| text.parse().ok()))) {
        command.env("SNAPX_EMBED_PARALLEL", limit.clamp(1, crate::http_embed::MAX_PARALLEL_REQUESTS as u64).to_string());
    }
    // A child must not survive the launcher if it exits unexpectedly. It keeps the launcher's
    // process group because the stop path already writes `stop` and then kills it.
    crate::spawn_guard::configure(&mut command, std::process::id(), false);
    let mut child = command.spawn().map_err(|e| format!("Cannot start automatic indexing: {e}"))?;
    let Some(stdin) = child.stdin.take() else { let _ = child.kill(); let _ = child.wait(); return Err("Index input unavailable".into()) };
    let Some(stdout) = child.stdout.take() else { let _ = child.kill(); let _ = child.wait(); return Err("Index output unavailable".into()) };
    let (tx, rx) = mpsc::channel();
    let requests = Arc::new(Mutex::new(None));
    let latest_requests = requests.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<Value>(&line) {
                if event.get("event").and_then(Value::as_str) == Some("embedding_requests") {
                    if let Ok(mut latest) = latest_requests.lock() { *latest = Some(event); }
                    continue;
                }
            }
            if tx.send(line).is_err() { break; }
        }
    });
    Ok(Job { child, stdin, rx, requests, saw_idle: false, saw_exit: false, failure: None })
}

#[cfg(target_os = "linux")]
fn power_profile() -> Option<bool> {
    let mut child = Command::new("powerprofilesctl").arg("get").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let until = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                use std::io::Read;
                let mut output = String::new(); child.stdout.take()?.take(1024).read_to_string(&mut output).ok()?;
                return match output.trim() { "power-saver" => Some(true), "balanced" | "performance" => Some(false), _ => None };
            }
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            _ => { let _ = child.kill(); let _ = child.wait(); return None; }
        }
    }
}

#[cfg(target_os = "macos")]
fn power_profile() -> Option<bool> {
    let output = Command::new("pmset").arg("-g").stdin(Stdio::null()).output().ok()?;
    if !output.status.success() { return None; }
    parse_low_power(&String::from_utf8_lossy(&output.stdout))
}

/// `pmset -g` prints a `lowpowermode` line on macOS 12+.
#[cfg(target_os = "macos")]
fn parse_low_power(output: &str) -> Option<bool> {
    output.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        (parts.next() == Some("lowpowermode"))
            .then(|| parts.next())
            .flatten()
            .and_then(|value| match value { "1" => Some(true), "0" => Some(false), _ => None })
    })
}

#[cfg(target_os = "linux")]
fn battery_state(root: &Path) -> Option<bool> {
    let mut battery = false; let mut online = false; let mut discharging = false;
    for entry in std::fs::read_dir(root).ok()? {
        let path = entry.ok()?.path();
        let kind = std::fs::read_to_string(path.join("type")).ok()?;
        match kind.trim() {
            "Battery" if std::fs::read_to_string(path.join("scope")).map(|s| s.trim() != "Device").unwrap_or(true) => {
                battery = true; let state = std::fs::read_to_string(path.join("status")).ok()?;
                match state.trim() { "Discharging" => discharging = true, "Charging" | "Full" | "Not charging" => {}, _ => return None }
            }
            "Mains" | "USB" | "USB_C" => { if std::fs::read_to_string(path.join("online")).map(|s| s.trim() == "1").unwrap_or(false) { online = true; } }
            _ => {}
        }
    }
    if battery && !online && !discharging { None } else { Some(battery && !online && discharging) }
}

#[cfg(target_os = "macos")]
fn battery_state(_root: &Path) -> Option<bool> {
    let output = Command::new("pmset").args(["-g", "batt"]).stdin(Stdio::null()).output().ok()?;
    if !output.status.success() { return None; }
    parse_pmset_battery(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "macos")]
fn parse_pmset_battery(output: &str) -> Option<bool> {
    let first = output.lines().next()?;
    if first.contains("Battery Power") { Some(true) }
    else if first.contains("AC Power") { Some(false) }
    else { None }
}

fn run(binary: PathBuf, settings_path: PathBuf, index: PathBuf, status: Status, shutdown: Arc<AtomicBool>, generation: Arc<AtomicU64>, paused: Arc<AtomicBool>, power: PowerProbe, activity: index_activity::Shared, queue_cache: index_activity::QueueCache, manual: Arc<Mutex<ManualState>>, log: fn() -> Stdio) {
    let mut fingerprint = String::new();
    let mut watchers: Vec<index_watch::Watcher> = Vec::new();
    let mut job: Option<Job> = None;
    let mut dirty = false;
    let mut retry_after = Instant::now();
    let mut stop_deadline: Option<Instant> = None;
    let mut warning: Option<String> = None;
    let mut queue = None;
    let mut queue_checked: Option<Instant> = None;
    // Joplin writes to its database, not to a watched folder: ask again every few minutes.
    let mut last_note_check = Instant::now();
    while !shutdown.load(Ordering::Relaxed) {
        let now = Instant::now();
        // A reservation, unlike a fixed sleep or the activity tracker, is acknowledged only
        // when our child has released the index lock. Keep it ahead of every settings/power path.
        if manual.lock().unwrap().reserved {
            let stopping = halt(&mut job, &mut stop_deadline, now, &activity);
            if !stopping { manual.lock().unwrap().ready = true; }
            dirty = true; warning = None; retry_after = now;
            let text = if stopping { "Stopping automatic indexing for a manual pass…".into() }
                else { activity.lock().map(|tracker| {
                    if tracker.running { tracker.tray_status(None) }
                    else { "Automatic indexing paused for a manual pass".into() }
                }).unwrap_or_else(|_| "Manual indexing in progress".into()) };
            report(&status, &text);
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let settings = match folder_settings::read(&settings_path) {
            Ok(value) => value,
            Err(error) => { halt(&mut job, &mut stop_deadline, now, &activity); watchers.clear(); fingerprint.clear(); report(&status, &format!("Automatic indexing paused: {error}")); std::thread::sleep(Duration::from_secs(2)); continue; }
        };
        let enabled = settings.get("launcher_auto_index").and_then(Value::as_bool).unwrap_or(false);
        if !enabled {
            let stopping = halt(&mut job, &mut stop_deadline, now, &activity);
            watchers.clear(); fingerprint.clear(); dirty = false; warning = None;
            report(&status, if stopping { "Stopping automatic indexing…" } else { "Automatic indexing off" }); std::thread::sleep(Duration::from_secs(2)); continue;
        }
        if paused.load(Ordering::Relaxed) {
            let stopping = halt(&mut job, &mut stop_deadline, now, &activity);
            watchers.clear(); fingerprint.clear(); dirty = true; warning = None;
            report(&status, if stopping { "Pausing automatic indexing…" } else { "Automatic indexing paused for this session" });
            std::thread::sleep(Duration::from_secs(1)); continue;
        }
        let notes_enabled = note_settings::enabled(&settings);
        if notes_enabled && now.duration_since(last_note_check) >= Duration::from_secs(300) {
            last_note_check = now;
            dirty = true;
        }
        let signature = serde_json::json!({"roots": settings.get("roots"), "skipped": settings.get("excluded_folders"), "types": settings.get("excluded_types"), "code": settings.get("code_roots"), "code_skipped": settings.get("code_excluded"), "notes": settings.get("notes"), "remote_cloud": settings.get("remote_cloud"), "embedding": embedding_settings::Embedding::from_settings(&settings).signature()}).to_string();
        if signature != fingerprint {
            if halt(&mut job, &mut stop_deadline, now, &activity) { report(&status, "Updating automatic indexing settings…"); std::thread::sleep(Duration::from_secs(1)); continue; }
            watchers.clear(); warning = None; dirty = true; retry_after = now;
            let list = |key: &str| -> Vec<PathBuf> { settings.get(key).and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_str).map(PathBuf::from).collect()).unwrap_or_default() };
            let mut root = list("roots");
            for vault in note_settings::vaults(&settings).into_iter().chain(super::macos_sources::onedrive_roots(&settings)) {
                let vault = PathBuf::from(vault);
                if !root.contains(&vault) { root.push(vault); }
            }
            let code = list("code_roots");
            let invalid = root.iter().chain(code.iter()).chain(list("excluded_folders").iter()).chain(list("code_excluded").iter()).any(|p| !p.is_absolute());
            if invalid { report(&status, "Automatic indexing paused: folder paths must be absolute"); fingerprint.clear(); std::thread::sleep(Duration::from_secs(2)); continue; }
            for (roots, excluded) in [(root, list("excluded_folders")), (code, list("code_excluded"))] {
                if !roots.is_empty() {
                    match index_watch::Watcher::new(roots, excluded, now) { Ok(watcher) => watchers.push(watcher), Err(e) => { warning = Some(format!("Cannot watch folders: {e}")); } }
                }
            }
            if warning.is_some() { watchers.clear(); retry_after = now + Duration::from_secs(60); }
            fingerprint = signature;
        }
        if watchers.is_empty() && !notes_enabled {
            report(&status, warning.as_deref().unwrap_or("Automatic indexing paused: add a folder or note source"));
            if warning.is_some() && now >= retry_after { fingerprint.clear(); }
            std::thread::sleep(Duration::from_secs(2)); continue;
        }
        let mut watch_failure = None;
        for watcher in &mut watchers {
            match watcher.poll(now) { Ok(true) => dirty = true, Ok(false) => {}, Err(e) => { watch_failure = Some(format!("Folder watcher failed: {e}")); } }
        }
        if let Some(error) = watch_failure {
            if job.take().is_some() { if let Ok(mut tracker) = activity.lock() { tracker.finish(); } } watchers.clear(); warning = Some(error); dirty = true; retry_after = now + Duration::from_secs(60);
            report(&status, warning.as_deref().unwrap()); std::thread::sleep(Duration::from_secs(2)); continue;
        }
        let battery_ok = settings.get("index_on_battery").and_then(Value::as_bool).unwrap_or(true);
        let saver_ok = settings.get("index_on_power_saver").and_then(Value::as_bool).unwrap_or(false);
        let (on_battery, power_saver) = power(battery_ok, saver_ok);
        let allowed = index_watch::power_allowed(battery_ok, saver_ok, on_battery, power_saver);
        if !allowed {
            if job.is_some() { dirty = true; }
            halt(&mut job, &mut stop_deadline, now, &activity);
            report(&status, "Automatic indexing paused by power policy or unavailable power status");
            std::thread::sleep(Duration::from_secs(2)); continue;
        }
        if stop_deadline.is_some() {
            if halt(&mut job, &mut stop_deadline, now, &activity) {
                report(&status, "Stopping automatic indexing…");
                std::thread::sleep(Duration::from_secs(1)); continue;
            }
        }
        if let Some(running) = job.as_mut() {
            if let Some(event) = running.requests.lock().ok().and_then(|mut latest| latest.take()) {
                if let Ok(mut tracker) = activity.lock() { tracker.event(&event); }
            }
            let mut output_done = false;
            for _ in 0..100 {
                let line = match running.rx.try_recv() { Ok(line) => line, Err(mpsc::TryRecvError::Disconnected) => { output_done = true; break; }, Err(mpsc::TryRecvError::Empty) => break };
                if let Ok(event) = serde_json::from_str::<Value>(&line) {
                    if let Ok(mut tracker) = activity.lock() { tracker.event(&event); }
                    match event.get("event").and_then(Value::as_str).unwrap_or("") {
                        "idle" => running.saw_idle = true, "exit" => running.saw_exit = true,
                        "error" | "incomplete_scan" => running.failure = Some(event.get("message").and_then(Value::as_str).unwrap_or("Indexing failed").to_string()),
                        "notes" => running.failure = Some(event.get("message").and_then(Value::as_str).unwrap_or("Joplin notes could not be read").to_string()),
                        "waiting" => running.failure = Some("Index model is unavailable".into()),
                        "missing" => running.failure = Some("One or more folders are unavailable".into()),
                        _ => {}
                    }
                }
            }
            match running.child.try_wait() {
                Ok(Some(exit)) if output_done => {
                    if !exit.success() || !running.saw_idle || !running.saw_exit || running.failure.is_some() {
                        warning = Some(running.failure.clone().unwrap_or_else(|| "Indexing did not complete".into())); dirty = true; retry_after = now + Duration::from_secs(60);
                    } else {
                        warning = None; retry_after = now + Duration::from_secs(10); generation.fetch_add(1, Ordering::Relaxed);
                        queue = index_activity::read_queue(&index).ok();
                        queue_cache.publish(&index, queue.as_ref());
                    }
                    job.take(); stop_deadline = None; if let Ok(mut tracker) = activity.lock() { tracker.finish(); }
                }
                Err(error) => { warning = Some(format!("Index process failed: {error}")); dirty = true; retry_after = now + Duration::from_secs(60); job.take(); stop_deadline = None; if let Ok(mut tracker) = activity.lock() { tracker.finish(); } }
                _ => {}
            }
        }
        if job.is_none() && dirty && now >= retry_after {
            match spawn(&binary, &settings, &index, log) {
                Ok(started) => { job = Some(started); dirty = false; warning = None; queue = None; queue_checked = None; }
                Err(error) => { warning = Some(error); retry_after = now + Duration::from_secs(60); }
            }
        }
        if job.is_some() {
            // Read snapshots off the UI thread and reuse them between refreshes, including while a long step runs.
            if queue_checked.is_none_or(|checked| now.saturating_duration_since(checked) >= Duration::from_secs(3)) {
                let (current, code) = activity.lock().map(|tracker| (tracker.current.clone(), tracker.current_code)).unwrap_or_default();
                queue = index_activity::read_queue_for(&index, &current, code).ok();
                queue_cache.publish(&index, queue.as_ref());
                queue_checked = Some(now);
            }
            let text = activity.lock().map(|tracker| tracker.tray_status(queue.as_ref())).unwrap_or_else(|_| "Index status unavailable".into());
            report(&status, &text);
        }
        else if let Some(error) = warning.as_deref() { report(&status, &format!("Automatic indexing waiting: {error}")); }
        else if watchers.iter().any(index_watch::Watcher::incomplete) { report(&status, "Watching folders; some paths need periodic rescans"); }
        else {
            let text = queue.as_ref().and_then(index_activity::Queue::completion_percent)
                .map(|percent| format!("Files indexed: {percent:.1}%\nWatching folders for changes"))
                .unwrap_or_else(|| "Watching folders for changes".into());
            report(&status, &text);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if job.take().is_some() { if let Ok(mut tracker) = activity.lock() { tracker.finish(); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn power_supply_fails_closed_for_unreadable_state() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(battery_state(root.path()), Some(false));
        let bat = root.path().join("bat"); std::fs::create_dir(&bat).unwrap();
        std::fs::write(bat.join("type"), "Battery\n").unwrap();
        assert_eq!(battery_state(root.path()), None);
        std::fs::write(bat.join("status"), "Discharging\n").unwrap();
        assert_eq!(battery_state(root.path()), Some(true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn power_supply_distinguishes_ac_batteries_and_peripheral_devices() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(battery_state(&root.path().join("missing")), None);
        let battery = root.path().join("battery"); let mains = root.path().join("mains");
        for path in [&battery, &mains] { std::fs::create_dir(path).unwrap(); }
        std::fs::write(battery.join("type"), "Battery").unwrap();
        std::fs::write(mains.join("type"), "USB_C").unwrap();
        std::fs::write(battery.join("status"), "Full").unwrap();
        std::fs::write(mains.join("online"), "0").unwrap();
        assert_eq!(battery_state(root.path()), None, "a full battery without AC cannot establish a power source");
        std::fs::write(mains.join("online"), "1").unwrap();
        for state in ["Full", "Charging", "Not charging", "Discharging"] {
            std::fs::write(battery.join("status"), state).unwrap();
            assert_eq!(battery_state(root.path()), Some(false), "{state} with AC");
        }
        std::fs::write(battery.join("status"), "Unknown").unwrap();
        assert_eq!(battery_state(root.path()), None);
        std::fs::write(battery.join("scope"), "Device").unwrap();
        std::fs::write(mains.join("online"), "0").unwrap();
        assert_eq!(battery_state(root.path()), Some(false), "peripheral batteries do not constrain indexing");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pmset_power_sources_are_parsed() {
        assert_eq!(parse_pmset_battery("Now drawing from 'AC Power'\n"), Some(false));
        assert_eq!(parse_pmset_battery("Now drawing from 'Battery Power'\n"), Some(true));
        assert_eq!(parse_pmset_battery("unknown\n"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pmset_low_power_mode_is_parsed() {
        assert_eq!(parse_low_power("System-wide power settings:\n lowpowermode         1\n"), Some(true));
        assert_eq!(parse_low_power("System-wide power settings:\n lowpowermode         0\n"), Some(false));
        assert_eq!(parse_low_power("System-wide power settings:\n"), None);
    }

    #[test]
    fn helper_spawn_keeps_embedding_configuration_and_bounds_parallelism() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let helper = dir.path().join("helper");
        std::fs::write(&helper, "#!/bin/sh\nprintf '%s\\n' \"$SNAPX_EMBED_PARALLEL\" \"$SNAPX_EMBED_URL\" \"$SNAPX_EMBED_MODEL\" \"$@\"\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (configured, expected) in [(serde_json::json!(1), "1"), (serde_json::json!(99), "99"), (serde_json::json!(1000), "1000"), (serde_json::json!(1001), "1000"), (serde_json::json!("0"), "1")] {
            let settings = serde_json::json!({"roots":[dir.path()], "embedding_parallel_requests":configured,
                "embedding_source":"server", "embedding_endpoint":"http://127.0.0.1:1234", "embedding_model":"fixture"});
            let mut job = spawn(&helper, &settings, &dir.path().join("index"), Stdio::null).unwrap();
            let lines: Vec<_> = (0..11).map_while(|_| job.rx.recv_timeout(Duration::from_secs(3)).ok()).collect();
            assert_eq!(&lines[..3], &[expected, "http://127.0.0.1:1234/v1/embeddings", "fixture"]);
            assert!(lines.iter().any(|line| line == "index-service"));
            assert!(!lines.iter().any(|line| line == "--prune"));
            assert!(job.child.wait().unwrap().success());
        }
        assert!(spawn(&helper, &serde_json::json!({}), dir.path(), Stdio::null).err().unwrap().contains("Add at least"));
        assert!(spawn(&dir.path().join("missing"), &serde_json::json!({"roots":[dir.path()]}), dir.path(), Stdio::null).err().unwrap().contains("Cannot start automatic indexing"));
    }

    #[test]
    fn halting_stops_a_helper_and_enforces_the_deadline() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let helper = dir.path().join("helper");
        std::fs::write(&helper, "#!/bin/sh\nwhile read line; do :; done\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let settings = serde_json::json!({"roots":[dir.path()]});
        let mut job = Some(spawn(&helper, &settings, dir.path(), Stdio::null).unwrap());
        let pid = job.as_ref().unwrap().child.id();
        let activity = index_activity::Shared::default(); activity.lock().unwrap().running = true;
        let now = Instant::now(); let mut deadline = None;
        assert!(halt(&mut job, &mut deadline, now, &activity));
        assert_eq!(deadline, Some(now + Duration::from_secs(3)));
        assert!(!halt(&mut job, &mut deadline, now + Duration::from_secs(4), &activity));
        assert!(job.is_none() && deadline.is_none());
        assert!(!activity.lock().unwrap().running);
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0, "the owned helper was reaped");
        assert!(!halt(&mut job, &mut deadline, now, &activity));
    }

    fn await_status(supervisor: &Supervisor, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if supervisor.status.lock().unwrap().contains(expected) { return; }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("expected {expected:?}, got {:?}", supervisor.status.lock().unwrap());
    }

    #[test]
    fn manual_pass_waits_for_reaping_and_prevents_restarts_until_released() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper");
        let runs = dir.path().join("runs");
        let watched = dir.path().join("watched");
        let vault = dir.path().join("vault");
        std::fs::create_dir(&watched).unwrap();
        std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
        // Ignore stop so this exercises the supervisor's forced kill/wait deadline too.
        std::fs::write(&helper, format!("#!/bin/sh\necho $$ >> '{}'\nwhile read line; do :; done\n", runs.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(&settings, serde_json::json!({"launcher_auto_index":true,"roots":[watched]}).to_string()).unwrap();
        let supervisor = Supervisor::with_power_probe(helper, settings.clone(), dir.path().join("index"),
            Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
        let until = Instant::now() + Duration::from_secs(8);
        let pid: i32 = loop {
            if let Some(pid) = std::fs::read_to_string(&runs)
                .ok()
                .and_then(|contents| contents.trim().parse().ok())
            {
                break pid;
            }
            assert!(Instant::now() < until, "helper did not publish its PID");
            std::thread::sleep(Duration::from_millis(20));
        };
        let manual = supervisor.manual_pass().unwrap();
        assert!(!manual.is_ready(), "requesting a pause is not an acknowledgement");
        assert!(supervisor.manual_pass().is_err(), "duplicate clicks cannot start a second helper");
        let until = Instant::now() + Duration::from_secs(8);
        while !manual.is_ready() && Instant::now() < until { std::thread::sleep(Duration::from_millis(20)); }
        assert!(manual.is_ready());
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "acknowledgement requires reaping the old helper");
        // Even a settings change must not start an automatic helper during a manual pass.
        std::fs::write(&settings, serde_json::json!({"launcher_auto_index":true,"roots":[watched],
            "notes":{"obsidian_vaults":[vault]}}).to_string()).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
        manual.keep_paused();
        drop(manual);
        await_status(&supervisor, "paused for this session");
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
        supervisor.paused.store(false, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_secs(8);
        while std::fs::read_to_string(&runs).unwrap().lines().count() < 2 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 2,
            "supervisor after resume: {:?}", supervisor.status.lock().unwrap());
        supervisor.shutdown();
    }

    #[test]
    fn invalid_configuration_and_spawn_failures_remain_visible_and_do_not_index() {
        let dir = tempfile::tempdir().unwrap(); let settings = dir.path().join("settings.json");
        let index = dir.path().join("index");
        std::fs::write(&settings, "{broken").unwrap();
        let supervisor = Supervisor::with_power_probe(dir.path().join("missing-helper"), settings.clone(), index.clone(),
            Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
        await_status(&supervisor, "Invalid settings");
        let save = |value: Value| {
            let temporary = settings.with_extension("tmp");
            std::fs::write(&temporary, value.to_string()).unwrap(); std::fs::rename(temporary, &settings).unwrap();
        };
        save(serde_json::json!({"launcher_auto_index":true}));
        await_status(&supervisor, "add a folder or note source");
        save(serde_json::json!({"launcher_auto_index":true,"roots":["relative"]}));
        await_status(&supervisor, "folder paths must be absolute");
        save(serde_json::json!({"launcher_auto_index":true,"roots":[dir.path()]}));
        await_status(&supervisor, "Cannot start automatic indexing");
        assert!(!index.exists());
        assert_eq!(supervisor.generation.load(Ordering::Relaxed), 0);
        supervisor.shutdown();
    }

    #[test]
    fn failed_helper_never_advances_the_successful_index_generation() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let settings = dir.path().join("settings.json");
        let helper = dir.path().join("helper");
        std::fs::write(&helper, "#!/bin/sh\nprintf '%s\\n' '{\"event\":\"missing\"}' '{\"event\":\"idle\"}' '{\"event\":\"exit\"}'\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(&settings, serde_json::json!({"launcher_auto_index":true,"roots":[dir.path()]}).to_string()).unwrap();
        let supervisor = Supervisor::with_power_probe(helper, settings, dir.path().join("index"), Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
        await_status(&supervisor, "One or more folders are unavailable");
        assert_eq!(supervisor.generation.load(Ordering::Relaxed), 0);
        assert!(!supervisor.activity.lock().unwrap().running);
        supervisor.shutdown();
    }
    #[test]
    fn disabled_until_opted_in_and_rescans_on_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("files"); std::fs::create_dir(&root).unwrap();
        let settings = dir.path().join("settings.json"); let index = dir.path().join("index");
        let log = dir.path().join("runs"); let helper = dir.path().join("snapx");
        std::fs::write(&helper, format!("#!/bin/sh\nprintf x >> '{}'\nprintf '{{\"event\":\"idle\"}}\\n{{\"event\":\"exit\"}}\\n'\n", log.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let save = |enabled| std::fs::write(&settings, serde_json::json!({
            "launcher_auto_index": enabled, "roots": [root.to_str().unwrap()],
            "index_on_battery": true, "index_on_power_saver": true
        }).to_string()).unwrap();
        std::fs::write(&settings, serde_json::json!({"roots": [root.to_str().unwrap()], "index_on_battery":true, "index_on_power_saver":true}).to_string()).unwrap();
        let supervisor = Supervisor::new(helper, settings.clone(), index, Stdio::null);
        std::thread::sleep(Duration::from_millis(2200)); assert!(!log.exists());
        save(true);
        let wait_runs = |count: usize, timeout: Duration| {
            let until = Instant::now() + timeout;
            while Instant::now() < until {
                if std::fs::read(&log).map(|v| v.len() >= count).unwrap_or(false) { return; }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("expected {count} passes");
        };
        wait_runs(1, Duration::from_secs(6));
        std::fs::write(root.join("new.txt"), "content").unwrap();
        wait_runs(2, Duration::from_secs(16));
        save(false);
        std::thread::sleep(Duration::from_secs(3));
        let count = std::fs::read(&log).unwrap().len();
        std::fs::write(root.join("later.txt"), "more").unwrap();
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(std::fs::read(&log).unwrap().len(), count);
        supervisor.shutdown();
    }
    #[test]
    fn disabling_sends_stop_to_running_helper() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let root = dir.path().join("files"); std::fs::create_dir(&root).unwrap();
        let settings = dir.path().join("settings.json"); let started = dir.path().join("started");
        let stopped = dir.path().join("stopped"); let helper = dir.path().join("snapx");
        std::fs::write(&helper, format!("#!/bin/sh\nprintf started > '{}'\nread line\nprintf '%s' \"$line\" > '{}'\n", started.display(), stopped.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let save = |enabled| std::fs::write(&settings, serde_json::json!({"launcher_auto_index":enabled, "roots":[root.to_str().unwrap()], "index_on_battery":true, "index_on_power_saver":true}).to_string()).unwrap();
        save(true); let supervisor = Supervisor::with_power_probe(helper, settings.clone(), dir.path().join("index"), Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
        let until = Instant::now() + Duration::from_secs(6);
        while !started.exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(100)); }
        assert!(started.exists()); save(false);
        let until = Instant::now() + Duration::from_secs(6);
        while !stopped.exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(100)); }
        assert_eq!(std::fs::read_to_string(stopped).unwrap(), "stop");
        supervisor.shutdown();
    }
    #[test]
    fn shutdown_reaps_running_helper() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let root = dir.path().join("files"); std::fs::create_dir(&root).unwrap();
        let settings = dir.path().join("settings.json"); let pid_file = dir.path().join("pid"); let helper = dir.path().join("snapx");
        std::fs::write(&helper, format!("#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nread line\n", pid_file.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(&settings, serde_json::json!({"launcher_auto_index":true, "roots":[root.to_str().unwrap()], "index_on_battery":true, "index_on_power_saver":true}).to_string()).unwrap();
        let supervisor = Supervisor::new(helper, settings, dir.path().join("index"), Stdio::null);
        let until = Instant::now() + Duration::from_secs(6);
        while !pid_file.exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(100)); }
        let pid: i32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
        supervisor.shutdown();
        let until = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < until { std::thread::sleep(Duration::from_millis(100)); }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        while !supervisor.shutdown_complete() && Instant::now() < until { std::thread::sleep(Duration::from_millis(50)); }
        assert!(supervisor.shutdown_complete());
    }
    #[test]
    fn session_pause_stops_owned_worker_and_resume_rescans_without_setting_changes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap(); let root = dir.path().join("files"); std::fs::create_dir(&root).unwrap();
        let settings = dir.path().join("settings.json"); let started = dir.path().join("started"); let stopped = dir.path().join("stopped"); let helper = dir.path().join("snapx");
        std::fs::write(&helper, format!("#!/bin/sh\nprintf x >> '{}'\nprintf '{{\"event\":\"file_progress\",\"phase\":\"indexed\",\"path\":\"/books/Example.pdf\",\"done\":2,\"total\":5,\"unit\":\"pages\",\"processed\":2,\"seconds\":4}}\\n'\nread line\nprintf '%s' \"$line\" > '{}'\n", started.display(), stopped.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = serde_json::json!({"launcher_auto_index":true,"roots":[root.to_str().unwrap()],"index_on_battery":true,"index_on_power_saver":true}).to_string();
        std::fs::write(&settings, &config).unwrap();
        let index = dir.path().join("index"); std::fs::create_dir(&index).unwrap();
        let db = rusqlite::Connection::open(index.join("index.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT, state TEXT, mtime REAL, kind TEXT, info TEXT);
            INSERT INTO files VALUES('/one','done',1,'pdf',NULL),('/two','done',1,'pdf',NULL),('/three','done',1,'pdf',NULL),
            ('/books/Example.pdf','partial',1,'pdf','{\"read_to\":2,\"read_end\":5}');").unwrap();
        drop(db);
        let supervisor = Supervisor::with_power_probe(helper, settings.clone(), dir.path().join("index"), Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
        let wait = |condition: &dyn Fn() -> bool| { let deadline = Instant::now() + Duration::from_secs(8); while !condition() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(100)); } assert!(condition()); };
        await_status(&supervisor, "2/5 pages");
        assert!(supervisor.status.lock().unwrap().starts_with("Files indexed: 75.0%\nETA: <1 min\n3/4 files indexed\nCurrent file: 40.0%"));
        assert!(supervisor.status.lock().unwrap().contains("File: Example.pdf"));
        supervisor.paused.store(true, Ordering::SeqCst);
        wait(&|| stopped.exists());
        assert_eq!(std::fs::read_to_string(&stopped).unwrap(), "stop");
        await_status(&supervisor, "paused for this session");
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), config);
        supervisor.paused.store(false, Ordering::SeqCst);
        wait(&|| std::fs::read(&started).is_ok_and(|data| data.len() >= 2));
        supervisor.shutdown();
    }

}
