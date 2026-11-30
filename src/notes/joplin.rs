//! Joplin's own SQLite database, read in place and never written.
//!
//! Joplin does not keep one file per note. A note is a row (`notes`), its notebook is a path in `folders`, its tags are
//! in `tags`/`note_tags`, and attachments are `resources` (with the text Joplin's OCR already read, when it has any).
//! Notes take no disk cache here: the index points at `joplin://notes/<id>`, and the body is read again when a change
//! needs embedding.
//!
//! The schema is Joplin's, not ours: every query checks the columns it needs first, and a database that cannot be read
//! or understood leaves the notes already indexed untouched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::crawler::Candidate;
use crate::model::{FileKind, IndexOptions};
use crate::notes::markdown::{self, Parsed};

/// The virtual folder Joplin notes live in, beside the real folders in the index.
pub use snapx_config::note_settings::ROOT;
/// A device number that cannot collide with a real one, so a note is never mistaken for a moved file.
const DEVICE: u64 = 0x4a4f_504c_494e; // "JOPLIN"

pub fn is_note_path(path: &str) -> bool {
    path.starts_with(ROOT) && path.as_bytes().get(ROOT.len()) == Some(&b'/')
}

pub fn note_id(path: &str) -> Option<&str> {
    path.strip_prefix(ROOT)?.strip_prefix('/').filter(|id| !id.is_empty())
}

pub fn path_for(id: &str) -> String {
    format!("{ROOT}/{id}")
}

pub use snapx_config::note_settings::detect_database;

/// A note as reconciliation needs it: its stable path, change time and the words that name it.
#[derive(Clone, Debug)]
pub struct Meta {
    pub title: String,
    pub notebook: String,
    pub tags: String,
    pub note_id: String,
}

impl Meta {
    /// What keyword search should find the note by when someone types its title, notebook or tag.
    pub fn name_body(&self) -> String {
        let mut out = String::new();
        for part in [&self.notebook, &self.tags] {
            if !part.trim().is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(part);
            }
        }
        out
    }
}

pub use snapx_config::note_settings::database_file;

pub fn open(database: &Path) -> Result<Connection> {
    let database = database_file(database);
    if !database.is_file() {
        bail!("Joplin database not found: {}", database.display());
    }
    let db = Connection::open_with_flags(
        &database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("cannot open Joplin database {}", database.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA query_only = ON;")?;
    Ok(db)
}

fn columns(db: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut statement = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

fn require(columns: &HashSet<String>, table: &str, names: &[&str]) -> Result<()> {
    for name in names {
        if !columns.contains(*name) {
            bail!("Joplin database schema is not supported: {table}.{name} is missing");
        }
    }
    Ok(())
}

/// Every live note, for `Indexer::sync`: its path, size, update time and naming words. A deleted, encrypted or locked
/// note is left out. If the database cannot be understood, the caller keeps the notes it already has.
pub fn candidates(database: &Path, _options: &IndexOptions) -> Result<Vec<(Candidate, Meta)>> {
    let db = open(database)?;
    let note_columns = columns(&db, "notes")?;
    require(
        &note_columns,
        "notes",
        &["id", "title", "parent_id", "body", "updated_time", "deleted_time", "encryption_applied", "markup_language"],
    )?;
    let locked = note_columns.contains("is_locked");
    let conflict = note_columns.contains("is_conflict");

    let folder_columns = columns(&db, "folders").ok();
    let deleted_folders = folder_columns.as_ref().is_some_and(|columns| columns.contains("deleted_time"));
    let mut folders: HashMap<String, (String, String)> = HashMap::new();
    if let Some(columns) = folder_columns {
        if columns.contains("id") && columns.contains("title") && columns.contains("parent_id") {
            let deleted = if deleted_folders { " AND deleted_time = 0" } else { "" };
            let mut statement = db.prepare(&format!("SELECT id, title, parent_id FROM folders WHERE 1{deleted}"))?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, (row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
            })?;
            for row in rows {
                let (id, value) = row?;
                folders.insert(id, value);
            }
        }
    }

    let mut tags: HashMap<String, Vec<String>> = HashMap::new();
    if let (Ok(note_tag_columns), Ok(tag_columns)) = (columns(&db, "note_tags"), columns(&db, "tags")) {
        if note_tag_columns.contains("note_id")
            && note_tag_columns.contains("tag_id")
            && tag_columns.contains("id")
            && tag_columns.contains("title")
        {
            let mut statement = db.prepare(
                "SELECT nt.note_id, t.title FROM note_tags nt JOIN tags t ON t.id = nt.tag_id ORDER BY t.title",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
            for row in rows {
                let (note, tag) = row?;
                if !tag.trim().is_empty() {
                    tags.entry(note).or_default().push(tag);
                }
            }
        }
    }

    let mut sql = String::from(
        "SELECT id, title, parent_id, updated_time, length(body), substr(body, 1, 240), markup_language",
    );
    sql.push_str(if conflict { ", is_conflict" } else { ", 0" });
    sql.push_str(" FROM notes WHERE deleted_time = 0 AND encryption_applied = 0");
    if locked {
        sql.push_str(" AND COALESCE(is_locked, 0) = 0");
    }
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, title, parent, updated, size, preview, _markup, is_conflict) = row?;
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue; // a malformed row must not invent a path outside joplin://notes
        }
        let title = naming_title(&title, &preview, is_conflict != 0);
        let notebook = notebook_path(&parent, &folders);
        let tags = tags.get(&id).map(|tags| tags.join(" ")).unwrap_or_default();
        let meta = Meta { title, notebook, tags, note_id: id.clone() };
        out.push((
            Candidate {
                path: path_for(&id),
                kind: FileKind::Note,
                size,
                mtime: updated as f64 / 1000.0,
                inode: stable_inode(&id),
                device: DEVICE,
            },
            meta,
        ));
    }
    out.sort_by(|left, right| left.0.path.cmp(&right.0.path));
    Ok(out)
}

