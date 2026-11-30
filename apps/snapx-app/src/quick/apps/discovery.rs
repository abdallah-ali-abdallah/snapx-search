//! One background scanner with a bounded request queue. Polling never scans desktop directories.
use super::{scan_in, AppEntry};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
const INTERVAL: Duration = Duration::from_secs(2);
pub struct Discovery {
    requests: SyncSender<()>,
    results: Arc<Mutex<Option<Vec<AppEntry>>>>,
    last_request: Option<Instant>,
    stop: Arc<AtomicBool>,
}
impl Discovery {
    pub fn new() -> Self {
        Self::with_scanner(Arc::new(super::scan as fn() -> Vec<AppEntry>))
    }
    /// Explicit folders let clients and tests discover apps without changing the process environment.
    pub fn for_directories(dirs: Vec<(PathBuf, bool)>) -> Self {
        Self::with_scanner(Arc::new(move || scan_in(&dirs)))
    }
    /// The background native-settings scan: GNOME panels and KDE KCMs instead of app-menu entries.
    pub fn settings(plan: snapx_platform_api::IntegrationPlan) -> Self {
        Self::with_scanner(Arc::new(move || super::super::desktop_settings::scan(&plan)))
    }
    /// Explicit folders let tests discover settings panels without changing the process environment.
    pub fn settings_for_directories(dirs: Vec<(PathBuf, bool)>) -> Self {
        Self::with_scanner(Arc::new(move || {
            super::scan_settings_in(&dirs, &super::AppEnv::current())
        }))
    }
    /// The synchronous CLI constructor already has an initial snapshot; don't scan it twice.
    pub fn after_initial_scan() -> Self {
        Self::after_initial_scan_at(Instant::now())
    }
    pub fn after_initial_scan_at(last: Instant) -> Self {
        let mut discovery = Self::scanner(Arc::new(super::scan as fn() -> Vec<AppEntry>), false);
        discovery.last_request = Some(last);
        discovery
    }
    /// Settings counterpart of `after_initial_scan_at`: the synchronous scan already ran.
    pub fn settings_after_initial_scan_at(plan: snapx_platform_api::IntegrationPlan, last: Instant) -> Self {
        let mut discovery = Self::scanner(Arc::new(move || super::super::desktop_settings::scan(&plan)), false);
        discovery.last_request = Some(last);
        discovery
    }
    fn with_scanner(scanner: Arc<dyn Fn() -> Vec<AppEntry> + Send + Sync>) -> Self {
        Self::scanner(scanner, true)
    }
    fn scanner(scanner: Arc<dyn Fn() -> Vec<AppEntry> + Send + Sync>, eager: bool) -> Self {
        let (requests, work) = mpsc::sync_channel(1);
        let results = Arc::new(Mutex::new(None));
        let completed = results.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        std::thread::spawn(move || {
            while work.recv().is_ok() {
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                let entries = scanner();
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                *completed.lock().unwrap_or_else(|error| error.into_inner()) = Some(entries);
            }
        });
        let mut discovery = Self {
            requests,
            results,
            last_request: Some(Instant::now()),
            stop,
        };
        if eager {
            discovery.last_request = None;
            discovery.request();
        }
        discovery
    }
    /// Coalesce refreshes and retain the existing two-second scan cadence.
    pub fn request(&mut self) -> bool {
        self.request_at(Instant::now())
    }
    fn request_at(&mut self, now: Instant) -> bool {
        if self
            .last_request
            .is_some_and(|last| now.saturating_duration_since(last) < INTERVAL)
        {
            return false;
        }
        match self.requests.try_send(()) {
            Ok(()) => {
                self.last_request = Some(now);
                true
            }
            Err(mpsc::TrySendError::Full(_)) => false,
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    }
    pub fn poll(&mut self) -> Option<Vec<AppEntry>> {
        self.results
            .try_lock()
            .ok()
            .and_then(|mut completed| completed.take())
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Default for Discovery {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Barrier,
    };
    #[test]
    fn typing_requests_are_nonblocking_coalesced_and_do_not_create_scanner_threads() {
        let started = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Barrier::new(2));
        let count = started.clone();
        let worker_gate = gate.clone();
        let mut discovery = Discovery::with_scanner(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            worker_gate.wait();
            Vec::new()
        }));
        let now = Instant::now();
        for _ in 0..100 {
            assert!(!discovery.request_at(now));
            assert!(discovery.poll().is_none());
        }
        let deadline = now + Duration::from_secs(2);
        while started.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(discovery.request_at(now + INTERVAL));
        assert!(!discovery.request_at(now + INTERVAL + INTERVAL));
        // Release both bounded scans, then drop the session to close the worker's channel.
        gate.wait();
        gate.wait();
        drop(discovery);
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn explicit_directory_updates_are_visible_on_the_next_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut discovery = Discovery::for_directories(vec![(dir.path().into(), true)]);
        let wait = |discovery: &mut Discovery| {
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(entries) = discovery.poll() {
                    return entries;
                }
                assert!(Instant::now() < until);
                std::thread::yield_now();
            }
        };
        assert!(wait(&mut discovery).is_empty());
        std::fs::write(
            dir.path().join("fixture.desktop"),
            "[Desktop Entry]\nType=Application\nName=Fixture\nExec=fixture\n",
        )
        .unwrap();
        let later = discovery.last_request.unwrap() + INTERVAL;
        assert!(discovery.request_at(later));
        assert_eq!(wait(&mut discovery)[0].name, "Fixture");
        std::fs::write(
            dir.path().join("fixture.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        )
        .unwrap();
        assert!(discovery.request_at(later + INTERVAL));
        assert!(wait(&mut discovery).is_empty());
    }
    #[test]
    fn settings_discovery_publishes_panels_from_explicit_directories() {
        let dir = tempfile::tempdir().unwrap();
        let mut discovery = Discovery::settings_for_directories(vec![(dir.path().into(), true)]);
        let wait = |discovery: &mut Discovery| {
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(entries) = discovery.poll() {
                    return entries;
                }
                assert!(Instant::now() < until);
                std::thread::yield_now();
            }
        };
        assert!(wait(&mut discovery).is_empty());
        std::fs::write(
            dir.path().join("panel.desktop"),
            "[Desktop Entry]\nType=Application\nName=Panel\nNoDisplay=true\n\
             Exec=gnome-control-center panel\nCategories=X-GNOME-Settings-Panel;\n",
        )
        .unwrap();
        let later = discovery.last_request.unwrap() + INTERVAL;
        assert!(discovery.request_at(later));
        let entries = wait(&mut discovery);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Panel");
        assert_eq!(entries[0].exec, "gnome-control-center panel");
        // The same directory also has a plain app entry: it belongs to the app catalog, not this one.
        std::fs::write(
            dir.path().join("plain.desktop"),
            "[Desktop Entry]\nType=Application\nName=Plain\nExec=plain\n",
        )
        .unwrap();
        assert!(discovery.request_at(later + INTERVAL));
        assert_eq!(wait(&mut discovery).len(), 1);
    }

    #[test]
    fn only_the_newest_completed_scan_can_be_installed_and_idle_workers_exit_on_drop() {
        struct Finished(mpsc::Sender<()>);
        impl Drop for Finished {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (finished, exited) = mpsc::channel();
        let marker = Finished(finished);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let mut discovery = Discovery::with_scanner(Arc::new(move || {
            let _keep = &marker;
            let version = count.fetch_add(1, Ordering::SeqCst) + 1;
            vec![AppEntry {
                id: version.to_string(),
                name: version.to_string(),
                generic: String::new(),
                comment: String::new(),
                keywords: vec![],
                exec: "fixture".into(),
                icon: String::new(),
                path: String::new(),
                settings_topics: Vec::new(),
                terminal: false,
            }]
        }));
        let wait_version = |discovery: &Discovery, version: &str| {
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if discovery
                    .results
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|entries| entries[0].id == version)
                {
                    return;
                }
                assert!(Instant::now() < until);
                std::thread::yield_now();
            }
        };
        wait_version(&discovery, "1");
        let later = discovery.last_request.unwrap() + INTERVAL;
        assert!(discovery.request_at(later));
        wait_version(&discovery, "2");
        assert_eq!(discovery.poll().unwrap()[0].id, "2");
        assert!(
            discovery.poll().is_none(),
            "older queued results cannot replace revision2"
        );
        drop(discovery);
        exited
            .recv_timeout(Duration::from_secs(2))
            .expect("dropping the session closes its idle scanner");
    }

    #[test]
    fn dropping_a_busy_session_cancels_queued_scans_without_waiting_on_the_ui_thread() {
        struct Finished(mpsc::Sender<()>);
        impl Drop for Finished {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (finished, exited) = mpsc::channel();
        let marker = Finished(finished);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let gate = Arc::new(Barrier::new(2));
        let worker_gate = gate.clone();
        let mut discovery = Discovery::with_scanner(Arc::new(move || {
            let _keep = &marker;
            count.fetch_add(1, Ordering::SeqCst);
            worker_gate.wait();
            Vec::new()
        }));
        let until = Instant::now() + Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        let later = discovery.last_request.unwrap() + INTERVAL;
        assert!(discovery.request_at(later));
        drop(discovery);
        gate.wait();
        exited.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a closed session must not execute its queued rescan"
        );
    }

    #[test]
    fn lazy_constructors_preserve_the_initial_scan_cadence_without_scanning_on_construction() {
        let start = Instant::now();
        let before_boundary = start + INTERVAL - Duration::from_nanos(1);
        // These public constructors only capture directory paths. Refuse a premature request,
        // then drop without ever dispatching their real desktop-directory scanner.
        let mut lazy = Discovery::after_initial_scan_at(start);
        assert_eq!(lazy.last_request, Some(start));
        assert!(!lazy.request_at(before_boundary));
        assert!(lazy.poll().is_none());
        drop(lazy);
        let mut automatic = Discovery::after_initial_scan();
        assert!(!automatic.request_at(automatic.last_request.unwrap() + INTERVAL - Duration::from_nanos(1)));
        assert!(automatic.poll().is_none());
        drop(automatic);

        // Use an isolated scanner to exercise the exact boundary without sleeping or reading
        // the machine's installed applications.
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (completed, completion) = mpsc::channel();
        let mut fixture = Discovery::scanner(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            completed.send(()).unwrap();
            Vec::new()
        }), false);
        let first = fixture.last_request.unwrap();
        assert!(!fixture.request_at(first + INTERVAL - Duration::from_nanos(1)));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(fixture.request_at(first + INTERVAL));
        completion.recv_timeout(Duration::from_secs(2)).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while fixture.poll().is_none() {
            assert!(Instant::now() < until, "lazy scan did not publish its result");
            std::thread::yield_now();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!fixture.request_at(first + INTERVAL + Duration::from_nanos(1)));
    }

    /// The production background constructor and the synchronous CLI call the same platform bundle scanner,
    /// so the async catalog cannot silently degrade to XDG desktop entries on macOS. The test seam supplies
    /// the application root instead of reading `/Applications`, HOME or any process global.
    #[cfg(target_os = "macos")]
    #[test]
    fn async_bundle_discovery_matches_the_cli_scanner_and_skips_hidden_and_agent_bundles() {
        let root = tempfile::tempdir().unwrap();
        crate::quick::apps_macos::test_bundle(
            root.path(), "Sample", "com.example.Sample", "Sample", false, "APPL",
        );
        crate::quick::apps_macos::test_bundle(
            root.path(), "Hidden", "com.example.Hidden", "Hidden", true, "APPL",
        );
        crate::quick::apps_macos::test_bundle(
            root.path(), "Agent", "com.example.Agent", "Agent", false, "BNDL",
        );
        let roots = vec![root.path().to_path_buf()];
        let _roots = crate::quick::apps_macos::test_roots(&roots);
        // The synchronous CLI scan and the real background constructor must produce the same entries.
        let expected = super::super::scan();
        assert_eq!(
            expected.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(),
            ["Sample"],
            "the CLI bundle scanner skips LSUIElement agents and non-application bundles"
        );
        let mut discovery = Discovery::new();
        let until = Instant::now() + Duration::from_secs(2);
        let found = loop {
            if let Some(entries) = discovery.poll() {
                break entries;
            }
            assert!(Instant::now() < until, "the async bundle scan never published");
            std::thread::yield_now();
        };
        assert_eq!(found, expected);
        assert_eq!(found[0].id, "macos-bundle:com.example.Sample");
        assert!(found[0].path.ends_with("Sample.app"));

        // The lazy constructor seeds the CLI snapshot and must still refresh bundles, not XDG entries.
        let start = Instant::now();
        let mut lazy = Discovery::after_initial_scan_at(start);
        assert!(lazy.request_at(start + INTERVAL));
        let until = Instant::now() + Duration::from_secs(2);
        let refreshed = loop {
            if let Some(entries) = lazy.poll() {
                break entries;
            }
            assert!(Instant::now() < until, "the lazy bundle rescan never published");
            std::thread::yield_now();
        };
        assert_eq!(refreshed, expected);
    }
}
