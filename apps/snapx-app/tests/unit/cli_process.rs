use serde_json::{json, Value};
use snapx::crawler::Candidate;
use snapx::model::{FileKind, Modality, SegmentKind};
use snapx::store::{Info, Store, MAIN_FILE};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn command(root: &Path, args: &[&str], stdin: &str) -> Output {
    command_with_backend(root, args, stdin, true)
}

fn command_with_backend(root: &Path, args: &[&str], stdin: &str, explicit_http: bool) -> Output {
    command_with_embedding_url(
        root,
        args,
        stdin,
        explicit_http.then_some("http://127.0.0.1:1/v1/embeddings"),
    )
}

fn command_with_embedding_url(root: &Path, args: &[&str], stdin: &str, embedding_url: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .arg(args[0])
        .arg("--index")
        .arg(root.join("index"))
        .args(&args[1..])
        .env_clear()
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("SNAPX_MODELS", root.join("missing-models"))
        .env("SNAPX_EMBED_URL", embedding_url.unwrap_or(""))
        .envs(
            std::env::var("LLVM_PROFILE_FILE")
                .ok()
                .map(|value| ("LLVM_PROFILE_FILE", value)),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "command {args:?} timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}
fn lines(output: &Output) -> Vec<Value> {
    text(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn clearing_note_sources_is_isolated_and_exits_without_reading_or_reindexing_sources() {
    let directory = tempfile::tempdir().unwrap();
    let vault = directory.path().join("vault");
    std::fs::create_dir(&vault).unwrap();
    let note = vault.join("note.md");
    std::fs::write(&note, "Original Obsidian note").unwrap();
    let database = directory.path().join("joplin.sqlite");
    // An unreadable source must not prevent clearing Snapx's copies.
    std::fs::write(&database, "Original Joplin database fixture").unwrap();
    let store = Store::open(&directory.path().join("index"), MAIN_FILE).unwrap();
    for (path, kind) in [
        (note.to_str().unwrap(), FileKind::Note),
        ("/removed-vault/pending.md", FileKind::Note),
        (
            "joplin://notes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            FileKind::Note,
        ),
        ("/documents/keep.txt", FileKind::Doc),
    ] {
        let id = store
            .insert(&Candidate {
                path: path.into(),
                kind,
                size: 10,
                mtime: 1.0,
                inode: 1,
                device: 1,
            })
            .unwrap();
        store
            .add_segment(
                id,
                SegmentKind::Chunk,
                Modality::Text,
                Some(1.0),
                None,
                Some("needle"),
                Some("needle"),
                Some(&[1.0, 0.0]),
            )
            .unwrap();
        store
            .set_chunk_location(id, 1, "Chapter", "chapter.xhtml")
            .unwrap();
    }
    let invalid = command(
        directory.path(),
        &["index-service", "--clear-notes", "unknown"],
        "",
    );
    assert!(!invalid.status.success());
    let count = || {
        store
            .db
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, u64>(0))
            .unwrap()
    };
    assert_eq!(count(), 4);
    for (source, removed, remaining) in [("obsidian", 2, 2), ("joplin", 1, 1), ("joplin", 0, 1)] {
        let output = command(
            directory.path(),
            &[
                "index-service",
                "--clear-notes",
                source,
                "--obsidian-vault",
                vault.to_str().unwrap(),
                "--joplin-db",
                database.to_str().unwrap(),
            ],
            "",
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            lines(&output),
            vec![json!({"event": "cleared", "source": source, "notes": removed})]
        );
        assert_eq!(count(), remaining);
        for (table, count) in [
            ("segments", remaining * 2),
            ("fts", remaining * 2),
            ("segment_locations", remaining),
        ] {
            let actual: u64 = store
                .db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(actual, count, "{source}: {table}");
        }
    }
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "Original Obsidian note"
    );
    assert_eq!(
        std::fs::read_to_string(database).unwrap(),
        "Original Joplin database fixture"
    );
}

#[test]
fn help_unknown_commands_and_missing_argument_values_use_distinct_exit_codes() {
    let directory = tempfile::tempdir().unwrap();
    let help = command(directory.path(), &["--help"], "");
    assert!(help.status.success());
    assert!(text(&help).contains("snapx estimate"));
    assert_eq!(
        command(directory.path(), &["unknown"], "").status.code(),
        Some(2)
    );
    let missing = command(directory.path(), &["search", "--limit"], "");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--limit needs a value"));
    assert!(!missing.status.success());
}

#[test]
fn estimate_json_keeps_readable_folders_when_another_root_is_missing() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("documents");
    std::fs::create_dir_all(folder.join("work")).unwrap();
    std::fs::write(folder.join("note.txt"), "writing").unwrap();
    std::fs::write(folder.join("work/photo.jpg"), "photo").unwrap();
    let output = command(
        directory.path(),
        &[
            "estimate",
            folder.to_str().unwrap(),
            directory.path().join("missing").to_str().unwrap(),
            "--json",
        ],
        "",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = lines(&output);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["files"], json!({"doc": 1, "image": 1}));
    assert_eq!(rows[0]["subfolders"][0]["files"], json!({"image": 1}));
    assert_eq!(rows[1]["readable"], false);
    assert_eq!(rows[1]["seconds"], 0);
}

#[test]
fn estimate_text_reports_code_counts_and_missing_folders() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("code");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("main.rs"), "fn main() {}").unwrap();
    let output = command(
        directory.path(),
        &[
            "estimate",
            folder.to_str().unwrap(),
            directory.path().join("missing").to_str().unwrap(),
            "--code",
        ],
        "",
    );
    assert!(output.status.success());
    let output = text(&output);
    assert!(output.contains("1 code file (1 stretches)"), "{output}");
    assert!(output.contains("can't read it"));
    assert!(output.contains("index ≈"));
}

