//! Offline OpenStreetMap vector packs from the official VersaTiles distribution.
//!
//! Downloads use the upstream `versatiles convert` program and HTTP range reads,
//! not the public OSM tile servers. A dated upstream snapshot is used for every
//! extent of a pack. Installed packs remain usable until a replacement has been
//! completely checked and atomically renamed into place.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::geo_location::{country_by_code, Bounds};

const FEED: &str = "https://download.versatiles.org/osm-vector/feed.xml";
const DOWNLOAD_ROOT: &str = "https://download.versatiles.org/osm-vector/";
const MIN_FREE: u64 = 64 * 1024 * 1024;
const MAX_TILE: u64 = 64 * 1024 * 1024;
const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;
/// Downloaded detail areas are deliberately local: a preview viewport, not a
/// whole continent. Larger requests must use the per-country packs.
const AREA_DIR: &str = "areas";
pub const AREA_MAX_SPAN: f64 = 0.5;
const MERCATOR_LIMIT: f64 = 85.051_128_779_806_6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadPhase {
    Idle,
    Preparing,
    Downloading,
    Importing,
    Paused,
    Validating,
    Cancelling,
    Complete,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadStatus {
    pub country_code: Option<String>,
    pub phase: DownloadPhase,
    /// Bytes currently written to temporary files; not network bytes.
    pub bytes: u64,
    /// Imports have a known size; regional downloads do not.
    pub total_bytes: Option<u64>,
    /// True when the job downloads a small, viewport-sized detail area rather
    /// than a complete country pack.
    #[serde(default)]
    pub area: bool,
    /// Identity of the area job, so a preview can tell its own job from one
    /// started for a different viewport.
    #[serde(default)]
    pub area_key: Option<String>,
    pub message: String,
}

impl Default for DownloadStatus {
    fn default() -> Self {
        Self { country_code: None, phase: DownloadPhase::Idle, bytes: 0, total_bytes: None, area: false, area_key: None, message: String::new() }
    }
}

#[derive(Debug, Clone)]
pub struct InstalledMap {
    pub country_code: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// A downloaded detail area that fills gaps between country packs. Its
/// sidecar records the exact extents requested for the preview viewport.
#[derive(Debug, Clone)]
pub struct CachedArea {
    pub path: PathBuf,
    pub bounds: Vec<Bounds>,
    pub bytes: u64,
}

/// Disk usage of the managed map folder. Country packs are backed up; areas
/// and temporary download output are not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapUsage {
    pub pack_count: u64,
    pub pack_bytes: u64,
    pub area_count: u64,
    pub area_bytes: u64,
    pub temporary_bytes: u64,
}

#[derive(Clone, Serialize, Deserialize)]
enum Job {
    Download { code: String, source: Option<String> },
    Import { code: String, source: PathBuf },
    Area { key: String, bounds: Vec<Bounds>, source: Option<String> },
}

impl Job {
    fn key(&self) -> &str {
        match self {
            Self::Download { code, .. } | Self::Import { code, .. } => code,
            Self::Area { key, .. } => key,
        }
    }

    fn country(&self) -> Option<&str> {
        match self { Self::Download { code, .. } | Self::Import { code, .. } => Some(code), Self::Area { .. } => None }
    }

    fn area(&self) -> Option<(&str, &[Bounds])> {
        match self { Self::Area { key, bounds, .. } => Some((key, bounds)), _ => None }
    }

    /// Country packs and preview areas share one job slot but never one path.
    fn published_path(&self, dir: &Path) -> PathBuf {
        match self {
            Self::Area { key, .. } => area_dir(dir).join(format!("{key}.mbtiles")),
            Self::Download { code, .. } | Self::Import { code, .. } => dir.join(format!("{code}.mbtiles")),
        }
    }

    fn set_source(&mut self, value: String) {
        match self {
            Self::Download { source, .. } | Self::Area { source, .. } => *source = Some(value),
            Self::Import { .. } => {}
        }
    }
}

#[derive(Serialize, Deserialize)]
struct AreaInfo {
    version: u8,
    bounds: Vec<Bounds>,
}

fn area_dir(dir: &Path) -> PathBuf { dir.join(AREA_DIR) }

/// Stable filename for a set of extents: the same viewport replaces its own
/// cache entry instead of accumulating duplicates.
pub fn area_key(bounds: &[Bounds]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bounds {
        for value in [b.min_lon, b.min_lat, b.max_lon, b.max_lat] {
            for byte in format!("{value:.5}\0").bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    format!("area-{hash:016x}")
}

fn valid_area_key(key: &str) -> bool {
    key.strip_prefix("area-").is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn validate_area(bounds: &[Bounds]) -> Result<()> {
    if bounds.is_empty() { bail!("A map area download needs at least one extent"); }
    if bounds.len() > 2 { bail!("A map area download covers too many extents"); }
    for b in bounds {
        if ![b.min_lon, b.min_lat, b.max_lon, b.max_lat].iter().all(|value| value.is_finite()) {
            bail!("Map area bounds must be finite");
        }
        if b.min_lon < -180.0 || b.max_lon > 180.0 || b.min_lat < -MERCATOR_LIMIT || b.max_lat > MERCATOR_LIMIT {
            bail!("Map area bounds are outside the Web Mercator projection");
        }
        if b.min_lon >= b.max_lon || b.min_lat >= b.max_lat {
            bail!("Map area bounds must have a positive width and height");
        }
        if b.max_lon - b.min_lon > AREA_MAX_SPAN || b.max_lat - b.min_lat > AREA_MAX_SPAN {
            bail!("Map area is too large to download; zoom in and try again");
        }
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
struct Persistent {
    maps_dir: PathBuf,
    status: DownloadStatus,
    job: Option<Job>,
}

struct Inner {
    data: Persistent,
    control: Option<Arc<AtomicU8>>,
}

pub struct MapManager {
    state_file: PathBuf,
    inner: Mutex<Inner>,
    cached_status: Mutex<DownloadStatus>,
}

/// One process-wide manager; it outlives every settings window.
pub fn manager() -> &'static Arc<MapManager> {
    static INSTANCE: LazyLock<Arc<MapManager>> = LazyLock::new(|| Arc::new(MapManager::new(crate::paths::support().join("offline-maps.json"), crate::paths::support().join("maps"))));
    &INSTANCE
}

pub fn maps_dir() -> PathBuf { manager().maps_dir() }
pub fn installed_path(code: &str) -> PathBuf { manager().installed_path(code) }
pub fn list_installed() -> Result<Vec<InstalledMap>> { manager().list_installed() }
pub fn list_cached_areas() -> Result<Vec<CachedArea>> { manager().list_cached_areas() }

/// Country packs in an explicit map folder. Symlinks and invalid names are ignored;
/// every file is published under its upper-case country code.
pub fn installed_in(dir: &Path) -> Result<Vec<InstalledMap>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("Cannot list {}", dir.display())),
    };
    let mut maps = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("mbtiles") { continue; }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let Ok(code) = normalized_code(stem) else { continue };
        if stem != code { continue; }
        maps.push(InstalledMap { country_code: code, bytes: entry.metadata()?.len(), path });
    }
    maps.sort_by(|a, b| a.country_code.cmp(&b.country_code));
    Ok(maps)
}

/// Published detail areas in an explicit map folder. A missing or invalid
/// sidecar means the files are not a usable cache entry.
pub fn cached_areas_in(dir: &Path) -> Result<Vec<CachedArea>> {
    let areas_dir = area_dir(dir);
    let entries = match fs::read_dir(&areas_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("Cannot list {}", areas_dir.display())),
    };
    let mut areas = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("mbtiles") { continue; }
        let Some(key) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else { continue };
        if !valid_area_key(&key) { continue; }
        let sidecar = areas_dir.join(format!("{key}.json"));
        let Ok(raw) = fs::read(&sidecar) else { continue };
        let Ok(info) = serde_json::from_slice::<AreaInfo>(&raw) else { continue };
        if info.version != 1 || validate_area(&info.bounds).is_err() || area_key(&info.bounds) != key { continue; }
        areas.push(CachedArea { path, bounds: info.bounds, bytes: entry.metadata()?.len() });
    }
    areas.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(areas)
}

