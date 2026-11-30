use std::path::{Path, PathBuf};

use snapx::indexer::Indexer;
use snapx::location_index::{self, LocationBackfill};
use snapx::model::{IndexOptions, Modality, SegmentKind};
use snapx::store::{Store, MAIN_FILE, SCHEMA_VERSION};

const GPS_IMAGE: &[u8] = include_bytes!("../../../tests/fixtures/image-exif-gps.jpg");
const PLAIN_IMAGE: &[u8] = include_bytes!("../../../tests/reference/screen.png");

struct Setup {
    _temp: tempfile::TempDir,
    root: PathBuf,
    index: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("photos");
        std::fs::create_dir(&root).unwrap();
        let index = temp.path().join("index");
        Self { _temp: temp, root, index }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn indexer(&self) -> Indexer {
        let store = Store::open(&self.index, MAIN_FILE).unwrap();
        Indexer::new(store, IndexOptions::default(), Box::new(|| unreachable!("GPS requires no embedder"))).unwrap()
    }

    fn sync(&self, indexer: &mut Indexer) {
        indexer.sync(&[self.root.clone()]).unwrap();
    }

    fn backfill(&self, indexer: &Indexer) {
        let mut after = 0;
        while indexer.backfill_locations(&mut after, 1, None, &mut || false).unwrap() != 0 {}
    }
}

