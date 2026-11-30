//! Explicitly started, verified artifact provisioning with process-wide job ownership.
//!
//! Merely constructing a [`Coordinator`] or inspecting a catalog does no I/O. [`Coordinator::start`]
//! is the network/filesystem authorization boundary. Jobs keep resumable, identity-bound `.part`
//! files and sidecars; cancellation never removes an unrelated model or an installed destination.
//! GTK adapters consume [`Event`] on their usual polling mechanism and render [`JobSnapshot`].

use std::{
    collections::{HashMap, HashSet},
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, LazyLock, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{launcher_runtime::model_catalog::{self, Artifact, Package}, model_files};

const BUFFER_BYTES: usize = 256 * 1024;
const REPORT_BYTES: u64 = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Waiting,
    Downloading,
    Verifying,
    Installing,
    Testing,
    Ready,
    Cancelled,
    Failed,
}

impl JobState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Ready | Self::Cancelled | Self::Failed)
    }

    fn is_active(&self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSnapshot {
    pub package_id: &'static str,
    pub package_revision: &'static str,
    pub display_name: &'static str,
    pub destination: PathBuf,
    pub state: JobState,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub current_artifact: Option<String>,
    pub completed_artifacts: usize,
    pub total_artifacts: usize,
    pub error: Option<String>,
    pub restart_explanation: Option<String>,
    transfer: Option<TransferSample>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TransferSample {
    started: Instant,
    reported: Instant,
    transferred: u64,
}

impl JobSnapshot {
    /// Estimate remaining package transfer time from bytes read in this attempt.
    pub fn download_eta(&self, now: Instant) -> Option<Duration> {
        let sample = self.transfer.as_ref()?;
        let remaining = self.total_bytes.saturating_sub(self.received_bytes);
        let elapsed = sample.reported.saturating_duration_since(sample.started);
        if self.state != JobState::Downloading || remaining == 0 || sample.transferred == 0
            || elapsed < Duration::from_secs(1) || now.saturating_duration_since(sample.reported) > Duration::from_secs(8)
        {
            return None;
        }
        let seconds = remaining as f64 * elapsed.as_secs_f64() / sample.transferred as f64;
        Duration::try_from_secs_f64(seconds).ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Snapshot(JobSnapshot),
    Started { total_bytes: u64 },
    FileStarted { name: String, bytes: u64, cached: bool },
    Progress { name: String, bytes: u64, total: u64 },
    Restarting { name: String, reason: String },
    FileReady { name: String },
    Existing { name: String },
    Finished,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct JobKey {
    package_id: &'static str,
    destination: PathBuf,
}

struct Record {
    snapshot: JobSnapshot,
    completed_bytes: u64,
    subscribers: Vec<Sender<Event>>,
}

struct Control {
    cancel: AtomicBool,
    record: Mutex<Record>,
}

impl Control {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn lock(&self) -> MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn snapshot(&self) -> JobSnapshot {
        self.lock().snapshot.clone()
    }

    fn emit(&self, event: Event) {
        self.emit_with_transfer(event, None);
    }

    fn emit_with_transfer(&self, event: Event, transfer: Option<TransferSample>) {
        let mut record = self.lock();
        match &event {
            Event::Started { total_bytes } => {
                record.snapshot.state = JobState::Downloading;
                record.snapshot.total_bytes = *total_bytes;
                record.snapshot.received_bytes = 0;
                record.snapshot.completed_artifacts = 0;
                record.completed_bytes = 0;
                record.snapshot.error = None;
                record.snapshot.transfer = None;
            }
            Event::FileStarted { name, cached, .. } => {
                record.snapshot.current_artifact = Some(name.clone());
                record.snapshot.state = if *cached { JobState::Verifying } else { JobState::Downloading };
                record.snapshot.received_bytes = record.completed_bytes;
                record.snapshot.transfer = None;
            }
            Event::Progress { bytes, .. } => {
                record.snapshot.received_bytes = record.completed_bytes.saturating_add(*bytes);
                record.snapshot.transfer = transfer;
            }
            Event::Restarting { reason, .. } => {
                record.snapshot.state = JobState::Downloading;
                record.snapshot.received_bytes = record.completed_bytes;
                record.snapshot.restart_explanation = Some(reason.clone());
                record.snapshot.transfer = None;
            }
            Event::FileReady { name } | Event::Existing { name } => {
                // The byte count is supplied by `complete_artifact`, immediately before this event.
                record.snapshot.current_artifact = Some(name.clone());
            }
            Event::Finished => {
                record.snapshot.state = JobState::Ready;
                record.snapshot.current_artifact = None;
                record.snapshot.error = None;
            }
            Event::Cancelled => {
                record.snapshot.state = JobState::Cancelled;
                record.snapshot.current_artifact = None;
            }
            Event::Failed(error) => {
                record.snapshot.state = JobState::Failed;
                record.snapshot.current_artifact = None;
                record.snapshot.error = Some(error.clone());
            }
            Event::Snapshot(snapshot) => record.snapshot = snapshot.clone(),
        }
        let snapshot = Event::Snapshot(record.snapshot.clone());
        record.subscribers.retain(|subscriber| {
            let _ = subscriber.send(snapshot.clone());
            subscriber.send(event.clone()).is_ok()
        });
    }

    fn complete_artifact(&self, bytes: u64) {
        let mut record = self.lock();
        record.completed_bytes = record.completed_bytes.saturating_add(bytes);
        record.snapshot.received_bytes = record.completed_bytes;
        record.snapshot.completed_artifacts += 1;
        record.snapshot.state = JobState::Installing;
    }
}

/// Cloneable control/inspection handle. Dropping it or an event receiver never cancels a job.
#[derive(Clone)]
pub struct JobHandle {
    control: Arc<Control>,
}

impl JobHandle {
    pub fn cancel(&self) {
        self.control.cancel.store(true, Ordering::Release);
    }

    pub fn snapshot(&self) -> JobSnapshot {
        self.control.snapshot()
    }
}

/// A job event stream and its independent cancellation handle.
pub struct Job {
    pub events: Receiver<Event>,
    pub handle: JobHandle,
}

impl Job {
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    pub fn snapshot(&self) -> JobSnapshot {
        self.handle.snapshot()
    }
}

#[derive(Debug)]
pub enum StartError {
    InvalidPackage(String),
    InvalidDestination(String),
    AlreadyRunning(JobSnapshot),
    Spawn(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPackage(error) => write!(formatter, "Invalid reviewed package: {error}"),
            Self::InvalidDestination(error) => write!(formatter, "Invalid install destination: {error}"),
            Self::AlreadyRunning(snapshot) => write!(formatter, "{} is already being installed", snapshot.display_name),
            Self::Spawn(error) => write!(formatter, "Could not start installer: {error}"),
        }
    }
}

impl std::error::Error for StartError {}

/// Session-wide job registry. UI code should normally use [`Coordinator::global`].
pub struct Coordinator {
    jobs: Mutex<HashMap<JobKey, Arc<Control>>>,
}

impl Default for Coordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl Coordinator {
    /// An isolated coordinator, useful for non-UI owners and deterministic tests.
    pub fn new() -> Self {
        Self { jobs: Mutex::new(HashMap::new()) }
    }

    pub fn global() -> &'static Self {
        static GLOBAL: LazyLock<Coordinator> = LazyLock::new(Coordinator::new);
        &GLOBAL
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<JobKey, Arc<Control>>> {
        self.jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start exactly one job for a package and absolute destination.
    /// A second view gets [`StartError::AlreadyRunning`] and can call [`Self::subscribe`].
    pub fn start(&self, package: &Package, destination: PathBuf) -> Result<Job, StartError> {
        validate_package(package).map_err(StartError::InvalidPackage)?;
        let key = job_key(package, &destination)?;
        let mut jobs = self.jobs();
        if let Some(current) = jobs.get(&key) {
            if current.snapshot().state.is_active() {
                return Err(StartError::AlreadyRunning(current.snapshot()));
            }
        }
        let (events_tx, events) = mpsc::channel();
        let snapshot = JobSnapshot {
            package_id: package.id,
            package_revision: package.revision,
            display_name: package.display_name,
            destination: destination.clone(),
            state: JobState::Waiting,
            total_bytes: package.total_bytes(),
            received_bytes: 0,
            current_artifact: None,
            completed_artifacts: 0,
            total_artifacts: package.artifacts.len(),
            error: None,
            restart_explanation: None,
            transfer: None,
        };
        let control = Arc::new(Control {
            cancel: AtomicBool::new(false),
            record: Mutex::new(Record { snapshot, completed_bytes: 0, subscribers: vec![events_tx] }),
        });
        jobs.insert(key.clone(), Arc::clone(&control));
        drop(jobs);

        let worker_package = package.clone();
        let worker_control = Arc::clone(&control);
        let spawn = thread::Builder::new()
            .name(format!("snapx-provision-{}", package.id))
            .spawn(move || {
                // A panicking worker must still publish a terminal state; otherwise
                // the UI polls a job that never finishes and cannot offer retry.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_package(&worker_package, &destination, &worker_control)
                }));
                match result {
                    Ok(Ok(())) => worker_control.emit(Event::Finished),
                    Ok(Err(error)) if error.cancelled => worker_control.emit(Event::Cancelled),
                    Ok(Err(error)) => worker_control.emit(Event::Failed(error.message)),
                    Err(_) => worker_control.emit(Event::Failed("provisioning worker stopped unexpectedly".into())),
                }
            });
        if let Err(error) = spawn {
            self.jobs().remove(&key);
            return Err(StartError::Spawn(error.to_string()));
        }
        Ok(Job { events, handle: JobHandle { control } })
    }

    /// Subscribe another view to current progress, including a completed job retained in the registry.
    /// The first event is always a snapshot; completed jobs then immediately repeat their terminal event.
    pub fn subscribe(&self, package_id: &str, destination: &Path) -> Option<Job> {
        let control = self
            .jobs()
            .iter()
            .find(|(key, _)| key.package_id == package_id && key.destination == destination)
            .map(|(_, control)| Arc::clone(control))?;
        Some(job_for(control))
    }

    pub fn snapshot(&self, package_id: &str, destination: &Path) -> Option<JobSnapshot> {
        self.jobs()
            .iter()
            .find(|(key, _)| key.package_id == package_id && key.destination == destination)
            .map(|(_, control)| control.snapshot())
    }

    pub fn snapshots(&self) -> Vec<JobSnapshot> {
        self.jobs().values().map(|control| control.snapshot()).collect()
    }

    /// Request cancellation of every registered job during application shutdown.
    /// Workers emit their terminal events asynchronously; completed jobs are unaffected.
    pub fn cancel_all(&self) {
        for control in self.jobs().values() {
            if control.snapshot().state.is_active() {
                control.cancel.store(true, Ordering::Release);
            }
        }
    }
}

fn job_for(control: Arc<Control>) -> Job {
    let (sender, events) = mpsc::channel();
    let terminal = {
        let mut record = control.lock();
        let snapshot = record.snapshot.clone();
        let terminal = match snapshot.state {
            JobState::Ready => Some(Event::Finished),
            JobState::Cancelled => Some(Event::Cancelled),
            JobState::Failed => snapshot.error.clone().map(Event::Failed),
            _ => None,
        };
        let _ = sender.send(Event::Snapshot(snapshot));
        record.subscribers.push(sender.clone());
        terminal
    };
    if let Some(terminal) = terminal {
        let _ = sender.send(terminal);
    }
    Job { events, handle: JobHandle { control } }
}

fn job_key(package: &Package, destination: &Path) -> Result<JobKey, StartError> {
    if !destination.is_absolute() {
        return Err(StartError::InvalidDestination("an absolute path is required".into()));
    }
    if destination.as_os_str().is_empty() {
        return Err(StartError::InvalidDestination("path is empty".into()));
    }
    Ok(JobKey { package_id: package.id, destination: destination.to_path_buf() })
}

fn validate_package(package: &Package) -> Result<(), String> {
    if !safe_component(package.id) || !lowercase_hex(package.revision, 40) || package.artifacts.is_empty() {
        return Err("package identity, a full commit revision and at least one artifact are required".into());
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for artifact in &package.artifacts {
        if artifact.bytes == 0 {
            return Err(format!("{} has an unknown or zero byte length", artifact.id));
        }
        if !lowercase_hex(artifact.sha256, 64) {
            return Err(format!("{} has no pinned lowercase SHA-256", artifact.id));
        }
        if artifact.revision != package.revision || artifact.revision.is_empty() {
            return Err(format!("{} has an unresolved revision", artifact.id));
        }
        if !safe_component(artifact.id) || !safe_component(artifact.destination_name) {
            return Err(format!("{} has an unsafe identity or filename", artifact.id));
        }
        if !ids.insert(artifact.id) || !names.insert(artifact.destination_name) {
            return Err("artifact IDs and filenames must be unique".into());
        }
        validate_url(&artifact.url)?;
    }
    Ok(())
}

fn lowercase_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && Path::new(value).components().count() == 1
        && matches!(Path::new(value).components().next(), Some(Component::Normal(_)))
}

fn validate_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|error| format!("invalid artifact URL: {error}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("artifact URL credentials are not accepted".into());
    }
    let test_loopback = cfg!(test)
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "::1" | "localhost"));
    if url.scheme() != "https" && !test_loopback {
        return Err("artifact URL must use HTTPS".into());
    }
    let host = url.host_str().ok_or_else(|| "artifact URL has no host".to_string())?;
    if !approved_host(host) && !test_loopback {
        return Err(format!("artifact host {host} is not an approved publisher host"));
    }
    Ok(url)
}

