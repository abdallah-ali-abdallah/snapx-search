use super::*;

use crate::crawler::Candidate;
use crate::model::{FileKind, Modality, SegmentKind};

fn setup() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn write_settings(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn insert_file(store: &Store, path: &str, size: i64) -> i64 {
    let id = store
        .insert(&Candidate {
            path: path.into(),
            kind: FileKind::Doc,
            size,
            mtime: 12.0,
            inode: 1,
            device: 2,
        })
        .unwrap();
    store
        .add_segment(id, SegmentKind::Chunk, Modality::Text, Some(0.0), None, Some("body"), Some("body"), None)
        .unwrap();
    id
}

fn base_settings() -> Value {
    serde_json::json!({
        "roots": ["/home/user1/Documents", "/home/user1/Pictures"],
        "code_roots": ["/home/user1/Projects"],
        "excluded_folders": ["/home/user1/Documents/private"],
        "excluded_types": ["tmp"],
        "index_directory": "/home/user1/.local/share/snapx/index",
        "notes": {"obsidian_vaults": ["/home/user1/Vault"], "joplin": {"database": "/home/user1/.config/joplin-desktop/database.sqlite"}},
        "faces": {"sources": [{"path": "/home/user1/Pictures", "photos": true}]},
        "ocr": {"helper_path": "/home/user1/bin/ocr", "ebook_convert": "", "arabic_tessdata": "/home/user1/tess"},
        "models_directory": "/home/user1/.local/share/snapx/Models",
        "embedding_endpoint": "http://127.0.0.1:8080/v1/embeddings",
        "hotkey": "<Super>e"
    })
}

fn export_fixture(root: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let index = root.join("index");
    fs::create_dir_all(&index).unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&store, "/home/user1/Documents/one.txt", 10);
    insert_file(&store, "/home/user1/Documents/two.txt", 20);
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    insert_file(&code, "/home/user1/Projects/main.rs", 30);
    let settings = root.join("config/settings.json");
    write_settings(&settings, &base_settings());
    let destination = root.join("backups/one.snapxbackup");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let outcome = export(&ExportRequest {
        destination: destination.clone(),
        index_directory: index.clone(),
        settings_file: settings.clone(),
        stores: vec!["main".into(), "code".into()],
        include_settings: true,
        include_maps: false,
        maps_directory: None,
    })
    .unwrap();
    assert_eq!(outcome.manifest.stores.len(), 2);
    (index, settings, destination, root.join("restored"))
}

#[test]
fn export_round_trip_restores_stores_settings_and_works_with_open_wal() {
    let root = setup();
    let (index, settings, archive, restored) = export_fixture(root.path());
    // A committed row that still lives in the WAL (no checkpoint yet) must be in the backup.
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    store.db.execute_batch("PRAGMA wal_autocheckpoint = 0;").unwrap();
    insert_file(&store, "/home/user1/Documents/late.txt", 40);
    let wal = index.join("index.sqlite-wal");
    assert!(wal.exists());
    let second = root.path().join("backups/two.snapxbackup");
    export(&ExportRequest {
        destination: second.clone(),
        index_directory: index,
        settings_file: settings.clone(),
        stores: vec!["main".into()],
        include_settings: true,
        include_maps: false,
        maps_directory: None,
    })
    .unwrap();
    let inspection = inspect(&second).unwrap();
    assert_eq!(inspection.manifest.store("main").unwrap().rows, 3);
    let stage = root.path().join("stage");
    extract(&second, &stage).unwrap();

    let restored_settings = root.path().join("restored/settings.json");
    write_settings(&restored_settings, &serde_json::json!({"hotkey": "custom", "custom_only": "keep", "roots": ["/old"]}));
    let marker = root.path().join("state/restore.json");
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: restored.clone(),
        settings_file: restored_settings.clone(),
        mappings: vec![PathMapping { from: "/home/user1".into(), to: "/home/user2".into() }],
        stores: vec!["main".into()],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: Some(marker.clone()),
    })
    .unwrap();
    assert!(outcome.backup_directory.is_none());
    assert_eq!(outcome.mappings, 1);
    assert!(marker.is_file());

    let restored_store = Store::open(&restored, store::MAIN_FILE).unwrap();
    let paths: Vec<String> = restored_store
        .db
        .prepare("SELECT path FROM files ORDER BY path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        paths,
        vec![
            "/home/user2/Documents/late.txt",
            "/home/user2/Documents/one.txt",
            "/home/user2/Documents/two.txt"
        ]
    );
    assert_eq!(restored_store.counts().unwrap().segments, 3);
    let saved: Value = serde_json::from_slice(&fs::read(&restored_settings).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], "<Super>e");
    assert_eq!(saved["custom_only"], "keep");
    assert_eq!(saved["roots"][0], "/home/user2/Documents");
    assert_eq!(saved["faces"]["sources"][0]["path"], "/home/user2/Pictures");
    assert_eq!(saved["embedding_endpoint"], "http://127.0.0.1:8080/v1/embeddings");
    assert_eq!(saved["index_directory"], restored.to_string_lossy().as_ref());
    let _ = archive;
}

#[test]
fn export_keeps_the_previous_index_in_a_sibling_backup() {
    let root = setup();
    let (_, settings, archive, restored) = export_fixture(root.path());
    fs::create_dir_all(&restored).unwrap();
    let previous = Store::open(&restored, store::MAIN_FILE).unwrap();
    insert_file(&previous, "/old/keep.txt", 5);
    drop(previous);
    let stage = root.path().join("stage");
    extract(&archive, &stage).unwrap();
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: restored.clone(),
        settings_file: settings,
        mappings: vec![],
        stores: vec!["main".into(), "code".into()],
        restore_settings: false,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    })
    .unwrap();
    let backup = PathBuf::from(outcome.backup_directory.unwrap());
    assert!(backup.is_dir());
    let old = Store::open(&backup, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&old), 1);
    assert!(!restored.join("index.sqlite-wal").exists());
    let new = Store::open(&restored, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&new), 2);
}

