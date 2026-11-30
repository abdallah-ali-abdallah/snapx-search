//! Embedding over HTTP: a llama.cpp server's OpenAI-compatible `/v1/embeddings` (llama-swap in front of it), instead
//! of the model linked into this process (`llama`). Selected with `SNAPX_EMBED_URL`; `SNAPX_EMBED_MODEL` names the
//! model the server asks for. The model stays loaded in that server, so a worker process costs nothing here.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::embed::{Embedder, Embedding, ImageRequester, WorkerError, WorkerInfo};
use crate::vectors::DIMENSION;

/// llama.cpp's server swaps this text for the picture or the sound. It makes a random one up at every start unless
/// `LLAMA_MEDIA_MARKER` pins it, and then no client could build a request: set it in the serving config.
pub const MEDIA_MARKER: &str = "<__media__>";

/// Maximum number of concurrent HTTP embedding requests.
pub const MAX_PARALLEL_REQUESTS: usize = 1000;

/// Default number of concurrent HTTP embedding requests.
pub const DEFAULT_PARALLEL_REQUESTS: usize = 15;

/// How long one request may take: a batch of page chunks or a video frame on a slow device.
const REQUEST_SECONDS: u64 = 3_600;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const IDENTITY_PROMPT: &str = "Snapx embedding identity check: a photograph of a red bicycle by the sea.";

/// Bound recovery for a single background embedding request; interactive requests keep their short deadline.
#[derive(Clone, Copy)]
struct RetryPolicy {
    retries: u32,
    initial: Duration,
    maximum: Duration,
}

impl RetryPolicy {
    const BACKGROUND: Self = Self { retries: 8, initial: Duration::from_millis(500), maximum: Duration::from_secs(30) };
    const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

    fn delay(self, error: &ureq::Error, retry: u32) -> Option<Duration> {
        if retry >= self.retries { return None; }
        let retry_after = match error {
            ureq::Error::Status(code, response) if matches!(code, 408 | 425 | 429 | 500 | 502 | 503 | 504) =>
                response.header("Retry-After").and_then(retry_after),
            ureq::Error::Transport(error) if matches!(error.kind(),
                ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Io) => None,
            _ => return None,
        };
        // Do not retry earlier than the server requested or block a worker indefinitely.
        if retry_after.is_some_and(|delay| delay > Self::MAX_RETRY_AFTER) { return None; }
        let backoff = self.initial.saturating_mul(1u32 << retry.min(31)).min(self.maximum);
        let jitter_range = (backoff.as_millis() / 4) as u64;
        let random = uuid::Uuid::new_v4().as_u128() as u64;
        let delay = backoff.saturating_sub(Duration::from_millis(random % (jitter_range + 1)));
        match retry_after {
            Some(server_delay) if server_delay >= delay =>
                Some(server_delay + Duration::from_millis(random % 251)),
            _ => Some(delay),
        }
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() { return Some(Duration::from_secs(seconds)); }
    chrono::DateTime::parse_from_rfc2822(value).ok().map(|date|
        (date.with_timezone(&chrono::Utc) - chrono::Utc::now()).to_std().unwrap_or(Duration::ZERO))
}

/// A snapshot of this indexing process's outstanding HTTP requests. `completed_inputs` is a monotonic total of
/// inputs that received a complete valid response, not a count of committed pages or unique files.
#[derive(Clone, Debug)]
pub struct RequestSnapshot {
    pub active: usize,
    pub limit: usize,
    pub completed_inputs: usize,
    pub elapsed_seconds: f64,
}

struct RequestCounts { active: usize, completed_inputs: usize }

/// Serialize count changes and callbacks together: events arrive in the same order as actual state changes.
pub struct RequestActivity {
    limit: usize,
    started: Instant,
    state: Mutex<RequestCounts>,
    notify: Box<dyn Fn(RequestSnapshot) + Send + Sync>,
}

impl RequestActivity {
    pub fn new(limit: usize, notify: impl Fn(RequestSnapshot) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { limit: limit.clamp(1, MAX_PARALLEL_REQUESTS), started: Instant::now(),
                        state: Mutex::new(RequestCounts { active: 0, completed_inputs: 0 }), notify: Box::new(notify) })
    }