#[test]
fn worker_protocol_survives_bad_json_unknown_ops_and_failed_embedding_requests() {
    let directory = tempfile::tempdir().unwrap();
    // A real endpoint that rejects the request immediately. A refused connection is retried with backoff,
    // which made this protocol test depend on the retry schedule instead of the worker's replies.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let url = format!("http://{address}/v1/embeddings");
    let requests = "not json\n{\"id\":1,\"op\":\"info\"}\n{\"id\":2,\"op\":\"text\",\"inputs\":[]}\n{\"id\":3,\"op\":\"image\",\"inputs\":[]}\n{\"id\":4,\"op\":\"audio\",\"inputs\":[]}\n{\"id\":5,\"op\":\"unknown\"}\n{\"id\":6,\"op\":\"text\",\"inputs\":[\"request\"]}\n{\"id\":7,\"op\":\"quit\"}\n";
    let output = command_with_embedding_url(directory.path(), &["worker", "--text-only"], requests, Some(&url));
    assert!(output.status.success());
    let rows = lines(&output);
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0]["ready"], true);
    assert_eq!(rows[0]["info"]["text_only"], true);
    assert_eq!(rows[1]["info"], rows[0]["info"]);
    for row in &rows[2..5] {
        assert_eq!(row["vectors"], "");
        assert_eq!(row["count"], 0);
        assert_eq!(row["errors"], json!([]));
    }
    assert_eq!(rows[5]["ok"], false);
    assert!(rows[5]["error"].as_str().unwrap().contains("unknown op"));
    assert_eq!(rows[6]["ok"], false);
    assert!(rows[6]["error"].as_str().unwrap().chars().count() <= 500);
    assert_eq!(rows[7], json!({"id": 7, "ok": true}));
}

#[test]
fn worker_exits_cleanly_on_eof_after_its_handshake() {
    let directory = tempfile::tempdir().unwrap();
    let output = command(directory.path(), &["worker"], "");
    assert!(output.status.success());
    assert_eq!(lines(&output).len(), 1);
}

