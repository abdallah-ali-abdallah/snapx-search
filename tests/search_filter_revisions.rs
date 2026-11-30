//! Regression contracts for cached eligibility and bounded new filter inputs.
//! All paths and indexes are synthetic and confined to each test's temporary directory.

use std::{
    collections::HashSet,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use rusqlite::{params, Connection};
use snapx::{
    model::FileKind,
    protocol::SearchScope,
    search_filters::{normalize_datetime, parse_bytes, DateRange, FilterSpec, SizeRange},
    searcher::{SearchEligibility, Searcher},
    store::{Store, MAIN_FILE},
};

const FIRST_DAY: f64 = 1_767_225_600.; // 2026-01-01T00:00:00Z
const LATER_DAY: f64 = FIRST_DAY + 2. * 86_400.;

struct Fixture {
    directory: tempfile::TempDir,
    first: PathBuf,
    second: PathBuf,
    searcher: Searcher,
}

fn insert(db: &Connection, id: i64, path: &Path, kind: FileKind, size: i64, modified: f64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"needle").unwrap();
    db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,?3,?4,?5,0,0,'done')", params![id, path.to_str().unwrap(), kind.as_str(), size, modified]).unwrap();
    db.execute(
        "INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none','needle')",
        [id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','needle','needle')",
        [id],
    )
    .unwrap();
}

fn fixture(with_second: bool) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    // Index mutations below use raw SQL, so seed the canonical spelling
    // even when TMPDIR reaches the fixture via the macOS /tmp symlink.
    let root = directory.path().canonicalize().unwrap();
    let store = Store::open(&root.join("index"), MAIN_FILE).unwrap();
    let first = root.join("first/a.txt");
    let second = root.join("second/b.pdf");
    fs::create_dir_all(second.parent().unwrap()).unwrap();
    insert(&store.db, 1, &first, FileKind::Doc, 10, FIRST_DAY + 3600.);
    if with_second {
        insert(
            &store.db,
            2,
            &second,
            FileKind::Pdf,
            20,
            FIRST_DAY + 86_400.,
        );
    }
    Fixture {
        directory,
        first,
        second,
        searcher: Searcher::new(store, false).unwrap(),
    }
}

