use super::*;
use serde_json::json;

fn parse(raw: &[&str]) -> Arguments {
    Arguments::parse(
        &raw.iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn hit(segment: SegmentKind) -> SearchHit {
    SearchHit {
        path: "/notes/a.md".into(),
        kind: FileKind::Doc,
        score: 1.25,
        z: None,
        cosine: None,
        keyword_rank: None,
        segment,
        segment_id: 42,
        loc: None,
        loc_end: None,
        excerpt: None,
        phrase_match: None,
        modified: 123.0,
        size: 456,
        info: Default::default(),
        index_state: "partial".into(),
        index_detail: Some("more to read".into()),
        content_searchable: true,
        focus: None,
    }
}

#[test]
fn arguments_preserve_positionals_repeated_values_and_last_single_value() {
    let args = parse(&[
        "/a",
        "--limit",
        "2",
        "--exclude",
        "/skip one",
        "--exclude",
        "/skip two",
        "--limit",
        "7",
        "--code",
        "-h",
        "/b",
    ]);
    assert_eq!(args.positional, ["/a", "/b"]);
    assert_eq!(args.number::<usize>("--limit"), Some(7));
    assert_eq!(args.list("--exclude"), ["/skip one", "/skip two"]);
    assert!(args.flag("-h") && args.code());
    assert!(args.list("missing").is_empty());
    assert_eq!(args.number::<usize>("missing"), None);
    assert_eq!(parse(&["--limit", "bad"]).number::<usize>("--limit"), None);
}

#[test]
fn every_valued_argument_rejects_a_missing_value() {
    for flag in VALUED.into_iter().chain(REPEATED) {
        let error = Arguments::parse(&[flag.into()]).unwrap_err();
        assert_eq!(error.to_string(), format!("{flag} needs a value"));
    }
}

#[test]
fn options_normalize_extensions_and_keep_note_settings_out_of_code_runs() {
    let args = parse(&[
        "--include-code",
        "--include-datasets",
        "--exclude-ext",
        ".PDF, JPG",
        "--exclude-ext",
        "txt",
        "--obsidian-vault",
        "/vault",
        "--joplin-db",
        "/profile/database.sqlite",
        "--no-joplin-ocr",
        "--shot-tokens",
        "560",
        "--code-stretch",
        "1200",
    ]);
    let options = args.options();
    assert!(options.include_code && options.include_datasets);
    assert_eq!(
        options.excluded_extensions,
        HashSet::from(["pdf".into(), "jpg".into(), "txt".into()])
    );
    assert_eq!(options.screenshot_budget, 560);
    assert_eq!(options.code_stretch, 1200);
    assert_eq!(options.obsidian_vaults, [PathBuf::from("/vault")]);
    assert_eq!(options.joplin, Some("/profile/database.sqlite".into()));
    assert!(!options.joplin_ocr);
    let options = parse(&[
        "--code",
        "--obsidian-vault",
        "/vault",
        "--joplin-db",
        "/profile/db",
    ])
    .options();
    assert!(options.code && options.obsidian_vaults.is_empty());
    assert!(options.joplin.is_none() && !options.joplin_ocr);
}

#[test]
fn folder_validation_handles_vault_deduplication_missing_paths_and_joplin_only() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    let args = parse(&[root, "--obsidian-vault", root]);
    assert_eq!(args.folders().unwrap(), [directory.path()]);
    assert!(parse(&[])
        .folders()
        .unwrap_err()
        .to_string()
        .contains("which folders?"));
    assert!(parse(&["--joplin-db", "/virtual/profile"])
        .folders()
        .unwrap()
        .is_empty());
    assert!(parse(&[directory.path().join("missing").to_str().unwrap()])
        .folders()
        .unwrap_err()
        .to_string()
        .contains("not a folder"));
    let file = directory.path().join("file");
    std::fs::write(&file, "x").unwrap();
    assert!(!is_folder(&file));
    assert!(!is_readable(&file));
}

#[test]
fn kind_filters_validate_every_name_and_remove_duplicates() {
    assert!(parse(&[]).kinds().unwrap().is_none());
    assert_eq!(
        parse(&["--kind", " note,doc,note "]).kinds().unwrap(),
        Some(HashSet::from([FileKind::Note, FileKind::Doc]))
    );
    assert!(parse(&["--kind", "doc,mystery"])
        .kinds()
        .unwrap_err()
        .to_string()
        .contains("unknown kind mystery"));
    assert_eq!(parse(&[]).z_gate(), 2.0);
    assert_eq!(parse(&["--zgate", "3.5"]).z_gate(), 3.5);
    assert_eq!(parse(&["--word-weight", "1.25"]).word_weight(), Some(1.25));
}

#[test]
fn explicit_index_path_overrides_fallback_and_selects_the_code_database() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    assert_eq!(
        parse(&[]).index_folder_or(directory.path().into()),
        directory.path()
    );
    let args = parse(&["--index", root, "--code"]);
    assert_eq!(args.index_folder_or("/unused".into()), directory.path());
    assert_eq!(args.index_folder().unwrap(), directory.path());
    assert!(args.store().unwrap().is_code());
}

