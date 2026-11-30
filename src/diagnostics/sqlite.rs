//! SQLite inspection without `Store` initialization, migrations, or journal changes.

use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::os::unix::fs::OpenOptionsExt;

use super::{CheckResult, DiagnosticContext, DiagnosticOptions, Evidence, Status};

fn sidecar(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

pub(super) fn check(
    context: &DiagnosticContext,
    options: &DiagnosticOptions,
    name: &str,
    file: &str,
    source: Option<&str>,
) -> Vec<CheckResult> {
    let id = format!("index.{name}");
    let path = context.index_directory.join(file);
    let mut header = [0u8; 100];
    let read = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)
        .and_then(|mut file| file.read_exact(&mut header));
    if let Err(error) = read {
        return vec![match error.kind() {
            std::io::ErrorKind::NotFound => CheckResult::new(
                id,
                if name == "code" {
                    Status::NotApplicable
                } else {
                    Status::Warning
                },
                Evidence::Metadata,
                format!("No index at {}", context.display_path(&path)),
            )
            .remedy("Select folders and index them when ready; doctor will not create an index"),
            _ => CheckResult::new(
                id,
                Status::Error,
                Evidence::Metadata,
                format!(
                    "Cannot read SQLite header at {} ({})",
                    context.display_path(&path),
                    error.kind()
                ),
            )
            .remedy("Check the selected index path and its read permissions"),
        }];
    }
    if &header[..16] != b"SQLite format 3\0" {
        return vec![CheckResult::new(
            id,
            Status::Error,
            Evidence::Header,
            "The selected index is not a readable SQLite database",
        )
        .remedy("Check the index location; keep a backup before investigating the database")];
    }
    let page_size = u16::from_be_bytes(header[16..18].try_into().unwrap()) as u32;
    if !(page_size == 1 || ((512..=32768).contains(&page_size) && page_size.is_power_of_two()))
        || !matches!(header[18], 1 | 2)
        || !matches!(header[19], 1 | 2)
    {
        return vec![CheckResult::new(
            id,
            Status::Error,
            Evidence::Header,
            "The SQLite header has invalid page-size or journal-format metadata",
        )];
    }
    let wal = sidecar(&path, "-wal");
    let shm = sidecar(&path, "-shm");
    let version = u32::from_be_bytes(header[60..64].try_into().unwrap()) as i64;
    let wal_mode = header[18] == 2 || header[19] == 2;
    let mut checks = vec![CheckResult::new(
        &id,
        Status::Ok,
        Evidence::Header,
        format!("Readable SQLite header at {}", context.display_path(&path)),
    )];
    if !options.deep {
        if wal_mode {
            checks.push(CheckResult::new(format!("{id}.schema"), Status::NotChecked, Evidence::Header,
                format!("WAL database; base header schema {version} is not proof of the current live schema")).remedy("Use --deep for a bounded read-only SQLite snapshot"));
        } else {
            checks.push(schema(&id, version));
        }
        checks.push(
            CheckResult::new(
                format!("{id}.structure"),
                Status::NotChecked,
                Evidence::None,
                "Structural checks and vector identity were not requested",
            )
            .remedy("Use --deep to inspect a bounded SQLite snapshot"),
        );
        return checks;
    }
    // SQLite may create coordination sidecars even with SQLITE_OPEN_READONLY. Never
    // create those in a clean/incomplete WAL profile just to diagnose it. Existing
    // live sidecars are handled by SQLite's real WAL locking, never immutable=1.
    if wal_mode && (!wal.is_file() || !shm.is_file()) {
        checks.push(CheckResult::new(format!("{id}.structure"), Status::NotChecked, Evidence::Metadata,
            "WAL coordination files are absent; SQLite checks were skipped to avoid creating them")
            .remedy("Retry while the index is open normally, or inspect a consistent backup"));
        return checks;
    }
    match inspect(&path, options, &id, source) {
        Ok(results) => checks.extend(results),
        Err(_) => checks.push(CheckResult::new(format!("{id}.structure"), Status::Error, Evidence::LimitedCheck,
            "Read-only SQLite inspection failed, was busy, or exceeded its deadline; no repair was attempted")
            .remedy("Retry when indexing is less busy and check read permissions; a timeout is not proof of corruption")),
    }
    checks
}

fn schema(id: &str, version: i64) -> CheckResult {
    let expected = crate::store::SCHEMA_VERSION;
    let status = if version > expected {
        Status::Error
    } else if version < expected {
        Status::Warning
    } else {
        Status::Ok
    };
    let result = CheckResult::new(
        format!("{id}.schema"),
        status,
        Evidence::Header,
        format!("Schema {version}; this build supports {expected}"),
    );
    if status == Status::Ok {
        result
    } else {
        result.remedy("Use a compatible Snapx version and retain a backup; doctor never upgrades or rebuilds an index")
    }
}

