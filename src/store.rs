//! The on-disk index: one SQLite file with files, their segments (with fp16 vectors), and an FTS5 table.
//!
//! Vectors live in the same database as everything else, so a crash can never leave them out of step with the rows
//! that describe them. At this scale (~20k vectors, ~30 MB) brute-force search over an in-memory copy takes a few
//! milliseconds; no vector database needed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::crawler::Candidate;
use crate::folders;
use crate::model::{FileKind, Modality, SegmentKind};
use crate::paths;
use crate::text;
use crate::vectors;

pub(crate) mod snapshot_revision;
pub(crate) mod vector_revision;
mod lexical;

/// The main index's file in the index folder.
pub const MAIN_FILE: &str = "index.sqlite";
/// The code index is a file of its own beside it: code search never moves the rest (its meaning scale, its keyword
/// results, the vectors search keeps in memory), and turning it off deletes one file.
pub const CODE_FILE: &str = "code.sqlite";
pub const SCHEMA_VERSION: i64 = 7;
/// The oldest schema this build can migrate in place without rebuilding the index.
pub const MIN_SCHEMA_VERSION: i64 = 5;

/// Additive, non-destructive migrations. A row here means the schema step ran to completion.
const SCHEMA_MIGRATIONS: &str =
    "CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY, applied_at REAL NOT NULL);";

/// Keyword search's tokenizer. Marks (M*) count as letters, so Bengali vowel signs and Arabic harakat stay inside
/// their words: by default SQLite splits on them ("কলকাতায়" became "কলক", "ত", "য").
const TOKENIZER: &str = "porter unicode61 remove_diacritics 2 categories 'L* N* Co M*'";

/// A file as the index knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRecord {
    pub id: i64,
    pub path: String,
    pub kind: FileKind,
    pub size: i64,
    pub mtime: f64,
    pub inode: u64,
    pub device: u64,
    pub state: String,
}

/// The stored inputs to a staged reconciliation. GPS side-table writes do not affect this snapshot.
#[derive(PartialEq)]
pub(crate) struct SyncFile {
    pub file: FileRecord,
    pub embedded_image_version_current: bool,
    pub attachment_fingerprint: Option<String>,
    pub failure_detail: Option<String>,
    indexed_at: Option<f64>,
    note_title: Option<String>,
}

pub type Info = BTreeMap<String, String>;

pub struct Store {
    pub directory: PathBuf,
    pub file: PathBuf,
    pub db: Connection,
    /// When set, `pending`, `pending_count` and `counts` see only files under these folders: the app's helper sets the
    /// folders that are connected right now, so files on an unplugged drive neither fail nor count as waiting.
    scope: Option<Vec<String>>,
}

const FILE_COLUMNS: &str = "id, path, kind, size, mtime, inode, device, state";

fn record(row: &rusqlite::Row) -> rusqlite::Result<FileRecord> {
    Ok(FileRecord {
        id: row.get(0)?,
        path: row.get(1)?,
        kind: FileKind::parse(&row.get::<_, String>(2)?).unwrap_or(FileKind::Doc),
        size: row.get(3)?,
        mtime: row.get(4)?,
        inode: row.get::<_, i64>(5)? as u64,
        device: row.get::<_, i64>(6)? as u64,
        state: row.get(7)?,
    })
}

/// "everything that starts with `root`/" as a range on the UNIQUE path index.
fn range(root: &str) -> (String, String) {
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let end = format!("{prefix}\u{10FFFF}");
    (prefix, end)
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs_f64()
}

fn record_migration(tx: &Transaction<'_>, version: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(?1, ?2)",
        params![version, now()],
    )?;
    Ok(())
}

/// The one read-only connection policy for index readers, including the desktop's stats panels.
pub fn open_read_only_connection(file: &Path, timeout: Duration) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(
        file,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(timeout)?;
    db.execute_batch("PRAGMA query_only = ON; PRAGMA foreign_keys = ON;")?;
    Ok(db)
}

/// Counts an exact indexed path and its descendants via the existing UNIQUE path index.
pub fn folder_counts(db: &Connection, root: &str) -> rusqlite::Result<Vec<(String, String, u64)>> {
    let trimmed = root.trim_end_matches('/');
    let root = if trimmed.is_empty() { "/" } else { trimmed };
    let prefix = if root == "/" { "/".to_string() } else { format!("{root}/") };
    // In BINARY collation '0' immediately follows '/'. This also covers all Unicode suffixes.
    let upper = format!("{}0", prefix.strip_suffix('/').expect("directory prefix"));
    let mut query = db.prepare(
        "SELECT kind, state, COUNT(*) FROM files
         WHERE path = ?1 OR (path >= ?2 AND path < ?3) GROUP BY kind, state",
    )?;
    let rows = query.query_map((root, prefix, upper), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    rows.collect()
}

/// Written into the file's header only once `open` has finished every schema step ("SNPX" in ASCII).
/// `user_version` alone is not enough: a writer commits it before it adds the tables readers query, so a
/// reader that looked at the version alone would see a half-built index.
const APPLICATION_ID: i64 = 0x534E_5058;

/// Opening runs schema work, which is a startup step: a lock held by an indexing batch or by a sibling
/// process creating the same index is worth waiting out instead of failing the caller.
const OPEN_TIMEOUT: Duration = Duration::from_secs(60);
/// Ordinary queries do not wait that long: a busy index reports rather than stalls a search.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a failure is another connection holding the index, as opposed to a real problem with it.
fn contended(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(code, _)
        if matches!(code.code,
            rusqlite::ffi::ErrorCode::DatabaseBusy | rusqlite::ffi::ErrorCode::DatabaseLocked))
}

