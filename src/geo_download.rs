//! Process-wide jobs for optional OpenStreetMap location-search data.
//!
//! These jobs are independent of offline map tiles and outlive settings windows.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread;

use anyhow::{bail, Context, Result};

use crate::place_search::{self, ImportProgress, RegionPack};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Preparing,
    Downloading,
    Importing,
    Cancelling,
    Complete,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub region: Option<String>,
    pub phase: Phase,
    /// Units are described by `message` and can change between import stages.
    pub completed: u64,
    pub total: Option<u64>,
    pub message: String,
}

impl Default for Status {
    fn default() -> Self {
        Self { region: None, phase: Phase::Idle, completed: 0, total: None, message: String::new() }
    }
}

// A typed cancellation prevents an unrelated I/O failure from being hidden if
// the user requests cancellation at the same time as that failure.
#[derive(Debug)]
pub(crate) struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Location data import cancelled")
    }
}
impl std::error::Error for Cancelled {}

struct Active {
    id: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Inner {
    status: Status,
    active: Option<Active>,
    next_id: u64,
}

impl Inner {
    fn begin(&mut self, region: &str) -> Result<(u64, Arc<AtomicBool>)> {
        if self.active.is_some() { bail!("Another location search data job is running"); }
        let id = self.next_id.checked_add(1).context("Location job sequence exhausted")?;
        self.next_id = id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active = Some(Active { id, cancel: Arc::clone(&cancel) });
        self.status = Status {
            region: Some(region.to_owned()),
            phase: Phase::Preparing,
            message: "Preparing location search data".into(),
            ..Status::default()
        };
        Ok((id, cancel))
    }

    fn is_current(&self, id: u64) -> bool {
        self.active.as_ref().is_some_and(|active| active.id == id)
    }

    fn starting(&mut self, id: u64, download: bool) {
        if !self.is_current(id) || self.status.phase == Phase::Cancelling { return; }
        self.status.phase = if download { Phase::Downloading } else { Phase::Importing };
        self.status.message = if download { "Connecting to Geofabrik" } else { "Preparing local OSM import" }.into();
    }

    fn progress(&mut self, id: u64, progress: ImportProgress) {
        if !self.is_current(id) || self.status.phase == Phase::Cancelling { return; }
        let (phase, message) = match progress.phase {
            "download" => (Phase::Downloading, "Downloading Geofabrik extract (bytes)"),
            "checksum" => (Phase::Importing, "Checking extract (bytes)"),
            "scan" => (Phase::Importing, "Reading OSM objects"),
            "streets" => (Phase::Importing, "Importing streets and ways"),
            "boundaries" => (Phase::Importing, "Importing boundaries"),
            "finalize" => (Phase::Importing, "Finalizing location search data"),
            _ => (Phase::Importing, "Importing location search data"),
        };
        self.status.phase = phase;
        self.status.message = message.into();
        self.status.completed = progress.completed;
        self.status.total = progress.total;
    }

    fn finish(&mut self, id: u64, result: Result<RegionPack>) {
        if !self.is_current(id) { return; }
        self.active = None;
        match result {
            // A completed atomic install wins even if cancellation arrived too late.
            Ok(pack) => {
                self.status.phase = Phase::Complete;
                self.status.message = format!("Installed {} · {} cities · {} streets", pack.id, pack.city_count, pack.street_count);
            }
            Err(error) if error.downcast_ref::<Cancelled>().is_some() => {
                self.status.phase = Phase::Cancelled;
                self.status.message = "Location search data job cancelled".into();
            }
            Err(error) => {
                self.status.phase = Phase::Failed;
                self.status.message = format!("Location search data job failed: {error:#}");
            }
        }
    }
}

enum Job {
    Download { region: String },
    Import { region: String, pack_id: String, path: PathBuf },
}

impl Job {
    fn region(&self) -> &str {
        match self { Self::Download { region } | Self::Import { region, .. } => region }
    }

    fn download(region: &str) -> Result<Self> {
        place_search::region_pack_id(region).context("Invalid Geofabrik region; use a path such as africa/egypt")?;
        Ok(Self::Download { region: region.to_owned() })
    }

