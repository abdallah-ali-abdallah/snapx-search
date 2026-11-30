use std::collections::HashSet;

use snapx::crawler::Candidate;
use snapx::model::{FileKind, Modality, SegmentKind};
use snapx::searcher::{SearchEligibility, SearchHit, Searcher};
use snapx::store::{Store, MAIN_FILE, SCHEMA_VERSION};

fn document(store: &Store, path: &str, kind: FileKind, body: &str) -> i64 {
    let id = store
        .insert(&Candidate {
            path: path.into(),
            kind,
            size: 1,
            mtime: 0.,
            inode: 0,
            device: 0,
        })
        .unwrap();
    store
        .add_segment(
            id,
            SegmentKind::Chunk,
            Modality::Text,
            Some(3.),
            None,
            None,
            Some(body),
            None,
        )
        .unwrap();
    id
}

fn search(searcher: &mut Searcher, query: &str) -> Vec<SearchHit> {
    searcher
        .search(query, None, None, 10, 2., None, false)
        .unwrap()
}

#[test]
fn unspaced_han_matches_contiguous_text_and_highlights_the_actual_excerpt() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    let body = format!("{}项目预算需要审批，周三见。", "开会".repeat(100));
    let target = document(&store, "/target.txt", FileKind::Doc, &body);
    document(
        &store,
        "/scattered.txt",
        FileKind::Doc,
        "项目预算需要，要审批手续",
    );
    document(
        &store,
        "/traditional.txt",
        FileKind::Doc,
        "專案預算需要審批",
    );
    document(
        &store,
        "/mixed.txt",
        FileKind::Doc,
        "关于PDF文件分发，这份项目预算需要盖章。",
    );
    document(&store, "/vpn.txt", FileKind::Doc, "远程VPN访问政策。");
    document(&store, "/other-access.txt", FileKind::Doc, "访客访问政策。");
    let mut searcher = Searcher::new(store, false).unwrap();
    searcher.set_candidate_tracing(true);
    let hits = search(&mut searcher, "需要审批");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "/target.txt");
    assert_eq!(hits[0].loc, Some(3.));
    let excerpt = hits[0].excerpt.as_deref().unwrap();
    assert!(excerpt.contains("«需要审批»"), "{excerpt}");
    assert!(excerpt.chars().count() < 130, "{excerpt}");
    let trace = searcher.take_candidate_trace().unwrap();
    assert!(trace.keyword.is_empty());
    assert_eq!(trace.supplemental_keyword[0].file_id, target);
    assert_eq!(trace.ranked, [target]);
    assert_eq!(
        search(&mut searcher, "需要審批")[0].path,
        "/traditional.txt"
    );
    assert_eq!(search(&mut searcher, "PDF文件")[0].path, "/mixed.txt");
    assert_eq!(search(&mut searcher, "VPN访问")[0].path, "/vpn.txt");
    assert_eq!(search(&mut searcher, "\"需要审批\"")[0].path, "/target.txt");
}

#[test]
fn arabic_clitics_and_german_compounds_extend_primary_word_matches() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    document(
        &store,
        "/arabic-clitic.txt",
        FileKind::Doc,
        "المبالغ المطلوبة وَبِالْعَقْدِ وللإيجار السنوي.",
    );
    document(&store, "/arabic-bare.txt", FileKind::Doc, "إيجار سنوي");
    document(
        &store,
        "/german-compound.txt",
        FileKind::Doc,
        "Über die Mietvertragsverlängerung und den Kundentermin.",
    );
    document(
        &store,
        "/german-exact.txt",
        FileKind::Doc,
        "Der Vertrag wurde geprüft.",
    );
    document(
        &store,
        "/german-distractor.txt",
        FileKind::Doc,
        "Ein Terminal.",
    );
    let mut searcher = Searcher::new(store, false).unwrap();
    let arabic = search(&mut searcher, "عقد ايجار");
    assert_eq!(arabic[0].path, "/arabic-clitic.txt");
    assert!(
        arabic[0].excerpt.as_deref().unwrap().contains("«وَبِالْعَقْدِ»"),
        "{arabic:?}"
    );
    assert!(search(&mut searcher, "للإيجار")
        .iter()
        .any(|hit| hit.path == "/arabic-bare.txt"));
    let german = search(&mut searcher, "Vertrag");
    assert_eq!(
        german
            .iter()
            .map(|hit| hit.path.as_str())
            .collect::<Vec<_>>(),
        ["/german-exact.txt", "/german-compound.txt"]
    );
    assert_eq!(
        search(&mut searcher, "Mietverträge")[0].path,
        "/german-compound.txt"
    );
    assert_eq!(
        search(&mut searcher, "Termin")[0].path,
        "/german-compound.txt"
    );
    assert_eq!(search(&mut searcher, "\"Vertrag\"").len(), 1);
    let file = document(
        &searcher.store,
        "/german-separated.txt",
        FileKind::Doc,
        "Die Verlängerung des Mietvertrags.",
    );
    let hits = search(&mut searcher, "Mietvertragsverlängerung");
    assert!(
        hits.iter().any(|hit| hit.path == "/german-separated.txt"),
        "{hits:?}"
    );
    searcher.store.delete(file).unwrap();
    assert!(!search(&mut searcher, "Mietvertragsverlängerung")
        .iter()
        .any(|hit| hit.path == "/german-separated.txt"));
}

