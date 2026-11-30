//! Notes end to end without a model: an Obsidian vault that is also a git repo (so it must not be treated as a code
//! project), a Joplin database read in place, and the `note:` switch that keeps everything else out.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::Connection;

use snapx::embed::{Embedder, Embedding, WorkerError, WorkerInfo};
use snapx::indexer::Indexer;
use snapx::model::{FileKind, IndexOptions};
use snapx::notes::joplin;
use snapx::searcher::Searcher;
use snapx::store::MAIN_FILE;
use snapx::vectors::DIMENSION;

struct FakeEmbedder {
    info: WorkerInfo,
}

fn fake_vector(text: &str) -> Vec<f32> {
    let mut state: u64 = 5381;
    for byte in text.bytes() {
        state = state.wrapping_mul(33).wrapping_add(u64::from(byte));
    }
    let mut values: Vec<f32> = (0..DIMENSION)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state % 2001) as i64 - 1000) as f32 / 1000.0
        })
        .collect();
    let norm = values.iter().map(|value| value * value).sum::<f32>().sqrt();
    values.iter_mut().for_each(|value| *value /= norm);
    values
}

impl Embedder for FakeEmbedder {
    fn info(&self) -> &WorkerInfo {
        &self.info
    }
    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        Ok(texts.iter().map(|text| fake_vector(text)).collect())
    }
    fn embed_images(&mut self, paths: &[String], _budget: u32) -> Result<Vec<Embedding>, WorkerError> {
        Ok(paths.iter().map(|_| Embedding { vector: Some(fake_vector("embedded picture")), error: None }).collect())
    }
    fn embed_audio(&mut self, paths: &[String]) -> Result<Vec<Embedding>, WorkerError> {
        Ok(paths.iter().map(|path| Embedding { vector: Some(fake_vector(path)), error: None }).collect())
    }
    fn close(&mut self) {}
}

fn make_indexer(folder: &Path, options: IndexOptions) -> Indexer {
    let store = snapx::store::Store::open(&folder.join("index"), MAIN_FILE).unwrap();
    Indexer::new(store, options, Box::new(move || {
        Ok(Box::new(FakeEmbedder {
            info: WorkerInfo {
                model: "fake".into(), revision: "0000000".into(), runtime: "test".into(), dtype: "f32".into(),
                dim: DIMENSION, text_only: false, load_seconds: None,
            },
        }) as Box<dyn Embedder>)
    })).unwrap()
}

fn run(indexer: &mut Indexer) {
    indexer.run(None, None, &mut || false, &mut |_| {}).unwrap();
    indexer.finish_long_files(&mut || false, &mut |_| {}).unwrap();
}

fn note_hits(searcher: &mut Searcher, query: &str) -> Vec<snapx::searcher::SearchHit> {
    searcher.search(query, None, Some(&HashSet::from([FileKind::Note])), 10, 2.0, Some(2.0), true).unwrap()
}

fn open_searcher(index_root: &Path) -> Searcher {
    let store = snapx::store::Store::open(&index_root.join("index"), MAIN_FILE).unwrap();
    Searcher::new(store, false).unwrap()
}