/// Sizes for the backup page and the maps page. Country packs and published
/// areas are counted; interrupted download output is reported separately.
pub fn usage(dir: &Path) -> Result<MapUsage> {
    let packs = installed_in(dir)?;
    let areas = cached_areas_in(dir)?;
    let mut temporary_bytes = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !(name.starts_with(".snapx-") && name.ends_with(".work")) { continue; }
            temporary_bytes += match entry.file_type() {
                Ok(kind) if kind.is_dir() => directory_bytes(&entry.path()),
                Ok(kind) if kind.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
                _ => 0,
            };
        }
    }
    let areas_dir = area_dir(dir);
    if let Ok(entries) = fs::read_dir(&areas_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".area-") && name.ends_with(".json.tmp") {
                temporary_bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    Ok(MapUsage {
        pack_count: packs.len() as u64,
        pack_bytes: packs.iter().map(|map| map.bytes).sum(),
        area_count: areas.len() as u64,
        area_bytes: areas.iter().map(|area| area.bytes).sum(),
        temporary_bytes,
    })
}

fn normalized_code(code: &str) -> Result<String> {
    let code = code.trim().to_ascii_uppercase();
    if code.len() != 2 || !code.bytes().all(|c| c.is_ascii_alphabetic()) || country_by_code(&code).is_none() {
        bail!("Unknown country code: {code}");
    }
    Ok(code)
}

fn validate_persistent(data: &Persistent) -> Result<()> {
    if !data.maps_dir.is_absolute() { bail!("Invalid offline map folder in settings"); }
    if let Some(job) = &data.job {
        match job {
            Job::Download { code, source } => {
                if normalized_code(code)? != *code { bail!("Invalid country code in map job"); }
                if let Some(source) = source { dated_version(source)?; }
            }
            Job::Import { code, source } => {
                if normalized_code(code)? != *code { bail!("Invalid country code in map job"); }
                if !source.is_absolute() { bail!("Invalid map import path in settings"); }
            }
            Job::Area { key, bounds, source } => {
                if !valid_area_key(key) { bail!("Invalid map area job name"); }
                validate_area(bounds)?;
                if area_key(bounds) != *key { bail!("Map area job does not match its extents"); }
                if let Some(source) = source { dated_version(source)?; }
            }
        }
    }
    Ok(())
}

