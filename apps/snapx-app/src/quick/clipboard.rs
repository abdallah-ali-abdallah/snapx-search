//! The clipboard history: the last texts the user copied, in a small SQLite table, and the poller that feeds it.
//!
//! Copying the same text again moves it back to the top instead of adding a twin, pins outlive the history limit, and
//! search is Unicode-aware (SQLite's `LIKE`/`lower` fold ASCII only, which is no use for Arabic). The system
//! clipboard itself is read through `arboard`, so nothing here runs without a display in tests: dedupe, kinds,
//! trimming, search and pins are plain SQL and string work the tests drive directly.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub use snapx_config::clipboard::ClipboardConfig;

/// One copied text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClipboardEntry {
    pub id: i64,
    pub text: String,
    /// `text`, `url` or `email`.
    pub kind: String,
    pub created: f64,
    pub pinned: bool,
}

/// The clipboard history: `entries(id, text, kind, created, pinned, hash)`, newest first.
pub struct ClipboardStore {
    db: Connection,
    limit: usize,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs_f64()).unwrap_or(0.0)
}

/// The content hash that makes a copy of the same text land on the same row.
fn digest(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn kind_of(text: &str) -> &'static str {
    let trimmed = text.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("www.") {
        "url"
    } else if !trimmed.contains(char::is_whitespace)
        && trimmed.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
        })
    {
        "email"
    } else {
        "text"
    }
}

impl ClipboardStore {
    /// Open (and create when missing) the history at `path`, keeping `limit` unpinned texts.
    pub fn open(path: &Path, limit: usize) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS entries(
                 id INTEGER PRIMARY KEY,
                 text TEXT NOT NULL,
                 kind TEXT NOT NULL DEFAULT 'text',
                 created REAL NOT NULL,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 hash TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS clipboard_images(
                 id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
                 mime TEXT NOT NULL, data BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS clipboard_files(
                 id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
                 uris BLOB NOT NULL);
             CREATE INDEX IF NOT EXISTS entries_order ON entries(pinned DESC, created DESC, id DESC);",
        )?;
        Ok(Self { db, limit })
    }

