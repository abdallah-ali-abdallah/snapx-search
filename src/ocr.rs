//! Text in pictures: PaddleOCR's models (PP-OCR through RapidOCR on ONNX Runtime) in a helper process, `snapx-ocr`,
//! one JSON line per picture each way. It's set up by scripts/setup-ocr.sh into ~/.local/share/snapx/ocr;
//! `$SNAPX_OCR` names another. Without it, screenshots are still searched by what they show, only not by their words.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::tools;

/// OCR and ebook extraction preferences. Empty paths select automatic discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub helper_path: String,
    pub model: String,
    pub arabic_tessdata: String,
    pub ebook_convert: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { enabled: true, helper_path: String::new(), model: "auto".into(),
            arabic_tessdata: String::new(), ebook_convert: String::new() }
    }
}

impl Config {
    pub fn from_settings(settings: &serde_json::Value) -> Self {
        let ocr = &settings["ocr"];
        let value = |key: &str| ocr.get(key).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        let model = value("model");
        Self {
            enabled: ocr.get("enabled").and_then(serde_json::Value::as_bool).unwrap_or(true),
            helper_path: value("helper_path"),
            model: if matches!(model.as_str(), "v5" | "v6") { model } else { "auto".into() },
            arabic_tessdata: value("arabic_tessdata"),
            ebook_convert: value("ebook_convert"),
        }
    }

    pub fn changes(&self) -> serde_json::Map<String, serde_json::Value> {
        serde_json::json!({"ocr": {"enabled": self.enabled, "helper_path": self.helper_path,
            "model": self.model, "arabic_tessdata": self.arabic_tessdata,
            "ebook_convert": self.ebook_convert}}).as_object().cloned().unwrap_or_default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.model.as_str(), "auto" | "v5" | "v6") {
            return Err("Choose automatic, PP-OCRv5, or PP-OCRv6.".into());
        }
        for (name, value) in [("OCR helper", &self.helper_path), ("ebook-convert", &self.ebook_convert)] {
            if !value.is_empty() {
                let path = paths::expand(value);
                if !path.is_absolute() || !tools::is_executable(&path) {
                    return Err(format!("{name} must be an absolute path to an executable file, or blank for automatic discovery."));
                }
            }
        }
        if !self.arabic_tessdata.is_empty() {
            let path = paths::expand(&self.arabic_tessdata);
            if !path.is_absolute() || !path.join("ara.traineddata").is_file() {
                return Err("Arabic tessdata must be an absolute directory containing ara.traineddata, or blank for automatic discovery.".into());
            }
        }
        Ok(())
    }

    /// Respect existing process overrides; a configured helper is not silently replaced.
    pub fn helper(&self) -> Option<PathBuf> {
        std::env::var_os("SNAPX_OCR").filter(|s| !s.is_empty()).map(PathBuf::from)
            .or_else(|| (!self.helper_path.is_empty()).then(|| paths::expand(&self.helper_path)))
            .or_else(default_helper)
    }

    pub fn arabic_data(&self) -> Option<PathBuf> {
        tools::path("tesseract")?;
        std::env::var_os("TESSDATA_PREFIX").filter(|s| !s.is_empty()).map(PathBuf::from)
            .into_iter().chain((!self.arabic_tessdata.is_empty()).then(|| paths::expand(&self.arabic_tessdata)))
            .chain([
                paths::support().join("ocr/tessdata"),
                PathBuf::from("/usr/share/tessdata"),
                PathBuf::from("/usr/share/tesseract-ocr/5/tessdata"),
                PathBuf::from("/usr/share/tesseract-ocr/4.00/tessdata"),
            ]).find(|dir| dir.join("ara.traineddata").is_file())
    }

    pub fn converter(&self) -> Option<PathBuf> {
        std::env::var_os("SNAPX_EBOOK_CONVERT").filter(|s| !s.is_empty()).map(PathBuf::from)
            .filter(|p| tools::is_executable(p))
            .or_else(|| (!self.ebook_convert.is_empty()).then(|| paths::expand(&self.ebook_convert)))
            .or_else(|| tools::path("ebook-convert"))
    }
}

