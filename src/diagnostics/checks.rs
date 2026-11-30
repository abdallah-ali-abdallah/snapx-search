use std::os::unix::fs::OpenOptionsExt;
use std::{fs::File, io::Read, process::Command, time::Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    probes, sqlite, CheckResult, DiagnosticContext, DiagnosticOptions, DiagnosticReport,
    EmbeddingSource, Evidence, Status,
};
use crate::{
    launcher_runtime::embedding_settings::{Embedding, Source},
    model_files, tools,
};

#[cfg(not(feature = "native"))]
use crate::launcher_runtime::embedding_settings;

const SETTINGS_LIMIT: usize = 1024 * 1024;

fn bundled_preview_check(context: &DiagnosticContext) -> Option<CheckResult> {
    let executable = context.executable.as_ref()?;
    let bin = executable.parent()?;
    let contents = bin.parent()?;
    if bin.file_name()? != "MacOS" || contents.file_name()? != "Contents" { return None; }
    let mut missing = Vec::new();
    for tool in ["ffmpeg", "ffprobe", "ffplay", "pdftoppm", "pdftotext", "pdfinfo", "ddjvu", "bsdtar", "gst-inspect-1.0", "gst-discoverer-1.0", "gst-plugin-scanner", "snapx-preview-render"] {
        if !tools::is_executable(&bin.join(tool)) { missing.push(tool.to_string()); }
    }
    for member in ["Resources/preview-manifest.json", "Resources/lib/gstreamer-1.0"] {
        if !contents.join(member).exists() { missing.push(member.to_string()); }
    }
    Some(if missing.is_empty() {
        CheckResult::new("preview.bundle", Status::Ok, Evidence::Metadata,
            "Bundled preview helpers and codec manifest are present; playback was not probed")
    } else {
        CheckResult::new("preview.bundle", Status::Warning, Evidence::Metadata,
            format!("Incomplete preview runtime: {}", missing.join(", ")))
            .remedy("Rebuild or reinstall Snapx.app with the complete preview runtime")
    })
}

fn read_settings(context: &DiagnosticContext) -> (Option<Value>, CheckResult) {
    let path = context.display_path(&context.settings_file);
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&context.settings_file)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (
                Some(serde_json::json!({})),
                CheckResult::new(
                    "settings",
                    Status::Warning,
                    Evidence::Metadata,
                    format!("No settings file at {path}; current client defaults apply"),
                )
                .remedy("Choose folders in Settings when ready; doctor will not create a profile"),
            )
        }
        Err(error) => {
            return (
                None,
                CheckResult::new(
                    "settings",
                    Status::Error,
                    Evidence::Metadata,
                    format!("Cannot read settings at {path} ({})", error.kind()),
                )
                .remedy("Check the file's read permissions"),
            )
        }
    };
    let mut bytes = Vec::new();
    if file
        .take(SETTINGS_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > SETTINGS_LIMIT
    {
        return (
            None,
            CheckResult::new(
                "settings",
                Status::Error,
                Evidence::Metadata,
                "Settings cannot be read within the 1 MiB diagnostic limit",
            ),
        );
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if value.is_object() => {
            // The existing strict settings projection catches invalid known types while
            // preserving all unknown client-owned fields. Values are never logged.
            if serde_json::from_value::<crate::settings::SearchSettings>(value.clone()).is_err() {
                (
                    None,
                    CheckResult::new(
                        "settings",
                        Status::Error,
                        Evidence::Metadata,
                        "Settings have invalid search field types",
                    )
                    .remedy("Review Settings or restore a known-good settings file"),
                )
            } else {
                (
                    Some(value),
                    CheckResult::new(
                        "settings",
                        Status::Ok,
                        Evidence::Metadata,
                        format!("Readable JSON settings at {path}; no values were changed"),
                    ),
                )
            }
        }
        _ => (
            None,
            CheckResult::new(
                "settings",
                Status::Error,
                Evidence::Metadata,
                "Settings are not a valid JSON object",
            )
            .remedy("Review Settings or restore a known-good settings file"),
        ),
    }
}