fn gps(store: &Store, path: &Path) -> Option<(Option<f64>, Option<f64>, String)> {
    use rusqlite::OptionalExtension;
    store.db.query_row(
        "SELECT g.latitude, g.longitude, g.status FROM file_gps g JOIN files f ON f.id = g.file_id WHERE f.path = ?",
        [path.to_string_lossy().as_ref()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional().unwrap()
}

fn rtree_count(store: &Store) -> i64 {
    store.db.query_row("SELECT count(*) FROM file_gps_rtree", [], |r| r.get(0)).unwrap()
}

#[test]
fn additive_upgrade_preserves_vectors_and_backfills_without_embedding() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let plain = s.file("plain.png", PLAIN_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let file = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()
        .into_iter().find(|f| f.path == path.to_string_lossy()).unwrap();
    indexer.store.add_segment(file.id, SegmentKind::Chunk, Modality::Text, Some(0.0), None,
        Some("retained"), Some("retained"), Some(&[1.0, 0.0])).unwrap();
    indexer.store.finish(file.id, "done", None, &Default::default()).unwrap();
    let vector: Vec<u8> = indexer.store.db.query_row(
        "SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL", [file.id], |r| r.get(0)).unwrap();
    // Recreate the on-disk shape of an older v5 index, not an older incompatible schema.
    indexer.store.db.execute_batch("DROP TRIGGER files_invalidate_gps; DROP TABLE file_gps; DROP TABLE file_gps_rtree;").unwrap();
    drop(indexer);

    let mut indexer = s.indexer();
    assert_eq!(indexer.store.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    assert_eq!(indexer.store.db.query_row("SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL",
        [file.id], |r| r.get::<_, Vec<u8>>(0)).unwrap(), vector);
    s.sync(&mut indexer);
    s.backfill(&indexer);
    let (lat, lon, status) = gps(&indexer.store, &path).unwrap();
    assert_eq!(status, "ok");
    assert!((lat.unwrap() - 30.0866666667).abs() < 1e-6);
    assert!((lon.unwrap() - 31.25).abs() < 1e-6);
    assert_eq!(gps(&indexer.store, &plain), Some((None, None, "none".into())));
    assert_eq!(rtree_count(&indexer.store), 1);
    let mut after = 0;
    assert_eq!(indexer.backfill_locations(&mut after, 10, None, &mut || false).unwrap(), 0);
}

#[test]
fn previous_gps_extraction_is_searchable_and_rechecked_in_background() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    indexer.store.db.execute(
        "INSERT INTO file_gps(file_id,latitude,longitude,size,mtime,version,status)
         SELECT id,30.0866666667,31.25,size,mtime,1,'ok' FROM files WHERE path=?",
        [path.to_string_lossy().as_ref()],
    ).unwrap();
    let mut searcher = snapx::searcher::Searcher::new(Store::open(&s.index, MAIN_FILE).unwrap(), false).unwrap();
    let places = snapx::place_search::resolve_exact("Cairo, Egypt");
    let (hits, _) = searcher.search_places(&places, None, None, 0, 10, &Default::default()).unwrap();
    assert_eq!(hits.len(), 1, "previously valid GPS must remain searchable during upgrade");
    drop(searcher);
    let mut after = 0;
    assert_eq!(indexer.backfill_locations(&mut after, 10, None, &mut || false).unwrap(), 0,
        "valid existing GPS does not need to be read again");

    indexer.store.db.execute("UPDATE file_gps SET latitude=NULL,longitude=NULL,status='none' WHERE version=1", []).unwrap();
    s.backfill(&indexer);
    let (latitude, longitude, status) = gps(&indexer.store, &path).unwrap();
    assert_eq!(status, "ok");
    assert!((latitude.unwrap() - 30.0866666667).abs() < 1e-6);
    assert!((longitude.unwrap() - 31.25).abs() < 1e-6);
    assert_eq!(indexer.store.db.query_row("SELECT version FROM file_gps", [], |row| row.get::<_, i64>(0)).unwrap(), location_index::VERSION);
    let mut after = 0;
    assert_eq!(indexer.backfill_locations(&mut after, 10, None, &mut || false).unwrap(), 0);
}

#[test]
fn remount_and_small_timestamp_drift_keep_searchable_content() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let file = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap().remove(0);
    indexer.store.add_segment(file.id, SegmentKind::Chunk, Modality::Text, Some(0.0), None,
        Some("cherishedphoto"), Some("cherishedphoto"), Some(&[1.0, 0.0])).unwrap();
    let mut info = snapx::store::Info::new();
    info.insert("camera".into(), "retained".into());
    indexer.store.finish(file.id, "done", None, &info).unwrap();
    let vector: Vec<u8> = indexer.store.db.query_row(
        "SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL", [file.id], |r| r.get(0)).unwrap();
    s.backfill(&indexer);

    // Model an index from an earlier boot: the inode and file bytes did not change,
    // but the mount device number and sub-millisecond timestamp representation did.
    indexer.store.db.execute("UPDATE files SET device = device + 1000, mtime = mtime - 0.0005 WHERE id = ?", [file.id]).unwrap();
    let summary = indexer.sync(&[s.root.clone()]).unwrap();
    assert_eq!(summary.changed, 0);
    assert!(summary.queued.is_empty());
    let row = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap().remove(0);
    assert_eq!(row.state, "done");
    assert_eq!((row.device, row.mtime), (file.device, file.mtime));
    assert_eq!(indexer.store.info(file.id).unwrap().get("camera").map(String::as_str), Some("retained"));
    assert_eq!(indexer.store.db.query_row("SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL",
        [file.id], |r| r.get::<_, Vec<u8>>(0)).unwrap(), vector);
    assert_eq!(indexer.store.db.query_row("SELECT count(*) FROM fts WHERE fts MATCH 'cherishedphoto'",
        [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    s.backfill(&indexer);
    assert_eq!(gps(&indexer.store, &path).unwrap().2, "ok");
}

#[test]
fn standalone_backfill_reconciles_remount_without_reindexing() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let file = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap().remove(0);
    indexer.store.add_segment(file.id, SegmentKind::Chunk, Modality::Text, Some(0.0), None,
        Some("cherishedphoto"), Some("cherishedphoto"), Some(&[1.0, 0.0])).unwrap();
    indexer.store.finish(file.id, "done", None, &Default::default()).unwrap();
    let vector: Vec<u8> = indexer.store.db.query_row(
        "SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL", [file.id], |r| r.get(0)).unwrap();
    indexer.store.db.execute("UPDATE files SET device = device + 1000, mtime = mtime - 0.0005 WHERE id = ?", [file.id]).unwrap();
    // Existing GPS is consistent with the old database row, as it would be after a remount.
    indexer.store.db.execute(
        "INSERT INTO file_gps(file_id,latitude,longitude,size,mtime,version,status)
         SELECT id,30.0866666667,31.25,size,mtime,1,'ok' FROM files WHERE id = ?", [file.id]).unwrap();
    let mut worker = LocationBackfill::open(&s.index, &[s.root.clone()], &IndexOptions::default()).unwrap();
    while worker.process_batch(1, &mut || false).unwrap() != 0 {}
    let row = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap().remove(0);
    assert_eq!(row.state, "done");
    assert_eq!((row.device, row.mtime), (file.device, file.mtime));
    assert_eq!(indexer.store.db.query_row("SELECT vec FROM segments WHERE file = ? AND vec IS NOT NULL",
        [file.id], |r| r.get::<_, Vec<u8>>(0)).unwrap(), vector);
    assert_eq!(indexer.store.db.query_row("SELECT count(*) FROM fts WHERE fts MATCH 'cherishedphoto'",
        [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(gps(&indexer.store, &path).unwrap().2, "ok");
    assert_eq!(rtree_count(&indexer.store), 1);
}

#[test]
fn replacing_a_file_with_the_same_size_and_timestamp_still_reindexes_it() {
    use std::os::unix::fs::MetadataExt;

    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let file = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap().remove(0);
    indexer.store.add_segment(file.id, SegmentKind::Chunk, Modality::Text, Some(0.0), None,
        Some("oldcontent"), Some("oldcontent"), Some(&[1.0, 0.0])).unwrap();
    indexer.store.finish(file.id, "done", None, &Default::default()).unwrap();
    s.backfill(&indexer);

    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::rename(&path, s._temp.path().join("original.jpg")).unwrap();
    std::fs::write(&path, GPS_IMAGE).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified)).unwrap();
    assert_ne!(std::fs::metadata(&path).unwrap().ino(), file.inode);
    assert_eq!(indexer.sync(&[s.root.clone()]).unwrap().changed, 1);
    assert_eq!(indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()[0].state, "pending");
    assert_eq!(indexer.store.db.query_row("SELECT count(*) FROM fts WHERE fts MATCH 'oldcontent'",
        [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(gps(&indexer.store, &path), None);
}

#[test]
fn real_changes_invalidate_atomically_moves_preserve_and_deletes_cascade() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    s.backfill(&indexer);
    let id = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()[0].id;
    let moved = s.root.join("renamed.jpg");
    std::fs::rename(&path, &moved).unwrap();
    s.sync(&mut indexer);
    assert_eq!(indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()[0].id, id);
    assert_eq!(gps(&indexer.store, &moved).unwrap().2, "ok");
    assert_eq!(rtree_count(&indexer.store), 1);

    // Invalidation and the source update belong to the same SQLite transaction.
    let result: anyhow::Result<()> = indexer.store.transaction(|| {
        indexer.store.db.execute("UPDATE files SET size = size + 1 WHERE id = ?", [id])?;
        assert_eq!(gps(&indexer.store, &moved), None);
        assert_eq!(rtree_count(&indexer.store), 0);
        anyhow::bail!("rollback")
    });
    assert!(result.is_err());
    assert_eq!(gps(&indexer.store, &moved).unwrap().2, "ok");
    assert_eq!(rtree_count(&indexer.store), 1);
    std::fs::write(&moved, PLAIN_IMAGE).unwrap();
    s.sync(&mut indexer);
    assert_eq!(gps(&indexer.store, &moved), None);
    assert_eq!(rtree_count(&indexer.store), 0);
    s.backfill(&indexer);
    assert_eq!(gps(&indexer.store, &moved), Some((None, None, "none".into())));

    std::fs::write(&moved, GPS_IMAGE).unwrap();
    s.sync(&mut indexer);
    s.backfill(&indexer);
    assert_eq!(rtree_count(&indexer.store), 1);
    std::fs::remove_file(&moved).unwrap();
    s.sync(&mut indexer);
    assert_eq!(rtree_count(&indexer.store), 0);
    assert_eq!(indexer.store.db.query_row("SELECT count(*) FROM file_gps", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn malformed_coordinates_and_stale_sources_never_reach_rtree() {
    let s = Setup::new();
    let mut bad = GPS_IMAGE.to_vec();
    // GPS latitude degrees in the fixture's big-endian EXIF rational: 91 degrees is invalid.
    bad[0xa3] = 91;
    let malformed = s.file("bad.jpg", &bad);
    let changed = s.file("changed.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let old = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()
        .into_iter().find(|f| f.path == changed.to_string_lossy()).unwrap();
    std::fs::write(&changed, PLAIN_IMAGE).unwrap();
    assert!(!location_index::index_file(&indexer.store, &old).unwrap());
    s.backfill(&indexer);
    assert_eq!(gps(&indexer.store, &changed), None);
    assert_eq!(gps(&indexer.store, &malformed), Some((None, None, "none".into())));
    assert_eq!(rtree_count(&indexer.store), 0);
    s.sync(&mut indexer);
    s.backfill(&indexer);
    assert_eq!(gps(&indexer.store, &changed), Some((None, None, "none".into())));
}

#[test]
fn changes_and_cancellation_during_extraction_are_not_published() {
    let s = Setup::new();
    let path = s.file("photo.jpg", GPS_IMAGE);
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let mut calls = 0;
    let mut after = 0;
    indexer.backfill_locations(&mut after, 1, None, &mut || {
        calls += 1;
        if calls == 3 {
            // This callback runs after metadata was read, immediately before publication.
            std::fs::write(&path, PLAIN_IMAGE).unwrap();
        }
        false
    }).unwrap();
    assert_eq!(gps(&indexer.store, &path), None);
    assert_eq!(rtree_count(&indexer.store), 0);

    std::fs::write(&path, GPS_IMAGE).unwrap();
    s.sync(&mut indexer);
    let other = Store::open(&s.index, MAIN_FILE).unwrap();
    let id = indexer.store.files_under(&[s.root.to_string_lossy().into_owned()]).unwrap()[0].id;
    let mut after = 0;
    let mut calls = 0;
    indexer.backfill_locations(&mut after, 1, None, &mut || {
        calls += 1;
        if calls == 3 {
            // Another index connection wins after the read; the conditional write must lose.
            other.db.execute("UPDATE files SET mtime = mtime + 1 WHERE id = ?", [id]).unwrap();
        }
        false
    }).unwrap();
    assert_eq!(gps(&indexer.store, &path), None);
    assert_eq!(rtree_count(&indexer.store), 0);

    s.sync(&mut indexer);
    let mut after = 0;
    let mut calls = 0;
    indexer.backfill_locations(&mut after, 1, None, &mut || {
        calls += 1;
        calls == 3
    }).unwrap();
    assert_eq!(gps(&indexer.store, &path), None);
    assert_eq!(rtree_count(&indexer.store), 0);
}


#[test]
fn standalone_respects_scope_selection_cancellation_and_locking() {
    let s = Setup::new();
    let included = s.file("photo.jpg", GPS_IMAGE);
    let excluded_dir = s.root.join("private");
    std::fs::create_dir(&excluded_dir).unwrap();
    let excluded = excluded_dir.join("private.jpg");
    std::fs::write(&excluded, GPS_IMAGE).unwrap();
    let mut indexer = s.indexer();
    s.sync(&mut indexer);
    let mut options = IndexOptions::default();
    options.excluded_folders.push(excluded_dir.to_string_lossy().into_owned());
    let mut worker = LocationBackfill::open(&s.index, &[s.root.clone()], &options).unwrap();
    assert!(LocationBackfill::open(&s.index, &[s.root.clone()], &options).is_err());
    assert_eq!(worker.process_batch(1, &mut || true).unwrap(), 0);
    while worker.process_batch(1, &mut || false).unwrap() != 0 {}
    assert_eq!(gps(&indexer.store, &included).unwrap().2, "ok");
    assert_eq!(gps(&indexer.store, &excluded), None);
    assert_eq!(rtree_count(&indexer.store), 1);
    drop(worker);
    std::fs::rename(&s.root, s.root.with_extension("offline")).unwrap();
    let mut worker = LocationBackfill::open(&s.index, &[s.root.clone()], &options).unwrap();
    while worker.process_batch(10, &mut || false).unwrap() != 0 {}
    assert_eq!(gps(&indexer.store, &included).unwrap().2, "ok");
    assert_eq!(rtree_count(&indexer.store), 1);
}

#[test]
fn direct_cli_backfill_only_reads_the_requested_root() {
    let s = Setup::new();
    let included = s.file("selected.jpg", GPS_IMAGE);
    let other_root = s._temp.path().join("other");
    std::fs::create_dir(&other_root).unwrap();
    let outside = other_root.join("outside.jpg");
    std::fs::write(&outside, GPS_IMAGE).unwrap();
    let mut indexer = s.indexer();
    indexer.sync(&[s.root.clone(), other_root]).unwrap();
    drop(indexer);

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_snapx"))
        .env("SNAPX_ROOT", s._temp.path().join("profile"))
        .arg("index").arg("--index").arg(&s.index).arg("--limit").arg("0").arg(&s.root)
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let store = Store::open(&s.index, MAIN_FILE).unwrap();
    assert_eq!(gps(&store, &included).unwrap().2, "ok");
    assert_eq!(gps(&store, &outside), None);
}
