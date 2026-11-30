//! End-to-end opt-in monitoring with the real indexer, a private fake embedding server,
//! temporary files and an injected power probe. No personal index or microphone is used.
use snapx::launcher_runtime::index_supervisor;

use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, os::unix::fs::PermissionsExt,
    path::Path, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use serde_json::{json, Value};

struct FakeServer { stop: Arc<AtomicBool>, worker: Option<std::thread::JoinHandle<()>>, url: String }
impl FakeServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap(); listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false)); let stopped = stop.clone();
        let worker = std::thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                        let mut reader = BufReader::new(stream.try_clone().unwrap()); let mut line = String::new(); let mut length = 0usize;
                        loop { line.clear(); if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" { break; }
                            if let Some((name, value)) = line.split_once(':') { if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); } }
                        }
                        // Pausing indexing can close an accepted connection before sending a request.
                        if length == 0 { continue; }
                        let mut body = vec![0; length]; if reader.read_exact(&mut body).is_err() { continue; }
                        let request: Value = serde_json::from_slice(&body).unwrap();
                        let rows: Vec<Value> = request["input"].as_array().unwrap().iter().map(|_| {
                            let mut vector = vec![0.0; 768]; vector[0] = 1.0; json!({"embedding":vector})
                        }).collect();
                        let response = json!({"data":rows}).to_string();
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                    Err(error) => panic!("fake server: {error}"),
                }
            }
        });
        Self { stop, worker: Some(worker), url }
    }
}
impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let result = worker.join();
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }
}