    /// Enforce configured retention, leaving pinned entries intact.
    pub fn retain(&mut self, limit: usize, max_age_days: Option<u64>) -> Result<()> {
        self.limit = limit;
        let transaction = self.db.transaction()?;
        if let Some(days) = max_age_days {
            let cutoff = now() - (days as f64 * 86_400.0);
            transaction.execute("DELETE FROM entries WHERE pinned = 0 AND created < ?1", params![cutoff])?;
        }
        transaction.execute(
            "DELETE FROM entries WHERE pinned = 0 AND id NOT IN (SELECT id FROM entries WHERE pinned = 0 ORDER BY created DESC, id DESC LIMIT ?1)",
            params![limit.min(i64::MAX as usize) as i64],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Remember a copy. Text under two characters is noise (a stray keystroke, a newline) and is skipped.
    pub fn record(&mut self, text: &str) -> Result<()> {
        if text.trim().chars().count() < 2 {
            return Ok(());
        }
        let hash = digest(text);
        let created = self.next_created()?;
        let transaction = self.db.transaction()?;
        let existing: Option<i64> = transaction
            .query_row("SELECT id FROM entries WHERE hash = ?1", params![hash], |row| row.get(0))
            .optional()?;
        match existing {
            // Copied again: it moves to the top, keeping its pin.
            Some(id) => transaction.execute("UPDATE entries SET created = ?1 WHERE id = ?2", params![created, id])?,
            None => transaction.execute(
                "INSERT INTO entries(text, kind, created, pinned, hash) VALUES (?1, ?2, ?3, 0, ?4)",
                params![text, kind_of(text), created, hash],
            )?,
        };
        // Unpinned history is trimmed to the limit; pins stay whatever it takes.
        transaction.execute(
            "DELETE FROM entries WHERE pinned = 0 AND id NOT IN (\
                 SELECT id FROM entries WHERE pinned = 0 ORDER BY created DESC, id DESC LIMIT ?1)",
            params![self.limit.min(i64::MAX as usize) as i64],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Store a validated image, with a hard cap across pinned and unpinned image blobs.
    pub fn record_image(&mut self, data: &[u8], mime: &str) -> Result<()> {
        let (width, height) = crate::quick::clipboard_images::validate(data, mime)?;
        let hash = format!("image:{:x}", Sha256::digest(data));
        let created = self.next_created()?;
        let transaction = self.db.transaction()?;
        let existing: Option<i64> = transaction.query_row("SELECT id FROM entries WHERE hash = ?1", params![hash], |r| r.get(0)).optional()?;
        if let Some(id) = existing {
            transaction.execute("UPDATE entries SET created = ?1 WHERE id = ?2", params![created, id])?;
        } else {
            let used: i64 = transaction.query_row("SELECT COALESCE(SUM(length(data)), 0) FROM clipboard_images", [], |r| r.get(0))?;
            if used.saturating_add(data.len() as i64) > 32 * 1024 * 1024 { bail!("clipboard image storage limit reached"); }
            let title = format!("Image {width} × {height}");
            transaction.execute("INSERT INTO entries(text, kind, created, pinned, hash) VALUES (?1, 'image', ?2, 0, ?3)", params![title, created, hash])?;
            let id = transaction.last_insert_rowid();
            transaction.execute("INSERT INTO clipboard_images(id, mime, data) VALUES (?1, ?2, ?3)", params![id, mime, data])?;
        }
        transaction.execute("DELETE FROM entries WHERE pinned = 0 AND id NOT IN (SELECT id FROM entries WHERE pinned = 0 ORDER BY created DESC, id DESC LIMIT ?1)", params![self.limit.min(i64::MAX as usize) as i64])?;
        transaction.commit()?;
        Ok(())
    }

    /// Read an image without creating or modifying the history database.
    pub fn read_image(path: &Path, id: i64) -> Result<(String, Vec<u8>)> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        Ok(db.query_row("SELECT mime, data FROM clipboard_images WHERE id = ?1 AND length(data) <= 4194304", params![id], |row| Ok((row.get(0)?, row.get(1)?)))?)
    }

    pub fn image(&self, id: i64) -> Result<(String, Vec<u8>)> {
        Ok(self.db.query_row("SELECT mime, data FROM clipboard_images WHERE id = ?1 AND length(data) <= 4194304", params![id], |row| Ok((row.get(0)?, row.get(1)?)))?)
    }

    /// Store a validated local file list without accessing referenced files.
    pub fn record_files(&mut self, data: &[u8]) -> Result<()> {
        let files = crate::quick::clipboard_files::normalize(data)?;
        let normalized = crate::quick::clipboard_files::encode(&files);
        if normalized.len() > crate::quick::clipboard_files::MAX_FILE_LIST_BYTES { bail!("file list too large"); }
        let hash = format!("files:{:x}", Sha256::digest(&normalized));
        let created = self.next_created()?;
        let transaction = self.db.transaction()?;
        let existing: Option<i64> = transaction.query_row("SELECT id FROM entries WHERE hash = ?1", params![hash], |r| r.get(0)).optional()?;
        if let Some(id) = existing {
            transaction.execute("UPDATE entries SET created = ?1 WHERE id = ?2", params![created, id])?;
        } else {
            let used: i64 = transaction.query_row("SELECT COALESCE(SUM(length(uris)), 0) FROM clipboard_files", [], |r| r.get(0))?;
            if used.saturating_add(normalized.len() as i64) > 8 * 1024 * 1024 { bail!("clipboard file list storage limit reached"); }
            let title = format!("{} file{}", files.len(), if files.len() == 1 { "" } else { "s" });
            transaction.execute("INSERT INTO entries(text, kind, created, pinned, hash) VALUES (?1, 'files', ?2, 0, ?3)", params![title, created, hash])?;
            transaction.execute("INSERT INTO clipboard_files(id, uris) VALUES (?1, ?2)", params![transaction.last_insert_rowid(), normalized])?;
        }
        transaction.execute("DELETE FROM entries WHERE pinned = 0 AND id NOT IN (SELECT id FROM entries WHERE pinned = 0 ORDER BY created DESC, id DESC LIMIT ?1)", params![self.limit.min(i64::MAX as usize) as i64])?;
        transaction.commit()?;
        Ok(())
    }

    /// Fetch a bounded file list without writing to the database.
    pub fn read_files(path: &Path, id: i64) -> Result<Vec<String>> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let data: Vec<u8> = db.query_row("SELECT uris FROM clipboard_files WHERE id = ?1 AND length(uris) <= 65536", params![id], |row| row.get(0))?;
        crate::quick::clipboard_files::normalize(&data)
    }

    pub fn files(&self, id: i64) -> Result<Vec<String>> {
        let data: Vec<u8> = self.db.query_row("SELECT uris FROM clipboard_files WHERE id = ?1 AND length(uris) <= 65536", params![id], |row| row.get(0))?;
        crate::quick::clipboard_files::normalize(&data)
    }

    /// A copy's timestamp, strictly newer than the last one, so a fast clipboard cannot tie the order.
    fn next_created(&self) -> Result<f64> {
        let latest: Option<f64> = self.db.query_row("SELECT MAX(created) FROM entries", [], |row| row.get(0))?;
        Ok(now().max(latest.unwrap_or(0.0) + 0.001))
    }

    /// Every entry, pins first and then newest.
    fn all(&self) -> Result<Vec<ClipboardEntry>> {
        let mut statement = self.db.prepare(
            "SELECT id, text, kind, created, pinned FROM entries ORDER BY pinned DESC, created DESC, id DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ClipboardEntry {
                id: row.get(0)?,
                text: row.get(1)?,
                kind: row.get(2)?,
                created: row.get(3)?,
                pinned: row.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn entries(&self, limit: usize) -> Result<Vec<ClipboardEntry>> {
        Ok(self.all()?.into_iter().take(limit).collect())
    }

    /// Newest entries regardless of pin state.
    pub fn recent(&self, limit: usize) -> Result<Vec<ClipboardEntry>> {
        let mut entries = self.all()?;
        entries.sort_by(|a, b| b.created.total_cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
        entries.truncate(limit);
        Ok(entries)
    }

    /// Entries containing every query word, case-insensitively, phrase matches first.
    pub fn search(&self, text: &str, limit: usize) -> Result<Vec<ClipboardEntry>> {
        let needle = text.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let words: Vec<&str> = needle.split_whitespace().collect();
        let mut scored: Vec<(bool, ClipboardEntry)> = Vec::new();
        for entry in self.all()? {
            let haystack = entry.text.to_lowercase();
            if words.iter().all(|word| haystack.contains(word)) {
                // `false` sorts first: an entry with the whole phrase beats one with only the words.
                scored.push((!haystack.contains(&needle), entry));
            }
        }
        scored.sort_by_key(|(apart, _)| *apart);
        Ok(scored.into_iter().take(limit).map(|(_, entry)| entry).collect())
    }

    /// Delete only the exact selected entry; stale selections cannot delete a replacement row.
    pub fn delete(&self, id: i64, text: &str) -> Result<()> {
        let changed = self.db.execute("DELETE FROM entries WHERE id = ?1 AND text = ?2", params![id, text])?;
        if changed == 0 { bail!("clipboard entry no longer exists"); }
        Ok(())
    }

    /// Clear unpinned history; pinned entries are always preserved.
    pub fn clear_unpinned(&self) -> Result<usize> {
        Ok(self.db.execute("DELETE FROM entries WHERE pinned = 0", [])?)
    }

    /// Clear every entry, including pins. Image and file-list blobs follow their entries.
    pub fn clear_all(&self) -> Result<usize> {
        Ok(self.db.execute("DELETE FROM entries", [])?)
    }

    /// How many text, image and file-list entries the history holds.
    pub fn count(&self) -> Result<usize> {
        let count: i64 = self.db.query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Keep an entry across trimming, or let it go again.
    pub fn pin(&self, id: i64, pinned: bool) -> Result<()> {
        let changed =
            self.db.execute("UPDATE entries SET pinned = ?1 WHERE id = ?2", params![i64::from(pinned), id])?;
        if changed == 0 {
            bail!("no clipboard entry {id}");
        }
        Ok(())
    }
}

/// Records the system clipboard into a store. No thread of its own: the caller schedules `poll`.
///
/// Report unsupported platforms without treating an unprobed Linux session as available.
pub fn capture_supported() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        #[cfg(feature = "desktop")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return crate::quick::clipboard_watch::wayland_unavailable().then_some(false);
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(false)
    }
}

/// The X/Wayland clipboard is Linux-only; Phase 3 adds the macOS NSPasteboard adapter.
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub struct ClipboardMonitor {
    store: ClipboardStore,
    clipboard: Option<arboard::Clipboard>,
    last: Option<String>,
}

#[cfg(all(feature = "desktop", target_os = "linux"))]
impl ClipboardMonitor {
    pub fn new(store: ClipboardStore) -> Self {
        Self { store, clipboard: None, last: None }
    }

    pub fn store(&self) -> &ClipboardStore {
        &self.store
    }

    /// Read the clipboard; when it holds text the last poll did not, record it and return it.
    ///
    /// A session without a display has no clipboard: that is `Ok(None)`, not an error, and the next poll tries again.
    pub fn poll(&mut self) -> Result<Option<String>> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(_) => return Ok(None),
            }
        }
        let text = {
            let Some(clipboard) = self.clipboard.as_mut() else { return Ok(None) };
            match clipboard.get_text() {
                Ok(text) => text,
                Err(_) => return Ok(None),
            }
        };
        let Some(fresh) = unseen(&self.last, text) else { return Ok(None) };
        self.store.record(&fresh)?;
        self.last = Some(fresh.clone());
        Ok(Some(fresh))
    }
}

/// The clipboard text worth recording: long enough to mean something, and not what the last poll already returned.
#[cfg(any(test, all(feature = "desktop", target_os = "linux")))]
fn unseen(last: &Option<String>, text: String) -> Option<String> {
    if text.trim().chars().count() < 2 || last.as_deref() == Some(text.as_str()) {
        return None;
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(limit: usize) -> (tempfile::TempDir, ClipboardStore) {
        let directory = tempfile::tempdir().unwrap();
        let store = ClipboardStore::open(&directory.path().join("clipboard.sqlite"), limit).unwrap();
        (directory, store)
    }

    #[test]
    fn retention_trims_old_entries_and_preserves_pins() {
        let (_directory, mut store) = store(10);
        store.record("old pin").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();
        store.record("old unpinned").unwrap();
        store.db.execute("UPDATE entries SET created = 1", []).unwrap();
        store.record("recent").unwrap();
        store.retain(1, Some(1)).unwrap();
        let entries = store.entries(10).unwrap();
        assert_eq!(entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["old pin", "recent"]);
        store.retain(0, None).unwrap();
        assert_eq!(store.entries(10).unwrap().len(), 1);
    }

    #[test]
    fn text_exclusions_match_literals_without_logging_or_transforming() {
        let mut config = ClipboardConfig::default();
        assert!(config.allows_text("Private: token"));
        config.exclude_text = vec!["Private:".into(), "".into(), "سري".into()];
        assert!(!config.allows_text("Private: token"));
        assert!(!config.allows_text("هذا سري للغاية"));
        assert!(config.allows_text("private: token"), "matching is case-sensitive");
        assert!(config.allows_text("ordinary text"), "empty patterns do not match everything");
    }

    #[test]
    fn capture_pause_and_resume_preserve_settings_and_reject_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clipboard.json");
        ClipboardConfig::set_enabled(&path, false).unwrap();
        assert!(!ClipboardConfig::load_checked(&path).unwrap().enabled);
        std::fs::write(&path, r#"{"enabled":false,"capture_images":true,"exclude_text":["secret"],"max_entries":42}"#).unwrap();
        ClipboardConfig::set_enabled(&path, true).unwrap();
        let result = ClipboardConfig::load_checked(&path).unwrap();
        assert!(result.enabled && result.capture_images);
        assert_eq!(result.exclude_text, ["secret"]);
        assert_eq!(result.max_entries, 42);
        for invalid in ["{bad", r#"{"enabled":"yes"}"#, r#"{"future":true}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert!(ClipboardConfig::set_enabled(&path, true).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn configuration_defaults_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clipboard.json");
        assert!(ClipboardConfig::load(&path).enabled);
        assert!(!ClipboardConfig::load(&path).capture_images);
        assert!(!ClipboardConfig::load(&path).capture_files);
        std::fs::write(&path, r#"{"enabled":false,"max_entries":12,"max_age_days":7}"#).unwrap();
        let config = ClipboardConfig::load(&path);
        assert!(!config.enabled);
        assert_eq!(config.max_entries, 12);
        assert_eq!(config.max_age_days, Some(7));
        std::fs::write(&path, "{bad json").unwrap();
        assert!(!ClipboardConfig::load(&path).enabled);
    }

    #[test]
    fn records_entries_newest_first() {
        let (_directory, mut store) = store(10);
        store.record("hello world").unwrap();
        store.record("second entry").unwrap();
        let entries = store.entries(10).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "second entry");
        assert_eq!(entries[0].kind, "text");
        assert!(entries[0].created > entries[1].created);
    }

    #[test]
    fn ignores_text_under_two_characters() {
        let (_directory, mut store) = store(10);
        store.record("").unwrap();
        store.record(" a ").unwrap();
        store.record("\n").unwrap();
        assert!(store.entries(10).unwrap().is_empty());
    }

    #[test]
    fn copying_again_moves_the_entry_to_the_top() {
        let (_directory, mut store) = store(10);
        store.record("first").unwrap();
        store.record("second").unwrap();
        let before = store.entries(10).unwrap()[0].id;

        store.record("first").unwrap();
        let entries = store.entries(10).unwrap();
        assert_eq!(entries.len(), 2, "no twin is added");
        assert_eq!(entries[0].text, "first");
        assert_eq!(entries[0].id, store.search("first", 1).unwrap()[0].id);
        assert!(entries[1].id == before);
    }

    #[test]
    fn trims_unpinned_history_to_the_limit() {
        let (_directory, mut store) = store(3);
        for index in 0..5 {
            store.record(&format!("entry {index}")).unwrap();
        }
        let entries = store.entries(10).unwrap();
        let texts: Vec<&str> = entries.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(texts, ["entry 4", "entry 3", "entry 2"]);
    }

    #[test]
    fn a_pin_survives_trimming() {
        let (_directory, mut store) = store(2);
        store.record("keep me").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();

        store.record("one").unwrap();
        store.record("two").unwrap();
        store.record("three").unwrap();

        let entries = store.entries(10).unwrap();
        assert!(entries[0].pinned, "pins sort first");
        assert_eq!(entries[0].text, "keep me");
        assert_eq!(entries.iter().filter(|entry| !entry.pinned).count(), 2);

        // Releasing the pin hands it back to the history's rule.
        store.pin(id, false).unwrap();
        assert_eq!(store.entries(10).unwrap().iter().filter(|entry| !entry.pinned).count(), 3);
        assert!(store.pin(9_999, true).is_err());
    }

    #[test]
    fn file_lists_follow_pins_and_deletion_without_opening_files() {
        let (_dir, mut store) = store(1);
        let uris = b"file:///no/such/path\r\nfile:///tmp/a%20b\r\n";
        store.record_files(uris).unwrap();
        let entry = store.entries(1).unwrap().remove(0);
        assert_eq!(entry.kind, "files");
        assert_eq!(store.files(entry.id).unwrap().len(), 2);
        let path = _dir.path().join("clipboard.sqlite");
        let files = ClipboardStore::read_files(&path, entry.id).unwrap();
        assert_eq!(crate::quick::clipboard_files::normalize(&crate::quick::clipboard_files::encode(&files)).unwrap(), files);
        store.pin(entry.id, true).unwrap();
        store.record("ordinary text").unwrap();
        store.clear_unpinned().unwrap();
        assert_eq!(store.files(entry.id).unwrap().len(), 2);
        store.delete(entry.id, &entry.text).unwrap();
        assert!(store.files(entry.id).is_err());
        assert!(store.record_files(b"file://example.com/remote").is_err());
    }

    #[test]
    fn image_blobs_follow_pin_delete_clear_and_retention() {
        use image::ImageEncoder;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clipboard.sqlite");
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes).write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8).unwrap();
        let mut store = ClipboardStore::open(&path, 1).unwrap();
        store.record_image(&bytes, "image/png").unwrap();
        let entry = store.entries(1).unwrap().remove(0);
        assert_eq!(entry.kind, "image");
        store.pin(entry.id, true).unwrap();
        store.record("new text").unwrap();
        assert_eq!(store.clear_unpinned().unwrap(), 1);
        assert_eq!(store.image(entry.id).unwrap().1, bytes);
        assert_eq!(ClipboardStore::read_image(&path, entry.id).unwrap().1, bytes);
        store.delete(entry.id, &entry.text).unwrap();
        assert!(store.image(entry.id).is_err());
        assert!(ClipboardStore::read_image(&path, entry.id).is_err());
        store.record_image(&bytes, "image/png").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.record("replacement").unwrap();
        assert!(store.image(id).is_err(), "retention removes the blob too");
    }

    #[test]
    fn deletion_checks_the_selected_content_and_clear_preserves_pins() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clipboard.sqlite");
        let mut store = ClipboardStore::open(&path, 10).unwrap();
        store.record("pinned item").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();
        store.record("remove item").unwrap();
        let other = store.entries(10).unwrap().into_iter().find(|entry| !entry.pinned).unwrap();
        assert!(store.delete(other.id, "stale text").is_err());
        assert_eq!(store.clear_unpinned().unwrap(), 1);
        drop(store);
        let store = ClipboardStore::open(&path, 10).unwrap();
        assert_eq!(store.entries(10).unwrap()[0].text, "pinned item");
        store.delete(id, "pinned item").unwrap();
        assert!(store.entries(10).unwrap().is_empty());
        assert!(store.delete(id, "pinned item").is_err());
    }