    /// Emit an initial zero snapshot so the UI can display a correct idle state immediately.
    pub fn report(&self) { self.update(0, 0); }

    fn update(&self, delta: isize, completed: usize) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if delta > 0 { state.active += delta as usize; }
        if delta < 0 { state.active = state.active.saturating_sub(delta.unsigned_abs()); }
        state.completed_inputs = state.completed_inputs.saturating_add(completed);
        (self.notify)(RequestSnapshot { active: state.active, limit: self.limit,
                                         completed_inputs: state.completed_inputs,
                                         elapsed_seconds: self.started.elapsed().as_secs_f64() });
    }

    fn begin(&self) -> RequestGuard<'_> {
        self.update(1, 0);
        RequestGuard { activity: self, completed: 0 }
    }
}

struct RequestGuard<'a> { activity: &'a RequestActivity, completed: usize }
impl Drop for RequestGuard<'_> {
    fn drop(&mut self) { self.activity.update(-1, self.completed); }
}

/// The process's configured parallel request limit; invalid values retain the default.
pub fn parallel_limit() -> usize {
    parse_parallel_limit(std::env::var("SNAPX_EMBED_PARALLEL").ok().as_deref())
}

fn parse_parallel_limit(value: Option<&str>) -> usize {
    value.and_then(|value| value.parse::<usize>().ok()).unwrap_or(DEFAULT_PARALLEL_REQUESTS).clamp(1, MAX_PARALLEL_REQUESTS)
}

#[derive(Clone)]
pub struct HttpEmbedder {
    url: String,
    model: String,
    info: WorkerInfo,
    agent: ureq::Agent,
    parallelism: usize,
    activity: Option<Arc<RequestActivity>>,
    source: Option<String>,
    retry: Option<RetryPolicy>,
    probe_timeout: Duration,
}

impl HttpEmbedder {
    pub fn new(url: String, model: String, text_only: bool) -> Self {
        let mut embedder = Self::with_timeout(url, model, text_only, Duration::from_secs(REQUEST_SECONDS));
        embedder.retry = Some(RetryPolicy::BACKGROUND);
        embedder
    }

    pub fn with_timeout(url: String, model: String, text_only: bool, timeout: Duration) -> Self {
        let agent = Self::agent(timeout);
        let info = WorkerInfo {
            model: model.clone(),
            revision: "server".into(),
            runtime: "llama-swap-http".into(),
            dtype: "q8_0".into(),
            dim: DIMENSION,
            text_only,
            load_seconds: None,
        };
        let parallelism = parallel_limit();
        Self { url, model, info, agent, parallelism, activity: None, source: None, retry: None,
               probe_timeout: timeout.min(PROBE_TIMEOUT) }
    }

    /// Enable request monitoring for this embedder only. Standalone search clients remain independent.
    pub fn with_activity(mut self, activity: Arc<RequestActivity>) -> Self {
        self.activity = Some(activity);
        self
    }

