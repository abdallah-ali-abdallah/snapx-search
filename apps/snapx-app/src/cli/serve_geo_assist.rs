//! Optional, latest-only model assistance for already grounded place candidates.
//!
//! This worker never opens the index or changes deterministic results. Only the
//! location query and candidate labels go to models; a failure is silent.
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{json, Value};
use snapx::decision::{self, Config};
use snapx::embed::Embedder;
use snapx::launcher_runtime::decision_settings::{DecisionSettings, Protocol};
use snapx::launcher_runtime::embedding_settings::{Embedding, Source};
use snapx::model::prompts;

const MAX_CANDIDATES: usize = 5;
const MAX_TEXT_BYTES: usize = 256;
const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
const MAX_STATUS_BYTES: u64 = 64 * 1024;

struct Job {
    id: Value,
    query: String,
    place_query: String,
    labels: Vec<String>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Queue {
    next: Option<Job>,
    active: Option<Arc<AtomicBool>>,
    stopped: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

/// Own one instance per service connection. `invalidate` must be called as soon
/// as a different query or a scope/configuration change is observed.
pub(super) struct Executor {
    queue: Shared,
}

impl Executor {
    pub(super) fn new() -> Self {
        let queue: Shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let worker = queue.clone();
        std::thread::spawn(move || work(worker));
        Self { queue }
    }

    /// `labels` are the first candidates in the deterministic response, in its
    /// original order. Only indices into that response are ever returned.
    pub(super) fn submit(&self, id: Value, query: String, place_query: String, mut labels: Vec<String>) {
        let (lock, cv) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        cancel_jobs(&mut state);
        labels.truncate(MAX_CANDIDATES);
        let valid_id = id.is_number() || id.as_str().is_some_and(|s| s.len() <= 128 && !s.chars().any(char::is_control));
        if state.stopped || !valid_id || labels.len() < 2 || !valid_text(&place_query)
            || labels.iter().any(|label| !valid_text(label)) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        state.next = Some(Job { id, query, place_query, labels, cancel });
        cv.notify_one();
    }

    pub(super) fn invalidate(&self) {
        let mut state = self.queue.0.lock().unwrap_or_else(|e| e.into_inner());
        cancel_jobs(&mut state);
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        cancel_jobs(&mut state);
        state.stopped = true;
        cv.notify_one();
    }
}

fn cancel_jobs(state: &mut Queue) {
    if let Some(cancel) = state.active.take() { cancel.store(true, Ordering::Release); }
    if let Some(job) = state.next.take() { job.cancel.store(true, Ordering::Release); }
}

fn work(queue: Shared) {
    loop {
        let job = {
            let (lock, cv) = &*queue;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            while state.next.is_none() && !state.stopped {
                state = cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if state.stopped { return; }
            let job = state.next.take().expect("queued geo job");
            state.active = Some(job.cancel.clone());
            job
        };
        let result = assist(&job);
        // Emission and invalidation are serialized: a superseding query cannot
        // race between the last stale check and publication.
        let mut state = queue.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &job.cancel)) {
            state.active = None;
            if !state.stopped && !job.cancel.load(Ordering::Acquire) {
                if let Some(event) = result { super::emit(event); }
            }
        }
    }
}

/// Fail closed for paths, obvious filenames/metadata and coordinate-like input.
/// Labels themselves must also come from the deterministic place response.
fn valid_text(text: &str) -> bool {
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES || !text.chars().any(char::is_alphabetic)
        || text.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | '~' | '_' | '@' | '=' | '°' | 'º' | '˚' | '′' | '″' | '٫')) {
        return false;
    }
    let lower = text.to_lowercase();
    if lower.split(|c: char| !c.is_alphanumeric()).any(|word| {
        matches!(word, "gps" | "latitude" | "longitude" | "lat" | "lon" | "resolution" | "dimensions" | "exif")
    }) { return false; }
    let chars: Vec<char> = text.chars().collect();
    // A dot followed by a letter/digit is a filename extension or a decimal.
    // Word-final abbreviations such as "St. Louis" remain usable.
    if chars.windows(2).any(|pair| pair[0] == '.' && pair[1].is_alphanumeric()) { return false; }
    // Two numeric fields separated only by coordinate separators/hemispheres.
    let mut previous_end = None;
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_numeric() { i += 1; continue; }
        let start = i;
        while i < chars.len() && chars[i].is_numeric() { i += 1; }
        if let Some(end) = previous_end {
            if chars[end..start].iter().all(|c| c.is_whitespace() || ",;:+-NnSsEeWw".contains(*c)) {
                return false;
            }
        }
        previous_end = Some(i);
    }
    true
}

