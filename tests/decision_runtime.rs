//! Owned process fixtures only; real GPU test is explicitly ignored/coordinated.
use snapx::launcher_runtime::decision_runtime::{
    self as runtime, BundleFile, ManagedConfig, ManagedDecision, RuntimeState, VerifiedFile,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
fn gguf(path: &Path, projector: bool, decision: bool) {
    let mut entries = vec![
        (
            "general.architecture",
            if projector { "clip" } else { "qwen35" },
        ),
        ("general.name", "fixture"),
    ];
    if projector {
        entries.push(("general.type", "mmproj"));
    }
    if decision {
        entries.push(("qwen35.decision.type", "vllm-d3"));
    }
    let mut f = fs::File::create(path).unwrap();
    f.write_all(b"GGUF").unwrap();
    f.write_all(&3u32.to_le_bytes()).unwrap();
    f.write_all(&0u64.to_le_bytes()).unwrap();
    f.write_all(&(entries.len() as u64).to_le_bytes()).unwrap();
    for (k, v) in entries {
        f.write_all(&(k.len() as u64).to_le_bytes()).unwrap();
        f.write_all(k.as_bytes()).unwrap();
        f.write_all(&8u32.to_le_bytes()).unwrap();
        f.write_all(&(v.len() as u64).to_le_bytes()).unwrap();
        f.write_all(v.as_bytes()).unwrap();
    }
}
fn setup(mode: &str) -> (tempfile::TempDir, ManagedConfig) {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join(format!("runtime-{mode}.py"));
    fs::write(&executable, include_str!("fixtures/decision_runtime.py")).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let model = dir.path().join("fixture.gguf");
    gguf(&model, false, true);
    let config = ManagedConfig {
        executable,
        model,
        gpu_layers: 0,
        context_size: 256,
        threads: Some(1),
        startup_timeout_ms: 5000,
        health_timeout_ms: 250,
        idle_seconds: 0,
        ..Default::default()
    };
    (dir, config)
}
#[cfg(not(target_os = "macos"))]
fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .is_some_and(|s| {
            s.rsplit_once(") ")
                .is_some_and(|(_, tail)| !tail.starts_with('Z'))
        })
}
#[cfg(target_os = "macos")]
fn alive(pid: u32) -> bool {
    let mut info = unsafe { std::mem::zeroed::<libc::proc_bsdinfo>() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe { libc::proc_pidinfo(pid as i32, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut _, size) };
    read == size && info.pbi_status != libc::SZOMB
}
fn wait_for(mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !check() {
        assert!(Instant::now() < end, "deadline waiting for fixture state");
        thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn off_is_lazy_configuration_does_not_spawn_and_same_signature_shares_one_child() {
    let (_dir, c) = setup("ready503");
    let manager = ManagedDecision::new();
    assert_eq!(manager.snapshot().state, RuntimeState::Off);
    assert!(manager.ensure_ready().is_err());
    manager.configure(Some(c.clone())).unwrap();
    assert_eq!(manager.snapshot().state, RuntimeState::Stopped);
    assert!(!c.model.with_extension("starts").exists());
    let other = manager.clone();
    let t = thread::spawn(move || other.ensure_ready().unwrap());
    let first = manager.ensure_ready().unwrap();
    let second = t.join().unwrap();
    assert_eq!(first.pid, second.pid);
    manager.configure(Some(c.clone())).unwrap();
    assert_eq!(manager.ensure_ready().unwrap().pid, first.pid);
    assert_eq!(
        fs::read_to_string(c.model.with_extension("starts")).unwrap(),
        "1"
    );
    let args: Vec<String> =
        serde_json::from_slice(&fs::read(c.model.with_extension("argv")).unwrap()).unwrap();
    assert!(args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
    assert!(args.contains(&"--offline".to_string()));
    manager.configure(None).unwrap();
    assert_eq!(manager.snapshot().state, RuntimeState::Off);
    wait_for(|| !alive(first.pid));
}
#[test]
fn health_plain_ok_supported_and_existing_occupied_listener_untouched() {
    let external = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let external_port = external.local_addr().unwrap().port();
    let (_dir, c) = setup("plain");
    let manager = ManagedDecision::new();
    manager.configure(Some(c)).unwrap();
    let ready = manager.ensure_ready().unwrap();
    assert!(!ready.endpoint.contains(&format!(":{external_port}/")));
    manager.stop();
    assert!(external.local_addr().is_ok());
    assert_eq!(manager.snapshot().state, RuntimeState::Stopped);
}
#[test]
fn startup_bind_failure_retries_bounded_and_wrong_alias_never_ready() {
    let (_dir, c) = setup("portconflict");
    let manager = ManagedDecision::new();
    manager.configure(Some(c.clone())).unwrap();
    manager.ensure_ready().unwrap();
    assert_eq!(
        fs::read_to_string(c.model.with_extension("starts")).unwrap(),
        "3"
    );
    manager.stop();
    let (_dir, mut c) = setup("wrongalias");
    c.startup_timeout_ms = 250;
    manager.configure(Some(c)).unwrap();
    assert!(manager.ensure_ready().is_err());
    assert_eq!(manager.snapshot().state, RuntimeState::Unavailable);
    assert!(manager.snapshot().pid.is_none());
}
#[test]
fn stop_interrupts_loading_without_holding_ui_state_mutex() {
    let (_dir, c) = setup("slow");
    let manager = ManagedDecision::new();
    manager.configure(Some(c)).unwrap();
    let worker = manager.clone();
    let t = thread::spawn(move || worker.ensure_ready());
    wait_for(|| manager.snapshot().state == RuntimeState::Loading);
    let pid = manager.snapshot().pid.unwrap();
    let start = Instant::now();
    manager.configure(None).unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(t.join().unwrap().is_err());
    wait_for(|| !alive(pid));
    assert_eq!(manager.snapshot().state, RuntimeState::Off);
}
#[test]
fn idle_stops_owned_process_and_later_query_can_restart() {
    let (_dir, mut c) = setup("plain");
    c.idle_seconds = 1;
    let manager = ManagedDecision::new();
    manager.configure(Some(c)).unwrap();
    let first = manager.ensure_ready().unwrap();
    wait_for(|| manager.snapshot().state == RuntimeState::Stopped);
    wait_for(|| !alive(first.pid));
    let second = manager.ensure_ready().unwrap();
    assert_ne!(first.pid, second.pid);
    manager.stop();
}
#[test]
fn crashes_are_observed_and_explicit_restart_recovers() {
    let (_dir, c) = setup("crash");
    let manager = ManagedDecision::new();
    manager.configure(Some(c)).unwrap();
    let first = manager.ensure_ready().unwrap();
    wait_for(|| manager.snapshot().state == RuntimeState::Unavailable);
    assert!(manager.snapshot().error.is_some());
    manager.stop();
    let second = manager.ensure_ready().unwrap();
    assert_ne!(first.pid, second.pid);
    manager.stop();
}
#[test]
fn stop_kills_owned_descendants_even_when_they_ignore_sigterm() {
    let (_dir, c) = setup("child");
    let manager = ManagedDecision::new();
    manager.configure(Some(c.clone())).unwrap();
    let first = manager.ensure_ready().unwrap();
    let child: u32 = fs::read_to_string(c.model.with_extension("child"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(alive(child));
    manager.stop();
    wait_for(|| !alive(first.pid) && !alive(child));
}
#[test]
fn logs_are_bounded_redacted_and_do_not_contain_paths_or_prompts() {
    let (_dir, c) = setup("logs");
    let manager = ManagedDecision::new();
    manager.configure(Some(c.clone())).unwrap();
    manager.ensure_ready().unwrap();
    thread::sleep(Duration::from_millis(400));
    let logs = manager.snapshot().log_tail;
    assert!(logs.len() <= 64);
    assert!(logs.iter().all(|s| s.len() <= 4096));
    let all = logs.join("\n");
    assert!(!all.contains("SUPERSECRET"));
    assert!(!all.contains("PRIVATE_QUERY"));
    assert!(!all.contains("POST_READY_PRIVATE_QUERY"));
    assert!(all.contains("redacted"));
    manager.stop();
}
#[test]
fn catalog_detects_decision_metadata_and_excludes_projector_chat_and_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    gguf(&dir.path().join("d3.gguf"), false, true);
    gguf(&dir.path().join("mmproj.gguf"), true, false);
    gguf(&dir.path().join("chat.gguf"), false, false);
    fs::write(dir.path().join("bad.gguf"), "not gguf").unwrap();
    symlink(dir.path().join("d3.gguf"), dir.path().join("alias.gguf")).unwrap();
    let models = runtime::discover_models(dir.path()).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].decision_type.as_deref(), Some("vllm-d3"));
    assert!(runtime::inspect_gguf(&dir.path().join("alias.gguf")).is_err());
    let (_dir, mut c) = setup("plain");
    c.model = dir.path().join("mmproj.gguf");
    assert!(c.validate().is_err());
    c.model = dir.path().join("chat.gguf");
    assert!(c.validate().is_err());
}
#[test]
fn verified_import_and_bundle_are_atomic_cancelable_and_do_not_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.gguf");
    gguf(&source, false, true);
    let cancel = AtomicBool::new(false);
    let spec = runtime::fingerprint_file(&source, &cancel).unwrap();
    let output = dir.path().join("models");
    let mut progress = Vec::new();
    let installed =
        runtime::import_verified(&source, &output, &spec, &cancel, |p| progress.push(p)).unwrap();
    assert_eq!(fs::read(&source).unwrap(), fs::read(&installed).unwrap());
    assert!(!progress.is_empty());
    assert!(runtime::import_verified(&source, &output, &spec, &cancel, |_| {}).is_err());
    let mut wrong = spec.clone();
    wrong.sha256 = "0".repeat(64);
    let failed = dir.path().join("failed");
    assert!(runtime::import_verified(&source, &failed, &wrong, &cancel, |_| {}).is_err());
    assert!(fs::read_dir(&failed).unwrap().next().is_none());
    let stopped = AtomicBool::new(true);
    assert!(runtime::import_verified(
        &source,
        &dir.path().join("cancelled"),
        &spec,
        &stopped,
        |_| {}
    )
    .is_err());
    let package = dir.path().join("package");
    let files = vec![BundleFile {
        source: source.clone(),
        spec: spec.clone(),
        executable: false,
    }];
    assert_eq!(
        runtime::import_bundle(&files, &package, &cancel, |_| {})
            .unwrap()
            .len(),
        1
    );
    assert!(runtime::import_bundle(&files, &package, &cancel, |_| {}).is_err());
    let mut wrong_files = files;
    wrong_files.push(BundleFile {
        source: source.clone(),
        spec: VerifiedFile {
            name: "bad.gguf".into(),
            ..wrong
        },
        executable: false,
    });
    let broken = dir.path().join("broken-package");
    assert!(runtime::import_bundle(&wrong_files, &broken, &cancel, |_| {}).is_err());
    assert!(!broken.exists());
    assert!(!fs::read_dir(dir.path()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains(".part")));
}
#[test]
fn import_rejects_traversal_existing_symlinks_and_symlinked_ancestors() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    fs::write(&source, "data").unwrap();
    let cancel = AtomicBool::new(false);
    let spec = runtime::fingerprint_file(&source, &cancel).unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), dir.path().join("link")).unwrap();
    assert!(runtime::import_verified(
        &source,
        &dir.path().join("link/sub"),
        &spec,
        &cancel,
        |_| {}
    )
    .is_err());
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    let wrong = VerifiedFile {
        name: "../escape".into(),
        ..spec.clone()
    };
    assert!(
        runtime::import_verified(&source, &dir.path().join("ok"), &wrong, &cancel, |_| {}).is_err()
    );
    let output = dir.path().join("output");
    fs::create_dir(&output).unwrap();
    symlink(outside.path().join("missing"), output.join(&spec.name)).unwrap();
    assert!(runtime::import_verified(&source, &output, &spec, &cancel, |_| {}).is_err());
    assert!(!outside.path().join("missing").exists());
}

