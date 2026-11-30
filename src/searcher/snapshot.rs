//! The immutable state a search reads, and the coalesced refresher that replaces it.
//!
//! Every search clones one `Arc<IndexSnapshot>` under a short read lock and keeps reading it after the
//! refresher swaps in a newer one. The swap is atomic (the lock only protects the pointer), so an
//! in-flight search never sees half a rebuild and the old snapshot is freed when its last reader drops.
//!
//! A rebuild reads one transaction: the revision counters and the rows they describe are taken from the
//! same SQLite snapshot. Revisions come from index tables (`store_revision`, `vector_revision`), so a
//! build by the serve refresher and one by the `Searcher` connection compare equal.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use half::f16;
use rusqlite::Connection;

use crate::model::{FileKind, IndexOptions, Modality, SegmentKind};
use crate::store::{self, Store};
use crate::vectors::{VectorStorage, DIMENSION};

/// How often the serve refresher looks for a committed revision. New files are visible within about
/// this interval plus the coalescing window and the rebuild itself.
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
/// A burst of commits inside this window becomes one rebuild.
const COALESCE: Duration = Duration::from_millis(200);

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);
static NEXT_MATRIX_GENERATION: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
thread_local! {
    pub(crate) static REVISION_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static APPEND_BUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn next_connection() -> u64 {
    NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed)
}

fn next_matrix_generation() -> u64 {
    NEXT_MATRIX_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// What a snapshot was built from. Equal keys mean the immutable state is unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotKeys {
    /// `store_revision`: any insert, update or delete of a file.
    pub store: i64,
    /// `vector_revision`: any change to the inputs of the vector matrix.
    pub vectors: i64,
    /// `vector_revision.appended`: vector rows inserted, cumulative.
    pub appends: i64,
    /// `PRAGMA data_version` when the global tables are unavailable (read-only legacy index).
    pub local_version: i64,
    /// `Connection::total_changes` in that fallback, to catch this connection's writes.
    pub local_changes: u64,
    /// Connection that took a fallback reading; those counters are only comparable within it.
    pub connection: u64,
    pub local: bool,
}

impl SnapshotKeys {
    /// Both readings describe the same immutable state.
    pub fn unchanged(&self, other: &Self) -> bool {
        let store_same = if self.local || other.local {
            self.local && other.local && self.connection == other.connection
                && self.local_version == other.local_version && self.local_changes == other.local_changes
        } else {
            self.store == other.store
        };
        store_same && self.vectors == other.vectors && self.appends == other.appends
    }

    fn matrix_unchanged(&self, other: &Self) -> bool {
        self.vectors >= 0 && self.vectors == other.vectors && self.appends == other.appends
    }

    /// Whether a build from these revisions may replace a snapshot built from `current`. A build that
    /// started before a synchronous reload must not install older state when it finishes.
    pub(crate) fn at_least_as_new(&self, current: &Self) -> bool {
        if self.local || current.local {
            if !(self.local && current.local) || self.connection != current.connection {
                return true;
            }
            return self.local_version > current.local_version
                || (self.local_version == current.local_version && self.local_changes >= current.local_changes);
        }
        self.store >= current.store && self.vectors >= current.vectors
    }

    /// Every revision delta is explained by inserted vector rows: no delete, update, file replacement
    /// or vector-source change happened between the two readings.
    fn append_only_since(&self, previous: &Self) -> Option<usize> {
        if self.vectors < 0 || self.appends < 0 || previous.vectors < 0 || previous.appends < 0 {
            return None;
        }
        let vectors = self.vectors.checked_sub(previous.vectors)?;
        let appends = self.appends.checked_sub(previous.appends)?;
        if vectors != appends || vectors <= 0 {
            return None;
        }
        usize::try_from(appends).ok()
    }
}

/// Every file's kind and extension. Shared by snapshots that differ only in their matrix, so a
/// metadata refresh does not copy it.
#[derive(Default)]
pub struct FileMaps {
    pub kind: HashMap<i64, FileKind>,
    pub extension: HashMap<i64, String>,
}