#[test]
fn export_rejects_existing_destination_and_destination_inside_the_index() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let settings = root.path().join("settings.json");
    write_settings(&settings, &serde_json::json!({}));
    let existing = root.path().join("exists.zip");
    fs::write(&existing, b"keep").unwrap();
    let request = |destination: PathBuf| ExportRequest {
        destination,
        index_directory: index.clone(),
        settings_file: settings.clone(),
        stores: vec!["main".into()],
        include_settings: true,
        include_maps: false,
        maps_directory: None,
    };
    assert!(export(&request(existing.clone())).is_err());
    assert_eq!(fs::read(&existing).unwrap(), b"keep");
    assert!(export(&request(index.join("inside.zip"))).is_err());
    assert!(export(&request(PathBuf::from("relative.zip"))).is_err());
    assert!(export(&request(root.path().join("missing/child.zip"))).is_err());
}

#[test]
fn inspect_rejects_foreign_and_malformed_archives() {
    let root = setup();
    let foreign = root.path().join("foreign.zip");
    write_zip(&foreign, &[("hello.txt", b"hello".to_vec())]);
    assert!(inspect(&foreign).is_err());

    let bad = root.path().join("bad.zip");
    write_zip(&bad, &[(MANIFEST_FILE, b"{".to_vec())]);
    assert!(inspect(&bad).is_err());

    let newer = root.path().join("newer.zip");
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION + 1,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/a".into(),
        index_directory: "/home/a/index".into(),
        settings_included: false,
        roots: vec![],
        maps_directory: String::new(),
        maps: vec![],
        stores: vec![],
    };
    write_zip(&newer, &[(MANIFEST_FILE, serde_json::to_vec(&manifest).unwrap())]);
    assert!(inspect(&newer).is_err());
}

#[test]
fn extract_rejects_tampered_payloads_and_unexpected_members() {
    let root = setup();
    let (_, _, archive, _) = export_fixture(root.path());
    let mut members = read_zip(&archive);
    let manifest: Manifest = serde_json::from_slice(members.iter().find(|(name, _)| name == MANIFEST_FILE).unwrap().1.as_slice()).unwrap();
    let store_name = &manifest.stores[0].file;
    for (name, bytes) in members.iter_mut() {
        if name == store_name {
            bytes[0] ^= 0xff;
        }
    }
    let tampered = root.path().join("tampered.zip");
    write_zip_owned(&tampered, &members);
    let stage = root.path().join("stage-tampered");
    assert!(extract(&tampered, &stage).is_err());
    assert!(!stage.exists());

    let traversal = root.path().join("traversal.zip");
    write_zip(&traversal, &[(MANIFEST_FILE, members.iter().find(|(name, _)| name == MANIFEST_FILE).unwrap().1.clone()), ("../evil", b"x".to_vec())]);
    assert!(inspect(&traversal).is_err());
}

#[test]
fn path_mappings_use_component_boundaries_and_the_longest_prefix() {
    let mappings = normalize_mappings(&[
        PathMapping { from: "/home/user1".into(), to: "/home/user2".into() },
        PathMapping { from: "/home/user1/Pictures".into(), to: "/mnt/photos".into() },
    ])
    .unwrap();
    assert_eq!(map_path("/home/user1/Documents/a", &mappings).unwrap(), "/home/user2/Documents/a");
    assert_eq!(map_path("/home/user1/Pictures/a.jpg", &mappings).unwrap(), "/mnt/photos/a.jpg");
    assert_eq!(map_path("/home/user1", &mappings).unwrap(), "/home/user2");
    assert_eq!(map_path("/home/user10/a", &mappings), None);
    assert_eq!(map_path("/home/user1x", &mappings), None);
    assert!(normalize_mappings(&[PathMapping { from: "relative".into(), to: "/a".into() }]).is_err());
    assert!(normalize_mappings(&[PathMapping { from: "/a/../b".into(), to: "/c".into() }]).is_err());
    assert!(normalize_mappings(&[PathMapping { from: "/".into(), to: "/c".into() }]).is_err());
    assert!(normalize_mappings(&[
        PathMapping { from: "/a".into(), to: "/b".into() },
        PathMapping { from: "/a".into(), to: "/c".into() }
    ])
    .is_err());
    assert!(normalize_mappings(&[PathMapping { from: "/a/".into(), to: "/a".into() }]).unwrap().is_empty());
}

#[test]
fn settings_paths_are_remapped_without_touching_unrelated_values() {
    let mut settings = base_settings();
    let changed = remap_settings(&mut settings, &[PathMapping { from: "/home/user1".into(), to: "/home/user2".into() }]).unwrap();
    assert!(changed >= 9);
    assert_eq!(settings["roots"][0], "/home/user2/Documents");
    assert_eq!(settings["roots"][1], "/home/user2/Pictures");
    assert_eq!(settings["code_roots"][0], "/home/user2/Projects");
    assert_eq!(settings["excluded_folders"][0], "/home/user2/Documents/private");
    assert_eq!(settings["notes"]["obsidian_vaults"][0], "/home/user2/Vault");
    assert_eq!(settings["notes"]["joplin"]["database"], "/home/user2/.config/joplin-desktop/database.sqlite");
    assert_eq!(settings["faces"]["sources"][0]["path"], "/home/user2/Pictures");
    assert_eq!(settings["models_directory"], "/home/user2/.local/share/snapx/Models");
    assert_eq!(settings["ocr"]["arabic_tessdata"], "/home/user2/tess");
    assert_eq!(settings["embedding_endpoint"], "http://127.0.0.1:8080/v1/embeddings");
    assert_eq!(settings["hotkey"], "<Super>e");
    let _ = remap_settings(&mut settings, &[]).unwrap();
    assert_eq!(settings["roots"][0], "/home/user2/Documents");
}