#[test]
fn reconfigure_cancels_old_start_and_new_config_owns_single_runtime() {
    let (_old_dir, old) = setup("slow");
    let manager = ManagedDecision::new();
    manager.configure(Some(old)).unwrap();
    let worker = manager.clone();
    let waiting = thread::spawn(move || worker.ensure_ready());
    wait_for(|| manager.snapshot().state == RuntimeState::Loading);
    let old_pid = manager.snapshot().pid.unwrap();
    let (_new_dir, new) = setup("plain");
    manager.configure(Some(new.clone())).unwrap();
    let current = manager.ensure_ready().unwrap();
    assert!(waiting.join().unwrap().is_err());
    assert_ne!(old_pid, current.pid);
    wait_for(|| !alive(old_pid));
    manager.configure(Some(new)).unwrap();
    assert_eq!(manager.ensure_ready().unwrap().pid, current.pid);
    manager.configure(None).unwrap();
    wait_for(|| !alive(current.pid));
}
#[test]
fn cancellation_during_import_removes_partial_staging_and_never_publishes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("large.gguf");
    fs::write(&source, vec![42u8; 1024 * 1024]).unwrap();
    let cancel = AtomicBool::new(false);
    let spec = runtime::fingerprint_file(&source, &cancel).unwrap();
    let dest = dir.path().join("destination");
    assert!(
        runtime::import_verified(&source, &dest, &spec, &cancel, |_| cancel
            .store(true, Ordering::Relaxed))
        .is_err()
    );
    assert!(fs::read_dir(dest).unwrap().next().is_none());
}