impl MapManager {
    fn new(state_file: PathBuf, default_dir: PathBuf) -> Self {
        let mut data = match fs::read(&state_file) {
            Ok(raw) => match serde_json::from_slice::<Persistent>(&raw) {
                Ok(data) if validate_persistent(&data).is_ok() => data,
                _ => Persistent { maps_dir: default_dir, status: DownloadStatus { phase: DownloadPhase::Failed, message: format!("Invalid offline map settings: {}", state_file.display()), ..Default::default() }, job: None },
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Persistent { maps_dir: default_dir, status: DownloadStatus::default(), job: None },
            Err(e) => Persistent { maps_dir: default_dir, status: DownloadStatus { phase: DownloadPhase::Failed, message: format!("Cannot read offline map settings: {e}"), ..Default::default() }, job: None },
        };
        if data.job.is_some() && matches!(data.status.phase, DownloadPhase::Preparing | DownloadPhase::Downloading | DownloadPhase::Importing | DownloadPhase::Validating | DownloadPhase::Paused | DownloadPhase::Cancelling) {
            let was_cancelling = data.status.phase == DownloadPhase::Cancelling;
            data.status.phase = DownloadPhase::Paused;
            data.status.message = if was_cancelling {
                "Cancellation was interrupted. Cancel again to remove temporary files.".into()
            } else {
                "Interrupted by shutdown. Resume restarts the current conversion.".into()
            };
        }
        let cached_status = Mutex::new(data.status.clone());
        Self { state_file, inner: Mutex::new(Inner { data, control: None }), cached_status }
    }

    fn save(&self, data: &Persistent) -> Result<()> {
        let parent = self.state_file.parent().context("Map settings have no parent directory")?;
        fs::create_dir_all(parent)?;
        let tmp = parent.join(format!(".offline-maps-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            serde_json::to_writer(&mut file, data)?;
            file.sync_all()?;
            fs::rename(&tmp, &self.state_file)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() { let _ = fs::remove_file(tmp); }
        result.context("Could not save offline map settings")
    }

    fn cache_status(&self, status: &DownloadStatus, reset_bytes: bool) {
        let mut cached = self.cached_status.lock().unwrap();
        let bytes = if reset_bytes { 0 } else { cached.bytes };
        *cached = status.clone();
        cached.bytes = bytes;
    }

    fn process_lock(&self) -> Result<File> {
        let parent = self.state_file.parent().context("Map settings have no parent directory")?;
        fs::create_dir_all(parent)?;
        let file = OpenOptions::new().read(true).write(true).create(true)
            .open(self.state_file.with_extension("lock"))?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                bail!("Another Snapx process is managing offline maps");
            }
        }
        Ok(file)
    }

    // The process lock must be held: another Snapx process may have changed the
    // folder or finished a job since this manager was constructed.
    fn reload_idle(&self, inner: &mut Inner) -> Result<()> {
        match fs::read(&self.state_file) {
            Ok(raw) => {
                let mut data: Persistent = serde_json::from_slice(&raw).context("Invalid offline map settings")?;
                validate_persistent(&data).context("Invalid offline map settings")?;
                if data.job.is_some() && !matches!(data.status.phase, DownloadPhase::Complete | DownloadPhase::Failed | DownloadPhase::Cancelled) {
                    data.status.phase = DownloadPhase::Paused;
                    data.status.message = "Interrupted by shutdown. Resume restarts the current conversion.".into();
                }
                self.cache_status(&data.status, true);
                inner.data = data;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("Cannot read offline map settings"),
        }
        Ok(())
    }

    pub fn maps_dir(&self) -> PathBuf { self.inner.lock().unwrap().data.maps_dir.clone() }

    /// Invalid codes deliberately resolve to a harmless, non-country filename.
    pub fn installed_path(&self, code: &str) -> PathBuf {
        let code = normalized_code(code).unwrap_or_else(|_| "INVALID".into());
        self.maps_dir().join(format!("{code}.mbtiles"))
    }

    pub fn list_installed(&self) -> Result<Vec<InstalledMap>> {
        installed_in(&self.maps_dir())
    }

    /// Only files published by an area job are usable: the sidecar proves the
    /// extents, and the key proves the file belongs to those extents.
    pub fn list_cached_areas(&self) -> Result<Vec<CachedArea>> {
        cached_areas_in(&self.maps_dir())
    }

    /// Change location only when there are no packs or jobs to orphan.
    pub fn set_maps_dir(&self, path: &Path) -> Result<()> {
        if !path.is_absolute() { bail!("Map folder must be an absolute path"); }
        let _process_lock = self.process_lock()?;
        let mut inner = self.inner.lock().unwrap();
        self.reload_idle(&mut inner)?;
        if inner.data.maps_dir == path { return Ok(()); }
        if inner.control.is_some() || inner.data.job.is_some() { bail!("Finish or cancel the current map job before changing folders"); }
        let old = inner.data.maps_dir.clone();
        match fs::read_dir(&old) {
            Ok(mut entries) => {
                if entries.next().transpose()?.is_some() {
                    bail!("The current map folder is not empty; remove or move its contents before changing folders");
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(e).context("Cannot inspect current map folder"),
        }
        fs::create_dir_all(path).context("Cannot create map folder")?;
        let mut next = inner.data.clone();
        next.maps_dir = path.to_path_buf();
        self.save(&next)?;
        inner.data = next;
        Ok(())
    }

    /// Snapshot file size is output written so far, not a download percentage.
    pub fn snapshot(&self) -> DownloadStatus {
        self.cached_status.lock().unwrap().clone()
    }

    pub fn start(self: &Arc<Self>, code: &str) -> Result<()> {
        let code = normalized_code(code)?;
        let country = country_by_code(&code).context("Unknown country")?;
        if country.bounds.is_empty() { bail!("No map bounds are available for {code}"); }
        self.begin(Job::Download { code, source: None })
    }

    pub fn import(self: &Arc<Self>, code: &str, path: &Path) -> Result<()> {
        let code = normalized_code(code)?;
        if !path.is_absolute() { bail!("Import path must be absolute"); }
        self.begin(Job::Import { code, source: path.to_path_buf() })
    }

    /// Download the small detail area under a preview viewport.
    pub fn start_area(self: &Arc<Self>, bounds: Vec<Bounds>) -> Result<()> {
        validate_area(&bounds)?;
        self.begin(Job::Area { key: area_key(&bounds), bounds, source: None })
    }

    /// Remove only downloaded detail areas; country packs are untouched.
    pub fn clear_cached_areas(&self) -> Result<()> {
        let _process_lock = self.process_lock()?;
        let mut inner = self.inner.lock().unwrap();
        self.reload_idle(&mut inner)?;
        if let Some(job) = &inner.data.job {
            if job.area().is_some() && !matches!(inner.data.status.phase, DownloadPhase::Complete | DownloadPhase::Failed | DownloadPhase::Cancelled) {
                bail!("Cancel the active or paused area download before clearing the cache");
            }
        }
        let dir = area_dir(&inner.data.maps_dir);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("Cannot list {}", dir.display())),
        };
        let mut removed = 0usize;
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() { continue; }
            let path = entry.path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let managed = (matches!(path.extension().and_then(|s| s.to_str()), Some("mbtiles" | "json"))
                && path.file_stem().and_then(|s| s.to_str()).is_some_and(valid_area_key))
                || (name.starts_with(".area-") && name.ends_with(".json.tmp"));
            if managed { fs::remove_file(&path).with_context(|| format!("Cannot remove {}", path.display()))?; removed += 1; }
        }
        if removed > 0 { File::open(&dir)?.sync_all().context("Cleared map areas, but syncing their folder failed")?; }
        Ok(())
    }

    fn begin(self: &Arc<Self>, job: Job) -> Result<()> {
        let process_lock = self.process_lock()?;
        let mut inner = self.inner.lock().unwrap();
        self.reload_idle(&mut inner)?;
        if inner.control.is_some() || inner.data.job.is_some() { bail!("Another map job is active or paused"); }
        let control = Arc::new(AtomicU8::new(RUN));
        let mut next = inner.data.clone();
        next.status = DownloadStatus {
            country_code: job.country().map(str::to_owned),
            phase: DownloadPhase::Preparing,
            area: job.area().is_some(),
            area_key: job.area().map(|(key, _)| key.to_owned()),
            message: if job.area().is_some() { "Preparing map area".into() } else { "Preparing map".into() },
            ..Default::default()
        };
        next.job = Some(job);
        self.save(&next)?;
        self.cache_status(&next.status, true);
        inner.data = next;
        inner.control = Some(control.clone());
        drop(inner);
        let manager = Arc::clone(self);
        thread::spawn(move || manager.worker(control, process_lock));
        Ok(())
    }

    pub fn pause(&self) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let control = inner.control.clone().context("No map job is running")?;
        if inner.data.status.phase == DownloadPhase::Complete { bail!("Map job has already finished"); }
        if control.load(Ordering::SeqCst) == CANCEL { bail!("Cancellation is already in progress"); }
        let mut next = inner.data.clone();
        next.status.phase = DownloadPhase::Paused;
        next.status.message = "Paused. An interrupted conversion will restart its current extent.".into();
        self.save(&next)?;
        self.cache_status(&next.status, false);
        control.store(PAUSE, Ordering::SeqCst);
        inner.data = next;
        Ok(())
    }

