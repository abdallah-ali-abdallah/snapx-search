//! Explicit, per-user OCR and face runtime installation. No process, network
//! access or package setup happens while a settings page is merely opened.

use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, mpsc::{channel, Receiver, Sender}, Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::{faces, paths, spawn_guard};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelperKind { Ocr, Faces }

impl HelperKind {
    pub fn label(self) -> &'static str {
        match self { Self::Ocr => "OCR models", Self::Faces => "Face models" }
    }
}

#[derive(Clone, Debug)]
pub enum HelperEvent {
    Started(String),
    Stage(String),
    Finished,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct HelperSnapshot {
    pub label: String,
    pub stage: String,
    pub active: bool,
    pub finished: bool,
    pub error: Option<String>,
    cancel: Arc<AtomicBool>,
}

static JOBS: LazyLock<Mutex<HashMap<HelperKind, Arc<Mutex<HelperSnapshot>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct HelperJob {
    pub events: Receiver<HelperEvent>,
    cancel: Arc<AtomicBool>,
}

impl HelperJob {
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }
}

pub fn snapshot(kind: HelperKind) -> Option<HelperSnapshot> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).get(&kind)
        .map(|state| state.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

pub fn cancel_all() {
    for state in JOBS.lock().unwrap_or_else(|e| e.into_inner()).values() {
        state.lock().unwrap_or_else(|e| e.into_inner()).cancel.store(true, Ordering::Release);
    }
}

fn store(job: &Arc<Mutex<HelperSnapshot>>, stage: impl FnOnce(&mut HelperSnapshot)) {
    stage(&mut job.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Start only after user authorization. Dropping the receiver never cancels
/// the worker; closing the wizard can therefore keep the inspected job alive.
pub fn start_ocr(model: &str) -> Result<HelperJob, String> {
    if !matches!(model, "auto" | "v5" | "v6") { return Err("Choose automatic, PP-OCRv5 or PP-OCRv6.".into()); }
    start_ocr_at(model, paths::support().join("ocr"))
}

/// Developer/test entry point for an explicit alternate per-user helper folder.
pub fn start_ocr_at(model: &str, destination: PathBuf) -> Result<HelperJob, String> {
    if !destination.is_absolute() { return Err("OCR destination must be an absolute path.".into()); }
    let model = model.to_string();
    start(HelperKind::Ocr, move |cancel, job, sender| install_ocr(&model, cancel, job, sender, destination))
}

/// Placeholder-free request for the two documented bundled ONNX face models.
pub fn start_faces() -> Result<HelperJob, String> {
    start_faces_at(paths::support().join("faces"))
}

pub fn start_faces_at(destination: PathBuf) -> Result<HelperJob, String> {
    if !destination.is_absolute() { return Err("Face destination must be an absolute path.".into()); }
    start(HelperKind::Faces, move |cancel, job, sender| install_faces(cancel, job, sender, destination))
}

fn acquire(kind: HelperKind) -> Result<Arc<Mutex<HelperSnapshot>>, String> {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if jobs.get(&kind).is_some_and(|job| job.lock().unwrap_or_else(|e| e.into_inner()).active) {
        return Err(format!("{} setup is already running.", kind.label()));
    }
    let job = Arc::new(Mutex::new(HelperSnapshot {
        label: kind.label().into(), stage: "Waiting to start".into(), active: true,
        finished: false, error: None, cancel: Arc::new(AtomicBool::new(false)),
    }));
    jobs.insert(kind, Arc::clone(&job));
    Ok(job)
}

fn start(kind: HelperKind, run: impl FnOnce(Arc<AtomicBool>, Arc<Mutex<HelperSnapshot>>, Sender<HelperEvent>) -> Result<(), String> + Send + 'static) -> Result<HelperJob, String> {
    let job = acquire(kind)?;
    let (sender, events) = channel();
    let cancel = job.lock().unwrap_or_else(|e| e.into_inner()).cancel.clone();
    emit(&job, &sender, HelperEvent::Started(format!("Preparing {}…", kind.label())), false);
    let thread_cancel = Arc::clone(&cancel);
    thread::spawn(move || {
        if thread_cancel.load(Ordering::Relaxed) {
            emit(&job, &sender, HelperEvent::Cancelled, true);
        } else {
            let worker_job = Arc::clone(&job);
            let worker_sender = sender.clone();
            // A panicking helper must still publish a terminal state so the
            // setup wizard can report a retryable failure instead of hanging.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(Arc::clone(&thread_cancel), worker_job, worker_sender)
            }));
            match outcome {
                Ok(Ok(())) if thread_cancel.load(Ordering::Relaxed) => emit(&job, &sender, HelperEvent::Cancelled, true),
                Ok(Ok(())) => emit(&job, &sender, HelperEvent::Finished, true),
                Ok(Err(_)) if thread_cancel.load(Ordering::Relaxed) => emit(&job, &sender, HelperEvent::Cancelled, true),
                Ok(Err(error)) => emit(&job, &sender, HelperEvent::Failed(error), true),
                Err(_) => emit(&job, &sender, HelperEvent::Failed("helper setup worker stopped unexpectedly".into()), true),
            }
        }
    });
    Ok(HelperJob { events, cancel })
}

