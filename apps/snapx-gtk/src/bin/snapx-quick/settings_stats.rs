//! Read-only folder statistics for settings. The worker never opens a database for writing.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootSummary {
    pub path: PathBuf,
    pub missing: bool,
    pub files: u64,
    pub indexed: u64,
    pub pending: u64,
    pub failed: u64,
    pub skipped: u64,
    pub unfinished: u64,
    pub kinds: BTreeMap<String, u64>,
}

/// Runs all SQLite and filesystem work on a worker thread. Missing databases and
/// malformed schemas are reported to the caller rather than created or migrated.
pub fn start(index_file: PathBuf, roots: Vec<PathBuf>) -> Receiver<Result<Vec<RootSummary>, String>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || { let _ = sender.send(read(&index_file, &roots).map_err(|e| e.to_string())); });
    receiver
}

fn read(index_file: &Path, roots: &[PathBuf]) -> rusqlite::Result<Vec<RootSummary>> {
    let db = snapx::store::open_read_only_connection(index_file, Duration::from_secs(2))?;
    let mut summaries = Vec::with_capacity(roots.len());
    for root in roots {
        // Use the configured spelling, not canonicalize: the index stores lexical paths,
        // including symlink paths. A trailing slash makes the comparison component-safe.
        let root_text = root.to_str().ok_or_else(|| rusqlite::Error::InvalidPath(root.clone()))?;
        let mut summary = RootSummary { path: root.clone(), missing: !root.is_dir(), ..Default::default() };
        for (kind, state, count) in snapx::store::folder_counts(&db, root_text)? {
            summary.files += count;
            *summary.kinds.entry(kind).or_default() += count;
            match state.as_str() {
                "done" => summary.indexed += count,
                "partial" => { summary.indexed += count; summary.unfinished += count; },
                "pending" => summary.pending += count,
                "failed" => summary.failed += count,
                _ => summary.skipped += count,
            }
        }
        summaries.push(summary);
    }
    Ok(summaries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    #[test]
    fn counts_states_and_boundaries_without_writes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.sqlite");
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT UNIQUE, kind TEXT, state TEXT); INSERT INTO files VALUES('/a','doc','done'),('/a/two','doc','partial'),('/a/three','code','pending'),('/a/four','doc','failed'),('/a/\u{10ffff}five','doc','skipped'),('/ab/no','doc','done'),('/a/nested/one','doc','done');").unwrap();
        drop(db);
        let summaries = read(&file, &[PathBuf::from("/a/"), PathBuf::from("/ab"), PathBuf::from("/a/nested"), PathBuf::from("/")]).unwrap();
        assert_eq!((summaries[0].files, summaries[0].indexed, summaries[0].unfinished, summaries[0].pending, summaries[0].failed, summaries[0].skipped), (6, 3, 1, 1, 1, 1));
        assert_eq!(summaries[1].files, 1);
        assert_eq!(summaries[2].files, 1);
        assert_eq!(summaries[3].files, 7);
        let missing = dir.path().join("missing.sqlite");
        assert!(read(&missing, &[PathBuf::from("/")]).is_err());
        assert!(!missing.exists());
    }
    #[test]
    fn worker_keeps_symlink_spelling() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real"); std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link"); symlink(&real, &link).unwrap();
        let file = dir.path().join("index.sqlite"); let db = Connection::open(&file).unwrap();
        db.execute("CREATE TABLE files(path TEXT, kind TEXT, state TEXT)", []).unwrap();
        db.execute("INSERT INTO files VALUES(?1,'doc','done')", [link.join("file").to_string_lossy().as_ref()]).unwrap(); drop(db);
        let result = start(file, vec![link.clone()]).recv().unwrap().unwrap();
        assert_eq!(result[0].path, link); assert!(!result[0].missing); assert_eq!(result[0].indexed, 1);
    }
}