fn approved_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "huggingface.co"
        || host == "hf.co"
        || host.ends_with(".huggingface.co")
        || host.ends_with(".hf.co")
}

#[derive(Debug)]
struct WorkError {
    message: String,
    cancelled: bool,
    integrity: bool,
}

impl WorkError {
    fn other(message: impl Into<String>) -> Self {
        Self { message: message.into(), cancelled: false, integrity: false }
    }

    fn integrity(message: impl Into<String>) -> Self {
        Self { message: message.into(), cancelled: false, integrity: true }
    }

    fn cancelled() -> Self {
        Self { message: "Installation cancelled".into(), cancelled: true, integrity: false }
    }
}

impl From<io::Error> for WorkError {
    fn from(error: io::Error) -> Self {
        Self::other(error.to_string())
    }
}

type WorkResult<T> = Result<T, WorkError>;

fn check_cancel(control: &Control) -> WorkResult<()> {
    if control.cancelled() { Err(WorkError::cancelled()) } else { Ok(()) }
}

fn read_cancellable(source: &mut impl Read, buffer: &mut [u8], control: &Control) -> WorkResult<usize> {
    match source.read(buffer) {
        Ok(count) => Ok(count),
        Err(_) if control.cancelled() => Err(WorkError::cancelled()),
        Err(error) => Err(error.into()),
    }
}

