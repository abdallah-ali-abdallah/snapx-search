//! The four calls every embedding runtime answers: the model linked into this process (llama.cpp, `llama`), or a
//! worker process speaking JSON lines (`EmbeddingWorker`, `snapx worker`). One thread at a time.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::vectors::DIMENSION;

/// What the embedding runtime reports about its model; part of the index fingerprint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub model: String,
    pub revision: String,
    pub runtime: String,
    pub dtype: String,
    pub dim: usize,
    pub text_only: bool,
    pub load_seconds: Option<f64>,
}

impl WorkerInfo {
    /// Vectors from different models, revisions, runtimes or precisions must never share an index.
    pub fn vector_source(&self) -> String {
        let revision: String = self.revision.chars().take(7).collect();
        format!("{}@{} {} {}", self.model, revision, self.runtime, self.dtype)
    }
}

/// HTTP probes can vary slightly with batch shape and device kernels. Compare their vectors
/// in the same configured embedding space, with a tight cosine threshold.
pub fn compatible_sources(indexed: &str, current: &str) -> bool {
    if indexed == current {
        return true;
    }
    let Some((indexed_address, indexed)) = indexed.split_once("/probe-v1:") else { return false };
    let Some((current_address, current)) = current.split_once("/probe-v1:") else { return false };
    if indexed_address != current_address {
        return false;
    }
    let decode = |value: &str| base64::engine::general_purpose::STANDARD.decode(value);
    let (Ok(indexed), Ok(current)) = (decode(indexed), decode(current)) else { return false };
    if indexed.len() != DIMENSION * 2 || current.len() != DIMENSION * 2 {
        return false;
    }
    let mut product = 0.0;
    let mut indexed_norm = 0.0;
    let mut current_norm = 0.0;
    let coordinate = |pair: &[u8]| f64::from(half::f16::from_le_bytes([pair[0], pair[1]]).to_f32());
    for (indexed_pair, current_pair) in indexed.chunks_exact(2).zip(current.chunks_exact(2)) {
        let a = coordinate(indexed_pair);
        let b = coordinate(current_pair);
        product += a * b;
        indexed_norm += a * a;
        current_norm += b * b;
    }
    product / (indexed_norm * current_norm).sqrt() >= 0.999
}

#[derive(Clone, Debug)]
pub enum WorkerError {
    NotFound(String),
    Failed(String),
    Died(String),
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(why) => write!(f, "worker not found: {why}"),
            Self::Failed(why) => write!(f, "worker error: {why}"),
            Self::Died(why) => write!(f, "worker stopped: {why}"),
        }
    }
}

impl std::error::Error for WorkerError {}

/// One embedding (or why the file couldn't be embedded).
#[derive(Clone, Debug)]
pub struct Embedding {
    pub vector: Option<Vec<f32>>,
    pub error: Option<String>,
}

/// An independently callable image request for runtimes that support concurrent requests.
#[derive(Clone)]
pub struct ImageRequester {
    pub limit: usize,
    pub request: std::sync::Arc<dyn Fn(&str, u32) -> Result<Embedding, WorkerError> + Send + Sync>,
}

pub trait Embedder: Send {
    fn info(&self) -> &WorkerInfo;
    /// Verified identity of the vector space. Native models have a pinned identity.
    fn vector_source(&mut self) -> Result<String, WorkerError> {
        Ok(self.info().vector_source())
    }
    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError>;
    fn embed_images(&mut self, paths: &[String], budget: u32) -> Result<Vec<Embedding>, WorkerError>;
    /// A shared request handle, if image requests may safely be scheduled independently.
    fn image_requester(&mut self) -> Option<ImageRequester> { None }
    fn embed_audio(&mut self, paths: &[String]) -> Result<Vec<Embedding>, WorkerError>;
    /// Frees the model. Safe to call twice.
    fn close(&mut self);
}

/// How to start a worker process that speaks the JSON-lines protocol.
#[derive(Clone, Debug)]
pub struct WorkerConfig {
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub log: Option<PathBuf>,
    /// Runs the worker nicer than the app, for background indexing.
    pub background: bool,
}