#[test]
fn merging_settings_preserves_machine_only_keys_and_backup_wins_on_conflict() {
    let mut current = serde_json::json!({"hotkey": "new", "future": {"keep": 1}, "roots": ["/current"]});
    let backup = serde_json::json!({"hotkey": "old", "roots": ["/backup"], "new_key": true});
    merge_json(&mut current, backup);
    assert_eq!(current["hotkey"], "old");
    assert_eq!(current["roots"][0], "/backup");
    assert_eq!(current["future"]["keep"], 1);
    assert_eq!(current["new_key"], true);
}

#[test]
fn index_mapping_rewrites_paths_and_detects_collisions() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&store, "/a/one.txt", 1);
    insert_file(&store, "/a/two.txt", 2);
    drop(store);
    let mappings = normalize_mappings(&[PathMapping { from: "/a".into(), to: "/b".into() }]).unwrap();
    assert_eq!(apply_index_mappings(&index.join("index.sqlite"), store::MAIN_FILE, &mappings).unwrap(), 2);
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    let paths: Vec<String> = store.db.prepare("SELECT path FROM files ORDER BY path").unwrap()
        .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(paths, vec!["/b/one.txt", "/b/two.txt"]);
    insert_file(&store, "/b/three.txt", 3);
    drop(store);
    assert!(apply_index_mappings(&index.join("index.sqlite"), store::MAIN_FILE,
        &normalize_mappings(&[PathMapping { from: "/b/one.txt".into(), to: "/b/three.txt".into() }]).unwrap()).is_err());
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 3);
}

#[test]
fn face_mapping_handles_path_swaps() {
    let root = setup();
    let faces = root.path().join("faces.sqlite");
    let db = Connection::open(&faces).unwrap();
    db.execute_batch(
        "CREATE TABLE face_files(path TEXT PRIMARY KEY, kind TEXT NOT NULL, size INTEGER NOT NULL, stamp TEXT NOT NULL, modified REAL NOT NULL, policy TEXT NOT NULL);
         CREATE TABLE face_people(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, name_key TEXT, prototype BLOB NOT NULL);
         CREATE TABLE face_appearances(file TEXT NOT NULL REFERENCES face_files(path) ON DELETE CASCADE,
             person INTEGER NOT NULL REFERENCES face_people(id), location REAL, bounds BLOB NOT NULL,
             confidence REAL NOT NULL, embedding BLOB NOT NULL);
         INSERT INTO face_people VALUES(1, 'A', 'a', x'00');
         INSERT INTO face_files VALUES('/home/u1/a.jpg','image',1,'s',1.0,'photo'),('/home/u1/b.jpg','image',1,'s',1.0,'photo');
         INSERT INTO face_appearances VALUES('/home/u1/a.jpg',1,0,x'00',0.9,x'00');
         INSERT INTO face_appearances VALUES('/home/u1/b.jpg',1,0,x'00',0.9,x'00');",
    )
    .unwrap();
    drop(db);
    let mappings = normalize_mappings(&[
        PathMapping { from: "/home/u1/a.jpg".into(), to: "/home/u1/b.jpg".into() },
        PathMapping { from: "/home/u1/b.jpg".into(), to: "/home/u1/a.jpg".into() },
    ])
    .unwrap();
    assert_eq!(apply_face_mappings(&faces, &mappings).unwrap(), 2);
    let db = Connection::open(&faces).unwrap();
    let paths: Vec<String> = db.prepare("SELECT path FROM face_files ORDER BY path").unwrap()
        .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(paths, vec!["/home/u1/a.jpg", "/home/u1/b.jpg"]);
    let appearances: Vec<String> = db.prepare("SELECT file FROM face_appearances ORDER BY file").unwrap()
        .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(appearances, vec!["/home/u1/a.jpg", "/home/u1/b.jpg"]);
}

#[test]
fn orphan_report_counts_missing_files_virtual_notes_and_missing_roots() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let existing = root.path().join("docs");
    fs::create_dir_all(&existing).unwrap();
    let present = existing.join("present.txt");
    fs::write(&present, b"x").unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&store, present.to_str().unwrap(), 1);
    insert_file(&store, existing.join("gone.txt").to_str().unwrap(), 20);
    insert_file(&store, root.path().join("gone/old.txt").to_str().unwrap(), 30);
    insert_file(&store, "joplin://notes/1", 1);
    drop(store);
    let report = check_orphans(&index, &[existing.to_string_lossy().into_owned(), root.path().join("gone").to_string_lossy().into_owned()]).unwrap();
    assert_eq!(report.checked, 3);
    assert_eq!(report.found, 1);
    assert_eq!(report.missing, 2);
    assert_eq!(report.missing_bytes, 50);
    assert_eq!(report.virtual_files, 1);
    assert_eq!(report.roots[0].present, true);
    assert_eq!(report.roots[1].present, false);
    assert_eq!(report.roots[0].files, 2);
    assert_eq!(report.roots[0].missing, 1);
    assert!(report.missing_folders.iter().any(|folder| folder.path.ends_with("/gone") && folder.files == 1));
    assert!(report.samples.iter().all(|sample| !sample.contains("present.txt")));
}