    fn agent(timeout: Duration) -> ureq::Agent {
        ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0).timeout(timeout).build()
    }

    /// Configured portion of the identity, available without contacting the server.
    pub fn source(url: &str, model: &str) -> String {
        let url = crate::local_url::local_url(url).map(|url| url.to_string());
        let address = url.as_deref().unwrap_or_default();
        format!("{model}@http:{:x}", Sha256::digest(address))
    }

    /// One request; the reply's rows, in the order asked.
    fn rows(&self, body: Value) -> Result<Vec<Vec<f32>>, WorkerError> {
        self.request(&self.agent, body, self.activity.as_deref())
    }

    fn request(&self, agent: &ureq::Agent, body: Value, activity: Option<&RequestActivity>) -> Result<Vec<Vec<f32>>, WorkerError> {
        let expected = body["input"].as_array().map(Vec::len)
            .ok_or_else(|| WorkerError::Failed("embedding input must be an array".into()))?;
        let mut retries = 0;
        let (response, mut guard) = loop {
            let guard = activity.map(RequestActivity::begin);
            let safe_url = crate::local_url::local_url(&self.url)
                .map_err(|error| WorkerError::Failed(error.to_string()))?;
            match agent.post(safe_url.as_str()).send_json(&body) {
                Ok(response) => break (response, guard),
                Err(error) => {
                    drop(guard);
                    let delay = self.retry.and_then(|policy| policy.delay(&error, retries));
                    match delay {
                        Some(delay) => { retries += 1; std::thread::sleep(delay); }
                        None => return Err(WorkerError::Failed(format!("{}: {error}", self.url))),
                    }
                }
            }
        };
        let reply: Value = response
            .into_json()
            .map_err(|error| WorkerError::Failed(format!("{}: unreadable reply: {error}", self.url)))?;
        let rows = reply["data"].as_array().ok_or_else(|| {
            WorkerError::Failed(format!("{}: no data in the reply: {}", self.url, short(&reply)))
        })?;
        let mut vectors = Vec::with_capacity(rows.len());
        for row in rows {
            let vector: Vec<f32> = serde_json::from_value(row["embedding"].clone()).map_err(|error| {
                WorkerError::Failed(format!("{}: bad embedding: {error}", self.url))
            })?;
            if vector.len() != DIMENSION {
                return Err(WorkerError::Failed(format!(
                    "{}: {} dimensions, the index holds {DIMENSION}",
                    self.url,
                    vector.len()
                )));
            }
            vectors.push(normalized(vector));
        }
        if vectors.len() != expected {
            return Err(WorkerError::Failed(format!("{}: asked for {expected} embeddings, got {}", self.url, vectors.len())));
        }
        if let Some(guard) = guard.as_mut() { guard.completed = expected; }
        Ok(vectors)
    }

    /// One picture or one stretch of sound, read from disk and sent as the server's media marker.
    fn media(&self, path: &str) -> Result<Embedding, WorkerError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => return Err(WorkerError::Failed(format!("cannot read embedding input {path}: {error}"))),
        };
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let body = json!({
            "model": self.model,
            "input": [{ "prompt_string": MEDIA_MARKER, "multimodal_data": [data] }],
        });
        // A server failure is a worker error, not an empty vector: the indexer then leaves work pending.
        let mut rows = self.rows(body)?;
        match rows.pop() {
            Some(vector) if rows.is_empty() => Ok(Embedding { vector: Some(vector), error: None }),
            _ => Err(WorkerError::Failed(format!("{}: expected one media vector", self.url))),
        }
    }

    fn media_all(&self, paths: &[String]) -> Result<Vec<Embedding>, WorkerError> {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let stopped = AtomicBool::new(false);
        let (send, receive) = std::sync::mpsc::channel();
        let mut results: Vec<Option<Embedding>> = (0..paths.len()).map(|_| None).collect();
        let mut failure = None;
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..paths.len().min(self.parallelism) {
                let send = send.clone();
                let next = &next;
                let stopped = &stopped;
                workers.push(scope.spawn(move || {
                    while !stopped.load(Ordering::Acquire) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= paths.len() { break; }
                        let result = self.media(&paths[index]);
                        if result.is_err() { stopped.store(true, Ordering::Release); }
                        if send.send((index, result)).is_err() { break; }
                    }
                }));
            }
            drop(send);
            for (index, result) in receive {
                match result {
                    Ok(embedding) => results[index] = Some(embedding),
                    Err(error) => if failure.is_none() { failure = Some(error); },
                }
            }
            for worker in workers {
                if worker.join().is_err() && failure.is_none() {
                    failure = Some(WorkerError::Died("embedding request thread stopped".into()));
                }
            }
        });
        if let Some(error) = failure { return Err(error); }
        results.into_iter().map(|result| result.ok_or_else(|| WorkerError::Died("embedding request was not completed".into()))).collect()
    }
}

impl Embedder for HttpEmbedder {
    fn info(&self) -> &WorkerInfo {
        &self.info
    }

