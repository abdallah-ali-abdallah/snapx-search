//! Small local text notes. Search is read-only; creation happens only when its action runs.
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::fd::{AsRawFd, FromRawFd};
use std::ffi::CString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use uuid::Uuid;

const MAX_BYTES: usize = 256 * 1024;
const MAX_SCANNED_ENTRIES: usize = 128;
const MAX_SEARCH_BYTES: usize = 1024 * 1024;
const MAX_SNAPSHOT_ENTRIES: usize = 8192;

pub struct Note {
    pub id: String,
    pub text: String,
}

pub fn directory() -> PathBuf {
    crate::paths::support().join("notes")
}

fn note_path(directory: &Path, id: &str) -> Result<PathBuf> {
    let uuid = Uuid::parse_str(id).context("invalid note identifier")?;
    // Accept only the canonical spelling we generated; the identifier is never a path.
    if uuid.to_string() != id { bail!("invalid note identifier"); }
    Ok(directory.join(format!("{id}.txt")))
}

fn directory_handle(directory: &Path) -> Result<fs::File> {
    Ok(OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC).open(directory)?)
}

fn name(id: &str) -> Result<CString> {
    note_path(Path::new("."), id)?;
    Ok(CString::new(format!("{id}.txt"))?)
}

fn open_at(dir: &fs::File, id: &str) -> Result<fs::File> {
    let name = name(id)?;
    let raw = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK) };
    if raw < 0 { return Err(std::io::Error::last_os_error().into()); }
    let file = unsafe { fs::File::from_raw_fd(raw) };
    if !file.metadata()?.is_file() { bail!("note is not a regular file"); }
    Ok(file)
}

fn read_at(dir: &fs::File, id: &str) -> Result<String> {
    let mut bytes = Vec::new(); open_at(dir, id)?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES { bail!("note is too large"); }
    Ok(String::from_utf8(bytes)?)
}

/// Read only regular notes without following a link at the note or notes directory.
pub fn read(directory: &Path, id: &str) -> Result<String> {
    read_at(&directory_handle(directory)?, id)
}

fn mutation_lock(dir: &fs::File) -> Result<fs::File> {
    let lock_name = c".notes.lock";
    let raw = unsafe { libc::openat(dir.as_raw_fd(), lock_name.as_ptr(), libc::O_CREAT | libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW, 0o600) };
    if raw < 0 { return Err(std::io::Error::last_os_error().into()); }
    let lock = unsafe { fs::File::from_raw_fd(raw) };
    if !lock.metadata()?.is_file() { bail!("invalid note lock"); }
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error().into()); }
    Ok(lock)
}

/// Atomically replace a note only if it still has the content the user edited.
pub fn update(directory: &Path, id: &str, expected: &str, text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_BYTES { bail!("note is empty or too large"); }
    let dir = directory_handle(directory)?;
    let _lock = mutation_lock(&dir)?;
    if read_at(&dir, id)? != expected { bail!("note changed since it was opened; reopen it before saving"); }
    let target = name(id)?;
    let temp = CString::new(format!(".note-{}.tmp", Uuid::new_v4()))?;
    let raw = unsafe { libc::openat(dir.as_raw_fd(), temp.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600) };
    if raw < 0 { return Err(std::io::Error::last_os_error().into()); }
    let mut file = unsafe { fs::File::from_raw_fd(raw) };
    let result = (|| -> Result<()> {
        file.write_all(text.as_bytes())?; file.sync_all()?;
        if unsafe { libc::renameat(dir.as_raw_fd(), temp.as_ptr(), dir.as_raw_fd(), target.as_ptr()) } != 0 { return Err(std::io::Error::last_os_error().into()); }
        Ok(())
    })();
    if result.is_err() { unsafe { libc::unlinkat(dir.as_raw_fd(), temp.as_ptr(), 0); } }
    result
}

/// Delete a note only if its content still matches the reviewed version.
pub fn delete(directory: &Path, id: &str, expected: &str) -> Result<()> {
    let dir = directory_handle(directory)?;
    let _lock = mutation_lock(&dir)?;
    if read_at(&dir, id)? != expected { bail!("note changed since it was opened; reopen it before deleting"); }
    let target = name(id)?;
    if unsafe { libc::unlinkat(dir.as_raw_fd(), target.as_ptr(), 0) } != 0 { return Err(std::io::Error::last_os_error().into()); }
    Ok(())
}

