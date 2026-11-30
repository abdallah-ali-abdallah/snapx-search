//! What the commands share: arguments, the embedder, JSON lines out, formatting.

pub mod backup;
pub mod database;
pub mod doctor;
pub mod emoji;
pub mod faces;
pub mod index_service;
pub mod mcp;
pub(super) mod natural;
pub mod serve;
pub mod worker;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::Value;

use snapx::embed::{Embedder, WorkerError};
use snapx::http_embed::HttpEmbedder;
#[cfg(feature = "native")]
use snapx::llama::{LlamaEmbedder, LlamaModels};
use snapx::model::{FileKind, IndexOptions, SegmentKind};
use snapx::paths;
use snapx::searcher::SearchHit;
use snapx::store::{self, Store};

#[derive(Clone, Default, Debug)]
pub struct Arguments {
    pub positional: Vec<String>,
    pub values: HashMap<String, String>,
    pub lists: HashMap<String, Vec<String>>,
    pub flags: HashSet<String>,
}

const VALUED: [&str; 30] = ["--index", "--idle", "--limit", "--kind", "-n", "--zgate", "--word-weight", "--new-limit",
                            "--linger", "--shot-tokens", "--code-stretch", "--joplin-db", "--rebuild-notes", "--clear-notes", "--image", "--timeout-ms", "--min-size", "--max-size", "--modified-from", "--modified-before", "--timezone", "--restart",
                            "--archive", "--stage", "--output", "--mapping", "--include", "--stores", "--settings", "--maps-dir"];
const REPEATED: [&str; 7] = ["--exclude", "--exclude-ext", "--code-root", "--code-exclude", "--obsidian-vault", "--in", "--extension"];