fn run_package(package: &Package, folder: &Path, control: &Arc<Control>) -> WorkResult<()> {
    check_cancel(control)?;
    fs::create_dir_all(folder)?;
    if !fs::metadata(folder)?.is_dir() {
        return Err(WorkError::other(format!("{} is not a directory", folder.display())));
    }
    control.emit(Event::Started { total_bytes: package.total_bytes() });
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(20))
        .build();
    for artifact in &package.artifacts {
        check_cancel(control)?;
        let destination = folder.join(artifact.destination_name);
        match fs::symlink_metadata(&destination) {
            Ok(metadata) => {
                if !metadata.file_type().is_file() {
                    return Err(WorkError::other(format!("{} exists and is not a regular file; leaving it untouched", destination.display())));
                }
                control.emit(Event::FileStarted { name: artifact.id.into(), bytes: artifact.bytes, cached: true });
                verify_file(&destination, artifact, control)?;
                control.complete_artifact(artifact.bytes);
                control.emit(Event::Existing { name: artifact.id.into() });
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let mut installed = false;
        if let Some(cached) = cached_copy(package, artifact) {
            control.emit(Event::FileStarted { name: artifact.id.into(), bytes: artifact.bytes, cached: true });
            match File::open(&cached) {
                Ok(source) => match install_cached(source, folder, &destination, artifact, control) {
                    Ok(()) => installed = true,
                    Err(error) if error.cancelled => return Err(error),
                    Err(error) => control.emit(Event::Restarting {
                        name: artifact.id.into(),
                        reason: format!("cached copy was not usable ({})", error.message),
                    }),
                },
                Err(error) => control.emit(Event::Restarting {
                    name: artifact.id.into(),
                    reason: format!("cached copy could not be opened ({error})"),
                }),
            }
        }
        if !installed {
            check_cancel(control)?;
            control.emit(Event::FileStarted { name: artifact.id.into(), bytes: artifact.bytes, cached: false });
            download_artifact(&agent, package, artifact, folder, &destination, control)?;
        }
        control.complete_artifact(artifact.bytes);
        control.emit(Event::FileReady { name: artifact.id.into() });
    }
    Ok(())
}

fn cached_copy(package: &Package, artifact: &Artifact) -> Option<PathBuf> {
    if package.id != model_catalog::embedding().id {
        return None;
    }
    model_files::ALL
        .iter()
        .find(|file| file.name == artifact.destination_name)
        .and_then(model_files::cached_copy)
}

fn open_secure(path: &Path, read: bool, write: bool, create: bool, truncate: bool, append: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(read).write(write).create(create).truncate(truncate).append(append);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    options.open(path)
}

fn hash_reader(mut source: impl Read, control: &Control) -> WorkResult<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; BUFFER_BYTES];
    loop {
        check_cancel(control)?;
        let count = read_cancellable(&mut source, &mut buffer, control)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hex(hash.finalize()))
}