    #[test]
    fn clearing_everything_removes_pins_and_reports_the_count() {
        let (_directory, mut store) = store(10);
        store.record("pinned item").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();
        store.record("ordinary item").unwrap();
        assert_eq!(store.count().unwrap(), 2);
        assert_eq!(store.clear_all().unwrap(), 2);
        assert_eq!(store.count().unwrap(), 0);
        assert!(store.entries(10).unwrap().is_empty());
    }

    #[test]
    fn pin_state_persists_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clipboard.sqlite");
        let mut store = ClipboardStore::open(&path, 1).unwrap();
        store.record("keep this").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();
        drop(store);
        let mut store = ClipboardStore::open(&path, 1).unwrap();
        assert!(store.entries(1).unwrap()[0].pinned);
        store.record("new item").unwrap();
        assert_eq!(store.entries(10).unwrap().len(), 2);
        store.pin(id, false).unwrap();
        store.record("another item").unwrap();
        assert!(store.entries(10).unwrap().iter().all(|entry| entry.id != id));
    }

    #[test]
    fn recent_orders_by_time_even_when_older_entry_is_pinned() {
        let (_dir, mut store) = store(10);
        store.record("older pinned").unwrap();
        let id = store.entries(1).unwrap()[0].id;
        store.pin(id, true).unwrap();
        store.record("newer entry").unwrap();
        assert_eq!(store.entries(1).unwrap()[0].text, "older pinned");
        assert_eq!(store.recent(1).unwrap()[0].text, "newer entry");
    }

    #[test]
    fn search_finds_words_case_insensitively() {
        let (_directory, mut store) = store(10);
        store.record("https://example.com/page").unwrap();
        store.record("write to me@example.com").unwrap();
        store.record("some notes about Cairo").unwrap();

        assert_eq!(store.search("example", 10).unwrap().len(), 2);
        assert_eq!(store.search("CAIRO", 10).unwrap()[0].text, "some notes about Cairo");
        assert!(store.search("nothing here", 10).unwrap().is_empty());
        assert!(store.search("   ", 10).unwrap().is_empty());
        assert_eq!(store.search("example", 1).unwrap().len(), 1);
    }

    #[test]
    fn labels_urls_and_emails() {
        let (_directory, mut store) = store(10);
        store.record("https://example.com/page").unwrap();
        store.record("someone@example.com").unwrap();
        store.record("just some words").unwrap();
        let entries = store.entries(10).unwrap();
        assert_eq!(entries[0].kind, "text");
        assert_eq!(entries[1].kind, "email");
        assert_eq!(entries[2].kind, "url");
    }

    #[test]
    fn only_new_clipboard_text_is_returned() {
        assert_eq!(unseen(&None, "hello".to_string()), Some("hello".to_string()));
        assert_eq!(unseen(&Some("hello".to_string()), "hello".to_string()), None);
        assert_eq!(unseen(&None, " a ".to_string()), None);
    }
}