#[test]
fn restore_preview_applies_mappings_without_modifying_the_stage() {
    let root = setup();
    let (_, _, archive, _) = export_fixture(root.path());
    let stage = root.path().join("stage");
    extract(&archive, &stage).unwrap();
    let before = sha256_file(&stage.join(store::MAIN_FILE)).unwrap();
    let docs = root.path().join("new/Documents");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("one.txt"), b"x").unwrap();
    fs::write(docs.join("two.txt"), b"x").unwrap();
    let report = preview_restore(&stage, &["/home/user1/Documents".into()],
        &[PathMapping { from: "/home/user1".into(), to: root.path().join("new").to_string_lossy().into_owned() }]).unwrap();
    assert_eq!(report.checked, 2);
    assert_eq!(report.found, 2);
    assert_eq!(report.missing, 0);
    assert_eq!(sha256_file(&stage.join(store::MAIN_FILE)).unwrap(), before);
}

#[test]
fn clean_missing_removes_rows_segments_and_gps_rows() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let existing = root.path().join("keep.txt");
    fs::write(&existing, b"x").unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    let keep = insert_file(&store, existing.to_str().unwrap(), 1);
    let gone = insert_file(&store, root.path().join("gone.txt").to_str().unwrap(), 10);
    store.db.execute(
        "INSERT INTO file_gps(file_id, latitude, longitude, size, mtime, version, status) VALUES(?1, 1.0, 2.0, 10, 1.0, 2, 'ok')",
        [gone],
    ).unwrap();
    let gone_segments: i64 = store.db.query_row("SELECT count(*) FROM segments WHERE file = ?1", [gone], |row| row.get(0)).unwrap();
    assert!(gone_segments > 0);
    drop(store);
    let report = clean_missing(&index).unwrap();
    assert_eq!(report.removed_files, 1);
    assert_eq!(report.removed_bytes, 10);
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 1);
    assert!(store.db.query_row("SELECT count(*) FROM files WHERE id = ?1", [keep], |row| row.get::<_, i64>(0)).unwrap() == 1);
    assert_eq!(store.db.query_row("SELECT count(*) FROM segments WHERE file = ?1", [gone], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(store.db.query_row("SELECT count(*) FROM file_gps WHERE file_id = ?1", [gone], |row| row.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn clean_missing_refuses_a_foreign_schema_instead_of_rebuilding_it() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&store, "/gone", 1);
    store.db.execute_batch("PRAGMA user_version = 4;").unwrap();
    drop(store);
    assert!(clean_missing(&index).is_err());
    assert!(index.join("index.sqlite").is_file());
}

#[test]
fn apply_rejects_an_incompatible_schema_without_touching_the_current_index() {
    let root = setup();
    let current = root.path().join("index");
    fs::create_dir_all(&current).unwrap();
    let store = Store::open(&current, store::MAIN_FILE).unwrap();
    insert_file(&store, "/current/keep.txt", 1);
    drop(store);
    let stage = root.path().join("stage");
    let manifest = make_stage(&stage, store::MAIN_FILE, "main", 4, Some(&serde_json::json!({"roots": ["/x"]})));
    assert_eq!(manifest.stores[0].schema, 4);
    let result = apply(&RestoreRequest {
        stage: stage.clone(),
        index_directory: current.clone(),
        settings_file: root.path().join("settings.json"),
        mappings: vec![],
        stores: vec!["main".into()],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    });
    assert!(result.is_err());
    let store = Store::open(&current, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 1);
    assert!(stage.exists());
}

#[test]
fn apply_rejects_a_corrupt_stage_before_moving_anything() {
    let root = setup();
    let current = root.path().join("index");
    fs::create_dir_all(&current).unwrap();
    let store = Store::open(&current, store::MAIN_FILE).unwrap();
    insert_file(&store, "/current/keep.txt", 1);
    drop(store);
    let stage = root.path().join("stage");
    fs::create_dir_all(&stage).unwrap();
    let db = stage.join(store::MAIN_FILE);
    fs::write(&db, b"not a database").unwrap();
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/a".into(),
        index_directory: "/home/a/index".into(),
        settings_included: false,
        roots: vec![],
        maps_directory: String::new(),
        maps: vec![],
        stores: vec![StoreSummary {
            key: "main".into(),
            file: store::MAIN_FILE.into(),
            schema: store::SCHEMA_VERSION,
            bytes: fs::metadata(&db).unwrap().len(),
            rows: 0,
            sha256: sha256_file(&db).unwrap(),
        }],
    };
    fs::write(stage.join(MANIFEST_FILE), serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(apply(&RestoreRequest {
        stage,
        index_directory: current.clone(),
        settings_file: root.path().join("settings.json"),
        mappings: vec![],
        stores: vec!["main".into()],
        restore_settings: false,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    })
    .is_err());
    let store = Store::open(&current, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 1);
}

#[test]
fn settings_only_restore_leaves_the_index_alone() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&store, "/current/keep.txt", 1);
    drop(store);
    let stage = root.path().join("stage");
    make_stage(&stage, store::MAIN_FILE, "main", store::SCHEMA_VERSION, Some(&base_settings()));
    // Remove the index from this stage: only settings are restored.
    fs::remove_file(stage.join(store::MAIN_FILE)).unwrap();
    fs::write(stage.join(MANIFEST_FILE), serde_json::to_vec(&Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/user1".into(),
        index_directory: "/home/user1/.local/share/snapx/index".into(),
        settings_included: true,
        roots: base_settings_roots(),
        maps_directory: String::new(),
        maps: vec![],
        stores: vec![],
    }).unwrap()).unwrap();
    let settings = root.path().join("config/settings.json");
    write_settings(&settings, &serde_json::json!({"custom_only": "keep"}));
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: index.clone(),
        settings_file: settings.clone(),
        mappings: vec![PathMapping { from: "/home/user1".into(), to: "/home/user2".into() }],
        stores: vec![],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    })
    .unwrap();
    assert!(outcome.backup_directory.is_none());
    let store = Store::open(&index, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 1);
    let saved: Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    assert_eq!(saved["custom_only"], "keep");
    assert_eq!(saved["hotkey"], "<Super>e");
    assert_eq!(saved["roots"][0], "/home/user2/Documents");
    assert_eq!(saved["index_directory"], index.to_string_lossy().as_ref());
}