impl Arguments {
    pub fn parse(raw: &[String]) -> Result<Self> {
        let mut args = Self::default();
        let mut index = 0;
        while index < raw.len() {
            let argument = &raw[index];
            let repeated = REPEATED.contains(&argument.as_str());
            if VALUED.contains(&argument.as_str()) || repeated {
                let Some(value) = raw.get(index + 1) else { bail!("{argument} needs a value") };
                if repeated {
                    args.lists.entry(argument.clone()).or_default().push(value.clone());
                } else {
                    args.values.insert(argument.clone(), value.clone());
                }
                index += 2;
            } else if argument.starts_with("--") || argument == "-h" {
                args.flags.insert(argument.clone());
                index += 1;
            } else {
                args.positional.push(argument.clone());
                index += 1;
            }
        }
        Ok(args)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    pub fn list(&self, name: &str) -> Vec<String> {
        self.lists.get(name).cloned().unwrap_or_default()
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.values.get(name).and_then(|value| value.parse().ok())
    }

    /// An explicit CLI path wins; otherwise use the same strict settings as MCP.
    pub fn index_folder(&self) -> Result<PathBuf> {
        if let Some(path) = self.values.get("--index") {
            return Ok(folder_path(path));
        }
        Ok(snapx::settings::SearchSettings::load()?.index())
    }

    /// The index folder, or `fallback` when no `--index` was given (a front-end may follow its own settings).
    pub fn index_folder_or(&self, fallback: PathBuf) -> PathBuf {
        self.values.get("--index").map(|path| folder_path(path)).unwrap_or(fallback)
    }

    /// `--code`: the code index, not the main one.
    pub fn code(&self) -> bool {
        self.flag("--code")
    }

    pub fn store(&self) -> Result<Store> {
        Store::open(&self.index_folder()?, if self.code() { store::CODE_FILE } else { store::MAIN_FILE })
    }

    pub fn options(&self) -> IndexOptions {
        let mut options = IndexOptions {
            code: self.code(),
            include_code: self.flag("--include-code"),
            include_datasets: self.flag("--include-datasets"),
            excluded_folders: self.list("--exclude").iter().map(|path| folder_path(path).to_string_lossy().into_owned()).collect(),
            excluded_extensions: IndexOptions::extensions(&self.list("--exclude-ext").join(",")),
            obsidian_vaults: self.list("--obsidian-vault").iter().map(|path| folder_path(path)).collect(),
            joplin: self.values.get("--joplin-db").map(|path| folder_path(path)),
            joplin_ocr: !self.flag("--no-joplin-ocr"),
            ..IndexOptions::default()
        };
        if api().is_some() {
            // Feed the HTTP embedder enough images to use its request limit. Retain the previous minimum
            // batch for smaller limits so preparation can still overlap with embedding.
            options.image_batch_size = options.image_batch_size.max(snapx::http_embed::parallel_limit());
        }
        if let Some(tokens) = self.number("--shot-tokens") {
            options.screenshot_budget = tokens;
        }
        if let Some(characters) = self.number("--code-stretch") {
            options.code_stretch = characters;
        }
        if options.code {
            // Notes are main-index content; a code run never opens their sources.
            options.obsidian_vaults.clear();
            options.joplin = None;
            options.joplin_ocr = false;
        }
        options
    }

    pub fn folders(&self) -> Result<Vec<PathBuf>> {
        let mut paths = self.positional.clone();
        if !self.code() {
            for vault in self.list("--obsidian-vault") {
                if !paths.contains(&vault) { paths.push(vault); }
            }
        }
        if paths.is_empty() && self.values.get("--joplin-db").is_none() {
            bail!("which folders? e.g. snapx index ~/Documents");
        }
        paths
            .iter()
            .map(|path| {
                let folder = folder_path(path);
                if !is_folder(&folder) {
                    bail!("not a folder: {path}");
                }
                if !is_readable(&folder) {
                    bail!("can't read {path} (no permission?)");
                }
                Ok(folder)
            })
            .collect()
    }

    /// Dev knobs for A/B runs in evals/.
    pub fn z_gate(&self) -> f64 {
        self.number("--zgate").unwrap_or(2.0)
    }

    /// None: the index's own (`searcher`).
    pub fn word_weight(&self) -> Option<f64> {
        self.number("--word-weight")
    }

    pub fn extensions(&self) -> Result<Option<HashSet<String>>> {
        let Some(values)=self.lists.get("--extension") else {return Ok(None)};
        let mut extensions=HashSet::new();
        for value in values {
            for extension in value.split(',').map(|s|s.trim().trim_start_matches('.').to_lowercase()) {
                if extension.is_empty() && value.is_empty() {continue;}
                if extension.is_empty() || extension.len()>128 || extension.contains(['/', '\\', '\0']) {bail!("invalid filename extension");}
                extensions.insert(extension);
            }
        }
        Ok(Some(extensions))
    }

    pub fn metadata_filters(&self) -> Result<snapx::search_filters::FilterSpec> {
        use snapx::search_filters::{FilterSpec, DateRange, SizeRange, default_timezone, normalize_datetime, parse_bytes};
        let folders = self.lists.get("--in").cloned();
        let timezone = self.values.get("--timezone").cloned().unwrap_or_else(default_timezone);
        let date = |flag:&str| self.values.get(flag).map(|value| normalize_datetime(value, &timezone).map_err(anyhow::Error::msg)).transpose();
        let bytes = |flag:&str| self.values.get(flag).map(|value| parse_bytes(value).map_err(anyhow::Error::msg)).transpose();
        let from=date("--modified-from")?; let before=date("--modified-before")?;
        let min_bytes=bytes("--min-size")?; let max_bytes=bytes("--max-size")?;
        let mut filters=FilterSpec { folders, modified:(from.is_some() || before.is_some()).then_some(DateRange {from,before}),
            size:(min_bytes.is_some() || max_bytes.is_some()).then_some(SizeRange {min_bytes,max_bytes}), ..Default::default() };
        filters.folders=filters.validate().map_err(anyhow::Error::msg)?.folders;
        Ok(filters)
    }

    pub fn kinds(&self) -> Result<Option<HashSet<FileKind>>> {
        let Some(list) = self.values.get("--kind") else { return Ok(None) };
        list.split(',')
            .map(|name| {
                FileKind::parse(name.trim()).ok_or_else(|| {
                    anyhow::anyhow!("unknown kind {name}; use screenshot, image, pdf, doc, note, audio, video, code")
                })
            })
            .collect::<Result<HashSet<_>>>()
            .map(Some)
    }
}

pub fn folder_path(path: &str) -> PathBuf {
    paths::standardize(&paths::expand(path))
}

pub fn is_folder(path: &Path) -> bool {
    path.is_dir()
}

/// The folder can be listed. One we may not read looks empty to a crawl, which must never be mistaken for
/// "everything in it was deleted".
pub fn is_readable(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok()
}

// MARK: The model

/// A llama.cpp server to embed through, instead of the model in this process: `SNAPX_EMBED_URL` is its
/// `/v1/embeddings` endpoint (llama-swap's `http://127.0.0.1:8080/v1/embeddings`), `SNAPX_EMBED_MODEL` the model it
/// asks for (`embeddinggemma-2`).
#[derive(Clone, Debug)]
pub struct Api {
    pub url: String,
    pub model: String,
}

pub fn api() -> Option<Api> {
    use snapx::launcher_runtime::embedding_settings::{Embedding, Source};
    static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        let embedding = Embedding::engine_settings();
        (embedding.source == Source::Server).then_some(Api { url: embedding.endpoint, model: embedding.model })
    }).clone()
}

