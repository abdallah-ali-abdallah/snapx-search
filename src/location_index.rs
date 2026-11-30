//! Local, additive GPS metadata index. File contents are read outside SQLite transactions.

use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use rusqlite::{params, Connection};

use crate::file_metadata;
use crate::crawler;
use crate::model::{FileKind, IndexOptions};
use crate::store::{FileRecord, Store};

pub const VERSION: i64 = 2;

/// Add the index without changing the schema version or rebuilding existing vectors.
pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS file_gps(
            file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
            latitude REAL, longitude REAL, size INTEGER NOT NULL, mtime REAL NOT NULL,
            version INTEGER NOT NULL, status TEXT NOT NULL
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS file_gps_rtree USING rtree(file_id, min_lat, max_lat, min_lon, max_lon);
        CREATE TABLE IF NOT EXISTS file_gps_revision(id INTEGER PRIMARY KEY CHECK(id = 1), value INTEGER NOT NULL);
        INSERT OR IGNORE INTO file_gps_revision VALUES(1, 0);
        CREATE TRIGGER IF NOT EXISTS file_gps_insert AFTER INSERT ON file_gps
        WHEN NEW.status = 'ok' AND NEW.latitude BETWEEN -90 AND 90 AND NEW.longitude BETWEEN -180 AND 180
        BEGIN
            INSERT OR REPLACE INTO file_gps_rtree VALUES(NEW.file_id, NEW.latitude, NEW.latitude, NEW.longitude, NEW.longitude);
            UPDATE file_gps_revision SET value = value + 1 WHERE id = 1;
        END;
        CREATE TRIGGER IF NOT EXISTS file_gps_update AFTER UPDATE ON file_gps
        BEGIN
            DELETE FROM file_gps_rtree WHERE file_id = OLD.file_id;
            INSERT OR REPLACE INTO file_gps_rtree
                SELECT NEW.file_id, NEW.latitude, NEW.latitude, NEW.longitude, NEW.longitude
                WHERE NEW.status = 'ok' AND NEW.latitude BETWEEN -90 AND 90 AND NEW.longitude BETWEEN -180 AND 180;
            UPDATE file_gps_revision SET value = value + 1 WHERE id = 1;
        END;
        CREATE TRIGGER IF NOT EXISTS file_gps_delete AFTER DELETE ON file_gps
        BEGIN
            DELETE FROM file_gps_rtree WHERE file_id = OLD.file_id;
            UPDATE file_gps_revision SET value = value + 1 WHERE id = 1;
        END;
        CREATE TRIGGER IF NOT EXISTS files_invalidate_gps AFTER UPDATE OF size, mtime, kind, inode, device ON files
        WHEN OLD.size IS NOT NEW.size OR OLD.mtime IS NOT NEW.mtime OR OLD.kind IS NOT NEW.kind
            OR OLD.inode IS NOT NEW.inode OR OLD.device IS NOT NEW.device
        BEGIN
            DELETE FROM file_gps WHERE file_id = OLD.id;
        END;"
    )?;
    Ok(())
}

fn fingerprint(path: &Path, file: &FileRecord) -> Option<(i64, i64)> {
    let info = std::fs::symlink_metadata(path).ok()?;
    let mtime = info.mtime() as f64 + info.mtime_nsec() as f64 / 1e9;
    (info.file_type().is_file() && file.size >= 0 && info.len() == file.size as u64 && mtime == file.mtime
        && info.ino() == file.inode && info.dev() == file.device)
        .then_some((info.ctime(), info.ctime_nsec()))
}

/// Extract one indexed file. A changed, moved, inaccessible, or concurrently removed file is left for a later sync.
/// Returns true only if the result was committed. No file bytes are read inside the write transaction.
pub fn index_file(store: &Store, file: &FileRecord) -> Result<bool> {
    index_file_if(store, file, &mut || false)
}