const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 32 * 1024;
const MAX_LINES: usize = 10_000;

/// A recognized line and its axis-aligned rectangle in the original image's pixels.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct OcrLine {
    pub text: String,
    #[serde(rename = "box")]
    pub bounds: [f64; 4],
}

impl OcrLine {
    fn valid(&self) -> bool {
        self.bounds.iter().all(|value| value.is_finite())
            && self.bounds[2] > self.bounds[0] && self.bounds[3] > self.bounds[1]
    }
}

/// Arabic text may be appended by Tesseract; line boxes come from the RapidOCR helper.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct OcrResult {
    pub text: String,
    pub lines: Vec<OcrLine>,
}

#[derive(Deserialize)]
struct Reply {
    ready: Option<bool>,
    error: Option<String>,
    languages: Option<Vec<String>>,
    text: Option<String>,
    lines: Option<Vec<serde_json::Value>>,
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(command: &mut Command) -> io::Result<Child> {
    // An executable being installed or replaced can briefly be write-open. Retry only that
    // kernel condition; configuration, permission and model failures remain immediate.
    for attempt in 0..10 {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) && attempt < 9 =>
                std::thread::sleep(Duration::from_millis(10)),
            result => return result,
        }
    }
    unreachable!("the final spawn attempt returns its result")
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn wait_for(fd: RawFd, events: libc::c_short, deadline: Instant) -> io::Result<()> {
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "OCR helper timed out"))?;
        let millis = remaining.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
        let mut poll = libc::pollfd { fd, events, revents: 0 };
        let result = unsafe { libc::poll(&mut poll, 1, millis) };
        if result > 0 {
            if poll.revents & libc::POLLNVAL != 0 { return Err(io::Error::other("OCR pipe unavailable")); }
            return Ok(());
        }
        if result == 0 { continue; }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted { return Err(error); }
    }
}

struct Helper {
    _process: Process,
    input: ChildStdin,
    output: ChildStdout,
    pending: Vec<u8>,
    languages: Vec<String>,
    request_timeout: Duration,
}

impl Helper {
    fn start(executable: &Path, model: &str) -> Option<Self> {
        Self::start_configured(executable, model, STARTUP_TIMEOUT, REQUEST_TIMEOUT)
    }

    #[cfg(test)]
    fn start_with_timeout(executable: &Path, startup: Duration, request_timeout: Duration) -> Option<Self> {
        Self::start_configured(executable, "auto", startup, request_timeout)
    }