#[test]
fn an_obsidian_vault_that_is_a_git_repo_still_indexes_its_notes() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("Vault");
    std::fs::create_dir_all(vault.join(".git")).unwrap();
    std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
    std::fs::write(vault.join(".obsidian/workspace.json"), "{}").unwrap();
    std::fs::write(
        vault.join("Hiring.md"),
        "---\ntags: [work]\n---\n# Hiring\n\nWe froze hiring in [[June|June planning]].\n",
    ).unwrap();
    std::fs::write(dir.path().join("Loose.md"), "A document beside the vault.").unwrap();

    let index_root = dir.path().join("index-root");
    let mut indexer = make_indexer(&index_root, IndexOptions {
        obsidian_vaults: vec![vault.clone()],
        ..Default::default()
    });
    let summary = indexer.sync(&[vault.clone()]).unwrap();
    assert_eq!(summary.added, 1, "the .obsidian folder is hidden and Loose.md is outside the vault");
    run(&mut indexer);
    let (kind, state): (String, String) = indexer.store.db.query_row(
        "SELECT kind, state FROM files WHERE path = ?",
        [vault.join("Hiring.md").to_string_lossy().as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!((kind.as_str(), state.as_str()), ("note", "done"));

    let mut searcher = open_searcher(&index_root);
    let hits = note_hits(&mut searcher, "froze hiring");
    assert!(!hits.is_empty(), "the note's text is searchable");
    assert_eq!(hits[0].kind, FileKind::Note);
    assert_eq!(hits[0].info.get("title").map(String::as_str), Some("Hiring"));
    assert_eq!(hits[0].info.get("source").map(String::as_str), Some("obsidian"));
}

#[test]
fn joplin_notes_are_indexed_read_only_and_deleted_notes_leave_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let index_root = dir.path().join("index-root");
    let options = || IndexOptions { joplin: Some(database.clone()), ..Default::default() };

    let mut indexer = make_indexer(&index_root, options());
    let summary = indexer.sync(&[]).unwrap();
    assert!(summary.note_error.is_none());
    assert_eq!(summary.added, 2);
    run(&mut indexer);

    let mut searcher = open_searcher(&index_root);
    let hits = note_hits(&mut searcher, "freeze hiring");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, FileKind::Note);
    // A direct title search must work before meaning vectors exist.
    let by_name = note_hits(&mut searcher, "Kickoff");
    assert_eq!(by_name.first().map(|hit| hit.path.clone()), Some(joplin::path_for("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")));
    assert_eq!(hits[0].path, joplin::path_for("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert_eq!(hits[0].info.get("notebook").map(String::as_str), Some("Projects / Globex"));
    assert_eq!(hits[0].info.get("title").map(String::as_str), Some("Kickoff"), "Joplin's title, not the body heading");

    drop(searcher);
    drop(indexer);
    // Joplin deleted the note: the next sync removes it without touching the database.
    let db = Connection::open(&database).unwrap();
    db.execute("DELETE FROM notes WHERE id IN ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'dddddddddddddddddddddddddddddddd')", []).unwrap();
    drop(db);
    let mut indexer = make_indexer(&index_root, options());
    let summary = indexer.sync(&[]).unwrap();
    assert_eq!(summary.removed, 2);
    assert_eq!(indexer.store.db.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn joplin_title_and_tag_changes_without_a_timestamp_change_keep_the_embeddings() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let root = dir.path().join("index-root");
    let mut indexer = make_indexer(&root, IndexOptions { joplin: Some(database.clone()), ..Default::default() });
    indexer.sync(&[]).unwrap();
    run(&mut indexer);

    let source = Connection::open(&database).unwrap();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let path = joplin::path_for(id);
    source.execute("UPDATE notes SET title='Milestone' WHERE id=?", [id]).unwrap();
    let sync = indexer.sync(&[]).unwrap();
    assert_eq!(sync.unchanged, 2);
    assert!(sync.queued.is_empty());
    let (state, title, name): (String, String, String) = indexer.store.db.query_row(
        "SELECT f.state, json_extract(f.info, '$.title'), fts.name FROM files f
         JOIN segments s ON s.file=f.id AND s.kind='name' JOIN fts ON fts.rowid=s.id WHERE f.path=?",
        [&path], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(state, "done");
    assert_eq!(title, "Milestone");
    assert_eq!(name, snapx::text::normalized(&title));

    source.execute("INSERT INTO tags VALUES('t1','timeline')", []).unwrap();
    source.execute("INSERT INTO note_tags VALUES(?, 't1')", [id]).unwrap();
    let sync = indexer.sync(&[]).unwrap();
    assert_eq!(sync.unchanged, 2);
    assert!(sync.queued.is_empty());
    let tags_indexed: bool = indexer.store.db.query_row(
        "SELECT EXISTS (SELECT 1 FROM fts JOIN segments s ON s.id=fts.rowid JOIN files f ON f.id=s.file
         WHERE fts MATCH 'body:timeline' AND s.kind='name' AND f.path=?)",
        [&path], |row| row.get(0),
    ).unwrap();
    assert!(tags_indexed, "tag-only changes refresh the searchable name row");

    let before = indexer.store.db.total_changes();
    let sync = indexer.sync(&[]).unwrap();
    assert_eq!(sync.unchanged, 2);
    assert!(sync.queued.is_empty());
    assert_eq!(indexer.store.db.total_changes(), before, "an unchanged pass makes no SQL writes");
}

#[test]
fn sync_rechecks_file_rows_but_does_not_restage_for_gps_only_commits() {
    thread_local! {
        static APPLY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static BEFORE_APPLY: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }
    fn trace(event: rusqlite::trace::TraceEvent<'_>) {
        if matches!(event, rusqlite::trace::TraceEvent::Stmt(_, sql) if sql.starts_with("BEGIN IMMEDIATE")) {
            APPLY_COUNT.set(APPLY_COUNT.get() + 1);
            if let Some(write) = BEFORE_APPLY.take() {
                write();
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let photos = dir.path().join("photos");
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("photo.jpg"), b"only the file identity is needed").unwrap();
    let roots = [photos];
    let root = dir.path().join("index-root");
    let mut indexer = make_indexer(&root, IndexOptions { joplin: Some(database), ..Default::default() });
    indexer.sync(&roots).unwrap();
    indexer.store.db.trace_v2(rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT, Some(trace));

    let writer = Connection::open(&indexer.store.file).unwrap();
    BEFORE_APPLY.set(Some(Box::new(move || {
        writer.execute_batch("INSERT INTO file_gps(file_id, latitude, longitude, size, mtime, version, status)
            SELECT id, 30, 31, size, mtime, 1, 'ok' FROM files WHERE kind='image'").unwrap();
    })));
    assert_eq!(indexer.sync(&roots).unwrap().unchanged, 3);
    assert_eq!(APPLY_COUNT.replace(0), 1, "a GPS-only commit should not repeat source reads");

    let writer = Connection::open(&indexer.store.file).unwrap();
    BEFORE_APPLY.set(Some(Box::new(move || {
        writer.execute_batch("UPDATE files SET size = size + 1 WHERE kind='image'").unwrap();
    })));
    assert_eq!(indexer.sync(&roots).unwrap().changed, 1);
    assert_eq!(APPLY_COUNT.get(), 2, "a stale file-row snapshot must be restaged before applying");
}

#[test]
fn an_unreadable_joplin_database_keeps_the_notes_already_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let root = dir.path().join("index-root");
    let mut indexer = make_indexer(&root, IndexOptions { joplin: Some(database.clone()), ..Default::default() });
    indexer.sync(&[]).unwrap();
    run(&mut indexer);
    drop(indexer);

    std::fs::write(&database, "not sqlite").unwrap();
    let mut indexer = make_indexer(&root, IndexOptions { joplin: Some(database), ..Default::default() });
    let summary = indexer.sync(&[]).unwrap();
    assert!(summary.note_error.is_some());
    assert_eq!(summary.removed, 0);
    assert_eq!(indexer.store.db.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
}


#[test]
fn rebuilding_a_note_source_deletes_and_reads_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let index_root = dir.path().join("index-root");
    let options = || IndexOptions { joplin: Some(database.clone()), ..Default::default() };
    let mut indexer = make_indexer(&index_root, options());
    indexer.sync(&[]).unwrap();
    run(&mut indexer);
    assert_eq!(indexer.store.delete_kind_under(FileKind::Note, joplin::ROOT).unwrap(), 2);
    assert_eq!(indexer.store.db.query_row("SELECT COUNT(*) FROM files WHERE kind='note'", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    let summary = indexer.sync(&[]).unwrap();
    assert_eq!(summary.added, 2);
    run(&mut indexer);
    let mut searcher = open_searcher(&index_root);
    assert_eq!(note_hits(&mut searcher, "freeze hiring").len(), 1);
}

fn create_joplin(path: &Path) {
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
         INSERT INTO notes VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','f2','Kickoff','# Install vllm in VAST.ai\n\nWe froze hiring in [[June]].',1700000000000,0,0,0,1);
         INSERT INTO notes VALUES('cccccccccccccccccccccccccccccccc','f2','Secret','hidden',1700000000000,0,1,0,1);
         INSERT INTO notes VALUES('dddddddddddddddddddddddddddddddd','f2','Meeting notes','Kickoff kickoff kickoff kickoff kickoff kickoff.',1700000000000,0,0,0,1);",
    ).unwrap();
}

#[test]
fn note_images_are_searchable_and_attachment_changes_reindex_the_note() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("Vault");
    std::fs::create_dir_all(vault.join("attachments")).unwrap();
    let image = vault.join("attachments/photo.jpg");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference/photo.jpg"), &image).unwrap();
    let note = vault.join("note.md");
    std::fs::write(&note, "# Note\n![[photo.jpg]]\n").unwrap();
    let database = dir.path().join("database.sqlite");
    create_joplin(&database);
    let resources = dir.path().join("resources"); std::fs::create_dir(&resources).unwrap();
    let resource_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let resource = resources.join(format!("{resource_id}.jpg")); std::fs::copy(&image, &resource).unwrap();
    let db = Connection::open(&database).unwrap();
    db.execute_batch("ALTER TABLE resources ADD COLUMN mime TEXT; ALTER TABLE resources ADD COLUMN file_extension TEXT;").unwrap();
    db.execute("INSERT INTO resources(id,title,mime,file_extension,encryption_applied) VALUES(?,'photo','image/jpeg','jpg',0)", [resource_id]).unwrap();
    db.execute("UPDATE notes SET body=? WHERE id='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'", [format!("# Note\n![photo](:/{resource_id})")]).unwrap();
    drop(db);
    let index_root = dir.path().join("index-root");
    let options = IndexOptions { joplin: Some(database), obsidian_vaults: vec![vault.clone()], ..Default::default() };
    let mut indexer = make_indexer(&index_root, options);
    indexer.sync(&[vault.clone()]).unwrap(); run(&mut indexer);
    let count: i64 = indexer.store.db.query_row("SELECT COUNT(*) FROM segments s JOIN files f ON f.id=s.file WHERE f.kind='note' AND s.modality='image' AND s.vec IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 2);
    let mut searcher = open_searcher(&index_root);
    let hits = searcher.search_visual("", &fake_vector("embedded picture"), Some(&HashSet::from([FileKind::Note])), 10, -2.0, false).unwrap();
    assert!(hits.iter().any(|h| h.path == note.to_string_lossy()));
    assert!(hits.iter().any(|h| h.path == joplin::path_for("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")));
    drop(searcher);
    assert_eq!(indexer.sync(&[vault.clone()]).unwrap().changed, 0);
    std::fs::write(&image, b"changed image").unwrap();
    std::fs::write(&resource, b"changed resource").unwrap();
    let changed = indexer.sync(&[vault]).unwrap();
    for path in [note.to_string_lossy().into_owned(), joplin::path_for("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")] {
        let id: i64 = indexer.store.db.query_row("SELECT id FROM files WHERE path=?", [&path], |row| row.get(0)).unwrap();
        assert!(changed.queued.contains(&id), "{path} must be queued even though its note timestamp is unchanged");
    }
}
