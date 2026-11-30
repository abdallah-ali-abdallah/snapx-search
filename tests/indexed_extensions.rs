use std::{cell::Cell, collections::HashSet};

use rusqlite::params;
use snapx::{
    model::FileKind,
    protocol::SearchScope,
    search_filters::{DateRange, FilterSpec, SizeRange},
    searcher::{SearchEligibility, Searcher},
    store::{Store, MAIN_FILE},
};

fn add(store: &Store, id: i64, path: &str, kind: FileKind, size: i64, modified: f64) {
    store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,?3,?4,?5,0,0,'pending')", params![id,path,kind.as_str(),size,modified]).unwrap();
}

#[test]
fn actual_index_scan_covers_all_kinds_without_fts_vectors_or_live_files() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    for (id, (kind, extension)) in FileKind::ALL
        .into_iter()
        .zip(["PNG", "JPEG", "PDF", "CUSTOM", "FLAC", "MKV", "RS", "MD"])
        .enumerate()
    {
        add(
            &store,
            id as i64 + 1,
            &format!("/missing/{id}.{extension}"),
            kind,
            id as i64 + 10,
            id as f64,
        );
    }
    add(&store, 90, "/missing/duplicate.pdf", FileKind::Pdf, 1, 1.);
    add(&store, 91, "/missing/README", FileKind::Doc, 1, 1.);
    let mut searcher = Searcher::new(store, false).unwrap();
    searcher
        .store
        .db
        .execute_batch("DROP TABLE fts; DROP TABLE segments")
        .unwrap();
    let all = SearchEligibility::default();
    assert_eq!(
        searcher.available_extensions(None, &all).unwrap(),
        ["custom", "flac", "jpeg", "md", "mkv", "pdf", "png", "rs"]
    );
    assert!(!searcher.vectors_loaded());
    assert!(searcher
        .available_extensions(Some(&HashSet::new()), &all)
        .unwrap()
        .is_empty());
    assert_eq!(
        searcher
            .available_extensions(
                Some(&HashSet::from([FileKind::Audio, FileKind::Video])),
                &all
            )
            .unwrap(),
        ["flac", "mkv"]
    );
    assert!(searcher.store.db.is_autocommit());
}

#[test]
fn extension_scan_intersects_scope_skips_reincluded_folder_metadata_and_excluded_types() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    for (id, path, kind, size, modified) in [
        (1, "/Work/a.PDF", FileKind::Pdf, 10, 3600.),
        (2, "/Work/b.TXT", FileKind::Doc, 20, 3600.),
        (3, "/Work/private/hidden.SECRET", FileKind::Doc, 20, 3600.),
        (4, "/Work/private/chosen/open.CSV", FileKind::Doc, 20, 3600.),
        (5, "/Workshop/decoy.BAD", FileKind::Doc, 20, 3600.),
        (6, "/Work/old.OLD", FileKind::Doc, 20, -1.),
        (7, "/Work/small.SMALL", FileKind::Doc, 1, 3600.),
    ] {
        add(&store, id, path, kind, size, modified);
    }
    let mut searcher = Searcher::new(store, false).unwrap();
    let mut eligibility = SearchEligibility {
        scope: Some(SearchScope {
            roots: vec!["/Work".into(), "/Work/private/chosen".into()],
            skipped: vec!["/Work/private".into()],
            types: vec!["PDF".into()],
            ..Default::default()
        }),
        filters: FilterSpec {
            folders: Some(vec!["/Work".into()]),
            size: Some(SizeRange {
                min_bytes: Some(10),
                max_bytes: Some(20),
            }),
            modified: Some(DateRange {
                from: Some("1970-01-01T00:00:00Z".into()),
                before: Some("1970-01-02T00:00:00Z".into()),
            }),
            ..Default::default()
        },
    };
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["csv", "txt"]
    );
    assert!(searcher
        .available_extensions(Some(&HashSet::from([FileKind::Pdf])), &eligibility)
        .unwrap()
        .is_empty());
    eligibility.filters.folders = Some(vec![]);
    assert!(searcher
        .available_extensions(None, &eligibility)
        .unwrap()
        .is_empty());
    eligibility.filters = FilterSpec::default();
    eligibility.scope = Some(SearchScope::default());
    assert!(searcher
        .available_extensions(None, &eligibility)
        .unwrap()
        .is_empty());
}

