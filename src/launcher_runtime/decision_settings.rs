//! Typed, non-secret decision settings shared by the desktop and search host.
//! Missing settings mean Off, including when model environment values exist.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{path::{Path, PathBuf}, process::Command};

pub const SCHEMA_VERSION: u32 = 1;
pub const ENV_KEYS: &[&str] = &[
    "SNAPX_DECISION_ENABLED",
    "SNAPX_DECISION_SETTINGS",
    "SNAPX_DECISION_URL",
    "SNAPX_DECISION_MODEL",
    "SNAPX_DECISION_STRATEGY",
    "SNAPX_DECISION_THRESHOLD",
    "SNAPX_DECISION_TIMEOUT_MS",
    "SNAPX_DECISION_PROTOCOL",
    "SNAPX_DECISION_AUTH_ENV",
    "SNAPX_DECISION_AUTH_FILE",
    "SNAPX_DECISION_SOURCE",
    "SNAPX_DECISION_ALLOW_REMOTE_HTTPS",
    "SNAPX_DECISION_ALLOW_CHAT_FALLBACK",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchProfile {
    #[default]
    Balanced,
    #[serde(alias = "first-hit")]
    FirstHit,
}
impl SearchProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::FirstHit => "first_hit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Api,
    Managed,
}
impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Managed => "managed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Auto,
    #[serde(rename = "systemone_typed", alias = "system_one_typed")]
    SystemOneTyped,
    #[serde(rename = "openai_decisions", alias = "open_ai_decisions")]
    OpenAIDecisions,
    ChatStructuredFallback,
}
impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::SystemOneTyped => "systemone_typed",
            Self::OpenAIDecisions => "openai_decisions",
            Self::ChatStructuredFallback => "chat_structured_fallback",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialRef {
    Env { variable: String },
    KeyFile { path: PathBuf },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub base: Option<&'static str>,
}
pub const PROVIDERS: [Provider; 5] = [
    Provider {
        id: "llama-swap",
        label: "llama-swap",
        base: Some("http://127.0.0.1:8080"),
    },
    Provider {
        id: "llama.cpp",
        label: "llama.cpp server",
        base: Some("http://127.0.0.1:8080"),
    },
    Provider {
        id: "lmstudio",
        label: "LM Studio",
        base: Some("http://127.0.0.1:1234"),
    },
    Provider {
        id: "ollama",
        label: "Ollama",
        base: Some("http://127.0.0.1:11434"),
    },
    Provider {
        id: "custom",
        label: "Custom / OpenAI-compatible",
        base: None,
    },
];

/// Metadata-only discovery. Finding an executable does not establish protocol support.
pub fn discover_executable() -> Option<PathBuf> {
    if let Some(executable) = bundled_runtime_executable() {
        return Some(executable);
    }
    let mut candidates = vec![
        crate::paths::support().join("Decision/runtime/bin/llama-server"),
        crate::paths::home().join("apps/halo-box/current/bin/llama-server"),
        crate::paths::home().join("apps/llama.cpp/build/bin/llama-server"),
    ];
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|p| p.join("llama-server")));
    }
    find_executable(&candidates)
}

/// Resolve the bundled runtime from the running app, including after a move.
pub fn bundled_runtime_executable() -> Option<PathBuf> {
    find_bundled_executable(&std::env::current_exe().ok()?)
}

fn find_bundled_executable(executable: &Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    let contents = directory.parent()?;
    if directory.file_name()? == "MacOS" && contents.file_name()? == "Contents"
        && contents.parent()?.extension().is_some_and(|extension| extension == "app")
    {
        return find_executable(&[contents.join("Helpers/DecisionRuntime/bin/llama-server")]);
    }
    // Linux user installs use bin/ + lib/; distro packages keep the launcher
    // and its private runtime together under lib/snapx/. Neither needs PATH.
    find_executable(&[
        directory.join("DecisionRuntime/bin/llama-server"),
        directory.join("../lib/DecisionRuntime/bin/llama-server"),
    ])
}