fn folder(path: &Path) -> SearchEligibility {
    SearchEligibility {
        filters: FilterSpec {
            folders: Some(vec![path.to_str().unwrap().into()]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn exact_size(size: u64) -> SearchEligibility {
    SearchEligibility {
        filters: FilterSpec {
            size: Some(SizeRange {
                min_bytes: Some(size),
                max_bytes: Some(size),
            }),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn day(first: bool) -> SearchEligibility {
    SearchEligibility {
        filters: FilterSpec {
            modified: Some(if first {
                DateRange {
                    from: Some("2026-01-01T00:00:00Z".into()),
                    before: Some("2026-01-02T00:00:00Z".into()),
                }
            } else {
                DateRange {
                    from: Some("2026-01-03T00:00:00Z".into()),
                    before: Some("2026-01-04T00:00:00Z".into()),
                }
            }),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Exercise all metadata consumers without ending a caller's transaction.
fn assert_views(
    searcher: &mut Searcher,
    eligibility: &SearchEligibility,
    kind: Option<FileKind>,
    extension: Option<&str>,
    expected: &[PathBuf],
) {
    let kinds = kind.map(|kind| HashSet::from([kind]));
    let extensions = extension.map(|extension| HashSet::from([extension.to_string()]));
    let autocommit = searcher.store.db.is_autocommit();
    let hits = searcher
        .search_filtered(
            "needle",
            None,
            kinds.as_ref(),
            extensions.as_ref(),
            100,
            2.,
            None,
            false,
            false,
            eligibility,
        )
        .unwrap();
    assert_eq!(searcher.store.db.is_autocommit(), autocommit);
    let (metadata, more) = searcher
        .browse_metadata(kinds.as_ref(), extensions.as_ref(), 100, eligibility)
        .unwrap();
    assert_eq!(searcher.store.db.is_autocommit(), autocommit);
    assert!(!more);
    let available_extensions = searcher
        .available_extensions(kinds.as_ref(), eligibility)
        .unwrap();
    let (all_extensions, _) = searcher
        .browse_metadata(kinds.as_ref(), None, 100, eligibility)
        .unwrap();
    let expected_extensions: std::collections::BTreeSet<String> = all_extensions
        .iter()
        .map(|hit| snapx::rules::extension(Path::new(&hit.path)))
        .filter(|extension| !extension.is_empty())
        .collect();
    assert_eq!(
        available_extensions,
        expected_extensions.into_iter().collect::<Vec<_>>(),
        "Facets must follow current metadata and ignore only the selected extension"
    );
    assert_eq!(searcher.store.db.is_autocommit(), autocommit);
    let mut expected: Vec<String> = expected
        .iter()
        .map(|path| path.to_str().unwrap().to_string())
        .collect();
    expected.sort();
    for rows in [hits, metadata] {
        let mut paths: Vec<_> = rows.into_iter().map(|hit| hit.path).collect();
        paths.sort();
        assert_eq!(
            paths, expected,
            "kind={kind:?}, extension={extension:?}, filters={:?}",
            eligibility.filters
        );
    }
}

#[test]
fn retargeted_symlink_changes_normalized_folder_cache_without_a_database_write() {
    let mut fixture = fixture(true);
    let link = fixture.directory.path().join("selected");
    symlink(fixture.first.parent().unwrap(), &link).unwrap();
    let mut eligibility = folder(&link);
    let root = fixture.directory.path().canonicalize().unwrap();
    eligibility.scope = Some(SearchScope {
        roots: vec![root.to_str().unwrap().into()],
        ..Default::default()
    });
    let version = |searcher: &Searcher| {
        (
            searcher
                .store
                .db
                .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            searcher.store.db.total_changes(),
        )
    };
    let before = version(&fixture.searcher);
    assert_views(
        &mut fixture.searcher,
        &eligibility,
        None,
        None,
        &[fixture.first.clone()],
    );
    fs::remove_file(&link).unwrap();
    symlink(fixture.second.parent().unwrap(), &link).unwrap();
    assert_views(
        &mut fixture.searcher,
        &eligibility,
        None,
        None,
        &[fixture.second.clone()],
    );
    fs::remove_file(&link).unwrap();
    symlink(fixture.first.parent().unwrap(), &link).unwrap();
    assert_views(
        &mut fixture.searcher,
        &eligibility,
        None,
        None,
        &[fixture.first.clone()],
    );
    assert_eq!(
        version(&fixture.searcher),
        before,
        "Filesystem retargeting must not need an SQLite revision change"
    );
}

#[test]
fn same_and_external_connection_kind_extension_changes_and_new_files_refresh_maps() {
    for external in [false, true] {
        let mut fixture = fixture(false);
        let unconstrained = SearchEligibility::default();
        let scoped = folder(fixture.first.parent().unwrap());
        assert_views(
            &mut fixture.searcher,
            &unconstrained,
            Some(FileKind::Doc),
            Some("txt"),
            &[fixture.first.clone()],
        );
        assert_views(
            &mut fixture.searcher,
            &scoped,
            Some(FileKind::Doc),
            Some("txt"),
            &[fixture.first.clone()],
        );
        let changed = fixture.first.with_extension("pdf");
        let other =
            external.then(|| Connection::open(fixture.searcher.store.file.clone()).unwrap());
        {
            let db = other.as_ref().unwrap_or(&fixture.searcher.store.db);
            db.execute(
                "UPDATE files SET kind='pdf',path=?1 WHERE id=1",
                [changed.to_str().unwrap()],
            )
            .unwrap();
        }
        // `serve` refreshes from its coalesced worker; a standalone searcher refreshes explicitly.
        fixture.searcher.reload_if_changed().unwrap();
        for eligibility in [&unconstrained, &scoped] {
            assert_views(
                &mut fixture.searcher,
                eligibility,
                Some(FileKind::Doc),
                None,
                &[],
            );
            assert_views(&mut fixture.searcher, eligibility, None, Some("txt"), &[]);
            assert_views(
                &mut fixture.searcher,
                eligibility,
                Some(FileKind::Pdf),
                Some("pdf"),
                &[changed.clone()],
            );
        }
        let added = fixture.first.with_file_name("new.txt");
        {
            let db = other.as_ref().unwrap_or(&fixture.searcher.store.db);
            insert(db, 3, &added, FileKind::Doc, 30, FIRST_DAY);
        }
        fixture.searcher.reload_if_changed().unwrap();
        for eligibility in [&unconstrained, &scoped] {
            assert_views(
                &mut fixture.searcher,
                eligibility,
                Some(FileKind::Doc),
                Some("txt"),
                &[added.clone()],
            );
            assert_views(
                &mut fixture.searcher,
                eligibility,
                Some(FileKind::Pdf),
                Some("pdf"),
                &[changed.clone()],
            );
        }
    }
}

fn assert_original(searcher: &mut Searcher, original: &Path, changed: &Path) {
    for eligibility in [
        folder(original.parent().unwrap()),
        exact_size(10),
        day(true),
    ] {
        assert_views(
            searcher,
            &eligibility,
            None,
            None,
            &[original.to_path_buf()],
        );
    }
    for eligibility in [
        folder(changed.parent().unwrap()),
        exact_size(99),
        day(false),
    ] {
        assert_views(searcher, &eligibility, None, None, &[]);
    }
    assert_views(
        searcher,
        &SearchEligibility::default(),
        Some(FileKind::Doc),
        None,
        &[original.to_path_buf()],
    );
    assert_views(
        searcher,
        &SearchEligibility::default(),
        None,
        Some("txt"),
        &[original.to_path_buf()],
    );
    assert_views(
        searcher,
        &SearchEligibility::default(),
        Some(FileKind::Pdf),
        Some("pdf"),
        &[],
    );
}

fn rollback_case(begin: &str, rollback: &str, finish: Option<&str>) {
    let mut fixture = fixture(false);
    let changed = fixture.second.with_file_name("a.pdf");
    assert_original(&mut fixture.searcher, &fixture.first, &changed);
    fixture.searcher.store.db.execute_batch(begin).unwrap();
    fixture
        .searcher
        .store
        .db
        .execute(
            "UPDATE files SET path=?1,kind='pdf',size=99,mtime=?2 WHERE id=1",
            params![changed.to_str().unwrap(), LATER_DAY + 3600.],
        )
        .unwrap();
    let revision_before = fixture.searcher.store.db.total_changes();
    for eligibility in [
        folder(changed.parent().unwrap()),
        exact_size(99),
        day(false),
    ] {
        assert_views(
            &mut fixture.searcher,
            &eligibility,
            Some(FileKind::Pdf),
            Some("pdf"),
            &[changed.clone()],
        );
    }
    for eligibility in [
        folder(fixture.first.parent().unwrap()),
        exact_size(10),
        day(true),
    ] {
        assert_views(&mut fixture.searcher, &eligibility, None, None, &[]);
    }
    assert_views(
        &mut fixture.searcher,
        &SearchEligibility::default(),
        Some(FileKind::Doc),
        None,
        &[],
    );
    assert_views(
        &mut fixture.searcher,
        &SearchEligibility::default(),
        None,
        Some("txt"),
        &[],
    );
    fixture.searcher.store.db.execute_batch(rollback).unwrap();
    assert_eq!(
        fixture.searcher.store.db.total_changes(),
        revision_before,
        "Rollback does not change SQLite total_changes; cache invalidation must not depend on it"
    );
    assert_original(&mut fixture.searcher, &fixture.first, &changed);
    if let Some(finish) = finish {
        fixture.searcher.store.db.execute_batch(finish).unwrap();
        assert_original(&mut fixture.searcher, &fixture.first, &changed);
    }
    assert!(fixture.searcher.store.db.is_autocommit());
}

#[test]
fn begin_rollback_restores_folder_size_date_kind_and_extension_eligibility() {
    rollback_case("BEGIN", "ROLLBACK", None);
}

#[test]
fn savepoint_rollbacks_restore_metadata_inside_and_after_the_outer_transaction() {
    rollback_case(
        "SAVEPOINT changed",
        "ROLLBACK TO changed; RELEASE changed",
        None,
    );
    rollback_case(
        "BEGIN; SAVEPOINT changed",
        "ROLLBACK TO changed; RELEASE changed",
        Some("COMMIT"),
    );
}

#[test]
fn filter_inputs_enforce_byte_limits_before_normalization_and_parsing() {
    let mut filters = FilterSpec {
        folders: Some(vec!["/synthetic".into(); 256]),
        ..Default::default()
    };
    assert!(filters.validate().is_ok());
    filters.folders.as_mut().unwrap().push("/synthetic".into());
    assert!(filters.validate().unwrap_err().contains("256"));
    filters.folders = Some(vec![format!("/{}", "a".repeat(4095))]);
    assert!(filters.validate().is_ok());
    filters.folders.as_mut().unwrap()[0].push('a');
    assert!(filters.validate().unwrap_err().contains("4096 bytes"));
    filters.folders = Some(vec![format!("/{}", "é".repeat(2048))]);
    assert!(
        filters.validate().unwrap_err().contains("4096 bytes"),
        "Limits count UTF-8 bytes, not characters"
    );
    for field in [true, false] {
        filters = FilterSpec {
            modified: Some(if field {
                DateRange {
                    from: Some("x".repeat(129)),
                    before: None,
                }
            } else {
                DateRange {
                    from: None,
                    before: Some("x".repeat(129)),
                }
            }),
            ..Default::default()
        };
        assert!(filters.validate().unwrap_err().contains("128 bytes"));
    }
    let padded_date = format!("{}2026-01-01", " ".repeat(118));
    assert_eq!(padded_date.len(), 128);
    assert_eq!(
        normalize_datetime(&padded_date, "UTC").unwrap(),
        "2026-01-01T00:00:00Z"
    );
    assert!(normalize_datetime(&format!(" {padded_date}"), "UTC")
        .unwrap_err()
        .contains("128 bytes"));
    assert!(normalize_datetime("2026-01-01", &"x".repeat(129))
        .unwrap_err()
        .contains("128 bytes"));
    assert!(normalize_datetime(&"é".repeat(65), "UTC")
        .unwrap_err()
        .contains("128 bytes"));
    assert_eq!(parse_bytes(&"0".repeat(128)).unwrap(), 0);
    assert!(parse_bytes(&"0".repeat(129))
        .unwrap_err()
        .contains("128 bytes"));
    assert!(parse_bytes(&"é".repeat(65))
        .unwrap_err()
        .contains("128 bytes"));
}
