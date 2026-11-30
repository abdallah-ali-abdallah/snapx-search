//! Read-only statistics from the index database, for the Database settings page. The worker never opens a database
//! for writing and never creates one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

/// The numbers each vector occupies: 768 float16 numbers.
pub const VECTOR_DIMENSION: usize = snapx::vectors::DIMENSION;
pub const VECTOR_BYTES: u64 = (VECTOR_DIMENSION * 2) as u64;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DatabaseStats {
    /// False before the first indexing pass writes index.sqlite.
    pub present: bool,
    pub files: u64,
    pub indexed: u64,
    pub unfinished: u64,
    pub pending: u64,
    pub failed: u64,
    pub skipped: u64,
    pub kinds: BTreeMap<String, u64>,
    /// Completed and partially indexed files, grouped for the dashboard.
    pub indexed_kinds: BTreeMap<String, u64>,
    pub chunks: u64,
    pub vectors: u64,
    pub vector_bytes: u64,
    pub modalities: BTreeMap<String, u64>,
    /// index.sqlite, its write-ahead log and shared memory.
    pub index_bytes: u64,
    pub code_bytes: u64,
    pub faces_bytes: u64,
    /// Available space on the filesystem containing the index, when available.
    pub free_bytes: Option<u64>,
    pub schema: i64,
    /// What the indexer recorded when it made the vectors (`model@revision runtime dtype`).
    pub vector_source: Option<String>,
    pub last_indexed: Option<f64>,
}

pub fn start(index_directory: PathBuf) -> Receiver<Result<DatabaseStats, String>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read(&index_directory).map_err(|error| error.to_string()));
    });
    receiver
}

fn database_bytes(path: &Path) -> u64 {
    // The write-ahead log holds committed rows until a checkpoint: it is part of the index on disk.
    snapx::storage::database_bytes(path)
}

fn free_bytes(path: &Path) -> Option<u64> {
    snapx::storage::available_bytes(path)
}

fn read(index_directory: &Path) -> rusqlite::Result<DatabaseStats> {
    let file = index_directory.join("index.sqlite");
    let mut stats = DatabaseStats {
        index_bytes: database_bytes(&file),
        code_bytes: database_bytes(&index_directory.join("code.sqlite")),
        faces_bytes: database_bytes(&index_directory.join("faces.sqlite")),
        free_bytes: free_bytes(index_directory),
        ..Default::default()
    };
    if !file.is_file() {
        return Ok(stats);
    }
    stats.present = true;
    let db = snapx::store::open_read_only_connection(&file, Duration::from_secs(2))?;
    // Keep totals and the breakdown from the same read snapshot while indexing continues.
    db.execute_batch("BEGIN")?;
    stats.schema = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    {
        let mut query = db.prepare("SELECT state, COUNT(*) FROM files GROUP BY state")?;
        for row in query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))? {
            let (state, count) = row?;
            stats.files += count;
            match state.as_str() {
                "done" => stats.indexed += count,
                "partial" => { stats.indexed += count; stats.unfinished += count; }
                "pending" => stats.pending += count,
                "failed" => stats.failed += count,
                _ => stats.skipped += count,
            }
        }
    }
    {
        let mut query = db.prepare("SELECT kind, COUNT(*) FROM files GROUP BY kind")?;
        for row in query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))? {
            let (kind, count) = row?;
            *stats.kinds.entry(kind).or_default() += count;
        }
    }
    {
        // The pdf kind also covers comics and DjVu; count actual PDF paths separately.
        let mut query = db.prepare("SELECT CASE WHEN kind = 'pdf' AND lower(path) NOT LIKE '%.pdf' THEN 'other' ELSE kind END AS category, COUNT(*) FROM files WHERE state IN ('done', 'partial') GROUP BY category")?;
        for row in query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))? {
            let (kind, count) = row?;
            *stats.indexed_kinds.entry(kind).or_default() += count;
        }
    }
    {
        let mut query = db.prepare("SELECT modality, COUNT(*), COALESCE(SUM(length(vec)), 0) FROM segments GROUP BY modality")?;
        for row in query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?, row.get::<_, u64>(2)?)))? {
            let (modality, count, bytes) = row?;
            stats.chunks += count;
            if modality != "none" {
                stats.vectors += count;
                stats.vector_bytes += bytes;
            }
            *stats.modalities.entry(modality).or_default() += count;
        }
    }
    stats.last_indexed = db.query_row("SELECT MAX(indexed_at) FROM files", [], |row| row.get::<_, Option<f64>>(0))?;
    stats.vector_source = db.query_row("SELECT value FROM meta WHERE key = 'vector_source'", [], |row| row.get::<_, String>(0)).ok();
    db.execute_batch("COMMIT")?;
    Ok(stats)
}