fn allowed_endpoint(endpoint: &str, remote_allowed: bool) -> Option<url::Url> {
    let mut url = url::Url::parse(endpoint).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() { return None; }
    let loopback = match url.host()? {
        url::Host::Domain(host) => host == "localhost",
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    };
    if !remote_allowed && !loopback { return None; }
    // Match the model transports: do not resolve the name through DNS or a
    // modified hosts file after classifying it as loopback.
    if url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1")).ok()?;
    }
    Some(url)
}

fn settings() -> Option<Value> {
    let file = match std::fs::File::open(snapx::paths::settings_file()) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(json!({})),
        Err(_) => return None,
    };
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES { return None; }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

fn enabled(value: &Value) -> bool {
    match value.get("location_model_assist") {
        None => true,
        Some(Value::Bool(value)) => *value,
        _ => false,
    }
}

fn unchanged(job: &Job, snapshot: &Value) -> bool {
    !job.cancel.load(Ordering::Acquire) && settings().as_ref() == Some(snapshot) && enabled(snapshot)
}

/// Strip the model endpoint while preserving any deployment prefix.
fn status_url(endpoint: &url::Url, suffix: &str) -> url::Url {
    let path = endpoint.path().trim_end_matches('/');
    let base = ["/v1/chat/completions", "/v1/embeddings", "/v1/systemone", "/v1/decisions", "/v1/models", "/v1"]
        .iter().find_map(|tail| path.strip_suffix(tail)).unwrap_or(path);
    let mut url = endpoint.clone();
    url.set_path(&format!("{base}/{suffix}"));
    url
}

fn get_json(agent: &ureq::Agent, url: &url::Url) -> Option<Value> {
    let response = agent.get(url.as_str()).call().ok()?;
    let mut bytes = Vec::new();
    response.into_reader().take(MAX_STATUS_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_STATUS_BYTES { return None; }
    serde_json::from_slice(&bytes).ok()
}

fn listed_model(record: &Value, model: &str) -> bool {
    record["id"].as_str() == Some(model)
        || [ &record["aliases"], &record["meta"]["llamaswap"]["aliases"] ].iter().any(|list| {
            list.as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(model)))
        })
}

fn ready_swap_alias(running: &[Value], list: &Value, model: &str) -> bool {
    let Some(records) = list["data"].as_array() else { return false };
    records.iter().any(|record| {
        let canonical = if record["id"].as_str() == Some(model) {
            record["meta"]["llamaswap"]["modelID"].as_str().unwrap_or(model)
        } else if listed_model(record, model) {
            record["id"].as_str().unwrap_or("")
        } else {
            return false;
        };
        running.iter().any(|entry| entry["model"].as_str() == Some(canonical) && entry["state"] == "ready")
    })
}

/// A status request must never cause a model load. Prefer llama-swap's exact
/// running-state list; support explicit loaded status and standalone llama.cpp.
fn model_ready(endpoint: &url::Url, model: &str, cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::Acquire) { return false; }
    let agent = ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout(Duration::from_millis(700)).build();
    if let Some(status) = get_json(&agent, &status_url(endpoint, "running")) {
        if let Some(running) = status["running"].as_array() {
            if running.iter().any(|entry| entry["model"].as_str() == Some(model) && entry["state"] == "ready") {
                return true;
            }
            if !running.iter().any(|entry| entry["state"] == "ready") || cancel.load(Ordering::Acquire) { return false; }
            return get_json(&agent, &status_url(endpoint, "v1/models"))
                .is_some_and(|list| ready_swap_alias(running, &list, model));
        }
        return false;
    }
    if cancel.load(Ordering::Acquire) { return false; }
    let Some(list) = get_json(&agent, &status_url(endpoint, "v1/models")) else { return false };
    let Some(record) = list["data"].as_array().and_then(|models| models.iter().find(|record| listed_model(record, model))) else { return false };
    if let Some(status) = record["status"]["value"].as_str() { return status == "loaded"; }
    if record["owned_by"] != "llamacpp" || cancel.load(Ordering::Acquire) { return false; }
    get_json(&agent, &status_url(endpoint, "health")).is_some_and(|health| health["status"] == "ok")
}

fn embedding_config(snapshot: &Value, remote_allowed: bool) -> Option<url::Url> {
    let configured = Embedding::for_engine(snapshot);
    // The factory creates a new isolated native process: never cold-start it
    // just for a location suggestion, even if model files exist locally.
    if configured.source != Source::Server { return None; }
    let actual = super::super::api()?; // factory's process-wide effective choice
    let endpoint = allowed_endpoint(&actual.url, remote_allowed)?;
    let saved_endpoint = allowed_endpoint(&configured.endpoint, remote_allowed)?;
    if endpoint != saved_endpoint || actual.model != configured.model { return None; }
    Some(endpoint)
}