#[test]
fn status_and_json_search_report_the_seeded_index_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("writing.txt");
    std::fs::write(&path, "needle").unwrap();
    let store = Store::open(&directory.path().join("index"), MAIN_FILE).unwrap();
    let id = store
        .insert(&Candidate {
            path: path.to_str().unwrap().into(),
            kind: FileKind::Doc,
            size: 6,
            mtime: 123.0,
            inode: 1,
            device: 1,
        })
        .unwrap();
    store
        .add_segment(
            id,
            SegmentKind::Chunk,
            Modality::None,
            Some(1.0),
            None,
            Some("needle"),
            Some("needle"),
            None,
        )
        .unwrap();
    store
        .finish(
            id,
            "partial",
            None,
            &Info::from([
                ("read_to".into(), "1".into()),
                ("read_end".into(), "3".into()),
            ]),
        )
        .unwrap();
    store
        .set_meta("fingerprint", Some("fixture fingerprint"))
        .unwrap();
    let output = command(directory.path(), &["status"], "");
    assert!(output.status.success());
    assert!(text(&output).contains("long files still being read: 1 (2 pages and chunks left)"));
    assert!(text(&output).contains("built with: fixture fingerprint"));
    let output = command(directory.path(), &["search", "needle", "--json"], "");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text(&output).contains("writing.txt"));
}

#[test]
fn default_backend_reports_missing_native_models_and_http_builds_start_without_them() {
    let directory = tempfile::tempdir().unwrap();
    let output = command_with_backend(directory.path(), &["worker"], "", false);
    let reply = lines(&output).remove(0);
    if cfg!(feature = "native") {
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(reply["ready"], false);
        assert!(reply["error"]
            .as_str()
            .unwrap()
            .contains(snapx::model_files::TEXT.name));
    } else {
        assert!(output.status.success());
        assert_eq!(reply["ready"], true);
        assert_eq!(reply["info"]["runtime"], "llama-swap-http");
    }
    let output = command_with_backend(directory.path(), &["status"], "", false);
    assert!(output.status.success());
    if cfg!(feature = "native") {
        assert!(text(&output).contains("this snapx: llama.cpp"));
    } else {
        assert!(text(&output).contains("over HTTP"));
    }
}

#[test]
fn index_with_a_zero_limit_syncs_names_without_contacting_an_embedding_server() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("documents");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("writing.txt"), "needle").unwrap();
    let output = command(
        directory.path(),
        &["index", root.to_str().unwrap(), "--limit", "0"],
        "",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text(&output).contains("sync: 1 new"));
    let store = Store::open(&directory.path().join("index"), MAIN_FILE).unwrap();
    assert_eq!(store.pending_count().unwrap(), 1);
    assert_eq!(store.counts().unwrap().vectors, 0);
    let output = command(
        directory.path(),
        &["index", root.to_str().unwrap(), "--limit", "0", "--reindex"],
        "",
    );
    assert!(output.status.success());
    assert!(text(&output).contains("1 unchanged"));
}

