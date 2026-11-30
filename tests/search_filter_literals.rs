//! Literal folder eligibility across keyword, metadata and index-derived facet entry points.
use rusqlite::params;
use snapx::{
    model::FileKind,
    protocol::SearchScope,
    search_filters::{DateRange, FilterSpec, SizeRange},
    searcher::{SearchEligibility, Searcher},
    store::{Store, MAIN_FILE},
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

fn insert(store: &Store, id: i64, path: &Path, kind: FileKind, size: i64, modified: f64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "needle").unwrap();
    store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,?3,?4,?5,0,0,'done')",params![id,path.to_str().unwrap(),kind.as_str(),size,modified]).unwrap();
    store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none','needle')",[id]).unwrap();
    store
        .db
        .execute(
            "INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','needle','needle')",
            [id],
        )
        .unwrap();
}
fn paths(hits: Vec<snapx::searcher::SearchHit>) -> HashSet<PathBuf> {
    hits.into_iter()
        .map(|hit| PathBuf::from(hit.path))
        .collect()
}
#[test]
fn unicode_quotes_percent_and_underscore_folders_are_literal_components_in_all_views() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("index"), MAIN_FILE).unwrap();
    let name = "القاهرة '2026' 100%_done";
    let selected = temp.path().join(name);
    let text = selected.join("alpha.TXT");
    let pdf = selected.join("nested/beta.PDF");
    let note = selected.join("private/chosen/open.MD");
    for (id, path, kind, size, modified) in [
        (1, text.clone(), FileKind::Doc, 10, 100.),
        (2, pdf.clone(), FileKind::Pdf, 20, 200.),
        (3, note.clone(), FileKind::Doc, 20, 150.),
        (
            4,
            selected.join("private/secret.rs"),
            FileKind::Code,
            10,
            100.,
        ),
        (
            5,
            temp.path().join(format!("{name}extra/adjacent.csv")),
            FileKind::Doc,
            10,
            100.,
        ),
        (
            6,
            temp.path().join("القاهرة '2026' 100ZZZ_done/wildcard.html"),
            FileKind::Doc,
            10,
            100.,
        ),
        (
            7,
            temp.path().join("القاهرة '2026' 100%Xdone/underscore.xml"),
            FileKind::Doc,
            10,
            100.,
        ),
        (8, selected.join("oversized.zip"), FileKind::Doc, 21, 100.),
        (9, selected.join("too-late.json"), FileKind::Doc, 10, 201.),
    ] {
        insert(&store, id, &path, kind, size, modified);
    }
    let mut searcher = Searcher::new(store, false).unwrap();
    let eligibility = SearchEligibility {
        scope: Some(SearchScope {
            roots: vec![
                temp.path().to_string_lossy().into_owned(),
                note.parent().unwrap().to_string_lossy().into_owned(),
            ],
            skipped: vec![selected.join("private").to_string_lossy().into_owned()],
            ..Default::default()
        }),
        filters: FilterSpec {
            folders: Some(vec![selected.to_string_lossy().into_owned()]),
            modified: Some(DateRange {
                from: Some("1970-01-01T00:01:40Z".into()),
                before: Some("1970-01-01T00:03:21Z".into()),
            }),
            size: Some(SizeRange {
                min_bytes: Some(10),
                max_bytes: Some(20),
            }),
            ..Default::default()
        },
    };
    let expected = HashSet::from([text.clone(), pdf.clone(), note.clone()]);
    for _ in 0..2 {
        assert_eq!(
            paths(
                searcher
                    .search_filtered(
                        "needle",
                        None,
                        None,
                        None,
                        20,
                        2.,
                        None,
                        false,
                        false,
                        &eligibility
                    )
                    .unwrap()
            ),
            expected
        );
        let (metadata, more) = searcher
            .browse_metadata(None, None, 20, &eligibility)
            .unwrap();
        assert!(!more);
        assert_eq!(paths(metadata), expected);
        assert_eq!(
            searcher.available_extensions(None, &eligibility).unwrap(),
            vec!["md", "pdf", "txt"]
        );
    }
    let pdf_extension = HashSet::from(["pdf".into()]);
    assert_eq!(
        paths(
            searcher
                .search_filtered(
                    "needle",
                    None,
                    None,
                    Some(&pdf_extension),
                    1,
                    2.,
                    None,
                    false,
                    false,
                    &eligibility
                )
                .unwrap()
        ),
        HashSet::from([pdf.clone()])
    );
    assert_eq!(
        paths(
            searcher
                .browse_metadata(None, Some(&pdf_extension), 1, &eligibility)
                .unwrap()
                .0
        ),
        HashSet::from([pdf])
    );
    // Selected extension and result limit cannot hide other indexed choices.
    assert_eq!(
        searcher.available_extensions(None, &eligibility).unwrap(),
        vec!["md", "pdf", "txt"]
    );
    let mut excluded = eligibility.clone();
    excluded.scope.as_mut().unwrap().types = vec!["PDF".into()];
    assert_eq!(
        searcher.available_extensions(None, &excluded).unwrap(),
        vec!["md", "txt"]
    );
    assert_eq!(
        paths(
            searcher
                .browse_metadata(None, None, 20, &excluded)
                .unwrap()
                .0
        ),
        HashSet::from([text, note])
    );
    assert!(!searcher.vectors_loaded());
}