pub(crate) fn index_file_if(store: &Store, file: &FileRecord, should_stop: &mut dyn FnMut() -> bool) -> Result<bool> {
    if !matches!(file.kind, FileKind::Image | FileKind::Screenshot) || should_stop() {
        return Ok(false);
    }
    let path = Path::new(&file.path);
    let Some(before) = fingerprint(path, file) else {
        return Ok(false);
    };
    let (latitude, longitude) = match file_metadata::read_location(path, file.kind.as_str()) {
        Ok(coordinates) => coordinates,
        Err(_) => return Ok(false),
    };
    if fingerprint(path, file) != Some(before) || should_stop() {
        return Ok(false);
    }
    let coordinates = latitude.zip(longitude).filter(|(lat, lon)| {
        lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(lat) && (-180.0..=180.0).contains(lon)
    });
    let (latitude, longitude, status) = match coordinates {
        Some((lat, lon)) => (Some(lat), Some(lon), "ok"),
        None => (None, None, "none"),
    };
    store.transaction(|| {
        // Take the write lock before the final stat and conditional update, so another indexer cannot
        // replace or move the file row between validation and publication.
        if fingerprint(path, file) != Some(before) || should_stop() {
            return Ok(false);
        }
        let changed = store.db.execute(
            "INSERT INTO file_gps(file_id, latitude, longitude, size, mtime, version, status)
             SELECT id, ?1, ?2, size, mtime, ?3, ?4 FROM files
             WHERE id = ?5 AND path = ?6 AND kind = ?7 AND size = ?8 AND mtime = ?9 AND inode = ?10 AND device = ?11
             ON CONFLICT(file_id) DO UPDATE SET latitude = excluded.latitude, longitude = excluded.longitude,
                 size = excluded.size, mtime = excluded.mtime, version = excluded.version, status = excluded.status",
            params![latitude, longitude, VERSION, status, file.id, file.path, file.kind.as_str(),
                file.size, file.mtime, file.inode as i64, file.device as i64],
        )?;
        Ok(changed != 0)
    })
}

/// A scoped standalone background pass, for startup even when automatic embedding is disabled.
/// A separate lock prevents duplicate standalone passes without blocking the ordinary index service.
pub struct LocationBackfill {
    store: Store,
    selected: HashSet<String>,
    after: i64,
    _lock: std::fs::File,
}

impl LocationBackfill {
    /// This can walk folders and must be called on a background thread. Offline and excluded folders
    /// contribute no candidates; nothing in them is deleted or opened.
    pub fn open(directory: &Path, roots: &[PathBuf], options: &IndexOptions) -> Result<Self> {
        if options.code {
            bail!("location indexing requires the main index");
        }
        std::fs::create_dir_all(directory)?;
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true)
            .open(directory.join(".location-backfill.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("another Snapx location backfill is already running");
        }
        let roots: Vec<PathBuf> = roots.iter().map(|root| crate::paths::standardize(root)).collect();
        let candidates: Vec<_> = crawler::crawl(&roots, options).candidates.into_iter()
            .filter(|file| matches!(file.kind, FileKind::Image | FileKind::Screenshot)).collect();
        let mut store = Store::open(directory, crate::store::MAIN_FILE)?;
        store.set_scope(Some(roots.iter().map(|root| root.to_string_lossy().into_owned()).collect()));
        // A mount's device number can change across boots. Reconcile unchanged photos
        // in short transactions so GPS backfill also works with automatic indexing off.
        for files in candidates.chunks(32) {
            store.transaction(|| {
                for file in files {
                    store.refresh_identity(file)?;
                }
                Ok(())
            })?;
        }
        let selected = candidates.into_iter().map(|file| file.path).collect();
        Ok(Self { store, selected, after: 0, _lock: lock })
    }

    /// Process a bounded page, returning the number examined (zero means this pass is complete).
    /// The stop callback is checked before extraction and immediately before committing a result.
    pub fn process_batch(&mut self, limit: usize, should_stop: &mut dyn FnMut() -> bool) -> Result<usize> {
        let files = self.store.location_pending(self.after, limit, None)?;
        let mut examined = 0;
        for file in files {
            if should_stop() { break; }
            self.after = file.id;
            examined += 1;
            if self.selected.contains(&file.path) {
                index_file_if(&self.store, &file, should_stop)?;
            }
        }
        Ok(examined)
    }
}
