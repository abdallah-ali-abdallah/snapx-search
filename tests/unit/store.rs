use super::*;

struct Database {
    _directory: tempfile::TempDir,
    store: Store,
}

impl Database {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path(), MAIN_FILE).unwrap();
        Self {
            _directory: directory,
            store,
        }
    }

    fn insert(&self, path: &str, kind: FileKind) -> i64 {
        self.store
            .insert(&Candidate {
                path: path.into(),
                kind,
                size: 10,
                mtime: 12.0,
                inode: 1,
                device: 2,
            })
            .unwrap()
    }

    fn body(&self, id: i64) {
        self.store
            .add_segment(
                id,
                SegmentKind::Chunk,
                Modality::Text,
                Some(2.0),
                None,
                Some("needle"),
                Some("needle"),
                Some(&[1.0, 0.0]),
            )
            .unwrap();
        self.store
            .set_chunk_location(id, 2, "Chapter", "chapter.xhtml")
            .unwrap();
    }
}

#[test]
fn failed_transactions_roll_back_rows_and_metadata_but_allow_the_next_commit() {
    let db = Database::new();
    let result: Result<()> = db.store.transaction(|| {
        db.insert("/root/a.txt", FileKind::Doc);
        db.store.set_meta("fingerprint", Some("uncommitted"))?;
        bail!("fixture rollback")
    });
    assert!(result.unwrap_err().to_string().contains("fixture rollback"));
    assert_eq!(db.store.pending_count().unwrap(), 0);
    assert_eq!(db.store.meta("fingerprint").unwrap(), None);
    let id = db
        .store
        .transaction(|| Ok(db.insert("/root/committed.txt", FileKind::Doc)))
        .unwrap();
    assert_eq!(db.store.pending(None, None).unwrap()[0].id, id);
}

#[test]
fn failed_commit_rolls_back_and_releases_the_connection() {
    let db = Database::new();
    db.store.db.execute_batch(
        "CREATE TABLE child(file INTEGER REFERENCES files(id) DEFERRABLE INITIALLY DEFERRED)",
    ).unwrap();
    let failed = db.store.transaction(|| {
        db.insert("/root/not-committed.txt", FileKind::Doc);
        db.store.db.execute("INSERT INTO child VALUES (999)", [])?;
        Ok(())
    });
    assert!(failed.unwrap_err().downcast_ref::<rusqlite::Error>().is_some());
    let next = db.store.transaction(|| Ok(db.insert("/root/committed.txt", FileKind::Doc))).unwrap();
    let queue = db.store.pending(None, None).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!((queue[0].id, queue[0].path.as_str()), (next, "/root/committed.txt"));
}

#[test]
fn empty_scope_and_sibling_prefixes_do_not_leak_work_or_statistics() {
    let mut db = Database::new();
    let a = db.insert("/root/a.txt", FileKind::Doc);
    let b = db.insert("/root-sibling/b.txt", FileKind::Doc);
    db.body(a);
    db.body(b);
    db.store.set_scope(Some(vec!["/root".into()]));
    assert_eq!(db.store.pending_count().unwrap(), 1);
    assert_eq!(db.store.pending(None, None).unwrap()[0].id, a);
    assert_eq!(
        (
            db.store.counts().unwrap().segments,
            db.store.counts().unwrap().vectors
        ),
        (1, 1)
    );
    db.store.set_scope(Some(Vec::new()));
    assert_eq!(db.store.pending_count().unwrap(), 0);
    assert!(db.store.pending(None, None).unwrap().is_empty());
    assert_eq!(db.store.counts().unwrap().segments, 0);
    db.store.set_scope(None);
    assert_eq!(db.store.pending_count().unwrap(), 2);
}

