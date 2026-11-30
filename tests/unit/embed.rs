//! Worker transport contracts, using a private shell peer instead of a model.
use super::*;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Peer {
    directory: TempDir,
    config: WorkerConfig,
}

impl Peer {
    fn new(ready: &str, replies: &[Value]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        std::fs::write(path.join("ready"), format!("\n{ready}\n")).unwrap();
        let replies = replies
            .iter()
            .map(|reply| format!("{reply}\n"))
            .collect::<String>();
        std::fs::write(path.join("replies"), replies).unwrap();
        std::fs::write(
            path.join("peer.sh"),
            r#"
cat "$1/ready"
while IFS= read -r request; do
    printf '%s\n' "$request" >> "$1/requests"
    case "$request" in *'"op":"quit"'*) exit 0;; esac
    IFS= read -r reply <&3 || exit 0
    printf '\n%s\n' "$reply"
done 3< "$1/replies"
"#,
        )
        .unwrap();
        let config = WorkerConfig {
            executable: "/bin/sh".into(),
            arguments: vec![
                path.join("peer.sh").to_str().unwrap().into(),
                path.to_str().unwrap().into(),
            ],
            environment: vec![("SNAPX_WORKER_FIXTURE".into(), "private".into())],
            log: None,
            background: false,
        };
        Self { directory, config }
    }

    fn ready(replies: &[Value]) -> Self {
        Self::new(&json!({"ready": true, "info": info()}).to_string(), replies)
    }

    fn start(&self) -> EmbeddingWorker {
        EmbeddingWorker::start(&self.config, false).unwrap()
    }

    fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.path().join("requests"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn info() -> WorkerInfo {
    WorkerInfo {
        model: "fixture".into(),
        revision: "abcdef1234".into(),
        runtime: "shell".into(),
        dtype: "f32".into(),
        dim: 2,
        text_only: false,
        load_seconds: Some(0.5),
    }
}

fn vectors(id: i64, rows: &[f32]) -> Value {
    let bytes: Vec<u8> = rows.iter().flat_map(|value| value.to_le_bytes()).collect();
    json!({"id": id, "ok": true, "dim": 2,
        "vectors": base64::engine::general_purpose::STANDARD.encode(bytes)})
}

#[test]
fn source_fingerprint_truncates_unicode_by_characters_and_includes_precision() {
    let mut model = info();
    assert_eq!(model.vector_source(), "fixture@abcdef1 shell f32");
    model.revision = "مرحبابالعالم".into();
    assert_eq!(model.vector_source(), "fixture@مرحبابا shell f32");
    model.revision.clear();
    assert_eq!(model.vector_source(), "fixture@ shell f32");
}

#[test]
fn helper_configuration_and_errors_are_actionable() {
    let config = WorkerConfig::helper("/private/snapx".into());
    assert_eq!(config.arguments, ["worker"]);
    assert!(config.environment.is_empty());
    assert!(config.log.is_none());
    assert!(!config.background);
    for (error, message) in [
        (
            WorkerError::NotFound("missing".into()),
            "worker not found: missing",
        ),
        (
            WorkerError::Failed("invalid".into()),
            "worker error: invalid",
        ),
        (WorkerError::Died("closed".into()), "worker stopped: closed"),
    ] {
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn handshake_empty_batches_and_explicit_close_do_not_send_embedding_requests() {
    let peer = Peer::ready(&[]);
    let mut worker = peer.start();
    assert_eq!(worker.info().model, "fixture");
    assert_eq!(worker.info().load_seconds, Some(0.5));
    assert!(worker.embed_texts(&[]).unwrap().is_empty());
    assert!(worker.embed_images(&[], 280).unwrap().is_empty());
    assert!(worker.embed_audio(&[]).unwrap().is_empty());
    worker.close();
    worker.close();
    assert_eq!(peer.requests(), [json!({"id": 0, "op": "quit"})]);
}

#[test]
fn requests_keep_unicode_paths_budgets_ids_and_float_byte_order() {
    let peer = Peer::ready(&[
        vectors(1, &[1.25, -2.5]),
        vectors(2, &[0.5, 0.75]),
        vectors(3, &[3.0, 4.0]),
    ]);
    let mut worker = peer.start();
    assert_eq!(
        worker.embed_texts(&["مرحبا\n你好".into()]).unwrap(),
        [vec![1.25, -2.5]]
    );
    assert_eq!(
        worker
            .embed_images(&["/tmp/a ' ;$(x).png".into()], 560)
            .unwrap()[0]
            .vector,
        Some(vec![0.5, 0.75])
    );
    assert_eq!(
        worker.embed_audio(&["/tmp/speech.wav".into()]).unwrap()[0].vector,
        Some(vec![3.0, 4.0])
    );
    drop(worker);
    assert_eq!(
        peer.requests(),
        [
            json!({"id": 1, "op": "text", "inputs": ["مرحبا\n你好"]}),
            json!({"id": 2, "op": "image", "inputs": ["/tmp/a ' ;$(x).png"], "budget": 560}),
            json!({"id": 3, "op": "audio", "inputs": ["/tmp/speech.wav"]}),
            json!({"id": 0, "op": "quit"}),
        ]
    );
}

#[test]
fn per_input_failures_keep_the_other_vectors_and_allow_the_next_request() {
    let mut reply = vectors(1, &[1.0, 2.0, 0.0, 0.0]);
    reply["errors"] = json!([null, "unreadable image"]);
    let peer = Peer::ready(&[reply, vectors(2, &[3.0, 4.0])]);
    let mut worker = peer.start();
    let rows = worker
        .embed_images(&["good".into(), "bad".into()], 280)
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].vector, Some(vec![1.0, 2.0]));
    assert!(rows[0].error.is_none());
    assert!(rows[1].vector.is_none());
    assert_eq!(rows[1].error.as_deref(), Some("unreadable image"));
    assert_eq!(
        worker.embed_texts(&["next".into()]).unwrap(),
        [vec![3.0, 4.0]]
    );
}

#[test]
fn malformed_replies_are_reported_without_panicking() {
    let wrong_id = vectors(99, &[1.0, 2.0]);
    let mut missing_id = vectors(1, &[1.0, 2.0]);
    missing_id.as_object_mut().unwrap().remove("id");
    for (reply, expected) in [
        (wrong_id, "reply out of order"),
        (missing_id, "reply out of order"),
        (
            json!({"id": 1, "ok": false, "error": "overloaded"}),
            "overloaded",
        ),
        (json!({"id": 1, "ok": true}), "no vectors"),
        (
            json!({"id": 1, "ok": true, "vectors": "%%%"}),
            "bad vectors",
        ),
        (vectors(1, &[1.0]), "got 1 floats"),
    ] {
        let peer = Peer::ready(&[reply]);
        let error = peer.start().embed_texts(&["one".into()]).unwrap_err();
        assert!(matches!(error, WorkerError::Failed(_)), "{error}");
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn omitted_dimension_uses_the_index_dimension() {
    let values = vec![0.5; DIMENSION];
    let mut reply = vectors(1, &values);
    reply.as_object_mut().unwrap().remove("dim");
    let peer = Peer::ready(&[reply]);
    assert_eq!(peer.start().embed_texts(&["one".into()]).unwrap(), [values]);
}

#[test]
fn malformed_binary_vector_lengths_and_dimensions_are_rejected() {
    let mut trailing_byte = vectors(1, &[1.0, 2.0]);
    let mut bytes = [1.0f32.to_le_bytes(), 2.0f32.to_le_bytes()].concat();
    bytes.push(0xff);
    trailing_byte["vectors"] = base64::engine::general_purpose::STANDARD
        .encode(bytes)
        .into();
    let mut zero = vectors(1, &[]);
    zero["dim"] = 0.into();
    let mut overflow = vectors(1, &[]);
    overflow["dim"] = json!(usize::MAX);
    for (reply, count) in [(trailing_byte, 1), (zero, 1), (overflow, 2)] {
        let peer = Peer::ready(&[reply]);
        assert!(matches!(
            peer.start().embed_texts(&vec!["a".into(); count]),
            Err(WorkerError::Failed(_))
        ));
    }
}

#[test]
fn invalid_handshakes_and_early_exit_report_initialization_failures() {
    for ready in [
        r#"{"ready":false,"error":"model missing"}"#,
        r#"{"ready":true}"#,
        "not json",
        "",
    ] {
        let peer = Peer::new(ready, &[]);
        // EOF during initialization, instead of a peer waiting for a request.
        std::fs::write(peer.directory.path().join("peer.sh"), "cat \"$1/ready\"\n").unwrap();
        let error = EmbeddingWorker::start(&peer.config, true)
            .err()
            .expect("handshake must fail");
        assert!(
            matches!(error, WorkerError::Failed(_) | WorkerError::Died(_)),
            "{error}"
        );
        if ready.contains("model missing") {
            assert!(error.to_string().contains("model missing"));
        }
    }
}

#[test]
fn spawn_and_log_creation_errors_include_the_failed_path() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing");
    let mut config = WorkerConfig::helper(missing.clone());
    let error = EmbeddingWorker::start(&config, false).err().unwrap();
    assert!(matches!(error, WorkerError::NotFound(_)));
    assert!(error.to_string().contains(missing.to_str().unwrap()));
    config.log = Some(missing.join("worker.log"));
    let error = EmbeddingWorker::start(&config, false).err().unwrap();
    assert!(error.to_string().contains("can't write"));
}

#[test]
fn worker_exit_includes_only_the_last_six_nonempty_log_lines() {
    let mut peer = Peer::ready(&[]);
    peer.config.log = Some(peer.directory.path().join("worker.log"));
    std::fs::write(
        peer.directory.path().join("peer.sh"),
        r#"
printf 'secret old line\n\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\n' >&2
cat "$1/ready"
IFS= read -r request
exit 0
"#,
    )
    .unwrap();
    let mut worker = peer.start();
    let error = worker.embed_audio(&["x".into()]).unwrap_err();
    assert!(matches!(error, WorkerError::Died(_)));
    let message = error.to_string();
    assert!(message.contains("worker log"));
    assert!(message.contains("line 1\n  line 2\n  line 3\n  line 4\n  line 5\n  line 6"));
    assert!(!message.contains("secret old line"));
}

#[test]
fn sending_after_close_returns_a_transport_error() {
    let peer = Peer::ready(&[]);
    let mut worker = peer.start();
    worker.close();
    assert!(matches!(
        worker.embed_texts(&["late".into()]),
        Err(WorkerError::Died(_))
    ));
}

#[test]
fn background_worker_receives_the_text_only_flag_and_private_environment() {
    let mut peer = Peer::ready(&[]);
    peer.config.background = true;
    std::fs::write(
        peer.directory.path().join("peer.sh"),
        r#"
printf '%s\n%s\n' "$2" "$SNAPX_WORKER_FIXTURE" > "$1/options"
cat "$1/ready"
while IFS= read -r request; do
    case "$request" in *'"op":"quit"'*) exit 0;; esac
done
"#,
    )
    .unwrap();
    let mut worker = EmbeddingWorker::start(&peer.config, true).unwrap();
    worker.close();
    assert_eq!(
        std::fs::read_to_string(peer.directory.path().join("options")).unwrap(),
        "--text-only\nprivate\n"
    );
}

#[test]
fn close_kills_and_reaps_a_worker_that_does_not_respond_to_quit() {
    let peer = Peer::ready(&[]);
    std::fs::write(
        peer.directory.path().join("peer.sh"),
        "cat \"$1/ready\"\nexec /bin/sleep 30\n",
    )
    .unwrap();
    let mut worker = peer.start();
    worker.close();
    assert!(worker.child.try_wait().unwrap().is_some());
    worker.close();
}

#[test]
fn interactive_deadlines_bound_startup_and_an_incomplete_reply() {
    let peer = Peer::ready(&[]);
    let script = peer.directory.path().join("peer.sh");
    std::fs::write(&script, "exec /bin/sleep 30\n").unwrap();
    let error =
        EmbeddingWorker::start_with_timeout(&peer.config, false, Duration::from_millis(100))
            .err()
            .expect("startup should time out");
    assert!(error.to_string().contains("deadline exceeded"));

    std::fs::write(
        &script,
        r#"
cat "$1/ready"
IFS= read -r request
printf '{"id":1,'
exec /bin/sleep 30
"#,
    )
    .unwrap();
    let mut worker =
        EmbeddingWorker::start_with_timeout(&peer.config, false, Duration::from_secs(1)).unwrap();
    let error = worker.embed_texts(&["slow".into()]).unwrap_err();
    assert!(error.to_string().contains("deadline exceeded"));
    assert!(worker.child.try_wait().unwrap().is_some());
}

#[test]
fn startup_and_request_deadlines_are_independent() {
    let peer = Peer::ready(&[]);
    std::fs::write(peer.directory.path().join("peer.sh"), r#"
sleep 0.3
cat "$1/ready"
IFS= read -r request
exec /bin/sleep 30
"#).unwrap();
    let mut worker = EmbeddingWorker::start_with_timeouts(
        &peer.config, false, Duration::from_secs(5), Duration::from_millis(100),
    ).unwrap();
    assert_eq!(worker.timeout, Some(Duration::from_millis(100)));
    assert!(worker.embed_texts(&["slow".into()]).unwrap_err().to_string().contains("deadline exceeded"));
}

#[test]
fn compatible_http_probes_allow_rounding_drift_but_reject_a_different_space() {
    let mut reference = vec![0.; DIMENSION];
    reference[0] = 1.;
    let mut rounded = reference.clone();
    rounded[0] = 0.9997;
    rounded[1] = 0.005;
    let mut other = vec![0.; DIMENSION];
    other[1] = 1.;
    let source = |endpoint: &str, vector: &[f32]| {
        let probe = base64::engine::general_purpose::STANDARD.encode(crate::vectors::half(vector));
        format!("model@http:{endpoint}/probe-v1:{probe}")
    };
    let indexed = source("one", &reference);
    assert_ne!(indexed, source("one", &rounded));
    assert!(compatible_sources(&indexed, &source("one", &rounded)));
    assert!(!compatible_sources(&indexed, &source("one", &other)));
    assert!(!compatible_sources(&indexed, &source("two", &reference)));
    assert!(!compatible_sources(
        &indexed,
        "model@server llama-swap-http q8_0"
    ));
}