    fn start_configured(executable: &Path, model: &str, startup: Duration, request_timeout: Duration) -> Option<Self> {
        let mut command = Command::new(executable);
        // Use the updated bundle script with the existing managed Python environment.
        // Paths explicitly chosen by the user continue to run their own helper.
        #[cfg(target_os = "macos")]
        if executable == paths::support().join("ocr/bin/snapx-ocr")
            && std::env::var_os("SNAPX_OCR").is_none()
        {
            if let Some(script) = std::env::current_exe().ok().and_then(|exe| {
                Some(exe.parent()?.parent()?.join("Resources/ocr/snapx_ocr.py"))
            }).filter(|path| path.is_file()) {
                let python = executable.with_file_name("python");
                if tools::is_executable(&python) {
                    command = Command::new(python);
                    command.arg("-I").arg(script);
                }
            }
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        command.env("SNAPX_OCR_OFFLINE", "1");
        if std::env::var_os("SNAPX_OCR_MODEL").is_none_or(|value| value.is_empty()) && model != "auto" {
            command.env("SNAPX_OCR_MODEL", model);
        }
        let mut process = Process(spawn(&mut command)
            .map_err(|error| { eprintln!("OCR helper could not start: {error}"); error }).ok()?);
        let input = process.0.stdin.take()?;
        let output = process.0.stdout.take()?;
        nonblocking(input.as_raw_fd()).ok()?;
        nonblocking(output.as_raw_fd()).ok()?;
        let mut helper = Self { _process: process, input, output, pending: Vec::new(), languages: Vec::new(), request_timeout };
        let ready = helper.reply(Instant::now() + startup).or_else(|| {
            eprintln!("OCR helper did not complete its startup reply within {} seconds", startup.as_secs_f64());
            None
        })?;
        if ready.ready != Some(true) {
            if let Some(error) = ready.error { eprintln!("OCR readiness check failed: {error}"); }
            return None;
        }
        helper.languages = ready.languages.unwrap_or_default();
        Some(helper)
    }

    fn reply(&mut self, deadline: Instant) -> Option<Reply> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<_> = self.pending.drain(..=end).collect();
                if let Ok(reply) = serde_json::from_slice::<Reply>(&line) { return Some(reply); }
                continue; // Library diagnostics are not protocol replies.
            }
            if self.pending.len() > MAX_REPLY_BYTES { return None; }
            wait_for(self.output.as_raw_fd(), libc::POLLIN, deadline).ok()?;
            let mut bytes = [0u8; 8192];
            match self.output.read(&mut bytes) {
                Ok(0) => return serde_json::from_slice::<Reply>(&self.pending).ok(),
                Ok(count) => {
                    self.pending.extend_from_slice(&bytes[..count]);
                    if self.pending.len() > MAX_REPLY_BYTES { return None; }
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {},
                Err(_) => return None,
            }
        }
    }

    fn read(&mut self, path: &str, boxes: bool) -> Option<OcrResult> {
        let mut request = serde_json::json!({ "path": path });
        if boxes { request["boxes"] = serde_json::json!(true); }
        let mut bytes = serde_json::to_vec(&request).ok()?;
        bytes.push(b'\n');
        if bytes.len() > MAX_REQUEST_BYTES { return None; }
        let deadline = Instant::now() + self.request_timeout;
        let mut written = 0;
        while written < bytes.len() {
            wait_for(self.input.as_raw_fd(), libc::POLLOUT, deadline).ok()?;
            match self.input.write(&bytes[written..]) {
                Ok(0) => return None,
                Ok(count) => written += count,
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {},
                Err(_) => return None,
            }
        }
        let reply = self.reply(deadline)?;
        if let Some(error) = reply.error { eprintln!("OCR recognition failed: {error}"); }
        let text = reply.text?;
        let lines = reply.lines.unwrap_or_default().into_iter().take(MAX_LINES)
            .filter_map(|line| serde_json::from_value::<OcrLine>(line).ok()).filter(OcrLine::valid).collect();
        Some(OcrResult { text, lines })
    }
}

fn default_helper() -> Option<PathBuf> {
    let here = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    here.map(|dir| dir.join("snapx-ocr"))
        .into_iter()
        .chain([paths::support().join("ocr/bin/snapx-ocr")])
        .find(|candidate| tools::is_executable(candidate))
}

struct Runtime {
    settings: crate::settings::SettingsCache,
    config: Config,
    helper: Option<Helper>,
    attempted: bool,
}
impl Runtime {
    fn new(path: PathBuf) -> Self {
        Self { settings: crate::settings::SettingsCache::new(path), config: Config::default(),
            helper: None, attempted: false }
    }
    fn refresh(&mut self) {
        let next = Config::from_settings(self.settings.snapshot().value());
        if next != self.config {
            self.helper.take();
            self.attempted = false;
            self.config = next;
        }
    }
    fn ensure_helper(&mut self) {
        if !self.config.enabled { return; }
        if !self.attempted {
            self.attempted = true;
            match self.config.helper() {
                Some(executable) => {
                    self.helper = Helper::start(&executable, &self.config.model);
                    if self.helper.is_none() { eprintln!("OCR didn't start: {}", executable.display()); }
                }
                None => eprintln!("OCR isn't set up (scripts/setup-ocr.sh): no text from screenshots"),
            }
        }
    }
    fn helper_read(&mut self, image: &Path, boxes: bool) -> OcrResult {
        if !self.config.enabled { return OcrResult::default(); }
        self.ensure_helper();
        match self.helper.as_mut().and_then(|helper| helper.read(&image.to_string_lossy(), boxes)) {
            Some(reply) => reply,
            None => { self.helper.take(); OcrResult::default() }
        }
    }
}
static RUNTIME: LazyLock<Mutex<Runtime>> = LazyLock::new(|| Mutex::new(Runtime::new(paths::settings_file())));