#[test]
fn pending_order_prefers_screenshots_and_respects_limits_and_explicit_ids() {
    let db = Database::new();
    let code = db.insert("/root/main.rs", FileKind::Code);
    let doc = db.insert("/root/doc.txt", FileKind::Doc);
    let shot = db.insert("/root/shot.png", FileKind::Screenshot);
    assert_eq!(
        db.store
            .pending(None, None)
            .unwrap()
            .iter()
            .map(|file| file.id)
            .collect::<Vec<_>>(),
        [shot, doc, code]
    );
    assert_eq!(db.store.pending(Some(1), None).unwrap()[0].id, shot);
    assert!(db.store.pending(Some(0), None).unwrap().is_empty());
    assert!(db.store.pending(None, Some(&[])).unwrap().is_empty());
    assert_eq!(db.store.pending(None, Some(&[code])).unwrap()[0].id, code);
}

#[test]
fn deleting_a_kind_removes_its_passages_locations_and_keyword_rows_only_under_that_root() {
    let db = Database::new();
    let remove = db.insert("/vault/a.md", FileKind::Note);
    let doc = db.insert("/vault/b.txt", FileKind::Doc);
    let sibling = db.insert("/vault-copy/c.md", FileKind::Note);
    for id in [remove, doc, sibling] {
        db.body(id);
    }
    assert_eq!(
        db.store
            .delete_kind_under(FileKind::Note, "/vault")
            .unwrap(),
        1
    );
    assert_eq!(
        db.store
            .delete_kind_under(FileKind::Note, "/vault")
            .unwrap(),
        0
    );
    assert_eq!(db.store.pending_count().unwrap(), 2);
    for table in ["segments", "fts", "segment_locations"] {
        let expected = if table == "segment_locations" { 2 } else { 4 };
        let count: i64 = db
            .store
            .db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, expected, "{table}");
    }
}

