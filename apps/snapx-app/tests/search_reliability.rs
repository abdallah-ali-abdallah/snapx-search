//! These fixtures exercise the real CLI, search host and index service with private data and a loopback encoder.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(5);

struct Server {
    url: String,
    axis: Arc<AtomicUsize>,
    started: mpsc::Receiver<()>,
    stalled: Arc<(Mutex<bool>, Condvar)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn new(axis: usize) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
        let axis = Arc::new(AtomicUsize::new(axis));
        let (started_tx, started) = mpsc::channel();
        let stalled = Arc::new((Mutex::new(false), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (axis_for_thread, stalled_for_thread, stop_for_thread) =
            (axis.clone(), stalled.clone(), stop.clone());
        let thread = thread::spawn(move || {
            while !stop_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let axis = axis_for_thread.load(Ordering::Relaxed);
                        let _ = Self::respond(stream, axis, &stalled_for_thread, &started_tx);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("loopback fixture: {error}"),
                }
            }
        });
        Self {
            url,
            axis,
            started,
            stalled,
            stop,
            thread: Some(thread),
        }
    }

    fn respond(
        mut stream: TcpStream,
        axis: usize,
        stalled: &(Mutex<bool>, Condvar),
        started: &mpsc::Sender<()>,
    ) -> anyhow::Result<()> {
        stream.set_read_timeout(Some(WAIT))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
            if let Some((header, value)) = line.split_once(':') {
                if header.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse()?;
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let request: Value = serde_json::from_slice(&body)?;
        let inputs = request["input"].as_array().expect("embedding request");
        let (lock, condition) = stalled;
        let mut held = lock.lock().unwrap();
        let probe = inputs
            .first()
            .and_then(Value::as_str)
            .is_some_and(|text| text.starts_with("Snapx embedding identity check"));
        if *held && !probe {
            started.send(())?;
            let (next, _) = condition
                .wait_timeout_while(held, WAIT, |held| *held)
                .unwrap();
            held = next;
        }
        drop(held);
        let mut vector = vec![0.0; 768];
        vector[axis] = 1.0;
        let reply = json!({"data": inputs.iter().map(|_| json!({"embedding": vector})).collect::<Vec<_>>()}).to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())?;
        Ok(())
    }

    fn stall(&self, enabled: bool) {
        *self.stalled.0.lock().unwrap() = enabled;
        self.stalled.1.notify_all();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stall(false);
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    files: PathBuf,
    index: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let files = directory.path().join("files");
        std::fs::create_dir(&files).unwrap();
        let index = directory.path().join("index");
        Self {
            directory,
            files,
            index,
        }
    }

    fn command(&self, op: &str) -> Command {
        let root = self.directory.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_snapx"));
        command
            .args([op, "--index"])
            .arg(&self.index)
            .env_clear()
            .env("HOME", root)
            .env("TMPDIR", root)
            .env("SNAPX_ROOT", root.join("profile"))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        command
    }

    fn encoder(command: &mut Command, endpoint: &str, model: &str) {
        command
            .env("SNAPX_EMBED_URL", endpoint)
            .env("SNAPX_EMBED_MODEL", model);
    }

    fn index(&self, endpoint: &str, extra: &[&str]) -> Output {
        let mut command = self.command("index");
        Self::encoder(&mut command, endpoint, "fixture");
        command.arg(&self.files).args(extra).output().unwrap()
    }

    fn database(&self) -> Connection {
        Connection::open(self.index.join("index.sqlite")).unwrap()
    }

    fn counts(&self) -> (i64, i64, i64) {
        self.database().query_row(
            "SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM segments WHERE kind <> 'name'),
                (SELECT count(*) FROM segments WHERE vec IS NOT NULL)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap()
    }
}

struct Host {
    child: Child,
    input: ChildStdin,
    lines: mpsc::Receiver<Value>,
}

impl Host {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let reply = serde_json::from_str(&line).unwrap();
                if send.send(reply).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            lines,
        }
    }

    fn send(&mut self, request: Value) {
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
    }

    fn receive(&self) -> Value {
        self.lines
            .recv_timeout(WAIT)
            .expect("did not receive a reply")
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn good(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn document(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(
        &path,
        "An archive report explains how to grow lavender and persimmons. ".repeat(25),
    )
    .unwrap();
    path
}

#[test]
fn partial_crawl_preserves_indexed_passages_and_removes_confirmed_deletions() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let model = Server::new(0);
    let fixture = Fixture::new();
    let nested = fixture.files.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let retained = document(&nested, "report.txt");
    let deleted = document(&fixture.files, "deleted.txt");
    good(fixture.index(&model.url, &[]));
    assert_eq!(fixture.counts(), (2, 2, 2));
    std::fs::remove_file(deleted).unwrap();
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0)).unwrap();
    let result = fixture.index("http://127.0.0.1:9/v1/embeddings", &["--limit", "0"]);
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("Incomplete scan"));
    assert!(good(result).contains("1 removed"));
    assert_eq!(fixture.counts(), (1, 1, 1));
    assert!(retained.exists());
    std::fs::remove_file(retained).unwrap();
    assert!(good(fixture.index(&model.url, &["--limit", "0"])).contains("1 removed"));
    assert_eq!(fixture.counts(), (0, 0, 0));
}

