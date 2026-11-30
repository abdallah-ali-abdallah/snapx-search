//! HTTP activity events are produced by the actual indexing service, without a live model or personal files.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};
use serde_json::{json, Value};

#[derive(Default)]
struct RefillGate {
    media_started: usize, first_waiting: bool, refilled: bool, block_first: bool, fail_first: bool,
    capacity: usize, in_flight: usize, throttled: usize,
}
type SharedGate = Arc<(Mutex<RefillGate>, Condvar)>;

fn embedding_server(delay: Duration, gate: Option<SharedGate>) -> (std::net::SocketAddr, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let stopping = Arc::new(AtomicBool::new(false));
    let finished = stopping.clone();
    let server = std::thread::spawn(move || {
        let mut workers = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(90);
        while !finished.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let gate = gate.clone();
                    workers.push(std::thread::spawn(move || {
                    stream.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                    let mut input = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let mut length = 0;
                    loop {
                        line.clear(); input.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() { break; }
                        if let Some((name, value)) = line.split_once(':') {
                            if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
                        }
                    }
                    let mut data = vec![0; length]; input.read_exact(&mut data).unwrap();
                    let request: Value = serde_json::from_slice(&data).unwrap();
                    let media = request["input"][0].is_object();
                    if media {
                        if let Some(gate) = gate.as_ref() {
                            let (lock, wake) = &**gate;
                            let mut state = lock.lock().unwrap();
                            state.media_started += 1;
                            if state.media_started == 1 && state.fail_first {
                                drop(state);
                                write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                                return;
                            }
                            if state.capacity > 0 && state.in_flight >= state.capacity {
                                state.throttled += 1;
                                drop(state);
                                write!(stream, "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                                return;
                            }
                            state.in_flight += 1;
                            if state.block_first && state.media_started == 1 {
                                state.first_waiting = true;
                                let (mut state, _) = wake.wait_timeout_while(state, Duration::from_secs(30), |state| state.media_started <= 20).unwrap();
                                state.first_waiting = false;
                            } else if state.block_first && state.media_started > 20 {
                                state.refilled |= state.first_waiting;
                                wake.notify_all();
                            }
                        }
                    }
                    std::thread::sleep(delay);
                    let rows: Vec<Value> = request["input"].as_array().unwrap().iter().map(|_| {
                        let mut vector = vec![0.0; 768]; vector[0] = 1.0;
                        json!({"embedding":vector})
                    }).collect();
                    let response = json!({"data":rows}).to_string();
                    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
                    if media {
                        if let Some(gate) = gate {
                            gate.0.lock().unwrap().in_flight -= 1;
                        }
                    }
                })); },
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => panic!("mock embedding server: {error}"),
            }
        }
        for worker in workers { worker.join().unwrap(); }
    });

    (address, stopping, server)
}

#[test]
fn service_reports_inflight_requests_and_completed_inputs() {
    let root = tempfile::tempdir().unwrap();
    let files = root.path().join("files");
    std::fs::create_dir(&files).unwrap();
    let paragraph = "A book about drawing trees describes a pencil sketch of a trunk and branches. ";
    std::fs::write(files.join("book.txt"), paragraph.repeat(150)).unwrap();

    let (address, stopping, server) = embedding_server(Duration::from_millis(80), None);

    let mut process = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["index-service", "--index", root.path().join("index").to_str().unwrap(),
               "--backfill", "--linger", "1", files.to_str().unwrap()])
        .env_clear().env("HOME", root.path()).env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SNAPX_EMBED_URL", format!("http://{address}/v1/embeddings"))
        .env("SNAPX_EMBED_MODEL", "fixture").env("SNAPX_EMBED_PARALLEL", "3")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let reader = BufReader::new(process.stdout.take().unwrap());
    let mut snapshots = Vec::new();
    for line in reader.lines() {
        let value: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if value["event"] == "embedding_requests" { snapshots.push(value.clone()); }
        if value["event"] == "exit" { break; }
    }
    let status = process.wait().unwrap();
    stopping.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(status.success());
    assert!(!snapshots.is_empty());
    assert_eq!(snapshots[0]["active"], 0);
    assert_eq!(snapshots[0]["completed_inputs"], 0);
    assert!(snapshots.iter().any(|event| event["active"].as_u64().unwrap() >= 2), "{snapshots:?}");
    assert!(snapshots.iter().all(|event| event["available"] == true && event["limit"] == 3 && event["active"].as_u64().unwrap() <= 3));
    assert_eq!(snapshots.last().unwrap()["active"], 0);
    assert!(snapshots.last().unwrap()["completed_inputs"].as_u64().unwrap() >= 3, "{snapshots:?}");
    assert!(snapshots.windows(2).all(|pair| pair[0]["completed_inputs"].as_u64() <= pair[1]["completed_inputs"].as_u64()));
}