fn source(
    context: &DiagnosticContext,
    settings: Option<&Value>,
) -> Result<EmbeddingSource, String> {
    if !context.use_saved_embedding_settings {
        return Ok(context.embedding.clone());
    }
    let settings = settings.ok_or(
        "The saved embedding configuration cannot be interpreted until settings are readable",
    )?;
    let configured = Embedding::from_settings(settings);
    configured.validate().map_err(|_| {
        "Saved embedding configuration is invalid under the existing settings policy"
    })?;
    Ok(match configured.source {
        Source::Local => {
            // A desktop child built without native support still defaults to the
            // existing local server, matching the engine's feature-dependent policy.
            #[cfg(feature = "native")]
            {
                EmbeddingSource::Native
            }
            #[cfg(not(feature = "native"))]
            {
                EmbeddingSource::Http {
                    endpoint: embedding_settings::DEFAULT_ENDPOINT.into(),
                    model: embedding_settings::DEFAULT_MODEL.into(),
                }
            }
        }
        Source::Server => EmbeddingSource::Http {
            endpoint: configured.url(),
            model: configured.model,
        },
    })
}

fn expected_source(source: &EmbeddingSource) -> Option<String> {
    match source {
        EmbeddingSource::Http { endpoint, model } => {
            Some(crate::http_embed::HttpEmbedder::source(endpoint, model))
        }
        #[cfg(feature = "native")]
        EmbeddingSource::Native => Some(crate::llama::model_info().vector_source()),
        #[cfg(not(feature = "native"))]
        EmbeddingSource::Native => None,
    }
}

