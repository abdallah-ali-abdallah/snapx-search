//! Doctor uses synthetic profiles only: no launcher, clipboard, user index, or model.

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::{json, Value};
use snapx::diagnostics::{
    self, DiagnosticContext, DiagnosticOptions, EmbeddingSource, Evidence, Status, ToolSpec,
};

fn context(root: &Path) -> DiagnosticContext {
    let mut context = DiagnosticContext::new(
        "test",
        root.join("config/settings.json"),
        root.join("index"),
    );
    context.home_directory = root.to_path_buf();
    context.executable = Some(PathBuf::from("/bin/true"));
    context
}

fn check<'a>(report: &'a diagnostics::DiagnosticReport, id: &str) -> &'a diagnostics::CheckResult {
    report
        .checks
        .iter()
        .find(|check| check.id == id)
        .unwrap_or_else(|| panic!("missing check {id}"))
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut result = BTreeMap::new();
    fn visit(path: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, result);
                } else {
                    result.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
    }
    visit(root, &mut result);
    result
}

fn database(context: &DiagnosticContext, version: i64) -> Connection {
    fs::create_dir_all(&context.index_directory).unwrap();
    let db = Connection::open(context.index_directory.join("index.sqlite")).unwrap();
    db.execute_batch(&format!("PRAGMA user_version={version}; CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE files(id INTEGER PRIMARY KEY); CREATE TABLE segments(id INTEGER PRIMARY KEY,file INTEGER REFERENCES files(id),vec BLOB);")).unwrap();
    db
}

#[test]
fn empty_profile_stays_empty_and_reports_unchecked_runtime() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let before = snapshot(root.path());
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(report.schema_version, 1);
    assert_eq!(report.exit_code(), 0);
    assert_eq!(check(&report, "settings").status, Status::Warning);
    assert_eq!(check(&report, "index.main").status, Status::Warning);
    assert_eq!(
        check(&report, "embedding.local_models").status,
        Status::NotApplicable
    );
    assert_eq!(
        check(&report, "embedding.runtime").status,
        Status::NotChecked
    );
    assert_eq!(before, snapshot(root.path()));
    assert!(!context.settings_file.parent().unwrap().exists());
    let wire = serde_json::to_value(&report).unwrap();
    assert_eq!(wire["schema_version"], 1);
    assert_eq!(wire["checks"][0]["status"], "ok");
    let roundtrip: diagnostics::DiagnosticReport = serde_json::from_value(wire).unwrap();
    assert_eq!(roundtrip, report);
    for check in &report.checks {
        assert!(report.human().contains(&check.id));
        assert!(report.human().contains(&check.message));
    }
}

#[test]
fn corrupt_settings_and_nonregular_index_errors_stay_structured_without_mutations() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    fs::create_dir_all(context.settings_file.parent().unwrap()).unwrap();
    fs::write(&context.settings_file, b"{secret-private-content").unwrap();
    fs::create_dir_all(&context.index_directory).unwrap();
    fs::write(
        context.index_directory.join("index.sqlite"),
        vec![b'x'; 100],
    )
    .unwrap();
    let before = snapshot(root.path());
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            ..Default::default()
        },
    );
    assert_eq!(check(&report, "settings").status, Status::Error);
    assert_eq!(check(&report, "index.main").status, Status::Error);
    assert_eq!(report.exit_code(), 1);
    assert!(!report.human().contains("secret-private-content"));
    assert_eq!(before, snapshot(root.path()));
    for bytes in [b"[]".as_slice(), b"{\"roots\":3}".as_slice()] {
        fs::write(&context.settings_file, bytes).unwrap();
        assert_eq!(
            check(
                &diagnostics::run(&context, &DiagnosticOptions::default()),
                "settings"
            )
            .status,
            Status::Error
        );
    }
}

#[test]
fn settings_limit_and_read_permission_errors_do_not_copy_file_contents() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    fs::create_dir_all(context.settings_file.parent().unwrap()).unwrap();
    fs::write(&context.settings_file, vec![b'x'; 1024 * 1024 + 1]).unwrap();
    assert_eq!(
        check(
            &diagnostics::run(&context, &DiagnosticOptions::default()),
            "settings"
        )
        .status,
        Status::Error
    );
    fs::write(&context.settings_file, b"{}").unwrap();
    fs::set_permissions(&context.settings_file, fs::Permissions::from_mode(0)).unwrap();
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    fs::set_permissions(&context.settings_file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(check(&report, "settings").status, Status::Error);
}

