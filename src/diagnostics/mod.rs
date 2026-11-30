//! Read-only installation diagnostics, shared by CLI and desktop workers.
//!
//! Default checks only inspect bounded configuration data and file metadata. Runtime
//! probes and SQLite scans require explicit options; this module never opens `Store`,
//! starts the launcher, migrates data, requests desktop permissions, or repairs files.

mod checks;
mod probes;
mod sqlite;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{launcher_runtime::embedding_settings, model_files, paths, tools};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Warning,
    Error,
    NotChecked,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Metadata,
    Header,
    LimitedCheck,
    Checksum,
    RuntimeProbe,
    Environment,
    None,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CheckResult {
    pub id: String,
    pub status: Status,
    pub severity: Severity,
    pub evidence: Evidence,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

impl CheckResult {
    pub(crate) fn new(
        id: impl Into<String>,
        status: Status,
        evidence: Evidence,
        message: impl Into<String>,
    ) -> Self {
        let severity = match status {
            Status::Error => Severity::Error,
            Status::Warning => Severity::Warning,
            _ => Severity::Info,
        };
        Self {
            id: id.into(),
            status,
            severity,
            evidence,
            message: message.into(),
            remediation: None,
        }
    }
    pub(crate) fn remedy(mut self, message: impl Into<String>) -> Self {
        self.remediation = Some(message.into());
        self
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct DiagnosticReport {
    pub schema_version: u32,
    pub context: String,
    pub checks: Vec<CheckResult>,
}

impl DiagnosticReport {
    pub fn exit_code(&self) -> i32 {
        if self
            .checks
            .iter()
            .any(|check| check.status == Status::Error)
        {
            1
        } else {
            0
        }
    }

    /// Human output is a projection of the same report used by JSON and GTK.
    pub fn human(&self) -> String {
        let mut text = format!(
            "Snapx doctor (schema {}, {})\n",
            self.schema_version, self.context
        );
        for check in &self.checks {
            let status = match check.status {
                Status::Ok => "ok",
                Status::Warning => "warning",
                Status::Error => "error",
                Status::NotChecked => "not_checked",
                Status::NotApplicable => "not_applicable",
            };
            text.push_str(&format!("[{status}] {}: {}\n", check.id, check.message));
            if let Some(remediation) = &check.remediation {
                text.push_str(&format!("  Next: {remediation}\n"));
            }
        }
        text
    }

    pub fn invalid_arguments(context: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            schema_version: 1,
            context: context.into(),
            checks: vec![CheckResult::new(
                "arguments",
                Status::Error,
                Evidence::None,
                message,
            )],
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiagnosticOptions {
    pub deep: bool,
    pub probe_embedding: bool,
    pub probe_tools: bool,
    /// Per optional operation. Lightweight checks never wait for a service.
    pub timeout: Duration,
    /// Combined child stdout/stderr or HTTP response limit. No probe output is logged.
    pub max_output_bytes: usize,
    /// Shared cancellation token for desktop workers. In-flight HTTP is still deadline-bounded.
    pub cancellation: Arc<AtomicBool>,
}

impl Default for DiagnosticOptions {
    fn default() -> Self {
        Self {
            deep: false,
            probe_embedding: false,
            probe_tools: false,
            timeout: Duration::from_secs(5),
            max_output_bytes: 256 * 1024,
            cancellation: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl DiagnosticOptions {
    pub(crate) fn cancelled(&self) -> bool {
        self.cancellation.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbeddingSource {
    Native,
    Http { endpoint: String, model: String },
}

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub id: String,
    pub executable: Option<PathBuf>,
    /// Only a known side-effect-free version command is eligible for execution.
    pub version_arguments: Option<Vec<String>>,
}

/// Owned, injectable inputs. Construct this on the caller's worker; no GTK objects
/// or initialized stores are needed. `new` is deterministic and does not inspect the environment.
#[derive(Clone, Debug)]
pub struct DiagnosticContext {
    pub context: String,
    pub settings_file: PathBuf,
    pub index_directory: PathBuf,
    pub home_directory: PathBuf,
    pub executable: Option<PathBuf>,
    pub engine_executable: Option<PathBuf>,
    pub embedding: EmbeddingSource,
    pub use_saved_embedding_settings: bool,
    /// Saved index preference, unless the caller supplied an explicit active index.
    pub use_saved_index_directory: bool,
    pub model_directories: Vec<PathBuf>,
    pub ocr_model_directories: Vec<PathBuf>,
    pub tools: Vec<ToolSpec>,
    pub desktop_session_present: bool,
    pub desktop_bus_present: bool,
}

impl DiagnosticContext {
    pub fn new(
        context: impl Into<String>,
        settings_file: PathBuf,
        index_directory: PathBuf,
    ) -> Self {
        Self {
            context: context.into(),
            settings_file,
            index_directory,
            home_directory: PathBuf::from("/nonexistent"),
            executable: None,
            engine_executable: None,
            embedding: EmbeddingSource::Http {
                endpoint: embedding_settings::DEFAULT_ENDPOINT.into(),
                model: embedding_settings::DEFAULT_MODEL.into(),
            },
            use_saved_embedding_settings: false,
            use_saved_index_directory: false,
            model_directories: vec![],
            ocr_model_directories: vec![],
            tools: vec![],
            desktop_session_present: false,
            desktop_bus_present: false,
        }
    }

    pub fn from_environment(context: &str) -> Self {
        let mut result = Self::new(context, paths::settings_file(), paths::default_index());
        result.home_directory = paths::home();
        result.executable = std::env::current_exe().ok();
        result.engine_executable = result
            .executable
            .as_ref()
            .filter(|path| path.file_name().is_some_and(|name| name == "snapx"))
            .cloned()
            .or_else(|| {
                result
                    .executable
                    .as_ref()
                    .and_then(|path| path.parent())
                    .map(|parent| parent.join("snapx"))
                    .filter(|path| tools::is_executable(path))
            })
            .or_else(|| tools::path("snapx"));
        let embedding = embedding_settings::Embedding::engine_settings();
        result.embedding = match embedding.source {
            embedding_settings::Source::Local => EmbeddingSource::Native,
            embedding_settings::Source::Server => EmbeddingSource::Http {
                endpoint: embedding.endpoint,
                model: embedding.model,
            },
        };
        result.use_saved_embedding_settings = context == "gtk";
        result.use_saved_index_directory = true;
        result.model_directories =
            match std::env::var_os("SNAPX_MODELS").filter(|path| !path.is_empty()) {
                Some(folder) => vec![PathBuf::from(folder)],
                None => vec![
                    model_files::installed(),
                    model_files::hugging_face_snapshot(),
                ],
            };
        for (name, arguments) in [
            ("pdfinfo", vec!["-v"]),
            ("pdftotext", vec!["-v"]),
            ("pdftoppm", vec!["-v"]),
            ("pdfimages", vec!["-v"]),
            ("ffmpeg", vec!["-version"]),
            ("ffprobe", vec!["-version"]),
            ("ffplay", vec!["-version"]),
            ("gst-inspect-1.0", vec!["--version"]),
            ("gst-discoverer-1.0", vec!["--version"]),
            ("snapx-preview-render", vec!["--version"]),
            ("tesseract", vec!["--version"]),
            ("unzip", vec!["-v"]),
        ] {
            result.tools.push(ToolSpec {
                id: name.into(),
                executable: tools::path(name),
                version_arguments: Some(arguments.into_iter().map(String::from).collect()),
            });
        }
        let ocr = std::env::var_os("SNAPX_OCR")
            .filter(|name| !name.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                result
                    .executable
                    .as_ref()
                    .and_then(|exe| exe.parent())
                    .map(|folder| folder.join("snapx-ocr"))
                    .filter(|path| tools::is_executable(path))
            })
            .or_else(|| {
                Some(paths::support().join("ocr/bin/snapx-ocr"))
                    .filter(|path| tools::is_executable(path))
            });
        result.tools.push(ToolSpec {
            id: "ocr".into(),
            executable: ocr,
            version_arguments: None,
        });
        let ocr_root = paths::support().join("ocr");
        result.ocr_model_directories = vec![ocr_root.join("models")];
        if let Ok(entries) = std::fs::read_dir(ocr_root.join("lib")) {
            result.ocr_model_directories.extend(
                entries
                    .flatten()
                    .take(16)
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("python"))
                    .map(|entry| entry.path().join("site-packages/rapidocr/models")),
            );
        }
        result.desktop_session_present =
            std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
        result.desktop_bus_present = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
        result
    }

    pub(crate) fn display_path(&self, path: &std::path::Path) -> String {
        match path.strip_prefix(&self.home_directory) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", rest.to_string_lossy()),
            Err(_) => path.to_string_lossy().into_owned(),
        }
        .chars()
        .filter(|ch| !ch.is_control())
        .take(512)
        .collect()
    }
}

/// URL evidence never contains credentials, query parameters, fragments, or arbitrary paths.
pub fn redact_endpoint(endpoint: &str) -> String {
    match url::Url::parse(endpoint) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {
            let host = match url.host().unwrap() {
                url::Host::Ipv6(ip) => format!("[{ip}]"),
                host => host.to_string(),
            };
            format!(
                "{}://{}{}",
                url.scheme(),
                host,
                url.port()
                    .map(|port| format!(":{port}"))
                    .unwrap_or_default()
            )
        }
        _ => "[invalid endpoint]".into(),
    }
}

/// A missing optional tool's package name for this distribution, when it is known.
pub fn package_hint(tool: &str) -> Option<String> {
    let os_release = std::fs::read_to_string("/etc/os-release").ok()?;
    package_hint_for(&os_release, tool).map(str::to_string)
}

fn package_hint_for(os_release: &str, tool: &str) -> Option<&'static str> {
    let field = |key: &str| {
        os_release.lines().find_map(|line| {
            line.strip_prefix(key)?.strip_prefix('=').map(|value| value.trim_matches('"'))
        })
    };
    let id = field("ID").unwrap_or("");
    let like = field("ID_LIKE").unwrap_or("");
    let arch = id == "arch" || like.contains("arch");
    let fedora = id == "fedora" || like.contains("fedora") || like.contains("rhel");
    let debian = matches!(id, "ubuntu" | "debian") || like.contains("debian") || like.contains("ubuntu");
    let package = match tool {
        "pdfinfo" | "pdftotext" | "pdftoppm" | "pdfimages" => {
            if arch { "poppler" } else { "poppler-utils" }
        }
        "ffmpeg" | "ffprobe" | "ffplay" => {
            if arch { "ffmpeg" } else if fedora { "ffmpeg-free" } else { "ffmpeg" }
        }
        "tesseract" => {
            if debian { "tesseract-ocr" } else { "tesseract" }
        }
        "unzip" => "unzip",
        "ocr" => "uv (scripts/setup-ocr.sh)",
        _ => return None,
    };
    if arch || fedora || debian { Some(package) } else { None }
}

pub fn run(context: &DiagnosticContext, options: &DiagnosticOptions) -> DiagnosticReport {
    checks::run(context, options)
}

#[cfg(test)]
mod package_hint_tests {
    use super::package_hint_for;

    #[test]
    fn maps_the_three_target_distributions_without_guessing_others() {
        let arch = "ID=omarchy\nID_LIKE=arch\n";
        assert_eq!(package_hint_for(arch, "pdfinfo"), Some("poppler"));
        assert_eq!(package_hint_for(arch, "ffmpeg"), Some("ffmpeg"));
        let fedora = "ID=fedora\n";
        assert_eq!(package_hint_for(fedora, "pdfinfo"), Some("poppler-utils"));
        assert_eq!(package_hint_for(fedora, "ffmpeg"), Some("ffmpeg-free"));
        let ubuntu = "ID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(package_hint_for(ubuntu, "tesseract"), Some("tesseract-ocr"));
        assert_eq!(package_hint_for(ubuntu, "ffmpeg"), Some("ffmpeg"));
        assert_eq!(package_hint_for("ID=alpine\n", "ffmpeg"), None);
        assert_eq!(package_hint_for(arch, "unknown-tool"), None);
    }
}