fn verify_file(path: &Path, artifact: &Artifact, control: &Control) -> WorkResult<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() || metadata.len() != artifact.bytes {
        return Err(WorkError::integrity(format!("{} has an unexpected file type or size", artifact.id)));
    }
    let file = open_secure(path, true, false, false, false, false)?;
    let digest = hash_reader(file, control)?;
    if digest != artifact.sha256 {
        return Err(WorkError::integrity(format!("{} failed SHA-256 verification", artifact.id)));
    }
    Ok(())
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn install_cached(
    source: impl Read,
    folder: &Path,
    destination: &Path,
    artifact: &Artifact,
    control: &Arc<Control>,
) -> WorkResult<()> {
    let staging = folder.join(format!(".snapx-cache-{}.part", uuid::Uuid::new_v4()));
    let guard = RemoveOnDrop(staging.clone());
    let mut output = OpenOptions::new().read(true).write(true).create_new(true).open(&staging)?;
    copy_stream(source, &mut output, artifact, 0, control)?;
    output.sync_all()?;
    drop(output);
    check_cancel(control)?;
    publish(&staging, destination, None, folder)?;
    drop(guard);
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ServerValidator {
    etag: Option<String>,
    last_modified: Option<String>,
}

impl ServerValidator {
    fn from_response(response: &ureq::Response) -> Self {
        Self {
            etag: response.header("ETag").map(str::to_owned),
            last_modified: response.header("Last-Modified").map(str::to_owned),
        }
    }

    fn if_range(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|etag| !etag.starts_with("W/"))
            .or(self.last_modified.as_deref())
    }

    fn unchanged_by(&self, response: &ureq::Response) -> bool {
        let next = Self::from_response(response);
        if self.etag.as_ref().is_some_and(|old| next.etag.as_ref().is_some_and(|new| old != new)) {
            return false;
        }
        if self.last_modified.as_ref().is_some_and(|old| {
            next.last_modified.as_ref().is_some_and(|new| old != new)
        }) {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PartialIdentity {
    package_id: String,
    package_revision: String,
    artifact_id: String,
    url: String,
    revision: String,
    expected_bytes: u64,
    sha256: String,
    validator: ServerValidator,
}

impl PartialIdentity {
    fn new(package: &Package, artifact: &Artifact, validator: ServerValidator) -> Self {
        Self {
            package_id: package.id.into(),
            package_revision: package.revision.into(),
            artifact_id: artifact.id.into(),
            url: artifact.url.clone(),
            revision: artifact.revision.into(),
            expected_bytes: artifact.bytes,
            sha256: artifact.sha256.into(),
            validator,
        }
    }

    fn matches(&self, package: &Package, artifact: &Artifact) -> bool {
        self.package_id == package.id
            && self.package_revision == package.revision
            && self.artifact_id == artifact.id
            && self.url == artifact.url
            && self.revision == artifact.revision
            && self.expected_bytes == artifact.bytes
            && self.sha256 == artifact.sha256
    }
}

fn staging_paths(folder: &Path, package: &Package, artifact: &Artifact) -> (PathBuf, PathBuf) {
    let base = format!(".snapx-{}-{}.part", package.id, artifact.id);
    (folder.join(&base), folder.join(format!("{base}.json")))
}

fn read_identity(path: &Path) -> WorkResult<PartialIdentity> {
    let file = open_secure(path, true, false, false, false, false)?;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|error| WorkError::other(format!("invalid partial identity: {error}")))
}

fn write_identity(path: &Path, identity: &PartialIdentity) -> WorkResult<()> {
    let mut file = open_secure(path, false, true, true, true, false)?;
    serde_json::to_writer(&mut file, identity).map_err(|error| WorkError::other(error.to_string()))?;
    file.sync_all()?;
    Ok(())
}

fn restart(control: &Control, artifact: &Artifact, reason: impl Into<String>) {
    control.emit(Event::Restarting { name: artifact.id.into(), reason: reason.into() });
}

fn compatible_content_range(value: &str, start: u64, expected: u64) -> bool {
    let Some(value) = value.strip_prefix("bytes ") else { return false };
    let Some((range, total)) = value.split_once('/') else { return false };
    let Some((first, last)) = range.split_once('-') else { return false };
    let (Ok(first), Ok(last), Ok(total)) = (first.parse::<u64>(), last.parse::<u64>(), total.parse::<u64>()) else {
        return false;
    };
    first == start && last >= start && last < expected && total == expected
}

fn fetch(agent: &ureq::Agent, artifact: &Artifact, resume: Option<&PartialIdentity>, offset: u64, control: &Arc<Control>) -> WorkResult<ureq::Response> {
    check_cancel(control)?;
    // A ureq request can wait for response headers. Keep this acquisition in a
    // separately supervised worker so a cancelled job can return promptly; its
    // bounded timeout eventually releases the socket. A late response drops its
    // receiver and is never allowed to reach the artifact writer.
    let (sender, receiver) = mpsc::channel();
    let agent = agent.clone();
    let artifact = artifact.clone();
    let artifact_id = artifact.id;
    let resume = resume.cloned();
    thread::Builder::new().name(format!("snapx-fetch-{}", artifact.id)).spawn(move || {
        let _ = sender.send(fetch_blocking(&agent, &artifact, resume.as_ref(), offset));
    }).map_err(|error| WorkError::other(format!("cannot start request worker: {error}")))?;
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => check_cancel(control)?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(WorkError::other(format!("{}: request worker stopped without a response", artifact_id))),
        }
    }
}