#[test]
fn old_and_new_schema_are_read_without_migration_or_journal_changes() {
    for (version, status) in [
        (1, Status::Warning),
        (snapx::store::SCHEMA_VERSION, Status::Ok),
        (99, Status::Error),
    ] {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let db = database(&context, version);
        drop(db);
        let before = snapshot(root.path());
        for deep in [false, true] {
            let report = diagnostics::run(
                &context,
                &DiagnosticOptions {
                    deep,
                    ..Default::default()
                },
            );
            assert_eq!(check(&report, "index.main.schema").status, status);
        }
        assert_eq!(before, snapshot(root.path()));
        let db = Connection::open(context.index_directory.join("index.sqlite")).unwrap();
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
    }
}

#[test]
fn deep_checks_real_wal_snapshot_while_writer_remains_open_without_schema_edits() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let db = database(&context, 1);
    db.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; PRAGMA user_version={}; \
         INSERT INTO files(id) VALUES(1); INSERT INTO segments(file,vec) VALUES(1,zeroblob(1536));",
        snapx::store::SCHEMA_VERSION
    ))
    .unwrap();
    let path = context.index_directory.join("index.sqlite");
    let bytes_before = fs::read(&path).unwrap();
    let wal_before = fs::read(path.with_file_name("index.sqlite-wal")).unwrap();
    let light = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(
        check(&light, "index.main.schema").status,
        Status::NotChecked
    );
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            ..Default::default()
        },
    );
    assert_eq!(check(&report, "index.main.schema").status, Status::Ok);
    assert_eq!(check(&report, "index.main.quick_check").status, Status::Ok);
    assert_eq!(
        check(&report, "index.main.vector_dimensions").status,
        Status::Ok
    );
    assert_eq!(bytes_before, fs::read(&path).unwrap());
    assert_eq!(
        wal_before,
        fs::read(path.with_file_name("index.sqlite-wal")).unwrap()
    );
    db.execute_batch("INSERT INTO files(id) VALUES(2)").unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn clean_wal_index_does_not_gain_coordination_files() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let db = database(&context, snapx::store::SCHEMA_VERSION);
    db.execute_batch("PRAGMA journal_mode=WAL").unwrap();
    drop(db);
    let before = snapshot(root.path());
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            ..Default::default()
        },
    );
    assert_eq!(
        check(&report, "index.main.structure").status,
        Status::NotChecked
    );
    assert_eq!(before, snapshot(root.path()));
}

#[test]
fn deep_reports_foreign_key_and_vector_sample_failures_without_record_content() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let db = database(&context, snapx::store::SCHEMA_VERSION);
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO segments(file,vec) VALUES(999,zeroblob(2)); INSERT INTO meta VALUES('vector_source','private-token-vector-source')").unwrap();
    drop(db);
    let before = snapshot(root.path());
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            ..Default::default()
        },
    );
    assert_eq!(
        check(&report, "index.main.foreign_keys").status,
        Status::Error
    );
    assert_eq!(
        check(&report, "index.main.vector_dimensions").status,
        Status::Error
    );
    assert_eq!(
        check(&report, "index.main.vector_source").status,
        Status::Warning
    );
    assert!(!report.human().contains("private-token"));
    assert_eq!(before, snapshot(root.path()));
}

#[test]
fn locked_database_check_is_bounded_and_does_not_interfere_with_writer() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let db = database(&context, snapx::store::SCHEMA_VERSION);
    db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let started = Instant::now();
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            timeout: Duration::from_millis(30),
            ..Default::default()
        },
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(check(&report, "index.main.structure").status, Status::Error);
    db.execute_batch("ROLLBACK").unwrap();
}

fn helper(root: &Path, name: &str, script: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[test]
fn default_does_not_execute_helpers_and_explicit_probes_are_bounded() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    let marker = root.path().join("ran");
    let path = helper(
        root.path(),
        "version",
        &format!("touch '{}'; printf private-secret-output", marker.display()),
    );
    context.tools = vec![ToolSpec {
        id: "fixture".into(),
        executable: Some(path),
        version_arguments: Some(vec!["--version".into()]),
    }];
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert!(!marker.exists());
    assert_eq!(
        check(&report, "tools.fixture.runtime").status,
        Status::NotChecked
    );
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            probe_tools: true,
            ..Default::default()
        },
    );
    assert!(marker.exists());
    assert_eq!(check(&report, "tools.fixture.runtime").status, Status::Ok);
    assert!(!report.human().contains("private-secret-output"));
    for (name, script, message, timeout) in [
        ("slow", "sleep 30", "timed out", 80),
        ("large", "printf '%2048s' private-secret-output >&2", "byte limit", 1000),
        ("fail", "exit 7", "unsuccessfully", 1000),
    ] {
        context.tools[0].executable = Some(helper(root.path(), name, script));
        let started = Instant::now();
        let report = diagnostics::run(
            &context,
            &DiagnosticOptions {
                probe_tools: true,
                timeout: Duration::from_millis(timeout),
                max_output_bytes: 1024,
                ..Default::default()
            },
        );
        let result = check(&report, "tools.fixture.runtime");
        assert_eq!(result.status, Status::Error);
        assert!(result.message.contains(message), "{}", result.message);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!report.human().contains("private-secret-output"));
    }
}