#[test]
fn repeated_startup_failure_cools_down_until_explicit_stop_retry() {
    let (_dir, c) = setup("fail");
    let manager = ManagedDecision::new();
    manager.configure(Some(c.clone())).unwrap();
    assert!(manager.ensure_ready().is_err());
    let count = fs::read_to_string(c.model.with_extension("starts")).unwrap_or_else(|error| panic!("fixture did not record startup: {error}; runtime: {:?}", manager.snapshot().error));
    assert_eq!(count, "3");
    assert!(manager.ensure_ready().is_err());
    assert_eq!(
        fs::read_to_string(c.model.with_extension("starts")).unwrap(),
        count
    );
    manager.stop();
    assert!(manager.ensure_ready().is_err());
    assert_eq!(
        fs::read_to_string(c.model.with_extension("starts")).unwrap(),
        "6"
    );
}
#[test]
fn dropping_last_manager_reaps_its_owned_child() {
    let (_dir, c) = setup("plain");
    let manager = ManagedDecision::new();
    manager.configure(Some(c)).unwrap();
    let pid = manager.ensure_ready().unwrap().pid;
    drop(manager);
    wait_for(|| !alive(pid));
}
#[test]
fn parent_death_fixture_helper() {
    let Some(folder) = std::env::var_os("SNAPX_RUNTIME_PARENT_HELPER") else {
        return;
    };
    let folder = Path::new(&folder);
    let config: ManagedConfig =
        serde_json::from_slice(&fs::read(folder.join("config.json")).unwrap()).unwrap();
    let manager = ManagedDecision::new();
    manager.configure(Some(config)).unwrap();
    let pid = manager.ensure_ready().unwrap().pid;
    let pending = folder.join("owned.pid.pending");
    fs::write(&pending, pid.to_string()).unwrap();
    fs::rename(pending, folder.join("owned.pid")).unwrap();
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}
#[test]
fn parent_death_signal_terminates_the_direct_owned_server() {
    let (dir, c) = setup("plain");
    fs::write(
        dir.path().join("config.json"),
        serde_json::to_vec(&c).unwrap(),
    )
    .unwrap();
    let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "parent_death_fixture_helper", "--nocapture"])
        .env("SNAPX_RUNTIME_PARENT_HELPER", dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for(|| dir.path().join("owned.pid").exists());
    let pid: u32 = fs::read_to_string(dir.path().join("owned.pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(alive(pid));
    parent.kill().unwrap();
    parent.wait().unwrap();
    wait_for(|| !alive(pid));
}

#[test]
fn stop_or_off_invalidates_a_configured_but_not_yet_started_ownership_token() {
    let (_dir, c) = setup("plain");
    let manager = ManagedDecision::new();
    let configured = manager.configure(Some(c.clone())).unwrap();
    manager.stop();
    assert!(manager.ensure_ready_for(configured.generation).is_err());
    assert!(!c.model.with_extension("starts").exists());
    let current = manager.configure(Some(c.clone())).unwrap();
    let ready = manager.ensure_ready_for(current.generation).unwrap();
    assert!(alive(ready.pid));
    manager.configure(None).unwrap();
    assert!(manager.ensure_ready_for(current.generation).is_err());
}
#[test]
fn slow_validation_cannot_commit_after_off_or_a_new_configuration() {
    let (dir, mut old) = setup("plain");
    let large = dir.path().join("large.gguf");
    {
        let mut file = std::io::BufWriter::new(fs::File::create(&large).unwrap());
        file.write_all(b"GGUF").unwrap();
        file.write_all(&3u32.to_le_bytes()).unwrap();
        file.write_all(&0u64.to_le_bytes()).unwrap();
        file.write_all(&100000u64.to_le_bytes()).unwrap();
        for index in 0..100000 {
            let (key, value) = match index {
                0 => ("general.architecture".to_owned(), "qwen35".to_owned()),
                1 => ("qwen35.decision.type".to_owned(), "vllm-d3".to_owned()),
                _ => (format!("ignored{index}"), "x".repeat(128)),
            };
            file.write_all(&(key.len() as u64).to_le_bytes()).unwrap();
            file.write_all(key.as_bytes()).unwrap();
            file.write_all(&8u32.to_le_bytes()).unwrap();
            file.write_all(&(value.len() as u64).to_le_bytes()).unwrap();
            file.write_all(value.as_bytes()).unwrap();
        }
    }
    old.model = large;
    let manager = ManagedDecision::new();
    let worker = manager.clone();
    let thread = thread::spawn(move || worker.configure(Some(old)));
    wait_for(|| manager.snapshot().configuration_revision > 0);
    let was_pending = manager.snapshot().signature.is_none();
    manager.configure(None).unwrap();
    let result = thread.join().unwrap();
    if was_pending {
        assert!(result.is_err());
    }
    assert_eq!(manager.snapshot().state, RuntimeState::Off);
    assert!(manager.snapshot().signature.is_none());
    let (_dir, new) = setup("plain");
    let configured = manager.configure(Some(new)).unwrap();
    assert_eq!(manager.snapshot().signature, configured.signature);
}

#[test]
fn cancelled_stale_configure_and_off_requests_never_change_current_owner() {
    let (_dir, c) = setup("plain");
    let manager = ManagedDecision::new();
    let cancelled = AtomicBool::new(true);
    assert!(manager
        .configure_cancellable(Some(c.clone()), &cancelled)
        .is_err());
    assert_eq!(manager.snapshot().configuration_revision, 0);
    let configured = manager.configure(Some(c)).unwrap();
    let ready = manager.ensure_ready_for(configured.generation).unwrap();
    assert!(manager.configure_cancellable(None, &cancelled).is_err());
    assert_eq!(manager.snapshot().pid, Some(ready.pid));
    assert_eq!(manager.snapshot().state, RuntimeState::Ready);
    manager.stop();
}
#[test]
fn cancellation_during_startup_stops_only_owned_generation_and_allows_immediate_retry() {
    let (_dir, c) = setup("ready503");
    let manager = ManagedDecision::new();
    let configured = manager.configure(Some(c)).unwrap();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let worker = manager.clone();
    let flag = std::sync::Arc::clone(&cancel);
    let waiting =
        thread::spawn(move || worker.ensure_ready_for_cancellable(configured.generation, &flag));
    wait_for(|| manager.snapshot().state == RuntimeState::Loading);
    let first = manager.snapshot().pid.unwrap();
    cancel.store(true, Ordering::Release);
    assert!(waiting.join().unwrap().is_err());
    assert_eq!(manager.snapshot().state, RuntimeState::Stopped);
    wait_for(|| !alive(first));
    let ready = manager.ensure_ready().unwrap();
    assert_ne!(ready.pid, first);
    manager.stop();
}