#[test]
fn model_changes_require_verification_and_leave_keyword_passages_during_rebuild() {
    let first = Server::new(0);
    let second = Server::new(1);
    let fixture = Fixture::new();
    document(&fixture.files, "report.txt");
    good(fixture.index(&first.url, &[]));
    let count = (1, 1, 1);
    assert_eq!(fixture.counts(), count);
    let fingerprint = |fixture: &Fixture| -> String {
        fixture
            .database()
            .query_row(
                "SELECT value FROM meta WHERE key='fingerprint'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let original = fingerprint(&fixture);

    let mismatch = fixture.index(&second.url, &[]);
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("--reindex"));
    assert_eq!(fixture.counts(), count);

    // A closed port is retried with backoff; a 400 response is the fast,
    // deterministic "server rejected the model" path this test is about.
    let offline = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = offline.local_addr().unwrap();
    thread::spawn(move || {
        for stream in offline.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let unavailable = format!("http://{address}/v1/embeddings");
    for endpoint in [&unavailable, &second.url] {
        let mut command = fixture.command("index-service");
        Fixture::encoder(&mut command, endpoint, "replacement");
        let mut service = Host::start(
            command
                .args(["--backfill", "--linger", "0"])
                .arg(&fixture.files),
        );
        let mut events = Vec::new();
        while events.last().is_none_or(|event| event != "exit") {
            events.push(service.receive()["event"].as_str().unwrap().to_string());
        }
        assert_eq!(service.child.wait().unwrap().code(), Some(1));
        assert!(events.iter().any(|event| event == "error"));
        assert!(events.iter().all(|event| event != "reindex"));
        assert_eq!(fixture.counts(), count);
        assert_eq!(fingerprint(&fixture), original);
    }

    good(fixture.index(&second.url, &["--reindex", "--limit", "0"]));
    assert_eq!(fixture.counts(), (1, 1, 0));
    let mut command = fixture.command("search");
    Fixture::encoder(&mut command, &second.url, "fixture");
    let result: Value = serde_json::from_str(&good(
        command.args(["lavender", "--json"]).output().unwrap(),
    ))
    .unwrap();
    assert_eq!(result[0]["segment"], "chunk");
    good(fixture.index(&second.url, &[]));
    assert_eq!(fixture.counts(), count);
    assert_ne!(fingerprint(&fixture), original);

    let mut command = fixture.command("serve");
    Fixture::encoder(&mut command, &second.url, "fixture");
    let mut host = Host::start(&mut command);
    host.send(json!({"id":1,"op":"search","query":"lavender"}));
    assert_eq!(host.receive()["meaning"], true);

    second.axis.store(0, Ordering::Relaxed);
    let changed_in_place = fixture.index(&second.url, &[]);
    assert!(String::from_utf8_lossy(&changed_in_place.stderr).contains("--reindex"));
    assert_eq!(fixture.counts(), count);
    good(fixture.index(&second.url, &["--reindex"]));
    host.send(json!({"id":2,"op":"reload"}));
    assert_eq!(host.receive(), json!({"id":2,"ok":true}));
    host.send(json!({"id":3,"op":"search","query":"lavender"}));
    assert_eq!(host.receive()["meaning"], true);
}

#[test]
fn keyword_lane_and_scope_changes_work_while_an_embedding_is_in_flight() {
    let model = Server::new(0);
    let fixture = Fixture::new();
    document(&fixture.files, "report.txt");
    good(fixture.index(&model.url, &[]));
    let mut command = fixture.command("serve");
    Fixture::encoder(&mut command, &model.url, "fixture");
    let mut host = Host::start(&mut command);

    model.stall(true);
    host.send(json!({"id":1,"op":"search","query":"garden","meaning":true}));
    model.started.recv_timeout(WAIT).unwrap();
    host.send(json!({"id":2,"op":"search","query":"lavender","meaning":false}));
    let keyword = host
        .lines
        .recv_timeout(Duration::from_secs(2))
        .expect("keyword search waited for inference");
    assert_eq!(keyword["id"], 2);
    assert_eq!(keyword["hits"].as_array().unwrap().len(), 1);
    host.send(json!({"id":3,"op":"configure","roots":[]}));
    assert_eq!(host.receive()["id"], 3);
    host.send(json!({"id":4,"op":"search","query":"lavender","meaning":false}));
    assert_eq!(host.receive()["hits"], json!([]));
    model.stall(false);
    assert_eq!(host.receive(), json!({"id":1,"skipped":true}));

    model.stall(true);
    host.send(
        json!({"id":5,"op":"rank","query":"lavender","texts":["one","two"],"preview_generation":1}),
    );
    model.started.recv_timeout(WAIT).unwrap();
    host.send(json!({"id":6,"op":"capabilities"}));
    assert_eq!(
        host.lines.recv_timeout(Duration::from_secs(2)).unwrap()["id"],
        6
    );
    host.send(json!({"op":"invalidate_preview","preview_generation":2}));
    // This foreground reply confirms that stdin processing already observed invalidation.
    host.send(json!({"id":7,"op":"capabilities"}));
    assert_eq!(host.receive()["id"], 7);
    model.stall(false);
    assert_eq!(host.receive(), json!({"id":5,"skipped":true}));
}

#[test]
fn mcp_uses_saved_encoder_and_cli_reports_keyword_fallback() {
    let model = Server::new(0);
    let fixture = Fixture::new();
    document(&fixture.files, "report.txt");
    good(fixture.index(&model.url, &[]));
    let dir = fixture.directory.path().join("profile/config");
    std::fs::create_dir_all(&dir).unwrap();
    let save_endpoint = |endpoint: &str| {
        let saved = json!({
            "roots": [fixture.files], "embedding_source": "server",
            "embedding_endpoint": endpoint, "embedding_model": "fixture"
        });
        std::fs::write(dir.join("settings.json"), saved.to_string()).unwrap();
    };
    save_endpoint(&model.url);
    let mut host = Host::start(&mut fixture.command("mcp"));
    let search = |host: &mut Host, id| {
        host.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"search","arguments":{"query":"lavender"}}}));
        host.receive()["result"]["structuredContent"].clone()
    };
    assert_eq!(search(&mut host, 1)["meaning"], true);

    let replacement = Server::new(1);
    save_endpoint(&replacement.url);
    let fallback = search(&mut host, 2);
    assert_eq!(fallback["meaning"], false);
    assert!(fallback["encoder_error"]
        .as_str()
        .unwrap()
        .contains("encoder is"));
    assert_eq!(fallback["results"].as_array().unwrap().len(), 1);
    save_endpoint(&model.url);
    assert_eq!(search(&mut host, 3)["meaning"], true);

    let unavailable = model.url.clone();
    drop(model);
    let result = fixture
        .command("search")
        .args(["lavender", "--json"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("Keyword-only search"));
    assert!(!serde_json::from_str::<Vec<Value>>(&good(result))
        .unwrap()
        .is_empty());
    let mut host = Host::start(&mut fixture.command("serve"));
    host.send(json!({"id":1,"op":"search","query":"lavender"}));
    let reply = host.receive();
    assert_eq!(reply["meaning"], false);
    assert!(reply["encoder_error"]
        .as_str()
        .unwrap()
        .contains(&unavailable));
    assert_eq!(reply["hits"].as_array().unwrap().len(), 1);
}