fn wait_for(label: &str, timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline { if condition() { return; } std::thread::sleep(Duration::from_millis(100)); }
    panic!("timed out waiting for {label}");
}
fn wait_for_status(label: &str, timeout: Duration, supervisor: &index_supervisor::Supervisor,
                   condition: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        let status = supervisor.status.lock().unwrap().clone();
        if condition(&status) { return; }
        if Instant::now() >= deadline {
            let activity = supervisor.activity.lock().unwrap();
            panic!("timed out waiting for {label}: status={status:?}, successful passes={}, running={}, current={:?}, detail={:?}",
                supervisor.generation.load(Ordering::Relaxed), activity.running, activity.current, activity.detail);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn quote(path: &Path) -> String { format!("'{}'", path.to_string_lossy().replace('\'', "'\\''")) }
fn indexed(index: &Path, path: &Path) -> bool {
    let Ok(db) = rusqlite::Connection::open_with_flags(index.join("index.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return false };
    db.query_row("SELECT count(*) FROM files WHERE path = ?1", [path.to_string_lossy().as_ref()], |row| row.get::<_, u32>(0)).map(|n| n == 1).unwrap_or(false)
}

#[test]
fn real_indexer_monitors_changes_respects_power_and_keeps_removed_roots() {
    let temp = tempfile::tempdir().unwrap(); let home = temp.path().join("home"); let scratch = temp.path().join("tmp");
    let a = temp.path().join("a"); let b = temp.path().join("b"); let index = temp.path().join("index");
    for path in [&home, &scratch, &a, &b] { std::fs::create_dir_all(path).unwrap(); }
    let a1 = a.join("one.txt"); let b1 = b.join("two.txt");
    std::fs::write(&a1, "A local test document about apples and oranges.").unwrap();
    std::fs::write(&b1, "Another temporary document about pears and lemons.").unwrap();
    let server = FakeServer::start(); let wrapper = temp.path().join("snapx-test");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexport HOME={}\nexport SNAPX_ROOT=\"$HOME\"\nexport TMPDIR={}\nexport SNAPX_EMBED_URL='{}'\nexport SNAPX_EMBED_MODEL=fixture\nexec {} \"$@\"\n", quote(&home), quote(&scratch), server.url, quote(Path::new(env!("CARGO_BIN_EXE_snapx"))))).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = temp.path().join("settings.json");
    let save = |enabled: bool, roots: &[&Path]| {
        let data = json!({"launcher_auto_index":enabled,"index_on_battery":false,"index_on_power_saver":false,
                          "notes":{"joplin":{"enabled":false,"database":null}},
                          "roots":roots.iter().map(|p| p.to_str().unwrap()).collect::<Vec<_>>()});
        // Replace atomically so the supervisor never observes a partial document.
        let tmp = settings.with_extension("tmp"); std::fs::write(&tmp, data.to_string()).unwrap(); std::fs::rename(tmp, &settings).unwrap();
    };
    save(true, &[&a, &b]);
    let power_ok = Arc::new(AtomicBool::new(false)); let probe = power_ok.clone();
    let supervisor = index_supervisor::Supervisor::with_power_probe(wrapper, settings.clone(), index.clone(), Arc::new(move |_, _| (Some(!probe.load(Ordering::SeqCst)), Some(false))), std::process::Stdio::null);
    wait_for("power pause", Duration::from_secs(6), || supervisor.status.lock().unwrap().contains("paused by power"));
    assert!(!index.exists(), "power gate must prevent the helper from touching the index");
    power_ok.store(true, Ordering::SeqCst);
    wait_for("initial real index pass", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 1);
    wait_for_status("watching status", Duration::from_secs(5), &supervisor,
        |status| status.lines().any(|line| line.starts_with("Watching folders")));
    assert!(indexed(&index, &a1)); assert!(indexed(&index, &b1));
    {
        let activity = supervisor.activity.lock().unwrap();
        assert!(activity.recent.iter().any(|path| path == &a1.to_string_lossy()));
        assert!(activity.recent.iter().any(|path| path == &b1.to_string_lossy()));
        assert!(!activity.running);
    }
    let db = rusqlite::Connection::open(index.join("index.sqlite")).unwrap();
    let vectors: u32 = db.query_row("SELECT count(*) FROM segments WHERE vec IS NOT NULL", [], |row| row.get(0)).unwrap();
    assert!(vectors > 0, "the fake server should have provided embeddings"); drop(db);
    let a2 = a.join("three.txt"); std::fs::write(&a2, "A newly created document about a violet flower.").unwrap();
    wait_for("watcher rescan", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 2 && indexed(&index, &a2));
    power_ok.store(false, Ordering::SeqCst);
    wait_for("power pause after indexing", Duration::from_secs(6), || supervisor.status.lock().unwrap().contains("paused by power"));
    let a3 = a.join("power-paused.txt"); std::fs::write(&a3, "A document created while automatic indexing is paused.").unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert!(!indexed(&index, &a3), "changes must remain queued while power policy blocks indexing");
    power_ok.store(true, Ordering::SeqCst);
    wait_for("power resume and queued rescan", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 3 && indexed(&index, &a3));
    save(true, &[&a]);
    wait_for("reconfigured pass", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 4);
    assert!(indexed(&index, &b1), "removing a root must not prune its indexed records");
    save(false, &[&a]);
    wait_for("automatic indexing disabled", Duration::from_secs(8), || supervisor.status.lock().unwrap().as_str() == "Automatic indexing off");
    let generation = supervisor.generation.load(Ordering::Relaxed);
    std::fs::write(a.join("after-disable.txt"), "must not index").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(supervisor.generation.load(Ordering::Relaxed), generation);
    assert!(!indexed(&index, &a.join("after-disable.txt")));
    supervisor.shutdown();
}

#[test]
fn joplin_only_auto_index_completes_and_then_watches_for_changes() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let scratch = temp.path().join("tmp");
    let index = temp.path().join("index");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let database = temp.path().join("joplin.sqlite");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE notes(id TEXT PRIMARY KEY, parent_id TEXT NOT NULL DEFAULT '', title TEXT NOT NULL DEFAULT '',
             body TEXT NOT NULL DEFAULT '', updated_time INTEGER NOT NULL, deleted_time INTEGER NOT NULL DEFAULT 0,
             encryption_applied INTEGER NOT NULL DEFAULT 0, is_conflict INTEGER NOT NULL DEFAULT 0,
             markup_language INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE folders(id TEXT PRIMARY KEY, title TEXT NOT NULL, parent_id TEXT NOT NULL DEFAULT '', deleted_time INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE tags(id TEXT PRIMARY KEY, title TEXT NOT NULL);
         CREATE TABLE note_tags(note_id TEXT NOT NULL, tag_id TEXT NOT NULL);
         CREATE TABLE resources(id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', ocr_text TEXT, encryption_applied INTEGER NOT NULL DEFAULT 0);
         INSERT INTO notes VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','','Example','A local note about apples.',1,0,0,0,1);"
    ).unwrap();
    drop(db);

    let server = FakeServer::start();
    let wrapper = temp.path().join("snapx-test");
    std::fs::write(&wrapper, format!(
        "#!/bin/sh\nexport HOME={}\nexport SNAPX_ROOT=\"$HOME\"\nexport TMPDIR={}\nexec {} \"$@\"\n",
        quote(&home), quote(&scratch), quote(Path::new(env!("CARGO_BIN_EXE_snapx")))
    )).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = temp.path().join("settings.json");
    std::fs::write(&settings, json!({
        "launcher_auto_index":true, "index_on_battery":true, "index_on_power_saver":true,
        "roots":[], "embedding_source":"server", "embedding_endpoint":server.url, "embedding_model":"fixture",
        "notes":{"joplin":{"enabled":true,"database":database},"joplin_ocr":false}
    }).to_string()).unwrap();
    let supervisor = index_supervisor::Supervisor::with_power_probe(
        wrapper, settings, index.clone(), Arc::new(|_, _| (Some(false), Some(false))), std::process::Stdio::null
    );
    wait_for("Joplin indexing pass", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 1);
    wait_for_status("Joplin watching status", Duration::from_secs(5), &supervisor,
        |status| status.lines().any(|line| line.starts_with("Watching folders")));
    let db = rusqlite::Connection::open_with_flags(index.join("index.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let state: String = db.query_row("SELECT state FROM files WHERE path=?1",
        ["joplin://notes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], |row| row.get(0)).unwrap();
    assert_eq!(state, "done");
    supervisor.shutdown();
}

#[test]
fn enabling_notes_and_manual_actions_handoff_without_competing_indexers() {
    use std::{fs::{File, OpenOptions}, os::fd::AsRawFd, process::{Command, Stdio}};
    use snapx::launcher_runtime::{embedding_settings, folder_settings};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let scratch = temp.path().join("tmp");
    let folder = temp.path().join("documents");
    let vault = temp.path().join("Obsidian Vault");
    let index = temp.path().join("index");
    for path in [&home, &scratch, &folder, &vault, &vault.join(".git"), &vault.join(".obsidian")] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(folder.join("initial.txt"), "An initial local document.").unwrap();
    let note = vault.join("Planning.md");
    std::fs::write(&note, "# Planning\nA searchable Obsidian note about orchards.").unwrap();
    let database = temp.path().join("Joplin Profile.sqlite");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch("CREATE TABLE notes(id TEXT, title TEXT, parent_id TEXT, body TEXT,
        updated_time INTEGER, deleted_time INTEGER, encryption_applied INTEGER, markup_language INTEGER);
        INSERT INTO notes VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','Joplin planning','','A note about orchards.',1,0,0,1);").unwrap();
    drop(db);
    let original = std::fs::read(&database).unwrap();
    let server = FakeServer::start();
    let wrapper = temp.path().join("snapx-test");
    let first = temp.path().join("first-pid");
    // Keep the first real automatic helper warm, so it definitely owns the index lock
    // when the user enables notes and requests a manual pass. Later passes exit normally.
    std::fs::write(&wrapper, format!(
        "#!/bin/sh\nexport HOME={}\nexport SNAPX_ROOT=\"$HOME\"\nexport TMPDIR={}\nif [ ! -f {} ]; then\necho $$ > {}\nexec {} \"$@\" --linger 3600\nfi\nexec {} \"$@\"\n",
        quote(&home), quote(&scratch), quote(&first), quote(&first),
        quote(Path::new(env!("CARGO_BIN_EXE_snapx"))), quote(Path::new(env!("CARGO_BIN_EXE_snapx")))
    )).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings_path = temp.path().join("settings.json");
    let mut settings = json!({"launcher_auto_index":true,"roots":[folder],
        "index_on_battery":true,"index_on_power_saver":true,
        "embedding_source":"server","embedding_endpoint":server.url,"embedding_model":"fixture"});
    std::fs::write(&settings_path, settings.to_string()).unwrap();
    let supervisor = index_supervisor::Supervisor::with_power_probe(wrapper.clone(), settings_path.clone(), index.clone(),
        Arc::new(|_, _| (Some(false), Some(false))), Stdio::null);
    let try_lock = || -> Option<File> {
        let lock = OpenOptions::new().read(true).write(true).open(index.join(".index-service.lock")).ok()?;
        (unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(lock)
    };
    wait_for("automatic helper holding the lock", Duration::from_secs(30), ||
        indexed(&index, &folder.join("initial.txt")) && try_lock().is_none());
    let pid: i32 = std::fs::read_to_string(&first).unwrap().trim().parse().unwrap();
    settings["notes"] = json!({"joplin":{"enabled":true,"database":database},"obsidian_vaults":[vault]});
    let staging = settings_path.with_extension("tmp");
    std::fs::write(&staging, settings.to_string()).unwrap();
    std::fs::rename(staging, &settings_path).unwrap();
    let manual = supervisor.manual_pass().unwrap();
    assert!(supervisor.manual_pass().is_err());
    wait_for("manual handoff", Duration::from_secs(10), || manual.is_ready());
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "old helper must be reaped before handoff");
    assert!(try_lock().is_some(), "handoff must release the actual index lock");

    let run_manual = |extra: &[&str]| {
        let mut command = Command::new(&wrapper);
        command.args(folder_settings::args(&settings, &index).unwrap()).args(extra)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        embedding_settings::Embedding::from_settings(&settings).apply(&mut command);
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { for line in BufReader::new(stdout).lines() { let _ = tx.send(line.unwrap()); } });
        let mut events = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(line) => events.push(serde_json::from_str::<Value>(&line).unwrap()),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(error) => { let _ = child.kill(); let _ = child.wait(); panic!("manual pass timed out: {error}; {events:?}"); }
            }
        }
        assert!(child.wait().unwrap().success(), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e["event"].as_str(), Some("error" | "notes" | "waiting" | "incomplete_scan"))), "{events:?}");
        assert!(events.iter().any(|e| e["event"] == if extra.first() == Some(&"--clear-notes") { "cleared" } else { "idle" }), "{events:?}");
    };
    let check_notes = |joplin: u32| {
        let db = rusqlite::Connection::open_with_flags(index.join("index.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let rows: u32 = db.query_row("SELECT count(*) FROM files WHERE path LIKE 'joplin://%' AND state='done'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, joplin);
        let state: (String, String) = db.query_row("SELECT kind,state FROM files WHERE path=?1", [note.to_str().unwrap()], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(state, ("note".into(), "done".into()));
    };
    for extra in [&[][..], &["--rebuild-notes", "joplin"][..], &["--rebuild-notes", "obsidian"][..]] {
        run_manual(extra);
        check_notes(1);
    }
    run_manual(&["--clear-notes", "joplin"]);
    check_notes(0);
    manual.keep_paused();
    drop(manual);
    wait_for_status("clear keeps automatic indexing paused", Duration::from_secs(5), &supervisor,
        |status| status.contains("paused for this session"));
    check_notes(0);
    // Explicit indexing still works while session pause remains in effect.
    let manual = supervisor.manual_pass().unwrap();
    wait_for("paused manual handoff", Duration::from_secs(5), || manual.is_ready());
    run_manual(&[]);
    check_notes(1);
    drop(manual);
    assert!(supervisor.paused.load(Ordering::SeqCst));
    supervisor.paused.store(false, Ordering::SeqCst);
    wait_for("automatic supervision resumes", Duration::from_secs(30), || supervisor.generation.load(Ordering::Relaxed) >= 1);
    assert_eq!(std::fs::read(&database).unwrap(), original, "indexing must never write the Joplin database");
    supervisor.shutdown();
    wait_for("supervisor shutdown", Duration::from_secs(5), || supervisor.shutdown_complete());
}