#[test]
fn service_uses_configured_parallelism_for_image_batches() {
    let root = tempfile::tempdir().unwrap();
    let files = root.path().join("photos");
    std::fs::create_dir(&files).unwrap();
    let image = image::RgbImage::from_pixel(300, 300, image::Rgb([100, 120, 140]));
    for i in 0..24 { image.save(files.join(format!("photo-{i:02}.png"))).unwrap(); }
    let gate: SharedGate = Arc::new((Mutex::new(RefillGate { block_first: true, ..Default::default() }), Condvar::new()));
    let (address, stopping, server) = embedding_server(Duration::from_millis(700), Some(gate.clone()));
    let mut process = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["index-service", "--index", root.path().join("index").to_str().unwrap(),
               "--backfill", "--linger", "1", files.to_str().unwrap()])
        .env_clear().env("HOME", root.path()).env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SNAPX_EMBED_URL", format!("http://{address}/v1/embeddings"))
        .env("SNAPX_EMBED_MODEL", "fixture").env("SNAPX_EMBED_PARALLEL", "20")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let reader = BufReader::new(process.stdout.take().unwrap());
    let mut snapshots = Vec::new();
    for line in reader.lines() {
        let value: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if value["event"] == "embedding_requests" { snapshots.push(value.clone()); }
        if value["event"] == "exit" { break; }
    }
    let status = process.wait().unwrap();
    stopping.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(status.success());
    assert_eq!(snapshots.iter().map(|event| event["active"].as_u64().unwrap()).max(), Some(20), "{snapshots:?}");
    assert!(snapshots.iter().all(|event| event["limit"] == 20 && event["active"].as_u64().unwrap() <= 20));
    assert_eq!(snapshots.last().unwrap()["completed_inputs"], 24);
    assert!(gate.0.lock().unwrap().refilled, "a request from the next batch must start while an earlier request is still running");
}

#[test]
fn stopping_the_refill_queue_leaves_images_pending_and_resumable() {
    let root = tempfile::tempdir().unwrap();
    let files = root.path().join("photos");
    std::fs::create_dir(&files).unwrap();
    let image = image::RgbImage::from_pixel(300, 300, image::Rgb([100, 120, 140]));
    for i in 0..16 { image.save(files.join(format!("photo-{i:02}.png"))).unwrap(); }
    let (address, stopping, server) = embedding_server(Duration::from_millis(1000), None);
    let start = || Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["index-service", "--index", root.path().join("index").to_str().unwrap(),
               "--backfill", "--linger", "1", files.to_str().unwrap()])
        .env_clear().env("HOME", root.path()).env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SNAPX_EMBED_URL", format!("http://{address}/v1/embeddings"))
        .env("SNAPX_EMBED_MODEL", "fixture").env("SNAPX_EMBED_PARALLEL", "3")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();

    let mut process = start();
    let mut stopped = false;
    for line in BufReader::new(process.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if !stopped && event["event"] == "embedding_requests" && event["active"] == 3 {
            process.stdin.as_mut().unwrap().write_all(b"stop\n").unwrap();
            process.stdin.as_mut().unwrap().flush().unwrap();
            stopped = true;
        }
        if event["event"] == "exit" { break; }
    }
    assert!(stopped);
    assert!(process.wait().unwrap().success());
    let database = rusqlite::Connection::open(root.path().join("index/index.sqlite")).unwrap();
    let pending: i64 = database.query_row("SELECT count(*) FROM files WHERE state = 'pending'", [], |row| row.get(0)).unwrap();
    assert!(pending > 0, "stopped work must remain pending");

    let mut resumed = start();
    for line in BufReader::new(resumed.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["event"] == "exit" { break; }
    }
    assert!(resumed.wait().unwrap().success());
    stopping.store(true, Ordering::SeqCst);
    server.join().unwrap();
    let done: i64 = database.query_row("SELECT count(*) FROM files WHERE state = 'done'", [], |row| row.get(0)).unwrap();
    assert_eq!(done, 16, "all images should be indexed after resuming");
}

