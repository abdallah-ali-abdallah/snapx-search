//! App-owned, lazy decision server. Existing API servers are never owned here.
//! Readiness uses health/model metadata, never decision inference. Call blocking
//! methods on a worker, not GTK's thread. A single global instance serves clients.
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Seek, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::ffi::OsStrExt,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ManagedConfig {
    pub executable: PathBuf,
    pub model: PathBuf,
    pub projector: Option<PathBuf>,
    pub device: Option<String>,
    pub gpu_layers: i32,
    pub context_size: u32,
    pub threads: Option<u32>,
    pub idle_seconds: u64,
    pub alias: String,
    pub parallel: u32,
    pub startup_timeout_ms: u64,
    pub health_timeout_ms: u64,
    pub library_paths: Vec<PathBuf>,
}
impl Default for ManagedConfig {
    fn default() -> Self {
        Self {
            executable: PathBuf::new(),
            model: PathBuf::new(),
            projector: None,
            device: None,
            gpu_layers: 999,
            context_size: 8192,
            threads: Some(8),
            idle_seconds: 300,
            alias: "snapx-decision".into(),
            parallel: 1,
            startup_timeout_ms: 120_000,
            health_timeout_ms: 1000,
            library_paths: vec![],
        }
    }
}
impl ManagedConfig {
    fn normalized(&self) -> Result<Self> {
        let mut c = self.clone();
        c.executable = fs::canonicalize(&c.executable).context("Decision executable is missing")?;
        let exe = fs::metadata(&c.executable)?;
        if !exe.is_file() || exe.permissions().mode() & 0o111 == 0 {
            bail!("Decision executable is not an executable file");
        }
        c.model = regular_path(&c.model)?;
        if let Some(p) = &c.projector {
            c.projector = Some(regular_path(p)?);
        }
        if c.alias.is_empty()
            || c.alias.len() > 128
            || !c
                .alias
                .chars()
                .all(|x| x.is_ascii_alphanumeric() || "-_.".contains(x))
        {
            bail!("Invalid managed model alias");
        }
        if c.context_size < 256
            || c.context_size > 131_072
            || !(1..=8).contains(&c.parallel)
            || c.context_size % c.parallel != 0
        {
            bail!("Invalid managed context or parallel count");
        }
        if c.gpu_layers < -1
            || c.gpu_layers > 10000
            || c.threads.is_some_and(|n| n == 0 || n > 1024)
        {
            bail!("Invalid managed resource limit");
        }
        if !(1..=600_000).contains(&c.startup_timeout_ms)
            || !(1..=10_000).contains(&c.health_timeout_ms)
        {
            bail!("Invalid managed startup/health timeout");
        }
        if c.device
            .as_ref()
            .is_some_and(|d| d.is_empty() || d.len() > 128 || d.chars().any(char::is_control))
        {
            bail!("Invalid device");
        }
        for p in &mut c.library_paths {
            *p = fs::canonicalize(&*p).context("Missing runtime library directory")?;
            if !p.is_dir() {
                bail!("Invalid runtime library directory");
            }
        }
        Ok(c)
    }
    /// Resolves mutable executable symlinks and includes file identity; does not hash gigabytes on each query.
    pub fn signature(&self) -> Result<String> {
        let c = self.normalized()?;
        let mut identities = Vec::new();
        for p in std::iter::once(&c.executable)
            .chain(std::iter::once(&c.model))
            .chain(c.projector.iter())
        {
            let m = fs::metadata(p)?;
            let changed = m
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            identities.push(json!({"path":p,"bytes":m.len(),"modified_ns":changed.to_string()}));
        }
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&json!({"config":c,"files":identities}))?);
        Ok(format!("{:x}", hash.finalize()))
    }
    pub fn validate(&self) -> Result<()> {
        let c = self.normalized()?;
        let info = inspect_gguf(&c.model)?;
        if info.is_projector || info.decision_type.is_none() {
            bail!("Choose a decision-model GGUF, not a projector or ordinary chat model");
        }
        if let Some(p) = &c.projector {
            if !inspect_gguf(p)?.is_projector {
                bail!("The projector is not a multimodal projector GGUF");
            }
        }
        Ok(())
    }
}
fn regular_path(path: &Path) -> Result<PathBuf> {
    let m = fs::symlink_metadata(path).context("Model file is missing")?;
    if m.file_type().is_symlink() || !m.is_file() {
        bail!("Choose a regular model file, not a symlink or directory");
    }
    Ok(fs::canonicalize(path)?)
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    Off,
    Stopped,
    Starting,
    Loading,
    Ready,
    Unavailable,
}
impl RuntimeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Unavailable => "unavailable",
        }
    }
}
impl std::fmt::Display for RuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct RuntimeSnapshot {
    pub state: RuntimeState,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub pid: Option<u32>,
    pub error: Option<String>,
    pub startup_ms: Option<f64>,
    pub log_tail: Vec<String>,
    pub signature: Option<String>,
    /// Active configuration/start ownership token; Stop/Off invalidates it.
    pub generation: u64,
    /// Monotonic request ticket, including a pending validation.
    pub configuration_revision: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct ReadyRuntime {
    pub endpoint: String,
    pub model: String,
    pub pid: u32,
    pub startup_ms: f64,
}
struct OwnedChild {
    child: Child,
    retirement: Arc<AtomicUsize>,
    retiring: bool,
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        struct Done(Arc<AtomicUsize>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        if !self.retiring {
            self.retirement.fetch_add(1, Ordering::AcqRel);
        }
        let _done = Done(Arc::clone(&self.retirement));
        let pid = self.child.id() as i32;
        // Both native adapters create an owned process group before exec;
        // signalling it stops helpers as well as the direct runtime.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let owned_group = true;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let owned_group = false;
        let signal = |signal: i32| unsafe {
            if owned_group { libc::kill(-pid, signal); } else { libc::kill(pid, signal); }
        };
        signal(libc::SIGTERM);
        let until = Instant::now() + Duration::from_millis(250);
        while Instant::now() < until {
            let _ = self.child.try_wait();
            let alive = unsafe {
                if owned_group { libc::kill(-pid, 0) == 0 } else { libc::kill(pid, 0) == 0 }
            };
            if !alive {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        signal(libc::SIGKILL);
        let _ = self.child.wait();
    }
}
struct RuntimeLogs {
    lines: Mutex<VecDeque<String>>,
    accepting: AtomicBool,
}
impl RuntimeLogs {
    fn new() -> Self {
        Self {
            lines: Mutex::new(VecDeque::new()),
            accepting: AtomicBool::new(true),
        }
    }
}
struct Inner {
    config: Option<ManagedConfig>,
    signature: Option<String>,
    state: RuntimeState,
    child: Option<OwnedChild>,
    endpoint: Option<String>,
    generation: u64,
    configuration_revision: u64,
    error: Option<String>,
    startup_ms: Option<f64>,
    last_used: Instant,
    retirement: Arc<AtomicUsize>,
    retry_after: Option<Instant>,
    failures: u32,
    logs: Arc<RuntimeLogs>,
}
fn retire_child(i: &mut Inner) -> Option<OwnedChild> {
    let mut child = i.child.take();
    if let Some(c) = child.as_mut() {
        c.retirement.fetch_add(1, Ordering::AcqRel);
        c.retiring = true;
    }
    child
}
#[derive(Clone)]
pub struct ManagedDecision {
    inner: Arc<Mutex<Inner>>,
}
impl Default for ManagedDecision {
    fn default() -> Self {
        Self::new()
    }
}
impl ManagedDecision {
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<ManagedDecision> = OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }
    pub fn new() -> Self {
        let inner = Arc::new(Mutex::new(Inner {
            config: None,
            signature: None,
            state: RuntimeState::Off,
            child: None,
            endpoint: None,
            generation: 0,
            configuration_revision: 0,
            error: None,
            startup_ms: None,
            last_used: Instant::now(),
            retirement: Arc::new(AtomicUsize::new(0)),
            retry_after: None,
            failures: 0,
            logs: Arc::new(RuntimeLogs::new()),
        }));
        let weak = Arc::downgrade(&inner);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(100));
            let Some(inner) = weak.upgrade() else { break };
            let removed = {
                let mut i = inner.lock().unwrap_or_else(|e| e.into_inner());
                let exited = if i.state == RuntimeState::Ready {
                    i.child
                        .as_mut()
                        .and_then(|c| c.child.try_wait().ok().flatten())
                } else {
                    None
                };
                if let Some(status) = exited {
                    i.state = RuntimeState::Unavailable;
                    i.error = Some(format!("Decision runtime exited ({status})"));
                    i.retry_after = Some(Instant::now() + Duration::from_millis(500));
                    i.endpoint = None;
                    i.generation += 1;
                    retire_child(&mut i)
                } else if i.state == RuntimeState::Ready
                    && i.config.as_ref().is_some_and(|c| {
                        c.idle_seconds > 0
                            && i.last_used.elapsed() >= Duration::from_secs(c.idle_seconds)
                    })
                {
                    i.state = RuntimeState::Stopped;
                    i.endpoint = None;
                    i.generation += 1;
                    retire_child(&mut i)
                } else {
                    None
                }
            };
            drop(removed);
        });
        Self { inner }
    }
    /// Idempotent for the same signature. None means Off; never touches an external API service.
    pub fn configure(&self, config: Option<ManagedConfig>) -> Result<RuntimeSnapshot> {
        self.configure_cancellable(config, &AtomicBool::new(false))
    }
    /// Cancellation is checked before reserving and committing, including an Off request.
    pub fn configure_cancellable(
        &self,
        config: Option<ManagedConfig>,
        cancel: &AtomicBool,
    ) -> Result<RuntimeSnapshot> {
        if cancel.load(Ordering::Acquire) {
            bail!("Decision configuration cancelled");
        }
        let Some(config) = config else {
            self.off_cancellable(cancel)?;
            return Ok(self.snapshot());
        };
        // Reserve before filesystem work. A later Save/Off/Stop supersedes slow validation.
        let ticket = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Acquire) {
                bail!("Decision configuration cancelled");
            }
            i.configuration_revision = i.configuration_revision.wrapping_add(1);
            i.configuration_revision
        };
        let signature = config.signature()?;
        {
            let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Acquire) {
                bail!("Decision configuration cancelled");
            }
            if i.configuration_revision != ticket {
                bail!("Decision configuration superseded");
            }
            if i.signature.as_deref() == Some(&signature) {
                return Ok(snapshot(&i));
            }
        }
        config.validate()?;
        let config = config.normalized()?;
        let (removed, configured) = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Acquire) {
                bail!("Decision configuration cancelled");
            }
            if i.configuration_revision != ticket {
                bail!("Decision configuration superseded");
            }
            i.generation = i.generation.wrapping_add(1);
            i.config = Some(config);
            i.signature = Some(signature);
            i.state = RuntimeState::Stopped;
            i.endpoint = None;
            i.error = None;
            i.startup_ms = None;
            i.retry_after = None;
            i.failures = 0;
            i.logs = Arc::new(RuntimeLogs::new());
            let removed = retire_child(&mut i);
            let configured = snapshot(&i);
            (removed, configured)
        };
        drop(removed);
        Ok(configured)
    }
    fn off_cancellable(&self, cancel: &AtomicBool) -> Result<()> {
        let removed = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Acquire) {
                bail!("Decision configuration cancelled");
            }
            i.generation += 1;
            i.configuration_revision = i.configuration_revision.wrapping_add(1);
            i.config = None;
            i.signature = None;
            i.state = RuntimeState::Off;
            i.endpoint = None;
            i.error = None;
            i.startup_ms = None;
            i.retry_after = None;
            i.failures = 0;
            retire_child(&mut i)
        };
        drop(removed);
        Ok(())
    }
    /// Stops only the owned process, retaining configuration so a later query may start it again.
    pub fn stop(&self) -> RuntimeSnapshot {
        let removed = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            i.generation += 1;
            i.configuration_revision = i.configuration_revision.wrapping_add(1);
            i.state = if i.config.is_some() {
                RuntimeState::Stopped
            } else {
                RuntimeState::Off
            };
            i.endpoint = None;
            i.error = None;
            i.startup_ms = None;
            i.retry_after = None;
            i.failures = 0;
            retire_child(&mut i)
        };
        drop(removed);
        self.snapshot()
    }
    pub fn snapshot(&self) -> RuntimeSnapshot {
        snapshot(&self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }
    pub fn touch(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_used = Instant::now();
    }
    /// Blocks until healthy and the server reports the configured model alias. Does not run inference.
    pub fn ensure_ready(&self) -> Result<ReadyRuntime> {
        self.ensure_ready_inner(None, &AtomicBool::new(false))
    }
    /// Use the token returned by configure so Stop/Off between configure and Start cancels stale work.
    pub fn ensure_ready_for(&self, generation: u64) -> Result<ReadyRuntime> {
        self.ensure_ready_inner(Some(generation), &AtomicBool::new(false))
    }
    pub fn ensure_ready_for_cancellable(
        &self,
        generation: u64,
        cancel: &AtomicBool,
    ) -> Result<ReadyRuntime> {
        self.ensure_ready_inner(Some(generation), cancel)
    }
    fn ensure_ready_inner(
        &self,
        expected_generation: Option<u64>,
        cancel: &AtomicBool,
    ) -> Result<ReadyRuntime> {
        if cancel.load(Ordering::Acquire) {
            bail!("Decision startup cancelled");
        }
        let started = Instant::now();
        let (config, generation, leader) = {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if expected_generation.is_some_and(|g| g != i.generation) {
                bail!("Decision start ownership changed");
            }
            let c = i
                .config
                .clone()
                .ok_or_else(|| anyhow!("Decision runtime is off"))?;
            if i.state == RuntimeState::Ready {
                i.last_used = Instant::now();
                return ready(&i);
            }
            if i.retry_after.is_some_and(|t| Instant::now() < t) {
                bail!("Decision runtime cooling down after a failure; Stop then Start retries immediately");
            }
            let leader = !matches!(i.state, RuntimeState::Starting | RuntimeState::Loading);
            if leader {
                i.state = RuntimeState::Starting;
                i.logs = Arc::new(RuntimeLogs::new());
                i.error = None;
                i.last_used = Instant::now();
            }
            (c, i.generation, leader)
        };
        if !leader {
            loop {
                if cancel.load(Ordering::Acquire) {
                    bail!("Decision startup cancelled");
                }
                let state = self.snapshot();
                if state.signature.as_deref() != Some(&config.signature()?) {
                    bail!("Decision configuration changed");
                }
                if state.state == RuntimeState::Ready {
                    let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    i.last_used = Instant::now();
                    return ready(&i);
                }
                if !matches!(state.state, RuntimeState::Starting | RuntimeState::Loading) {
                    bail!(
                        "{}",
                        state
                            .error
                            .unwrap_or_else(|| "Decision startup cancelled".into())
                    );
                }
                if started.elapsed() > Duration::from_millis(config.startup_timeout_ms) {
                    bail!("Timed out waiting for decision runtime");
                }
                thread::sleep(Duration::from_millis(30));
            }
        }
        let result = self.start_generation(&config, generation, started, cancel);
        if let Err(error) = &result {
            let removed = {
                let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if i.generation == generation {
                    i.state = if cancel.load(Ordering::Acquire) {
                        RuntimeState::Stopped
                    } else {
                        RuntimeState::Unavailable
                    };
                    i.error = if cancel.load(Ordering::Acquire) {
                        None
                    } else {
                        Some(error.to_string())
                    };
                    if cancel.load(Ordering::Acquire) {
                        i.failures = 0;
                        i.retry_after = None;
                    } else {
                        i.failures = i.failures.saturating_add(1);
                        i.retry_after = Some(
                            Instant::now()
                                + Duration::from_millis(
                                    (500u64.saturating_mul(1u64 << i.failures.min(6))).min(30_000),
                                ),
                        );
                    }
                    i.endpoint = None;
                    retire_child(&mut i)
                } else {
                    None
                }
            };
            drop(removed);
        }
        result
    }
    fn start_generation(
        &self,
        c: &ManagedConfig,
        generation: u64,
        started: Instant,
        cancel: &AtomicBool,
    ) -> Result<ReadyRuntime> {
        let agent = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(Duration::from_millis(c.health_timeout_ms))
            .build();
        for attempt in 0..3 {
            loop {
                if cancel.load(Ordering::Acquire) {
                    bail!("Decision startup cancelled");
                }
                let retiring = {
                    let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if i.generation != generation {
                        bail!("Decision startup cancelled");
                    }
                    i.retirement.load(Ordering::Acquire) > 0
                };
                if !retiring {
                    break;
                }
                if started.elapsed() > Duration::from_millis(c.startup_timeout_ms) {
                    bail!("Timed out waiting for previous decision runtime to stop");
                }
                thread::sleep(Duration::from_millis(10));
            }
            if cancel.load(Ordering::Acquire) {
                bail!("Decision startup cancelled");
            }
            if started.elapsed() > Duration::from_millis(c.startup_timeout_ms) {
                bail!("Decision startup deadline exceeded");
            }
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
            let port = listener.local_addr()?.port();
            drop(listener);
            let base = format!("http://127.0.0.1:{port}");
            {
                let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if i.generation != generation || i.config.is_none() {
                    bail!("Decision startup cancelled");
                }
                if cancel.load(Ordering::Acquire) {
                    bail!("Decision startup cancelled");
                }
                let child = spawn(c, port, Arc::clone(&i.logs), Arc::clone(&i.retirement))?;
                i.child = Some(child);
                i.endpoint = Some(format!("{base}/v1/systemone"));
                i.state = RuntimeState::Loading;
            }
            loop {
                if cancel.load(Ordering::Acquire) {
                    bail!("Decision startup cancelled");
                }
                {
                    let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if i.generation != generation || i.config.is_none() {
                        bail!("Decision startup cancelled");
                    }
                    if let Some(status) = i
                        .child
                        .as_mut()
                        .and_then(|p| p.child.try_wait().ok().flatten())
                    {
                        let removed = retire_child(&mut i);
                        i.endpoint = None;
                        drop(i);
                        drop(removed);
                        if attempt == 2 {
                            bail!("Decision runtime exited during startup ({status})");
                        }
                        break;
                    }
                }
                if started.elapsed() > Duration::from_millis(c.startup_timeout_ms) {
                    bail!("Decision runtime did not become ready before its startup deadline");
                }
                let healthy = match agent.get(&format!("{base}/health")).call() {
                    Ok(r) => {
                        let mut body = String::new();
                        r.into_reader().take(4097).read_to_string(&mut body).is_ok()
                            && body.len() <= 4096
                            && (body.trim() == "OK"
                                || serde_json::from_str::<Value>(&body)
                                    .ok()
                                    .is_some_and(|x| x["status"] == "ok"))
                    }
                    Err(_) => false,
                };
                if healthy {
                    if self
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .generation
                        != generation
                    {
                        bail!("Decision startup cancelled");
                    }
                    let listed = agent
                        .get(&format!("{base}/v1/models"))
                        .call()
                        .ok()
                        .and_then(|r| {
                            let mut bytes = Vec::new();
                            r.into_reader().take(65537).read_to_end(&mut bytes).ok()?;
                            if bytes.len() > 65536 {
                                return None;
                            }
                            serde_json::from_slice::<Value>(&bytes).ok()
                        });
                    if listed
                        .as_ref()
                        .and_then(|x| x["data"].as_array())
                        .is_some_and(|a| a.iter().any(|m| m["id"] == c.alias))
                    {
                        let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if i.generation != generation {
                            bail!("Decision startup cancelled");
                        }
                        i.logs.accepting.store(false, Ordering::Release);
                        i.state = RuntimeState::Ready;
                        i.failures = 0;
                        i.retry_after = None;
                        i.startup_ms = Some(started.elapsed().as_secs_f64() * 1000.);
                        i.last_used = Instant::now();
                        return ready(&i);
                    }
                }
                thread::sleep(Duration::from_millis(40));
            }
        }
        bail!("Could not start the owned decision runtime")
    }
}
fn ready(i: &Inner) -> Result<ReadyRuntime> {
    Ok(ReadyRuntime {
        endpoint: i
            .endpoint
            .clone()
            .ok_or_else(|| anyhow!("Missing managed endpoint"))?,
        model: i
            .config
            .as_ref()
            .ok_or_else(|| anyhow!("Runtime off"))?
            .alias
            .clone(),
        pid: i
            .child
            .as_ref()
            .ok_or_else(|| anyhow!("Runtime stopped"))?
            .child
            .id(),
        startup_ms: i.startup_ms.unwrap_or(0.),
    })
}
fn snapshot(i: &Inner) -> RuntimeSnapshot {
    RuntimeSnapshot {
        state: i.state,
        endpoint: i.endpoint.clone(),
        model: i.config.as_ref().map(|c| c.alias.clone()),
        pid: i.child.as_ref().map(|c| c.child.id()),
        error: i.error.clone(),
        startup_ms: i.startup_ms,
        log_tail: i
            .logs
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect(),
        signature: i.signature.clone(),
        generation: i.generation,
        configuration_revision: i.configuration_revision,
    }
}
fn spawn(
    c: &ManagedConfig,
    port: u16,
    logs: Arc<RuntimeLogs>,
    retirement: Arc<AtomicUsize>,
) -> Result<OwnedChild> {
    let mut command = Command::new(&c.executable);
    command.arg("--model").arg(&c.model).args([
        "--alias",
        &c.alias,
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "--n-gpu-layers",
        &c.gpu_layers.to_string(),
        "--ctx-size",
        &c.context_size.to_string(),
        "--parallel",
        &c.parallel.to_string(),
        "--batch-size",
        &c.context_size.to_string(),
        "--ubatch-size",
        &c.context_size.to_string(),
        "--offline",
        "--no-ui",
        "--log-timestamps",
    ]);
    if let Some(p) = &c.projector {
        command.arg("--mmproj").arg(p);
    }
    if let Some(d) = &c.device {
        command.args(["--device", d]);
    }
    if let Some(t) = c.threads {
        command.args([
            "--threads",
            &t.to_string(),
            "--threads-batch",
            &t.to_string(),
        ]);
    }
    command.args(["--flash-attn", "on"]);
    let mut libraries = c.library_paths.clone();
    if let Some(parent) = c.executable.parent() {
        libraries.push(parent.into());
    }
    let library_path = std::env::join_paths(libraries).context("Invalid library search path")?;
    command
        .env("LD_LIBRARY_PATH", library_path)
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A child must not survive the launcher if it exits unexpectedly, and its own process
    // group keeps terminal signals away from the shared runtime.
    crate::spawn_guard::configure(&mut command, std::process::id(), true);
    let mut child = command
        .spawn()
        .context("Could not start decision executable")?;
    let paths = vec![
        c.model.to_string_lossy().into_owned(),
        c.executable.to_string_lossy().into_owned(),
        c.projector
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    ];
    if let Some(out) = child.stdout.take() {
        drain(out, Arc::clone(&logs), paths.clone());
    }
    if let Some(err) = child.stderr.take() {
        drain(err, logs, paths);
    }
    Ok(OwnedChild {
        child,
        retirement,
        retiring: false,
    })
}
fn drain(mut input: impl Read + Send + 'static, logs: Arc<RuntimeLogs>, paths: Vec<String>) {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        let mut line = Vec::new();
        let mut oversized = false;
        loop {
            let n = match input.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &chunk[..n] {
                if b == b'\n' {
                    let text = if oversized {
                        "[oversized runtime log line discarded]".into()
                    } else {
                        String::from_utf8_lossy(&line).into_owned()
                    };
                    push_log(&logs, &text, &paths);
                    line.clear();
                    oversized = false;
                } else if line.len() < 4096 {
                    line.push(b);
                } else {
                    oversized = true;
                }
            }
        }
        if !line.is_empty() {
            push_log(
                &logs,
                if oversized {
                    "[oversized runtime log line discarded]"
                } else {
                    std::str::from_utf8(&line).unwrap_or("[non-UTF8 log]")
                },
                &paths,
            );
        }
    });
}
fn push_log(logs: &Arc<RuntimeLogs>, text: &str, paths: &[String]) {
    if !logs.accepting.load(Ordering::Acquire) {
        return;
    }
    let lower = text.to_lowercase();
    let mut clean = if [
        "authorization",
        "bearer",
        "api-key",
        "api_key",
        "prompt",
        "\"state\"",
        "\"questions\"",
        "\"messages\"",
    ]
    .iter()
    .any(|x| lower.contains(x))
    {
        "[sensitive runtime log redacted]".into()
    } else {
        text.chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .take(1024)
            .collect::<String>()
    };
    for path in paths.iter().filter(|s| !s.is_empty()) {
        clean = clean.replace(path, "[runtime-file]");
    }
    let mut tail = logs.lines.lock().unwrap_or_else(|e| e.into_inner());
    tail.push_back(clean);
    while tail.len() > 64 {
        tail.pop_front();
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelInfo {
    pub path: PathBuf,
    pub name: Option<String>,
    pub architecture: String,
    pub decision_type: Option<String>,
    pub is_projector: bool,
    pub bytes: u64,
}
/// Metadata only. Symlink files and malformed/oversized metadata are rejected.
pub fn inspect_gguf(path: &Path) -> Result<ModelInfo> {
    let path = regular_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        bail!("Not a GGUF file");
    }
    let version = u32le(&mut reader)?;
    if version != 2 && version != 3 {
        bail!("Unsupported GGUF version");
    }
    let _tensors = u64le(&mut reader)?;
    let count = u64le(&mut reader)?;
    if count > 100_000 {
        bail!("Excessive GGUF metadata count");
    }
    let mut architecture = String::new();
    let mut name = None;
    let mut general_type = String::new();
    let mut decision = None;
    for _ in 0..count {
        let key = gguf_string(&mut reader, 32768)?;
        let typ = u32le(&mut reader)?;
        let wanted = matches!(
            key.as_str(),
            "general.architecture" | "general.name" | "general.type"
        ) || key.ends_with(".decision.type");
        if wanted && typ == 8 {
            let value = gguf_string(&mut reader, 32768)?;
            match key.as_str() {
                "general.architecture" => architecture = value,
                "general.name" => name = Some(value),
                "general.type" => general_type = value,
                _ => decision = Some(value),
            }
        } else {
            skip_value(&mut reader, typ, 0, size)?;
        }
        if reader.stream_position()? > 64 * 1024 * 1024 || reader.stream_position()? > size {
            bail!("GGUF metadata exceeds limit or file size");
        }
    }
    if architecture.is_empty() {
        bail!("GGUF architecture missing");
    }
    let is_projector = general_type == "mmproj"
        || architecture == "clip"
        || path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("mmproj"));
    Ok(ModelInfo {
        path,
        name,
        architecture,
        decision_type: decision,
        is_projector,
        bytes: size,
    })
}
fn u32le(r: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn u64le(r: &mut impl Read) -> Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn gguf_string(r: &mut impl Read, max: u64) -> Result<String> {
    let length = u64le(r)?;
    if length > max {
        bail!("Oversized GGUF string");
    }
    let mut b = vec![0; length as usize];
    r.read_exact(&mut b)?;
    Ok(String::from_utf8(b)?)
}
fn skip_value(r: &mut BufReader<File>, kind: u32, depth: u8, size: u64) -> Result<()> {
    if depth > 4 {
        bail!("Excessive GGUF array nesting");
    }
    let length = match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4 | 5 | 6 => 4,
        10 | 11 | 12 => 8,
        8 => u64le(r)?,
        9 => {
            let sub = u32le(r)?;
            let count = u64le(r)?;
            if count > 1_000_000 {
                bail!("Excessive GGUF array");
            }
            let scalar = match sub {
                0 | 1 | 7 => Some(1),
                2 | 3 => Some(2),
                4 | 5 | 6 => Some(4),
                10 | 11 | 12 => Some(8),
                _ => None,
            };
            if let Some(unit) = scalar {
                let bytes = count
                    .checked_mul(unit)
                    .ok_or_else(|| anyhow!("GGUF array overflow"))?;
                if bytes > size || bytes > 64 * 1024 * 1024 {
                    bail!("Oversized GGUF array");
                }
                r.seek_relative(i64::try_from(bytes)?)?;
            } else {
                for index in 0..count {
                    skip_value(r, sub, depth + 1, size)?;
                    if index % 1024 == 0
                        && (r.stream_position()? > size || r.stream_position()? > 64 * 1024 * 1024)
                    {
                        bail!("GGUF array exceeds metadata budget");
                    }
                }
            }
            return Ok(());
        }
        _ => bail!("Unknown GGUF metadata type"),
    };
    if length > size || length > 64 * 1024 * 1024 {
        bail!("Oversized GGUF value");
    }
    r.seek_relative(i64::try_from(length)?)?;
    Ok(())
}
/// Bounded discovery through two directory levels, excluding symlinks, projectors and chat-only models.
pub fn discover_models(folder: &Path) -> Result<Vec<ModelInfo>> {
    let mut out = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = pending.pop() {
        if fs::symlink_metadata(&dir)?.file_type().is_symlink() {
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            seen += 1;
            if seen > 2048 {
                bail!("Model catalog directory exceeds discovery limit");
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() && depth < 2 {
                pending.push((path, depth + 1));
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "gguf") {
                if let Ok(info) = inspect_gguf(&path) {
                    if !info.is_projector && info.decision_type.is_some() {
                        out.push(info);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
#[derive(Clone, Debug)]
pub struct VerifiedFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct InstallProgress {
    pub name: String,
    pub bytes: u64,
    pub total_bytes: u64,
}
/// Compute the actual selected local file's fingerprint. This establishes copy
/// integrity, not publisher authenticity. Curated remote manifests must pin a real SHA.
pub fn fingerprint_file(source: &Path, cancel: &AtomicBool) -> Result<VerifiedFile> {
    let source = regular_path(source)?;
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&source)?;
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut buffer = [0u8; 262144];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("Import cancelled");
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        count += n as u64;
    }
    Ok(VerifiedFile {
        name: source
            .file_name()
            .ok_or_else(|| anyhow!("Missing filename"))?
            .to_string_lossy()
            .into_owned(),
        bytes: count,
        sha256: format!("{:x}", hash.finalize()),
    })
}
fn file_name(name: &str) -> Result<CString> {
    if name.is_empty()
        || Path::new(name).components().count() != 1
        || !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
    {
        bail!("Invalid import filename");
    }
    Ok(CString::new(name)?)
}
/// Walk every ancestor with openat/O_NOFOLLOW, preventing directory symlink escapes.
fn open_directory(path: &Path, create: bool) -> Result<File> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let path = crate::fs_ops::resolve_system_prefix(&path);
    let mut directory = File::open("/")?;
    for component in path.components() {
        let Component::Normal(part) = component else {
            if component == Component::RootDir {
                continue;
            }
            bail!("Import directory must not contain parent traversal");
        };
        let name = CString::new(part.as_bytes())?;
        let open = || unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        let mut fd = open();
        if fd < 0
            && create
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound
        {
            let result = unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o700) };
            if result != 0
                && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(std::io::Error::last_os_error().into());
            }
            fd = open();
        }
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .context("Import directory is missing, inaccessible, or crosses a symlink");
        }
        directory = unsafe { File::from_raw_fd(fd) };
    }
    Ok(directory)
}
/// Verified local import. Stages into the held destination directory, verifies
/// before atomic link publication, and never overwrites any existing entry.
pub fn import_verified(
    source: &Path,
    folder: &Path,
    spec: &VerifiedFile,
    cancel: &AtomicBool,
    mut progress: impl FnMut(InstallProgress),
) -> Result<PathBuf> {
    let destination_name = file_name(&spec.name)?;
    if spec.bytes == 0
        || spec.sha256.len() != 64
        || !spec.sha256.chars().all(|c| c.is_ascii_hexdigit())
    {
        bail!("An exact size and SHA-256 are required");
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Import cancelled");
    }
    let source = regular_path(source)?;
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(source)?;
    let directory = open_directory(folder, true)?;
    let path = crate::fs_ops::dir_path(directory.as_raw_fd())?;
    let temporary = CString::new(format!(".decision-import-{}.part", uuid::Uuid::new_v4()))?;
    struct Staging {
        directory: File,
        name: CString,
    }
    impl Drop for Staging {
        fn drop(&mut self) {
            unsafe {
                libc::unlinkat(self.directory.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
    let staging = Staging {
        directory: directory.try_clone()?,
        name: temporary,
    };
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            staging.name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut output = unsafe { File::from_raw_fd(fd) };
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut buffer = [0u8; 262144];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("Import cancelled");
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        count = count
            .checked_add(n as u64)
            .ok_or_else(|| anyhow!("Import size overflow"))?;
        if count > spec.bytes {
            bail!("Imported file exceeds declared size");
        }
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        progress(InstallProgress {
            name: spec.name.clone(),
            bytes: count,
            total_bytes: spec.bytes,
        });
    }
    if count != spec.bytes || format!("{:x}", hash.finalize()) != spec.sha256.to_lowercase() {
        bail!("Import failed size/SHA-256 verification");
    }
    output.sync_all()?;
    drop(output);
    if cancel.load(Ordering::Relaxed) {
        bail!("Import cancelled");
    }
    if unsafe {
        libc::linkat(
            directory.as_raw_fd(),
            staging.name.as_ptr(),
            directory.as_raw_fd(),
            destination_name.as_ptr(),
            0,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error())
            .context("Import destination already exists or changed");
    }
    directory.sync_all()?;
    Ok(path.join(&spec.name))
}
#[derive(Clone, Debug)]
pub struct BundleFile {
    pub source: PathBuf,
    pub spec: VerifiedFile,
    pub executable: bool,
}
/// Verify a complete local runtime/model bundle in a private sibling staging
/// directory, then atomically publish the NEW package directory. No replacements.
pub fn import_bundle(
    files: &[BundleFile],
    destination: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(InstallProgress),
) -> Result<Vec<PathBuf>> {
    if files.is_empty() || files.len() > 256 {
        bail!("Bundle must contain 1..256 files");
    }
    let name = destination
        .file_name()
        .ok_or_else(|| anyhow!("Missing package name"))?;
    let name = CString::new(name.as_bytes())?;
    let parent = destination
        .parent()
        .ok_or_else(|| anyhow!("Missing package parent"))?;
    let parent_fd = open_directory(parent, true)?;
    let parent = crate::fs_ops::dir_path(parent_fd.as_raw_fd())?;
    let temporary = format!(".decision-bundle-{}", uuid::Uuid::new_v4());
    let staging = parent.join(&temporary);
    fs::create_dir(&staging)?;
    fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
    struct BundleStage(PathBuf, bool);
    impl Drop for BundleStage {
        fn drop(&mut self) {
            if self.1 {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    let mut guard = BundleStage(staging, true);
    let mut names = std::collections::HashSet::new();
    for file in files {
        if !names.insert(file.spec.name.clone()) {
            bail!("Duplicate bundle file");
        }
        let installed = import_verified(&file.source, &guard.0, &file.spec, cancel, &mut progress)?;
        if file.executable {
            fs::set_permissions(installed, fs::Permissions::from_mode(0o700))?;
        }
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Import cancelled");
    }
    let temporary = CString::new(temporary)?;
    crate::fs_ops::rename_noreplace_at(parent_fd.as_raw_fd(), &temporary, &name)
        .context("Package destination already exists or changed")?;
    guard.1 = false;
    parent_fd.sync_all()?;
    Ok(files
        .iter()
        .map(|f| {
            parent
                .join(destination.file_name().unwrap())
                .join(&f.spec.name)
        })
        .collect())
}