    fn vector_source(&mut self) -> Result<String, WorkerError> {
        if let Some(source) = &self.source {
            return Ok(source.clone());
        }
        // Store the probe at the index's precision. The compatibility check allows for
        // the small numeric differences that occur between requests to the same server.
        let rows = self.request(&Self::agent(self.probe_timeout),
            json!({"model": self.model, "input": [IDENTITY_PROMPT]}), None)?;
        let vector = &rows[0];
        if !vector.iter().all(|value| value.is_finite()) || !vector.iter().any(|value| *value != 0.0) {
            return Err(WorkerError::Failed("embedding identity probe returned an invalid vector".into()));
        }
        let probe = base64::engine::general_purpose::STANDARD.encode(crate::vectors::half(vector));
        let source = format!("{}/probe-v1:{probe}", Self::source(&self.url, &self.model));
        self.source = Some(source.clone());
        Ok(source)
    }

    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        // An empty prompt has no token to pool: one space is the smallest text the server embeds.
        let inputs: Vec<&str> =
            texts.iter().map(|text| if text.trim().is_empty() { " " } else { text.as_str() }).collect();
        // A single request retains the original batching at 1. At higher limits, split the group into at most
        // `parallelism` requests, each still batched, and join in original order.
        let count = inputs.len().min(self.parallelism);
        let batches: Vec<&[&str]> = (0..count).map(|index| {
            let start = index * inputs.len() / count;
            let end = (index + 1) * inputs.len() / count;
            &inputs[start..end]
        }).collect();
        let request = |batch: &[&str]| -> Result<Vec<Vec<f32>>, WorkerError> {
            let rows = self.rows(json!({ "model": self.model, "input": batch }))?;
            if rows.len() != batch.len() {
                return Err(WorkerError::Failed(format!("{}: asked for {} embeddings, got {}",
                                                       self.url, batch.len(), rows.len())));
            }
            Ok(rows)
        };
        if batches.len() == 1 { return request(batches[0]); }
        std::thread::scope(|scope| {
            let handles: Vec<_> = batches.iter().map(|batch| scope.spawn(|| request(batch))).collect();
            let mut rows = Vec::with_capacity(texts.len());
            for handle in handles {
                rows.extend(handle.join().map_err(|_| WorkerError::Died("embedding request thread stopped".into()))??);
            }
            Ok(rows)
        })
    }

    fn embed_images(&mut self, paths: &[String], _budget: u32) -> Result<Vec<Embedding>, WorkerError> {
        // The server's image token budget is a flag of its own (`--image-min-tokens`), not per request.
        self.media_all(paths)
    }

    fn image_requester(&mut self) -> Option<ImageRequester> {
        let embedder = self.clone();
        Some(ImageRequester { limit: self.parallelism, request: Arc::new(move |path, _budget| embedder.media(path)) })
    }

    fn embed_audio(&mut self, paths: &[String]) -> Result<Vec<Embedding>, WorkerError> {
        self.media_all(paths)
    }

    fn close(&mut self) {
        // The model stays in the server, for the next index run and the next search.
    }
}

/// L2, as the model card and every index expect (the server normalizes too; this costs nothing).
fn normalized(mut vector: Vec<f32>) -> Vec<f32> {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in &mut vector {
            *value /= norm;
        }
    }
    vector
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    text.chars().take(200).collect()
}