    pub fn resume(self: &Arc<Self>) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let process_lock = if inner.control.is_none() {
            let lock = self.process_lock()?;
            self.reload_idle(&mut inner)?;
            Some(lock)
        } else { None };
        if inner.data.status.phase != DownloadPhase::Paused { bail!("No map job is paused"); }
        if inner.data.job.is_none() { bail!("No interrupted job to resume"); }
        let mut next = inner.data.clone();
        next.status.phase = DownloadPhase::Preparing;
        next.status.message = "Resuming map job".into();
        self.save(&next)?;
        self.cache_status(&next.status, false);
        inner.data = next;
        if let Some(control) = &inner.control {
            control.store(RUN, Ordering::SeqCst);
        } else {
            let control = Arc::new(AtomicU8::new(RUN));
            inner.control = Some(control.clone());
            drop(inner);
            let manager = Arc::clone(self);
            thread::spawn(move || manager.worker(control, process_lock.expect("recovered job requires a process lock")));
        }
        Ok(())
    }

    pub fn cancel(&self) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let _process_lock = if inner.control.is_none() {
            let lock = self.process_lock()?;
            self.reload_idle(&mut inner)?;
            Some(lock)
        } else { None };
        if inner.data.job.is_none() { bail!("No map job to cancel"); }
        if inner.data.status.phase == DownloadPhase::Complete { bail!("Map job has already finished"); }
        if let Some(control) = inner.control.clone() {
            let mut next = inner.data.clone();
            next.status.phase = DownloadPhase::Cancelling;
            next.status.message = "Cancelling map job".into();
            self.save(&next)?;
            self.cache_status(&next.status, false);
            control.store(CANCEL, Ordering::SeqCst);
            inner.data = next;
        } else {
            let job = inner.data.job.as_ref().unwrap().clone();
            let work = work_dir(&inner.data.maps_dir, job.key());
            if work.exists() { fs::remove_dir_all(work).context("Cannot remove interrupted map files")?; }
            let mut next = inner.data.clone();
            next.job = None;
            next.status.phase = DownloadPhase::Cancelled;
            next.status.message = "Cancelled".into();
            self.save(&next)?;
            self.cache_status(&next.status, false);
            inner.data = next;
        }
        Ok(())
    }

    pub fn remove(&self, code: &str) -> Result<()> {
        let code = normalized_code(code)?;
        let _process_lock = self.process_lock()?;
        let mut inner = self.inner.lock().unwrap();
        self.reload_idle(&mut inner)?;
        if inner.data.job.as_ref().is_some_and(|job| job.country() == Some(code.as_str())) { bail!("Cancel the active or paused job before removing this map"); }
        let path = inner.data.maps_dir.join(format!("{code}.mbtiles"));
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("Cannot remove {}", path.display())),
        }
    }

    fn update(&self, phase: DownloadPhase, message: impl Into<String>, total: Option<u64>) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        if inner.control.as_ref().is_some_and(|c| c.load(Ordering::SeqCst) != RUN) { return Ok(()); }
        let mut next = inner.data.clone();
        next.status.phase = phase;
        next.status.message = message.into();
        next.status.total_bytes = total;
        self.save(&next)?;
        self.cache_status(&next.status, false);
        inner.data = next;
        Ok(())
    }

    fn worker(self: Arc<Self>, control: Arc<AtomicU8>, _process_lock: File) {
        let (job, dir) = {
            let inner = self.inner.lock().unwrap();
            (inner.data.job.clone().unwrap(), inner.data.maps_dir.clone())
        };
        let work = work_dir(&dir, job.key());
        let done = Arc::new(AtomicBool::new(false));
        let sampler_done = done.clone();
        let sampler_work = work.clone();
        let sampler_manager = Arc::clone(&self);
        let sampler = thread::spawn(move || {
            while !sampler_done.load(Ordering::Relaxed) {
                let bytes = directory_bytes(&sampler_work);
                sampler_manager.cached_status.lock().unwrap().bytes = bytes;
                thread::sleep(Duration::from_millis(250));
            }
        });
        let result = self.perform(&job, &dir, &work, &control);
        done.store(true, Ordering::Relaxed);
        let _ = sampler.join();
        let cleanup = fs::remove_dir_all(&work);
        let mut inner = self.inner.lock().unwrap();
        let mut next = inner.data.clone();
        next.job = None;
        next.status.total_bytes = None;
        let cancelled = control.load(Ordering::SeqCst) == CANCEL;
        match result {
            Ok(()) => {
                next.status.phase = DownloadPhase::Complete;
                next.status.message = if job.area().is_some() { "Map area installed".into() } else { "Map installed".into() };
            },
            Err(_) if cancelled => { next.status.phase = DownloadPhase::Cancelled; next.status.message = "Cancelled; previous map was kept".into(); },
            Err(e) => { next.status.phase = DownloadPhase::Failed; next.status.message = format!("{e:#}"); },
        }
        if let Err(e) = cleanup {
            if e.kind() != std::io::ErrorKind::NotFound {
                next.status.message.push_str(&format!("; could not remove temporary files: {e}"));
            }
        }
        if let Err(e) = self.save(&next) {
            next.status.phase = DownloadPhase::Failed;
            next.status.message = format!("{}; could not save job state: {e:#}", next.status.message);
        }
        self.cache_status(&next.status, false);
        inner.data = next;
        drop(_process_lock);
        inner.control = None;
    }

    /// Persist the dated release before conversion starts, so a resumed job
    /// reads the same snapshot it began with.
    fn remember_source(&self, source: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let mut next = inner.data.clone();
        if let Some(job) = next.job.as_mut() { job.set_source(source.to_owned()); }
        self.save(&next)?;
        inner.data = next;
        Ok(())
    }

    fn convert_extents(
        &self, converter: &OsString, source: &str, dir: &Path, work: &Path,
        extents: &[Bounds], label: &str, control: &AtomicU8,
    ) -> Result<Vec<PathBuf>> {
        let mut parts = Vec::with_capacity(extents.len());
        for (index, bounds) in extents.iter().enumerate() {
            check_control(control)?;
            ensure_space(dir, MIN_FREE)?;
            let part = work.join(format!("part-{index}.mbtiles"));
            let marker = work.join(format!("part-{index}.done"));
            // The map data can change across application upgrades.
            // Never reuse a completed part for a different extent or release.
            let identity = format!("{source}\n{},{},{},{}", bounds.min_lon, bounds.min_lat, bounds.max_lon, bounds.max_lat);
            if marker.exists() {
                if fs::read_to_string(&marker).is_ok_and(|s| s == identity) && validate_map(&part, control).is_ok() {
                    parts.push(part);
                    continue;
                }
                check_control(control)?;
                fs::remove_file(&marker)?;
            }
            if part.exists() { fs::remove_file(&part)?; }
            self.update(DownloadPhase::Downloading, format!("Downloading {label} {} of {} (output size shown, total unknown)", index + 1, extents.len()), None)?;
            run_converter(converter, source, bounds, &part, control)?;
            self.update(DownloadPhase::Validating, format!("Validating {label} {} of {}", index + 1, extents.len()), None)?;
            validate_map(&part, control)?;
            File::open(&part)?.sync_all()?;
            let mut marker_file = File::create(marker)?;
            marker_file.write_all(identity.as_bytes())?;
            marker_file.sync_all()?;
            File::open(work)?.sync_all()?;
            parts.push(part);
        }
        Ok(parts)
    }

    fn perform(&self, job: &Job, dir: &Path, work: &Path, control: &AtomicU8) -> Result<()> {
        fs::create_dir_all(dir).context("Cannot create map folder")?;
        fs::create_dir_all(work).context("Cannot create temporary map folder")?;
        ensure_space(dir, MIN_FREE)?;
        let mut output = work.join("result.mbtiles");
        let mut release = None;
        match job {
            Job::Import { source, .. } => {
                if output.exists() { fs::remove_file(&output)?; }
                let size = fs::metadata(source).with_context(|| format!("Cannot read import {}", source.display()))?.len();
                ensure_space(dir, size.saturating_add(MIN_FREE))?;
                self.update(DownloadPhase::Importing, "Copying map for validation", Some(size))?;
                copy_with_control(source, &output, control)?;
            }
            Job::Download { code, source } => {
                let source = match source { Some(source) => source.clone(), None => release_url(FEED)? };
                dated_version(&source)?;
                release = Some(source.clone());
                check_control(control)?;
                self.remember_source(&source)?;
                let country = country_by_code(code).context("Country no longer exists")?;
                let converter = converter_path();
                let parts = self.convert_extents(&converter, &source, dir, work, &country.bounds, "extent", control)?;
                check_control(control)?;
                if output.exists() { fs::remove_file(&output)?; }
                if parts.len() == 1 {
                    output = parts[0].clone();
                } else {
                    self.update(DownloadPhase::Validating, "Combining country extents", None)?;
                    merge_parts(&parts, &output, &country.bounds, control)?;
                }
            }
            Job::Area { bounds, source, .. } => {
                let source = match source { Some(source) => source.clone(), None => release_url(FEED)? };
                dated_version(&source)?;
                release = Some(source.clone());
                check_control(control)?;
                self.remember_source(&source)?;
                let converter = converter_path();
                let parts = self.convert_extents(&converter, &source, dir, work, bounds, "area extent", control)?;
                check_control(control)?;
                if output.exists() { fs::remove_file(&output)?; }
                if parts.len() == 1 {
                    output = parts[0].clone();
                } else {
                    self.update(DownloadPhase::Validating, "Combining area extents", None)?;
                    merge_parts(&parts, &output, bounds, control)?;
                }
            }
        }
        check_control(control)?;
        self.update(DownloadPhase::Validating, "Validating every map tile", None)?;
        validate_map(&output, control)?;
        if matches!(job, Job::Import { .. }) {
            validate_shortbread(&output)?;
        }
        if let Some(source) = &release {
            annotate_map(&output, source)?;
        }
        File::open(&output)?.sync_all()?;
        let destination = job.published_path(dir);
        let destination_dir = destination.parent().context("Map destination has no folder")?.to_path_buf();
        fs::create_dir_all(&destination_dir).context("Cannot create map area folder")?;
        // Holding the job lock makes cancellation and publication mutually exclusive.
        loop {
            check_control(control)?;
            let mut inner = self.inner.lock().unwrap();
            match control.load(Ordering::SeqCst) {
                CANCEL => bail!("Cancelled"),
                PAUSE => continue,
                _ => {}
            }
            fs::rename(&output, &destination).context("Cannot publish map")?;
            if let Some((key, bounds)) = job.area() {
                publish_area_info(&destination_dir, key, bounds)?;
            }
            // Once renamed, pause/cancel must not claim that the old pack was kept.
            inner.data.status.phase = DownloadPhase::Complete;
            inner.data.status.message = if job.area().is_some() { "Map area installed".into() } else { "Map installed".into() };
            File::open(&destination_dir)?.sync_all().context("Map published, but syncing its folder failed")?;
            break;
        }
        Ok(())
    }
}