fn fetch_blocking(agent: &ureq::Agent, artifact: &Artifact, resume: Option<&PartialIdentity>, offset: u64) -> WorkResult<ureq::Response> {
    let mut url = validate_url(&artifact.url).map_err(WorkError::other)?;
    for redirects in 0..=MAX_REDIRECTS {
        let mut request = agent.get(url.as_str());
        if let Some(identity) = resume.filter(|_| offset > 0) {
            let validator = identity.validator.if_range().ok_or_else(|| {
                WorkError::integrity("partial file has no validator safe for If-Range")
            })?;
            request = request
                .set("Range", &format!("bytes={offset}-"))
                .set("If-Range", validator);
        }
        let response = match request.call() {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                return Err(WorkError::other(format!("{}: {error}", artifact.id)))
            }
        };
        if matches!(response.status(), 301 | 302 | 303 | 307 | 308) {
            if redirects == MAX_REDIRECTS {
                return Err(WorkError::other(format!("{} exceeded the redirect limit", artifact.id)));
            }
            let location = response.header("Location").ok_or_else(|| {
                WorkError::other(format!("{} redirect has no Location", artifact.id))
            })?;
            url = url.join(location).map_err(|error| WorkError::other(format!("invalid redirect: {error}")))?;
            validate_url(url.as_str()).map_err(WorkError::other)?;
            continue;
        }
        return Ok(response);
    }
    unreachable!("redirect loop returns or fails")
}