fn emit(job: &Arc<Mutex<HelperSnapshot>>, sender: &Sender<HelperEvent>, event: HelperEvent, done: bool) {
    store(job, |s| {
        match &event {
            HelperEvent::Started(message) | HelperEvent::Stage(message) | HelperEvent::Failed(message) => s.stage = message.clone(),
            HelperEvent::Finished => s.stage = "Ready".into(),
            HelperEvent::Cancelled => s.stage = "Cancelled; no unfinished package is marked ready".into(),
        }
        if let HelperEvent::Failed(error) = &event { s.error = Some(error.clone()); }
        if done { s.active = false; s.finished = matches!(event, HelperEvent::Finished); }
    });
    let _ = sender.send(event);
}

fn stage(job: &Arc<Mutex<HelperSnapshot>>, sender: &Sender<HelperEvent>, message: impl Into<String>) {
    emit(job, sender, HelperEvent::Stage(message.into()), false);
}

fn install_ocr(model: &str, cancel: Arc<AtomicBool>, job: Arc<Mutex<HelperSnapshot>>, events: Sender<HelperEvent>, destination: PathBuf) -> Result<(), String> {
    let root = resource_root()?;
    let uv = uv()?;
    fs::create_dir_all(&destination).map_err(|e| format!("Cannot create the OCR runtime folder: {e}"))?;
    let text = path_text(&destination)?;
    stage(&job, &events, "Installing the isolated OCR runtime…");
    run(&uv, &["venv".into(), "--quiet".into(), "--allow-existing".into(), "--python".into(), "3.12".into(), text.into()], &[], &cancel)?;
    let runtime = if cfg!(target_os = "macos") { "onnxruntime" } else if Command::new("nvidia-smi").arg("-L").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success()) { "onnxruntime-gpu" } else { "onnxruntime" };
    let python = text.to_string() + "/bin/python";
    run(&uv, &["pip".into(), "install".into(), "--quiet".into(), "--python".into(), python.clone(), "rapidocr>=3.4".into(), runtime.into()], &[], &cancel)?;
    copy_asset(&root.join("ocr/snapx_ocr.py"), &destination.join("snapx_ocr.py"), &cancel)?;
    stage(&job, &events, "Installing PP-OCR models and helper…");
    let wrapper = format!("#!/bin/sh\nexec {} -I {} \"$@\"\n", shell_quote(&python), shell_quote(&(text.to_string() + "/snapx_ocr.py")));
    let selected = if model == "auto" { std::env::var("SNAPX_OCR_MODEL").ok().filter(|v| matches!(v.as_str(), "v5" | "v6")).unwrap_or_else(|| "auto".into()) } else { model.to_string() };
    stage(&job, &events, "Verifying OCR with a synthetic image…");
    run(Path::new(&python), &["-I".into(), destination.join("snapx_ocr.py").to_string_lossy().into_owned(), "--verify".into()],
        &[("SNAPX_OCR_OFFLINE", "0"), ("SNAPX_OCR_MODEL", &selected)], &cancel)?;
    check_cancel(&cancel)?;
    write_private(&destination.join("bin/snapx-ocr"), &wrapper, true)?;
    Ok(())
}