#[test]
fn sidecars_of_the_replaced_store_are_moved_to_the_backup() {
    let root = setup();
    let (_, settings, archive, restored) = export_fixture(root.path());
    fs::create_dir_all(&restored).unwrap();
    let store = Store::open(&restored, store::MAIN_FILE).unwrap();
    insert_file(&store, "/old/keep.txt", 5);
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    drop(store);
    fs::write(restored.join("index.sqlite-wal"), b"stale").unwrap();
    let stage = root.path().join("stage");
    extract(&archive, &stage).unwrap();
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: restored.clone(),
        settings_file: settings,
        mappings: vec![],
        stores: vec!["main".into()],
        restore_settings: false,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    })
    .unwrap();
    let backup = PathBuf::from(outcome.backup_directory.unwrap());
    assert_eq!(fs::read(backup.join("index.sqlite-wal")).unwrap(), b"stale");
    assert!(!restored.join("index.sqlite-wal").exists());
    let store = Store::open(&restored, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&store), 2);
}

#[test]
fn marker_round_trips_and_clears() {
    let root = setup();
    let path = root.path().join("state/restore-pending.json");
    write_marker(&path, &RestoreOutcome {
        stores: vec!["main".into()],
        backup_directory: Some("/backup".into()),
        settings_restored: true,
        mappings: 1,
        maps: vec![],
        map_backup_directory: None,
        warnings: vec![],
    })
    .unwrap();
    let marker: RestoreMarker = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(marker.stores, vec!["main"]);
    assert_eq!(marker.backup_directory.as_deref(), Some("/backup"));
    fs::remove_file(path).unwrap();
}

#[test]
fn export_without_anything_selected_is_an_error() {
    let root = setup();
    assert!(export(&ExportRequest {
        destination: root.path().join("out.zip"),
        index_directory: root.path().join("missing-index"),
        settings_file: root.path().join("missing-settings.json"),
        stores: vec![],
        include_settings: true,
        include_maps: false,
        maps_directory: None,
    })
    .is_err());
}

#[test]
fn settings_member_without_the_manifest_flag_is_rejected() {
    let root = setup();
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/a".into(),
        index_directory: "/home/a/index".into(),
        settings_included: false,
        roots: vec![],
        maps_directory: String::new(),
        maps: vec![],
        stores: vec![],
    };
    let archive = root.path().join("mismatch.zip");
    write_zip(&archive, &[
        (MANIFEST_FILE, serde_json::to_vec(&manifest).unwrap()),
        (SETTINGS_MEMBER, br#"{"roots":["/docs"]}"#.to_vec()),
    ]);
    assert!(inspect(&archive).is_err());
}

#[test]
fn extract_rejects_a_store_size_that_does_not_match_the_manifest() {
    let root = setup();
    let (_, _, archive, _) = export_fixture(root.path());
    let members = read_zip(&archive);
    let mut manifest: Manifest = serde_json::from_slice(members.iter().find(|(name, _)| name == MANIFEST_FILE).unwrap().1.as_slice()).unwrap();
    manifest.stores[0].bytes += 1;
    let mut rewritten: Vec<(String, Vec<u8>)> = members.into_iter().map(|(name, bytes)| {
        if name == MANIFEST_FILE { (name, serde_json::to_vec(&manifest).unwrap()) } else { (name, bytes) }
    }).collect();
    let path = root.path().join("wrong-size.zip");
    write_zip_owned(&path, &rewritten);
    let stage = root.path().join("stage");
    assert!(extract(&path, &stage).is_err());
    assert!(!stage.exists());
    rewritten.clear();
}

#[test]
fn apply_rolls_the_index_back_when_settings_cannot_be_saved() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = setup();
    let (_, _, archive, restored) = export_fixture(root.path());
    fs::create_dir_all(&restored).unwrap();
    let store = Store::open(&restored, store::MAIN_FILE).unwrap();
    insert_file(&store, "/old/keep.txt", 5);
    drop(store);
    let stage = root.path().join("stage");
    extract(&archive, &stage).unwrap();
    let settings_directory = root.path().join("readonly");
    fs::create_dir_all(&settings_directory).unwrap();
    let settings = settings_directory.join("settings.json");
    write_settings(&settings, &serde_json::json!({"hotkey": "current"}));
    fs::set_permissions(&settings_directory, fs::Permissions::from_mode(0o500)).unwrap();
    let result = apply(&RestoreRequest {
        stage: stage.clone(),
        index_directory: restored.clone(),
        settings_file: settings,
        mappings: vec![],
        stores: vec!["main".into()],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    });
    fs::set_permissions(&settings_directory, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    let store = Store::open(&restored, store::MAIN_FILE).unwrap();
    let paths: Vec<String> = store.db.prepare("SELECT path FROM files").unwrap()
        .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(paths, vec!["/old/keep.txt"]);
    assert!(stage.exists());
}

#[test]
fn replacing_settings_still_keeps_this_machines_index_folder() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let stage = root.path().join("stage");
    make_stage(&stage, store::MAIN_FILE, "main", store::SCHEMA_VERSION, Some(&base_settings()));
    fs::remove_file(stage.join(store::MAIN_FILE)).unwrap();
    fs::write(stage.join(MANIFEST_FILE), serde_json::to_vec(&Manifest {
        format: FORMAT.into(), format_version: FORMAT_VERSION, app_version: "1".into(), created_at: "now".into(),
        source_home: "/home/user1".into(), index_directory: "/home/user1/.local/share/snapx/index".into(),
        settings_included: true, roots: vec![], maps_directory: String::new(), maps: vec![], stores: vec![],
    }).unwrap()).unwrap();
    let settings = root.path().join("settings.json");
    write_settings(&settings, &serde_json::json!({"index_directory": index, "custom": true, "roots": ["/old"]}));
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: index.clone(),
        settings_file: settings.clone(),
        mappings: vec![PathMapping { from: "/home/user1".into(), to: "/home/user2".into() }],
        stores: vec![],
        restore_settings: true,
        merge_settings: false,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    }).unwrap();
    assert!(outcome.settings_restored);
    let saved: Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    assert_eq!(saved["index_directory"], index.to_string_lossy().as_ref());
    assert_eq!(saved["roots"][0], "/home/user2/Documents");
    assert!(saved.get("custom").is_none());
}