impl WorkerConfig {
    /// The engine's own worker (`snapx worker`): EmbeddingGemma 2 on llama.cpp.
    pub fn helper(executable: PathBuf) -> Self {
        Self { executable, arguments: vec!["worker".into()], environment: Vec::new(), log: None, background: false }
    }
}

#[derive(Deserialize)]
struct Reply {
    id: Option<i64>,
    ok: Option<bool>,
    ready: Option<bool>,
    error: Option<String>,
    dim: Option<usize>,
    vectors: Option<String>,
    errors: Option<Vec<Option<String>>>,
    info: Option<WorkerInfo>,
}

/// Talks to a worker process over stdin/stdout, one JSON line each way (the protocol is `snapx worker`'s). The model
/// lives in that separate process so its memory goes back to the system when it exits.
pub struct EmbeddingWorker {
    info: WorkerInfo,
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next_id: i64,
    log: Option<PathBuf>,
    timeout: Option<Duration>,
}

impl EmbeddingWorker {
    pub fn start(config: &WorkerConfig, text_only: bool) -> Result<Self, WorkerError> {
        Self::spawn(config, text_only, None, None)
    }

    pub fn start_with_timeout(config: &WorkerConfig, text_only: bool, timeout: Duration) -> Result<Self, WorkerError> {
        Self::spawn(config, text_only, Some(timeout), Some(timeout))
    }

    /// Allow model verification and GPU initialization more time than individual queries.
    pub fn start_with_timeouts(config: &WorkerConfig, text_only: bool, startup: Duration, request: Duration) -> Result<Self, WorkerError> {
        Self::spawn(config, text_only, Some(startup), Some(request))
    }

    fn spawn(config: &WorkerConfig, text_only: bool, startup_timeout: Option<Duration>, timeout: Option<Duration>) -> Result<Self, WorkerError> {
        let mut command = Command::new(&config.executable);
        command.args(&config.arguments);
        if text_only {
            command.arg("--text-only");
        }
        command.envs(config.environment.iter().map(|(k, v)| (k, v)));
        // A search host may be restarted while its model is still verifying or
        // initializing; do not leave that worker and its GPU allocation behind.
        if config.arguments.iter().any(|arg| arg == "--native-only") {
            crate::spawn_guard::configure(&mut command, std::process::id(), false);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        match &config.log {
            Some(log) => {
                let file = std::fs::File::create(log)
                    .map_err(|error| WorkerError::NotFound(format!("can't write {}: {error}", log.display())))?;
                command.stderr(file);
            }
            None => {
                command.stderr(Stdio::null());
            }
        }
        let mut child = command
            .spawn()
            .map_err(|error| WorkerError::NotFound(format!("{}: {error}", config.executable.display())))?;
        if config.background {
            unsafe { libc::setpriority(libc::PRIO_PROCESS, child.id(), 10) };
        }
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("piped"));
        let mut worker = Self {
            info: WorkerInfo {
                model: String::new(),
                revision: String::new(),
                runtime: String::new(),
                dtype: String::new(),
                dim: DIMENSION,
                text_only: false,
                load_seconds: None,
            },
            child,
            input,
            output,
            next_id: 1,
            log: config.log.clone(),
            timeout: startup_timeout,
        };
        let ready = worker.with_deadline(Self::read_reply)?;
        match (ready.ready, ready.info) {
            (Some(true), Some(info)) => worker.info = info,
            _ => {
                let why = ready.error.unwrap_or_else(|| format!("didn't start{}", worker.log_tail()));
                worker.close();
                return Err(WorkerError::Failed(why));
            }
        }
        worker.timeout = timeout;
        Ok(worker)
    }