    fn import(region: &str, path: &Path) -> Result<Self> {
        let pack_id = place_search::region_pack_id(region)
            .context("Invalid Geofabrik region; use a path such as africa/egypt")?;
        Ok(Self::Import { region: region.to_owned(), pack_id, path: path.to_owned() })
    }
}

pub struct Manager {
    inner: Arc<Mutex<Inner>>,
}

/// The sole in-process regional job manager, independent of any window.
pub fn manager() -> &'static Manager {
    static INSTANCE: LazyLock<Manager> = LazyLock::new(Manager::new);
    &INSTANCE
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Manager {
    fn new() -> Self { Self { inner: Arc::new(Mutex::new(Inner::default())) } }

    pub fn snapshot(&self) -> Status { lock(&self.inner).status.clone() }

    pub fn start_download(&self, region: &str) -> Result<()> {
        self.start(Job::download(region)?)
    }

    pub fn start_import(&self, region: &str, path: &Path) -> Result<()> {
        self.start(Job::import(region, path)?)
    }

    fn start(&self, job: Job) -> Result<()> {
        let mut inner = lock(&self.inner);
        let (id, cancel) = inner.begin(job.region())?;
        let worker_inner = Arc::clone(&self.inner);
        let spawn = thread::Builder::new().name("snapx-location-data".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let download = matches!(&job, Job::Download { .. });
                lock(&worker_inner).starting(id, download);
                let progress = |event| lock(&worker_inner).progress(id, event);
                match job {
                    Job::Download { region } => place_search::install_geofabrik(&region, &cancel, progress),
                    Job::Import { pack_id, path, .. } => place_search::import_pbf(&path, &pack_id, &cancel, progress),
                }
            })).unwrap_or_else(|_| Err(anyhow::anyhow!("Location search data worker panicked")));
            lock(&worker_inner).finish(id, result);
        });
        if let Err(error) = spawn {
            let message = format!("Cannot start location search data worker: {error}");
            inner.finish(id, Err(anyhow::anyhow!(message.clone())));
            bail!(message);
        }
        Ok(())
    }

    pub fn cancel(&self) -> Result<()> {
        let mut inner = lock(&self.inner);
        let active = inner.active.as_ref().context("No location search data job is running")?;
        active.cancel.store(true, Ordering::Release);
        inner.status.phase = Phase::Cancelling;
        inner.status.message = "Cancelling location search data job".into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack() -> RegionPack {
        RegionPack {
            id: "egypt-08ca3ca5549c".into(), source: String::new(), sha256: String::new(),
            imported_at: String::new(), city_count: 1, street_count: 2,
        }
    }

    #[test]
    fn validates_before_start_and_import_uses_download_identity() {
        let manager = Manager::new();
        assert!(manager.start_download("../egypt").is_err());
        assert!(manager.start_import("Africa/egypt", Path::new("unused.pbf")).is_err());
        assert_eq!(manager.snapshot().phase, Phase::Idle);
        for region in ["africa/egypt", "egypt", "europe/germany/berlin"] {
            let Job::Import { pack_id, .. } = Job::import(region, Path::new("unused.pbf")).unwrap() else { panic!() };
            assert_eq!(Some(pack_id), place_search::region_pack_id(region));
        }
    }

    #[test]
    fn snapshots_track_download_import_and_completion_independently() {
        let manager = Manager::new();
        let (id, _) = lock(&manager.inner).begin("africa/egypt").unwrap();
        lock(&manager.inner).starting(id, true);
        lock(&manager.inner).progress(id, ImportProgress { phase: "download", completed: 8, total: Some(20) });
        let downloading = manager.snapshot();
        lock(&manager.inner).progress(id, ImportProgress { phase: "checksum", completed: 3, total: Some(20) });
        let importing = manager.snapshot();
        assert_eq!((downloading.phase, downloading.completed, downloading.total), (Phase::Downloading, 8, Some(20)));
        assert_eq!((importing.phase, importing.completed, importing.total), (Phase::Importing, 3, Some(20)));
        lock(&manager.inner).progress(id, ImportProgress { phase: "scan", completed: 15, total: None });
        assert_eq!(manager.snapshot().total, None);
        lock(&manager.inner).finish(id, Ok(pack()));
        let complete = manager.snapshot();
        assert_eq!(complete.phase, Phase::Complete);
        assert!(complete.message.contains("egypt-08ca3ca5549c"));
        assert_eq!(downloading.phase, Phase::Downloading);
        assert_eq!(importing.completed, 3);
    }

    #[test]
    fn cancellation_and_stale_callbacks_cannot_overwrite_new_job() {
        let manager = Manager::new();
        let (first, cancel) = lock(&manager.inner).begin("africa/egypt").unwrap();
        assert!(lock(&manager.inner).begin("europe/germany").is_err());
        lock(&manager.inner).starting(first, true);
        lock(&manager.inner).progress(first, ImportProgress { phase: "download", completed: 4, total: Some(10) });
        assert_eq!(manager.snapshot().phase, Phase::Downloading);
        manager.cancel().unwrap();
        assert!(cancel.load(Ordering::Acquire));
        lock(&manager.inner).progress(first, ImportProgress { phase: "scan", completed: 100, total: None });
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.phase, Phase::Cancelling);
        assert_eq!((snapshot.completed, snapshot.total), (4, Some(10)));
        lock(&manager.inner).finish(first, Err(Cancelled.into()));
        assert_eq!(manager.snapshot().phase, Phase::Cancelled);
        let (second, _) = lock(&manager.inner).begin("europe/germany").unwrap();
        lock(&manager.inner).progress(first, ImportProgress { phase: "download", completed: 99, total: None });
        lock(&manager.inner).finish(first, Ok(pack()));
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.phase, Phase::Preparing);
        assert_eq!(snapshot.region.as_deref(), Some("europe/germany"));
        lock(&manager.inner).finish(second, Err(anyhow::anyhow!("disk failure")));
        assert_eq!(manager.snapshot().phase, Phase::Failed);
        assert!(manager.snapshot().message.contains("disk failure"));
    }

    #[test]
    fn completed_install_wins_a_late_cancel_and_failures_are_not_masked() {
        let manager = Manager::new();
        let (first, _) = lock(&manager.inner).begin("africa/egypt").unwrap();
        manager.cancel().unwrap();
        lock(&manager.inner).finish(first, Ok(pack()));
        assert_eq!(manager.snapshot().phase, Phase::Complete);
        assert!(manager.cancel().is_err());
        let (second, _) = lock(&manager.inner).begin("africa/egypt").unwrap();
        manager.cancel().unwrap();
        lock(&manager.inner).finish(second, Err(anyhow::anyhow!("disk failure")));
        assert_eq!(manager.snapshot().phase, Phase::Failed);
        assert!(manager.snapshot().message.contains("disk failure"));
    }
}