#[test]
fn failed_image_request_stops_the_queue_and_allows_retry() {
    let root = tempfile::tempdir().unwrap();
    let files = root.path().join("photos");
    std::fs::create_dir(&files).unwrap();
    let image = image::RgbImage::from_pixel(300, 300, image::Rgb([100, 120, 140]));
    for i in 0..10 { image.save(files.join(format!("photo-{i:02}.png"))).unwrap(); }
    let gate: SharedGate = Arc::new((Mutex::new(RefillGate { fail_first: true, ..Default::default() }), Condvar::new()));
    let (address, stopping, server) = embedding_server(Duration::from_millis(300), Some(gate.clone()));
    let start = || Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["index-service", "--index", root.path().join("index").to_str().unwrap(),
               "--backfill", "--linger", "1", files.to_str().unwrap()])
        .env_clear().env("HOME", root.path()).env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SNAPX_EMBED_URL", format!("http://{address}/v1/embeddings"))
        .env("SNAPX_EMBED_MODEL", "fixture").env("SNAPX_EMBED_PARALLEL", "3")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut process = start();
    let mut failed = false;
    for line in BufReader::new(process.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["event"] == "error" && event["fatal"] == true { failed = true; }
        if event["event"] == "exit" { break; }
    }
    assert!(process.wait().unwrap().success());
    assert!(failed, "the service must report the failed request");
    let database = rusqlite::Connection::open(root.path().join("index/index.sqlite")).unwrap();
    let pending: i64 = database.query_row("SELECT count(*) FROM files WHERE state = 'pending'", [], |row| row.get(0)).unwrap();
    assert!(pending > 0, "failed requests must leave files pending");
    gate.0.lock().unwrap().fail_first = false;
    let mut resumed = start();
    for line in BufReader::new(resumed.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["event"] == "exit" { break; }
    }
    assert!(resumed.wait().unwrap().success());
    stopping.store(true, Ordering::SeqCst);
    server.join().unwrap();
    let done: i64 = database.query_row("SELECT count(*) FROM files WHERE state = 'done'", [], |row| row.get(0)).unwrap();
    assert_eq!(done, 10);
}

#[test]
fn image_queue_recovers_from_server_concurrency_limit() {
    let root = tempfile::tempdir().unwrap();
    let files = root.path().join("photos");
    std::fs::create_dir(&files).unwrap();
    let image = image::RgbImage::from_pixel(300, 300, image::Rgb([100, 120, 140]));
    for i in 0..8 { image.save(files.join(format!("photo-{i:02}.png"))).unwrap(); }
    let gate: SharedGate = Arc::new((Mutex::new(RefillGate { capacity: 2, ..Default::default() }), Condvar::new()));
    let (address, stopping, server) = embedding_server(Duration::from_millis(600), Some(gate.clone()));
    let mut process = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["index-service", "--index", root.path().join("index").to_str().unwrap(),
               "--backfill", "--linger", "1", files.to_str().unwrap()])
        .env_clear().env("HOME", root.path()).env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SNAPX_EMBED_URL", format!("http://{address}/v1/embeddings"))
        .env("SNAPX_EMBED_MODEL", "fixture").env("SNAPX_EMBED_PARALLEL", "4")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut fatal = Vec::new();
    for line in BufReader::new(process.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["event"] == "error" && event["fatal"] == true { fatal.push(event.clone()); }
        if event["event"] == "exit" { break; }
    }
    let status = process.wait().unwrap();
    stopping.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(status.success());
    assert!(gate.0.lock().unwrap().throttled > 0, "the server must reject excess requests");
    assert!(fatal.is_empty(), "transient rate limits must not stop indexing: {fatal:?}");
    let database = rusqlite::Connection::open(root.path().join("index/index.sqlite")).unwrap();
    let done: i64 = database.query_row("SELECT count(*) FROM files WHERE state = 'done'", [], |row| row.get(0)).unwrap();
    assert_eq!(done, 8, "all images must be indexed during the same run");
}