/// What a note is called: its title, or its first words when Joplin has none, or an honest placeholder.
fn naming_title(title: &str, preview: &str, conflict: bool) -> String {
    let mut name = title.trim().to_string();
    if name.is_empty() {
        name = preview
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.chars().take(80).collect())
            .unwrap_or_default();
    }
    if name.is_empty() {
        name = "(untitled note)".into();
    }
    if conflict {
        name = format!("{name} (conflict)");
    }
    name
}

fn notebook_path(id: &str, folders: &HashMap<String, (String, String)>) -> String {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    let mut current = id.to_string();
    while !current.is_empty() && seen.insert(current.clone()) && parts.len() < 32 {
        let Some((title, parent)) = folders.get(&current) else { break };
        if !title.trim().is_empty() {
            parts.push(title.trim().to_string());
        }
        current = parent.clone();
    }
    parts.reverse();
    parts.join(" / ")
}

fn stable_inode(id: &str) -> u64 {
    // FNV-1a, so the same note keeps its identity between syncs without reading the database for a row id.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The note's text, the way the model should read it. `joplin_ocr` adds the text Joplin already read from the
/// attachments the note links to; the blobs themselves are never copied.
pub fn read(database: &Path, id: &str, options: &IndexOptions) -> Result<Parsed> {
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("invalid Joplin note identifier");
    }
    let db = open(database)?;
    let note_columns = columns(&db, "notes")?;
    require(&note_columns, "notes", &["id", "title", "body", "markup_language", "deleted_time"])?;
    let locked = note_columns.contains("is_locked");
    let mut sql = String::from("SELECT title, body, markup_language, parent_id FROM notes WHERE id = ?1 AND deleted_time = 0");
    if locked {
        sql.push_str(" AND COALESCE(is_locked, 0) = 0");
    }
    let (title, body, markup, parent): (String, String, i64, String) = db
        .query_row(&sql, [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .optional()?
        .ok_or_else(|| anyhow!("Joplin note is gone or encrypted"))?;
    // `:/<resource id>` is how Joplin writes an attachment link. Its title reads better than its id, and the raw body
    // is still needed to find the OCR text it points at.
    let display = resolve_resource_links(&db, &body);
    let mut parsed = markdown::parse(&display, &title, markup == 2);
    parsed.images = resource_images(database, &db, &body);
    if let Some(root) = database_file(database).parent() {
        let resources = root.join("resources");
        parsed.images.retain(|path| crate::embedded::allowed_local(path, &resources, options));
    }
    parsed.inline_images = crate::embedded::inline_images(&body);
    // Joplin's title is the note's own name; a heading in the body must not rename it (`benchmarks vLLM` was being
    // indexed as the body's `Install vllm in VAST.ai`).
    if !title.trim().is_empty() {
        parsed.title = title.trim().to_string();
    }
    parsed.notebook = notebook_for(&db, &parent);
    if options.joplin_ocr {
        attachment_text(&db, &body, &mut parsed);
    }
    Ok(parsed)
}

/// Resolve local, unencrypted image resources using Joplin's resource metadata.
fn resource_images(database: &Path, db: &Connection, body: &str) -> Vec<PathBuf> {
    static LINK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r":/([0-9a-fA-F]{32})").unwrap());
    let Ok(cols) = columns(db, "resources") else { return Vec::new() };
    if !["id", "mime", "file_extension", "encryption_applied"].iter().all(|c| cols.contains(*c)) { return Vec::new(); }
    let Ok(mut statement) = db.prepare("SELECT mime, file_extension FROM resources WHERE id=?1 AND COALESCE(encryption_applied,0)=0") else { return Vec::new() };
    let database = database_file(database);
    let Some(root) = database.parent() else { return Vec::new() };
    let resource_root = root.join("resources");
    let Ok(canonical_root) = resource_root.canonicalize() else { return Vec::new() };
    let mut found = Vec::new();
    for cap in LINK.captures_iter(body).take(1000) {
        let id = &cap[1];
        let Ok((mime, extension)) = statement.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else { continue };
        if !mime.to_ascii_lowercase().starts_with("image/") || extension.is_empty() || !extension.bytes().all(|b| b.is_ascii_alphanumeric()) { continue; }
        let name = format!("{id}.{extension}");
        if !crate::embedded::image_extension(&name) { continue; }
        let Ok(path) = resource_root.join(name).canonicalize() else { continue };
        if path.starts_with(&canonical_root) && path.is_file() && !found.contains(&path) { found.push(path); }
    }
    found
}