/// Order and colors are shared by the bar and its legend. Images include screenshots.
pub const FILE_TYPES: [(&str, (f64, f64, f64)); 7] = [
    ("PDFs", (0.95, 0.43, 0.37)),
    ("Images", (0.31, 0.70, 0.89)),
    ("Videos", (0.66, 0.51, 0.92)),
    ("Audio", (0.95, 0.69, 0.30)),
    ("Documents", (0.32, 0.76, 0.59)),
    ("Notes", (0.92, 0.49, 0.68)),
    ("Other", (0.58, 0.65, 0.72)),
];

pub fn type_counts(kinds: &BTreeMap<String, u64>) -> [u64; 7] {
    let mut counts = [0; 7];
    for (kind, count) in kinds {
        let index = match kind.as_str() {
            "pdf" => 0, "image" | "screenshot" => 1, "video" => 2, "audio" => 3,
            "doc" => 4, "note" => 5, _ => 6,
        };
        counts[index] += count;
    }
    counts
}

pub fn percentage(count: u64, total: u64) -> String {
    if total == 0 || count == 0 { return "0%".into(); }
    let share = count as f64 * 100.0 / total as f64;
    if share < 0.1 { "<0.1%".into() } else { format!("{share:.1}%") }
}

pub fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn bytes(value: u64) -> String {
    snapx::storage::format_bytes(value)
}

fn kind_words(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "screenshot" => ("screenshot", "screenshots"),
        "image" => ("picture", "pictures"),
        "pdf" => ("PDF", "PDFs"),
        "doc" => ("document", "documents"),
        "audio" => ("recording", "recordings"),
        "video" => ("video", "videos"),
        "code" => ("code file", "code files"),
        "note" => ("note", "notes"),
        _ => ("file", "files"),
    }
}

/// `105 screenshots · 53 documents · 17 PDFs`, kinds in the order people look for them.
pub fn kinds_summary(kinds: &BTreeMap<String, u64>) -> String {
    let order = ["screenshot", "image", "pdf", "doc", "audio", "video", "code"];
    let mut parts: Vec<String> = order.iter().filter_map(|kind| kinds.get(*kind).map(|count| (*kind, *count)))
        .chain(kinds.iter().filter(|(kind, _)| !order.contains(&kind.as_str())).map(|(kind, count)| (kind.as_str(), *count)))
        .map(|(kind, count)| {
            let (one, many) = kind_words(kind);
            format!("{} {}", number(count), crate::localization::text(if count == 1 { one } else { many }))
        }).collect();
    if parts.is_empty() { parts.push(crate::localization::text("nothing yet").into()); }
    parts.join(" · ")
}

/// `22,080 text · 5,963 pictures · 32 audio windows`.
pub fn modalities_summary(modalities: &BTreeMap<String, u64>) -> String {
    let words = |modality: &str| match modality {
        "text" => "text",
        "image" => "pictures",
        "audio" => "audio",
        _ => "without a vector",
    };
    let mut parts: Vec<String> = modalities.iter().map(|(modality, count)| format!("{} {}", number(*count), crate::localization::text(words(modality)))).collect();
    if parts.is_empty() { parts.push(crate::localization::text("no chunks yet").into()); }
    parts.join(" · ")
}