/// Obtain the effective saved configuration, observing atomic settings updates in every process.
pub fn config() -> Config {
    let mut runtime = RUNTIME.lock().unwrap_or_else(|error| error.into_inner());
    runtime.refresh();
    runtime.config.clone()
}

/// Stop this process's helper after saving settings; other processes refresh on their next read.
pub fn reload() {
    let mut runtime = RUNTIME.lock().unwrap_or_else(|error| error.into_inner());
    runtime.refresh();
    runtime.helper.take();
    runtime.attempted = false;
}

fn bounded_output(mut command: Command, timeout: Duration) -> Option<Vec<u8>> {
    let mut process = Process(spawn(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())).ok()?);
    let mut output = process.0.stdout.take()?;
    nonblocking(output.as_raw_fd()).ok()?;
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    loop {
        wait_for(output.as_raw_fd(), libc::POLLIN, deadline).ok()?;
        let mut buffer = [0u8; 8192];
        match output.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                bytes.extend_from_slice(&buffer[..count]);
                if bytes.len() > MAX_REPLY_BYTES { return None; }
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {},
            Err(_) => return None,
        }
    }
    loop {
        match process.0.try_wait().ok()? {
            Some(status) => return status.success().then_some(bytes),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => return None,
        }
    }
}

fn arabic_text_with(image: &Path, data: &Path, tesseract: &Path, timeout: Duration) -> String {
    let mut command = Command::new(tesseract);
    command.arg(image).arg("stdout").arg("--tessdata-dir").arg(data).args(["-l", "ara", "--psm", "3"]);
    let Some(output) = bounded_output(command, timeout) else { return String::new() };
    let text = String::from_utf8_lossy(&output).trim().to_string();
    if text.chars().filter(|ch| matches!(*ch as u32, 0x0621..=0x063a | 0x0641..=0x064a)).count() < 3 {
        return String::new();
    }
    text
}

fn arabic_text_for(image: &Path, config: &Config) -> String {
    if !config.enabled { return String::new(); }
    let Some(data) = config.arabic_data() else { return String::new() };
    let Some(tesseract) = tools::path("tesseract") else { return String::new() };
    arabic_text_with(image, &data, &tesseract, REQUEST_TIMEOUT)
}

fn arabic_text(image: &Path) -> String {
    arabic_text_for(image, &config())
}

fn helper_read(image: &Path, boxes: bool) -> OcrResult {
    let mut runtime = RUNTIME.lock().unwrap_or_else(|error| error.into_inner());
    runtime.refresh();
    runtime.helper_read(image, boxes)
}

fn combine_text(latin: String, arabic: String) -> String {
    match (latin.is_empty(), arabic.is_empty()) {
        (true, _) => arabic,
        (_, true) => latin,
        _ => format!("{latin}\n{arabic}"),
    }
}

/// Automatic PDF OCR can use Vision on macOS. Explicit engines and custom helpers
/// retain their precedence. A failed native request falls back to the configured helper.
pub(crate) fn pdf_text(image: &Path) -> String {
    #[cfg(target_os = "macos")]
    {
        let config = config();
        if !config.enabled { return String::new(); }
        if config.model == "auto" && config.helper_path.is_empty() && std::env::var_os("SNAPX_OCR").is_none()
            && std::env::var_os("SNAPX_OCR_MODEL").is_none() {
            if let Some(tool) = std::env::current_exe().ok().and_then(|exe| tools::bundled_path(&exe, "snapx-preview-render")) {
                if let Ok(result) = Command::new(tool).arg("ocr").arg(image).output() {
                    if result.status.success() {
                        return combine_text(String::from_utf8_lossy(&result.stdout).trim().to_owned(), arabic_text_for(image, &config));
                    }
                }
            }
        }
    }
    text(image)
}

/// The text in a picture, top to bottom, a line each; "" without OCR.
pub fn text(image: &Path) -> String {
    combine_text(helper_read(image, false).text, arabic_text(image))
}