/// Written after the pack it describes. A crash in between leaves an unlisted
/// file, never an area whose extents disagree with its key.
fn publish_area_info(dir: &Path, key: &str, bounds: &[Bounds]) -> Result<()> {
    let temporary = dir.join(format!(".{key}-{}.json.tmp", uuid::Uuid::new_v4()));
    let target = dir.join(format!("{key}.json"));
    let write = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        serde_json::to_writer(&mut file, &AreaInfo { version: 1, bounds: bounds.to_vec() })?;
        file.sync_all()?;
        fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if write.is_err() { let _ = fs::remove_file(&temporary); }
    write.context("Cannot record map area extents")
}

fn work_dir(dir: &Path, code: &str) -> PathBuf { dir.join(format!(".snapx-{code}.work")) }

fn directory_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir).ok().into_iter().flatten().filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

fn check_control(control: &AtomicU8) -> Result<()> {
    loop {
        match control.load(Ordering::SeqCst) {
            CANCEL => bail!("Cancelled"),
            PAUSE => thread::sleep(Duration::from_millis(100)),
            _ => return Ok(()),
        }
    }
}

fn release_url(feed: &str) -> Result<String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(15)).build();
    let response = agent.get(feed).call().context("Cannot fetch VersaTiles release feed")?;
    let mut text = String::new();
    response.into_reader().take(1_048_577).read_to_string(&mut text)?;
    if text.len() > 1_048_576 { bail!("VersaTiles release feed is too large"); }
    let re = regex::Regex::new(r"osm-vector\.([0-9]{8})\.versatiles").unwrap();
    let version = re.captures_iter(&text).filter_map(|c| c.get(1).map(|m| m.as_str())).max().context("No dated VersaTiles release found")?;
    Ok(format!("{DOWNLOAD_ROOT}osm-vector.{version}.versatiles"))
}

fn dated_version(source: &str) -> Result<&str> {
    let prefix = format!("{DOWNLOAD_ROOT}osm-vector.");
    let date = source.strip_prefix(&prefix).and_then(|s| s.strip_suffix(".versatiles"))
        .context("Invalid saved VersaTiles release URL")?;
    if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
        bail!("Invalid saved VersaTiles release date");
    }
    Ok(date)
}

fn converter_path() -> OsString {
    if let Some(value) = std::env::var_os("SNAPX_VERSATILES_BIN").filter(|s| !s.is_empty()) { return value; }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let path = parent.join("versatiles");
            if path.is_file() { return path.into_os_string(); }
        }
    }
    let path = crate::paths::support().join("bin/versatiles");
    if path.is_file() { path.into_os_string() } else { "versatiles".into() }
}

fn run_converter(converter: &OsString, source: &str, b: &Bounds, output: &Path, control: &AtomicU8) -> Result<()> {
    if ![b.min_lon, b.min_lat, b.max_lon, b.max_lat].iter().all(|n| n.is_finite()) || b.min_lon < -180.0 || b.max_lon > 180.0 || b.min_lat < -90.0 || b.max_lat > 90.0 || b.min_lon >= b.max_lon || b.min_lat >= b.max_lat {
        bail!("Invalid country bounds");
    }
    let bbox = format!("{},{},{},{}", b.min_lon, b.min_lat, b.max_lon, b.max_lat);
    let mut command = Command::new(converter);
    command.args(["convert", "--bbox", &bbox, "--tile-format", "mvt", "-c", "gzip", source]).arg(output).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent_pid = unsafe { libc::getpid() };
        // Do not leave a converter writing a temporary pack after Snapx exits.
        unsafe { command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 { return Err(std::io::Error::last_os_error()); }
            if libc::getppid() != parent_pid { return Err(std::io::Error::other("parent exited")); }
            Ok(())
        }); }
    }
    let mut child = command.spawn().context("Cannot start VersaTiles converter; install or bundle the official versatiles executable")?;
    let mut stderr = child.stderr.take().context("Cannot capture converter diagnostics")?;
    let logger = thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut tail = Vec::with_capacity(8192);
        let mut buffer = [0u8; 4096];
        loop {
            let n = stderr.read(&mut buffer)?;
            if n == 0 { return Ok(tail); }
            let excess = (tail.len() + n).saturating_sub(8192);
            if excess > 0 { tail.drain(..excess); }
            tail.extend_from_slice(&buffer[..n]);
        }
    });
    let mut suspended = false;
    let outcome = (|| -> Result<std::process::ExitStatus> {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => {}
                Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(e).context("Cannot monitor converter"); }
            }
            match control.load(Ordering::SeqCst) {
                CANCEL => {
                    #[cfg(unix)] if suspended { unsafe { libc::kill(child.id() as i32, libc::SIGCONT); } }
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("Cancelled");
                }
                PAUSE if !suspended => {
                    #[cfg(unix)] {
                        if unsafe { libc::kill(child.id() as i32, libc::SIGSTOP) } != 0 {
                            let err = std::io::Error::last_os_error();
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(err).context("Cannot pause converter");
                        }
                        suspended = true;
                    }
                    #[cfg(not(unix))] { let _ = child.kill(); let _ = child.wait(); bail!("Pausing the converter is not supported on this platform"); }
                }
                RUN if suspended => {
                    #[cfg(unix)] if unsafe { libc::kill(child.id() as i32, libc::SIGCONT) } != 0 {
                        let err = std::io::Error::last_os_error();
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err).context("Cannot resume converter");
                    }
                    suspended = false;
                }
                _ => {}
            }
            thread::sleep(Duration::from_millis(100));
        }
    })();
    let tail = logger.join().map_err(|_| anyhow::anyhow!("Converter diagnostic reader failed"))?
        .context("Cannot read converter diagnostics")?;
    let status = outcome?;
    if !status.success() {
        bail!("VersaTiles converter failed ({status}): {}", String::from_utf8_lossy(&tail).trim());
    }
    Ok(())
}

fn copy_with_control(source: &Path, output: &Path, control: &AtomicU8) -> Result<()> {
    // Hold a read transaction so rollback-journal writers cannot change the file
    // during the copy. WAL databases need SQLite's backup API instead: a plain
    // file copy would silently omit committed pages.
    let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("Cannot open import as an MBTiles database")?;
    db.execute_batch("BEGIN")?;
    let _: i64 = db.query_row("PRAGMA schema_version", [], |r| r.get(0))?;
    let mut wal_name = source.as_os_str().to_os_string();
    wal_name.push("-wal");
    let wal = PathBuf::from(wal_name);
    if fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
        bail!("Import has a nonempty SQLite WAL; checkpoint or close the source before importing");
    }
    let before = fs::metadata(source)?;
    let mut source = File::open(source)?;
    let mut output = File::create(output)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        check_control(control)?;
        let n = source.read(&mut buffer)?;
        if n == 0 { break; }
        output.write_all(&buffer[..n])?;
    }
    let after = source.metadata()?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok()
        || fs::metadata(&wal).is_ok_and(|m| m.len() > 0)
    {
        bail!("Import changed while being copied; close it and try again");
    }
    output.sync_all()?;
    Ok(())
}