#[test]
fn reset_forgets_fingerprint_and_content_but_preserves_searchable_names() {
    let db = Database::new();
    let id = db.insert("/root/a.txt", FileKind::Doc);
    db.body(id);
    db.store
        .finish(
            id,
            "partial",
            Some("later"),
            &Info::from([
                ("read_to".into(), "2".into()),
                ("read_end".into(), "5".into()),
            ]),
        )
        .unwrap();
    db.store.set_meta("fingerprint", Some("old")).unwrap();
    db.store.reset_all().unwrap();
    assert_eq!(db.store.meta("fingerprint").unwrap(), None);
    assert_eq!(db.store.pending_count().unwrap(), 1);
    assert_eq!(
        (
            db.store.counts().unwrap().segments,
            db.store.counts().unwrap().vectors
        ),
        (0, 0)
    );
    assert!(db.store.info(id).unwrap().is_empty());
    let names: i64 = db
        .store
        .db
        .query_row("SELECT count(*) FROM fts WHERE name != ''", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(names, 1);
}

#[test]
fn prune_is_path_component_aware_and_an_empty_root_list_removes_everything() {
    let db = Database::new();
    for path in ["/root/a.txt", "/root/deep/b.txt", "/root-copy/c.txt"] {
        let id = db.insert(path, FileKind::Doc);
        db.body(id);
    }
    assert_eq!(db.store.prune(&["/root/".into()]).unwrap(), 1);
    assert_eq!(db.store.prune(&["/root".into()]).unwrap(), 0);
    assert_eq!(db.store.prune(&[]).unwrap(), 2);
    assert_eq!(db.store.pending_count().unwrap(), 0);
    let rows: i64 = db
        .store
        .db
        .query_row("SELECT count(*) FROM fts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn requeue_resets_only_finished_files_of_the_requested_kind_and_root() {
    let db = Database::new();
    let note = db.insert("/vault/a.md", FileKind::Note);
    let sibling = db.insert("/vault-copy/b.md", FileKind::Note);
    let pending = db.insert("/vault/c.md", FileKind::Note);
    for id in [note, sibling] {
        db.body(id);
        db.store.finish(id, "done", None, &Info::new()).unwrap();
    }
    assert_eq!(
        db.store
            .requeue_kind_under(FileKind::Note, "/vault")
            .unwrap(),
        1
    );
    assert_eq!(
        db.store
            .requeue_kind_under(FileKind::Note, "/vault")
            .unwrap(),
        0
    );
    assert_eq!(db.store.pending_count().unwrap(), 2);
    assert_eq!(db.store.pending(None, Some(&[pending])).unwrap().len(), 1);
    assert_eq!(db.store.requeue_kind(FileKind::Note).unwrap(), 1);
    assert_eq!(db.store.pending_count().unwrap(), 3);
    assert_eq!(db.store.counts().unwrap().segments, 0);
}

#[test]
fn remaining_work_clamps_completed_ranges_at_zero_and_respects_scope() {
    let mut db = Database::new();
    for (path, read_to, read_end) in [("/a/book.pdf", "2", "9"), ("/b/book.pdf", "10", "5")] {
        let id = db.insert(path, FileKind::Pdf);
        db.store
            .finish(
                id,
                "partial",
                None,
                &Info::from([
                    ("read_to".into(), read_to.into()),
                    ("read_end".into(), read_end.into()),
                ]),
            )
            .unwrap();
    }
    assert_eq!(db.store.unfinished_count().unwrap(), (2, 7));
    db.store.set_scope(Some(vec!["/b".into()]));
    assert_eq!(db.store.unfinished_count().unwrap(), (1, 0));
    assert_eq!(db.store.unfinished().unwrap()[0].path, "/b/book.pdf");
}

#[test]
fn metadata_updates_and_json_parsing_keep_legacy_values_readable() {
    let db = Database::new();
    db.store.set_meta("key", Some("one")).unwrap();
    db.store.set_meta("key", Some("two")).unwrap();
    assert_eq!(db.store.meta("key").unwrap().as_deref(), Some("two"));
    db.store.set_meta("key", None).unwrap();
    assert_eq!(db.store.meta("key").unwrap(), None);
    assert_eq!(
        parse_info(r#"{"title":"مرحبا","pages":3,"ok":true,"missing":null}"#).unwrap(),
        Info::from([
            ("title".into(), "مرحبا".into()),
            ("pages".into(), "3".into()),
            ("ok".into(), "true".into()),
            ("missing".into(), "null".into())
        ])
    );
    for invalid in ["invalid", "null", "[]"] {
        assert!(parse_info(invalid).is_none());
    }
    assert!(db.store.info(999).unwrap().is_empty());
    assert_eq!(db.store.last_place(999).unwrap(), None);
}

#[test]
fn moving_a_file_changes_searchable_names_and_keeps_its_passages_and_vectors() {
    let db = Database::new();
    let id = db.insert("/old/original.txt", FileKind::Doc);
    db.body(id);
    let vector_before: Vec<u8> = db
        .store
        .db
        .query_row(
            "SELECT vec FROM segments WHERE file = ? AND kind = 'chunk'",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    db.store.move_to(id, "/new/renamed.txt").unwrap();
    assert!(db.store.files_under(&["/old".into()]).unwrap().is_empty());
    assert_eq!(db.store.files_under(&["/new".into()]).unwrap()[0].id, id);
    let name: String = db.store.db.query_row("SELECT name FROM fts WHERE rowid IN (SELECT id FROM segments WHERE file = ? AND kind = 'name')", [id], |row| row.get(0)).unwrap();
    assert_eq!(name, "renamed.txt");
    let vector_after: Vec<u8> = db
        .store
        .db
        .query_row(
            "SELECT vec FROM segments WHERE file = ? AND kind = 'chunk'",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(vector_before, vector_after);
    assert_eq!(db.store.last_place(id).unwrap(), Some(2));
}

#[test]
fn a_newer_schema_is_refused_without_replacing_existing_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(MAIN_FILE);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version = 999; CREATE TABLE sentinel(value TEXT); INSERT INTO sentinel VALUES('keep');").unwrap();
    let error = Store::open(directory.path(), MAIN_FILE).err().unwrap();
    assert!(error.to_string().contains("newer Snapx (schema 999)"));
    let value: String = db
        .query_row("SELECT value FROM sentinel", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "keep");
}

#[test]
fn rebuilding_vectors_replaces_committed_passages_and_keeps_other_steps_searchable() {
    let db = Database::new();
    let id = db.insert("/root/book.txt", FileKind::Doc);
    let add = |page, body| {
        db.store.add_segment(
            id,
            SegmentKind::Chunk,
            Modality::Text,
            Some(page),
            None,
            Some(body),
            Some(body),
            Some(&[1.0, 0.0]),
        )
    };
    let passages = || {
        db.store
            .db
            .prepare(
                "SELECT fts.body FROM fts JOIN segments s ON s.id = fts.rowid
            WHERE s.kind = 'chunk' ORDER BY s.loc",
            )
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    add(1.0, "first").unwrap();
    add(2.0, "second").unwrap();
    db.store
        .reset_embeddings("new fingerprint", "new source")
        .unwrap();
    assert_eq!(db.store.counts().unwrap().vectors, 0);
    assert_eq!(passages(), ["first", "second"]);

    db.store.transaction(|| add(1.0, "updated first")).unwrap();
    assert_eq!(passages(), ["updated first", "second"]);
    let interrupted: Result<()> = db.store.transaction(|| {
        add(2.0, "interrupted second")?;
        bail!("interrupted")
    });
    assert!(interrupted.is_err());
    assert_eq!(passages(), ["updated first", "second"]);

    db.store
        .transaction(|| {
            add(2.0, "updated second")?;
            db.store.complete_rebuild(id)
        })
        .unwrap();
    assert_eq!(passages(), ["updated first", "updated second"]);
    assert_eq!(db.store.counts().unwrap().vectors, 2);
}

#[test]
fn migration_from_v5_keeps_files_segments_fts_and_vectors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(MAIN_FILE);
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "PRAGMA user_version = 5;
         CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE files(
             id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, size INTEGER NOT NULL,
             mtime REAL NOT NULL, inode INTEGER NOT NULL, device INTEGER NOT NULL,
             state TEXT NOT NULL DEFAULT 'pending', detail TEXT, info TEXT, indexed_at REAL);
         CREATE TABLE segments(
             id INTEGER PRIMARY KEY, file INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
             kind TEXT NOT NULL, modality TEXT NOT NULL, loc REAL, loc_end REAL, excerpt TEXT, vec BLOB);
         CREATE INDEX segments_file ON segments(file);
         CREATE VIRTUAL TABLE fts USING fts5(name, body, original UNINDEXED, tokenize = \"porter unicode61 remove_diacritics 2\");
         INSERT INTO files VALUES(1, '/legacy.pdf', 'pdf', 10, 1.0, 2, 3, 'done', NULL, '{\"pages\":1}', 1.0);
         INSERT INTO segments VALUES(1, 1, 'chunk', 'text', 0.0, NULL, 'legacy text', zeroblob(1536));
         INSERT INTO fts(rowid, name, body, original) VALUES(1, '', 'legacy text', 'legacy text');",
    )
    .unwrap();
    drop(old);

    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    assert_eq!(store.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), super::SCHEMA_VERSION);
    assert_eq!(
        store.db.query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = 6", [], |row| row.get::<_, i64>(0)).unwrap(),
        1
    );
    assert_eq!(store.db.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(store.db.query_row("SELECT COUNT(*) FROM segments", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(store.db.query_row("SELECT COUNT(*) FROM fts", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(store.db.query_row("SELECT length(vec) FROM segments WHERE id = 1", [], |row| row.get::<_, i64>(0)).unwrap(), 1536);
    assert_eq!(
        store.db.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'segments_file_kind'", [], |row| row.get::<_, i64>(0)).unwrap(),
        1
    );
    let check: String = store.db.query_row("PRAGMA quick_check", [], |row| row.get(0)).unwrap();
    assert_eq!(check, "ok");
}

#[test]
fn pre_v5_migration_refuses_without_dropping_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(MAIN_FILE);
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "PRAGMA user_version = 4;
         CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT NOT NULL);
         INSERT INTO files VALUES(1, '/keep');",
    )
    .unwrap();
    drop(old);

    let error = Store::open(directory.path(), MAIN_FILE).err().unwrap();
    assert!(error.to_string().contains("older than the supported minimum"));
    let check = Connection::open(&path).unwrap();
    assert_eq!(check.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(check.query_row("SELECT path FROM files WHERE id = 1", [], |row| row.get::<_, String>(0)).unwrap(), "/keep");
}

#[test]
fn unversioned_database_refuses_without_dropping_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(MAIN_FILE);
    let old = Connection::open(&path).unwrap();
    old.execute_batch("PRAGMA user_version = 0; CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT); INSERT INTO files VALUES(1, '/keep');").unwrap();
    drop(old);

    let error = Store::open(directory.path(), MAIN_FILE).err().unwrap();
    assert!(error.to_string().contains("no schema version"));
    let check = Connection::open(&path).unwrap();
    assert_eq!(check.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn read_only_open_refuses_writes_and_does_not_create_a_missing_index() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open(directory.path(), MAIN_FILE).unwrap());
    let read = Store::open_read_only(directory.path(), MAIN_FILE).unwrap();
    assert_eq!(read.db.query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert!(read.db.execute("INSERT INTO meta(key, value) VALUES('x', 'y')", []).is_err());

    let missing = directory.path().join("missing");
    let error = Store::open_read_only(&missing, MAIN_FILE).err().unwrap();
    assert!(error.to_string().contains("index not found"));
    assert!(!missing.exists());
}

#[test]
fn wal_is_bounded_and_truncated_after_checkpoint() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    assert_eq!(store.db.query_row("PRAGMA journal_size_limit", [], |row| row.get::<_, i64>(0)).unwrap(), 16 * 1024 * 1024);
    store.db.execute_batch("PRAGMA wal_autocheckpoint = 0; BEGIN;").unwrap();
    for index in 0..2_000 {
        store
            .db
            .execute("INSERT INTO meta(key, value) VALUES(?1, ?2)", params![format!("key-{index}"), "x".repeat(200)])
            .unwrap();
    }
    store.db.execute_batch("COMMIT;").unwrap();
    let wal = PathBuf::from(format!("{}-wal", store.file.display()));
    let before = wal.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    assert!(before > 0, "the WAL should hold frames before the checkpoint");
    store.checkpoint().unwrap();
    let after = wal.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    assert!(after <= 16 * 1024 * 1024, "the WAL should be bounded, got {after} bytes");
    assert!(after < before, "the checkpoint should reclaim WAL pages: {before} -> {after}");
}

#[test]
fn fresh_database_is_current_and_has_a_migration_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    assert_eq!(store.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    assert_eq!(
        store.db.query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = ?1", [SCHEMA_VERSION], |row| row.get::<_, i64>(0)).unwrap(),
        1
    );
    assert_eq!(
        store.db.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'segments_file_kind'", [], |row| row.get::<_, i64>(0)).unwrap(),
        1
    );
    let mode: String = store.db.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
    assert_eq!(mode, "wal");
}

/// The location worker and the searcher open the same fresh index at once: every opener must wait out the
/// journal-mode switch and leave a finished schema behind, never a bare file that reads as an empty index.
#[test]
fn concurrent_openers_of_a_fresh_index_all_finish_with_the_full_schema() {
    let directory = tempfile::tempdir().unwrap();
    let openers: Vec<_> = (0..8).map(|_| {
        let path = directory.path().to_path_buf();
        std::thread::spawn(move || {
            let store = Store::open(&path, MAIN_FILE).unwrap();
            assert!(store.schema_is_current().unwrap());
            let mode: String = store.db.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
            assert_eq!(mode, "wal");
        })
    }).collect();
    for opener in openers { opener.join().unwrap(); }
}