#[test]
fn heic_image_queries_work_through_cli_serve_and_mcp() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rotated.heic");
    let decoded = snapx::image::prepare_heif(&source, 1600, snapx::image::HEIF_REFERENCE_LIMITS,
        &AtomicBool::new(false));
    if let Err(error) = decoded {
        assert!(std::env::var_os("SNAPX_REQUIRE_HEIF").is_none(), "HEIF required: {error}");
        eprintln!("skipped HEIF test: {error}");
        return;
    }
    let model = Server::new(0);
    let fixture = Fixture::new();
    let photo = fixture.files.join("phone.HEIC");
    std::fs::copy(source, &photo).unwrap();
    good(fixture.index(&model.url, &[]));

    let mut command = fixture.command("search");
    Fixture::encoder(&mut command, &model.url, "fixture");
    let result: Value = serde_json::from_str(&good(command.arg("--image").arg(&photo).arg("--json").output().unwrap())).unwrap();
    assert_eq!(result[0]["path"], photo.to_str().unwrap());

    let mut command = fixture.command("serve");
    Fixture::encoder(&mut command, &model.url, "fixture");
    let mut host = Host::start(&mut command);
    host.send(json!({"id":1,"op":"configure","roots":[fixture.files]}));
    assert_eq!(host.receive()["id"], 1);
    host.send(json!({"id":2,"op":"search","query":"","image":photo}));
    let reply = host.receive();
    assert_eq!(reply["image"], true, "{reply}");
    assert_eq!(reply["hits"][0]["path"], photo.to_str().unwrap());
    drop(host);

    let settings = fixture.directory.path().join("profile/config");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("settings.json"), json!({
        "roots":[fixture.files], "embedding_source":"server",
        "embedding_endpoint":model.url, "embedding_model":"fixture"
    }).to_string()).unwrap();
    let mut host = Host::start(&mut fixture.command("mcp"));
    host.send(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"search","arguments":{"image":photo}}}));
    let reply = host.receive();
    let result = &reply["result"]["structuredContent"];
    assert_eq!(result["image"], true, "{reply}");
    assert_eq!(result["results"][0]["path"], photo.to_str().unwrap());
}