fn annotate_map(path: &Path, source: &str) -> Result<()> {
    let version = dated_version(source)?;
    let mut db = Connection::open(path)?;
    let tx = db.transaction()?;
    tx.execute("DELETE FROM metadata WHERE name IN ('snapx_source', 'snapx_version')", [])?;
    tx.execute("INSERT INTO metadata (name, value) VALUES ('snapx_source', ?1)", [source])?;
    tx.execute("INSERT INTO metadata (name, value) VALUES ('snapx_version', ?1)", [version])?;
    tx.commit()?;
    Ok(())
}

fn merge_parts(parts: &[PathBuf], output: &Path, bounds: &[Bounds], control: &AtomicU8) -> Result<()> {
    let mut db = Connection::open(output)?;
    install_progress_handler(&db, control);
    db.execute_batch("CREATE TABLE metadata (name TEXT, value TEXT); CREATE TABLE tiles (zoom_level INTEGER NOT NULL, tile_column INTEGER NOT NULL, tile_row INTEGER NOT NULL, tile_data BLOB NOT NULL, PRIMARY KEY (zoom_level, tile_column, tile_row));")?;
    for (index, part) in parts.iter().enumerate() {
        check_control(control)?;
        db.execute("ATTACH DATABASE ?1 AS part", [part.to_string_lossy().as_ref()])?;
        let result = (|| -> Result<()> {
            let tx = db.transaction()?;
            if index == 0 { tx.execute("INSERT INTO metadata SELECT name, value FROM part.metadata", [])?; }
            tx.execute("INSERT OR IGNORE INTO tiles SELECT zoom_level, tile_column, tile_row, tile_data FROM part.tiles", [])?;
            tx.commit()?;
            Ok(())
        })();
        let detach = db.execute_batch("DETACH DATABASE part");
        result?;
        detach?;
    }
    // MBTiles has only one rectangle, so disconnected/antimeridian extents
    // require their enclosing rectangle even though only the parts were fetched.
    let first = bounds.first().context("Country has no map extents")?;
    let (mut west, mut south, mut east, mut north) = (first.min_lon, first.min_lat, first.max_lon, first.max_lat);
    for b in &bounds[1..] {
        west = west.min(b.min_lon);
        south = south.min(b.min_lat);
        east = east.max(b.max_lon);
        north = north.max(b.max_lat);
    }
    let envelope = format!("{west},{south},{east},{north}");
    db.execute("DELETE FROM metadata WHERE name='bounds'", [])?;
    db.execute("INSERT INTO metadata (name, value) VALUES ('bounds', ?1)", [envelope])?;
    Ok(())
}

// SQLite can otherwise spend minutes in quick_check, GROUP BY, or INSERT while
// the UI believes a cancellation has already taken effect.
fn install_progress_handler(db: &Connection, control: &AtomicU8) {
    unsafe extern "C" fn progress(arg: *mut std::ffi::c_void) -> std::ffi::c_int {
        let control = &*(arg as *const AtomicU8);
        loop {
            match control.load(Ordering::SeqCst) {
                CANCEL => return 1,
                PAUSE => thread::sleep(Duration::from_millis(100)),
                _ => return 0,
            }
        }
    }
    // The handler is called only while db is alive; control outlives the db.
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(
            db.handle(), 10_000, Some(progress), control as *const AtomicU8 as *mut std::ffi::c_void,
        );
    }
}

fn validate_shortbread(path: &Path) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let text: String = db.query_row("SELECT value FROM metadata WHERE name='json' LIMIT 1", [], |r| r.get(0))
        .context("Import needs MBTiles vector_layers metadata identifying the Shortbread schema")?;
    let json: serde_json::Value = serde_json::from_str(&text).context("Invalid MBTiles vector layer metadata")?;
    let layers = json.get("vector_layers").and_then(|v| v.as_array())
        .context("Import needs MBTiles vector_layers metadata identifying the Shortbread schema")?;
    let shortbread = layers.iter().filter_map(|v| v.get("id").and_then(|v| v.as_str())).any(|id| {
        matches!(id, "ocean" | "water_polygons" | "water_lines" | "place_labels" | "boundary_labels" | "boundaries" | "roads")
    });
    if !shortbread { bail!("Map does not identify Shortbread vector layers; other MVT schemas are not supported"); }
    Ok(())
}

/// Cheap header check used before a map enters a backup: SQLite can open it,
/// it identifies a vector MBTiles, and it is not the unsupported OpenMapTiles
/// schema. Tile contents were validated when the pack was installed.
pub fn validate_pack_header(path: &Path) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).context("Cannot open MBTiles")?;
    validate_pack_header_on(&db)
}

fn validate_pack_header_on(db: &Connection) -> Result<()> {
    let format: String = db.query_row("SELECT value FROM metadata WHERE name='format' LIMIT 1", [], |r| r.get(0)).context("MBTiles format metadata is missing")?;
    if !format.eq_ignore_ascii_case("pbf") && !format.eq_ignore_ascii_case("mvt") { bail!("Only vector MVT MBTiles are supported (format: {format})"); }
    let layers: Option<String> = db.query_row("SELECT value FROM metadata WHERE name='json' LIMIT 1", [], |r| r.get(0)).ok();
    if let Some(layers) = layers {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&layers) {
            if let Some(layers) = json.get("vector_layers").and_then(|v| v.as_array()) {
                let names: Vec<&str> = layers.iter().filter_map(|v| v.get("id").and_then(|v| v.as_str())).collect();
                if names.iter().any(|n| matches!(*n, "transportation" | "transportation_name" | "water_name"))
                    && !names.iter().any(|n| matches!(*n, "place_labels" | "boundary_labels" | "ocean"))
                {
                    bail!("OpenMapTiles schema is not supported; use Shortbread vector tiles");
                }
            }
        }
    }
    Ok(())
}

fn validate_map(path: &Path, control: &AtomicU8) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).context("Cannot open MBTiles")?;
    install_progress_handler(&db, control);
    let check: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" { bail!("Corrupt MBTiles: {check}"); }
    validate_pack_header_on(&db)?;
    let duplicates: i64 = db.query_row("SELECT EXISTS(SELECT 1 FROM tiles GROUP BY zoom_level, tile_column, tile_row HAVING COUNT(*) > 1)", [], |r| r.get(0))?;
    if duplicates != 0 { bail!("MBTiles contains duplicate tile coordinates"); }
    let mut statement = db.prepare("SELECT zoom_level, tile_column, tile_row, tile_data FROM tiles")?;
    let mut rows = statement.query([])?;
    let mut count = 0u64;
    while let Some(row) = rows.next()? {
        check_control(control)?;
        let z: i64 = row.get(0)?;
        let x: i64 = row.get(1)?;
        let y: i64 = row.get(2)?;
        let bytes: Vec<u8> = row.get(3)?;
        if !(0..=30).contains(&z) || x < 0 || y < 0 || x >= (1i64 << z) || y >= (1i64 << z) { bail!("MBTiles contains invalid tile coordinates"); }
        if !bytes.starts_with(&[0x1f, 0x8b]) { bail!("MBTiles contains a tile that is not gzip-compressed MVT"); }
        let mut decoded = Vec::new();
        GzDecoder::new(bytes.as_slice()).take(MAX_TILE + 1).read_to_end(&mut decoded).context("Corrupt gzip map tile")?;
        if decoded.len() as u64 > MAX_TILE { bail!("Map tile exceeds size limit"); }
        validate_protobuf(&decoded).context("Invalid vector tile")?;
        count += 1;
    }
    if count == 0 { bail!("MBTiles contains no tiles"); }
    Ok(())
}