fn find_executable(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find_map(|candidate| {
        let metadata = candidate.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        candidate.canonicalize().ok()
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Api {
    pub provider: String,
    pub base_url: String,
    pub protocol: Protocol,
    pub model: String,
    pub credential_ref: Option<CredentialRef>,
    pub allow_remote_https: bool,
    pub allow_chat_fallback: bool,
}
impl Default for Api {
    fn default() -> Self {
        Self {
            provider: "llama-swap".into(),
            base_url: "http://127.0.0.1:8080".into(),
            protocol: Protocol::Auto,
            model: "d3-lite-q8".into(),
            credential_ref: None,
            allow_remote_https: false,
            allow_chat_fallback: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Managed {
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub executable: Option<PathBuf>,
    pub model_file: Option<PathBuf>,
    pub projector_file: Option<PathBuf>,
    pub device: Option<String>,
    pub gpu_layers: i32,
    pub context_size: u32,
    pub threads: Option<u32>,
}
impl Default for Managed {
    fn default() -> Self {
        Self {
            runtime_id: None,
            model_id: None,
            executable: None,
            model_file: None,
            projector_file: None,
            device: None,
            gpu_layers: -1,
            context_size: 4096,
            threads: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub routing_threshold: f64,
    pub promotion_threshold: Option<f64>,
    pub abstention_threshold: Option<f64>,
    pub deadline_ms: u64,
    pub idle_unload_seconds: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            routing_threshold: 0.7,
            promotion_threshold: None,
            abstention_threshold: None,
            deadline_ms: 250,
            idle_unload_seconds: 300,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DecisionSettings {
    pub schema_version: u32,
    pub search_profile: SearchProfile,
    pub enabled: bool,
    pub source: Source,
    pub profile: String,
    pub api: Api,
    pub managed: Managed,
    pub policy: Policy,
}
impl Default for DecisionSettings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            search_profile: SearchProfile::Balanced,
            enabled: false,
            source: Source::Api,
            profile: "compact_router".into(),
            api: Api::default(),
            managed: Managed::default(),
            policy: Policy::default(),
        }
    }
}

/// Discover only projectors belonging to this model. Precision is independent
/// of the model weights: BF16 is preferred over Q8, with deterministic fallback.
fn projector_candidates(model: super::model_catalog::DecisionModelId, folder: &Path) -> Vec<PathBuf> {
    let expected = model.package().artifacts[1].destination_name;
    let prefix = expected.strip_suffix("Q8_0.gguf").unwrap_or(expected);
    let mut candidates: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(prefix) && name.ends_with(".gguf")))
        .filter(|path| super::decision_runtime::inspect_gguf(path).is_ok_and(|info| info.is_projector))
        .collect();
    candidates.sort_by_key(|path| {
        let name = path.file_name().unwrap().to_string_lossy().to_ascii_uppercase();
        let precision = if name.contains("F32") { 320 } else if name.contains("BF16") { 161 }
            else if name.contains("F16") { 160 } else {
                [8, 6, 5, 4, 3, 2, 1].into_iter().find(|bits| name.contains(&format!("Q{bits}"))).unwrap_or(0) * 10
            };
        (std::cmp::Reverse(precision), path.clone())
    });
    candidates
}

fn try_projectors<T>(mut config: super::decision_runtime::ManagedConfig, candidates: Vec<PathBuf>,
    cancel: &std::sync::atomic::AtomicBool,
    mut attempt: impl FnMut(&super::decision_runtime::ManagedConfig) -> Result<T, String>) -> Result<T, String>
{
    use std::sync::atomic::Ordering;
    let candidates = if candidates.is_empty() { vec![config.projector.clone()] }
        else { candidates.into_iter().map(Some).collect() };
    let mut last_error = String::new();
    for projector in candidates {
        if cancel.load(Ordering::Acquire) { return Err("Cancelled.".into()); }
        config.projector = projector;
        match attempt(&config) {
            Ok(ready) => return Ok(ready),
            Err(error) => last_error = error,
        }
    }
    if cancel.load(Ordering::Acquire) { return Err("Cancelled.".into()); }
    Err(last_error)
}

impl DecisionSettings {
    fn managed_executable(&self) -> Option<PathBuf> {
        if self.managed_model().is_some() {
            bundled_runtime_executable()
        } else {
            self.managed.executable.clone().or_else(bundled_runtime_executable)
        }
    }

    /// Catalog identity, rather than editable paths, owns all built-in assets.
    pub fn managed_model(&self) -> Option<super::model_catalog::DecisionModelId> {
        use super::model_catalog::DecisionModelId;
        if self.source != Source::Managed { return None; }
        DecisionModelId::ALL.into_iter().find(|model| {
            self.managed.model_id.as_deref() == Some(model.alias())
                || (self.managed.model_id.is_none() && self.api.model == model.alias()
                    && self.managed.model_file.as_ref().is_none_or(|path| {
                        path == &Self::model_folder(*model).join(model.package().artifacts[0].destination_name)
                    }))
        })
    }

    pub fn model_folder(model: super::model_catalog::DecisionModelId) -> PathBuf {
        crate::paths::support().join("Decision/models").join(model.alias())
    }

    pub fn select_managed_model(&mut self, model: super::model_catalog::DecisionModelId) {
        let package = model.package();
        let folder = Self::model_folder(model);
        self.source = Source::Managed;
        self.api.model = model.alias().into();
        self.api.protocol = Protocol::SystemOneTyped;
        self.api.allow_chat_fallback = false;
        self.api.credential_ref = None;
        self.managed.model_id = Some(model.alias().into());
        // Resolve the runtime relative to the running application, even after
        // an update or move. Never retain an old app bundle's absolute path.
        self.managed.executable = None;
        self.managed.model_file = Some(folder.join(package.artifacts[0].destination_name));
        self.managed.projector_file = projector_candidates(model, &folder).into_iter().next()
            .or_else(|| package.artifacts.get(1).map(|artifact| folder.join(artifact.destination_name)));
        if model == super::model_catalog::DecisionModelId::D1Omni2BQ8 {
            self.managed.context_size = self.managed.context_size.max(8192);
        }
    }

    /// Call on a worker after the user enables/selects a built-in model. The
    /// shared coordinator verifies installed files and resumes missing assets.
    pub fn prepare_runtime(&self, cancel: &std::sync::atomic::AtomicBool) -> Result<super::decision_runtime::ManagedConfig, String> {
        use super::provisioning::{Coordinator, Event, StartError};
        use std::{sync::atomic::Ordering, sync::mpsc::RecvTimeoutError, time::Duration};
        self.validate()?;
        if !self.enabled { return Err("Decision assistance is off.".into()); }
        if cancel.load(Ordering::Acquire) { return Err("Cancelled.".into()); }
        if let Some(model) = self.managed_model() {
            if self.managed_executable().is_none() {
                return Err("The built-in search engine is missing. Reinstall Snapx to restore it.".into());
            }
            let coordinator = Coordinator::global();
            let folder = Self::model_folder(model);
            let job = match coordinator.start(&Self::model_package(model), folder.clone()) {
                Ok(job) => job,
                Err(StartError::AlreadyRunning(_)) => coordinator.subscribe(model.alias(), &folder)
                    .ok_or("Model setup stopped. Try again.")?,
                Err(error) => return Err(error.to_string()),
            };
            loop {
                if cancel.load(Ordering::Acquire) { return Err("Cancelled.".into()); }
                match job.events.recv_timeout(Duration::from_millis(100)) {
                    Ok(Event::Finished) => break,
                    Ok(Event::Failed(error)) => return Err(format!("Model setup failed: {error}")),
                    Ok(Event::Cancelled) => return Err("Model setup was cancelled. Try again.".into()),
                    Err(RecvTimeoutError::Disconnected) => return Err("Model setup stopped. Try again.".into()),
                    Err(RecvTimeoutError::Timeout) | Ok(_) => (),
                }
            }
        }
        if cancel.load(Ordering::Acquire) { return Err("Cancelled.".into()); }
        self.runtime_config()
    }

    /// An installed compatible projector can use any precision. Download the
    /// reviewed default only when no usable variant exists in the model folder.
    pub fn model_package(model: super::model_catalog::DecisionModelId) -> super::model_catalog::Package {
        let mut package = model.package().clone();
        if !projector_candidates(model, &Self::model_folder(model)).is_empty() {
            package.artifacts.truncate(1);
        }
        package
    }

    /// Prepare, load and probe automatically. If the highest precision projector
    /// cannot load or pass readiness, retry the next compatible local variant.
    pub fn start_runtime(&self, manager: &super::decision_runtime::ManagedDecision,
        cancel: &std::sync::atomic::AtomicBool)
        -> Result<(super::decision_runtime::RuntimeSnapshot, super::decision_runtime::ReadyRuntime), String>
    {
        let config = self.prepare_runtime(cancel)?;
        let candidates = self.managed_model().map(|model| projector_candidates(model, &Self::model_folder(model))).unwrap_or_default();
        try_projectors(config, candidates, cancel, |config| {
            let configured = manager.configure_cancellable(Some(config.clone()), cancel).map_err(|error| error.to_string())?;
            let ready = manager.ensure_ready_for_cancellable(configured.generation, cancel).map_err(|error| error.to_string())?;
            let mut transport = self.transport(Some(&ready.endpoint), Some(&ready.model))?;
            transport.timeout_ms = transport.timeout_ms.max(10_000);
            let probe = crate::decision::backend::probe(&transport, cancel).map_err(|error| error.to_string())?;
            if !probe.ready { return Err("The built-in model could not finish its readiness check. Try setup again.".into()); }
            Ok((configured, ready))
        })
    }

    /// No environment fallback: the desktop's saved Off choice is authoritative.
    pub fn from_settings(settings: &Value) -> Result<Self, String> {
        let mut decision = settings
            .get("decision")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let object = decision
            .as_object_mut()
            .ok_or("Decision settings must be an object.")?;
        if let Some(profile) = settings.get("search_profile") {
            object.insert("search_profile".into(), profile.clone());
        }
        let mut result: Self = serde_json::from_value(decision)
            .map_err(|_| "Decision settings contain invalid field types or choices.".to_string())?;
        // Migrate legacy catalog selections before checking readiness. A stale
        // projector/runtime path must not prevent opening or saving settings.
        if let Some(model) = result.managed_model() { result.select_managed_model(model); }
        result.validate()?;
        Ok(result)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("Unsupported Decision settings version.".into());
        }
        if self.profile != "compact_router" {
            return Err("Unsupported Decision profile.".into());
        }
        if !self.enabled {
            return Ok(());
        }
        if !(50..=180_000).contains(&self.policy.deadline_ms) {
            return Err("Decision deadline must be between 50 and 180000 ms.".into());
        }
        if self.policy.idle_unload_seconds > 86_400 {
            return Err("Idle unload must be at most 86400 seconds.".into());
        }
        for value in [
            Some(self.policy.routing_threshold),
            self.policy.promotion_threshold,
            self.policy.abstention_threshold,
        ]
        .into_iter()
        .flatten()
        {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err("Decision thresholds must be between 0 and 1.".into());
            }
        }
        if self.api.model.trim().is_empty()
            || self.api.model.len() > 256
            || self.api.model.chars().any(char::is_control)
        {
            return Err("Set a model name (at most 256 characters).".into());
        }
        if self.api.protocol == Protocol::ChatStructuredFallback && !self.api.allow_chat_fallback {
            return Err("Structured chat requires the explicit fallback option.".into());
        }
        match self.source {
            Source::Api => {
                validate_endpoint(&self.api.base_url, self.api.allow_remote_https)?;
                validate_credential(self.api.credential_ref.as_ref())?;
            }
            Source::Managed => {
                if self.api.model.len() > 128
                    || !self
                        .api
                        .model
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                {
                    return Err("The managed model alias can contain letters, numbers, -, _ and . only (128 characters maximum).".into());
                }
                if self.managed.model_id.is_some() && self.managed_model().is_none() {
                    return Err("Select a supported built-in model.".into());
                }
                // Installation state is handled asynchronously, not by Save.
                if self.managed_model().is_none() {
                    let executable = self.managed_executable();
                    for (value, label) in [
                        (&executable, "llama.cpp executable"),
                        (&self.managed.model_file, "GGUF model"),
                    ] {
                        let path = value
                            .as_ref()
                            .ok_or_else(|| format!("Choose the {label} file."))?;
                        if !path.is_absolute() || !path.is_file() {
                            return Err(format!("Choose an existing absolute {label} file path."));
                        }
                    }
                    if let Some(path) = &self.managed.projector_file {
                        if !path.is_absolute() || !path.is_file() {
                            return Err("Choose an existing absolute projector file path.".into());
                        }
                    }
                }
                if !(512..=131_072).contains(&self.managed.context_size) {
                    return Err("Context size must be between 512 and 131072.".into());
                }
                if !(-1..=10_000).contains(&self.managed.gpu_layers) {
                    return Err("GPU layers must be -1 (all), 0 (CPU), or a positive count.".into());
                }
                if self.managed.threads.is_some_and(|n| n == 0 || n > 1024) {
                    return Err("Threads must be between 1 and 1024, or automatic.".into());
                }
                if self
                    .managed
                    .device
                    .as_ref()
                    .is_some_and(|s| s.len() > 256 || s.chars().any(char::is_control))
                {
                    return Err("Invalid GPU device name.".into());
                }
            }
        }
        Ok(())
    }

    /// Recursive merge this map under the settings-store lock to retain future nested fields.
    pub fn changes(&self) -> Map<String, Value> {
        let mut value = serde_json::to_value(self).expect("finite validated decision settings");
        value.as_object_mut().unwrap().remove("search_profile");
        json!({"search_profile": self.search_profile, "decision": value})
            .as_object()
            .unwrap()
            .clone()
    }

    pub fn signature(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "invalid-decision-settings".into())
    }

    pub fn env(&self) -> Vec<(&'static str, Option<String>)> {
        let mut env: Vec<_> = ENV_KEYS.iter().map(|key| (*key, None)).collect();
        env.push((
            "SNAPX_SEARCH_PROFILE",
            Some(self.search_profile.as_str().into()),
        ));
        let mut set = |key, value: String| {
            if let Some(slot) = env.iter_mut().find(|(name, _)| *name == key) {
                slot.1 = Some(value);
            }
        };
        set(
            "SNAPX_DECISION_ENABLED",
            if self.enabled { "1" } else { "0" }.into(),
        );
        set("SNAPX_DECISION_SETTINGS", self.signature());
        if self.enabled {
            set("SNAPX_DECISION_SOURCE", self.source.as_str().into());
            set("SNAPX_DECISION_PROTOCOL", self.api.protocol.as_str().into());
            set(
                "SNAPX_DECISION_STRATEGY",
                "preplan_compact_rules_status".into(),
            );
            set("SNAPX_DECISION_MODEL", self.api.model.trim().into());
            set(
                "SNAPX_DECISION_THRESHOLD",
                self.policy.routing_threshold.to_string(),
            );
            set(
                "SNAPX_DECISION_TIMEOUT_MS",
                self.policy.deadline_ms.to_string(),
            );
            set(
                "SNAPX_DECISION_ALLOW_REMOTE_HTTPS",
                self.api.allow_remote_https.to_string(),
            );
            set(
                "SNAPX_DECISION_ALLOW_CHAT_FALLBACK",
                self.api.allow_chat_fallback.to_string(),
            );
            if self.source == Source::Api {
                set("SNAPX_DECISION_URL", self.api.base_url.trim().into());
                match &self.api.credential_ref {
                    Some(CredentialRef::Env { variable }) => {
                        set("SNAPX_DECISION_AUTH_ENV", variable.clone())
                    }
                    Some(CredentialRef::KeyFile { path }) => {
                        set("SNAPX_DECISION_AUTH_FILE", path.display().to_string())
                    }
                    None => (),
                }
            }
        }
        env
    }

    pub fn apply(&self, command: &mut Command) {
        let mut inherited: Vec<_> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("SNAPX_DECISION_"))
            .collect();
        inherited.extend(
            command
                .get_envs()
                .map(|(key, _)| key.to_os_string())
                .filter(|key| key.to_string_lossy().starts_with("SNAPX_DECISION_")),
        );
        for key in inherited {
            command.env_remove(key);
        }
        for (key, value) in self.env() {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
    }

    pub fn runtime_config(&self) -> Result<super::decision_runtime::ManagedConfig, String> {
        self.validate()?;
        let file = |value: &Option<PathBuf>, label| {
            value
                .clone()
                .ok_or_else(|| format!("Choose the {label} file."))
        };
        Ok(super::decision_runtime::ManagedConfig {
            executable: file(&self.managed_executable(), "llama.cpp executable")?,
            model: file(&self.managed.model_file, "GGUF model")?,
            projector: self.managed.projector_file.clone(),
            device: self.managed.device.clone(),
            gpu_layers: self.managed.gpu_layers,
            context_size: self.managed.context_size,
            threads: self.managed.threads,
            idle_seconds: self.policy.idle_unload_seconds,
            alias: self.api.model.trim().into(),
            ..Default::default()
        })
    }

    pub fn transport(
        &self,
        endpoint: Option<&str>,
        model: Option<&str>,
    ) -> Result<crate::decision::backend::Transport, String> {
        use crate::decision::backend::{Credential, Protocol as BackendProtocol, Transport};
        self.validate()?;
        let protocol = match self.api.protocol {
            Protocol::Auto => BackendProtocol::Auto,
            Protocol::SystemOneTyped => BackendProtocol::SystemOneTyped,
            Protocol::OpenAIDecisions => BackendProtocol::OpenAIDecisions,
            Protocol::ChatStructuredFallback => BackendProtocol::ChatStructuredFallback,
        };
        let mut transport = Transport::new(
            protocol,
            endpoint.unwrap_or(&self.api.base_url),
            model.unwrap_or(&self.api.model),
        );
        transport.timeout_ms = self.policy.deadline_ms;
        transport.allow_remote_https = self.source == Source::Api && self.api.allow_remote_https;
        transport.allow_chat_fallback = self.api.allow_chat_fallback;
        transport.credential = if self.source == Source::Api {
            self.api
                .credential_ref
                .as_ref()
                .map(|credential| match credential {
                    CredentialRef::Env { variable } => Credential::Environment(variable.clone()),
                    CredentialRef::KeyFile { path } => Credential::KeyFile(path.clone()),
                })
        } else {
            None
        };
        transport.validate().map_err(|error| error.to_string())?;
        Ok(transport)
    }
}

pub fn validate_endpoint(input: &str, _allow_remote_https: bool) -> Result<(), String> {
    let url =
        url::Url::parse(input.trim()).map_err(|_| "Set an HTTP(S) server URL.".to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Use an HTTP(S) URL without credentials, query parameters or fragments.".into(),
        );
    }
    Ok(())
}