/// RapidOCR's line boxes for screenshot and scanned-page previews, in original-image pixels.
/// This uses the same persistent model as indexing and never imports the Python desktop app.
pub fn lines(image: &Path) -> Vec<OcrLine> {
    helper_read(image, true).lines
}

/// Recognized text and line boxes in one helper request. Arabic text keeps the production
/// Tesseract combination rule; that supplemental pass does not invent bounding boxes.
pub fn read_with_boxes(image: &Path) -> OcrResult {
    let mut result = helper_read(image, true);
    result.text = combine_text(result.text, arabic_text(image));
    result
}

/// Whether the OCR models read Arabic (the helper says which scripts it reads when it starts).
pub fn reads_arabic() -> bool {
    let mut runtime = RUNTIME.lock().unwrap_or_else(|error| error.into_inner());
    runtime.refresh();
    if !runtime.config.enabled { return false; }
    runtime.ensure_helper();
    runtime.config.arabic_data().is_some()
        || runtime.helper.as_ref().is_some_and(|helper| helper.languages.iter().any(|language| language == "ar"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const FIXTURE_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

    fn fixture(body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("ocr-fixture");
        let mut file = std::fs::File::create(&executable).unwrap();
        file.write_all(format!("#!/bin/sh\n{body}\n").as_bytes()).unwrap();
        file.sync_all().unwrap();
        drop(file);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, executable)
    }

    fn start(executable: &Path) -> Option<Helper> {
        Helper::start_with_timeout(executable, FIXTURE_STARTUP_TIMEOUT, Duration::from_secs(10))
    }

    #[test]
    fn persistent_helper_keeps_text_boxes_and_unicode_paths_compatible() {
        let (dir, executable) = fixture("printf '%s\\n' 'library diagnostic' '{\"ready\":true,\"languages\":[\"en\",\"zh\"]}'\nwhile IFS= read -r line; do\nprintf '%s\\n' \"$line\" >> \"$0.requests\"\nprintf '%s\\n' 'another diagnostic' '{\"text\":\"hello\\n你好\",\"lines\":[{\"text\":\"hello\",\"box\":[1,2,30,40]},{\"text\":\"你好\",\"box\":[1,50,40,70]}]}'\ndone");
        let mut helper = start(&executable).unwrap();
        assert_eq!(helper.languages, ["en", "zh"]);
        let path = "/tmp/تصميم file\nname.png";
        let result = helper.read(path, true).unwrap();
        assert_eq!(result.text, "hello\n你好");
        assert_eq!(result.lines, [OcrLine { text:"hello".into(), bounds:[1.0,2.0,30.0,40.0] }, OcrLine { text:"你好".into(), bounds:[1.0,50.0,40.0,70.0] }]);
        assert_eq!(helper.read(path, false).unwrap().text, result.text);
        let requests = std::fs::read_to_string(dir.path().join("ocr-fixture.requests")).unwrap();
        let requests: Vec<serde_json::Value> = requests.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(requests[0], serde_json::json!({"path":path,"boxes":true}));
        assert_eq!(requests[1], serde_json::json!({"path":path}));
        let pid = helper._process.0.id(); drop(helper);
        assert_ne!(unsafe { libc::kill(pid as i32,0) },0,"dropping an OCR session must reap its child");
    }

    #[test]
    fn malformed_boxes_are_ignored_without_discarding_recognized_text() {
        let (_dir, executable) = fixture("printf '%s\\n' '{\"ready\":true}'\nread line\nprintf '%s\\n' '{\"text\":\"retained\",\"lines\":[{\"text\":\"good\",\"box\":[1,2,3,4]},{\"text\":\"reversed\",\"box\":[5,2,3,4]},{\"text\":\"empty\",\"box\":[1,2,1,4]},{\"text\":\"bad\",\"box\":[1,2,3]},null]}'");
        let result = start(&executable).unwrap().read("fixture",true).unwrap();
        assert_eq!(result.text,"retained");
        assert_eq!(result.lines.len(),1);
        assert_eq!(result.lines[0].text,"good");
        assert!(!OcrLine {text:"nonfinite".into(),bounds:[0.0,0.0,f64::INFINITY,1.0]}.valid());
        assert_eq!(serde_json::to_value(&result.lines[0]).unwrap()["box"],serde_json::json!([1.0,2.0,3.0,4.0]));
    }

    #[test]
    fn old_text_only_helpers_and_final_unterminated_replies_remain_supported() {
        let (_dir, executable) = fixture("printf '%s\\n' '{\"ready\":true}'\nread line\nprintf '{\"text\":\"tail\"}'");
        let result = start(&executable).expect("helper handshake").read("fixture",true).expect("final unterminated reply");
        assert_eq!(result.text,"tail"); assert!(result.lines.is_empty());
        let (_dir, executable) = fixture("printf '%s\\n' '{\"ready\":true}'\nread line\nprintf '%s\\n' '{\"text\":\"\",\"error\":\"bad image\"}'");
        assert_eq!(start(&executable).unwrap().read("fixture",false).unwrap(),OcrResult::default());
    }

    #[test]
    fn failed_start_and_missing_helpers_do_not_leak_processes() {
        let (dir, executable) = fixture("printf '%s' \"$$\" > \"$0.pid\"\nprintf '%s\\n' '{\"ready\":false}'\nread line");
        assert!(start(&executable).is_none());
        let pid: i32 = std::fs::read_to_string(dir.path().join("ocr-fixture.pid")).unwrap().parse().unwrap();
        assert_ne!(unsafe { libc::kill(pid,0) },0);
        assert!(start(&dir.path().join("missing-helper")).is_none());
    }

    #[test]
    fn a_brief_write_open_executable_is_retried_without_masking_other_failures() {
        let (_dir, executable)=fixture("printf '%s\\n' '{\"ready\":true}'\nread line\nprintf '%s\\n' '{\"text\":\"ready after install\"}'");
        let file=std::fs::OpenOptions::new().write(true).open(&executable).unwrap();
        let release=std::thread::spawn(move || {std::thread::sleep(Duration::from_millis(30));drop(file);});
        let mut helper=start(&executable).expect("write-open helper becomes executable after installation closes it");
        release.join().unwrap();
        assert_eq!(helper.read("fixture",false).unwrap().text,"ready after install");
    }

    #[test]
    fn startup_request_and_backpressure_timeouts_are_bounded() {
        let (_dir, executable) = fixture("exec sleep 10");
        let started=Instant::now();
        assert!(Helper::start_with_timeout(&executable,Duration::from_millis(30),Duration::from_millis(30)).is_none());
        assert!(started.elapsed()<Duration::from_secs(2));
        let (_dir, executable) = fixture("printf '%s\\n' '{\"ready\":true}'\nexec sleep 10");
        let mut helper=Helper::start_with_timeout(&executable,FIXTURE_STARTUP_TIMEOUT,Duration::from_millis(30)).unwrap();
        let started=Instant::now();
        assert!(helper.read("fixture",false).is_none());
        assert!(helper.read(&"p".repeat(30_000),false).is_none());
        assert!(started.elapsed()<Duration::from_secs(2));
        assert!(helper.read(&"p".repeat(MAX_REQUEST_BYTES),false).is_none());
    }

    #[test]
    fn exited_malformed_and_oversized_helpers_fail_closed() {
        for body in [
            "printf '%s\\n' '{\"ready\":true}'\nread line\nexit 0".to_string(),
            "printf '%s\\n' '{\"ready\":true}'\nread line\nprintf '%s\\n' 'not JSON'".to_string(),
            format!("printf '%s\\n' '{{\"ready\":true}}'\nread line\nprintf '%{}s' x",MAX_REPLY_BYTES+1),
        ] {
            let (_dir, executable)=fixture(&body);
            assert!(start(&executable).unwrap().read("fixture",true).is_none());
        }
    }

    #[test]
    fn arabic_combination_keeps_existing_acceptance_and_spacing() {
        assert_eq!(combine_text("latin".into(),"مرحبا".into()),"latin\nمرحبا");
        assert_eq!(combine_text(String::new(),"مرحبا".into()),"مرحبا");
        assert_eq!(combine_text("latin".into(),String::new()),"latin");
        assert!(combine_text(String::new(),String::new()).is_empty());
        for (text,expected) in [(" مرحبا ","مرحبا"),("latin اب",""),("latin only","")] {
            let (_dir, executable)=fixture(&format!("printf '%s' '{text}'"));
            assert_eq!(arabic_text_with(Path::new("/fixture.png"),Path::new("/fixture-data"),&executable,Duration::from_secs(10)),expected);
        }
        let (_dir, executable)=fixture("printf '%s' 'مرحبا'; exit 1");
        assert!(arabic_text_with(Path::new("/fixture.png"),Path::new("/fixture-data"),&executable,Duration::from_secs(10)).is_empty());
    }

    #[test]
    fn supplementary_ocr_output_and_runtime_are_bounded() {
        let (_dir, executable)=fixture("exec sleep 10");
        assert!(bounded_output(Command::new(&executable),Duration::from_millis(30)).is_none());
        let (_dir, executable)=fixture(&format!("printf '%{}s' x",MAX_REPLY_BYTES+1));
        assert!(bounded_output(Command::new(&executable),Duration::from_secs(2)).is_none());
        assert!(bounded_output(Command::new("/definitely-missing-ocr"),Duration::from_millis(30)).is_none());
        assert!(nonblocking(-1).is_err());
        assert!(wait_for(-1,libc::POLLIN,Instant::now()).is_err());
    }
    #[test]
    fn settings_defaults_validation_and_nested_changes() {
        assert_eq!(Config::from_settings(&serde_json::json!({})), Config::default());
        let (dir, executable) = fixture("exit 0");
        std::fs::write(dir.path().join("ara.traineddata"), b"fixture").unwrap();
        let config = Config { enabled: false, helper_path: executable.display().to_string(),
            model: "v6".into(), arabic_tessdata: dir.path().display().to_string(),
            ebook_convert: executable.display().to_string() };
        assert!(config.validate().is_ok());
        assert_eq!(Config::from_settings(&serde_json::Value::Object(config.changes())), config);
        let mut invalid = config.clone(); invalid.helper_path = "relative".into();
        assert!(invalid.validate().is_err());
        invalid = config.clone(); invalid.arabic_tessdata = executable.display().to_string();
        assert!(invalid.validate().is_err());
        invalid = config; invalid.model = "unknown".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn helper_receives_selected_model_unless_environment_overrides_it() {
        let (dir, executable) = fixture("printf '%s\\n%s\\n' \"$SNAPX_OCR_MODEL\" \"$SNAPX_OCR_OFFLINE\" > \"$0.env\"\nprintf '%s\\n' '{\"ready\":true}'\nread line");
        let helper = Helper::start_configured(&executable, "v6", FIXTURE_STARTUP_TIMEOUT, Duration::from_secs(2)).unwrap();
        let expected = std::env::var("SNAPX_OCR_MODEL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "v6".into());
        assert_eq!(std::fs::read_to_string(dir.path().join("ocr-fixture.env")).unwrap(), format!("{expected}\n1\n"));
        drop(helper);
    }

    #[test]
    fn disabling_stops_helper_and_gates_both_ocr_paths() {
        let (dir, executable) = fixture("printf '%s\\n' '{\"ready\":true,\"languages\":[\"ar\"]}'\nwhile read line; do printf '%s\\n' '{\"text\":\"fixture\"}'; done");
        let file = dir.path().join("settings.json");
        let mut runtime = Runtime::new(file.clone());
        runtime.helper = start(&executable);
        let pid = runtime.helper.as_ref().unwrap()._process.0.id();
        runtime.attempted = true;
        std::fs::write(&file, r#"{"ocr":{"enabled":false}}"#).unwrap();
        runtime.refresh();
        assert!(!runtime.config.enabled);
        assert!(runtime.helper.is_none());
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0);
        assert_eq!(runtime.helper_read(Path::new("/unused"), true), OcrResult::default());
        assert!(!runtime.attempted);
        assert!(arabic_text_for(Path::new("/unused"), &runtime.config).is_empty());
        std::fs::write(&file, r#"{"ocr":{"enabled":true}}"#).unwrap();
        runtime.refresh();
        assert!(runtime.config.enabled);
    }
}
