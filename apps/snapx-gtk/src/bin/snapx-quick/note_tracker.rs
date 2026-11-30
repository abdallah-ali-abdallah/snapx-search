//! How much of each note source is in the index: notes indexed, notes waiting, and bytes. The index is opened
//! read-only on a worker thread; a Joplin database is never touched here.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub label: String,
    /// Notes whose state is done or partial.
    pub indexed: u64,
    /// Notes queued but not read yet.
    pub remaining: u64,
    /// Notes whose first pass is in but whose longer text is still being read.
    pub unfinished: u64,
    pub failed: u64,
    pub skipped: u64,
    /// Passages (chunks) already searchable, for the readable "how much" line.
    pub chunks: u64,
    pub bytes_indexed: u64,
    pub bytes_remaining: u64,
}

impl Progress {
    pub fn total(&self) -> u64 {
        self.indexed + self.remaining + self.failed + self.skipped
    }
}

/// Run the (fast, read-only) count off the GTK thread.
pub fn start(index_file: PathBuf, sources: Vec<(String, String)>) -> Receiver<Result<Vec<Progress>, String>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read(&index_file, &sources));
    });
    receiver
}

pub fn read(index_file: &Path, sources: &[(String, String)]) -> Result<Vec<Progress>, String> {
    if !index_file.is_file() {
        return Err(crate::localization::text("No index yet — press Index notes now.").into());
    }
    let db = snapx::store::open_read_only_connection(index_file, Duration::from_secs(2))
        .map_err(|error| format!("Cannot read the index: {error}"))?;
    let mut statement = db
        .prepare(
            "SELECT f.state, COUNT(*), COALESCE(SUM(f.size), 0), \
                    COALESCE(SUM((SELECT COUNT(*) FROM segments s WHERE s.file = f.id AND s.kind = 'chunk')), 0) \
             FROM files f WHERE f.kind = 'note' AND f.path >= ?1 AND f.path < ?2 GROUP BY f.state",
        )
        .map_err(|error| crate::localization::format!("Cannot read note progress: {error}", error = error))?;
    let mut progress = Vec::with_capacity(sources.len());
    for (label, root) in sources {
        let (from, to) = range(root);
        let rows = statement
            .query_map([from, to], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        let mut item = Progress { label: label.clone(), ..Default::default() };
        for row in rows {
            let (state, count, bytes, chunks) = row.map_err(|error| error.to_string())?;
            match state.as_str() {
                "done" | "partial" => {
                    item.indexed += count;
                    item.bytes_indexed += bytes;
                    item.chunks += chunks;
                    if state == "partial" {
                        item.unfinished += count;
                    }
                }
                "pending" => {
                    item.remaining += count;
                    item.bytes_remaining += bytes;
                }
                "failed" => item.failed += count,
                _ => item.skipped += count,
            }
        }
        progress.push(item);
    }
    Ok(progress)
}

fn range(root: &str) -> (String, String) {
    let root = root.trim_end_matches('/');
    let prefix = if root.is_empty() { "/".to_string() } else { format!("{root}/") };
    let end = format!("{prefix}\u{10FFFF}");
    (prefix, end)
}

/// The text under the Notes tab. Numbers are from the index, so they never read Joplin's database.
pub fn summary(progress: &[Progress]) -> String {
    if progress.is_empty() {
        return crate::localization::text("No note sources configured.").into();
    }
    progress
        .iter()
        .map(|item| {
            if item.total() == 0 {
                return crate::localization::format!("{}: nothing indexed yet — press Index notes now.", item.label);
            }
            let mut line = crate::localization::format!("{}: {} of {} notes indexed", item.label, item.indexed, item.total());
            if item.remaining > 0 {
                line.push_str(&crate::localization::format!(" · {} waiting", item.remaining));
            }
            if item.unfinished > 0 {
                line.push_str(&crate::localization::format!(" · {} still being read", item.unfinished));
            }
            if item.failed > 0 {
                line.push_str(&crate::localization::format!(" · {} failed", item.failed));
            }
            if item.skipped > 0 {
                line.push_str(&crate::localization::format!(" · {} skipped", item.skipped));
            }
            let mut size = crate::localization::format!("{} indexed", crate::rough_size(item.bytes_indexed));
            if item.bytes_remaining > 0 {
                size.push_str(&crate::localization::format!(" · {} waiting", crate::rough_size(item.bytes_remaining)));
            }
            if item.chunks > 0 {
                let noun = crate::localization::text(if item.chunks == 1 { "passage" } else { "passages" });
                size.push_str(&format!(" · {} {noun}", item.chunks));
            }
            format!("{line}\n{size}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn index(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT, kind TEXT, size INTEGER, state TEXT);
             CREATE TABLE segments(id INTEGER PRIMARY KEY, file INTEGER, kind TEXT);",
        ).unwrap();
        db
    }

    #[test]
    fn counts_each_source_and_ignores_other_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        {
            let db = index(&path);
            db.execute_batch(
                "INSERT INTO files VALUES(1, '/vault/A.md', 'note', 100, 'done');
                 INSERT INTO files VALUES(2, '/vault/B.md', 'note', 50, 'pending');
                 INSERT INTO files VALUES(3, '/vault/photo.png', 'image', 999, 'done');
                 INSERT INTO files VALUES(4, 'joplin://notes/one', 'note', 10, 'done');
                 INSERT INTO files VALUES(5, 'joplin://notes/two', 'note', 20, 'failed');
                 INSERT INTO segments VALUES(1, 1, 'chunk'), (2, 1, 'chunk'), (3, 2, 'name');
                 INSERT INTO files VALUES(6, 'joplin://notes/three', 'note', 30, 'partial');",
            ).unwrap();
        }
        let sources = vec![("Vault".into(), "/vault".into()), ("Joplin".into(), "joplin://notes".into())];
        let progress = read(&path, &sources).unwrap();
        assert_eq!(progress[0].indexed, 1);
        assert_eq!(progress[0].remaining, 1);
        assert_eq!(progress[0].bytes_indexed, 100);
        assert_eq!(progress[0].bytes_remaining, 50);
        assert_eq!(progress[0].chunks, 2);
        assert_eq!(progress[1].indexed, 2);
        assert_eq!(progress[1].failed, 1);
        assert_eq!(progress[1].unfinished, 1);
        assert_eq!(progress[1].bytes_indexed, 40);
        assert_eq!(summary(&progress).lines().next().unwrap(), "Vault: 1 of 2 notes indexed · 1 waiting");
    }

    #[test]
    fn a_missing_index_is_a_message_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(&dir.path().join("missing.sqlite"), &[("Vault".into(), "/v".into())]).is_err());
        assert_eq!(summary(&[]), "No note sources configured.");
    }
}