/// The embedding runtime: the server `SNAPX_EMBED_URL` names, else EmbeddingGemma 2 on llama.cpp in this process.
pub fn make_embedder(text_only: bool, log: &Path) -> Result<Box<dyn Embedder>, WorkerError> {
    match api() {
        Some(api) => Ok(Box::new(HttpEmbedder::new(api.url, api.model, text_only))),
        None => native_embedder(text_only, Some(log)),
    }
}

/// Interactive requests use a shorter deadline than background multimodal batches.
pub fn make_query_embedder(text_only: bool, log: &Path) -> Result<Box<dyn Embedder>, WorkerError> {
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
    match api() {
        Some(api) => Ok(Box::new(HttpEmbedder::with_timeout(api.url, api.model, text_only, TIMEOUT))),
        None => {
            let executable = std::env::current_exe().map_err(|error| WorkerError::NotFound(error.to_string()))?;
            let mut config = snapx::embed::WorkerConfig::helper(executable);
            config.arguments.push("--native-only".into());
            config.log = Some(log.to_path_buf());
            // Hashing the pinned model files and initializing a GPU can take longer
            // than a query, without blocking the search host's keyword results.
            const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
            Ok(Box::new(snapx::embed::EmbeddingWorker::start_with_timeouts(&config, text_only, STARTUP_TIMEOUT, TIMEOUT)?))
        }
    }
}

/// The worker's: it logs nowhere of its own.
pub fn make_worker_embedder(text_only: bool) -> Result<Box<dyn Embedder>, WorkerError> {
    match api() {
        Some(api) => Ok(Box::new(HttpEmbedder::new(api.url, api.model, text_only))),
        None => native_embedder(text_only, None),
    }
}

#[cfg(feature = "native")]
fn native_embedder(text_only: bool, log: Option<&Path>) -> Result<Box<dyn Embedder>, WorkerError> {
    Ok(Box::new(LlamaEmbedder::new(&LlamaModels::locate()?, text_only, log)?))
}

#[cfg(not(feature = "native"))]
fn native_embedder(_text_only: bool, _log: Option<&Path>) -> Result<Box<dyn Embedder>, WorkerError> {
    Err(WorkerError::NotFound(
        "this snapx was built without llama.cpp: set SNAPX_EMBED_URL to a llama.cpp server (llama-swap)".into(),
    ))
}

/// `make_embedder`'s vector source, known without starting it.
pub fn embedder_source() -> Option<String> {
    match api() {
        Some(_) => None,
        #[cfg(feature = "native")]
        None => Some(snapx::llama::model_info().vector_source()),
        #[cfg(not(feature = "native"))]
        None => None,
    }
}

/// What a new index needs in place before it can embed: the server, or the model files.
pub fn models_ready() -> bool {
    match api() {
        Some(_) => true,
        #[cfg(feature = "native")]
        None => LlamaModels::complete(),
        #[cfg(not(feature = "native"))]
        None => false,
    }
}

/// The `snapx status` line: what makes the vectors.
pub fn engine_line() -> String {
    match api() {
        Some(api) => format!("this snapx: {} over HTTP at {} (no llama.cpp inside)", api.model, api.url),
        None => {
            #[cfg(feature = "native")]
            {
                format!(
                    "this snapx: llama.cpp {}, vectors {}",
                    snapx::llama::build_tag(),
                    snapx::llama::VECTOR_VERSION
                )
            }
            #[cfg(not(feature = "native"))]
            "this snapx: no embedding runtime (set SNAPX_EMBED_URL)".to_string()
        }
    }
}

// MARK: Output

/// One JSON object per line on stdout, flushed at once (the app reads it from a pipe). The app may be gone by now: a
/// closed pipe is ignored.
pub fn emit(fields: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{fields}");
    let _ = out.flush();
}

pub fn tilde(path: &str) -> String {
    paths::tilde(Path::new(path))
}

pub fn pad(text: &str, width: usize) -> String {
    format!("{text:<width$}")
}