#[test]
fn evaluation_reports_hits_misses_and_overlapping_code_line_ranges() {
    let directory = tempfile::tempdir().unwrap();
    for (database, name, kind, segment, place, end, body) in [
        (
            MAIN_FILE,
            "chapter.txt",
            FileKind::Doc,
            SegmentKind::Chunk,
            2.0,
            None,
            "needle passage",
        ),
        (
            snapx::store::CODE_FILE,
            "main.rs",
            FileKind::Code,
            SegmentKind::Lines,
            10.0,
            Some(20.0),
            "fn retry() {}",
        ),
    ] {
        let path = directory.path().join(name);
        std::fs::write(&path, body).unwrap();
        let store = Store::open(&directory.path().join("index"), database).unwrap();
        let id = store
            .insert(&Candidate {
                path: path.to_str().unwrap().into(),
                kind,
                size: body.len() as i64,
                mtime: 1.0,
                inode: 1,
                device: 1,
            })
            .unwrap();
        store
            .add_segment(
                id,
                segment,
                Modality::None,
                Some(place),
                end,
                Some(body),
                Some(body),
                None,
            )
            .unwrap();
        store.finish(id, "done", None, &Info::new()).unwrap();
    }
    let path = directory.path().join("eval.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({"base": directory.path(), "queries": [
            {"q": "needle", "expect": ["chapter.txt@2-2"], "tag": "docs", "kind": "doc"},
            {"q": "code: retry", "expect": ["main.rs@15-16"], "tag": "code"},
            {"q": "absent", "expect": ["chapter.txt"]},
            {"q": "needle", "expect": ["chapter.txt@invalid"]}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let output = command(directory.path(), &["eval", path.to_str().unwrap()], "");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = text(&output);
    assert_eq!(output.matches("#1").count(), 3, "{output}");
    assert!(output.contains("miss"));
    assert!(output.contains("R@1") && output.contains("MRR"));
    assert!(output.contains("main.rs [lines 10–20"));
}

#[test]
fn metadata_flags_search_and_explicit_browse_share_exact_constraints() {
    let directory=tempfile::tempdir().unwrap();
    let folder=directory.path().join("files%_العربية");std::fs::create_dir_all(&folder).unwrap();
    let store=Store::open(&directory.path().join("index"),MAIN_FILE).unwrap();
    let t=chrono::DateTime::parse_from_rfc3339("2025-12-31T22:00:00Z").unwrap().timestamp() as f64;
    for (name,size,mtime) in [("included.pdf",1_500_000,t),("too-large.pdf",2_000_000,t),("before.pdf",1_500_000,t-1.),("boundary.pdf",1_500_000,t+86400.)] {
        let path=folder.join(name);std::fs::write(&path,"needle").unwrap();
        let file=store.insert(&Candidate{path:path.to_string_lossy().into_owned(),kind:FileKind::Pdf,size,mtime,inode:0,device:0}).unwrap();
        store.add_segment(file,SegmentKind::Page,Modality::Text,Some(1.),None,Some("needle"),Some("needle"),None).unwrap();
    }
    drop(store);
    let shared=["--in",folder.to_str().unwrap(),"--min-size","1.5 MB","--max-size","1.5 MB","--modified-from","2026-01-01","--modified-before","2026-01-02","--timezone","Africa/Cairo","--json"];
    let mut args=vec!["search","needle"];args.extend(shared);
    let output=command(directory.path(),&args,"");assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let rows:Value=serde_json::from_str(&text(&output)).unwrap();assert_eq!(rows.as_array().unwrap().len(),1);assert!(rows[0]["path"].as_str().unwrap().ends_with("included.pdf"));
    let mut args=vec!["search","--browse"];args.extend(shared);
    let output=command(directory.path(),&args,"");assert!(output.status.success());
    let page:Value=serde_json::from_str(&text(&output)).unwrap();assert_eq!(page["hits"].as_array().unwrap().len(),1);assert!(page["hits"][0]["segment_id"].is_null());assert_eq!(page["hits"][0]["size"],1_500_000);
    for (extension,expected) in [(".PDF",4),("png",0),("",0)] {
        let output=command(directory.path(),&["search","--browse","--extension",extension,"--json"],"");
        assert!(output.status.success());let page:Value=serde_json::from_str(&text(&output)).unwrap();assert_eq!(page["hits"].as_array().unwrap().len(),expected);
    }
    for args in [vec!["search","needle","--min-size","garbage"],vec!["search","--browse","needle"],vec!["search","needle","--modified-from","bad-date"],vec!["search","needle","--min-size","3MB","--max-size","1MB"]] {assert!(!command(directory.path(),&args,"").status.success());}
}