pub fn create(directory: &Path, text: &str) -> Result<PathBuf> {
    if text.trim().is_empty() || text.len() > MAX_BYTES { bail!("note is empty or too large"); }
    fs::create_dir_all(directory)?;
    let id = Uuid::new_v4().to_string();
    let path = note_path(directory, &id)?;
    let dir = directory_handle(directory)?; let filename = name(&id)?;
    let raw = unsafe { libc::openat(dir.as_raw_fd(), filename.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600) };
    if raw < 0 { return Err(std::io::Error::last_os_error().into()); }
    let mut file = unsafe { fs::File::from_raw_fd(raw) };
    if let Err(error) = file.write_all(text.as_bytes()).and_then(|()| file.sync_all()) {
        unsafe { libc::unlinkat(dir.as_raw_fd(), filename.as_ptr(), 0); }
        return Err(error.into());
    }
    Ok(path)
}

/// Resolve only generated IDs and reject links, directories and missing notes.
pub fn open_path(directory: &Path, id: &str) -> Result<PathBuf> {
    let path = note_path(directory, id)?;
    open_at(&directory_handle(directory)?, id)?;
    Ok(path)
}

pub fn search(directory: &Path, query: &str, limit: usize) -> Vec<Note> {
    search_bounded(directory, query, limit, MAX_SCANNED_ENTRIES, MAX_SEARCH_BYTES)
}