fn download_artifact(
    agent: &ureq::Agent,
    package: &Package,
    artifact: &Artifact,
    folder: &Path,
    destination: &Path,
    control: &Arc<Control>,
) -> WorkResult<()> {
    let (partial, sidecar) = staging_paths(folder, package, artifact);
    let mut disable_resume = false;
    for _attempt in 0..2 {
        check_cancel(control)?;
        let mut identity = match fs::symlink_metadata(&partial) {
            Ok(metadata) => {
                if !metadata.file_type().is_file() {
                    return Err(WorkError::other(format!("{} is not a regular partial file", partial.display())));
                }
                let existing = read_identity(&sidecar).and_then(|identity| {
                    if identity.matches(package, artifact) {
                        Ok(identity)
                    } else {
                        Err(WorkError::integrity("partial identity does not match the selected package"))
                    }
                });
                match existing {
                    Ok(identity) if metadata.len() > 0 && metadata.len() < artifact.bytes && identity.validator.if_range().is_some() => Some(identity),
                    Ok(_identity) if metadata.len() == artifact.bytes => {
                        match verify_file(&partial, artifact, control) {
                            Ok(()) => {
                                publish(&partial, destination, Some(&sidecar), folder)?;
                                return Ok(());
                            }
                            Err(error) if error.cancelled => return Err(error),
                            Err(_) => {
                                restart(control, artifact, "complete partial file failed verification; restarting");
                                None
                            }
                        }
                    }
                    Ok(_) if metadata.len() == 0 => None,
                    Ok(_) => {
                        restart(control, artifact, "partial file has no usable resume validator; restarting");
                        None
                    }
                    Err(error) if error.cancelled => return Err(error),
                    Err(error) => {
                        restart(control, artifact, format!("{}; restarting", error.message));
                        None
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };

        let offset = if disable_resume {
            identity = None;
            0
        } else {
            identity.as_ref().map(|_| fs::metadata(&partial).map(|metadata| metadata.len())).transpose()?.unwrap_or(0)
        };
        let response = match fetch(agent, artifact, identity.as_ref(), offset, control) {
            Ok(response) => response,
            Err(error) if error.cancelled => return Err(error),
            Err(error) if identity.is_some() && error.integrity => {
                restart(control, artifact, error.message);
                disable_resume = true;
                continue;
            }
            Err(error) => return Err(error),
        };
        let status = response.status();
        if identity.is_some() && status == 416 {
            restart(control, artifact, "server rejected the resume range; restarting");
            disable_resume = true;
            continue;
        }
        if status != 200 && status != 206 {
            return Err(WorkError::other(format!("{}: HTTP {} {}", artifact.id, status, response.status_text())));
        }
        if status == 206 && identity.is_none() {
            return Err(WorkError::other(format!("{}: server returned a partial response without a Range request", artifact.id)));
        }

        let resumed = if identity.is_some() && status == 206 {
            let range_valid = response
                .header("Content-Range")
                .is_some_and(|range| compatible_content_range(range, offset, artifact.bytes));
            let validator_valid = identity.as_ref().is_some_and(|identity| identity.validator.unchanged_by(&response));
            if !range_valid || !validator_valid {
                restart(control, artifact, "server returned an incompatible range or validator; restarting");
                disable_resume = true;
                continue;
            }
            true
        } else {
            if identity.is_some() {
                restart(control, artifact, "server ignored the resume range; restarting");
                false
            } else {
                false
            }
        };
        let mut output = if resumed {
            open_secure(&partial, true, true, false, false, true)?
        } else {
            open_secure(&partial, true, true, true, !resumed, false)?
        };
        let mut hash = Sha256::new();
        if resumed {
            let mut prefix = open_secure(&partial, true, false, false, false, false)?;
            let mut buffer = vec![0; BUFFER_BYTES];
            let mut prefix_bytes = 0u64;
            loop {
                check_cancel(control)?;
                let count = read_cancellable(&mut prefix, &mut buffer, control)?;
                if count == 0 {
                    break;
                }
                prefix_bytes += count as u64;
                hash.update(&buffer[..count]);
            }
            if prefix_bytes != offset {
                restart(control, artifact, "partial file changed while resuming; restarting");
                continue;
            }
        }
        let fresh_identity = PartialIdentity::new(package, artifact, ServerValidator::from_response(&response));
        write_identity(&sidecar, &fresh_identity)?;
        let result = copy_stream_with_hash(response.into_reader(), &mut output, artifact, offset, hash, control);
        match result {
            Ok(()) => {
                output.sync_all()?;
                drop(output);
                check_cancel(control)?;
                publish(&partial, destination, Some(&sidecar), folder)?;
                return Ok(());
            }
            Err(error) if error.cancelled => return Err(error),
            Err(error) if resumed && error.integrity => {
                restart(control, artifact, format!("resumed data failed verification ({}); restarting", error.message));
                disable_resume = true;
            }
            Err(error) => return Err(error),
        }
    }
    Err(WorkError::other(format!("{} could not be resumed safely", artifact.id)))
}

fn copy_stream(
    source: impl Read,
    output: &mut File,
    artifact: &Artifact,
    initial_bytes: u64,
    control: &Arc<Control>,
) -> WorkResult<()> {
    copy_stream_with_hash(source, output, artifact, initial_bytes, Sha256::new(), control)
}

fn copy_stream_with_hash(
    mut source: impl Read,
    mut output: impl Write,
    artifact: &Artifact,
    initial_bytes: u64,
    mut hash: Sha256,
    control: &Arc<Control>,
) -> WorkResult<()> {
    let mut buffer = vec![0; BUFFER_BYTES];
    let mut count = initial_bytes;
    let mut reported = initial_bytes;
    let started = Instant::now();
    let mut last_report = started;
    loop {
        check_cancel(control)?;
        let read = read_cancellable(&mut source, &mut buffer, control)?;
        if read == 0 {
            break;
        }
        count = count.checked_add(read as u64).ok_or_else(|| WorkError::integrity("file size overflow"))?;
        if count > artifact.bytes {
            return Err(WorkError::integrity(format!("{} exceeds its expected size", artifact.id)));
        }
        output.write_all(&buffer[..read])?;
        hash.update(&buffer[..read]);
        let now = Instant::now();
        if count - reported >= REPORT_BYTES || count == artifact.bytes || now.duration_since(last_report) >= Duration::from_millis(250) {
            let event = Event::Progress { name: artifact.id.into(), bytes: count, total: artifact.bytes };
            let sample = TransferSample { started, reported: now, transferred: count - initial_bytes };
            control.emit_with_transfer(event, Some(sample));
            reported = count;
            last_report = now;
        }
    }
    check_cancel(control)?;
    let digest = hex(hash.finalize());
    if count != artifact.bytes || digest != artifact.sha256 {
        return Err(WorkError::integrity(format!(
            "{} failed size or SHA-256 verification",
            artifact.id
        )));
    }
    Ok(())
}

fn publish(partial: &Path, destination: &Path, sidecar: Option<&Path>, folder: &Path) -> WorkResult<()> {
    // A same-filesystem hard link publishes atomically and fails rather than following or replacing a destination.
    fs::hard_link(partial, destination).map_err(|error| {
        WorkError::other(format!("could not publish {} without replacing an existing entry: {error}", destination.display()))
    })?;
    File::open(folder)?.sync_all()?;
    fs::remove_file(partial)?;
    if let Some(sidecar) = sidecar {
        match fs::remove_file(sidecar) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    File::open(folder)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        time::Instant,
    };

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    struct TestResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl TestResponse {
        fn ok(body: &[u8]) -> Self {
            Self {
                status: 200,
                headers: vec![("ETag".into(), "\"v1\"".into())],
                body: body.to_vec(),
            }
        }
    }

    type Handler = Box<dyn Fn(String) -> TestResponse + Send>;

    fn serve(handlers: Vec<Handler>) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let thread = thread::spawn(move || {
            for handler in handlers {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 1024];
                while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap();
                    assert_ne!(count, 0, "client closed before sending complete headers");
                    bytes.extend_from_slice(&buffer[..count]);
                    assert!(bytes.len() < 16 * 1024);
                }
                let request = String::from_utf8_lossy(&bytes).into_owned();
                recorded.lock().unwrap().push(request.clone());
                let response = handler(request);
                let reason = if response.status == 206 { "Partial Content" } else { "OK" };
                write!(stream, "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n", response.status, reason, response.body.len()).unwrap();
                for (name, value) in response.headers {
                    write!(stream, "{name}: {value}\r\n").unwrap();
                }
                stream.write_all(b"\r\n").unwrap();
                stream.write_all(&response.body).unwrap();
            }
        });
        (format!("http://{address}/model.gguf"), requests, thread)
    }

    fn fixture(url: String) -> Package {
        fixture_artifact(url, "fixture.gguf", 3, ABC_SHA256)
    }

    fn fixture_artifact(url: String, name: &'static str, bytes: u64, sha256: &'static str) -> Package {
        Package {
            id: "fixture-package",
            role: model_catalog::PackageRole::Decision,
            revision: "0123456789012345678901234567890123456789",
            display_name: "Tiny fixture",
            artifacts: vec![Artifact {
                id: name,
                destination_name: name,
                url,
                bytes,
                sha256,
                source: "test/fixture",
                revision: "0123456789012345678901234567890123456789",
            }],
            targets: model_catalog::SUPPORTED_TARGETS,
            license: model_catalog::License { id: "test" },
            runtime_dependency: model_catalog::RuntimeDependency::LlamaServer { minimum_build: None },
        }
    }

    fn wait_terminal(job: &Job) -> JobSnapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = job.snapshot();
            if snapshot.state.is_terminal() {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "job did not terminate: {:?}", snapshot);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn download_eta_uses_new_transfer_bytes_and_expires_when_stalled() {
        let started = Instant::now();
        let reported = started + Duration::from_secs(2);
        let mut snapshot = JobSnapshot {
            package_id: "fixture-package",
            package_revision: "0123456789012345678901234567890123456789",
            display_name: "Fixture",
            destination: PathBuf::new(),
            state: JobState::Downloading,
            total_bytes: 1000,
            received_bytes: 800,
            current_artifact: Some("fixture.gguf".into()),
            completed_artifacts: 0,
            total_artifacts: 1,
            error: None,
            restart_explanation: None,
            transfer: None,
        };
        assert_eq!(snapshot.download_eta(reported), None);
        // The resumed prefix is 700 bytes. The latest attempt transferred 100 bytes in two seconds.
        snapshot.transfer = Some(TransferSample { started, reported, transferred: 100 });
        assert_eq!(snapshot.download_eta(reported), Some(Duration::from_secs(4)));
        assert_eq!(snapshot.download_eta(reported + Duration::from_secs(9)), None);
        snapshot.state = JobState::Verifying;
        assert_eq!(snapshot.download_eta(reported), None);
    }

    fn assert_no_destination_events(job: &Job, snapshot: &JobSnapshot) {
        assert!(!snapshot.destination.join("fixture.gguf").exists());
        let events: Vec<_> = job.events.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::Failed(_))));
        assert!(!events.iter().any(|event| matches!(event, Event::FileReady { .. } | Event::Existing { .. })));
    }

    #[test]
    fn wrong_digest_and_oversize_fail_without_publishing() {
        for body in [b"abd".as_slice(), b"abcd".as_slice()] {
            let (url, _, server) = serve(vec![Box::new(move |_| TestResponse::ok(body))]);
            let coordinator = Coordinator::new();
            let dir = tempfile::tempdir().unwrap();
            let job = coordinator.start(&fixture(url), dir.path().to_path_buf()).unwrap();
            let snapshot = wait_terminal(&job);
            assert_eq!(snapshot.state, JobState::Failed);
            assert!(snapshot.error.as_deref().unwrap().contains("verification") || body.len() == 4);
            assert_no_destination_events(&job, &snapshot);
            server.join().unwrap();
        }
    }

    #[test]
    fn validated_range_resumes_and_publishes() {
        let data = b"abcdef";
        let digest = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";
        let (url, requests, server) = serve(vec![Box::new(move |request| {
            assert!(request.to_ascii_lowercase().contains("range: bytes=2-\r\n"));
            assert!(request.to_ascii_lowercase().contains("if-range: \"v1\"\r\n"));
            TestResponse {
                status: 206,
                headers: vec![
                    ("ETag".into(), "\"v1\"".into()),
                    ("Content-Range".into(), format!("bytes 2-{}/6", data.len() - 1)),
                ],
                body: data[2..].to_vec(),
            }
        })]);
        let package = fixture_artifact(url, "fixture.gguf", 6, digest);
        let dir = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::new();
        let (partial, sidecar) = staging_paths(dir.path(), &package, &package.artifacts[0]);
        fs::write(&partial, &data[..2]).unwrap();
        write_identity(&sidecar, &PartialIdentity::new(
            &package,
            &package.artifacts[0],
            ServerValidator { etag: Some("\"v1\"".into()), last_modified: None },
        )).unwrap();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        assert_eq!(wait_terminal(&job).state, JobState::Ready);
        assert_eq!(fs::read(dir.path().join("fixture.gguf")).unwrap(), data);
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert!(!partial.exists() && !sidecar.exists());
        server.join().unwrap();
    }

    #[test]
    fn corrupt_resume_visibly_restarts_then_verifies_full_body() {
        let data = b"abcdef";
        let digest = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";
        let (url, requests, server) = serve(vec![
            Box::new(move |_| TestResponse {
                status: 206,
                headers: vec![
                    ("ETag".into(), "\"v1\"".into()),
                    ("Content-Range".into(), "bytes 2-5/6".into()),
                ],
                body: data[2..].to_vec(),
            }),
            Box::new(move |request| {
                assert!(!request.to_ascii_lowercase().contains("range:"));
                TestResponse::ok(data)
            }),
        ]);
        let package = fixture_artifact(url, "fixture.gguf", 6, digest);
        let dir = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::new();
        let (partial, sidecar) = staging_paths(dir.path(), &package, &package.artifacts[0]);
        fs::write(&partial, b"XX").unwrap();
        write_identity(&sidecar, &PartialIdentity::new(
            &package,
            &package.artifacts[0],
            ServerValidator { etag: Some("\"v1\"".into()), last_modified: None },
        )).unwrap();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        let snapshot = wait_terminal(&job);
        assert_eq!(snapshot.state, JobState::Ready, "{snapshot:?}");
        assert!(snapshot.restart_explanation.unwrap().contains("restarting"));
        assert_eq!(fs::read(dir.path().join("fixture.gguf")).unwrap(), data);
        assert_eq!(requests.lock().unwrap().len(), 2);
        assert!(job.events.try_iter().any(|event| matches!(event, Event::Restarting { .. })));
        server.join().unwrap();
    }

    #[test]
    fn invalid_range_never_appends_and_retries_from_zero() {
        let (url, requests, server) = serve(vec![
            Box::new(move |_| TestResponse {
                status: 206,
                headers: vec![
                    ("ETag".into(), "\"v1\"".into()),
                    ("Content-Range".into(), "bytes 0-2/3".into()),
                ],
                body: b"abc".to_vec(),
            }),
            Box::new(move |request| {
                assert!(!request.to_ascii_lowercase().contains("range:"));
                TestResponse::ok(b"abc")
            }),
        ]);
        let package = fixture(url);
        let dir = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::new();
        let (partial, sidecar) = staging_paths(dir.path(), &package, &package.artifacts[0]);
        fs::write(&partial, b"a").unwrap();
        write_identity(&sidecar, &PartialIdentity::new(
            &package,
            &package.artifacts[0],
            ServerValidator { etag: Some("\"v1\"".into()), last_modified: None },
        )).unwrap();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        assert_eq!(wait_terminal(&job).state, JobState::Ready);
        assert_eq!(fs::read(dir.path().join("fixture.gguf")).unwrap(), b"abc");
        assert_eq!(requests.lock().unwrap().len(), 2);
        server.join().unwrap();
    }

    #[test]
    fn duplicate_job_is_rejected_and_public_cancel_is_terminal() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let (url, _, server) = serve(vec![Box::new(move |_| {
            let _ = started_tx.send(());
            release_rx.lock().unwrap().recv().unwrap();
            TestResponse::ok(b"abc")
        })]);
        let package = fixture(url);
        let dir = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::new();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        let duplicate = match coordinator.start(&package, dir.path().to_path_buf()) {
            Err(error) => error,
            Ok(_) => panic!("second job unexpectedly started"),
        };
        assert!(matches!(duplicate, StartError::AlreadyRunning(_)));
        assert_eq!(coordinator.snapshots().len(), 1);
        // Wait until the worker has an in-flight request; cancelling before it
        // connects would leave the fixture server blocked in accept/join.
        started_rx.recv_timeout(Duration::from_secs(5)).expect("worker never requested the fixture");
        job.cancel();
        release_tx.send(()).unwrap();
        assert_eq!(wait_terminal(&job).state, JobState::Cancelled);
        assert!(!dir.path().join("fixture.gguf").exists());
        server.join().unwrap();
    }

    #[test]
    fn failure_keeps_an_earlier_verified_artifact_and_never_publishes_a_corrupt_one() {
        let (url, _, server) = serve(vec![
            Box::new(|_| TestResponse::ok(b"abc")),
            Box::new(|_| TestResponse::ok(b"xxxxx")),
        ]);
        let mut package = fixture_artifact(url, "one.gguf", 3, ABC_SHA256);
        package.artifacts.push(Artifact {
            id: "two.gguf",
            destination_name: "two.gguf",
            url: package.artifacts[0].url.clone(),
            bytes: 5,
            sha256: "383395a769131d15c1c6fc57c6abdb759ace9809c1ad20d1f491d90f7f02650e",
            source: "test/fixture",
            revision: "0123456789012345678901234567890123456789",
        });
        let dir = tempfile::tempdir().unwrap();
        let coordinator = Coordinator::new();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        assert_eq!(wait_terminal(&job).state, JobState::Failed);
        // The verified first artifact is kept; the corrupt second one is not published.
        assert_eq!(fs::read(dir.path().join("one.gguf")).unwrap(), b"abc");
        assert!(!dir.path().join("two.gguf").exists());
        server.join().unwrap();
    }

    #[test]
    fn symlink_partial_is_rejected_not_followed() {
        let package = fixture("https://huggingface.co/test/fixture/resolve/0123456789012345678901234567890123456789/model.gguf".into());
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"do not touch").unwrap();
        let (partial, _) = staging_paths(dir.path(), &package, &package.artifacts[0]);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &partial).unwrap();
        #[cfg(not(unix))]
        return;
        let coordinator = Coordinator::new();
        let job = coordinator.start(&package, dir.path().to_path_buf()).unwrap();
        assert_eq!(wait_terminal(&job).state, JobState::Failed);
        assert_eq!(fs::read(outside).unwrap(), b"do not touch");
    }
}