#[test]
fn mapping_to_the_root_joins_without_a_double_slash() {
    let mappings = normalize_mappings(&[PathMapping { from: "/mnt/data".into(), to: "/".into() }]).unwrap();
    assert_eq!(map_path("/mnt/data/a/b", &mappings).unwrap(), "/a/b");
    assert_eq!(map_path("/mnt/data", &mappings).unwrap(), "/");
}

#[test]
fn orphan_check_without_an_index_still_reports_configured_roots() {
    let root = setup();
    let present = root.path().join("docs");
    fs::create_dir_all(&present).unwrap();
    let report = check_orphans(&root.path().join("missing-index"), &[present.to_string_lossy().into_owned(), root.path().join("gone").to_string_lossy().into_owned()]).unwrap();
    assert_eq!(report.checked, 0);
    assert!(report.roots[0].present);
    assert!(!report.roots[1].present);
}

#[test]
fn all_orphan_check_includes_code_and_face_stores() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let present = root.path().join("keep.txt");
    fs::write(&present, b"x").unwrap();
    let main = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&main, present.to_str().unwrap(), 1);
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    insert_file(&code, root.path().join("gone/main.rs").to_str().unwrap(), 7);
    let faces = Connection::open(index.join("faces.sqlite")).unwrap();
    let face_path = root.path().join("gone/photo.jpg");
    faces.execute_batch(&format!(
        "CREATE TABLE face_files(path TEXT PRIMARY KEY, kind TEXT NOT NULL, size INTEGER NOT NULL, stamp TEXT NOT NULL, modified REAL NOT NULL, policy TEXT NOT NULL);
         CREATE TABLE face_people(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, name_key TEXT, prototype BLOB NOT NULL);
         CREATE TABLE face_appearances(file TEXT NOT NULL REFERENCES face_files(path) ON DELETE CASCADE,
             person INTEGER NOT NULL REFERENCES face_people(id), location REAL, bounds BLOB NOT NULL, confidence REAL NOT NULL, embedding BLOB NOT NULL);
         INSERT INTO face_files VALUES('{}','image',9,'s',1.0,'photo');", face_path.display()),
    ).unwrap();
    drop(faces);
    let report = check_all_orphans(&index, &[]).unwrap();
    assert_eq!(report.checked, 3);
    assert_eq!(report.found, 1);
    assert_eq!(report.missing, 2);
    assert_eq!(report.missing_bytes, 16);
    assert!(report.missing_folders.iter().any(|folder| folder.path.ends_with("/gone") && folder.files == 2));
}

#[test]
fn clean_missing_removes_code_and_face_rows_too() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    insert_file(&code, root.path().join("gone.rs").to_str().unwrap(), 4);
    drop(code);
    let faces = Connection::open(index.join("faces.sqlite")).unwrap();
    faces.execute_batch(
        "CREATE TABLE face_files(path TEXT PRIMARY KEY, kind TEXT NOT NULL, size INTEGER NOT NULL, stamp TEXT NOT NULL, modified REAL NOT NULL, policy TEXT NOT NULL);
         CREATE TABLE face_people(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, name_key TEXT, prototype BLOB NOT NULL);
         CREATE TABLE face_appearances(file TEXT NOT NULL REFERENCES face_files(path) ON DELETE CASCADE,
             person INTEGER NOT NULL REFERENCES face_people(id), location REAL, bounds BLOB NOT NULL, confidence REAL NOT NULL, embedding BLOB NOT NULL);
         INSERT INTO face_people VALUES(1, 'A', 'a', x'00');
         INSERT INTO face_files VALUES('/gone.jpg','image',9,'s',1.0,'photo');
         INSERT INTO face_appearances VALUES('/gone.jpg',1,0,x'00',0.9,x'00');",
    ).unwrap();
    drop(faces);
    let report = clean_missing(&index).unwrap();
    assert_eq!(report.removed_files, 2);
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    assert_eq!(file_count(&code), 0);
    let faces = Connection::open(index.join("faces.sqlite")).unwrap();
    assert_eq!(faces.query_row("SELECT count(*) FROM face_files", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(faces.query_row("SELECT count(*) FROM face_appearances", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn clean_missing_validates_every_store_before_deleting_anything() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let main = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&main, root.path().join("gone.txt").to_str().unwrap(), 3);
    drop(main);
    fs::write(index.join(store::CODE_FILE), b"not a database").unwrap();
    assert!(clean_missing(&index).is_err());
    let main = Store::open(&index, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&main), 1, "main must not be cleaned when the code store is damaged");
}

#[test]
fn a_settings_member_is_ignored_when_the_manifest_does_not_include_settings() {
    let root = setup();
    let index = root.path().join("restored");
    let stage = root.path().join("stage");
    make_stage(&stage, store::MAIN_FILE, "main", store::SCHEMA_VERSION, None);
    write_settings(&stage.join(SETTINGS_MEMBER), &serde_json::json!({"roots": ["/injected"]}));
    let settings = root.path().join("settings.json");
    write_settings(&settings, &serde_json::json!({"hotkey": "keep"}));
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: index.clone(),
        settings_file: settings.clone(),
        mappings: vec![],
        stores: vec!["main".into()],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    }).unwrap();
    assert!(!outcome.settings_restored);
    let saved: Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], "keep");
    assert!(saved.get("roots").is_none());
    let restored = Store::open(&index, store::MAIN_FILE).unwrap();
    assert_eq!(file_count(&restored), 1);
}