// Check protobuf framing and required vector-tile layer fields.
fn validate_protobuf(data: &[u8]) -> Result<()> {
    fn varint(data: &[u8], pos: &mut usize) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = *data.get(*pos).context("Truncated protobuf varint")?;
            *pos += 1;
            if shift == 63 && byte > 1 { bail!("Invalid protobuf varint"); }
            value |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 { return Ok(value); }
        }
        bail!("Invalid protobuf varint")
    }
    fn fields(data: &[u8], layer: bool) -> Result<()> {
        let mut pos = 0;
        let mut name = false;
        let mut version = false;
        while pos < data.len() {
            let tag = varint(data, &mut pos)?;
            if tag >> 3 == 0 { bail!("Invalid protobuf field"); }
            let wire = tag & 7;
            let mut number = None;
            let length = match wire {
                0 => { number = Some(varint(data, &mut pos)?); 0 },
                1 => 8,
                2 => usize::try_from(varint(data, &mut pos)?).context("Invalid protobuf length")?,
                5 => 4,
                _ => bail!("Invalid protobuf wire type"),
            };
            let end = pos.checked_add(length).filter(|p| *p <= data.len()).context("Truncated protobuf field")?;
            if !layer && tag >> 3 == 3 {
                if wire != 2 { bail!("Invalid vector-tile layer"); }
                fields(&data[pos..end], true)?;
            }
            if layer && tag >> 3 == 1 {
                if wire != 2 || data[pos..end].is_empty() || std::str::from_utf8(&data[pos..end]).is_err() {
                    bail!("Invalid vector-tile layer name");
                }
                name = true;
            }
            if layer && tag >> 3 == 15 {
                if !matches!(number, Some(1 | 2)) { bail!("Invalid vector-tile version"); }
                version = true;
            }
            pos = end;
        }
        if layer && (!name || !version) { bail!("Vector-tile layer is missing its name or version"); }
        Ok(())
    }
    fields(data, false)
}