/// Put a new index in WAL mode, waiting out a sibling opener. The switch takes an exclusive lock and SQLite
/// does not run the busy handler for it, so two connections opening the same fresh index race: one switches,
/// the other gets SQLITE_BUSY at once. Retrying is what makes the second one wait instead of failing.
fn enable_wal(db: &Connection) -> Result<()> {
    let started = std::time::Instant::now();
    loop {
        match db.query_row("PRAGMA journal_mode = WAL", [], |row| row.get::<_, String>(0)) {
            // A filesystem without shared-memory support keeps its own mode (`delete`); readers then serialize
            // on writers instead of sharing the file, which is slower but still correct.
            Ok(_) => return Ok(()),
            Err(error) if contended(&error) && started.elapsed() < OPEN_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

impl Store {
    pub fn open(directory: &Path, name: &str) -> Result<Self> {
        std::fs::create_dir_all(directory)?;
        let file = directory.join(name);
        let db = Connection::open(&file)?;
        // Set before the first statement: the journal-mode switch and the migration take write locks, and two
        // processes can create the same fresh index at once.
        db.busy_timeout(OPEN_TIMEOUT)?;
        enable_wal(&db)?;
        db.execute_batch(
            "PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA journal_size_limit = 16777216;",
        )?;
        let mut store = Self { directory: directory.to_path_buf(), file, db, scope: None };
        store.migrate(&|| false)?;
        // Additive extension: preserves all existing v5 vectors and remains safe with older clients.
        store.db.execute_batch("CREATE TABLE IF NOT EXISTS segment_locations(\
            segment INTEGER PRIMARY KEY REFERENCES segments(id) ON DELETE CASCADE, \
            chapter TEXT NOT NULL, href TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS rebuilding_segments(
                segment INTEGER PRIMARY KEY REFERENCES segments(id) ON DELETE CASCADE,
                file INTEGER NOT NULL, kind TEXT NOT NULL, loc REAL);
            CREATE INDEX IF NOT EXISTS rebuilding_by_file ON rebuilding_segments(file, kind, loc)")?;
        if !store.is_code() { crate::pdf_sentences::initialize(&store.db)?; }
        crate::location_index::initialize(&store.db)?;
        vector_revision::initialize(&store.db)?;
        snapshot_revision::initialize(&store.db)?;
        // Last: every table a reader queries now exists, so a reader may take this file.
        if store.db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0))? != APPLICATION_ID {
            store.db.execute_batch(&format!("PRAGMA application_id = {APPLICATION_ID};"))?;
        }
        store.db.busy_timeout(QUERY_TIMEOUT)?;
        Ok(store)
    }

    /// Whether this index carries the counters search snapshots refresh from. An index opened read-only
    /// before this build cannot install them, and its snapshots fall back to a full rebuild per change.
    pub fn revision_tracking_installed(&self) -> Result<bool> {
        let store: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='store_revision')",
            [], |row| row.get(0),
        )?;
        Ok(store && vector_revision::has_appended(&self.db)?)
    }

    /// Whether this index is finished: the file existing is not the same thing, because a sibling process may
    /// have created it a moment ago and still be adding the tables readers query.
    pub fn schema_is_current(&self) -> Result<bool> {
        Ok(self.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? == SCHEMA_VERSION
            && self.db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0))? == APPLICATION_ID)
    }

    /// v6 can serve its original keyword and vector results during the additive v7 backfill.
    pub fn schema_is_searchable(&self) -> Result<bool> {
        let version = self.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        Ok((6..=SCHEMA_VERSION).contains(&version)
            && self.db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0))? == APPLICATION_ID)
    }

    pub(crate) fn has_supplemental_lexical(&self) -> Result<bool> {
        self.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .map(|version| version >= 7 && !self.is_code()).map_err(Into::into)
    }

    pub(crate) fn needs_searchable_migration(&self) -> Result<bool> {
        let version = self.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        Ok((6..SCHEMA_VERSION).contains(&version)
            && self.db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0))? == APPLICATION_ID)
    }

    /// Background search upgrade opens an existing file without ever creating one at this path.
    pub(crate) fn migrate_searchable_index(directory: &Path, name: &str, cancelled: &impl Fn() -> bool) -> Result<()> {
        // This transaction can still be rolling back after its refresher drops.
        // Keep the file protected from a cooperating restore or rebuild until then.
        let _access = crate::index_access::shared()?;
        let file = directory.join(name);
        let db = Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA journal_size_limit = 16777216;")?;
        let mut store = Self { directory: directory.to_path_buf(), file, db, scope: None };
        if store.needs_searchable_migration()? {
            store.migrate(cancelled)?;
        }
        Ok(())
    }

    /// A reader's connection: no migrations, no DDL, no writes. The index service owns schema changes.
    pub fn open_read_only(directory: &Path, name: &str) -> Result<Self> {
        let file = directory.join(name);
        if !file.is_file() {
            bail!("index not found: {}", file.display());
        }
        let db = open_read_only_connection(&file, Duration::from_secs(5))?;
        Ok(Self { directory: directory.to_path_buf(), file, db, scope: None })
    }

    /// Truncate the WAL after bulk work. A reader holding a snapshot can make this a no-op; the next idle pass retries.
    pub fn checkpoint(&self) -> Result<()> {
        let _: (i64, i64, i64) = self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        Ok(())
    }

    /// Checkpoint without waiting for readers: safe to call after each sync.
    pub fn checkpoint_passive(&self) -> Result<()> {
        let _: (i64, i64, i64) = self.db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        Ok(())
    }

    pub fn is_code(&self) -> bool {
        self.file.file_name().and_then(|n| n.to_str()) == Some(CODE_FILE)
    }

    /// Whether this connection still points to the file at its original path.
    pub fn file_has_moved(&self) -> Result<bool> {
        use rusqlite::ffi;

        let mut moved: libc::c_int = 0;
        // Hold a live SQLite connection and supply the integer output pointer required by HAS_MOVED.
        let status = unsafe {
            ffi::sqlite3_file_control(
                self.db.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_HAS_MOVED,
                (&mut moved as *mut libc::c_int).cast(),
            )
        };
        match status {
            ffi::SQLITE_OK => Ok(moved != 0),
            ffi::SQLITE_NOTFOUND => Ok(false),
            error => Err(rusqlite::Error::SqliteFailure(ffi::Error::new(error), None).into()),
        }
    }

    /// Bytes on disk: the database and its write-ahead log.
    pub fn size_of(file: &Path) -> u64 {
        let wal = PathBuf::from(format!("{}-wal", file.display()));
        [file.to_path_buf(), wal].iter().filter_map(|path| path.metadata().ok()).map(|m| m.len()).sum()
    }

    fn migrate(&mut self, cancelled: &impl Fn() -> bool) -> Result<()> {
        anyhow::ensure!(!cancelled(), "index migration cancelled");
        let version: i64 = self.db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            bail!("this index was made by a newer Snapx (schema {version})");
        }
        if version == SCHEMA_VERSION {
            self.ensure_schema_migrations()?;
            return Ok(());
        }
        // The app and its helper can open the index at the same moment: one makes it while the other waits
        // inside the open timeout.
        let code = self.is_code();
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            drop(tx);
            bail!("this index was made by a newer Snapx (schema {version})");
        }
        if version == SCHEMA_VERSION {
            tx.execute_batch(SCHEMA_MIGRATIONS)?;
            record_migration(&tx, SCHEMA_VERSION)?;
        } else if version == 0 {
            let existing: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('files','segments','fts')",
                [],
                |row| row.get(0),
            )?;
            if existing > 0 {
                drop(tx);
                bail!("this index has no schema version; run `snapx database rebuild --confirm` to rebuild it");
            }
            tx.execute_batch(&format!(
                "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE files(
                    id INTEGER PRIMARY KEY,
                    path TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    mtime REAL NOT NULL,
                    inode INTEGER NOT NULL,
                    device INTEGER NOT NULL,
                    state TEXT NOT NULL DEFAULT 'pending',   -- pending | done | partial | skipped | failed
                    detail TEXT,                              -- why skipped/failed, or how far a long file has been read
                    info TEXT,                                -- JSON: pixels, pages, duration, date taken, read_to/read_end
                    indexed_at REAL
                );
                CREATE INDEX files_inode ON files(device, inode);
                CREATE INDEX files_state ON files(state, kind);
                CREATE TABLE segments(
                    id INTEGER PRIMARY KEY,
                    file INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                    kind TEXT NOT NULL,       -- SegmentKind
                    modality TEXT NOT NULL,   -- the vector's Modality ('none' without one)
                    loc REAL,                 -- PDF page, chunk, start second, or first line or cell
                    loc_end REAL,
                    excerpt TEXT,
                    vec BLOB                  -- 768 × float16, L2-normalized
                );
                CREATE INDEX segments_file ON segments(file);
                CREATE INDEX segments_file_kind ON segments(file, kind);
                CREATE VIRTUAL TABLE fts USING fts5(name, body, original UNINDEXED, tokenize = \"{TOKENIZER}\");
                {SCHEMA_MIGRATIONS}
                INSERT INTO schema_migrations(version, applied_at) VALUES({SCHEMA_VERSION}, {now});
                PRAGMA user_version = {SCHEMA_VERSION};",
                now = now()
            ))?;
            if !code {
                lexical::install(&tx, false, cancelled)?;
            }
        } else if version < MIN_SCHEMA_VERSION {
            drop(tx);
            bail!(
                "this index uses schema {version}, older than the supported minimum ({MIN_SCHEMA_VERSION}); \
                 run `snapx database rebuild --confirm` to rebuild it"
            );
        } else {
            // Additive only. Existing files, segments, FTS rows and vectors stay in place.
            tx.execute_batch(SCHEMA_MIGRATIONS)?;
            tx.execute_batch("CREATE INDEX IF NOT EXISTS segments_file_kind ON segments(file, kind);")?;
            if version == 5 {
                record_migration(&tx, 6)?;
            }
            if !code {
                lexical::install(&tx, true, cancelled)?;
            }
            record_migration(&tx, SCHEMA_VERSION)?;
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        }
        anyhow::ensure!(!cancelled(), "index migration cancelled");
        tx.commit()?;
        Ok(())
    }

    /// Older databases already at the current version still need the migration ledger once.
    fn ensure_schema_migrations(&self) -> Result<()> {
        self.db.execute_batch(SCHEMA_MIGRATIONS)?;
        let recorded: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = ?1",
            [SCHEMA_VERSION],
            |row| row.get(0),
        )?;
        if recorded == 0 {
            self.db.execute(
                "INSERT INTO schema_migrations(version, applied_at) VALUES(?1, ?2)",
                params![SCHEMA_VERSION, now()],
            )?;
        }
        Ok(())
    }

    /// Runs `body` in one transaction (BEGIN IMMEDIATE), rolled back if it fails.
    pub fn transaction<T>(&self, body: impl FnOnce() -> Result<T>) -> Result<T> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let value = body()?;
        tx.commit()?;
        Ok(value)
    }

    fn atomic_write<T>(&self, body: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.db.is_autocommit() { self.transaction(body) } else { body() }
    }

    pub fn set_scope(&mut self, scope: Option<Vec<String>>) {
        self.scope = scope;
    }

    /// The scope as SQL and its values.
    fn scope_sql(&self) -> (String, Vec<Value>) {
        match &self.scope {
            None => (String::new(), Vec::new()),
            Some(roots) if roots.is_empty() => (" AND 0".into(), Vec::new()),
            Some(roots) => {
                let sql = roots.iter().map(|_| "(path >= ? AND path < ?)").collect::<Vec<_>>().join(" OR ");
                let values = roots.iter().flat_map(|root| {
                    let (from, to) = range(root);
                    [Value::Text(from), Value::Text(to)]
                });
                (format!(" AND ({sql})"), values.collect())
            }
        }
    }
    pub(crate) fn missing_pdf_sentences(&self) -> Result<Vec<i64>> {
        let (scope, values) = self.scope_sql();
        let mut q = self.db.prepare(&format!("SELECT id FROM files WHERE kind='pdf' {scope}
            AND EXISTS(SELECT 1 FROM segments s JOIN fts ON fts.rowid=s.id WHERE s.file=files.id
              AND s.kind IN ('page','ocr') AND s.loc IS NOT NULL
              AND NOT EXISTS(SELECT 1 FROM pdf_sentence_pages p WHERE p.segment=s.id))"))?;
        let rows = q.query_map(params_from_iter(values), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Location work follows the same connected-folder scope as embedding.
    pub(crate) fn location_pending(&self, after: i64, limit: usize, only: Option<&[i64]>) -> Result<Vec<FileRecord>> {
        if limit == 0 || only.is_some_and(|ids| ids.is_empty()) {
            return Ok(Vec::new());
        }
        let filter = only.map(|ids| format!(" AND id IN ({})",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(","))).unwrap_or_default();
        let (scope, mut values) = self.scope_sql();
        values.insert(0, Value::Integer(after));
        values.push(Value::Integer(limit as i64));
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE id > ? AND kind IN ('image', 'screenshot'){filter}{scope}
             AND NOT EXISTS (SELECT 1 FROM file_gps g WHERE g.file_id = files.id
                 AND g.size = files.size AND g.mtime = files.mtime
                 AND (g.version = {gps_version} OR (g.version = 1 AND {gps_version} = 2 AND g.status = 'ok')))
             ORDER BY id LIMIT ?",
            gps_version = crate::location_index::VERSION
        );
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values.iter()), record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }


    // MARK: Meta

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT value FROM meta WHERE key = ?", [key], |row| row.get(0)).optional()?)
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.db.execute(
                "INSERT INTO meta(key, value) VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, value],
            )?,
            None => self.db.execute("DELETE FROM meta WHERE key = ?", [key])?,
        };
        Ok(())
    }

    // MARK: Files

    /// Every file under one of `roots`.
    pub fn files_under(&self, roots: &[String]) -> Result<Vec<FileRecord>> {
        self.files_under_with(roots, "", record)
    }

    pub(crate) fn sync_files_under(&self, roots: &[String]) -> Result<Vec<SyncFile>> {
        self.files_under_with(roots, ",
            CASE WHEN kind = 'pdf' AND lower(path) LIKE '%.pdf' AND json_valid(info)
                THEN coalesce(json_extract(info,'$.pdf_text_version') = '2', 0)
                 WHEN kind IN ('note', 'pdf', 'doc', 'code') AND json_valid(info)
                THEN coalesce((info -> '$.embedded_image_version') IN ('\"1\"', '1'), 0) ELSE 0 END,
            CASE WHEN kind IN ('note', 'doc', 'code') AND json_valid(info)
                THEN CAST(json_extract(info, '$.attachment_fingerprint') AS TEXT) END,
            CASE WHEN state = 'failed' THEN detail END,
            indexed_at,
            CASE WHEN kind = 'note' AND json_valid(info)
                THEN CAST(json_extract(info, '$.title') AS TEXT) END", |row| {
            Ok(SyncFile {
                file: record(row)?,
                embedded_image_version_current: row.get(8)?,
                attachment_fingerprint: row.get(9)?,
                failure_detail: row.get(10)?,
                indexed_at: row.get(11)?,
                note_title: row.get(12)?,
            })
        })
    }

    fn files_under_with<T>(&self, roots: &[String], extra_columns: &str,
        mut read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT {FILE_COLUMNS}{extra_columns} FROM files WHERE path >= ? AND path < ? ORDER BY path"
        ))?;
        // A folder inside another one listed is already covered (each file once).
        for root in roots.iter().filter(|root| !roots.iter().any(|other| folders::is_inside(root, other))) {
            let (from, to) = range(root);
            for file in statement.query_map([from, to], &mut read)? {
                out.push(file?);
            }
        }
        Ok(out)
    }

    /// Adds a file (pending) and returns its id.
    pub fn insert(&self, file: &Candidate) -> Result<i64> {
        self.atomic_write(|| {
            self.db.execute(
                "INSERT INTO files(path, kind, size, mtime, inode, device) VALUES(?, ?, ?, ?, ?, ?)",
                params![file.path, file.kind.as_str(), file.size, file.mtime, file.inode as i64, file.device as i64],
            )?;
            let id = self.db.last_insert_rowid();
            self.add_name_row(id, &file.path)?;
            Ok(id)
        })
    }

    /// Refresh a stable file's mount identity without discarding its indexed content.
    pub(crate) fn refresh_identity(&self, file: &Candidate) -> Result<()> {
        self.db.prepare_cached(
            "UPDATE files SET mtime = ?1, device = ?2
             WHERE path = ?3 AND kind = ?4 AND size = ?5 AND inode = ?6
               AND abs(mtime - ?1) <= 0.001 AND (mtime != ?1 OR device != ?2)",
        )?.execute(params![file.mtime, file.device as i64, file.path, file.kind.as_str(), file.size, file.inode as i64])?;
        Ok(())
    }

    /// The file changed on disk: drop what was extracted from it and queue it again.
    pub fn requeue_as(&self, id: i64, file: &Candidate) -> Result<()> {
        self.delete_segments(id, true)?;
        self.db.execute(
            "UPDATE files SET kind = ?, size = ?, mtime = ?, inode = ?, device = ?, state = 'pending', detail = NULL, \
             info = NULL, indexed_at = NULL WHERE id = ?",
            params![file.kind.as_str(), file.size, file.mtime, file.inode as i64, file.device as i64, id],
        )?;
        Ok(())
    }

    /// Same inode, size and date at a new path: a move or rename. Only the path changes; nothing is re-embedded.
    pub fn move_to(&self, id: i64, path: &str) -> Result<()> {
        self.atomic_write(|| {
            self.db.execute("UPDATE files SET path = ? WHERE id = ?", params![path, id])?;
            self.update_name_text(id, &name_text(path), &folder_text(path), true)
        })
    }

    /// A note's own name and place for keyword search: its title and its notebook/tags, instead of the virtual path
    /// (`joplin://notes/<id>`) it is stored under.
    pub fn set_name_text(&self, id: i64, name: &str, body: &str) -> Result<()> {
        if name.trim().is_empty() && body.trim().is_empty() {
            return Ok(());
        }
        self.update_name_text(id, name, body, false)
    }

    fn update_name_text(&self, id: i64, name: &str, body: &str, force: bool) -> Result<()> {
        let name = text::normalized(name);
        let body = text::normalized(body);
        self.atomic_write(|| {
            let changed = self.db.prepare_cached(
                "UPDATE fts SET name = ?1, body = ?2
                 WHERE rowid IN (SELECT id FROM segments WHERE file = ?3 AND kind = 'name')
                   AND (?4 OR name IS NOT ?1 OR body IS NOT ?2)",
            )?.execute(params![name, body, id, force])?;
            if !self.is_code() && changed > 0 {
                let mut statement = self.db.prepare_cached("SELECT id FROM segments WHERE file = ? AND kind = 'name'")?;
                let mut rows = statement.query([id])?;
                let name = text::lexical::index_text(&name);
                let body = text::lexical::index_text(&body);
                while let Some(row) = rows.next()? {
                    let segment: i64 = row.get(0)?;
                    if name.is_empty() && body.is_empty() {
                        self.db.prepare_cached("DELETE FROM lexical_fts WHERE rowid = ?")?.execute([segment])?;
                    } else {
                        lexical::write(&self.db, segment, &name, &body)?;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM fts WHERE rowid IN (SELECT id FROM segments WHERE file = ?)", [id])?;
        self.db.execute("DELETE FROM files WHERE id = ?", [id])?;
        Ok(())
    }

    /// Delete every row of a kind under one root, for a source rebuild. Segments, keyword rows and vectors go with
    /// each file; the next sync reads the source again.
    pub fn delete_kind_under(&self, kind: FileKind, root: &str) -> Result<usize> {
        let (from, to) = range(root);
        let ids: Vec<i64> = {
            let mut statement = self.db.prepare("SELECT id FROM files WHERE kind = ? AND path >= ? AND path < ?")?;
            let rows = statement.query_map(params![kind.as_str(), from, to], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        self.transaction(|| {
            for id in &ids {
                self.delete(*id)?;
            }
            Ok(())
        })?;
        Ok(ids.len())
    }

    /// Clear one note source, including pending notes and vaults no longer configured. Joplin uses a virtual
    /// root; all other indexed notes belong to Obsidian. Source files and databases are never opened here.
    pub fn clear_note_source(&self, source: &str) -> Result<usize> {
        if source == "joplin" {
            return self.delete_kind_under(FileKind::Note, crate::notes::JOPLIN_ROOT);
        }
        if source != "obsidian" {
            bail!("Unknown note source to clear: {source}");
        }
        let (from, to) = range(crate::notes::JOPLIN_ROOT);
        let ids: Vec<i64> = {
            let mut statement = self.db.prepare(
                "SELECT id FROM files WHERE kind = 'note' AND NOT (path >= ?1 AND path < ?2)",
            )?;
            let rows = statement.query_map(params![from, to], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        self.transaction(|| {
            for id in &ids {
                self.delete(*id)?;
            }
            Ok(())
        })?;
        Ok(ids.len())
    }

    /// Repair a note's searchable name and displayed title without re-reading or re-embedding its body: Joplin's
    /// title is authoritative, even for rows indexed before a title fix.
    pub fn set_note_title(&self, id: i64, title: &str, place: &str) -> Result<()> {
        self.set_name_text(id, title, place)?;
        self.db.prepare_cached(
            "UPDATE files SET info = json_set(info, '$.title', ?1)
             WHERE id = ?2 AND info IS NOT NULL AND json_extract(info, '$.title') IS NOT ?1",
        )?.execute(params![title, id])?;
        Ok(())
    }

    /// Queues every indexed file of a kind again, keeping its name row: a note source changed (a different Joplin
    /// database, or OCR switched on) and its bodies must be read again without re-embedding anything else.
    pub fn requeue_kind(&self, kind: FileKind) -> Result<usize> {
        self.requeue_where(kind, None)
    }

    /// Like `requeue_kind`, only for paths under one root: a Joplin source change must not re-read Obsidian vaults
    /// that happen to share the note kind.
    pub fn requeue_kind_under(&self, kind: FileKind, root: &str) -> Result<usize> {
        self.requeue_where(kind, Some(root))
    }

    fn requeue_where(&self, kind: FileKind, root: Option<&str>) -> Result<usize> {
        let ids: Vec<i64> = {
            let (filter, values): (&str, Vec<rusqlite::types::Value>) = match root {
                Some(root) => {
                    let (from, to) = range(root);
                    (" AND path >= ? AND path < ?", vec![Value::Text(from), Value::Text(to)])
                }
                None => ("", Vec::new()),
            };
            let mut statement = self.db.prepare(&format!(
                "SELECT id FROM files WHERE kind = ? AND state != 'pending'{filter}"
            ))?;
            let mut values = values;
            values.insert(0, Value::Text(kind.as_str().to_string()));
            let rows = statement.query_map(rusqlite::params_from_iter(values.iter()), |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            self.delete_segments(*id, true)?;
            self.db.execute(
                "UPDATE files SET state = 'pending', detail = NULL, info = NULL, indexed_at = NULL WHERE id = ?",
                [id],
            )?;
        }
        Ok(ids.len())
    }

    /// Removes every file that isn't under one of `roots` (folders taken out of the app). Returns how many went.
    pub fn prune(&self, roots: &[String]) -> Result<usize> {
        let prefixes: Vec<String> =
            roots.iter().map(|root| if root.ends_with('/') { root.clone() } else { format!("{root}/") }).collect();
        let mut gone = Vec::new();
        {
            let mut statement = self.db.prepare("SELECT id, path FROM files")?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, path) = row?;
                if !prefixes.iter().any(|prefix| path.starts_with(prefix)) {
                    gone.push(id);
                }
            }
        }
        if !gone.is_empty() {
            self.transaction(|| {
                for id in &gone {
                    self.delete(*id)?;
                }
                Ok(())
            })?;
        }
        Ok(gone.len())
    }

    /// Queues every file again and forgets the fingerprint (after the model or settings changed).
    pub fn reset_all(&self) -> Result<()> {
        self.transaction(|| {
            self.db.execute("DELETE FROM fts WHERE rowid IN (SELECT id FROM segments WHERE kind != 'name')", [])?;
            self.db.execute("DELETE FROM segments WHERE kind != 'name'", [])?;
            self.db.execute("UPDATE files SET state = 'pending', detail = NULL, info = NULL, indexed_at = NULL", [])?;
            self.set_meta("fingerprint", None)
        })
    }

    pub(crate) fn has_vectors(&self) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS (SELECT 1 FROM segments WHERE vec IS NOT NULL)", [], |row| row.get(0))?)
    }

    /// Drop incompatible vectors while retaining searchable passages until replacement steps commit.
    pub fn reset_embeddings(&self, fingerprint: &str, source: &str) -> Result<()> {
        self.transaction(|| {
            if !self.is_code() { self.db.execute_batch("DELETE FROM pdf_sentence_links; DELETE FROM pdf_sentence_pages;")?; }
            self.db.execute_batch(
                "INSERT OR IGNORE INTO rebuilding_segments(segment, file, kind, loc)
                 SELECT id, file, kind, loc FROM segments WHERE kind != 'name';
                 UPDATE segments SET vec = NULL WHERE vec IS NOT NULL;
                 UPDATE files SET state = 'pending', detail = NULL;"
            )?;
            self.set_meta("fingerprint", Some(fingerprint))?;
            self.set_meta("vector_source", Some(source))
        })
    }

    /// Complete a successful per-file rebuild. Unmatched old segments remain searchable if a later step fails.
    pub(crate) fn complete_rebuild(&self, file: i64) -> Result<()> {
        self.remove_rebuilding_segments(
            "SELECT segment FROM rebuilding_segments WHERE file = ?1",
            [file],
        )
    }

    fn remove_rebuilding_segments(&self, matching: &str, values: impl rusqlite::Params) -> Result<()> {
        let mut statement = self.db.prepare_cached(matching)?;
        let ids = statement.query_map(values, |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            self.db.prepare_cached("DELETE FROM fts WHERE rowid = ?")?.execute([id])?;
            self.db.prepare_cached("DELETE FROM segments WHERE id = ?")?.execute([id])?;
        }
        Ok(())
    }

    /// Files waiting to be embedded, in indexing order; `only` narrows it to some files (just-added ones).
    pub fn pending(&self, limit: Option<usize>, only: Option<&[i64]>) -> Result<Vec<FileRecord>> {
        if only.is_some_and(|ids| ids.is_empty()) {
            return Ok(Vec::new());
        }
        let filter = only
            .map(|ids| format!(" AND id IN ({})", ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")))
            .unwrap_or_default();
        let (scope, mut values) = self.scope_sql();
        values.push(Value::Integer(limit.map(|n| n as i64).unwrap_or(-1)));
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE state = 'pending'{filter}{scope} ORDER BY {}, mtime DESC LIMIT ?",
            FileKind::INDEXING_ORDER_SQL
        );
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values.iter()), record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending_count(&self) -> Result<usize> {
        let (scope, values) = self.scope_sql();
        let sql = format!("SELECT COUNT(*) FROM files WHERE state = 'pending'{scope}");
        Ok(self.db.query_row(&sql, params_from_iter(values.iter()), |row| row.get::<_, i64>(0))? as usize)
    }

    /// Long files with pages or chunks still to read after their first step, in indexing order.
    pub fn unfinished(&self) -> Result<Vec<FileRecord>> {
        let (scope, values) = self.scope_sql();
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE state = 'partial'{scope} ORDER BY {}, mtime DESC",
            FileKind::INDEXING_ORDER_SQL
        );
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values.iter()), record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many long files are unfinished, and how many of their pages and chunks are left to read.
    pub fn unfinished_count(&self) -> Result<(usize, usize)> {
        let (scope, values) = self.scope_sql();
        let sql = format!(
            "SELECT COUNT(*), SUM(MAX(0, CAST(json_extract(info, '$.read_end') AS INTEGER) \
             - CAST(json_extract(info, '$.read_to') AS INTEGER))) FROM files WHERE state = 'partial'{scope}"
        );
        let (files, left): (i64, Option<i64>) =
            self.db.query_row(&sql, params_from_iter(values.iter()), |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok((files as usize, left.unwrap_or(0) as usize))
    }

    /// What indexing learned about a file (`finish`'s `info`).
    pub fn info(&self, id: i64) -> Result<Info> {
        let json: Option<String> =
            self.db.query_row("SELECT info FROM files WHERE id = ?", [id], |row| row.get(0)).optional()?.flatten();
        Ok(json.and_then(|json| parse_info(&json)).unwrap_or_default())
    }

    /// The last page or chunk stored for a file (where a long file's reading got to, when its info doesn't say).
    pub fn last_place(&self, id: i64) -> Result<Option<usize>> {
        let last: Option<f64> = self.db.query_row(
            "SELECT MAX(loc) FROM segments WHERE file = ? AND kind IN ('page', 'page_image', 'chunk')",
            [id],
            |row| row.get(0),
        )?;
        Ok(last.map(|place| place as usize))
    }

    pub fn finish(&self, id: i64, state: &str, detail: Option<&str>, info: &Info) -> Result<()> {
        let json = if info.is_empty() { None } else { Some(serde_json::to_string(info)?) };
        self.db.prepare_cached("UPDATE files SET state = ?, detail = ?, info = ?, indexed_at = ? WHERE id = ?")?
            .execute(params![state, detail, json, now(), id])?;
        Ok(())
    }

    // MARK: Segments

    /// Adds a segment; `text` goes into keyword search (normalized, see `text`), `vector` into meaning search.
    #[allow(clippy::too_many_arguments)]
    pub fn add_segment(&self, file: i64, kind: SegmentKind, modality: Modality, loc: Option<f64>,
                       loc_end: Option<f64>, excerpt: Option<&str>, text: Option<&str>, vector: Option<&[f32]>)
        -> Result<()> {
        let kind = kind.as_str();
        self.atomic_write(|| {
            self.remove_rebuilding_segments(
                "SELECT segment FROM rebuilding_segments WHERE file = ?1 AND kind = ?2 AND loc IS ?3",
                params![file, kind, loc],
            )?;
            let modality = if vector.is_some() { modality } else { Modality::None };
            let blob = vector.map(vectors::half);
            self.db.prepare_cached(
                "INSERT INTO segments(file, kind, modality, loc, loc_end, excerpt, vec) VALUES(?, ?, ?, ?, ?, ?, ?)",
            )?.execute(params![file, kind, modality.as_str(), loc, loc_end, excerpt, blob])?;
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                let id = self.db.last_insert_rowid();
                let (body, original) = keyword_text(text);
                self.db.prepare_cached("INSERT INTO fts(rowid, name, body, original) VALUES(?, '', ?, ?)")?
                    .execute(params![id, body, original])?;
                if !self.is_code() {
                    lexical::write(&self.db, id, "", &text::lexical::index_text(&body))?;
                }
            }
            Ok(())
        })
    }

    /// Attach ebook source metadata to a document chunk, without changing the index's existing schema version.
    pub fn set_chunk_location(&self, file: i64, part: usize, chapter: &str, href: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO segment_locations(segment, chapter, href) \
             SELECT id, ?, ? FROM segments WHERE file = ? AND kind = 'chunk' AND loc = ?",
            params![chapter, href, file, part as f64],
        )?;
        Ok(())
    }

    pub fn chunk_location(&self, segment: i64) -> Result<Option<(String, String, String)>> {
        Ok(self.db.query_row("SELECT l.chapter, l.href, s.modality FROM segment_locations l \
                              JOIN segments s ON s.id = l.segment WHERE l.segment = ?", [segment],
                             |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).optional()?)
    }

    fn add_name_row(&self, file: i64, path: &str) -> Result<()> {
        self.db.execute("INSERT INTO segments(file, kind, modality) VALUES(?, 'name', 'none')", [file])?;
        let id = self.db.last_insert_rowid();
        let name = text::normalized(&name_text(path));
        let body = text::normalized(&folder_text(path));
        self.db.prepare_cached("INSERT INTO fts(rowid, name, body) VALUES(?, ?, ?)")?
            .execute(params![id, name, body])?;
        if !self.is_code() {
            lexical::write(&self.db, id, &text::lexical::index_text(&name), &text::lexical::index_text(&body))?;
        }
        Ok(())
    }

    fn delete_segments(&self, file: i64, keeping_name: bool) -> Result<()> {
        let filter = if keeping_name { "AND kind != 'name'" } else { "" };
        self.db
            .execute(&format!("DELETE FROM fts WHERE rowid IN (SELECT id FROM segments WHERE file = ? {filter})"), [file])?;
        self.db.execute(&format!("DELETE FROM segments WHERE file = ? {filter}"), [file])?;
        Ok(())
    }

    // MARK: Stats

    pub fn counts(&self) -> Result<Counts> {
        let mut counts = Counts::default();
        let (scope, values) = self.scope_sql();
        {
            let sql = format!("SELECT kind, state, COUNT(*) FROM files WHERE 1{scope} GROUP BY kind, state");
            let mut statement = self.db.prepare(&sql)?;
            let rows = statement.query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
            })?;
            for row in rows {
                let (kind, state, count) = row?;
                counts.by_kind_and_state.entry(kind).or_default().insert(state, count as usize);
            }
        }
        (counts.unfinished, counts.left) = self.unfinished_count()?;
        let in_scope =
            if self.scope.is_none() { String::new() } else { format!(" AND file IN (SELECT id FROM files WHERE 1{scope})") };
        let sql = format!("SELECT COUNT(*), COUNT(vec) FROM segments WHERE kind != 'name'{in_scope}");
        let (segments, vectors): (i64, i64) =
            self.db.query_row(&sql, params_from_iter(values.iter()), |row| Ok((row.get(0)?, row.get(1)?)))?;
        counts.segments = segments as usize;
        counts.vectors = vectors as usize;
        Ok(counts)
    }
}

#[derive(Default, Debug)]
pub struct Counts {
    pub by_kind_and_state: BTreeMap<String, BTreeMap<String, usize>>,
    pub vectors: usize,
    pub segments: usize,
    /// Long files still being read, and their pages and chunks left.
    pub unfinished: usize,
    pub left: usize,
}

/// `info` as stored: a JSON object of strings.
pub fn parse_info(json: &str) -> Option<Info> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let object = value.as_object()?;
    Some(
        object
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().map(String::from).unwrap_or_else(|| value.to_string())))
            .collect(),
    )
}

/// `body` and `original` for keyword search: the normalized text, and the text as written if that differs.
pub fn keyword_text(text: &str) -> (String, Option<String>) {
    let normalized = text::normalized(text);
    let original = (normalized != text).then(|| text.to_string());
    (normalized, original)
}

/// "Screenshot 2026-10-01 at 9.41.07.png" → searchable words.
pub fn name_text(path: &str) -> String {
    Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The folders a file sits in, relative to the home folder ("Downloads Invoices"), as low-weight keywords.
pub fn folder_text(path: &str) -> String {
    let home = paths::home().to_string_lossy().into_owned();
    let mut folder = folders::parent(path).to_string();
    if folder.starts_with(&home) {
        folder = folder[home.len()..].to_string();
    }
    folder.split('/').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "../tests/unit/store.rs"]
mod contract_tests;