#[test]
fn numeric_formatting_covers_unit_thresholds_and_rounding() {
    for (value, expected) in [
        (0, "0"),
        (999, "999"),
        (1000, "1,000"),
        (1_234_567, "1,234,567"),
    ] {
        assert_eq!(number(value), expected);
    }
    for (value, expected) in [
        (999.0, "999 bytes"),
        (1000.0, "1 KB"),
        (1e6, "1.0 MB"),
        (1e9, "1.00 GB"),
    ] {
        assert_eq!(bytes(value), expected);
    }
    for (value, expected) in [
        (0.0, "0 s"),
        (89.4, "89 s"),
        (90.0, "2 min"),
        (5399.0, "90 min"),
        (5400.0, "1.5 h"),
    ] {
        assert_eq!(duration(value), expected);
    }
    for (value, expected) in [
        (0.0, "0:00"),
        (61.9, "1:01"),
        (3599.0, "59:59"),
        (3661.0, "1:01:01"),
    ] {
        assert_eq!(clock(value), expected);
    }
    assert_eq!(pad("ab", 4), "ab  ");
    assert_eq!(lpad("ab", 4), "  ab");
}

#[test]
fn locations_distinguish_pages_chapters_audio_lines_and_cells() {
    for (segment, loc, end, expected) in [
        (SegmentKind::Page, Some(3.0), None, "p. 3"),
        (SegmentKind::PageImage, Some(2.0), None, "p. 2"),
        (SegmentKind::Audio, Some(61.0), None, "at 1:01 (sound)"),
        (SegmentKind::Frame, Some(61.0), None, "at 1:01"),
        (SegmentKind::Chunk, Some(2.0), None, "part 2"),
        (SegmentKind::Lines, Some(3.0), Some(9.0), "lines 3–9"),
        (SegmentKind::Cells, Some(3.0), None, "cell 3"),
        (SegmentKind::Cells, Some(3.0), Some(5.0), "cells 3–5"),
        (SegmentKind::Ocr, None, None, "text in image"),
        (SegmentKind::Ocr, Some(1.0), None, "text in image"),
        (SegmentKind::Image, Some(1.0), None, ""),
        (SegmentKind::Name, None, None, ""),
    ] {
        let mut row = hit(segment);
        row.loc = loc;
        row.loc_end = end;
        assert_eq!(location(&row), expected, "{segment:?}");
    }
    let mut row = hit(SegmentKind::Chunk);
    row.loc = Some(2.0);
    row.info.insert("chapter".into(), "الفصل".into());
    assert_eq!(location(&row), "الفصل · part 2");
    row.segment = SegmentKind::Lines;
    row.focus = Some(7.0);
    assert_eq!(location(&row), "lines 2–2, opens at 7");
}

#[test]
fn compact_hits_omit_absent_fields_and_full_hits_keep_index_state() {
    let row = hit(SegmentKind::Name);
    assert_eq!(
        hit_row(&row, false),
        json!({"path": "/notes/a.md", "kind": "doc", "segment": "name", "score": 1.25})
    );
    let full = hit_row(&row, true);
    assert_eq!(full["index_state"], "partial");
    assert_eq!(full["index_detail"], "more to read");
    assert_eq!(full["content_searchable"], true);
    assert_eq!(full["segment_id"], 42);
    assert_eq!(
        (full["modified"].as_f64(), full["size"].as_i64()),
        (Some(123.0), Some(456))
    );
}

#[test]
fn hit_wire_contract_includes_all_present_ranking_and_location_fields() {
    let mut row = hit(SegmentKind::Lines);
    row.z = Some(3.0);
    row.cosine = Some(0.75);
    row.keyword_rank = Some(2);
    row.loc = Some(10.0);
    row.loc_end = Some(20.0);
    row.focus = Some(12.0);
    row.excerpt = Some("matching text".into());
    let value = hit_row(&row, false);
    for (key, expected) in [
        ("z", json!(3.0)),
        ("cosine", json!(0.75)),
        ("keyword_rank", json!(2)),
        ("loc", json!(10.0)),
        ("loc_end", json!(20.0)),
        ("focus", json!(12.0)),
        ("excerpt", json!("matching text")),
    ] {
        assert_eq!(value[key], expected, "{key}");
    }
}

#[test]
fn status_lists_and_path_labels_are_deterministic() {
    let counts = BTreeMap::from([("small".into(), 2), ("large".into(), 1200)]);
    assert_eq!(skipped_line(&counts), "1,200 large · 2 small");
    assert_eq!(states_line(&counts), "1200 large · 2 small");
    assert_eq!(file_name("/a/مرحبا.txt"), "مرحبا.txt");
    assert_eq!(parent_folder("/a/مرحبا.txt"), "/a");
    assert_eq!(file_name("/"), "");
    assert_eq!(parent_folder("/"), "");
    assert_eq!(states_line(&BTreeMap::new()), "");
}