#[test]
fn helpers_without_safe_version_contract_are_not_started_and_missing_tools_are_explicit() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    let marker = root.path().join("unsafe-helper-ran");
    let unsafe_helper = helper(root.path(), "unsafe-helper", &format!("touch '{}'", marker.display()));
    context.tools = vec![
        ToolSpec {
            id: "ocr".into(),
            executable: Some(unsafe_helper),
            version_arguments: None,
        },
        ToolSpec {
            id: "missing".into(),
            executable: None,
            version_arguments: Some(vec!["--version".into()]),
        },
    ];
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            probe_tools: true,
            ..Default::default()
        },
    );
    assert_eq!(
        check(&report, "tools.ocr.runtime").status,
        Status::NotChecked
    );
    assert_eq!(check(&report, "tools.missing").status, Status::Warning);
    assert!(!marker.exists(), "a helper without a safe version contract was executed");
}

fn server(body: String, status: &str, delay: Duration) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
    let status = status.to_string();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST /v1/embeddings HTTP/1.1\r\n");
        let mut length = 0;
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
        }
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["input"], json!(["snapx diagnostic probe"]));
        std::thread::sleep(delay);
        let _=write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    });
    (endpoint, worker)
}

#[test]
fn embedding_probes_validate_finite_dimensions_status_json_output_bounds_and_deadline() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    let mut vector = vec![0.0; 768];
    vector[0] = 1.0;
    let good = json!({"data":[{"embedding":vector}]}).to_string();
    for (body, status, delay, limit, expected) in [
        (good, "200 OK", 0, 65536, Status::Ok),
        (
            "not-json private-secret".into(),
            "200 OK",
            0,
            65536,
            Status::Error,
        ),
        ("{}".into(), "503 Unavailable", 0, 65536, Status::Error),
        ("x".repeat(5000), "200 OK", 0, 1024, Status::Error),
        ("{}".into(), "200 OK", 180, 65536, Status::Error),
        (
            json!({"data":[{"embedding":vec![0.0;768]}]}).to_string(),
            "200 OK",
            0,
            65536,
            Status::Error,
        ),
    ] {
        let (endpoint, worker) = server(body, status, Duration::from_millis(delay));
        context.embedding = EmbeddingSource::Http {
            endpoint,
            model: "fixture".into(),
        };
        let started = Instant::now();
        let report = diagnostics::run(
            &context,
            &DiagnosticOptions {
                probe_embedding: true,
                timeout: Duration::from_millis(70),
                max_output_bytes: limit,
                ..Default::default()
            },
        );
        assert_eq!(check(&report, "embedding.runtime").status, expected);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!report.human().contains("private-secret"));
        worker.join().unwrap();
    }
}

#[test]
fn endpoints_are_redacted_and_validation_uses_existing_address_policy() {
    assert_eq!(
        diagnostics::redact_endpoint(
            "https://user:password@127.0.0.1:8080/private-token-path?token=secret#private"
        ),
        "https://127.0.0.1:8080"
    );
    assert_eq!(
        diagnostics::redact_endpoint("http://[::1]:8080/v1/embeddings"),
        "http://[::1]:8080"
    );
    assert_eq!(
        diagnostics::redact_endpoint("secret invalid"),
        "[invalid endpoint]"
    );
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    context.embedding = EmbeddingSource::Http {
        endpoint: "http://user:password@127.0.0.1/private?token=secret".into(),
        model: "fixture".into(),
    };
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            probe_embedding: true,
            ..Default::default()
        },
    );
    assert_eq!(
        check(&report, "embedding.configuration").status,
        Status::Error
    );
    assert_eq!(
        check(&report, "embedding.runtime").status,
        Status::NotChecked
    );
    let wire = serde_json::to_string(&report).unwrap();
    for secret in ["user", "password", "token", "private?"] {
        assert!(!wire.contains(secret));
    }
}