pub fn lpad(text: &str, width: usize) -> String {
    format!("{text:>width$}")
}

/// 12,345.
pub fn number(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn bytes(count: f64) -> String {
    match count {
        c if c < 1000.0 => format!("{} bytes", c as u64),
        c if c < 1e6 => format!("{:.0} KB", c / 1e3),
        c if c < 1e9 => format!("{:.1} MB", c / 1e6),
        c => format!("{:.2} GB", c / 1e9),
    }
}

pub fn duration(seconds: f64) -> String {
    if seconds < 90.0 {
        format!("{} s", seconds.round() as i64)
    } else if seconds < 5400.0 {
        format!("{} min", (seconds / 60.0).round() as i64)
    } else {
        format!("{:.1} h", seconds / 3600.0)
    }
}

pub fn clock(seconds: f64) -> String {
    let total = seconds as i64;
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

pub fn location(hit: &SearchHit) -> String {
    let Some(loc) = hit.loc else {
        return if hit.segment == SegmentKind::Ocr { "text in image".into() } else { String::new() };
    };
    let end = hit.loc_end.unwrap_or(loc);
    match hit.segment {
        SegmentKind::Page | SegmentKind::PageImage => format!("p. {}", loc as i64),
        SegmentKind::Audio => format!("at {} (sound)", clock(loc)),
        SegmentKind::Frame => format!("at {}", clock(loc)),
        SegmentKind::Chunk => match hit.info.get("chapter").filter(|name| !name.is_empty()) {
            Some(chapter) => format!("{chapter} · part {}", loc as i64),
            None => format!("part {}", loc as i64),
        },
        SegmentKind::Lines => {
            use std::fmt::Write as _;
            let mut text = format!("lines {}–{}", loc as i64, end as i64);
            if let Some(focus) = hit.focus { write!(&mut text, ", opens at {}", focus as i64).unwrap(); }
            text
        },
        SegmentKind::Cells if loc == end => format!("cell {}", loc as i64),
        SegmentKind::Cells => format!("cells {}–{}", loc as i64, end as i64),
        SegmentKind::Ocr => "text in image".into(),
        _ => String::new(),
    }
}

pub fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn parent_folder(path: &str) -> String {
    Path::new(path).parent().map(|parent| parent.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn skipped_line(skipped: &BTreeMap<String, usize>) -> String {
    let mut rows: Vec<(&String, &usize)> = skipped.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1));
    rows.iter().map(|(reason, count)| format!("{} {reason}", number(**count))).collect::<Vec<_>>().join(" · ")
}

pub fn states_line(states: &BTreeMap<String, usize>) -> String {
    states.iter().map(|(state, count)| format!("{count} {state}")).collect::<Vec<_>>().join(" · ")
}

/// A hit as the app and `search --json` get it.
pub fn hit_row(hit: &SearchHit, full: bool) -> Value {
    let mut row = serde_json::json!({
        "path": hit.path, "kind": hit.kind.as_str(), "segment": hit.segment.as_str(), "score": hit.score,
    });
    if full {
        row["segment_id"] = hit.segment_id.into();
        row["modified"] = hit.modified.into();
        row["size"] = hit.size.into();
        row["info"] = serde_json::to_value(&hit.info).unwrap_or_default();
        row["index_state"] = hit.index_state.clone().into();
        row["index_detail"] = serde_json::to_value(&hit.index_detail).unwrap_or_default();
        row["content_searchable"] = hit.content_searchable.into();
    }
    if let Some(z) = hit.z {
        row["z"] = z.into();
    }
    if let Some(cosine) = hit.cosine {
        row["cosine"] = cosine.into();
    }
    if let Some(rank) = hit.keyword_rank {
        row["keyword_rank"] = rank.into();
    }
    if let Some(phrase) = &hit.phrase_match {
        row["phrase_match"] = serde_json::json!({"segment_id": phrase.segment_id, "loc": phrase.loc, "excerpt": phrase.excerpt});
    }
    if let Some(loc) = hit.loc {
        row["loc"] = loc.into();
    }
    if let Some(end) = hit.loc_end {
        row["loc_end"] = end.into();
    }
    if let Some(focus) = hit.focus {
        row["focus"] = focus.into();
    }
    if let Some(excerpt) = &hit.excerpt {
        row["excerpt"] = excerpt.clone().into();
    }
    row
}

#[cfg(test)]
#[path = "../../../../tests/unit/cli.rs"]
mod contract_tests;