/// Replace `:/<resource id>` links with the resource's title, so the note reads as words and the id is not indexed.
fn resolve_resource_links(db: &Connection, body: &str) -> String {
    static LINK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r":/([0-9a-fA-F]{32})").unwrap());
    let Ok(mut statement) = db.prepare("SELECT title FROM resources WHERE id = ?1") else { return body.to_string() };
    LINK.replace_all(body, |captures: &regex::Captures| {
        let Some(id) = captures.get(1) else { return String::new() };
        statement
            .query_row([id.as_str()], |row| row.get::<_, String>(0))
            .ok()
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "attachment".into())
    }).into_owned()
}

/// The notebook path for a note's `parent_id`, empty when the folders table is unreadable.
fn notebook_for(db: &Connection, parent: &str) -> String {
    let Ok(folder_columns) = columns(db, "folders") else { return String::new() };
    if !(folder_columns.contains("id") && folder_columns.contains("title") && folder_columns.contains("parent_id")) {
        return String::new();
    }
    let deleted = if folder_columns.contains("deleted_time") { " WHERE deleted_time = 0" } else { "" };
    let Ok(mut statement) = db.prepare(&format!("SELECT id, title, parent_id FROM folders{deleted}")) else {
        return String::new();
    };
    let Ok(rows) = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, (row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
    }) else {
        return String::new();
    };
    let mut folders = HashMap::new();
    for row in rows.flatten() {
        folders.insert(row.0, row.1);
    }
    notebook_path(parent, &folders)
}

fn attachment_text(db: &Connection, body: &str, parsed: &mut Parsed) {
    static LINK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r":/([0-9a-fA-F]{32})").unwrap());
    let mut ids: Vec<&str> = LINK.captures_iter(body).filter_map(|captures| captures.get(1)).map(|m| m.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.truncate(8);
    let Ok(mut statement) = db.prepare(
        "SELECT title, ocr_text FROM resources WHERE id = ?1 AND COALESCE(encryption_applied, 0) = 0",
    ) else {
        return;
    };
    for id in ids {
        let Ok((title, text)) = statement.query_row([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))) else {
            continue;
        };
        let Some(text) = text.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")) else { continue };
        if text.is_empty() {
            continue;
        }
        let text: String = text.chars().take(4_000).collect();
        parsed.sections.push(markdown::Section {
            heading: format!("Attachment: {}", title.trim()),
            text,
        });
    }
}