fn validate_credential(credential: Option<&CredentialRef>) -> Result<(), String> {
    match credential {
        None => Ok(()),
        Some(CredentialRef::Env { variable }) => {
            if variable.is_empty()
                || variable.len() > 128
                || !variable.bytes().enumerate().all(|(i, c)| {
                    c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
            {
                return Err("Enter an environment variable name, not the API key itself.".into());
            }
            Ok(())
        }
        Some(CredentialRef::KeyFile { path }) => {
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|_| "Choose an existing private API key file.".to_string())?;
            if !path.is_absolute() || !metadata.is_file() {
                return Err("The API key must be an absolute regular file path.".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
                    return Err(
                        "The API key file must be owned by you and have permissions 0600.".into(),
                    );
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn executable_discovery_only_checks_files_and_never_executes_them() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("must-not-exist");
        let executable = directory.path().join("llama-server");
        std::fs::write(
            &executable,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        // find_executable returns the canonical path; on macOS the tempdir alias (/var) differs
        // from its real path (/private/var), so compare canonically on every platform.
        assert_eq!(
            find_executable(&[directory.path().join("absent"), executable.clone()]),
            Some(executable.canonicalize().unwrap())
        );
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn bundled_runtime_follows_the_launcher_when_the_app_moves() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("Snapx.app");
        let launcher = "Contents/MacOS/snapx-quick";
        let helper = "Contents/Helpers/DecisionRuntime/bin/llama-server";
        let executable = app.join(helper);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "fixture").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(find_bundled_executable(&app.join(launcher)), executable.canonicalize().ok());

        let moved = directory.path().join("Snapx Moved.app");
        std::fs::rename(&app, &moved).unwrap();
        assert!(find_bundled_executable(&app.join(launcher)).is_none());
        assert_eq!(find_bundled_executable(&moved.join(launcher)), moved.join(helper).canonicalize().ok());
    }
    fn projector_fixture(path: &Path) {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        let key = "general.architecture";
        bytes.extend((key.len() as u64).to_le_bytes());
        bytes.extend(key.as_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(4u64.to_le_bytes());
        bytes.extend(b"clip");
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn discovers_projector_precision_without_crossing_models_and_skips_invalid_files() {
        use super::super::model_catalog::DecisionModelId;
        let dir = tempfile::tempdir().unwrap();
        let q8 = dir.path().join("mmproj-vllm-d3-lite-Q8_0.gguf");
        let bf16 = dir.path().join("mmproj-vllm-d3-lite-BF16.gguf");
        let q4 = dir.path().join("mmproj-vllm-d3-lite-Q4_K_M.gguf");
        projector_fixture(&q8);
        projector_fixture(&bf16);
        projector_fixture(&q4);
        projector_fixture(&dir.path().join("mmproj-d1-omni-600M-BF16.gguf"));
        std::fs::write(dir.path().join("mmproj-vllm-d3-lite-F32.gguf"), b"incomplete").unwrap();
        assert_eq!(projector_candidates(DecisionModelId::D3LiteQ8, dir.path()), vec![bf16.clone(), q8.clone(), q4.clone()]);
        std::fs::remove_file(q8).unwrap();
        assert_eq!(projector_candidates(DecisionModelId::D3LiteQ8, dir.path()), vec![bf16.clone(), q4.clone()]);
        std::fs::remove_file(q4).unwrap();
        assert_eq!(projector_candidates(DecisionModelId::D3LiteQ8, dir.path()), vec![bf16]);
    }

    #[test]
    fn higher_precision_projector_falls_back_after_loading_or_probe_failure() {
        use super::super::decision_runtime::ManagedConfig;
        use std::sync::atomic::AtomicBool;
        let candidates = vec![PathBuf::from("mmproj-BF16.gguf"), PathBuf::from("mmproj-Q8_0.gguf")];
        let mut highest_attempts = 0;
        let highest = try_projectors(ManagedConfig::default(), candidates.clone(), &AtomicBool::new(false), |config| {
            highest_attempts += 1;
            Ok(config.projector.clone().unwrap())
        }).unwrap();
        assert_eq!(highest, candidates[0]);
        assert_eq!(highest_attempts, 1);
        for failure in ["Failed to load projector", "Decision readiness probe failed"] {
            let mut tried = Vec::new();
            let ready = try_projectors(ManagedConfig::default(), candidates.clone(), &AtomicBool::new(false), |config| {
                let path = config.projector.clone().unwrap();
                tried.push(path.clone());
                if tried.len() == 1 { Err(failure.into()) } else { Ok(path) }
            }).unwrap();
            assert_eq!(tried, candidates);
            assert_eq!(ready, candidates[1]);
        }
        let cancel = AtomicBool::new(false);
        let mut tried = 0;
        let result: Result<(), _> = try_projectors(ManagedConfig::default(), candidates, &cancel, |_| {
            tried += 1;
            cancel.store(true, std::sync::atomic::Ordering::Release);
            Err("Stop requested".into())
        });
        assert!(result.is_err());
        assert_eq!(tried, 1, "Cancellation must prevent fallback from starting another engine");
    }

    #[test]
    fn built_in_model_migrates_stale_paths_and_saves_before_assets_exist() {
        use super::super::model_catalog::DecisionModelId;
        let model = DecisionModelId::D3LiteQ8;
        let settings = DecisionSettings::from_settings(&json!({"decision": {
            "enabled": true, "source": "managed", "api": {"model": model.alias()},
            "managed": {"executable": "/old/Snapx.app/Contents/Helpers/llama-server",
                "model_file": DecisionSettings::model_folder(model).join(model.package().artifacts[0].destination_name),
                "projector_file": "/old/missing-mmproj.gguf"}
        }})).unwrap();
        assert_eq!(settings.managed_model(), Some(model));
        assert!(settings.managed.executable.is_none());
        assert_ne!(settings.managed.projector_file, Some(PathBuf::from("/old/missing-mmproj.gguf")));
        assert_eq!(DecisionSettings::from_settings(&Value::Object(settings.changes())).unwrap(), settings);
    }

    #[cfg(unix)]
    #[test]
    fn linux_runtime_follows_user_and_distribution_installations() {
        use std::os::unix::fs::PermissionsExt;
        for (launcher, helper) in [
            ("bin/snapx-quick", "lib/DecisionRuntime/bin/llama-server"),
            ("lib/snapx/snapx", "lib/snapx/DecisionRuntime/bin/llama-server"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let helper = dir.path().join(helper);
            std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
            std::fs::create_dir_all(dir.path().join(launcher).parent().unwrap()).unwrap();
            std::fs::write(&helper, "fixture").unwrap();
            std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(find_bundled_executable(&dir.path().join(launcher)), helper.canonicalize().ok());
        }
    }

    #[test]
    fn default_is_off_without_environment_fallback_and_profiles_roundtrip() {
        let settings = DecisionSettings::from_settings(&json!({})).unwrap();
        assert!(!settings.enabled);
        assert_eq!(settings.search_profile, SearchProfile::Balanced);
        assert_eq!(
            settings
                .env()
                .iter()
                .find(|(k, _)| *k == "SNAPX_DECISION_URL")
                .unwrap()
                .1,
            None
        );
        let mut changed = settings.clone();
        changed.search_profile = SearchProfile::FirstHit;
        assert_ne!(settings.signature(), changed.signature());
        assert_eq!(
            DecisionSettings::from_settings(&Value::Object(changed.changes())).unwrap(),
            changed
        );
    }
    #[test]
    fn off_removes_inherited_endpoint_auth_and_model_in_command() {
        let mut command = Command::new("unused");
        for key in ENV_KEYS {
            command.env(key, "inherited");
        }
        command.env("SNAPX_DECISION_FUTURE_OPTION", "inherited");
        DecisionSettings::default().apply(&mut command);
        let values: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(values[std::ffi::OsStr::new("SNAPX_DECISION_URL")], None);
        assert_eq!(
            values[std::ffi::OsStr::new("SNAPX_DECISION_AUTH_ENV")],
            None
        );
        assert_eq!(
            values[std::ffi::OsStr::new("SNAPX_DECISION_ENABLED")],
            Some(std::ffi::OsStr::new("0"))
        );
        assert_eq!(
            values[std::ffi::OsStr::new("SNAPX_DECISION_FUTURE_OPTION")],
            None
        );
    }
    #[test]
    fn endpoint_policy_never_changes_embedding_policy() {
        for input in [
            "http://localhost:8080",
            "http://192.168.1.4:8080/v1",
            "https://[::1]:1234",
            "https://example.com/v1",
            "http://example.com/v1",
        ] {
            assert!(validate_endpoint(input, false).is_ok());
        }
        for input in [
            "https://user:secret@example.com",
            "https://example.com?key=secret",
            "ftp://127.0.0.1",
        ] {
            assert!(validate_endpoint(input, false).is_err());
        }
        assert!(crate::local_url::local_url("https://example.com/v1").is_err());
    }
    #[test]
    fn enabled_api_validates_types_deadlines_and_keeps_secrets_as_references() {
        let mut settings = DecisionSettings::default();
        settings.enabled = true;
        settings.api.credential_ref = Some(CredentialRef::Env {
            variable: "DECISION_TEST_TOKEN".into(),
        });
        assert!(settings.validate().is_ok());
        assert!(settings.signature().contains("DECISION_TEST_TOKEN"));
        settings.policy.deadline_ms = 0;
        assert!(settings.validate().is_err());
        settings.enabled = false;
        assert!(
            settings.validate().is_ok(),
            "Off must not depend on backend readiness"
        );
        assert!(DecisionSettings::from_settings(&json!({"decision":{"enabled":"yes"}})).is_err());
        assert!(
            DecisionSettings::from_settings(&json!({"decision":{"schema_version":999}})).is_err()
        );
    }
    #[test]
    fn private_key_files_require_private_permissions_and_never_read_key_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "secret-token-do-not-serialize").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mut settings = DecisionSettings::default();
        settings.enabled = true;
        settings.api.credential_ref = Some(CredentialRef::KeyFile { path: path.clone() });
        assert!(settings.validate().is_ok());
        assert!(!settings
            .signature()
            .contains("secret-token-do-not-serialize"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(settings.validate().is_err());
        }
    }
    #[test]
    fn managed_selection_has_separate_resource_validation() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("llama-server");
        let model = dir.path().join("model.gguf");
        std::fs::write(&executable, "fixture").unwrap();
        std::fs::write(&model, "GGUFfixture").unwrap();
        let mut settings = DecisionSettings::default();
        settings.enabled = true;
        settings.source = Source::Managed;
        settings.api.model = "custom-test-model".into();
        assert!(settings.validate().is_err());
        settings.managed.executable = Some(executable);
        settings.managed.model_file = Some(model);
        assert!(settings.validate().is_ok());
        settings.managed.context_size = 0;
        assert!(settings.validate().is_err());
    }
    #[test]
    fn atomic_save_roundtrip_preserves_nested_unknowns_and_does_not_change_index_controls() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        std::fs::write(&path, r#"{"roots":["/docs"],"embedding_source":"local","decision":{"future":7,"api":{"future_capability":true,"model":"old"}}}"#).unwrap();
        let mut selected = DecisionSettings::default();
        selected.search_profile = SearchProfile::FirstHit;
        super::super::settings_store::update_nested_checked(
            &path,
            selected.changes(),
            &["decision"],
            |value| {
                DecisionSettings::from_settings(value)
                    .map(|_| ())
                    .map_err(|e| e.into())
            },
        )
        .unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["decision"]["future"], 7);
        assert_eq!(saved["decision"]["api"]["future_capability"], true);
        assert_eq!(saved["roots"], json!(["/docs"]));
        assert_eq!(saved["embedding_source"], "local");
        assert_eq!(DecisionSettings::from_settings(&saved).unwrap(), selected);
    }
}