#[cfg(unix)]
fn ensure_space(path: &Path, needed: u64) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) } != 0 { return Err(std::io::Error::last_os_error()).context("Cannot check free disk space"); }
    let stats = unsafe { stats.assume_init() };
    let available = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
    if available < needed { bail!("Not enough space in map folder: need at least {needed} bytes, {available} available"); }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_space(_path: &Path, _needed: u64) -> Result<()> { Ok(()) }

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::net::TcpListener;
    use std::time::Instant;
    use tempfile::TempDir;

    fn tile() -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"\x1a\x10\x0a\x0cplace_labels\x78\x02").unwrap();
        encoder.finish().unwrap()
    }

    fn pack(path: &Path, coords: &[(i64, i64)], blob: &[u8]) {
        let db = Connection::open(path).unwrap();
        db.execute_batch("CREATE TABLE metadata (name TEXT, value TEXT); INSERT INTO metadata VALUES ('format', 'pbf'); CREATE TABLE tiles (zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);").unwrap();
        db.execute("INSERT INTO metadata VALUES ('json', ?1)", [r#"{"vector_layers":[{"id":"place_labels"}]}"#]).unwrap();
        for (x, y) in coords {
            db.execute("INSERT INTO tiles VALUES (1, ?1, ?2, ?3)", rusqlite::params![x, y, blob]).unwrap();
        }
    }

    fn test_manager(dir: &TempDir) -> Arc<MapManager> {
        Arc::new(MapManager::new(dir.path().join("state.json"), dir.path().join("maps")))
    }

    fn wait_finished(manager: &MapManager) -> DownloadStatus {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let status = manager.snapshot();
            if matches!(status.phase, DownloadPhase::Complete | DownloadPhase::Failed | DownloadPhase::Cancelled)
                && manager.inner.lock().unwrap().control.is_none()
            {
                return status;
            }
            assert!(Instant::now() < deadline, "map job did not finish: {:?}", status);
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn release_feed_pins_latest_dated_snapshot() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).unwrap();
            let body = "<rss>osm-vector.20240101.versatiles osm-vector.20261027.versatiles</rss>";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let url = release_url(&format!("http://{addr}/feed.xml")).unwrap();
        assert_eq!(url, "https://download.versatiles.org/osm-vector/osm-vector.20261027.versatiles");
        assert!(dated_version("https://evil.example/osm-vector.20261027.versatiles").is_err());
        server.join().unwrap();
    }

    #[test]
    fn imports_validate_before_atomic_replacement() {
        let dir = TempDir::new().unwrap();
        let manager = test_manager(&dir);
        let valid = dir.path().join("valid.mbtiles");
        let corrupt = dir.path().join("corrupt.mbtiles");
        pack(&valid, &[(0, 0)], &tile());
        pack(&corrupt, &[(0, 0)], b"not gzip");
        manager.import("EG", &valid).unwrap();
        let status = wait_finished(&manager);
        assert_eq!(status.phase, DownloadPhase::Complete, "{}", status.message);
        let installed = manager.installed_path("EG");
        let old = fs::read(&installed).unwrap();
        manager.import("EG", &corrupt).unwrap();
        let status = wait_finished(&manager);
        assert_eq!(status.phase, DownloadPhase::Failed);
        assert_eq!(fs::read(&installed).unwrap(), old);
        assert_eq!(manager.list_installed().unwrap().len(), 1);
        assert!(manager.set_maps_dir(&dir.path().join("other")).is_err());
        assert_eq!(manager.maps_dir(), dir.path().join("maps"));
    }

    #[test]
    fn observed_completion_survives_restart() {
        let dir = TempDir::new().unwrap();
        let manager = test_manager(&dir);
        let valid = dir.path().join("valid.mbtiles");
        pack(&valid, &[(0, 0)], &tile());
        manager.import("EG", &valid).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let status = manager.snapshot();
            if status.phase == DownloadPhase::Complete { break; }
            assert!(!matches!(status.phase, DownloadPhase::Failed | DownloadPhase::Cancelled), "{}", status.message);
            assert!(Instant::now() < deadline, "map import did not complete");
            thread::sleep(Duration::from_millis(5));
        }
        let restored = test_manager(&dir);
        assert_eq!(restored.snapshot().phase, DownloadPhase::Complete);
        assert!(restored.installed_path("EG").is_file());
    }

    #[test]
    fn extents_merge_and_deduplicate() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a.mbtiles");
        let b = dir.path().join("b.mbtiles");
        let output = dir.path().join("merged.mbtiles");
        pack(&a, &[(0, 0)], &tile());
        pack(&b, &[(0, 0), (1, 0)], &tile());
        let control = AtomicU8::new(RUN);
        let bounds = Bounds { min_lon: -1.0, min_lat: -1.0, max_lon: 1.0, max_lat: 1.0 };
        merge_parts(&[a, b], &output, &[bounds], &control).unwrap();
        validate_map(&output, &control).unwrap();
        let db = Connection::open(output).unwrap();
        let count: i64 = db.query_row("SELECT count(*) FROM tiles", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn area_extents_are_small_validated_and_stable() {
        let valid = Bounds { min_lon: 31.2, min_lat: 30.0, max_lon: 31.3, max_lat: 30.1 };
        assert!(validate_area(&[valid]).is_ok());
        assert!(validate_area(&[]).is_err());
        assert!(validate_area(&[Bounds { max_lon: 31.8, ..valid }]).is_err());
        assert!(validate_area(&[Bounds { min_lat: 85.0, max_lat: 85.2, ..valid }]).is_err());
        assert!(validate_area(&[Bounds { min_lon: f64::NAN, ..valid }]).is_err());
        let west = Bounds { min_lon: 179.9, min_lat: 10.0, max_lon: 180.0, max_lat: 10.1 };
        let east = Bounds { min_lon: -180.0, min_lat: 10.0, max_lon: -179.9, max_lat: 10.1 };
        assert!(validate_area(&[west, east]).is_ok());
        assert_eq!(area_key(&[valid]), area_key(&[valid]));
        assert_ne!(area_key(&[valid]), area_key(&[Bounds { min_lat: 30.05, ..valid }]));
        assert!(!valid_area_key("../escape"));
        assert!(!valid_area_key("area-xyz"));
        assert!(valid_area_key(&area_key(&[valid])));
    }

    #[test]
    fn cached_areas_are_listed_and_cleared_without_country_packs() {
        let dir = TempDir::new().unwrap();
        let manager = test_manager(&dir);
        fs::create_dir_all(manager.maps_dir()).unwrap();
        let country = manager.installed_path("EG");
        pack(&country, &[(0, 0)], &tile());
        let bounds = Bounds { min_lon: 31.2, min_lat: 30.0, max_lon: 31.3, max_lat: 30.1 };
        let key = area_key(&[bounds]);
        let areas = area_dir(&manager.maps_dir());
        fs::create_dir_all(&areas).unwrap();
        let area = areas.join(format!("{key}.mbtiles"));
        pack(&area, &[(0, 0)], &tile());
        publish_area_info(&areas, &key, &[bounds]).unwrap();
        let listed = manager.list_cached_areas().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, area);
        assert_eq!(listed[0].bounds, vec![bounds]);
        assert!(listed[0].bytes > 0);

        // A sidecar that disagrees with its filename must not expose a pack.
        let other = Bounds { min_lon: 31.4, min_lat: 30.0, max_lon: 31.5, max_lat: 30.1 };
        let other_key = area_key(&[other]);
        pack(&areas.join(format!("{other_key}.mbtiles")), &[(0, 0)], &tile());
        publish_area_info(&areas, &other_key, &[bounds]).unwrap();
        assert_eq!(manager.list_cached_areas().unwrap().len(), 1);

        manager.clear_cached_areas().unwrap();
        assert!(manager.list_cached_areas().unwrap().is_empty());
        assert!(country.is_file(), "country pack must survive clearing areas");
    }

    #[test]
    fn interrupted_area_jobs_are_recovered_as_paused() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join("state.json");
        let maps = dir.path().join("maps");
        let bounds = Bounds { min_lon: 31.2, min_lat: 30.0, max_lon: 31.3, max_lat: 30.1 };
        let key = area_key(&[bounds]);
        let job = Job::Area { key: key.clone(), bounds: vec![bounds], source: Some("https://download.versatiles.org/osm-vector/osm-vector.20261027.versatiles".into()) };
        let data = Persistent { maps_dir: maps.clone(), status: DownloadStatus { phase: DownloadPhase::Downloading, area: true, ..Default::default() }, job: Some(job) };
        fs::write(&state, serde_json::to_vec(&data).unwrap()).unwrap();
        let work = work_dir(&maps, &key);
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("part-0.mbtiles"), b"incomplete").unwrap();
        let manager = MapManager::new(state, maps);
        assert_eq!(manager.snapshot().phase, DownloadPhase::Paused);
        assert!(manager.snapshot().area);
        manager.cancel().unwrap();
        assert_eq!(manager.snapshot().phase, DownloadPhase::Cancelled);
        assert!(!work.exists());
    }

    #[test]
    fn interrupted_jobs_are_recovered_as_paused() {
        let dir = TempDir::new().unwrap();
        let state = dir.path().join("state.json");
        let maps = dir.path().join("maps");
        let job = Job::Download { code: "EG".into(), source: Some("https://download.versatiles.org/osm-vector/osm-vector.20261027.versatiles".into()) };
        let data = Persistent { maps_dir: maps.clone(), status: DownloadStatus { country_code: Some("EG".into()), phase: DownloadPhase::Downloading, ..Default::default() }, job: Some(job) };
        fs::write(&state, serde_json::to_vec(&data).unwrap()).unwrap();
        let work = work_dir(&maps, "EG");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("part-0.mbtiles"), b"incomplete").unwrap();
        let manager = MapManager::new(state, maps);
        assert_eq!(manager.snapshot().phase, DownloadPhase::Paused);
        manager.cancel().unwrap();
        assert_eq!(manager.snapshot().phase, DownloadPhase::Cancelled);
        assert!(!work.exists());
    }

    #[test]
    fn known_openmaptiles_schema_is_rejected() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("other.mbtiles");
        pack(&path, &[(0, 0)], &tile());
        let db = Connection::open(&path).unwrap();
        db.execute("UPDATE metadata SET value = ?1 WHERE name = 'json'", [r#"{"vector_layers":[{"id":"transportation"}]}"#]).unwrap();
        drop(db);
        let err = validate_map(&path, &AtomicU8::new(RUN)).unwrap_err();
        assert!(format!("{err:#}").contains("OpenMapTiles"));
    }

    #[test]
    fn version_and_tile_framing_are_checked() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("pack.mbtiles");
        pack(&path, &[(0, 0)], &tile());
        annotate_map(&path, "https://download.versatiles.org/osm-vector/osm-vector.20261027.versatiles").unwrap();
        let db = Connection::open(&path).unwrap();
        let version: String = db.query_row("SELECT value FROM metadata WHERE name='snapx_version'", [], |r| r.get(0)).unwrap();
        assert_eq!(version, "20261027");
        assert!(validate_protobuf(&[0x1a, 0]).is_err());
        assert!(validate_protobuf(b"\x1a\x10\x0a\x0cplace_labels\x78\x02").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn another_manager_cannot_modify_an_active_job() {
        let dir = TempDir::new().unwrap();
        let first = test_manager(&dir);
        let second = test_manager(&dir);
        let lock = first.process_lock().unwrap();
        assert!(second.process_lock().is_err());
        drop(lock);
        // A concurrent test can fork between our drop and its exec; that child briefly inherits
        // the lock descriptor. Give the descriptor up to a second to be released by exec.
        let acquired = (0..200).find_map(|_| match second.process_lock() {
            Ok(lock) => Some(lock),
            Err(_) => { std::thread::sleep(std::time::Duration::from_millis(5)); None }
        });
        assert!(acquired.is_some(), "the job lock is available once the active manager closed it");
    }

    #[cfg(unix)]
    #[test]
    fn converter_can_be_paused_and_cancelled() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let program = dir.path().join("converter");
        fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let control = Arc::new(AtomicU8::new(RUN));
        let thread_control = control.clone();
        let work = dir.path().to_path_buf();
        let runner = thread::spawn(move || {
            let bounds = Bounds { min_lon: 29.0, min_lat: 25.0, max_lon: 30.0, max_lat: 26.0 };
            run_converter(&program.into_os_string(), "https://example.invalid/test.versatiles", &bounds, &work.join("part.mbtiles"), &thread_control)
        });
        thread::sleep(Duration::from_millis(250));
        control.store(PAUSE, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(250));
        control.store(CANCEL, Ordering::SeqCst);
        assert!(runner.join().unwrap().is_err());
    }
}