#[test]
fn french_elision_and_accents_keep_the_content_and_exact_identifiers() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    document(
        &store,
        "/french.txt",
        FileKind::Doc,
        "L’inventaire annuel est à jour. Référence ZX-4821.",
    );
    document(
        &store,
        "/distractor.txt",
        FileKind::Doc,
        "Un identifiant ZX-4822.",
    );
    let mut searcher = Searcher::new(store, false).unwrap();
    let hits = search(&mut searcher, "qu’inventaire clôture");
    assert_eq!(hits[0].path, "/french.txt");
    assert!(
        hits[0].excerpt.as_deref().unwrap().contains("«inventaire»"),
        "{hits:?}"
    );
    let hits = search(&mut searcher, "reference ZX-4821");
    assert_eq!(hits[0].path, "/french.txt");
    assert!(
        hits[0]
            .phrase_match
            .as_ref()
            .unwrap()
            .excerpt
            .contains("«Référence ZX-4821»"),
        "{hits:?}"
    );
}

#[test]
fn supplemental_matching_checks_eligibility_before_the_fts_limits() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    store
        .transaction(|| {
            for index in 0..1_005 {
                document(
                    &store,
                    &format!("/outside/{index}.txt"),
                    FileKind::Doc,
                    "合同审批",
                );
            }
            document(
                &store,
                "/eligible/target.pdf",
                FileKind::Pdf,
                "昨日整理项目预算合同审批进度",
            );
            Ok(())
        })
        .unwrap();
    let mut searcher = Searcher::new(store, false).unwrap();
    let hits = searcher
        .search_filtered(
            "同审批",
            None,
            None,
            Some(&HashSet::from(["pdf".to_string()])),
            3,
            2.,
            None,
            false,
            false,
            &SearchEligibility::default(),
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "/eligible/target.pdf");
}

#[test]
fn old_indexes_remain_readable_and_backfill_existing_passages_without_reindexing() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path(), MAIN_FILE).unwrap();
    let id = document(&store, "/旧项目预算.pdf", FileKind::Pdf, "项目预算需要审批");
    store.db.execute_batch("DROP TRIGGER lexical_segment_delete; DROP TRIGGER lexical_path_update;
        DROP TABLE lexical_fts; PRAGMA user_version = 6; DELETE FROM schema_migrations WHERE version = 7;").unwrap();
    drop(store);
    let reader = Store::open_read_only(directory.path(), MAIN_FILE).unwrap();
    assert!(reader.schema_is_searchable().unwrap());
    assert!(!reader.schema_is_current().unwrap());
    let mut searcher = Searcher::new(reader, false).unwrap();
    assert_eq!(
        search(&mut searcher, "项目预算需要审批")[0].path,
        "/旧项目预算.pdf"
    );
    assert!(search(&mut searcher, "需要审批").is_empty());
    let writer = Store::open(directory.path(), MAIN_FILE).unwrap();
    assert_eq!(
        writer
            .db
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
    assert_eq!(search(&mut searcher, "需要审批")[0].path, "/旧项目预算.pdf");
    writer.move_to(id, "/项目资料.pdf").unwrap();
    writer.set_name_text(id, "商务合同续签", "说明").unwrap();
    searcher.reload_if_changed().unwrap();
    assert_eq!(search(&mut searcher, "合同续签")[0].path, "/项目资料.pdf");
    writer
        .set_name_text(id, "Fresh name", "Other folder")
        .unwrap();
    assert!(search(&mut searcher, "合同续签").is_empty());
    writer.reset_all().unwrap();
    assert!(search(&mut searcher, "需要审批").is_empty());
}

#[test]
fn localized_control_search_preserves_the_printed_glyph_and_literal_queries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    document(&store, "/manual.pdf", FileKind::Pdf, "设置电动尾⻔选项");
    document(&store, "/other.pdf", FileKind::Pdf, "调整空调设置");
    let mut engine = Searcher::new(store, false).unwrap();
    for query in ["尾门", "尾⻔", "tailgate control", "power liftgate"] {
        let hits = search(&mut engine, query);
        assert_eq!(hits[0].path, "/manual.pdf", "{query}");
        assert_eq!(hits[0].loc, Some(3.0));
        assert!(hits[0].excerpt.as_deref().unwrap().contains("尾⻔"));
    }
    assert!(search(&mut engine, "\"tailgate control\"").is_empty());
}
