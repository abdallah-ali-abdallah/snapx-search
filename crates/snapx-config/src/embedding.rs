//! Where vectors come from, as the Embedding settings page and every child process see it: the model linked into Snapx, or one OpenAI-compatible `/v1/embeddings` server on this machine or the local network.
//!
//! Settings also select a pinned local model directory and separate indexing/search devices.
//! Child processes receive role-specific device choices; explicit `SNAPX_DEVICE` and
//! `SNAPX_MODELS` overrides retain priority.

use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:8080/v1/embeddings";
pub const DEFAULT_MODEL: &str = "embeddinggemma-2";
/// The index stores 768 numbers per vector (float16); a server must return the same.
pub const DIMENSION: usize = 768;

/// The servers people run, with the base URL each listens on. Selecting one only fills the endpoint in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub base: Option<&'static str>,
}

pub const PROVIDERS: [Provider; 6] = [
    Provider { id: "local", label: "Model in Snapx (EmbeddingGemma 2)", base: None },
    Provider { id: "llama-swap", label: "llama-swap", base: Some("http://127.0.0.1:8080") },
    Provider { id: "llama.cpp", label: "llama.cpp server", base: Some("http://127.0.0.1:8080") },
    Provider { id: "lmstudio", label: "LM Studio", base: Some("http://127.0.0.1:1234") },
    Provider { id: "ollama", label: "Ollama", base: Some("http://127.0.0.1:11434") },
    Provider { id: "custom", label: "Custom server", base: None },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Local,
    Server,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Server => "server",
        }
    }
}

/// The chosen embedding runtime. `endpoint` may be a base URL; `endpoint_url` completes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Embedding {
    pub source: Source,
    pub endpoint: String,
    pub model: String,
    /// Empty uses Snapx's standard location and existing Hugging Face fallback.
    pub model_directory: String,
    pub indexing_backend: String,
    pub search_backend: String,
}