#[test]
fn extension_scan_sees_writer_revisions_and_does_not_retain_rolled_back_snapshots() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    add(&store, 1, "/Work/a.TXT", FileKind::Doc, 10, 0.);
    let mut searcher = Searcher::new(store, false).unwrap();
    let eligibility = SearchEligibility {
        filters: FilterSpec {
            folders: Some(vec!["/Work".into()]),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["txt"]
    );
    let other = rusqlite::Connection::open(directory.path().join(MAIN_FILE)).unwrap();
    other
        .execute(
            "UPDATE files SET path='/Work/a.PDF',kind='pdf' WHERE id=1",
            [],
        )
        .unwrap();
    // Cross-connection commits are the serve refresher's job; a standalone searcher refreshes here.
    searcher.reload_if_changed().unwrap();
    assert_eq!(
        searcher
            .available_extensions(Some(&HashSet::from([FileKind::Pdf])), &eligibility)
            .unwrap(),
        ["pdf"]
    );
    searcher
        .store
        .db
        .execute_batch("BEGIN; UPDATE files SET path='/Work/temporary.CSV' WHERE id=1")
        .unwrap();
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["csv"]
    );
    assert!(!searcher.store.db.is_autocommit());
    searcher.store.db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["pdf"]
    );
    let invalid = SearchEligibility {
        filters: FilterSpec {
            version: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(searcher.available_extensions(None, &invalid).is_err());
    assert!(searcher.store.db.is_autocommit());
}

thread_local! { static FILE_SELECTS: Cell<usize> = const { Cell::new(0) }; }
fn count_file_reads(event: rusqlite::trace::TraceEvent<'_>) {
    if matches!(event,rusqlite::trace::TraceEvent::Stmt(_,sql) if sql.contains("FROM files")) {
        FILE_SELECTS.with(|count| count.set(count.get() + 1));
    }
}

#[test]
fn warm_facets_reuse_cached_maps_while_kinds_filters_and_external_inserts_refresh_results() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    add(&store, 1, "/Work/a.TXT", FileKind::Doc, 10, 0.);
    add(&store, 2, "/Work/b.PDF", FileKind::Pdf, 20, 0.);
    add(&store, 3, "/Other/c.CSV", FileKind::Doc, 30, 0.);
    let mut searcher = Searcher::new(store, false).unwrap();
    searcher.store.db.trace_v2(
        rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
        Some(count_file_reads),
    );
    FILE_SELECTS.with(|count| count.set(0));
    let mut eligibility = SearchEligibility {
        filters: FilterSpec {
            folders: Some(vec!["/Work".into()]),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["pdf", "txt"]
    );
    let cold_reads = FILE_SELECTS.with(Cell::get);
    assert!(cold_reads > 0);
    for _ in 0..5 {
        assert_eq!(
            searcher.available_extensions(None, &eligibility).unwrap(),
            ["pdf", "txt"]
        );
    }
    assert_eq!(
        FILE_SELECTS.with(Cell::get),
        cold_reads,
        "Warm facets must not query indexed filenames or rescan files"
    );
    assert_eq!(
        searcher
            .available_extensions(Some(&HashSet::from([FileKind::Doc])), &eligibility)
            .unwrap(),
        ["txt"]
    );
    assert_eq!(
        searcher
            .available_extensions(Some(&HashSet::from([FileKind::Pdf])), &eligibility)
            .unwrap(),
        ["pdf"]
    );
    assert_eq!(
        FILE_SELECTS.with(Cell::get),
        cold_reads,
        "Changing only kinds can reuse metadata maps and eligible IDs"
    );
    eligibility.filters.size = Some(SizeRange {
        min_bytes: Some(20),
        max_bytes: None,
    });
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["pdf"]
    );
    let other = Store::open(directory.path(), MAIN_FILE).unwrap();
    add(&other, 4, "/Work/new.FLAC", FileKind::Audio, 40, 0.);
    searcher.reload_if_changed().unwrap();
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["flac", "pdf"]
    );
    eligibility.filters.folders = Some(vec!["/Other".into()]);
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["csv"]
    );
    searcher.reload().unwrap();
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        ["csv"]
    );
}

#[test]
fn deletion_and_same_id_reinsertion_replace_old_cached_facets_for_each_writer() {
    for external in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path(), MAIN_FILE).unwrap();
        add(&store, 1, "/Work/a.TXT", FileKind::Doc, 10, 0.);
        let mut searcher = Searcher::new(store, false).unwrap();
        let eligibility = SearchEligibility::default();
        assert_eq!(
            searcher.available_extensions(None, &eligibility).unwrap(),
            ["txt"]
        );
        let other =
            external.then(|| rusqlite::Connection::open(directory.path().join(MAIN_FILE)).unwrap());
        other
            .as_ref()
            .unwrap_or(&searcher.store.db)
            .execute("DELETE FROM files WHERE id=1", [])
            .unwrap();
        searcher.reload_if_changed().unwrap();
        assert!(searcher
            .available_extensions(None, &eligibility)
            .unwrap()
            .is_empty());
        other.as_ref().unwrap_or(&searcher.store.db).execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(1,'/Work/new.PDF','pdf',20,1,0,0,'done')",[]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(
            searcher.available_extensions(None, &eligibility).unwrap(),
            ["pdf"]
        );
        assert!(searcher
            .available_extensions(Some(&HashSet::from([FileKind::Doc])), &eligibility)
            .unwrap()
            .is_empty());
        assert_eq!(
            searcher
                .available_extensions(Some(&HashSet::from([FileKind::Pdf])), &eligibility)
                .unwrap(),
            ["pdf"]
        );
    }
}