#[test]
fn selected_store_cleaning_and_checking_leave_other_stores_alone() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let main = Store::open(&index, store::MAIN_FILE).unwrap();
    insert_file(&main, root.path().join("main-gone.txt").to_str().unwrap(), 2);
    drop(main);
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    insert_file(&code, root.path().join("code-gone.rs").to_str().unwrap(), 3);
    drop(code);
    let report = check_stores(&index, &[], &["main".into()]).unwrap();
    assert_eq!(report.checked, 1);
    assert_eq!(report.missing, 1);
    let cleaned = clean_stores(&index, &["main".into()]).unwrap();
    assert_eq!(cleaned.removed_files, 1);
    let code = Store::open(&index, store::CODE_FILE).unwrap();
    assert_eq!(file_count(&code), 1);
}

fn write_map(path: &Path, marker: i64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE metadata (name TEXT, value TEXT);").unwrap();
    db.execute("INSERT INTO metadata (name, value) VALUES ('format', 'pbf')", []).unwrap();
    db.execute("INSERT INTO metadata (name, value) VALUES ('json', '{\"vector_layers\":[{\"id\":\"roads\"}]}')", []).unwrap();
    db.execute_batch(&format!("CREATE TABLE payload (value INTEGER); INSERT INTO payload (value) VALUES ({marker});")).unwrap();
}

#[test]
fn maps_round_trip_replaces_packs_and_keeps_previous_files() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let maps = root.path().join("maps");
    write_map(&maps.join("EG.mbtiles"), 1);
    write_map(&maps.join("DE.mbtiles"), 2);
    let areas = maps.join("areas");
    fs::create_dir_all(&areas).unwrap();
    fs::write(areas.join("area-0000000000000001.mbtiles"), b"cache").unwrap();
    let destination = root.path().join("backups/with-maps.snapxbackup");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let outcome = export(&ExportRequest {
        destination: destination.clone(),
        index_directory: index.clone(),
        settings_file: root.path().join("config/settings.json"),
        stores: vec![],
        include_settings: false,
        include_maps: true,
        maps_directory: Some(maps.clone()),
    }).unwrap();
    assert_eq!(outcome.manifest.maps.len(), 2);
    let names = read_zip(&destination).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
    assert!(names.contains(&"maps/EG.mbtiles".into()));
    assert!(names.contains(&"maps/DE.mbtiles".into()));
    assert!(!names.iter().any(|name| name.starts_with("maps/areas/")));

    let stage = root.path().join("stage");
    extract_with(&destination, &stage, false).unwrap();
    assert!(!stage.join("maps/EG.mbtiles").exists());
    extract_maps(&destination, &stage).unwrap();
    assert!(stage.join("maps/EG.mbtiles").exists());

    let target = root.path().join("target-maps");
    fs::create_dir_all(&target).unwrap();
    write_map(&target.join("EG.mbtiles"), 9);
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: index,
        settings_file: root.path().join("config/settings.json"),
        mappings: vec![],
        stores: vec![],
        restore_settings: false,
        merge_settings: true,
        restore_maps: true,
        maps_directory: Some(target.clone()),
        marker: None,
    }).unwrap();
    assert_eq!(outcome.maps, vec!["DE".to_owned(), "EG".to_owned()]);
    assert_eq!(fs::read(target.join("EG.mbtiles")).unwrap(), fs::read(maps.join("EG.mbtiles")).unwrap());
    let previous = PathBuf::from(outcome.map_backup_directory.expect("previous map folder"));
    assert!(previous.join("EG.mbtiles").exists());
    assert!(!previous.join("DE.mbtiles").exists());
}

#[test]
fn map_restore_can_be_skipped() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let maps = root.path().join("maps");
    write_map(&maps.join("EG.mbtiles"), 1);
    let destination = root.path().join("backups/with-maps.snapxbackup");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    export(&ExportRequest {
        destination: destination.clone(),
        index_directory: index.clone(),
        settings_file: root.path().join("config/settings.json"),
        stores: vec![],
        include_settings: false,
        include_maps: true,
        maps_directory: Some(maps),
    }).unwrap();
    let stage = root.path().join("stage");
    extract(&destination, &stage).unwrap();
    let target = root.path().join("target-maps");
    fs::create_dir_all(&target).unwrap();
    write_map(&target.join("EG.mbtiles"), 9);
    let before = fs::read(target.join("EG.mbtiles")).unwrap();
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: index,
        settings_file: root.path().join("config/settings.json"),
        mappings: vec![],
        stores: vec![],
        restore_settings: false,
        merge_settings: true,
        restore_maps: false,
        maps_directory: Some(target.clone()),
        marker: None,
    }).unwrap();
    assert!(outcome.maps.is_empty());
    assert_eq!(fs::read(target.join("EG.mbtiles")).unwrap(), before);
}

#[test]
fn tampered_map_is_rejected_before_publication() {
    let root = setup();
    let index = root.path().join("index");
    fs::create_dir_all(&index).unwrap();
    let maps = root.path().join("maps");
    write_map(&maps.join("EG.mbtiles"), 1);
    let destination = root.path().join("backups/with-maps.snapxbackup");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    export(&ExportRequest {
        destination: destination.clone(),
        index_directory: index.clone(),
        settings_file: root.path().join("config/settings.json"),
        stores: vec![],
        include_settings: false,
        include_maps: true,
        maps_directory: Some(maps),
    }).unwrap();
    let stage = root.path().join("stage");
    extract(&destination, &stage).unwrap();
    let staged_map = stage.join("maps/EG.mbtiles");
    let mut tampered = fs::read(&staged_map).unwrap();
    tampered[0] ^= 0xff;
    fs::write(&staged_map, tampered).unwrap();
    let target = root.path().join("target-maps");
    let error = apply(&RestoreRequest {
        stage,
        index_directory: index,
        settings_file: root.path().join("config/settings.json"),
        mappings: vec![],
        stores: vec![],
        restore_settings: false,
        merge_settings: true,
        restore_maps: true,
        maps_directory: Some(target.clone()),
        marker: None,
    }).unwrap_err();
    assert!(format!("{error:#}").contains("changed after it was extracted"));
    assert!(!target.join("EG.mbtiles").exists());
}