impl FileMaps {
    fn read(store: &Store) -> Result<Self> {
        let mut maps = Self::default();
        let mut statement = store.db.prepare("SELECT id, kind, path FROM files")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, kind, path) = row?;
            maps.extension
                .insert(id, crate::rules::extension(std::path::Path::new(&path)));
            if let Some(kind) = FileKind::parse(&kind) {
                maps.kind.insert(id, kind);
            }
        }
        Ok(maps)
    }
}

/// The vector matrix's parallel row arrays, in segment-id order.
#[derive(Clone, Default)]
pub struct RowMaps {
    pub file: Vec<i64>,
    pub segment: Vec<i64>,
    pub modality: Vec<Modality>,
    /// False for the vectors the later pass adds (`Indexer::finish_long_files`): scored, but they don't
    /// set the calibration scale.
    pub sets_scale: Vec<bool>,
}

impl RowMaps {
    pub fn len(&self) -> usize {
        self.file.len()
    }

    pub fn is_empty(&self) -> bool {
        self.file.is_empty()
    }
}

/// One immutable read of the search index.
pub struct IndexSnapshot {
    /// `None` after `Searcher::release_vectors`; keyword search still works and a meaning search rebuilds.
    pub matrix: Option<Arc<VectorStorage>>,
    /// Identifies the matrix so a query-score cache never crosses a swap.
    pub matrix_generation: u64,
    pub rows: Arc<RowMaps>,
    pub files: Arc<FileMaps>,
    pub vector_source: Option<String>,
    pub keys: SnapshotKeys,
}

impl IndexSnapshot {
    pub fn vectors_loaded(&self) -> bool {
        self.matrix.is_some()
    }

    /// The same metadata with no matrix, for releasing vectors without copying file maps.
    pub fn without_vectors(self: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self {
            matrix: None,
            matrix_generation: 0,
            rows: Arc::new(RowMaps::default()),
            files: self.files.clone(),
            vector_source: self.vector_source.clone(),
            keys: self.keys,
        })
    }
}

/// The pointer searches read and refreshers replace.
pub struct SnapshotHandle {
    current: RwLock<Arc<IndexSnapshot>>,
}

impl SnapshotHandle {
    pub fn new(snapshot: Arc<IndexSnapshot>) -> Self {
        Self { current: RwLock::new(snapshot) }
    }

    pub fn load(&self) -> Arc<IndexSnapshot> {
        self.current.read().unwrap_or_else(|poison| poison.into_inner()).clone()
    }

    /// Returns the snapshot this one replaced; its readers keep it alive until they finish.
    pub fn store(&self, snapshot: Arc<IndexSnapshot>) -> Arc<IndexSnapshot> {
        let mut current = self.current.write().unwrap_or_else(|poison| poison.into_inner());
        std::mem::replace(&mut *current, snapshot)
    }
}

pub(crate) fn in_read_transaction<T>(store: &Store, body: impl FnOnce() -> Result<T>) -> Result<T> {
    let own = store.db.is_autocommit();
    if own {
        store.db.execute_batch("BEGIN DEFERRED")?;
    }
    let result = body();
    if own {
        let finish = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        if let Err(error) = store.db.execute_batch(finish) {
            let _ = store.db.execute_batch("ROLLBACK");
            return Err(error.into());
        }
    }
    result
}

fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name], |row| row.get(0),
    )?)
}

/// Read the revision counters inside the build's transaction.
pub(crate) fn read_keys(store: &Store, connection: u64) -> Result<SnapshotKeys> {
    #[cfg(test)]
    REVISION_READS.with(|reads| reads.set(reads.get() + 1));
    let global = if table_exists(&store.db, "store_revision")? {
        store::snapshot_revision::read(&store.db)?
    } else {
        None
    };
    let tracked = table_exists(&store.db, "vector_revision")?;
    let (vectors, appends) = if tracked {
        let vectors = store::vector_revision::read(&store.db)?;
        let appends = if store::vector_revision::has_appended(&store.db)? {
            store::vector_revision::read_appended(&store.db)?
        } else {
            -1
        };
        (vectors, appends)
    } else {
        (-1, -1)
    };
    match global {
        Some(store) => Ok(SnapshotKeys {
            store, vectors, appends, local_version: 0, local_changes: 0, connection: 0, local: false,
        }),
        None => {
            let version: i64 = store.db.query_row("PRAGMA data_version", [], |row| row.get(0))?;
            Ok(SnapshotKeys {
                store: 0,
                vectors,
                appends,
                local_version: version,
                local_changes: store.db.total_changes(),
                connection,
                local: true,
            })
        }
    }
}