/// The file is there and can be read: what the media calls answer for a missing one.
pub fn readable(path: &str) -> bool {
    Path::new(path).metadata().map(|meta| meta.is_file()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_limit_accepts_and_bounds_configured_values() {
        for (input, expected) in [(None, 15), (Some("invalid"), 15), (Some("0"), 1),
                                  (Some("1"), 1), (Some("99"), 99), (Some("1000"), 1000),
                                  (Some("1001"), 1000)] {
            assert_eq!(parse_parallel_limit(input), expected);
        }
        assert_eq!(RequestActivity::new(1000, |_| {}).limit, 1000);
        assert_eq!(RequestActivity::new(1001, |_| {}).limit, 1000);
    }

    /// A real local HTTP endpoint that records concurrent requests and returns an identifiable unit vector per input.
    fn test_endpoint(expected: usize) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let observed = peak.clone();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            let mut handles = Vec::new();
            while handles.len() < expected && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // BSD/macOS accepted sockets inherit the listener's nonblocking flag, unlike
                        // Linux; without this the read timeout never applies and read_line returns
                        // WouldBlock before the client's request arrives.
                        stream.set_nonblocking(false).unwrap();
                        let active = active.clone(); let peak = peak.clone();
                        handles.push(std::thread::spawn(move || {
                            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            let mut length = 0;
                            loop {
                                line.clear(); reader.read_line(&mut line).unwrap();
                                if line == "\r\n" || line.is_empty() { break; }
                                if let Some((name, value)) = line.split_once(':') {
                                    if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
                                }
                            }
                            let mut body = vec![0; length]; reader.read_exact(&mut body).unwrap();
                            let request: Value = serde_json::from_slice(&body).unwrap();
                            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(now, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(100));
                            let data: Vec<Value> = request["input"].as_array().unwrap().iter().map(|item| {
                                let value = if let Some(value) = item.as_str() { value.to_owned() } else {
                                    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(item["multimodal_data"][0].as_str().unwrap()).unwrap()).unwrap()
                                };
                                let index: usize = value.trim_start_matches('v').parse().unwrap();
                                let mut v = vec![0.0; DIMENSION]; v[index] = 1.0;
                                json!({"embedding": v})
                            }).collect();
                            let response = json!({"data": data}).to_string();
                            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
                            active.fetch_sub(1, Ordering::SeqCst);
                        }));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                    Err(error) => panic!("mock server: {error}"),
                }
            }
            assert_eq!(handles.len(), expected, "did not receive all embedding requests");
            for handle in handles { handle.join().unwrap(); }
        });
        (url, observed, server)
    }

    #[test]
    fn activity_tracks_parallel_requests_in_order_and_counts_only_successes() {
        let (url, _, server) = test_endpoint(6);
        let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
        let captured = events.clone();
        let activity = RequestActivity::new(6, move |snapshot| captured.lock().unwrap().push(snapshot));
        activity.report();
        let mut embedder = HttpEmbedder::new(url, "test".into(), false).with_activity(activity);
        embedder.parallelism = 6;
        let inputs: Vec<String> = (0..6).map(|i| format!("v{i}")).collect();
        assert_eq!(embedder.embed_texts(&inputs).unwrap().len(), 6);
        server.join().unwrap();
        let events = events.lock().unwrap();
        assert_eq!(events.first().unwrap().active, 0);
        assert_eq!(events.last().unwrap().active, 0);
        assert_eq!(events.last().unwrap().completed_inputs, 6);
        assert_eq!(events.iter().map(|event| event.active).max(), Some(6));
        assert!(events.iter().all(|event| event.active <= event.limit && event.limit == 6));
        assert!(events.windows(2).all(|pair| pair[0].completed_inputs <= pair[1].completed_inputs
                                        && pair[0].elapsed_seconds <= pair[1].elapsed_seconds));
    }

    #[test]
    fn activity_guard_decrements_on_panic_without_marking_success() {
        let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
        let captured = events.clone();
        let activity = RequestActivity::new(2, move |snapshot| captured.lock().unwrap().push(snapshot));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = activity.begin();
            panic!("simulated failed request");
        }));
        let events = events.lock().unwrap();
        assert_eq!(events.iter().map(|event| event.active).collect::<Vec<_>>(), [1, 0]);
        assert_eq!(events.last().unwrap().completed_inputs, 0);
    }

    #[test]
    fn text_requests_are_parallel_and_results_stay_in_input_order() {
        use std::sync::atomic::Ordering;
        for (limit, expected_requests, expected_peak) in [(1, 1, 1), (3, 3, 3), (10, 6, 6)] {
            let (url, peak, server) = test_endpoint(expected_requests);
            let mut embedder = HttpEmbedder::new(url, "test".into(), false);
            embedder.parallelism = limit;
            let texts: Vec<String> = (0..6).map(|i| format!("v{i}")).collect();
            let rows = embedder.embed_texts(&texts).unwrap();
            assert_eq!(rows.len(), texts.len());
            for (i, row) in rows.iter().enumerate() { assert_eq!(row[i], 1.0); }
            server.join().unwrap();
            assert_eq!(peak.load(Ordering::SeqCst), expected_peak);
        }
    }

    #[test]
    fn uneven_text_batches_use_all_available_request_slots() {
        use std::sync::atomic::Ordering;
        let (url, peak, server) = test_endpoint(20);
        let mut embedder = HttpEmbedder::new(url, "test".into(), false);
        embedder.parallelism = 20;
        let texts: Vec<String> = (0..30).map(|i| format!("v{i}")).collect();
        let rows = embedder.embed_texts(&texts).unwrap();
        for (i, row) in rows.iter().enumerate() { assert_eq!(row[i], 1.0); }
        server.join().unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 20);
    }

    #[test]
    fn media_requests_respect_limit_and_keep_file_order() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..5).map(|i| {
            let path = dir.path().join(format!("{i}.png"));
            std::fs::write(&path, format!("v{i}")).unwrap();
            path.to_string_lossy().into_owned()
        }).collect();
        let (url, peak, server) = test_endpoint(paths.len());
        let mut embedder = HttpEmbedder::new(url, "test".into(), false);
        embedder.parallelism = 2;
        let rows = embedder.embed_images(&paths, 280).unwrap();
        for (i, row) in rows.iter().enumerate() { assert_eq!(row.vector.as_ref().unwrap()[i], 1.0); }
        server.join().unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn missing_media_input_is_a_worker_error() {
        let mut embedder = HttpEmbedder::new("http://127.0.0.1:1".into(), "test".into(), false);
        let result = embedder.embed_images(&["/missing-snapx-embedding-input".into()], 280);
        assert!(matches!(result, Err(WorkerError::Failed(_))));
    }

    #[test]
    fn failed_http_media_request_is_a_worker_error() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let file = tempfile::NamedTempFile::new().unwrap();
        let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
        let captured = events.clone();
        let activity = RequestActivity::new(1, move |snapshot| captured.lock().unwrap().push(snapshot));
        let mut embedder = HttpEmbedder::new(url, "test".into(), false).with_activity(activity);
        // This test proves one failed request is surfaced; background retries are
        // covered separately and would keep hitting the single-shot fixture.
        embedder.retry = None;
        let result = embedder.embed_images(&[file.path().to_string_lossy().into_owned()], 280);
        assert!(matches!(result, Err(WorkerError::Failed(_))), "server failure must stop the indexing run");
        server.join().unwrap();
        let events = events.lock().unwrap();
        assert_eq!(events.iter().map(|event| event.active).collect::<Vec<_>>(), [1, 0]);
        assert_eq!(events.last().unwrap().completed_inputs, 0);
    }

    #[test]
    fn normalizes() {
        let vector = normalized(vec![3.0, 4.0]);
        assert!((vector[0] - 0.6).abs() < 1e-6 && (vector[1] - 0.8).abs() < 1e-6);
        assert_eq!(normalized(vec![0.0, 0.0]), vec![0.0, 0.0]);
    }

    #[test]
    fn source_names_the_server() {
        assert_eq!(HttpEmbedder::source("http://127.0.0.1:8080/v1/embeddings", "embeddinggemma-2"),
                   HttpEmbedder::source("http://localhost:8080/v1/embeddings", "embeddinggemma-2"));
        assert_ne!(HttpEmbedder::source("http://127.0.0.1:8080/v1/embeddings", "embeddinggemma-2"),
                   HttpEmbedder::source("http://127.0.0.1:8081/v1/embeddings", "embeddinggemma-2"));
    }
}

#[cfg(test)]
#[path = "../tests/unit/http_embed.rs"]
mod contract_tests;