fn decision_config(snapshot: &Value, remote_allowed: bool) -> Option<(Config, url::Url)> {
    let saved = DecisionSettings::from_settings(snapshot).ok()?;
    if !saved.enabled || saved.api.protocol == Protocol::Auto { return None; }
    // The selector's transport uses the launch-time environment. Do not send
    // through stale credentials/protocol/endpoint after settings have changed.
    if decision::saved_settings().ok().flatten().as_ref() != Some(&saved) { return None; }
    let config = Config::from_env().ok().flatten()?;
    if !config.uses_model() { return None; }
    let endpoint = allowed_endpoint(&config.url, remote_allowed)?;
    Some((config, endpoint))
}

struct ClosingEncoder(Box<dyn Embedder>);
impl Drop for ClosingEncoder {
    fn drop(&mut self) { self.0.close(); }
}

fn rank(job: &Job, endpoint: &url::Url, model: &str) -> Option<Vec<usize>> {
    let mut encoder = ClosingEncoder(Box::new(snapx::http_embed::HttpEmbedder::with_timeout(
        endpoint.to_string(), model.to_owned(), true, Duration::from_secs(8),
    )));
    if job.cancel.load(Ordering::Acquire) { return None; }
    let mut inputs = Vec::with_capacity(job.labels.len() + 1);
    inputs.push(prompts::query(&job.place_query));
    inputs.extend(job.labels.iter().map(|label| prompts::document(None, label)));
    let vectors = encoder.0.embed_texts(&inputs).ok()?;
    if job.cancel.load(Ordering::Acquire) || vectors.len() != inputs.len() { return None; }
    let query = &vectors[0];
    let scores: Option<Vec<_>> = vectors[1..].iter().map(|candidate| cosine(query, candidate)).collect();
    let scores = scores?;
    let mut indices: Vec<usize> = (0..scores.len()).collect();
    indices.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]).then_with(|| a.cmp(b)));
    Some(indices)
}

fn cosine(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.is_empty() || a.len() != b.len() { return None; }
    let (mut dot, mut aa, mut bb) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&x, &y) in a.iter().zip(b) {
        if !x.is_finite() || !y.is_finite() { return None; }
        let (x, y) = (f64::from(x), f64::from(y));
        dot += x * y;
        aa += x * x;
        bb += y * y;
    }
    if aa == 0.0 || bb == 0.0 { return None; }
    let score = dot / (aa.sqrt() * bb.sqrt());
    score.is_finite().then_some(score)
}