/// Build the immutable state, appending only the new rows when nothing but inserts happened.
///
/// `load_vectors: false` keeps the snapshot metadata-only. `force` re-reads everything even when the
/// revisions are unchanged (the explicit reload). A `previous` snapshot is reused unchanged otherwise.
pub(crate) fn rebuild(
    store: &Store,
    connection: u64,
    previous: Option<Arc<IndexSnapshot>>,
    load_vectors: bool,
    force: bool,
) -> Result<Arc<IndexSnapshot>> {
    in_read_transaction(store, || {
        let keys = read_keys(store, connection)?;
        if !force {
            if let Some(previous) = previous.as_ref() {
                if previous.keys.unchanged(&keys) && (!load_vectors || previous.matrix.is_some()) {
                    return Ok(previous.clone());
                }
            }
        }
        let files = Arc::new(FileMaps::read(store)?);
        let vector_source = store.meta("vector_source")?;
        let (rows, matrix, matrix_generation) = if !load_vectors {
            (Arc::new(RowMaps::default()), None, 0)
        } else if !force {
            match previous.as_ref() {
                Some(previous) => {
                    if previous.matrix.is_some() && previous.keys.matrix_unchanged(&keys) {
                        // A file-metadata-only change: keep the matrix and its row maps.
                        (previous.rows.clone(), previous.matrix.clone(), previous.matrix_generation)
                    } else if let Some((rows, matrix)) = append_rows(store, previous, &keys)? {
                        #[cfg(test)]
                        APPEND_BUILDS.with(|builds| builds.set(builds.get() + 1));
                        let generation = next_matrix_generation();
                        (Arc::new(rows), Some(Arc::new(matrix)), generation)
                    } else {
                        let (rows, matrix) = read_vectors(store)?;
                        let generation = next_matrix_generation();
                        (Arc::new(rows), Some(Arc::new(matrix)), generation)
                    }
                }
                None => {
                    let (rows, matrix) = read_vectors(store)?;
                    let generation = next_matrix_generation();
                    (Arc::new(rows), Some(Arc::new(matrix)), generation)
                }
            }
        } else {
            let (rows, matrix) = read_vectors(store)?;
            let generation = next_matrix_generation();
            (Arc::new(rows), Some(Arc::new(matrix)), generation)
        };
        Ok(Arc::new(IndexSnapshot { matrix, matrix_generation, rows, files, vector_source, keys }))
    })
}

fn read_vectors(store: &Store) -> Result<(RowMaps, VectorStorage)> {
    let mut rows = RowMaps::default();
    let count: i64 =
        store.db.query_row("SELECT COUNT(*) FROM segments WHERE vec IS NOT NULL", [], |row| row.get(0))?;
    let count = usize::try_from(count).unwrap_or(0);
    let mut matrix = VectorStorage::new(count);
    if count == 0 {
        return Ok((rows, matrix));
    }
    let steps = IndexOptions::default();
    let mut statement = store.db.prepare(
        "SELECT s.id, s.file, s.modality, s.vec, s.kind, s.loc, f.kind, \
         CAST(json_extract(f.info, '$.pages') AS INTEGER) \
         FROM segments s JOIN files f ON f.id = s.file WHERE s.vec IS NOT NULL ORDER BY s.id",
    )?;
    let mut cursor = statement.query([])?;
    while let Some(row) = cursor.next()? {
        let blob = row.get_ref(3)?.as_blob()?;
        if blob.len() != DIMENSION * 2 || rows.len() >= count {
            continue;
        }
        push_row(&mut rows, &mut matrix, row, blob, &steps)?;
    }
    matrix.rows = rows.len();
    Ok((rows, matrix))
}