#[test]
fn native_model_presence_is_not_a_checksum_and_deep_detects_wrong_files() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    context.embedding = EmbeddingSource::Native;
    context.model_directories = vec![root.path().join("Models")];
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(check(&report, "embedding.model.text").status, Status::Error);
    fs::create_dir(&context.model_directories[0]).unwrap();
    fs::write(
        context.model_directories[0].join(snapx::model_files::TEXT.name),
        b"not-a-model",
    )
    .unwrap();
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(
        check(&report, "embedding.model.text.checksum").status,
        Status::NotChecked
    );
    let report = diagnostics::run(
        &context,
        &DiagnosticOptions {
            deep: true,
            ..Default::default()
        },
    );
    assert_eq!(
        check(&report, "embedding.model.text.checksum").status,
        Status::Error
    );
    assert_eq!(
        check(&report, "embedding.model.text.checksum").evidence,
        Evidence::Checksum
    );
}

#[test]
fn cancellation_and_invalid_budgets_produce_valid_reports_without_work() {
    let root = tempfile::tempdir().unwrap();
    let context = context(root.path());
    let options = DiagnosticOptions::default();
    options.cancellation.store(true, Ordering::Relaxed);
    let report = diagnostics::run(&context, &options);
    assert_eq!(check(&report, "cancelled").status, Status::NotChecked);
    assert!(snapshot(root.path()).is_empty());
    for options in [
        DiagnosticOptions {
            timeout: Duration::ZERO,
            ..Default::default()
        },
        DiagnosticOptions {
            max_output_bytes: 0,
            ..Default::default()
        },
    ] {
        let report = diagnostics::run(&context, &options);
        assert_eq!(check(&report, "options").status, Status::Error);
        assert!(serde_json::to_string(&report).is_ok());
    }
}

#[test]
fn desktop_uses_saved_server_settings_and_explicit_context_can_choose_the_index() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    fs::create_dir_all(context.settings_file.parent().unwrap()).unwrap();
    let saved = root.path().join("saved-index");
    fs::create_dir(&saved).unwrap();
    fs::write(saved.join("index.sqlite"), vec![b'x'; 100]).unwrap();
    fs::write(&context.settings_file,serde_json::to_vec(&json!({"embedding_source":"server","embedding_endpoint":"http://127.0.0.1:9","embedding_model":"saved-fixture","index_directory":saved})).unwrap()).unwrap();
    context.embedding = EmbeddingSource::Native;
    context.use_saved_embedding_settings = true;
    context.use_saved_index_directory = true;
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(
        check(&report, "embedding.local_models").status,
        Status::NotApplicable
    );
    assert!(check(&report, "embedding.configuration")
        .message
        .contains("127.0.0.1:9"));
    assert_eq!(check(&report, "index.main").status, Status::Error);
    context.use_saved_index_directory = false;
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(check(&report, "index.main").status, Status::Warning);
    fs::write(
        &context.settings_file,
        br#"{"embedding_source":"server","embedding_endpoint":"http://example.com"}"#,
    )
    .unwrap();
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(
        check(&report, "embedding.configuration").status,
        Status::Error
    );
    fs::write(&context.settings_file, b"broken").unwrap();
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    assert_eq!(
        check(&report, "embedding.configuration").status,
        Status::Error
    );
}

#[test]
fn ocr_assets_and_native_model_sizes_are_metadata_only() {
    let root = tempfile::tempdir().unwrap();
    let mut context = context(root.path());
    let folder = root.path().join("Models");
    fs::create_dir(&folder).unwrap();
    for model in snapx::model_files::ALL {
        let file = fs::File::create(folder.join(model.name)).unwrap();
        file.set_len(model.bytes).unwrap();
    }
    context.embedding = EmbeddingSource::Native;
    context.model_directories = vec![folder.clone()];
    context.ocr_model_directories = vec![folder.clone()];
    fs::write(folder.join("fixture.onnx"), b"metadata only").unwrap();
    let report = diagnostics::run(&context, &DiagnosticOptions::default());
    for id in [
        "embedding.model.text",
        "embedding.model.media",
        "ocr.models",
    ] {
        assert_eq!(check(&report, id).status, Status::Ok);
        assert_eq!(check(&report, id).evidence, Evidence::Metadata);
    }
    assert_eq!(
        check(&report, "embedding.model.media.checksum").status,
        Status::NotChecked
    );
    context.ocr_model_directories = vec![root.path().join("absent")];
    assert_eq!(
        check(
            &diagnostics::run(&context, &DiagnosticOptions::default()),
            "ocr.models"
        )
        .status,
        Status::Warning
    );
}