impl Embedding {
    /// The saved choice. An untouched settings file keeps the environment's server (llama-swap by default), so
    /// existing installs behave exactly as before this page existed.
    pub fn from_settings(settings: &Value) -> Self {
        let source = match settings.get("embedding_source").and_then(Value::as_str) {
            Some("local") => Source::Local,
            _ => Source::Server,
        };
        let text = |key: &str| settings.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty()).map(str::to_string);
        let endpoint = text("embedding_endpoint")
            .or_else(|| std::env::var("SNAPX_EMBED_URL").ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty()))
            .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string());
        let model = text("embedding_model")
            .or_else(|| std::env::var("SNAPX_EMBED_MODEL").ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty()))
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());
        Self {
            source, endpoint, model,
            model_directory: text("embedding_model_directory").unwrap_or_default(),
            indexing_backend: text("embedding_indexing_backend").unwrap_or_else(|| "auto".into()),
            search_backend: text("embedding_search_backend").unwrap_or_else(|| "cpu".into()),
        }
    }

    /// Effective engine configuration. Explicit command environments can override saved settings.
    /// The desktop passes its selected settings to its children through this same environment.
    pub fn for_engine(settings: &Value) -> Self {
        let configured = ["embedding_source", "embedding_endpoint", "embedding_model"]
            .iter().any(|key| settings.get(key).and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty()));
        let mut result = Self::from_settings(settings);
        let override_value = |key| std::env::var(key).ok().map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(endpoint) = override_value("SNAPX_EMBED_URL") {
            result.source = Source::Server;
            result.endpoint = endpoint;
        } else if !configured || result.source == Source::Local {
            result.source = if cfg!(feature = "native") { Source::Local } else { Source::Server };
            result.endpoint = DEFAULT_ENDPOINT.to_string();
        } else {
            result.endpoint = result.url();
        }
        if let Some(model) = override_value("SNAPX_EMBED_MODEL") {
            result.model = model;
        }
        result
    }

    pub fn engine_settings() -> Self {
        let saved = std::fs::read(crate::paths::settings_file()).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);
        Self::for_engine(&saved)
    }

    /// What the page's widgets hold, before validation.
    pub fn from_fields(source: &str, endpoint: &str, model: &str) -> Self {
        Self {
            source: if source == "local" { Source::Local } else { Source::Server },
            endpoint: endpoint.trim().to_string(),
            model: model.trim().to_string(),
            model_directory: String::new(),
            indexing_backend: "auto".into(),
            search_backend: "cpu".into(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.model_directory.is_empty() {
            let path = crate::paths::expand(&self.model_directory);
            if !path.is_absolute() || self.model_directory.contains(['\n', '\r', '\0']) {
                return Err("Model directory must be an absolute path or start with ~/.".into());
            }
            if path.exists() && !path.is_dir() {
                return Err("Model directory must be a folder.".into());
            }
        }
        for backend in [&self.indexing_backend, &self.search_backend] {
            if !matches!(backend.as_str(), "auto" | "cpu" | "cuda" | "vulkan" | "metal") {
                return Err(format!("Unsupported embedding backend: {backend}"));
            }
        }
        match self.source {
            Source::Local => Ok(()),
            Source::Server => {
                endpoint_url(&self.endpoint)?;
                if self.model.is_empty() {
                    return Err("Set the model name the server serves (for example embeddinggemma-2).".into());
                }
                Ok(())
            }
        }
    }

    /// The endpoint as the engine wants it, completed from a base URL.
    pub fn url(&self) -> String {
        endpoint_url(&self.endpoint).unwrap_or_else(|_| self.endpoint.clone())
    }

    /// The environment a child process needs. `None` removes an inherited value.
    pub fn env(&self) -> [(&'static str, Option<String>); 2] {
        match self.source {
            Source::Local => [("SNAPX_EMBED_URL", None), ("SNAPX_EMBED_MODEL", None)],
            Source::Server => [("SNAPX_EMBED_URL", Some(self.url())), ("SNAPX_EMBED_MODEL", Some(self.model.clone()))],
        }
    }

    pub fn apply(&self, command: &mut Command) {
        for (key, value) in self.env() {
            match value {
                Some(value) => { command.env(key, value); }
                None => { command.env_remove(key); }
            }
        }
        // These role-specific values carry the launcher snapshot to children even when it
        // came from a non-default settings file. SNAPX_DEVICE remains the explicit override.
        command.env("SNAPX_INDEX_DEVICE", &self.indexing_backend);
        command.env("SNAPX_SEARCH_DEVICE", &self.search_backend);
        if std::env::var_os("SNAPX_MODELS").filter(|value| !value.is_empty()).is_none() && !self.model_directory.is_empty() {
            command.env("SNAPX_MODELS", crate::paths::expand(&self.model_directory));
        }
    }

    /// The settings written on save; the endpoint is stored complete so other clients need no rules.
    pub fn changes(&self) -> Map<String, Value> {
        let mut changes = Map::new();
        changes.insert("embedding_source".into(), json!(self.source.as_str()));
        changes.insert("embedding_endpoint".into(), json!(if self.source == Source::Server { self.url() } else { self.endpoint.clone() }));
        changes.insert("embedding_model".into(), json!(self.model));
        changes.insert("embedding_model_directory".into(), json!(self.model_directory));
        changes.insert("embedding_indexing_backend".into(), json!(self.indexing_backend));
        changes.insert("embedding_search_backend".into(), json!(self.search_backend));
        changes
    }

    /// Changes restart the relevant children; model identity is verified separately by the engine.
    pub fn signature(&self) -> String {
        serde_json::json!([self.source.as_str(), self.url(), self.model,
            self.model_directory, self.indexing_backend, self.search_backend]).to_string()
    }

    /// The preset whose base URL this endpoint starts from, for the provider dropdown.
    pub fn provider_index(&self) -> usize {
        if self.source == Source::Local {
            return 0;
        }
        let endpoint = self.url();
        PROVIDERS.iter().position(|provider| {
            provider.base.and_then(|base| endpoint_url(base).ok()).is_some_and(|base| endpoint.starts_with(&base))
        }).unwrap_or(PROVIDERS.len() - 1)
    }
}

/// The launcher-provided role setting wins over disk, but the legacy explicit override
/// wins over both. Older settings without a search choice keep the CPU default.
pub fn device_for_role(search: bool) -> String {
    let explicit = std::env::var_os("SNAPX_DEVICE").map(|value| value.to_string_lossy().into_owned());
    let key = if search { "SNAPX_SEARCH_DEVICE" } else { "SNAPX_INDEX_DEVICE" };
    let selected = std::env::var(key).ok();
    let settings = Embedding::engine_settings();
    let fallback = if search { &settings.search_backend } else { &settings.indexing_backend };
    resolve_device(explicit.as_deref(), selected.as_deref(), fallback)
}

fn resolve_device(explicit: Option<&str>, selected: Option<&str>, fallback: &str) -> String {
    explicit.or_else(|| selected.filter(|value| !value.is_empty())).unwrap_or(fallback).to_lowercase()
}

/// Search's worker inherits this; do not overwrite an explicit SNAPX_DEVICE.
pub fn select_search_device() {
    if std::env::var_os("SNAPX_DEVICE").is_none() {
        std::env::set_var("SNAPX_DEVICE", device_for_role(true));
    }
}

/// `input` as a complete `/v1/embeddings` URL: a host, a `/v1` base or the full endpoint all work. Only this computer
/// and private network addresses are accepted, as the engine does: content never goes to a public server.
pub fn endpoint_url(input: &str) -> Result<String, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("Set the embedding server's URL (for example http://127.0.0.1:11434).".into());
    }
    let mut url = crate::local_url::local_url(text).map_err(|error| {
        let public = url::Url::parse(text).ok().is_some_and(|parsed| matches!(parsed.scheme(), "http" | "https"));
        if public {
            "Use localhost or a private network address (for example http://127.0.0.1:11434); Snapx keeps content on this network.".to_string()
        } else {
            format!("Not a usable URL: {error}")
        }
    })?;
    let mut path = url.path().trim_end_matches('/').to_string();
    if !path.ends_with("/embeddings") {
        if path.ends_with("/v1") {
            path.push_str("/embeddings");
        } else {
            path.push_str("/v1/embeddings");
        }
    }
    url.set_path(&path);
    Ok(url.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    pub dimensions: usize,
    pub millis: u128,
}

/// One small request to the configured server: whether it answers, and how many numbers it returns.
pub fn probe(endpoint: &str, model: &str) -> Result<Probe, String> {
    let url = endpoint_url(endpoint)?;
    if model.trim().is_empty() {
        return Err("Set the model name the server serves.".into());
    }
    let agent = ureq::AgentBuilder::new().try_proxy_from_env(false).timeout(Duration::from_secs(30)).build();
    let started = Instant::now();
    let response = agent.post(&url)
        .send_json(json!({ "model": model.trim(), "input": ["snapx embedding test"] }))
        .map_err(|error| match error {
            ureq::Error::Status(code, _) => format!("The server answered HTTP {code}."),
            other => format!("Could not reach {url}: {other}"),
        })?;
    let reply: Value = response.into_json().map_err(|error| format!("The reply is not JSON: {error}"))?;
    let dimensions = reply["data"][0]["embedding"].as_array().map(Vec::len)
        .ok_or_else(|| "The reply has no embedding vector; is this an embeddings server?".to_string())?;
    if dimensions != DIMENSION {
        return Err(format!("{dimensions} dimensions; the index holds {DIMENSION}. Use a 768-dimension model (EmbeddingGemma)."));
    }
    Ok(Probe { dimensions, millis: started.elapsed().as_millis() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_accept_hosts_bases_and_full_urls() {
        assert_eq!(endpoint_url("http://127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080/v1/embeddings");
        assert_eq!(endpoint_url("http://127.0.0.1:8080/").unwrap(), "http://127.0.0.1:8080/v1/embeddings");
        assert_eq!(endpoint_url(" http://localhost:11434/v1 ").unwrap(), "http://127.0.0.1:11434/v1/embeddings");
        assert_eq!(endpoint_url("http://192.168.1.3:1234/v1/embeddings").unwrap(), "http://192.168.1.3:1234/v1/embeddings");
        assert_eq!(endpoint_url("http://127.0.0.1:8080/custom").unwrap(), "http://127.0.0.1:8080/custom/v1/embeddings");
    }

    #[test]
    fn public_and_malformed_endpoints_are_refused() {
        for input in ["", "http://example.com", "http://8.8.8.8/v1", "ftp://127.0.0.1", "127.0.0.1:8080", "http://user@127.0.0.1"] {
            assert!(endpoint_url(input).is_err(), "{input}");
        }
    }

    #[test]
    fn settings_default_to_the_running_llama_swap_and_can_switch_local() {
        let settings = json!({});
        let config = Embedding::from_settings(&settings);
        assert_eq!(config.source, Source::Server);
        assert_eq!(config.url(), DEFAULT_ENDPOINT);
        assert_eq!(config.model, DEFAULT_MODEL);
        assert_eq!(config.env()[0].1.as_deref(), Some(DEFAULT_ENDPOINT));

        let local = Embedding::from_settings(&json!({"embedding_source": "local"}));
        assert_eq!(local.source, Source::Local);
        assert_eq!(local.env(), [("SNAPX_EMBED_URL", None), ("SNAPX_EMBED_MODEL", None)]);
        assert!(local.validate().is_ok());
    }

    #[test]
    fn server_choices_need_a_private_url_and_a_model() {
        let ok = Embedding::from_fields("server", "http://127.0.0.1:1234", "nomic-embed-text");
        assert!(ok.validate().is_ok());
        assert_eq!(ok.url(), "http://127.0.0.1:1234/v1/embeddings");
        assert_eq!(ok.changes()["embedding_endpoint"], "http://127.0.0.1:1234/v1/embeddings");
        assert!(Embedding::from_fields("server", "http://example.com", "m").validate().is_err());
        assert!(Embedding::from_fields("server", "http://127.0.0.1:1234", " ").validate().is_err());
    }

    #[test]
    fn provider_matching_recognizes_known_ports() {
        let ollama = Embedding::from_settings(&json!({"embedding_endpoint": "http://127.0.0.1:11434/v1/embeddings"}));
        assert_eq!(PROVIDERS[ollama.provider_index()].id, "ollama");
        let custom = Embedding::from_settings(&json!({"embedding_endpoint": "http://192.168.1.3:9000"}));
        assert_eq!(PROVIDERS[custom.provider_index()].id, "custom");
        assert_eq!(Embedding::from_settings(&json!({"embedding_source": "local"})).provider_index(), 0);
    }

    #[test]
    fn signature_changes_with_the_source_model_or_endpoint() {
        let base = Embedding::from_fields("server", "http://127.0.0.1:8080", "embeddinggemma-2");
        assert_eq!(base.signature(), Embedding::from_fields("server", "http://127.0.0.1:8080/v1/embeddings", "embeddinggemma-2").signature());
        assert_ne!(base.signature(), Embedding::from_fields("local", "http://127.0.0.1:8080", "embeddinggemma-2").signature());
        assert_ne!(base.signature(), Embedding::from_fields("server", "http://127.0.0.1:1234", "embeddinggemma-2").signature());
        assert_ne!(base.signature(), Embedding::from_fields("server", "http://127.0.0.1:8080", "other").signature());
    }

    #[test]
    fn child_environment_and_saved_fields_preserve_the_selected_runtime() {
        let server = Embedding::from_fields("server", " http://127.0.0.1:1234/v1 ", " fixture ");
        let mut command = Command::new("unused-fixture");
        server.apply(&mut command);
        let env: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_EMBED_URL")], Some(std::ffi::OsStr::new("http://127.0.0.1:1234/v1/embeddings")));
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_EMBED_MODEL")], Some(std::ffi::OsStr::new("fixture")));
        let local = Embedding::from_fields("local", "retained endpoint", "retained model");
        local.apply(&mut command);
        let env: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_EMBED_URL")], None);
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_EMBED_MODEL")], None);
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_INDEX_DEVICE")], Some(std::ffi::OsStr::new("auto")));
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_SEARCH_DEVICE")], Some(std::ffi::OsStr::new("cpu")));
        assert_eq!(local.changes()["embedding_endpoint"], "retained endpoint");
        assert_eq!(local.changes()["embedding_source"], "local");
        assert_eq!(local.url(), "retained endpoint");
    }

    #[test]
    fn local_choices_round_trip_and_change_child_signatures() {
        let defaults = Embedding::from_settings(&json!({"embedding_source": "local"}));
        assert_eq!(defaults.model_directory, "");
        assert_eq!(defaults.indexing_backend, "auto");
        assert_eq!(defaults.search_backend, "cpu");
        let chosen = Embedding::from_settings(&json!({
            "embedding_source": "local", "embedding_model_directory": "/models/snapx",
            "embedding_indexing_backend": "vulkan", "embedding_search_backend": "cuda"
        }));
        assert!(chosen.validate().is_ok());
        assert_eq!(chosen.changes()["embedding_model_directory"], "/models/snapx");
        assert_eq!(chosen.changes()["embedding_indexing_backend"], "vulkan");
        assert_eq!(chosen.changes()["embedding_search_backend"], "cuda");
        assert_ne!(defaults.signature(), chosen.signature());
        for field in ["embedding_model_directory", "embedding_indexing_backend", "embedding_search_backend"] {
            let value = if field == "embedding_model_directory" { "/models/other" } else { "vulkan" };
            let mut changed = json!({"embedding_source": "local"});
            changed[field] = json!(value);
            assert_ne!(defaults.signature(), Embedding::from_settings(&changed).signature(), "{field}");
        }
        let mut command = Command::new("fixture");
        chosen.apply(&mut command);
        let env: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_INDEX_DEVICE")], Some(std::ffi::OsStr::new("vulkan")));
        assert_eq!(env[std::ffi::OsStr::new("SNAPX_SEARCH_DEVICE")], Some(std::ffi::OsStr::new("cuda")));
        if std::env::var_os("SNAPX_MODELS").filter(|value| !value.is_empty()).is_none() {
            assert_eq!(env[std::ffi::OsStr::new("SNAPX_MODELS")], Some(std::ffi::OsStr::new("/models/snapx")));
        } else {
            assert!(!env.contains_key(std::ffi::OsStr::new("SNAPX_MODELS")));
        }
        let mut invalid = chosen.clone();
        invalid.model_directory = "relative".into();
        assert!(invalid.validate().is_err());
        invalid.model_directory = "/models".into();
        invalid.indexing_backend = "hip".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn role_values_preserve_explicit_device_override() {
        assert_eq!(resolve_device(None, None, "auto"), "auto");
        assert_eq!(resolve_device(None, None, "cpu"), "cpu");
        assert_eq!(resolve_device(None, Some("vulkan"), "cpu"), "vulkan");
        assert_eq!(resolve_device(Some("CUDA"), Some("vulkan"), "cpu"), "cuda");
        assert_eq!(resolve_device(Some(""), Some("cpu"), "auto"), "");
    }

    fn probe_fixture(status: &str, body: String) -> Result<Probe, String> {
        use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_string();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new(); reader.read_line(&mut first).unwrap();
            assert_eq!(first, "POST /v1/embeddings HTTP/1.1\r\n");
            let mut length = 0;
            loop {
                let mut line = String::new(); reader.read_line(&mut line).unwrap();
                if line == "\r\n" { break; }
                if let Some((key, value)) = line.split_once(':') {
                    if key.eq_ignore_ascii_case("content-length") { length = value.trim().parse::<usize>().unwrap(); }
                }
            }
            let mut bytes = vec![0; length]; reader.read_exact(&mut bytes).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["model"], "fixture");
            assert_eq!(request["input"], json!(["snapx embedding test"]));
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let result = probe(&endpoint, " fixture ");
        worker.join().unwrap();
        result
    }

    #[test]
    fn embedding_probe_validates_server_replies_and_explains_failures() {
        let reply = json!({"data":[{"embedding":vec![0.0; DIMENSION]}]}).to_string();
        assert_eq!(probe_fixture("200 OK", reply).unwrap().dimensions, DIMENSION);
        for (status, body, message) in [
            ("500 Internal Server Error", "{}", "HTTP 500"),
            ("200 OK", "not json", "not JSON"),
            ("200 OK", "{}", "no embedding vector"),
            ("200 OK", r#"{"data":[{"embedding":[0,1]}]}"#, "2 dimensions"),
        ] {
            assert!(probe_fixture(status, body.into()).unwrap_err().contains(message));
        }
        assert!(probe("http://127.0.0.1:1", " ").unwrap_err().contains("model name"));
        assert!(probe("not a URL", "fixture").is_err());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        assert!(probe(&endpoint, "fixture").unwrap_err().contains("Could not reach"));
    }
}