fn append_rows(
    store: &Store,
    previous: &IndexSnapshot,
    keys: &SnapshotKeys,
) -> Result<Option<(RowMaps, VectorStorage)>> {
    let Some(previous_matrix) = previous.matrix.as_ref() else { return Ok(None) };
    let Some(appended) = keys.append_only_since(&previous.keys) else { return Ok(None) };
    let watermark = previous.rows.segment.last().copied().unwrap_or(0);
    // A REPLACE can remove a row without firing a DELETE trigger. Every row that the previous
    // snapshot has must still be here before any delta is trusted.
    let surviving: i64 = store.db.query_row(
        "SELECT COUNT(*) FROM segments WHERE vec IS NOT NULL AND id <= ?1",
        [watermark], |row| row.get(0),
    )?;
    if usize::try_from(surviving).ok() != Some(previous.rows.len()) {
        return Ok(None);
    }
    let mut rows = previous.rows.as_ref().clone();
    let mut matrix = VectorStorage::new(rows.len() + appended);
    matrix.halves.extend_from_slice(&previous_matrix.halves);
    let steps = IndexOptions::default();
    let mut statement = store.db.prepare(
        "SELECT s.id, s.file, s.modality, s.vec, s.kind, s.loc, f.kind, \
         CAST(json_extract(f.info, '$.pages') AS INTEGER) \
         FROM segments s JOIN files f ON f.id = s.file \
         WHERE s.vec IS NOT NULL AND s.id > ?1 ORDER BY s.id",
    )?;
    let mut cursor = statement.query([watermark])?;
    while let Some(row) = cursor.next()? {
        let blob = row.get_ref(3)?.as_blob()?;
        if blob.len() != DIMENSION * 2 {
            return Ok(None);
        }
        push_row(&mut rows, &mut matrix, row, blob, &steps)?;
    }
    // The append counter says how many rows were inserted. A count mismatch means the delta missed
    // something (an explicit low id, a row whose file is not visible yet); a full rebuild is required.
    if rows.len() != previous.rows.len() + appended {
        return Ok(None);
    }
    matrix.rows = rows.len();
    Ok(Some((rows, matrix)))
}

fn push_row(
    rows: &mut RowMaps,
    matrix: &mut VectorStorage,
    row: &rusqlite::Row<'_>,
    blob: &[u8],
    steps: &IndexOptions,
) -> Result<()> {
    matrix
        .halves
        .extend(blob.chunks_exact(2).map(|pair| f16::from_le_bytes([pair[0], pair[1]])));
    rows.segment.push(row.get(0)?);
    rows.file.push(row.get(1)?);
    rows.modality
        .push(Modality::parse(&row.get::<_, Option<String>>(2)?.unwrap_or_default()));
    // Past the first step of a long PDF (its pages) or document (its chunks).
    let kind: Option<String> = row.get(4)?;
    let place = row.get::<_, Option<f64>>(5)?.map_or(0, |loc| loc as i64);
    let file_kind: Option<String> = row.get(6)?;
    let pages = row.get::<_, Option<i64>>(7)?.unwrap_or(0);
    let chunk = kind.as_deref() == Some(SegmentKind::Chunk.as_str());
    let later = if file_kind.as_deref() == Some("pdf") {
        !chunk && pages > steps.big_pdf_pages as i64 && place > steps.pdf_step as i64
    } else {
        chunk && place > steps.doc_step as i64
    };
    rows.sets_scale.push(!later);
    Ok(())
}

/// How many refusals in a row before the refresher logs rather than silently retrying.
const ERROR_LOG_EVERY: u64 = 60;

/// Observes revisions, coalesces a burst into one rebuild, and swaps the handle. Dropping it stops the
/// worker and joins it.
pub struct SnapshotRefresher {
    stop: Arc<AtomicBool>,
    wake: mpsc::Sender<()>,
    join: Option<JoinHandle<()>>,
    rebuilds: Arc<AtomicU64>,
}

impl SnapshotRefresher {
    pub fn spawn(index_folder: PathBuf, name: &'static str, handle: Arc<SnapshotHandle>) -> Self {
        Self::spawn_with(index_folder, name, handle, REFRESH_INTERVAL, COALESCE)
    }