fn install_faces(cancel: Arc<AtomicBool>, job: Arc<Mutex<HelperSnapshot>>, events: Sender<HelperEvent>, destination: PathBuf) -> Result<(), String> {
    let root = resource_root()?;
    let source = root.join("app/data/faces");
    let source = if source.is_dir() { source } else { root.join("faces") };
    if !source.is_dir() { return Err(format!("The packaged face models are missing under {}.", root.display())); }
    let python_source = paths::expand(&destination.join("venv").to_string_lossy());
    fs::create_dir_all(&destination).map_err(|e| format!("Cannot create the face runtime folder: {e}"))?;
    stage(&job, &events, "Installing the isolated OpenCV runtime…");
    let uv = uv()?;
    run(&uv, &["venv".into(), "--quiet".into(), "--allow-existing".into(), "--python".into(), "3.12".into(), path_text(&python_source)?.into()], &[], &cancel)?;
    let python = path_text(&destination.join("venv/bin/python"))?.to_string();
    run(&uv, &["pip".into(), "install".into(), "--quiet".into(), "--python".into(), python, "opencv-python-headless==5.1.0.95".into()], &[], &cancel)?;
    stage(&job, &events, "Installing YuNet and SFace models…");
    for name in ["face_detection_yunet_2023mar.onnx", "face_recognition_sface_2021dec.onnx", "SFace.LICENSE", "YuNet.LICENSE", "worker.py"] {
        copy_asset(&source.join(name), &destination.join(name), &cancel)?;
    }
    stage(&job, &events, "Verifying face models with a synthetic image…");
    let mut detector = faces::Detector::start_at(&destination)
        .map_err(|e| format!("Face models could not be loaded: {e:#}"))?;
    check_cancel(&cancel)?;
    let probe = destination.join(format!(".setup-face-probe-{}.pgm", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&probe).map_err(|e| e.to_string())?;
    let outcome = (|| -> Result<(), String> {
        file.write_all(b"P5\n64 64\n255\n").and_then(|()| file.write_all(&[128; 64 * 64]))
            .map_err(|e| format!("Cannot write the face readiness image: {e}"))?;
        drop(file);
        let found = detector.detect(&probe, &faces::Settings::default())
            .map_err(|e| format!("Face worker did not process the readiness image: {e:#}"))?;
        if !found.is_empty() { return Err("Face worker reported a face in a blank readiness image.".into()); }
        Ok(())
    })();
    let _ = fs::remove_file(probe);
    outcome
}

fn resource_root() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("SNAPX_SETUP_SOURCE") {
        let root = paths::expand(&root.to_string_lossy());
        if root.is_dir() { return fs::canonicalize(&root).map_err(|e| e.to_string()); }
        return Err("SNAPX_SETUP_SOURCE must name the packaged resource root.".into());
    }
    if let Ok(executable) = std::env::current_exe() {
        for root in resource_candidates(&executable) {
            if root.is_dir() { return Ok(root); }
        }
    }
    #[cfg(debug_assertions)]
    {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        if root.join("app/data/faces").is_dir() { return Ok(root); }
    }
    Err("Packaged OCR/face resources are unavailable. Reinstall Snapx; setup never uses a source checkout implicitly.".into())
}

fn resource_candidates(executable: &Path) -> Vec<PathBuf> {
    let Some(directory) = executable.parent() else { return Vec::new() };
    if cfg!(target_os = "macos") {
        return directory.parent().map(|contents| contents.join("Resources")).into_iter().collect();
    }
    let mut candidates = vec![paths::support().join("resources")];
    if let Some(parent) = directory.parent() {
        if directory.ends_with("lib/snapx") {
            if let Some(prefix) = parent.parent() { candidates.push(prefix.join("share/snapx/resources")); }
        } else if directory.ends_with("bin") {
            candidates.push(parent.join("share/snapx/resources"));
        }
    }
    candidates
}