    fn send(&mut self, op: &str, inputs: &[String], budget: Option<u32>) -> Result<Vec<Embedding>, WorkerError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = serde_json::json!({"id": id, "op": op, "inputs": inputs});
        if let Some(budget) = budget {
            request["budget"] = budget.into();
        }
        let line = format!("{request}\n");
        let reply = self.with_deadline(|worker| {
            let written = worker.input.as_mut().map(|input| input.write_all(line.as_bytes()).and_then(|_| input.flush()));
            if !matches!(written, Some(Ok(()))) {
                return Err(WorkerError::Died(format!("can't write to the worker{}", worker.log_tail())));
            }
            worker.read_reply()
        })?;
        if reply.id != Some(id) {
            return Err(WorkerError::Failed("reply out of order".into()));
        }
        let data = match (reply.ok, &reply.vectors) {
            (Some(true), Some(encoded)) => base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| WorkerError::Failed("bad vectors".into()))?,
            _ => return Err(WorkerError::Failed(reply.error.unwrap_or_else(|| "no vectors".into()))),
        };
        let dim = reply.dim.unwrap_or(DIMENSION);
        if dim == 0 || data.len() % 4 != 0 {
            return Err(WorkerError::Failed("bad vectors: zero dimensions or incomplete float32 bytes".into()));
        }
        let expected = dim.checked_mul(inputs.len())
            .ok_or_else(|| WorkerError::Failed("bad vector dimensions".into()))?;
        let floats: Vec<f32> =
            data.chunks_exact(4).map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).collect();
        if floats.len() != expected {
            return Err(WorkerError::Failed(format!("got {} floats", floats.len())));
        }
        let errors = reply.errors.unwrap_or_default();
        Ok((0..inputs.len())
            .map(|index| {
                let error = errors.get(index).cloned().flatten();
                let vector = error.is_none().then(|| floats[index * dim..(index + 1) * dim].to_vec());
                Embedding { vector, error }
            })
            .collect())
    }

    /// Bound both the pipe write and the read. Killing an unreaped child also unblocks a partial line.
    fn with_deadline<T>(&mut self, call: impl FnOnce(&mut Self) -> Result<T, WorkerError>) -> Result<T, WorkerError> {
        let Some(timeout) = self.timeout else { return call(self) };
        let status = self.child.try_wait().map_err(|error| WorkerError::Died(error.to_string()))?;
        if status.is_some() {
            return Err(WorkerError::Died(format!("exited{}", self.log_tail())));
        }
        let pid = self.child.id() as libc::pid_t;
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let watchdog = std::thread::Builder::new().name("snapx-encoder-deadline".into()).spawn(move || {
            if wait.recv_timeout(timeout) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                return false;
            }
            // The caller only touches the pipes until the watchdog finishes, so the child
            // is still owned and its PID cannot be reused here.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            true
        }).map_err(|error| WorkerError::Failed(format!("could not start the encoder deadline: {error}")))?;
        let reply = call(self);
        let _ = done.send(());
        if watchdog.join().unwrap_or(false) {
            let _ = self.child.wait();
            return Err(WorkerError::Died(format!("embedding deadline exceeded after {}s", timeout.as_secs_f32())));
        }
        reply
    }

    fn read_reply(&mut self) -> Result<Reply, WorkerError> {
        loop {
            let mut line = String::new();
            let read = self.output.read_line(&mut line).unwrap_or(0);
            if read == 0 {
                return Err(WorkerError::Died(format!("exited{}", self.log_tail())));
            }
            if line.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(&line).map_err(|error| WorkerError::Failed(format!("bad reply: {error}")));
        }
    }

    fn log_tail(&self) -> String {
        let Some(log) = &self.log else { return String::new() };
        let Ok(text) = std::fs::read_to_string(log) else { return String::new() };
        let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(6)..].join("\n  ");
        if tail.is_empty() { String::new() } else { format!("; worker log ({}):\n  {tail}", log.display()) }
    }
}

impl Embedder for EmbeddingWorker {
    fn info(&self) -> &WorkerInfo {
        &self.info
    }

    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.send("text", texts, None)?.into_iter().map(|e| e.vector.unwrap_or_default()).collect())
    }

    fn embed_images(&mut self, paths: &[String], budget: u32) -> Result<Vec<Embedding>, WorkerError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.send("image", paths, Some(budget))
    }

    fn embed_audio(&mut self, paths: &[String]) -> Result<Vec<Embedding>, WorkerError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.send("audio", paths, None)
    }

    fn close(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        if let Some(mut input) = self.input.take() {
            let _ = input.write_all(b"{\"id\":0,\"op\":\"quit\"}\n");
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

impl Drop for EmbeddingWorker {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
#[path = "../tests/unit/embed.rs"]
mod contract_tests;