pub fn indexed_at(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|value| value.is_finite() && *value > 0.0) else { return crate::localization::text("never").into() };
    let time = std::time::UNIX_EPOCH + Duration::from_secs_f64(seconds);
    let local: chrono::DateTime<chrono::Local> = time.into();
    local.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn database(dir: &Path) -> PathBuf {
        let file = dir.join("index.sqlite");
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);\n            CREATE TABLE files(path TEXT, kind TEXT, state TEXT, indexed_at REAL);\n            CREATE TABLE segments(id INTEGER PRIMARY KEY, modality TEXT, vec BLOB);\n            INSERT INTO meta VALUES('vector_source', 'embeddinggemma-2@server llama-swap-http q8_0');\n            INSERT INTO files VALUES('/a/one','doc','done',100.0),('/a/two.PDF','pdf','partial',200.0),\n                ('/a/three','image','pending',NULL),('/a/four','screenshot','done',50.0),\n                ('/a/five','video','failed',NULL),('/a/six','audio','skipped',NULL);\n            INSERT INTO segments VALUES(1,'text',zeroblob(1536)),(2,'text',zeroblob(1536)),\n                (3,'image',zeroblob(1536)),(4,'none',NULL);\n            PRAGMA user_version = 5;").unwrap();
        drop(db);
        file
    }

    #[test]
    fn counts_files_chunks_and_vectors() {
        let dir = tempfile::tempdir().unwrap();
        database(dir.path());
        let stats = start(dir.path().to_path_buf()).recv().unwrap().unwrap();
        assert!(stats.present);
        assert_eq!((stats.files, stats.indexed, stats.unfinished, stats.pending, stats.failed, stats.skipped), (6, 3, 1, 1, 1, 1));
        assert_eq!(stats.kinds["doc"], 1);
        assert_eq!(type_counts(&stats.indexed_kinds), [1, 1, 0, 0, 1, 0, 0]);
        assert_eq!(type_counts(&stats.indexed_kinds).iter().sum::<u64>(), stats.indexed);
        assert_eq!((stats.chunks, stats.vectors, stats.vector_bytes), (4, 3, 3 * 1536));
        assert_eq!(stats.modalities["none"], 1);
        assert_eq!(stats.schema, 5);
        assert_eq!(stats.vector_source.as_deref(), Some("embeddinggemma-2@server llama-swap-http q8_0"));
        assert_eq!(stats.last_indexed, Some(200.0));
        assert!(stats.index_bytes > 0);
        assert_eq!(stats.code_bytes, 0);
    }

    #[test]
    fn indexed_breakdown_groups_images_and_excludes_unindexed_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = database(dir.path());
        let db = Connection::open(file).unwrap();
        db.execute_batch("INSERT INTO files VALUES('/x.png','image','done',1),('/x.cbz','pdf','done',1),('/x.djvu','pdf','partial',1),('/n','note','done',1),('/f','future','done',1),('/waiting.pdf','pdf','pending',NULL);").unwrap();
        drop(db);
        let stats = read(dir.path()).unwrap();
        assert_eq!(type_counts(&stats.indexed_kinds), [1, 2, 0, 0, 1, 1, 3]);
        assert_eq!(type_counts(&stats.indexed_kinds).iter().sum::<u64>(), stats.indexed);
        assert_eq!(percentage(1, 8), "12.5%");
        assert_eq!(percentage(1, 10000), "<0.1%");
        assert_eq!(percentage(0, 0), "0%");
    }

    #[test]
    fn missing_database_is_empty_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let stats = start(dir.path().to_path_buf()).recv().unwrap().unwrap();
        assert!(!stats.present);
        assert_eq!(stats.files, 0);
        assert_eq!(stats.index_bytes, 0);
        assert!(!dir.path().join("index.sqlite").exists());
        assert_eq!(bytes(0), "0 B");
    }

    #[test]
    fn sizes_include_all_store_sidecars_even_without_main_database() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("code.sqlite"), [0_u8; 10]).unwrap();
        std::fs::write(dir.path().join("code.sqlite-wal"), [0_u8; 5]).unwrap();
        std::fs::write(dir.path().join("faces.sqlite"), [0_u8; 7]).unwrap();
        let stats = read(dir.path()).unwrap();
        assert!(!stats.present);
        assert_eq!((stats.index_bytes, stats.code_bytes, stats.faces_bytes), (0, 15, 7));
    }

    #[test]
    fn words_and_numbers_read_naturally() {
        assert_eq!(number(0), "0");
        assert_eq!(number(999), "999");
        assert_eq!(number(28444), "28,444");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(192_204_800), "183.3 MB");
        let kinds = BTreeMap::from([("screenshot".to_string(), 1), ("doc".to_string(), 1200)]);
        assert_eq!(kinds_summary(&kinds), "1 screenshot · 1,200 documents");
        let modalities = BTreeMap::from([("text".to_string(), 10), ("image".to_string(), 2)]);
        assert_eq!(modalities_summary(&modalities), "2 pictures · 10 text");
        assert_eq!(indexed_at(None), "never");
        assert_eq!(indexed_at(Some(0.0)), "never");
        assert!(indexed_at(Some(1_791_000_000.0)).starts_with("20"));
    }
}