fn hash(path: &std::path::Path, options: &DiagnosticOptions) -> Result<String, String> {
    let deadline = Instant::now() + options.timeout;
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "Cannot read the model for hashing")?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if options.cancelled() {
            return Err("Model hashing was cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("Model hashing exceeded its deadline".into());
        }
        let count = file
            .read(&mut buffer)
            .map_err(|_| "Model read failed during hashing")?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn model_checks(context: &DiagnosticContext, options: &DiagnosticOptions) -> Vec<CheckResult> {
    let folder = context
        .model_directories
        .iter()
        .find(|folder| folder.join(model_files::TEXT.name).exists());
    let mut checks = Vec::new();
    for (id, model) in [("text", model_files::TEXT), ("media", model_files::MEDIA)] {
        let key = format!("embedding.model.{id}");
        let Some(path) = folder.map(|folder| folder.join(model.name)) else {
            checks.push(
                CheckResult::new(
                    key,
                    if id == "text" {
                        Status::Error
                    } else {
                        Status::Warning
                    },
                    Evidence::Metadata,
                    format!("Local {id} model was not found in the configured model folders"),
                )
                .remedy(
                    "Install the pinned model files or select the existing server embedding source",
                ),
            );
            continue;
        };
        match path.metadata() {
            Ok(metadata) if metadata.is_file() => {
                let correct_size = metadata.len() == model.bytes;
                checks.push(CheckResult::new(
                    &key,
                    if correct_size {
                        Status::Ok
                    } else {
                        Status::Error
                    },
                    Evidence::Metadata,
                    format!(
                        "{}: {} bytes; pinned size {}. Runtime and checksum are not implied",
                        context.display_path(&path),
                        metadata.len(),
                        model.bytes
                    ),
                ));
                if options.deep {
                    match hash(&path, options) {
                        Ok(actual) => checks.push(CheckResult::new(
                            format!("{key}.checksum"),
                            if actual == model.sha256 {
                                Status::Ok
                            } else {
                                Status::Error
                            },
                            Evidence::Checksum,
                            if actual == model.sha256 {
                                "SHA-256 matches the pinned model revision"
                            } else {
                                "SHA-256 differs from the pinned model revision"
                            },
                        )),
                        Err(message) => checks.push(CheckResult::new(
                            format!("{key}.checksum"),
                            Status::Error,
                            Evidence::Checksum,
                            message,
                        )),
                    }
                } else {
                    checks.push(
                        CheckResult::new(
                            format!("{key}.checksum"),
                            Status::NotChecked,
                            Evidence::None,
                            "Checksum was not requested",
                        )
                        .remedy("Use --deep to verify the pinned checksum"),
                    );
                }
            }
            _ => checks.push(
                CheckResult::new(
                    key,
                    if id == "text" {
                        Status::Error
                    } else {
                        Status::Warning
                    },
                    Evidence::Metadata,
                    format!("Local {id} model is missing or unreadable"),
                )
                .remedy("Install the pinned model resources; doctor will not download them"),
            ),
        }
    }
    checks
}

pub(super) fn run(context: &DiagnosticContext, options: &DiagnosticOptions) -> DiagnosticReport {
    let mut report = DiagnosticReport {
        schema_version: 1,
        context: context.context.clone(),
        checks: Vec::new(),
    };
    if options.timeout.as_millis() < 1
        || options.timeout.as_millis() > 120_000
        || !(1..=16 * 1024 * 1024).contains(&options.max_output_bytes)
    {
        report.checks.push(CheckResult::new(
            "options",
            Status::Error,
            Evidence::None,
            "Timeout must be 1..120000 ms and output limit 1..16777216 bytes",
        ));
        return report;
    }
    if options.cancelled() {
        report.checks.push(CheckResult::new(
            "cancelled",
            Status::NotChecked,
            Evidence::None,
            "Diagnostic run was cancelled before any checks",
        ));
        return report;
    }
    report.checks.push(CheckResult::new(
        "installation.version",
        Status::Ok,
        Evidence::Metadata,
        format!(
            "Snapx {} ({})",
            env!("CARGO_PKG_VERSION"),
            env!("SNAPX_COMMIT")
        ),
    ));
    report.checks.push(match &context.executable {
        Some(path) if tools::is_executable(path) => CheckResult::new(
            "installation.executable",
            Status::Ok,
            Evidence::Metadata,
            context.display_path(path),
        ),
        _ => CheckResult::new(
            "installation.executable",
            Status::Warning,
            Evidence::Metadata,
            "The current executable path is unavailable or not executable",
        ),
    });
    let (settings, result) = read_settings(context);
    report.checks.push(result);
    let mut index_context = context.clone();
    if context.use_saved_index_directory {
        if let Some(index) = settings
            .as_ref()
            .and_then(|settings| settings.get("index_directory"))
            .and_then(Value::as_str)
            .filter(|index| !index.is_empty())
        {
            index_context.index_directory = std::path::PathBuf::from(index);
        }
    }
    let source = source(context, settings.as_ref());
    let mut usable_source = None;
    match &source {
        Ok(EmbeddingSource::Http { endpoint, model }) => {
            let valid = model.trim().len() <= 1024
                && !model.trim().is_empty()
                && crate::local_url::local_url(endpoint).is_ok();
            report.checks.push(CheckResult::new("embedding.configuration", if valid { Status::Ok } else { Status::Error }, Evidence::Metadata,
                format!("HTTP source at {}; expected dimensions {}. Runtime was not checked by configuration validation", super::redact_endpoint(endpoint), crate::vectors::DIMENSION))
                .remedy("Use the existing Embedding settings to select a valid endpoint and model"));
            report.checks.push(CheckResult::new(
                "embedding.local_models",
                Status::NotApplicable,
                Evidence::Metadata,
                "Local model files are not required for the selected HTTP embedding source",
            ));
            if valid {
                usable_source = Some(source.as_ref().unwrap());
            }
        }
        Ok(EmbeddingSource::Native) => {
            report.checks.push(CheckResult::new("embedding.configuration", if cfg!(feature = "native") { Status::Ok } else { Status::Error }, Evidence::Metadata,
                format!("Native embedding source; expected dimensions {}; model presence does not prove runtime readiness", crate::vectors::DIMENSION)));
            report.checks.extend(model_checks(context, options));
            if cfg!(feature = "native") {
                usable_source = Some(source.as_ref().unwrap());
            }
        }
        Err(message) => report.checks.push(CheckResult::new(
            "embedding.configuration",
            Status::Error,
            Evidence::Metadata,
            message.clone(),
        )),
    }
    let expected = usable_source.and_then(expected_source);
    for (name, file) in [
        ("main", crate::store::MAIN_FILE),
        ("code", crate::store::CODE_FILE),
    ] {
        report.checks.extend(sqlite::check(
            &index_context,
            options,
            name,
            file,
            expected.as_deref(),
        ));
    }
    report.checks.push(if options.probe_embedding {
        match usable_source {
            Some(source) => match probes::embedding(source, context, options) {
                Ok(()) => CheckResult::new("embedding.runtime", Status::Ok, Evidence::RuntimeProbe, "One bounded synthetic text embedding succeeded with the expected finite nonzero dimensions"),
                Err(message) => CheckResult::new("embedding.runtime", Status::Error, Evidence::RuntimeProbe, message).remedy("Check the selected runtime and model; no document content was sent"),
            },
            None => CheckResult::new("embedding.runtime", Status::NotChecked, Evidence::None, "Runtime probe was skipped because embedding configuration is invalid"),
        }
    } else { CheckResult::new("embedding.runtime", Status::NotChecked, Evidence::None, "Runtime probe was not requested").remedy("Use --probe-embedding to send one synthetic request; this may start the chosen model") });
    for tool in &context.tools {
        let id = format!("tools.{}", tool.id);
        let available = tool
            .executable
            .as_deref()
            .filter(|path| tools::is_executable(path));
        report.checks.push(match available {
            Some(path) => CheckResult::new(
                &id,
                Status::Ok,
                Evidence::Metadata,
                format!(
                    "Executable found at {}; runtime was not checked",
                    context.display_path(path)
                ),
            ),
            None => {
                let remedy = crate::diagnostics::package_hint(&tool.id)
                    .map(|package| format!("Install {package}; doctor will not install software"))
                    .unwrap_or_else(|| "Install the helper for this feature; doctor will not install software".into());
                CheckResult::new(
                    &id,
                    Status::Warning,
                    Evidence::Metadata,
                    "Optional feature executable was not found",
                )
                .remedy(remedy)
            }
        });
        let result = match (options.probe_tools, available, &tool.version_arguments) {
            (true, Some(path), Some(arguments)) => {
                let mut cmd = Command::new(path); cmd.args(arguments);
                match probes::command(cmd, &[], options) {
                    Ok(_) => CheckResult::new(format!("{id}.runtime"), Status::Ok, Evidence::RuntimeProbe, "Bounded version command completed; extraction and model quality are not proven"),
                    Err(message) => CheckResult::new(format!("{id}.runtime"), Status::Error, Evidence::RuntimeProbe, message),
                }
            }
            (true, None, _) => CheckResult::new(format!("{id}.runtime"), Status::Warning, Evidence::Metadata, "No executable is available for the optional tool probe"),
            (true, Some(_), None) => CheckResult::new(format!("{id}.runtime"), Status::NotChecked, Evidence::None, "This helper has no side-effect-free version contract; launching it could load or download models"),
            _ => CheckResult::new(format!("{id}.runtime"), Status::NotChecked, Evidence::None, "Runtime probe was not requested"),
        };
        report.checks.push(result);
    }
    if let Some(check) = bundled_preview_check(context) { report.checks.push(check); }
    if !context.ocr_model_directories.is_empty() {
        let count = context
            .ocr_model_directories
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten().take(128))
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "onnx")
                    && entry.path().is_file()
            })
            .take(128)
            .count();
        report.checks.push(CheckResult::new("ocr.models", if count > 0 { Status::Ok } else { Status::Warning }, Evidence::Metadata,
            format!("Found {count} ONNX model assets in the known OCR model directories; script/language coverage and runtime are not verified"))
            .remedy("Use the existing OCR installer if assets are missing; doctor will not download models"));
    }
    let os_release = std::fs::read_to_string("/etc/os-release").ok();
    let environment = snapx_platform_api::platform::environment_detect(os_release.as_deref());
    report.checks.push(CheckResult::new("desktop.environment", Status::Ok, Evidence::Environment,
        format!("Detected {}; provider availability is reported by snapx-quick --status", environment.summary())));
    report.checks.push(CheckResult::new("desktop.session", if context.desktop_session_present && context.desktop_bus_present { Status::Ok } else { Status::NotApplicable }, Evidence::Environment,
        "Session/display environment presence only; permissions and global shortcut registration were not tested"));
    report.checks.push(CheckResult::new(
        "desktop.permissions",
        Status::NotChecked,
        Evidence::None,
        "Doctor never requests desktop permissions or registers a shortcut",
    ));
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn hashing_has_correct_digest_cancellation_and_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            hash(&path, &DiagnosticOptions::default()).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hash(
            &directory.path().join("absent"),
            &DiagnosticOptions::default()
        )
        .is_err());
        let options = DiagnosticOptions::default();
        options
            .cancellation
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(hash(&path, &options).unwrap_err().contains("cancelled"));
        let file = fs::File::create(&path).unwrap();
        file.set_len(512 * 1024 * 1024).unwrap();
        drop(file);
        assert!(hash(
            &path,
            &DiagnosticOptions {
                timeout: Duration::from_millis(1),
                ..Default::default()
            }
        )
        .unwrap_err()
        .contains("deadline"));
    }
}
