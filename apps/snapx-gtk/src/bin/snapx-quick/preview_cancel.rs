//! Cancellation and reaping for preview work.
//!
//! Every selection generation owns a token. A preview helper that is still rendering when the
//! selection changes kills its helper process and removes its temporary output instead of
//! finishing work nobody will show.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One selection generation's cancellation token, cloned into each preview job.
#[derive(Clone, Default)]
pub(super) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub(super) fn cancel(&self) { self.0.store(true, Ordering::Release); }
    pub(super) fn cancelled(&self) -> bool { self.0.load(Ordering::Acquire) }
}

/// Run a helper with a deadline and a cancellation token: kill and reap it as soon as either fires.
/// Returns whether the helper exited successfully.
pub(super) fn run_cancelled(argv: &[String], cancel: &Cancel, timeout: Duration) -> bool {
    if cancel.cancelled() || argv.is_empty() { return false; }
    let Some(program) = snapx::tools::path(&argv[0]) else { return false };
    let mut command = Command::new(program);
    command.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else { return false };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {}
            Err(_) => { let _ = child.kill(); let _ = child.wait(); return false; }
        }
        if cancel.cancelled() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Remove preview temp files owned by sessions that are no longer running.
pub(super) fn sweep_stale_temp_files() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let own = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix("snapx-quick-preview-") else { continue };
        let Some(pid) = rest.split('-').next().and_then(|pid| pid.parse::<u32>().ok()) else { continue };
        // macOS has no /proc. Signal zero tests liveness without signalling the
        // process; EPERM also means another live process owns this PID.
        let alive = i32::try_from(pid).ok().filter(|pid| *pid > 0).is_some_and(|pid| {
            (unsafe { libc::kill(pid, 0) == 0 })
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        });
        if pid == own || alive { continue; }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// Preview temp files this process still owns; a settled panel must own none.
#[cfg(all(test, target_os = "linux"))]
pub(super) fn own_temp_files() -> Vec<PathBuf> {
    let prefix = format!("snapx-quick-preview-{}-", std::process::id());
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return Vec::new() };
    entries.flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeping_helper() -> Vec<String> {
        vec!["sh".to_string(), "-c".into(), "exec sleep 30".into()]
    }

    #[test]
    fn cancelling_a_helper_kills_and_reaps_it() {
        let cancel = Cancel::default();
        let trigger = cancel.clone();
        let worker = std::thread::spawn(move || {
            let started = Instant::now();
            let ok = run_cancelled(&sleeping_helper(), &trigger, Duration::from_secs(60));
            (ok, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(80));
        cancel.cancel();
        let (ok, elapsed) = worker.join().unwrap();
        assert!(!ok);
        assert!(elapsed < Duration::from_secs(5), "cancellation must not wait for the helper");
    }

    #[test]
    fn a_deadline_reaps_a_helper_that_never_answers() {
        let started = Instant::now();
        assert!(!run_cancelled(&sleeping_helper(), &Cancel::default(), Duration::from_millis(120)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_missing_helper_is_not_an_error_and_spawns_nothing() {
        let argv = vec!["snapx-definitely-missing-helper".to_string()];
        assert!(!run_cancelled(&argv, &Cancel::default(), Duration::from_secs(1)));
    }

    #[test]
    fn stale_temp_files_from_dead_sessions_are_removed() {
        let dead = std::env::temp_dir().join("snapx-quick-preview-4000000000-dead");
        std::fs::write(&dead, b"x").unwrap();
        sweep_stale_temp_files();
        assert!(!dead.exists(), "a dead session's temp output is removed");
    }

    #[test]
    fn another_live_sessions_preview_is_preserved_without_procfs() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let file = std::env::temp_dir().join(format!("snapx-quick-preview-{}-live", child.id()));
        std::fs::write(&file, b"render in progress").unwrap();
        sweep_stale_temp_files();
        let preserved = file.is_file();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(file);
        assert!(preserved, "a running selection's temporary output must survive startup cleanup");
    }
}