fn assist(job: &Job) -> Option<Value> {
    let snapshot = settings()?;
    if !enabled(&snapshot) || job.cancel.load(Ordering::Acquire) { return None; }
    let remote_allowed = snapshot["location_allow_remote_models"].as_bool() == Some(true);
    let mut ranked = None;
    if let Some(endpoint) = embedding_config(&snapshot, remote_allowed) {
        let model = super::super::api()?.model;
        if model_ready(&endpoint, &model, &job.cancel) && unchanged(job, &snapshot) {
            ranked = rank(job, &endpoint, &model);
        }
    }
    if !unchanged(job, &snapshot) { return None; }
    let mut selected = None;
    if let Some((mut config, endpoint)) = decision_config(&snapshot, remote_allowed) {
        if model_ready(&endpoint, &config.model, &job.cancel) && unchanged(job, &snapshot) {
            // Location assistance is interactive and must not tie up the
            // latest-only worker for a long decision-model deadline.
            config.timeout_ms = config.timeout_ms.min(8_000);
            config.url = endpoint.to_string();
            selected = decision::with_cancellation(job.cancel.clone(), || decision::geo::select(&config, &job.place_query, &job.labels)).ok();
        }
    }
    if !unchanged(job, &snapshot) || (ranked.is_none() && selected.is_none()) { return None; }
    let choice = selected.as_ref().and_then(|selection| selection.index).filter(|index| *index < job.labels.len());
    let confidence = selected.as_ref().and_then(|selection| selection.confidence)
        .filter(|confidence| confidence.is_finite() && (0.0..=1.0).contains(confidence));
    Some(json!({"event":"geo_suggestion", "id":job.id, "query":job.query,
        "ranked":ranked.unwrap_or_default(), "choice":choice,
        "native_probabilities":selected.as_ref().is_some_and(|selection| selection.native_probabilities),
        "confidence":confidence}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_text_rejects_paths_filenames_and_coordinates() {
        for text in ["Springfield in Illinois", "St. Louis, Missouri", "صور في القاهرة", "42nd Street"] {
            assert!(valid_text(text), "{text}");
        }
        for text in ["/home/me/Cairo", "C:\\Photos\\Cairo", "IMG_001.jpg", "Cairo 30.04, 31.23", "القاهرة ٣٠٫٠٤ ٣١٫٢٣", "Cairo 30 31", "30° N 31° E", "latitude: 30"] {
            assert!(!valid_text(text), "{text}");
        }
    }

    #[test]
    fn remote_opt_in_is_strictly_loopback_by_default() {
        for endpoint in ["http://localhost:8080/v1", "http://127.0.0.3/v1", "http://[::1]/v1", "http://[::ffff:127.0.0.1]/v1"] {
            assert!(allowed_endpoint(endpoint, false).is_some(), "{endpoint}");
        }
        for endpoint in ["http://192.168.1.2/v1", "http://localhost.example.com/v1", "http://user@localhost/v1", "http://localhost/v1?redirect=elsewhere", "file:///tmp/model"] {
            assert!(allowed_endpoint(endpoint, false).is_none(), "{endpoint}");
        }
        assert!(allowed_endpoint("https://example.com/v1", true).is_some());
    }

    #[test]
    fn cosine_is_finite_and_preserves_order() {
        assert_eq!(cosine(&[1.0, 0.0], &[1.0, 0.0]), Some(1.0));
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), Some(0.0));
        assert!(cosine(&[0.0, 0.0], &[1.0, 0.0]).is_none());
        assert!(cosine(&[f32::NAN], &[1.0]).is_none());
        assert!(cosine(&[1.0], &[1.0, 2.0]).is_none());
    }

    #[test]
    fn embeddings_rank_grounded_places_without_the_private_query_residual() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = url::Url::parse(&format!("http://{}/v1/embeddings", listener.local_addr().unwrap())).unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut inputs = Vec::new();
            while inputs.len() < 3 && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(client) => client,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("embedding server: {error}"),
                };
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() { break; }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                let data: Vec<Value> = request["input"].as_array().unwrap().iter().map(|input| {
                    let text = input.as_str().unwrap().to_owned();
                    let mut vector = vec![0.0; snapx::vectors::DIMENSION];
                    vector[usize::from(text.contains("Illinois"))] = 1.0;
                    inputs.push(text);
                    json!({"embedding": vector})
                }).collect();
                let response = json!({"data": data}).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
            }
            inputs
        });
        let job = Job {
            id: json!(7), query: "my dog in Springfield".into(), place_query: "Springfield".into(),
            labels: vec!["Springfield, Illinois".into(), "Springfield, Massachusetts".into()],
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let ranked = rank(&job, &endpoint, "test");
        let inputs = server.join().unwrap();
        assert_eq!(ranked, Some(vec![1, 0]));
        assert_eq!(inputs.len(), 3);
        assert!(inputs.iter().all(|text| !text.contains("dog")));
    }

    #[test]
    fn invalidating_cancels_active_and_queued_work() {
        let active = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicBool::new(false));
        let mut state = Queue {
            active: Some(active.clone()),
            next: Some(Job {
                id: json!(1), query: "Cairo".into(), place_query: "Cairo".into(),
                labels: vec!["Cairo, Egypt".into(), "Cairo, Illinois".into()],
                cancel: queued.clone(),
            }),
            stopped: false,
        };
        cancel_jobs(&mut state);
        assert!(active.load(Ordering::Acquire));
        assert!(queued.load(Ordering::Acquire));
        assert!(state.active.is_none() && state.next.is_none());
    }

    #[test]
    fn swap_aliases_must_resolve_to_a_ready_model() {
        let running = vec![json!({"model":"canonical", "state":"ready"})];
        let list = json!({"data":[
            {"id":"canonical","meta":{"llamaswap":{"aliases":["search-model"]}}},
            {"id":"other-alias","meta":{"llamaswap":{"modelID":"other"}}}
        ]});
        assert!(ready_swap_alias(&running, &list, "search-model"));
        assert!(!ready_swap_alias(&running, &list, "other-alias"));
        assert!(!ready_swap_alias(&[json!({"model":"canonical", "state":"starting"})], &list, "search-model"));
    }

    #[test]
    fn status_urls_keep_deployment_prefix() {
        let url = url::Url::parse("http://127.0.0.1:8080/proxy/v1/embeddings").unwrap();
        assert_eq!(status_url(&url, "running").as_str(), "http://127.0.0.1:8080/proxy/running");
        assert_eq!(status_url(&url, "v1/models").as_str(), "http://127.0.0.1:8080/proxy/v1/models");
    }
}