    pub fn spawn_with(
        index_folder: PathBuf,
        name: &'static str,
        handle: Arc<SnapshotHandle>,
        interval: Duration,
        coalesce: Duration,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let rebuilds = Arc::new(AtomicU64::new(0));
        let (wake, receiver) = mpsc::channel();
        let worker = Worker {
            index_folder,
            name,
            handle: handle.clone(),
            stop: stop.clone(),
            rebuilds: rebuilds.clone(),
            receiver,
            interval,
            coalesce,
        };
        let join = thread::spawn(move || worker.run());
        Self { stop, wake, join: Some(join), rebuilds }
    }

    /// How many snapshots the worker installed. Used by tests to prove a burst coalesces.
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds.load(Ordering::Relaxed)
    }
}

impl Drop for SnapshotRefresher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.send(());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct Worker {
    index_folder: PathBuf,
    name: &'static str,
    handle: Arc<SnapshotHandle>,
    stop: Arc<AtomicBool>,
    rebuilds: Arc<AtomicU64>,
    receiver: mpsc::Receiver<()>,
    interval: Duration,
    coalesce: Duration,
}

const INITIAL_MIGRATION_RETRY: Duration = Duration::from_secs(1);
const MAX_MIGRATION_RETRY: Duration = Duration::from_secs(30);

// The host can own separate keyword and semantic refreshers for the same index.
static ACTIVE_MIGRATIONS: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

struct MigrationPermit(PathBuf);

impl MigrationPermit {
    fn acquire(file: PathBuf) -> Option<Self> {
        ACTIVE_MIGRATIONS.lock().unwrap().insert(file.clone()).then(|| Self(file))
    }
}

impl Drop for MigrationPermit {
    fn drop(&mut self) {
        ACTIVE_MIGRATIONS.lock().unwrap().remove(&self.0);
    }
}

struct SearchIndexUpgrade {
    completed: bool,
    worker: Option<JoinHandle<Result<()>>>,
    next_attempt: Instant,
    retry_delay: Duration,
}

impl SearchIndexUpgrade {
    fn new(now: Instant) -> Self {
        Self { completed: false, worker: None, next_attempt: now, retry_delay: INITIAL_MIGRATION_RETRY }
    }

    fn ready(&self, now: Instant) -> bool {
        !self.completed && now >= self.next_attempt
    }

    fn retry(&mut self, now: Instant) {
        self.next_attempt = now + self.retry_delay;
        self.retry_delay = (self.retry_delay * 2).min(MAX_MIGRATION_RETRY);
    }

    fn poll(&mut self, opened: &Store, name: &'static str, stop: &Arc<AtomicBool>) {
        let now = Instant::now();
        if !self.ready(now) || self.worker.as_ref().is_some_and(|thread| !thread.is_finished()) {
            return;
        }
        let result = if let Some(thread) = self.worker.take() {
            thread.join().unwrap_or_else(|_| Err(anyhow::anyhow!("index migration worker panicked")))
                .map(|()| self.completed = true)
        } else {
            self.start(opened, name, stop, now)
        };
        if let Err(error) = result {
            eprintln!("search index migration: {error:#}");
            self.retry(now);
        }
    }

    fn start(&mut self, opened: &Store, name: &'static str, stop: &Arc<AtomicBool>, now: Instant) -> Result<()> {
        if !opened.needs_searchable_migration()? {
            self.completed = true;
            return Ok(());
        }
        let file = std::fs::canonicalize(&opened.file).unwrap_or_else(|_| opened.file.clone());
        let Some(permit) = MigrationPermit::acquire(file) else {
            self.next_attempt = now + INITIAL_MIGRATION_RETRY;
            return Ok(());
        };
        let directory = opened.directory.clone();
        let stop = stop.clone();
        self.worker = Some(thread::Builder::new().name("snapx-index-upgrade".into()).spawn(move || {
            let _permit = permit;
            Store::migrate_searchable_index(&directory, name, &|| stop.load(Ordering::Acquire))
        })?);
        Ok(())
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn failed_upgrade_retries_and_caps_its_backoff() {
        let mut now = Instant::now();
        let mut upgrade = SearchIndexUpgrade::new(now);
        assert!(upgrade.ready(now));
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            upgrade.retry(now);
            assert!(!upgrade.ready(now));
            now += Duration::from_secs(seconds);
            assert!(upgrade.ready(now));
        }
        upgrade.completed = true;
        assert!(!upgrade.ready(now + Duration::from_secs(60)));
    }