/// A bounded, sorted snapshot of note identifiers. Each page does bounded work;
/// the snapshot stays stable while the user requests more results.
pub struct SearchCursor {
    dir: fs::File,
    ids: Vec<String>,
    position: usize,
    query: String,
    truncated: bool,
}
impl SearchCursor {
    pub fn open(directory: &Path, query: &str) -> Result<Option<Self>> {
        Self::open_bounded(directory, query, MAX_SNAPSHOT_ENTRIES)
    }
    fn open_bounded(directory: &Path, query: &str, max_entries: usize) -> Result<Option<Self>> {
        let dir = match directory_handle(directory) {
            Ok(dir) => dir,
            Err(error) if error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut entries = fs::read_dir(directory)?;
        let mut ids = Vec::new();
        for _ in 0..max_entries {
            let Some(entry) = entries.next() else { break };
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("txt") { continue; }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if name(id).is_ok() { ids.push(id.to_string()); }
        }
        let truncated = entries.next().is_some();
        ids.sort_unstable(); ids.dedup();
        Ok(Some(Self { dir, ids, position: 0, query: query.to_lowercase(), truncated }))
    }
    pub fn has_more(&self) -> bool { self.position < self.ids.len() }
    pub fn truncated(&self) -> bool { self.truncated }
    pub fn next_page(&mut self) -> Vec<Note> {
        let mut result = Vec::new(); let mut scanned = 0; let mut remaining = MAX_SEARCH_BYTES;
        while self.position < self.ids.len() && scanned < MAX_SCANNED_ENTRIES && result.len() < 20 {
            let id = &self.ids[self.position];
            let file = match open_at(&self.dir, id) { Ok(file) => file, Err(_) => { self.position += 1; scanned += 1; continue } };
            let size = match file.metadata() { Ok(meta) => meta.len() as usize, Err(_) => { self.position += 1; scanned += 1; continue } };
            if size > MAX_BYTES { self.position += 1; scanned += 1; continue; }
            if size.saturating_add(1) > remaining && scanned > 0 { break; }
            self.position += 1; scanned += 1;
            let limit = remaining.min(MAX_BYTES + 1);
            let mut bytes = Vec::new();
            let read = file.take(limit as u64).read_to_end(&mut bytes); remaining = remaining.saturating_sub(bytes.len());
            if read.is_err() || bytes.len() == limit || bytes.len() > MAX_BYTES { continue; }
            let Ok(text) = String::from_utf8(bytes) else { continue };
            if text.to_lowercase().contains(&self.query) { result.push(Note { id: id.clone(), text }); }
        }
        result
    }
}

fn search_bounded(directory: &Path, query: &str, limit: usize, max_entries: usize, max_bytes: usize) -> Vec<Note> {
    let Ok(dir) = directory_handle(directory) else { return Vec::new() };
    let Ok(entries) = fs::read_dir(directory) else { return Vec::new() };
    let needle = query.to_lowercase();
    let mut notes = Vec::new();
    let mut remaining = max_bytes;
    for entry in entries.take(max_entries).flatten() {
        if remaining == 0 { break; }
        let path = entry.path();
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if path.extension().and_then(|s| s.to_str()) != Some("txt") { continue; }
        let Ok(file) = open_at(&dir, id) else { continue };
        // Count actual bytes read even on failure; a growing file cannot exceed the budget.
        let mut bytes = Vec::new();
        let read_limit = remaining.min(MAX_BYTES + 1);
        let read = file.take(read_limit as u64).read_to_end(&mut bytes);
        remaining -= bytes.len();
        // A full buffer may have been truncated; skip it instead of matching partial text.
        if read.is_err() || bytes.len() == read_limit || bytes.len() > MAX_BYTES { continue; }
        let Ok(text) = String::from_utf8(bytes) else { continue };
        if text.to_lowercase().contains(&needle) { notes.push(Note { id: id.to_string(), text }); }
    }
    notes.sort_by(|a, b| a.text.to_lowercase().cmp(&b.text.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    notes.truncate(limit);
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_and_search_notes_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        assert!(search(&notes, "hello", 5).is_empty());
        assert!(!notes.exists(), "search must not create files");
        let one = create(&notes, "Hello Cairo").unwrap();
        let two = create(&notes, "hello Cairo").unwrap();
        assert_ne!(one, two);
        assert_eq!(search(&notes, "CAIRO", 5).len(), 2);
        let id = one.file_stem().unwrap().to_str().unwrap();
        assert_eq!(open_path(&notes, id).unwrap(), one);
        assert!(open_path(&notes, "../outside").is_err());
        assert!(create(&notes, "  ").is_err());
    }
    #[test]
    fn search_limits_entries_and_total_content() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..3 { create(dir.path(), "matching content").unwrap(); }
        assert_eq!(search_bounded(dir.path(), "matching", 10, 1, 1000).len(), 1);
        assert_eq!(search_bounded(dir.path(), "matching", 10, 10, 20).len(), 1);
        assert!(search_bounded(dir.path(), "matching", 10, 10, 5).is_empty(), "partial content is not matched");
        assert!(search_bounded(dir.path(), "matching", 10, 0, 1000).is_empty());
    }
    #[test]
    fn cursor_pages_beyond_128_in_stable_identifier_order() {
        let dir = tempfile::tempdir().unwrap();
        for n in (0..300u32).rev() {
            let id = format!("{n:08x}-0000-4000-8000-000000000000");
            fs::write(dir.path().join(format!("{id}.txt")), format!("note {n}")).unwrap();
        }
        let mut cursor = SearchCursor::open(dir.path(), "note").unwrap().unwrap();
        let mut ids = Vec::new();
        while cursor.has_more() { let page = cursor.next_page(); assert!(page.len() <= 20); ids.extend(page.into_iter().map(|note| note.id)); }
        assert_eq!(ids.len(), 300); assert!(ids.windows(2).all(|pair| pair[0] < pair[1])); assert!(!cursor.truncated());
        let capped = SearchCursor::open_bounded(dir.path(), "", 17).unwrap().unwrap(); assert!(capped.truncated());
    }
    #[test]
    fn cursor_continues_after_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..8 { create(dir.path(), &"a".repeat(200_000)).unwrap(); }
        let mut cursor = SearchCursor::open(dir.path(), "a").unwrap().unwrap();
        assert_eq!(cursor.next_page().len(), 5); assert!(cursor.has_more());
        assert_eq!(cursor.next_page().len(), 3); assert!(!cursor.has_more());
    }
    #[test]
    fn links_and_non_note_files_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4().to_string();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join(format!("{id}.txt"))).unwrap();
        assert!(open_path(dir.path(), &id).is_err());
        assert!(search(dir.path(), "root", 5).is_empty());
    }
    #[test]
    fn update_and_delete_reject_stale_content_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let path = create(dir.path(), "first").unwrap();
        let id = path.file_stem().unwrap().to_str().unwrap();
        assert_eq!(read(dir.path(), id).unwrap(), "first");
        update(dir.path(), id, "first", "second").unwrap();
        assert!(update(dir.path(), id, "first", "overwrite").is_err());
        assert!(delete(dir.path(), id, "first").is_err());
        assert_eq!(read(dir.path(), id).unwrap(), "second");
        delete(dir.path(), id, "second").unwrap();
        let outside = dir.path().join("outside"); std::fs::write(&outside, "safe").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(read(dir.path(), id).is_err());
        assert!(update(dir.path(), id, "safe", "unsafe").is_err());
        assert!(delete(dir.path(), id, "safe").is_err());
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "safe");
    }
    #[test]
    fn rejects_symlink_notes_directory() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real"); std::fs::create_dir(&real).unwrap();
        let path = create(&real, "note").unwrap(); let id = path.file_stem().unwrap().to_str().unwrap();
        let link = dir.path().join("link"); std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read(&link, id).is_err()); assert!(update(&link, id, "note", "changed").is_err());
        assert!(delete(&link, id, "note").is_err());
    }
}