fn uv() -> Result<PathBuf, String> {
    ["uv", "/opt/homebrew/bin/uv", "/usr/local/bin/uv"].into_iter().find_map(crate::tools::path)
        .ok_or_else(|| "uv is required to install the isolated OCR/face Python runtime. Install uv, then retry setup.".into())
}

fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| format!("Setup folder must be valid UTF-8: {}", path.display()))
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) { Err("Setup cancelled.".into()) } else { Ok(()) }
}

fn copy_asset(source: &Path, destination: &Path, cancel: &AtomicBool) -> Result<(), String> {
    check_cancel(cancel)?;
    if !source.is_file() { return Err(format!("Packaged resource is missing: {}.", source.display())); }
    if let Some(parent) = destination.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    if fs::symlink_metadata(destination).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("Refusing to replace a symlink: {}.", destination.display()));
    }
    let temporary = destination.with_file_name(format!(".setup-{}.part", uuid::Uuid::new_v4()));
    let result = (|| -> Result<(), String> {
        let mut input = fs::File::open(source).map_err(|e| e.to_string())?;
        let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e| e.to_string())?;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        check_cancel(cancel)?;
        if fs::symlink_metadata(destination).is_ok_and(|m| m.file_type().is_symlink()) { return Err("Resource destination changed to a symlink.".into()); }
        fs::rename(&temporary, destination).map_err(|e| format!("Cannot publish {}: {e}", destination.display()))?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result
}

fn write_private(destination: &Path, content: &str, executable: bool) -> Result<(), String> {
    if fs::symlink_metadata(destination).is_ok_and(|m| m.file_type().is_symlink()) { return Err("Refusing to replace a symlinked helper.".into()); }
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; options.mode(if executable { 0o700 } else { 0o600 }); }
    let mut file = options.open(destination).map_err(|e| format!("Cannot write helper: {e}"))?;
    file.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    #[cfg(unix)] if executable {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn shell_quote(value: &str) -> String {
    let mut result = String::with_capacity(value.len() + 2);
    result.push('\'');
    for character in value.chars() {
        if character == '\'' { result.push_str("'\\''"); } else { result.push(character); }
    }
    result.push('\'');
    result
}

fn run(program: &Path, args: &[String], env: &[(&str, &str)], cancel: &AtomicBool) -> Result<String, String> {
    check_cancel(cancel)?;
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().copied()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| if libc::setpgid(0, 0) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) });
    }
    spawn_guard::configure(&mut command, std::process::id(), true);
    let mut child = command.spawn().map_err(|e| format!("Cannot run {}: {e}", program.display()))?;
    let output = child.stdout.take().map(capture);
    let errors = child.stderr.take().map(capture);
    let started = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            stop_process(&mut child);
            return Err("Setup cancelled.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > Duration::from_secs(30 * 60) => {
                stop_process(&mut child);
                return Err(format!("{} setup timed out.", program.display()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                stop_process(&mut child);
                return Err(format!("Cannot monitor {}: {error}", program.display()));
            }
        }
    };
    let output = output.map(|handle| handle.join().unwrap_or_default()).unwrap_or_default();
    let errors = errors.map(|handle| handle.join().unwrap_or_default()).unwrap_or_default();
    if status.success() { Ok(output) } else { Err(format!("{} setup failed ({status}): {errors}", program.display())) }
}

fn stop_process(child: &mut Child) {
    // Each helper owns its process group. A downloader that ignores SIGTERM
    // must not leave Cancel waiting indefinitely or leave worker children alive.
    #[cfg(unix)]
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    let _ = child.kill();
    let _ = child.wait();
}