/// How many live notes the database holds, for the settings window.
pub fn count_notes(database: &Path) -> Result<u64> {
    let db = open(database)?;
    let note_columns = columns(&db, "notes")?;
    require(&note_columns, "notes", &["id", "deleted_time"])?;
    let mut sql = String::from("SELECT COUNT(*) FROM notes WHERE deleted_time = 0");
    if note_columns.contains("encryption_applied") {
        sql.push_str(" AND encryption_applied = 0");
    }
    Ok(db.query_row(&sql, [], |row| row.get::<_, i64>(0))? as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn fixture(path: &Path) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE notes(id TEXT PRIMARY KEY, parent_id TEXT NOT NULL DEFAULT '', title TEXT NOT NULL DEFAULT '',
                body TEXT NOT NULL DEFAULT '', updated_time INTEGER NOT NULL, deleted_time INTEGER NOT NULL DEFAULT 0,
                encryption_applied INTEGER NOT NULL DEFAULT 0, is_conflict INTEGER NOT NULL DEFAULT 0,
                markup_language INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE folders(id TEXT PRIMARY KEY, title TEXT NOT NULL, parent_id TEXT NOT NULL DEFAULT '', deleted_time INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE tags(id TEXT PRIMARY KEY, title TEXT NOT NULL);
             CREATE TABLE note_tags(note_id TEXT NOT NULL, tag_id TEXT NOT NULL);
             CREATE TABLE resources(id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', ocr_text TEXT, encryption_applied INTEGER NOT NULL DEFAULT 0);
             INSERT INTO folders VALUES('f1','Projects','',0),('f2','Globex','f1',0);
             INSERT INTO tags VALUES('t1','work');
             INSERT INTO note_tags VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','t1');
             INSERT INTO notes VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','f2','Kickoff','We froze hiring in [[June]].',1700000000000,0,0,0,1);
             INSERT INTO notes VALUES('bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb','f2','Deleted','gone',1700000000000,1700000001000,0,0,1);
             INSERT INTO notes VALUES('cccccccccccccccccccccccccccccccc','f2','Secret','hidden',1700000000000,0,1,0,1);",
        )
        .unwrap();
    }

    #[test]
    fn candidates_are_stable_and_skip_deleted_and_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("database.sqlite");
        fixture(&path);
        let notes = candidates(&path, &IndexOptions::default()).unwrap();
        assert_eq!(notes.len(), 1);
        let (candidate, meta) = &notes[0];
        assert_eq!(candidate.path, "joplin://notes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(candidate.kind, FileKind::Note);
        assert_eq!(candidate.mtime, 1_700_000_000.0);
        assert_eq!(meta.title, "Kickoff");
        assert_eq!(meta.notebook, "Projects / Globex");
        assert_eq!(meta.tags, "work");
        assert_eq!(stable_inode("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), candidate.inode);
        assert_eq!(count_notes(&path).unwrap(), 1);
    }

    #[test]
    fn a_note_reads_with_frontmatter_and_notebook_free_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("database.sqlite");
        fixture(&path);
        let note = read(&path, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &IndexOptions::default()).unwrap();
        assert_eq!(note.title, "Kickoff");
        assert!(note.text().contains("We froze hiring in June."));
        assert!(read(&path, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", &IndexOptions::default()).is_err());
        assert!(read(&path, "../../etc/passwd", &IndexOptions::default()).is_err());
    }

    #[test]
    fn attachment_links_become_titles_and_their_ocr_is_searchable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("database.sqlite");
        fixture(&path);
        let id = "dddddddddddddddddddddddddddddddd";
        let db = Connection::open(&path).unwrap();
        db.execute("INSERT INTO resources VALUES(?1, 'Receipt', 'invoice INV-42', 0)", [id]).unwrap();
        db.execute("UPDATE notes SET body = 'Paid :/' || ?1 || ' today' WHERE id = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'", [id]).unwrap();
        drop(db);
        let note = read(&path, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &IndexOptions::default()).unwrap();
        assert!(note.text().contains("Paid Receipt today"), "{}", note.text());
        assert!(!note.text().contains(":/"), "{}", note.text());
        assert!(note.text().contains("INV-42"), "{}", note.text());
        assert!(note.sections.iter().any(|section| section.heading == "Attachment: Receipt"));
    }

    #[test]
    fn a_missing_or_foreign_database_is_an_error_not_an_empty_index() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sqlite");
        assert!(candidates(&missing, &IndexOptions::default()).is_err());
        let foreign = dir.path().join("foreign.sqlite");
        Connection::open(&foreign).unwrap().execute_batch("CREATE TABLE t(x)").unwrap();
        assert!(candidates(&foreign, &IndexOptions::default()).is_err());
    }
}