#[test]
fn format_v1_backup_still_restores_settings() {
    let root = setup();
    let archive = root.path().join("v1.snapxbackup");
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: 1,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/user1".into(),
        index_directory: "/home/user1/.local/share/snapx/index".into(),
        maps_directory: String::new(),
        settings_included: true,
        roots: vec![],
        stores: vec![],
        maps: vec![],
    };
    write_zip(&archive, &[
        (MANIFEST_FILE, serde_json::to_vec(&manifest).unwrap()),
        (SETTINGS_MEMBER, serde_json::to_vec(&serde_json::json!({"hotkey": "backup", "roots": []})).unwrap()),
    ]);
    assert_eq!(inspect(&archive).unwrap().manifest.format_version, 1);
    let stage = root.path().join("stage");
    extract(&archive, &stage).unwrap();
    let settings = root.path().join("config/settings.json");
    write_settings(&settings, &serde_json::json!({"custom": "keep"}));
    let outcome = apply(&RestoreRequest {
        stage,
        index_directory: root.path().join("index"),
        settings_file: settings.clone(),
        mappings: vec![],
        stores: vec![],
        restore_settings: true,
        merge_settings: true,
        restore_maps: false,
        maps_directory: None,
        marker: None,
    }).unwrap();
    assert!(outcome.settings_restored);
    let saved: Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], "backup");
    assert_eq!(saved["custom"], "keep");
}

#[test]
fn map_member_names_and_unknown_map_files_are_rejected() {
    let root = setup();
    let archive = root.path().join("bad-map.snapxbackup");
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/user1".into(),
        index_directory: "/home/user1/.local/share/snapx/index".into(),
        maps_directory: String::new(),
        settings_included: false,
        roots: vec![],
        stores: vec![],
        maps: vec![MapSummary { code: "EG".into(), file: "maps/../EG.mbtiles".into(), bytes: 1, sha256: "0".repeat(64) }],
    };
    write_zip(&archive, &[(MANIFEST_FILE, serde_json::to_vec(&manifest).unwrap())]);
    assert!(inspect(&archive).is_err());

    let maps = root.path().join("maps");
    fs::create_dir_all(&maps).unwrap();
    fs::write(maps.join("EG.mbtiles"), b"not a map").unwrap();
    let destination = root.path().join("backups/not-a-map.snapxbackup");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    assert!(export(&ExportRequest {
        destination: destination.clone(),
        index_directory: root.path().join("index"),
        settings_file: root.path().join("config/settings.json"),
        stores: vec![],
        include_settings: false,
        include_maps: true,
        maps_directory: Some(maps),
    }).is_err());
}

fn base_settings_roots() -> Vec<String> {
    vec!["/home/user1/Documents".into(), "/home/user1/Pictures".into()]
}

fn make_stage(stage: &Path, file: &str, key: &str, schema: i64, settings: Option<&Value>) -> Manifest {
    fs::create_dir_all(stage).unwrap();
    let source = stage.join("source.sqlite");
    let store = Store::open(&stage, "source.sqlite").unwrap();
    insert_file(&store, "/home/user1/Documents/one.txt", 1);
    store.db.execute_batch(&format!("PRAGMA user_version = {schema};")).unwrap();
    drop(store);
    let db = stage.join(file);
    fs::rename(&source, &db).unwrap();
    let bytes = fs::metadata(&db).unwrap().len();
    let manifest = Manifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        app_version: "1".into(),
        created_at: "now".into(),
        source_home: "/home/user1".into(),
        index_directory: "/home/user1/.local/share/snapx/index".into(),
        settings_included: settings.is_some(),
        roots: settings.map(settings_roots).unwrap_or_default(),
        maps_directory: String::new(),
        maps: vec![],
        stores: vec![StoreSummary {
            key: key.into(),
            file: file.into(),
            schema,
            bytes,
            rows: 1,
            sha256: sha256_file(&db).unwrap(),
        }],
    };
    if let Some(settings) = settings {
        write_settings(&stage.join(SETTINGS_MEMBER), settings);
    }
    fs::write(stage.join(MANIFEST_FILE), serde_json::to_vec(&manifest).unwrap()).unwrap();
    manifest
}

fn write_zip(path: &Path, members: &[(&str, Vec<u8>)]) {
    let members: Vec<(String, Vec<u8>)> = members.iter().map(|(name, bytes)| ((*name).into(), bytes.clone())).collect();
    write_zip_owned(path, &members);
}

fn file_count(store: &Store) -> i64 {
    store.db.query_row("SELECT count(*) FROM files", [], |row| row.get(0)).unwrap()
}

fn write_zip_owned(path: &Path, members: &[(String, Vec<u8>)]) {
    let file = File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, bytes) in members {
        zip.start_file(name.as_str(), options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn read_zip(path: &Path) -> Vec<(String, Vec<u8>)> {
    let file = File::open(path).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    let names: Vec<String> = zip.file_names().collect::<Result<Vec<_>, _>>().unwrap()
        .into_iter().map(|name| name.into_owned()).collect();
    let mut members = Vec::new();
    for name in names {
        let mut entry = zip.by_name(&name).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        members.push((name, bytes));
    }
    members
}