fn capture(mut source: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut kept = Vec::with_capacity(4096);
        let mut buffer = [0u8; 8192];
        while let Ok(count) = source.read(&mut buffer) {
            if count == 0 { break; }
            if kept.len() < 64 * 1024 {
                let count = count.min(64 * 1024 - kept.len());
                kept.extend_from_slice(&buffer[..count]);
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_wrapper_paths_have_literal_shell_quoting() {
        assert_eq!(shell_quote("/user/with space/python"), "'/user/with space/python'");
        assert_eq!(shell_quote("/users/o'neil/python"), "'/users/o'\\''neil/python'");
    }

    #[test]
    fn resource_copy_is_atomic_and_respects_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("model");
        let destination = dir.path().join("installed/model");
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(&source, b"small-model").unwrap();
        fs::write(&destination, b"previous").unwrap();
        copy_asset(&source, &destination, &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"small-model");
    }

    #[test]
    fn cancellation_reaps_a_helper_that_ignores_termination() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("started");
        let cancel = AtomicBool::new(false);
        let result = thread::scope(|scope| {
            let worker = scope.spawn(|| run(Path::new("/bin/sh"), &[
                "-c".into(), "trap '' TERM; : > \"$1\"; while :; do sleep 1; done".into(),
                "snapx-helper-test".into(), ready.to_string_lossy().into_owned(),
            ], &[], &cancel));
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready.exists() && !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, Ordering::Relaxed);
            worker.join().unwrap()
        });
        assert!(ready.exists(), "the helper entered its signal handler fixture: {result:?}");
        assert_eq!(result.unwrap_err(), "Setup cancelled.");
    }

    /// Explicit opt-in integration lane: downloads the documented public
    /// runtimes into a disposable SNAPX_ROOT. Run alone with --ignored --exact.
    #[test]
    #[ignore = "downloads OCR/OpenCV and runs real model readiness checks"]
    fn installs_and_verifies_real_ocr_and_face_models() {
        let root = tempfile::tempdir().unwrap();
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(value) => unsafe { std::env::set_var("SNAPX_ROOT", value) },
                    None => unsafe { std::env::remove_var("SNAPX_ROOT") },
                }
                unsafe { std::env::remove_var("SNAPX_SETUP_SOURCE") };
            }
        }
        let _restore = Restore(std::env::var_os("SNAPX_ROOT"));
        unsafe {
            std::env::set_var("SNAPX_ROOT", root.path());
            std::env::set_var("SNAPX_SETUP_SOURCE", env!("CARGO_MANIFEST_DIR"));
        }
        let wait = |events: Receiver<HelperEvent>, label: &str| {
            for event in events {
                match event {
                    HelperEvent::Started(message) | HelperEvent::Stage(message) => println!("{label}: {message}"),
                    HelperEvent::Finished => break,
                    HelperEvent::Cancelled => panic!("{label} cancelled unexpectedly"),
                    HelperEvent::Failed(error) => panic!("{label}: {error}"),
                }
            }
        };
        let ocr = start_ocr_at("auto", root.path().join("data/ocr")).expect("start OCR");
        wait(ocr.events, "ocr");
        assert!(snapshot(HelperKind::Ocr).is_some_and(|state| state.finished));
        assert!(root.path().join("data/ocr/bin/snapx-ocr").is_file());

        let faces = start_faces_at(root.path().join("data/faces")).expect("start faces");
        wait(faces.events, "faces");
        assert!(snapshot(HelperKind::Faces).is_some_and(|state| state.finished));
        let blank = root.path().join("blank.pgm");
        fs::write(&blank, b"P5\n64 64\n255\n".iter().copied().chain(std::iter::repeat_n(128, 64 * 64)).collect::<Vec<_>>()).unwrap();
        let mut detector = faces::Detector::start().expect("load YuNet and SFace");
        let found = detector.detect(&blank, &faces::Settings::default()).expect("synthetic face recognition check");
        assert!(found.is_empty(), "a blank 64x64 image must not produce a positive face");
        cancel_all();
    }
}