fn inspect(
    path: &Path,
    options: &DiagnosticOptions,
    id: &str,
    expected_source: Option<&str>,
) -> rusqlite::Result<Vec<CheckResult>> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(options.timeout.min(Duration::from_millis(250)))?;
    let interrupt = db.get_interrupt_handle();
    let signal = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_signal = signal.clone();
    let timeout = options.timeout;
    let cancellation = options.cancellation.clone();
    let watchdog = std::thread::spawn(move || {
        let (lock, condition) = &*worker_signal;
        let finished = lock.lock().unwrap_or_else(|error| error.into_inner());
        let deadline = Instant::now() + timeout;
        let mut finished = finished;
        while !*finished {
            if Instant::now() >= deadline || cancellation.load(std::sync::atomic::Ordering::Relaxed)
            {
                interrupt.interrupt();
            }
            let result = condition
                .wait_timeout(finished, Duration::from_millis(2))
                .unwrap_or_else(|error| error.into_inner());
            finished = result.0;
        }
    });
    let deadline = Instant::now() + options.timeout;
    let result = (|| {
        // Connection-local only: no journal_mode, checkpoint, schema initialization,
        // temporary tables, or user records are ever written.
        db.execute_batch("PRAGMA query_only = ON; BEGIN DEFERRED")?;
        let version = db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        let mut checks = vec![schema(id, version)];
        let mut quick = db.prepare("PRAGMA quick_check(10)")?;
        let results = quick
            .query_map([], |row| row.get::<_, String>(0))?
            .take(10)
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if Instant::now() >= deadline || options.cancelled() {
            return Err(rusqlite::Error::ExecuteReturnedResults);
        }
        let good = results.len() == 1 && results[0] == "ok";
        checks.push(CheckResult::new(
            format!("{id}.quick_check"),
            if good { Status::Ok } else { Status::Error },
            Evidence::LimitedCheck,
            if good {
                "Limited quick_check passed; it does not verify every index or UNIQUE constraint"
            } else {
                "Limited quick_check reported structural problems; record contents are omitted"
            },
        ));
        let mut foreign = db.prepare("PRAGMA foreign_key_check")?;
        let mut rows = foreign.query([])?;
        let mut count = 0;
        while count < 10 && rows.next()?.is_some() {
            count += 1;
        }
        if Instant::now() >= deadline || options.cancelled() {
            return Err(rusqlite::Error::ExecuteReturnedResults);
        }
        checks.push(CheckResult::new(
            format!("{id}.foreign_keys"),
            if count == 0 {
                Status::Ok
            } else {
                Status::Error
            },
            Evidence::LimitedCheck,
            if count == 0 {
                "Foreign-key check passed for this snapshot"
            } else {
                "Foreign-key violations found (at most 10 inspected); record contents are omitted"
            },
        ));
        let has_meta: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='meta')",
            [],
            |row| row.get(0),
        )?;
        if has_meta {
            let source: Option<String> = db
                .query_row(
                    "SELECT substr(value,1,1025) FROM meta WHERE key='vector_source'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let (status, message) = match (source.as_deref(), expected_source) {
                (Some(found), Some(expected)) if found == expected || found.strip_prefix(expected).is_some_and(|tail| tail.starts_with("/probe-v1:")) => (Status::Ok, "Stored vector source matches the selected embedding configuration"),
                (Some(_), Some(_)) => (Status::Warning, "Stored vector source differs from the selected embedding configuration; semantic search may be unavailable"),
                _ => (Status::NotChecked, "No comparable vector-source identity is recorded"),
            };
            checks.push(CheckResult::new(
                format!("{id}.vector_source"),
                status,
                Evidence::Metadata,
                message,
            ));
        }
        let has_segments: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='segments')",
            [],
            |row| row.get(0),
        )?;
        if has_segments {
            let mut sample =
                db.prepare("SELECT length(vec) FROM segments WHERE vec IS NOT NULL LIMIT 16")?;
            let lengths = sample
                .query_map([], |row| row.get::<_, usize>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let status = if lengths.is_empty() {
                Status::NotChecked
            } else if lengths
                .iter()
                .all(|bytes| *bytes == crate::vectors::DIMENSION * 2)
            {
                Status::Ok
            } else {
                Status::Error
            };
            checks.push(CheckResult::new(format!("{id}.vector_dimensions"), status, Evidence::LimitedCheck,
                format!("Inspected {} stored vector byte lengths against {} float16 dimensions; this is a sample", lengths.len(), crate::vectors::DIMENSION)));
        }
        db.execute_batch("ROLLBACK")?;
        if Instant::now() >= deadline || options.cancelled() {
            return Err(rusqlite::Error::ExecuteReturnedResults);
        }
        Ok(checks)
    })();
    let (lock, condition) = &*signal;
    *lock.lock().unwrap_or_else(|error| error.into_inner()) = true;
    condition.notify_one();
    let _ = watchdog.join();
    result
}