    #[test]
    fn only_one_refresher_can_migrate_the_same_index_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join(store::MAIN_FILE);
        let code = dir.path().join(store::CODE_FILE);
        let permit = MigrationPermit::acquire(main.clone()).unwrap();
        assert!(MigrationPermit::acquire(main.clone()).is_none());
        assert!(MigrationPermit::acquire(main.clone()).is_none());
        assert!(MigrationPermit::acquire(code).is_some());
        drop(permit);
        assert!(MigrationPermit::acquire(main).is_some());
    }
}

impl Worker {
    fn run(self) {
        let connection = next_connection();
        let mut store: Option<Store> = None;
        let mut coalescer = Coalescer::new(self.interval, self.coalesce, self.handle.load().keys);
        let mut failures = 0u64;
        let mut upgrade = SearchIndexUpgrade::new(Instant::now());
        loop {
            let wait = coalescer.wait(Instant::now());
            match self.receiver.recv_timeout(wait) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.stop.load(Ordering::Acquire) {
                break;
            }
            if store.is_none() {
                store = match Store::open_read_only(&self.index_folder, self.name) {
                    Ok(store) => {
                        upgrade.completed = false;
                        Some(store)
                    }
                    Err(error) => {
                        failures += 1;
                        if failures % ERROR_LOG_EVERY == 1 {
                            eprintln!("snapshot refresh: cannot open {}: {error:#}", self.name);
                        }
                        continue;
                    }
                };
            }
            let opened = store.as_ref().expect("opened above");
            upgrade.poll(opened, self.name, &self.stop);
            let keys = match read_keys(opened, connection) {
                Ok(keys) => keys,
                Err(_) => {
                    store = None;
                    continue;
                }
            };
            if coalescer.observe(keys, Instant::now()) {
                let previous = self.handle.load();
                let load_vectors = previous.matrix.is_some();
                match rebuild(opened, connection, Some(previous), load_vectors, false) {
                    Ok(next) => {
                        // A release or a meaning search may run while this rebuild does; never
                        // resurrect released vectors, and never drop vectors a search just loaded.
                        let current = self.handle.load();
                        if !next.keys.at_least_as_new(&current.keys) {
                            continue;
                        }
                        if current.matrix.is_some() && next.matrix.is_none() {
                            continue;
                        }
                        let next = if current.matrix.is_none() && next.matrix.is_some() {
                            next.without_vectors()
                        } else {
                            next
                        };
                        coalescer.built(next.keys);
                        self.handle.store(next);
                        self.rebuilds.fetch_add(1, Ordering::Relaxed);
                        failures = 0;
                    }
                    Err(error) => {
                        failures += 1;
                        if failures % ERROR_LOG_EVERY == 1 {
                            eprintln!("snapshot refresh: {error:#}");
                        }
                    }
                }
            }
        }
    }
}

/// Revision watching and burst coalescing, separated from the thread so it is testable.
pub(crate) struct Coalescer {
    interval: Duration,
    coalesce: Duration,
    observed: SnapshotKeys,
    due: Option<Instant>,
}

impl Coalescer {
    pub(crate) fn new(interval: Duration, coalesce: Duration, initial: SnapshotKeys) -> Self {
        Self { interval, coalesce, observed: initial, due: None }
    }

    /// How long to sleep before the next look.
    pub(crate) fn wait(&self, now: Instant) -> Duration {
        self.due
            .map(|due| due.saturating_duration_since(now).max(Duration::from_millis(5)))
            .unwrap_or(self.interval)
    }

    /// Feed the latest revision; true once the coalescing window since the first change is over.
    pub(crate) fn observe(&mut self, keys: SnapshotKeys, now: Instant) -> bool {
        if !self.observed.unchanged(&keys) {
            self.observed = keys;
            self.due.get_or_insert(now + self.coalesce);
        }
        self.due.is_some_and(|due| now >= due)
    }

    pub(crate) fn built(&mut self, keys: SnapshotKeys) {
        self.observed = keys;
        self.due = None;
    }
}
