//! Keeps the index in step with the chosen folders, then extracts and embeds whatever is pending.
//!
//! Model work goes to an `Embedder` (made on first use, freed by `close_worker`). Extraction (vips, OCR, poppler,
//! ffmpeg) runs on a second thread one job ahead, so reading files and embedding them overlap (see `process`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;

use crate::code;
use crate::crawler::{self, CrawlReport};
use crate::docs;
use crate::embed::{Embedder, Embedding, ImageRequester, WorkerError};
use crate::embedded;
use crate::epub;
use crate::image;
use crate::media::{self, Piece};
use crate::model::{prompts, FileKind, IndexOptions, Modality, SegmentKind};
use crate::notes::{self, joplin, markdown};
use crate::ocr;
use crate::pdf;
use crate::store::{FileRecord, Info, Store};
use crate::text::{self, excerpt};
use crate::tools::ExtractError;

#[derive(Debug)]
pub enum IndexerError {
    FingerprintMismatch { index: String, now: String },
}

impl fmt::Display for IndexerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FingerprintMismatch { index, now } => write!(
                f,
                "this index was built with different settings or model:\n  index: {index}\n  now:   {now}\n\
                 re-run with --reindex (vectors from different settings can't be compared)"
            ),
        }
    }
}

impl std::error::Error for IndexerError {}

/// Run-level errors leave the file pending or partial, rather than recording a terminal file outcome.
fn stops_the_run(error: &anyhow::Error) -> bool {
    error.downcast_ref::<WorkerError>().is_some()
        || error.downcast_ref::<IndexerError>().is_some()
        || error.downcast_ref::<rusqlite::Error>().is_some()
}

#[derive(Debug, Default)]
pub struct SyncSummary {
    pub added: usize,
    pub changed: usize,
    pub moved: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub crawl: CrawlReport,
    /// Files this sync queued for embedding (new or changed), so a watcher can index exactly those first.
    pub queued: Vec<i64>,
    /// Why a note source (Joplin) could not be read. Its rows stay in the index; nothing is deleted on a bad read.
    pub note_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub done: usize,
    pub total: usize,
    pub path: String,
    pub kind: FileKind,
    pub state: String,
    pub seconds: f64,
    pub note: Option<String>,
}

/// One step of the later pass: how far it has got (`done` of the `total` pages and chunks it set out to read, in
/// `files` files), and the file it just read more of.
#[derive(Clone, Debug)]
pub struct Step {
    pub done: usize,
    pub total: usize,
    /// Long files not finished yet, this one included until its last step.
    pub files: usize,
    pub path: String,
    pub kind: FileKind,
    /// "partial" until the file's last step, then "done".
    pub state: String,
    pub seconds: f64,
    pub note: Option<String>,
}

/// Progress for the one file currently being indexed. Counts are committed pages/chunks, not the global queue.
#[derive(Clone, Debug)]
pub struct FileProgress {
    pub path: String,
    pub phase: &'static str,
    pub unit: &'static str,
    pub done: Option<usize>,
    pub total: Option<usize>,
    /// The reported total is an indexing limit, not the whole file.
    pub limited: bool,
    /// Number of units committed in this step, and the wall time of this step (None before completion).
    pub processed: usize,
    pub seconds: Option<f64>,
}

type FileProgressCallback = Box<dyn FnMut(&FileProgress) + Send>;

/// Preparation runs one job ahead. Only publish events for the active job; retain the most recent prefetch sample
/// so the display catches up when that job becomes active. One lock also keeps the callback/event ordering coherent.
struct ProgressDispatch {
    callback: FileProgressCallback,
    active: Option<usize>,
    pending: HashMap<usize, FileProgress>,
}
type ProgressHandle = Arc<Mutex<ProgressDispatch>>;

fn report_progress(dispatch: &Option<ProgressHandle>, job: usize, progress: FileProgress) {
    if let Some(dispatch) = dispatch {
        let mut dispatch = dispatch.lock().unwrap_or_else(|e| e.into_inner());
        if dispatch.active == Some(job) {
            (dispatch.callback)(&progress);
        } else {
            dispatch.pending.insert(job, progress);
        }
    }
}

fn activate_progress(dispatch: &Option<ProgressHandle>, job: usize, starting: FileProgress) {
    if let Some(dispatch) = dispatch {
        let mut dispatch = dispatch.lock().unwrap_or_else(|e| e.into_inner());
        dispatch.active = Some(job);
        (dispatch.callback)(&starting);
        if let Some(progress) = dispatch.pending.remove(&job) { (dispatch.callback)(&progress); }
    }
}

pub type States = BTreeMap<String, usize>;
type Outcome = (String, Option<String>);
pub type MakeEmbedder = Box<dyn FnMut() -> std::result::Result<Box<dyn Embedder>, WorkerError> + Send>;
pub type ResetHook = Box<dyn FnMut(&str, &str) + Send>;

/// Files read and embedded together (images in bounded batches, other files one by one), or one step of a long file (`step`:
/// the pages of a PDF or the chunks of a document to read, from 0). The first step comes with the file.
#[derive(Clone)]
struct Job {
    files: Vec<FileRecord>,
    step: Option<Range<usize>>,
}

struct ReadyImage {
    slot: usize,
    image: image::Prepared,
    ocr: String,
}

/// The prepared files for a job stay alive until its last queued request is complete.
struct ScratchBatch(PathBuf);
impl Drop for ScratchBatch {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

struct ImageTask {
    index: usize,
    file: FileRecord,
    screenshot: bool,
    ready: Option<ReadyImage>,
    outcome: Option<Outcome>,
    _scratch: Arc<ScratchBatch>,
    started: Instant,
}

enum Payload {
    Nothing,
    Images { screenshot: bool, ready: Vec<ReadyImage> },
    /// `read`: the pages read (from 0) of the PDF's `total`.
    Pdf { pages: Vec<pdf::Page>, read: Range<usize>, total: usize, title: Option<String> },
    /// `chunks`: the ones in `read` (from 0) of the document's `total` (counted up to `max_chunks` + 1).
    Doc { chunks: Vec<String>, read: Range<usize>, total: usize, characters: usize,
          locations: Option<Vec<(String, String)>>, book_title: Option<String>, images: Option<Vec<Option<String>>>,
          info: Info },
    Audio { pieces: Vec<Piece>, duration: f64 },
    Video { frames: Vec<Piece>, sound: Vec<Piece>, duration: f64 },
    Code { code: code::File, images: Vec<(usize, String, String)> },
}

/// A job read from disk and decoded, ready for the model. Its scratch files live in `folder`.
struct Prepared {
    batch: Vec<FileRecord>,
    step: Option<Range<usize>>,
    folder: PathBuf,
    /// Files already settled (skipped or failed while reading).
    outcomes: BTreeMap<usize, (String, Option<String>)>,
    payload: Payload,
}

fn clamped(range: Range<usize>, end: usize) -> Range<usize> {
    range.start.min(end)..range.end.min(end)
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Return a signature only for formats whose local image dependencies can change independently.
fn attachment_fingerprint(file: &crate::crawler::Candidate, ext: &str, options: &IndexOptions) -> Option<String> {
    if file.kind == FileKind::Note && joplin::is_note_path(&file.path) {
        let database = options.joplin.as_ref()?;
        let parsed = joplin::read(database, joplin::note_id(&file.path)?, options).ok()?;
        return Some(embedded::fingerprint(&parsed.images));
    }
    let path = Path::new(&file.path);
    if !matches!(ext, "md" | "markdown" | "html" | "htm") { return None; }
    let root = if file.kind == FileKind::Note { notes::vault_for(&file.path, &options.obsidian_vaults)? } else { path.parent()? };
    let body = docs::read_text(path).ok()?;
    Some(embedded::fingerprint(&embedded::allowed_local_images(&body, path, root, options)))
}

/// Distinct from the macOS launcher's per-user `Snapx-<uid>` control directory.
pub const SCRATCH_DIR_PREFIX: &str = "Snapx-index-";

pub struct Indexer {
    pub store: Store,
    pub options: IndexOptions,
    make_embedder: MakeEmbedder,
    worker: Option<Box<dyn Embedder>>,
    scratch: PathBuf,
    jobs_prepared: usize,
    inaccessible: HashSet<PathBuf>,
    /// Report a rebuild. Automatic indexing may adopt a replacement only if no active vectors are at risk.
    pub reset_on_model_change: Option<ResetHook>,
    /// The vector source of the embedders `make_embedder` makes, when it's known without starting one (llama.cpp's
    /// is): then `check_model()` can notice a new model before anything needs embedding.
    pub embedder_source: Option<String>,
    /// Optional live progress; called on the indexing thread for the currently processed file.
    pub on_file_progress: Option<Box<dyn FnMut(&FileProgress) + Send>>,
}

impl Indexer {
    pub fn new(store: Store, options: IndexOptions, make_embedder: MakeEmbedder) -> Result<Self> {
        // One folder per process (which the helper clears up after a process that died), and one
        // in it per indexer: the helper runs two (the main index and the code index), and each clears its own away.
        let scratch = std::env::temp_dir()
            .join(format!("{SCRATCH_DIR_PREFIX}{}", std::process::id()))
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&scratch)?;
        Ok(Self {
            store,
            options,
            make_embedder,
            worker: None,
            scratch,
            jobs_prepared: 0,
            inaccessible: HashSet::new(),
            reset_on_model_change: None,
            embedder_source: None,
            on_file_progress: None,
        })
    }

    /// Frees the embedding model (about 1 GB) until the next file needs it.
    pub fn close_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.close();
        }
    }

    /// Stops the worker and removes the scratch folder.
    pub fn finish(&mut self) {
        self.close_worker();
        let _ = std::fs::remove_dir_all(&self.scratch);
    }

    pub fn worker_is_running(&self) -> bool {
        self.worker.is_some()
    }

    // MARK: Sync

    /// Crawls `roots` and reconciles the index: new files are queued, changed ones re-queued, moved ones re-pathed (no
    /// re-embedding), and files that are gone or newly excluded are removed.
    pub fn sync(&mut self, roots: &[PathBuf]) -> Result<SyncSummary> {
        // Retry with fresh source reads if a competing writer changes the rows we reconciled.
        for _ in 0..3 {
            if let Some(summary) = self.sync_snapshot(roots)? {
                return Ok(summary);
            }
        }
        anyhow::bail!("the index changed repeatedly during sync; no changes applied")
    }

    fn sync_snapshot(&mut self, roots: &[PathBuf]) -> Result<Option<SyncSummary>> {
        let store = &self.store;
        let mut root_paths: Vec<String> =
            roots.iter().map(|root| crate::paths::standardize(root).to_string_lossy().into_owned()).collect();
        let has_joplin = self.options.joplin.is_some();
        if has_joplin {
            root_paths.push(joplin::ROOT.to_string());
        }
        let joplin_source = || if has_joplin { store.meta("joplin_source") } else { Ok(None) };
        let data_version = || store.db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0));
        let snapshot = data_version()?;
        let read = store.db.unchecked_transaction()?;
        let stored_joplin_source = joplin_source()?;
        let existing = store.sync_files_under(&root_paths)?;
        read.commit()?;

        let mut crawl = crawler::crawl(roots, &self.options);
        let mut note_meta = HashMap::new();
        let mut new_joplin_source = None;
        let mut note_error = None;
        if let Some(database) = &self.options.joplin {
            // A database that can't be read leaves the notes already indexed alone: an unplugged drive and a locked
            // Joplin look the same, and neither means "the user deleted every note".
            match joplin::candidates(database, &self.options) {
                Ok(notes) => {
                    // A different database, or OCR turned on, changes what a note's text is: read notes again. Their
                    // paths and name rows stay, so nothing else is re-embedded.
                    let signature = format!("{}|{}", database.display(), self.options.joplin_ocr);
                    if stored_joplin_source.as_deref() != Some(&signature) {
                        new_joplin_source = Some(signature);
                    }
                    for (candidate, meta) in notes {
                        let place = meta.name_body();
                        note_meta.insert(candidate.path.clone(), (meta.title, place));
                        crawl.candidates.push(candidate);
                    }
                }
                Err(error) => note_error = Some(format!("{error:#}")),
            }
        }
        let mut by_path = HashMap::new();
        let mut by_inode = HashMap::new();
        for stored in &existing {
            let file = &stored.file;
            by_path.insert(file.path.as_str(), stored);
            by_inode.insert((file.device, file.inode), file);
        }
        let seen: HashSet<&str> = crawl.candidates.iter().map(|file| file.path.as_str()).collect();
        let mut moved_from: HashSet<String> = HashSet::new();
        let mut summary = SyncSummary { note_error, ..Default::default() };
        let mut changed = HashSet::new();
        for file in &crawl.candidates {
            let Some(stored) = by_path.get(file.path.as_str()) else { continue };
            let row = &stored.file;
            if row.size != file.size || (row.mtime - file.mtime).abs() > 0.001 || row.kind != file.kind
                || row.inode != file.inode {
                changed.insert(row.id);
                continue;
            }
            if matches!(row.state.as_str(), "done" | "partial" | "skipped") {
                // The source switch already queues these bodies, so do not inspect the old attachments.
                if new_joplin_source.is_some() && joplin::is_note_path(&file.path) {
                    continue;
                }
                let ext = crate::rules::extension(Path::new(&file.path));
                let check_image_version = file.kind == FileKind::Pdf || file.kind == FileKind::Note
                    || (file.kind == FileKind::Code && ext == "ipynb")
                    || (file.kind == FileKind::Doc && (embedded::office_archive(&ext) || embedded::office_format(&ext).is_some()
                        || embedded::convertible_book(&ext) || matches!(ext.as_str(), "md" | "markdown" | "html" | "htm")));
                if check_image_version && !stored.embedded_image_version_current {
                    changed.insert(row.id);
                } else if let Some(fingerprint) = attachment_fingerprint(file, &ext, &self.options) {
                    if stored.attachment_fingerprint.as_ref() != Some(&fingerprint) {
                        changed.insert(row.id);
                    }
                }
                continue;
            }
            // A Finder-launched older bundle may have recorded a missing tool permanently.
            // Limit recovery to the exact dependency failure and a readable, unchanged PDF.
            if row.state == "failed" && crate::rules::extension(Path::new(&file.path)) == "pdf"
                && stored.failure_detail.as_deref() == Some("unreadable: needs pdfinfo, which isn't installed")
                && pdf::page_count(Path::new(&file.path)).is_some_and(|count| count > 0) {
                changed.insert(row.id);
                continue;
            }
            // Retry only old image-decoder failures, and only once this particular HEIF can
            // actually be decoded. Do not repeatedly requeue corrupt files or embedding failures.
            if row.state != "failed" || !image::is_heif(Path::new(&file.path)) {
                continue;
            }
            let decoder_failure = stored.failure_detail.as_deref().is_some_and(|detail| {
                ["unreadable: not an image", "unreadable: can't decode image", "unreadable: needs ",
                 "unreadable: HEIC/HEIF", "unreadable: can't decode HEIC/HEIF",
                 "unreadable: can't read HEIC/HEIF"]
                    .iter().any(|prefix| detail.starts_with(prefix))
            });
            if decoder_failure && image::prepare_heif(Path::new(&file.path), 1024, image::HEIF_PHOTO_LIMITS,
                &std::sync::atomic::AtomicBool::new(false)).is_ok() {
                changed.insert(row.id);
            }
        }
        // A real root that went away while it was being walked (a drive ejected mid-crawl) looked emptier than it
        // is: keep its rows rather than take that for "deleted". A virtual note root is never a folder.
        let vanished: Vec<String> = roots
            .iter()
            .filter(|root| !Path::new(root).exists())
            .map(|root| {
                let root = root.to_string_lossy();
                if root.ends_with('/') { root.into_owned() } else { format!("{root}/") }
            })
            .collect();
        let failed_notes = summary.note_error.is_some();
        let applied = store.transaction(|| {
            // The independent GPS backfill writes side tables without changing the files. Validate
            // the scoped inputs on a version mismatch so those commits do not restart the crawl.
            // Name-row edits by other indexers are serialized by the indexer's lifetime lock.
            if data_version()? != snapshot
                && (joplin_source()? != stored_joplin_source || store.sync_files_under(&root_paths)? != existing)
            {
                return Ok(false);
            }
            if let Some(signature) = &new_joplin_source {
                store.requeue_kind_under(FileKind::Note, joplin::ROOT)?;
                store.set_meta("joplin_source", Some(signature))?;
            }
            for file in &crawl.candidates {
                if let Some(stored) = by_path.get(file.path.as_str()) {
                    let row = &stored.file;
                    if changed.contains(&row.id) {
                        store.requeue_as(row.id, file)?;
                        if let Some((title, place)) = note_meta.get(&file.path) {
                            store.set_name_text(row.id, title, place)?;
                        }
                        summary.changed += 1;
                        summary.queued.push(row.id);
                    } else {
                        if row.mtime != file.mtime || row.device != file.device {
                            // Mount device numbers can change after a reboot. Preserve content when the
                            // inode, size and modification time still identify the same file.
                            store.refresh_identity(file)?;
                        }
                        // Joplin's title and tags can change without changing the body's timestamp.
                        // Refresh the name without discarding the existing embeddings.
                        if let Some((title, place)) = note_meta.get(&file.path) {
                            store.set_note_title(row.id, title, place)?;
                        }
                        summary.unchanged += 1;
                    }
                } else if let Some(row) = by_inode.get(&(file.device, file.inode)).filter(|row| {
                    !seen.contains(row.path.as_str())
                        && !moved_from.contains(&row.path)
                        && crawl.can_confirm_absence(&row.path)
                        && row.kind == file.kind
                        && row.size == file.size
                        && (row.mtime - file.mtime).abs() < 0.001
                }) {
                    store.move_to(row.id, &file.path)?;
                    if row.mtime != file.mtime {
                        store.refresh_identity(file)?;
                    }
                    moved_from.insert(row.path.clone());
                    summary.moved += 1;
                } else {
                    let id = store.insert(file)?;
                    if let Some((title, place)) = note_meta.get(&file.path) {
                        store.set_name_text(id, title, place)?;
                    }
                    summary.queued.push(id);
                    summary.added += 1;
                }
            }
            for stored in &existing {
                let row = &stored.file;
                // A Joplin read error is not "every note was deleted".
                if failed_notes && joplin::is_note_path(&row.path) {
                    continue;
                }
                if !seen.contains(row.path.as_str())
                    && !moved_from.contains(&row.path)
                    && crawl.can_confirm_absence(&row.path)
                    && !vanished.iter().any(|root| row.path.starts_with(root))
                {
                    store.delete(row.id)?;
                    summary.removed += 1;
                }
            }
            Ok(true)
        })?;
        if !applied {
            return Ok(None);
        }
        self.inaccessible = crawl.inaccessible.keys().chain(crawl.online_only.iter()).map(PathBuf::from).collect();
        summary.crawl = crawl;
        Ok(Some(summary))
    }

    // MARK: Run

    fn accessible(&self, path: &str) -> bool {
        Path::new(path).ancestors().all(|ancestor| !self.inaccessible.contains(ancestor))
    }

    /// Read a bounded page of GPS metadata independently of embeddings. `after` advances even for
    /// inaccessible or concurrently changed files, which are retried after the next sync.
    pub fn backfill_locations(&self, after: &mut i64, limit: usize, only: Option<&[i64]>,
        should_stop: &mut dyn FnMut() -> bool) -> Result<usize> {
        let files = self.store.location_pending(*after, limit, only)?;
        let mut examined = 0;
        for file in files {
            if should_stop() { break; }
            *after = file.id;
            examined += 1;
            if self.accessible(&file.path) {
                crate::location_index::index_file_if(&self.store, &file, should_stop)?;
            }
        }
        Ok(examined)
    }

    /// Publish native words before expensive rendering, OCR and embedding. Each committed
    /// page is replaced atomically by its enriched segment using the existing rebuild journal.
    pub fn publish_pdf_text(&self, queue: &[FileRecord], should_stop: &mut dyn FnMut() -> bool) -> Result<usize> {
        let mut published = 0;
        for file in queue.iter().filter(|file| file.kind == FileKind::Pdf && crate::rules::extension(Path::new(&file.path)) == "pdf") {
            let mut info = self.store.info(file.id)?;
            if info.contains_key("pdf_native_complete") { continue; }
            if should_stop() { break; }
            // Preparation records detailed file errors on its ordinary pass.
            let Ok(doc) = pdf::PdfFile::open(Path::new(&file.path)) else { continue };
            let end = doc.page_count.min(self.options.max_pages);
            let first = info.get("pdf_native_to").and_then(|v| v.parse().ok()).unwrap_or(0);
            for start in (first..end).step_by(50) {
                if should_stop() { return Ok(published); }
                let next = (start + 50).min(end);
                let Ok(output) = doc.read_text_range(start, next - 1) else { break };
                if !output.ok() { break; }
                let body = output.text();
                let pages: Vec<_> = body.split_terminator('\x0c').collect();
                if pages.len() != next - start { break; }
                self.store.transaction(|| {
                    for (offset, page) in pages.iter().enumerate() {
                        let page = page.trim();
                        if page.is_empty() || pdf::damaged_mapping(page) { continue; }
                        let loc = (start + offset + 1) as f64;
                        // Preserve vectors retained by a model rebuild until enrichment succeeds.
                        let exists: bool = self.store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM segments WHERE file=? AND kind='page' AND loc=?)",
                            (file.id, loc), |row| row.get(0))?;
                        if exists { continue; }
                        self.store.add_segment(file.id, SegmentKind::Page, Modality::Text, Some(loc), None,
                            Some(&excerpt(page, 240)), Some(page), None)?;
                        self.store.db.execute("INSERT INTO rebuilding_segments(segment,file,kind,loc)
                            SELECT id,file,kind,loc FROM segments WHERE file=? AND kind='page' AND loc=?", (file.id, loc))?;
                        published += 1;
                    }
                    info.insert("pages".into(), doc.page_count.to_string());
                    info.insert("pdf_native_to".into(), next.to_string());
                    if next == end { info.insert("pdf_native_complete".into(), "1".into()); }
                    self.store.db.execute("UPDATE files SET info=? WHERE id=?",
                        (serde_json::to_string(&info)?, file.id))?;
                    Ok(())
                })?;
            }
        }
        Ok(published)
    }

    /// Processes pending files, screenshots first, newest first (`only`: just these files). Long PDFs and documents get
    /// their first step (`pdf_step` pages, `doc_step` chunks) and stay `partial` for `finish_long_files`. Per-file
    /// problems are recorded on the file; a dead worker or a settings mismatch stops the run (pending files stay
    /// pending, so the next run resumes). `should_stop` is asked between batches.
    pub fn run(&mut self, limit: Option<usize>, only: Option<&[i64]>, should_stop: &mut dyn FnMut() -> bool,
               on_event: &mut dyn FnMut(&Event)) -> Result<States> {
        let mut queue = self.store.pending(if self.inaccessible.is_empty() { limit } else { None }, only)?;
        if !self.inaccessible.is_empty() {
            queue.retain(|file| self.accessible(&file.path));
            if let Some(limit) = limit { queue.truncate(limit); }
        }
        self.publish_pdf_text(&queue, should_stop)?;
        let pdf_ids = if limit.is_none() && only.is_none() && !self.store.is_code() {
            self.store.missing_pdf_sentences()?
        } else { queue.iter().filter(|f| f.kind == FileKind::Pdf).map(|f| f.id).collect() };
        self.index_pdf_sentences(&pdf_ids, should_stop)?;
        let total = queue.len();
        let jobs: Vec<Job> = batches(&queue, self.options.image_batch_size).into_iter().map(|files| Job { files, step: None }).collect();
        let mut states = States::new();
        let mut done = 0;
        self.process(jobs, should_stop, &mut |_, job, results, seconds| {
            for (offset, file) in job.files.iter().enumerate() {
                let (state, note) = &results[offset];
                *states.entry(state.clone()).or_insert(0) += 1;
                on_event(&Event {
                    done: done + offset + 1,
                    total,
                    path: file.path.clone(),
                    kind: file.kind,
                    state: state.clone(),
                    seconds,
                    note: note.clone(),
                });
            }
            done += job.files.len();
        }, &mut |_| false)?;
        Ok(states)
    }

    /// The later pass: reads the rest of long PDFs and documents (`partial` after their first step), in indexing order,
    /// a step at a time. Each step is saved as one transaction, so stopping between steps loses nothing, and the next
    /// pass goes on from there. It runs once nothing is pending: a book's last pages matter less than everything
    /// else's first ones.
    pub fn finish_long_files(&mut self, should_stop: &mut dyn FnMut() -> bool, on_step: &mut dyn FnMut(&Step))
        -> Result<States> {
        let mut jobs = Vec::new();
        for file in self.store.unfinished()?.into_iter().filter(|file| self.accessible(&file.path)) {
            let info = self.store.info(file.id)?;
            let size = if file.kind == FileKind::Pdf {
                self.options.pdf_step
            } else if matches!(crate::rules::extension(Path::new(&file.path)).as_str(), "epub" | "kepub") {
                // EPUB preparation can process at most eight images per step. Building larger fixed ranges would
                // skip the remaining images when the next scheduled range begins.
                self.options.doc_step.min(8).max(1)
            } else {
                self.options.doc_step
            };
            // Where it stopped (after the last page or chunk stored, should its info not say; nothing stored: the
            // start).
            let mut start = match info.get("read_to").and_then(|n| n.parse().ok()) {
                Some(start) => start,
                None => self.store.last_place(file.id)?.unwrap_or(0),
            };
            // At least one step, which settles a file whose length was only guessed.
            let end = info.get("read_end").and_then(|n| n.parse::<usize>().ok()).unwrap_or(0).max(start + 1);
            while start < end {
                jobs.push(Job { files: vec![file.clone()], step: Some(start..(start + size).min(end)) });
                start += size;
            }
        }
        // Progress counts pages and chunks: what's read once each job is through.
        let mut through = Vec::new();
        for job in &jobs {
            through.push(through.last().copied().unwrap_or(0) + job.step.as_ref().map_or(0, |step| step.len()));
        }
        let total = through.last().copied().unwrap_or(0);
        let mut files = jobs.iter().map(|job| job.files[0].id).collect::<HashSet<_>>().len();
        let mut states = States::new();
        let finished = std::cell::RefCell::new(HashSet::new());
        self.process(jobs, should_stop, &mut |index, job, results, seconds| {
            let file = &job.files[0];
            let (state, note) = &results[0];
            if state != "partial" && finished.borrow_mut().insert(file.id) {
                *states.entry(state.clone()).or_insert(0) += 1;
                files -= 1;
            }
            on_step(&Step {
                done: through[index],
                total,
                files,
                path: file.path.clone(),
                kind: file.kind,
                state: state.clone(),
                seconds,
                note: note.clone(),
            });
        }, &mut |job| {
            // Finished sooner than its steps said: a document whose length was guessed, or a file that went unreadable.
            finished.borrow().contains(&job.files[0].id)
        })?;
        Ok(states)
    }

    /// Runs `jobs` in order until `should_stop` (asked between jobs), passing each one's results to `committed` (with
    /// its place in `jobs`). Jobs that `skip` turns down when their turn comes are left out.
    ///
    /// Two stages overlap: while the model embeds one job, the next one is read and decoded on another thread (images
    /// scaled, screenshots OCR'd, PDF pages rendered, audio and video decoded).
    fn process(&mut self, jobs: Vec<Job>, should_stop: &mut dyn FnMut() -> bool,
               committed: &mut dyn FnMut(usize, &Job, &[Outcome], f64), skip: &mut dyn FnMut(&Job) -> bool)
        -> Result<()> {
        let mut ahead: Option<JoinHandle<Prepared>> = None;
        let dispatch = self.on_file_progress.take().map(|callback| Arc::new(Mutex::new(ProgressDispatch {
            callback, active: None, pending: HashMap::new(),
        })));
        let mut result = Ok(());
        let mut streamed_until = 0;
        for (index, job) in jobs.iter().enumerate() {
            if index < streamed_until { continue; }
            if should_stop() {
                break;
            }
            if ahead.is_none() && job.step.is_none() && matches!(job.files[0].kind, FileKind::Image | FileKind::Screenshot) {
                let requester = match self.full_worker() {
                    Ok(worker) => worker.image_requester(),
                    Err(error) => { result = Err(error); break; }
                };
                if let Some(requester) = requester {
                    let end = jobs[index..].iter().position(|job| job.step.is_some() ||
                        !matches!(job.files[0].kind, FileKind::Image | FileKind::Screenshot))
                        .map_or(jobs.len(), |offset| index + offset);
                    result = self.process_image_stream(&jobs[index..end], index, requester, dispatch.clone(), should_stop, committed);
                    if result.is_err() { break; }
                    streamed_until = end;
                    continue;
                }
            }
            let started = Instant::now();
            let current = job.files.first().map(|file| file.path.clone()).unwrap_or_default();
            activate_progress(&dispatch, index, FileProgress { path: current.clone(), phase: "starting", unit: "",
                done: None, total: None, limited: false, processed: 0, seconds: None });
            let prepared = match ahead.take() {
                Some(handle) => handle.join().expect("prepare thread"),
                None => self.prepare(job.clone(), index, dispatch.clone()).join().expect("prepare thread"),
            };
            if index + 1 < jobs.len() {
                ahead = Some(self.prepare(jobs[index + 1].clone(), index + 1, dispatch.clone()));
            }
            let folder = prepared.folder.clone();
            let progress = match &prepared.payload {
                Payload::Pdf { read, total, .. } => Some(("pages", read.clone(), (*total).min(self.options.max_pages), *total > self.options.max_pages)),
                Payload::Doc { read, total, .. } => Some(("chunks", read.clone(), (*total).min(self.options.max_chunks), *total > self.options.max_chunks)),
                _ => None,
            };
            if !skip(job) {
                if let Some((unit, read, total, limited)) = &progress {
                    report_progress(&dispatch, index, FileProgress { path: current.clone(), phase: "indexing", unit,
                        done: Some(read.start), total: Some(*total), limited: *limited, processed: 0, seconds: None });
                }
                match self.commit(prepared) {
                    Ok(results) => {
                        let seconds = started.elapsed().as_secs_f64() / job.files.len() as f64;
                        if let Some((unit, read, total, limited)) = &progress {
                            // A failed/aborted step may be marked done while retaining only earlier content.
                            let successful = results.first().is_some_and(|(state, note)|
                                (state == "done" || state == "partial") &&
                                !note.as_deref().is_some_and(|note| note.starts_with("stopped before")));
                            if successful {
                                report_progress(&dispatch, index, FileProgress { path: current.clone(), phase: "indexed", unit,
                                    done: Some(read.end), total: Some(*total), limited: *limited, processed: read.len(), seconds: Some(seconds) });
                            }
                        }
                        committed(index, job, &results, seconds);
                    }
                    Err(error) => result = Err(error),
                }
            }
            let _ = std::fs::remove_dir_all(&folder);
            if result.is_err() {
                break;
            }
        }
        // A job prepared for a run that stopped early: throw its files away.
        if let Some(handle) = ahead {
            if let Ok(prepared) = handle.join() {
                let _ = std::fs::remove_dir_all(prepared.folder);
            }
        }
        if let Some(dispatch) = dispatch {
            self.on_file_progress = Some(Arc::try_unwrap(dispatch).ok().expect("preparation threads joined")
                .into_inner().unwrap_or_else(|e| e.into_inner()).callback);
        }
        result
    }

    /// Verify existing vectors before any rebuild. An empty index can wait until its first embedding.
    pub fn check_model(&mut self) -> Result<()> {
        let Some(indexed) = self.store.meta("fingerprint")? else { return Ok(()) };
        if self.embedder_source.as_ref().is_some_and(|source| indexed == self.fingerprint(source)) {
            return Ok(());
        }
        self.full_worker()?;
        Ok(())
    }

    /// An explicit rebuild also waits for a verified replacement.
    pub fn rebuild_embeddings(&mut self) -> Result<()> {
        if self.store.meta("fingerprint")?.is_some() || self.store.counts()?.segments > 0 {
            self.connect_worker(true)?;
        }
        Ok(())
    }

    fn fingerprint(&self, source: &str) -> String {
        format!("{source} | {}", self.options.fingerprint())
    }

    fn connect_worker(&mut self, force: bool) -> Result<()> {
        let mut started = (self.make_embedder)()?;
        let result = (|| -> Result<()> {
            let source = started.vector_source()?;
            let fingerprint = self.fingerprint(&source);
            let indexed = self.store.meta("fingerprint")?;
            let changed = indexed.as_ref().is_some_and(|indexed| {
                indexed != &fingerprint && !indexed.rsplit_once(" | ").is_some_and(|(old_source, options)| {
                    options == self.options.fingerprint() && crate::embed::compatible_sources(old_source, &source)
                })
            });
            if changed && !force && (self.reset_on_model_change.is_none() || self.store.has_vectors()?) {
                return Err(IndexerError::FingerprintMismatch {
                    index: indexed.expect("known fingerprint"), now: fingerprint,
                }.into());
            }
            if changed || force {
                self.store.reset_embeddings(&fingerprint, &source)?;
                if let (Some(hook), Some(indexed)) = (self.reset_on_model_change.as_mut(), indexed) {
                    hook(&indexed, &fingerprint);
                }
            } else if indexed.is_none() {
                self.store.transaction(|| {
                    self.store.set_meta("fingerprint", Some(&fingerprint))?;
                    self.store.set_meta("vector_source", Some(&source))
                })?;
            }
            Ok(())
        })();
        if result.is_err() {
            started.close();
        } else {
            self.worker = Some(started);
        }
        result
    }

    pub(crate) fn full_worker(&mut self) -> Result<&mut Box<dyn Embedder>> {
        if self.worker.is_none() {
            self.connect_worker(false)?;
        }
        Ok(self.worker.as_mut().expect("started"))
    }

    /// Prepare image batches ahead of a bounded pool of independent HTTP requests. Every completed image is
    /// committed on the indexer thread, so a slow request never prevents a free slot from taking the next image.
    fn process_image_stream(&mut self, jobs: &[Job], offset: usize, requester: ImageRequester,
                            dispatch: Option<ProgressHandle>, should_stop: &mut dyn FnMut() -> bool,
                            committed: &mut dyn FnMut(usize, &Job, &[Outcome], f64)) -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc::{self, RecvTimeoutError};
        use std::time::Duration;

        let count = jobs.iter().map(|job| job.files.len()).sum::<usize>();
        let limit = requester.limit.max(1).min(count.max(1));
        let (task_send, task_receive) = mpsc::sync_channel::<ImageTask>(limit);
        let task_receive = Arc::new(Mutex::new(task_receive));
        let (done_send, done_receive) = mpsc::sync_channel(limit);
        let stopped = Arc::new(AtomicBool::new(false));
        let options = self.options.clone();
        let scratch = self.scratch.clone();
        let first_batch = self.jobs_prepared + 1;
        self.jobs_prepared += jobs.len();
        let mut failure = None;
        std::thread::scope(|scope| {
            let producer_stopped = stopped.clone();
            let producer_dispatch = dispatch.clone();
            let producer = scope.spawn(move || {
                for (position, job) in jobs.iter().enumerate() {
                    if producer_stopped.load(Ordering::Acquire) { break; }
                    let started = Instant::now();
                    let folder = scratch.join(format!("batch-{}", first_batch + position));
                    let prepared = prepare(job.clone(), &options, folder, offset + position, producer_dispatch.clone());
                    let guard = Arc::new(ScratchBatch(prepared.folder));
                    let mut outcomes = prepared.outcomes;
                    let (screenshot, mut ready) = match prepared.payload {
                        Payload::Images { screenshot, ready } => (screenshot, ready.into_iter().map(|item| (item.slot, item)).collect::<HashMap<_, _>>()),
                        _ => (job.files[0].kind == FileKind::Screenshot, HashMap::new()),
                    };
                    for (slot, file) in prepared.batch.into_iter().enumerate() {
                        if producer_stopped.load(Ordering::Acquire) { break; }
                        let item = ImageTask { index: offset + position, file, screenshot, ready: ready.remove(&slot),
                            outcome: outcomes.remove(&slot), _scratch: guard.clone(), started };
                        if task_send.send(item).is_err() { return; }
                    }
                }
            });
            let mut workers = Vec::new();
            for _ in 0..limit {
                let queue = task_receive.clone();
                let done = done_send.clone();
                let stopped = stopped.clone();
                let requester = requester.clone();
                let photo_budget = self.options.photo_budget;
                let screenshot_budget = self.options.screenshot_budget;
                workers.push(scope.spawn(move || loop {
                    if stopped.load(Ordering::Acquire) { break; }
                    let task = match queue.lock().unwrap_or_else(|error| error.into_inner()).recv() {
                        Ok(task) => task,
                        Err(_) => break,
                    };
                    if stopped.load(Ordering::Acquire) { break; }
                    let result = if let Some(ready) = &task.ready {
                        let budget = if task.screenshot { screenshot_budget } else { photo_budget };
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (requester.request)(&ready.image.path, budget)))
                            .unwrap_or_else(|_| Err(WorkerError::Died("embedding request thread stopped".into())))
                            .map(Some)
                    } else { Ok(None) };
                    if result.is_err() { stopped.store(true, Ordering::Release); }
                    if done.send((task, result)).is_err() { break; }
                }));
            }
            drop(task_receive);
            drop(done_send);
            loop {
                if should_stop() { stopped.store(true, Ordering::Release); }
                match done_receive.recv_timeout(Duration::from_millis(100)) {
                    Ok((mut task, request)) => {
                        let embedding = match request {
                            Ok(embedding) => embedding,
                            Err(error) => { if failure.is_none() { failure = Some(anyhow::Error::new(error)); } continue; }
                        };
                        if stopped.load(Ordering::Acquire) { continue; }
                        let file = task.file.clone();
                        let single = Job { files: vec![file.clone()], step: None };
                        let mut results = vec![("failed".into(), None)];
                        activate_progress(&dispatch, task.index, FileProgress { path: file.path.clone(), phase: "starting", unit: "",
                            done: None, total: None, limited: false, processed: 0, seconds: None });
                        let stored = if let Some(outcome) = task.outcome.take() {
                            results[0] = outcome;
                            self.store.finish(file.id, &results[0].0, results[0].1.as_deref(), &Info::new())
                        } else if let (Some(mut ready), Some(embedding)) = (task.ready.take(), embedding) {
                            ready.slot = 0;
                            self.store_images(std::slice::from_ref(&file), task.screenshot, vec![ready], &[embedding], &mut results)
                        } else {
                            Err(anyhow::anyhow!("image preparation produced no result"))
                        };
                        match stored {
                            Ok(()) => committed(task.index, &single, &results, task.started.elapsed().as_secs_f64()),
                            Err(error) => { failure = Some(error); stopped.store(true, Ordering::Release); }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            if producer.join().is_err() && failure.is_none() {
                failure = Some(anyhow::anyhow!("image preparation thread stopped"));
            }
            for worker in workers {
                if worker.join().is_err() && failure.is_none() {
                    failure = Some(anyhow::anyhow!("image request thread stopped"));
                }
            }
        });
        failure.map_or(Ok(()), Err)
    }

    // MARK: Prepare (another thread: files only, no database, no model)

    fn prepare(&mut self, job: Job, job_id: usize, progress: Option<ProgressHandle>) -> JoinHandle<Prepared> {
        self.jobs_prepared += 1;
        let options = self.options.clone();
        let folder = self.scratch.join(format!("batch-{}", self.jobs_prepared));
        std::thread::Builder::new()
            .name("snapx-prepare".into())
            .spawn(move || prepare(job, &options, folder, job_id, progress))
            .expect("thread")
    }

    // MARK: Commit (the indexing thread: the model and the database)

    fn commit(&mut self, mut prepared: Prepared) -> Result<Vec<Outcome>> {
        let batch = std::mem::take(&mut prepared.batch);
        let step = prepared.step.clone();
        let later = step.is_some();
        if let (Some(step), Some((state, detail))) = (&step, prepared.outcomes.get(&0)) {
            let why = detail.clone().unwrap_or_else(|| state.clone());
            return Ok(vec![self.stop_reading(&batch[0], step.start, &why)?]);
        }
        let mut results: Vec<Outcome> = vec![("failed".into(), None); batch.len()];
        for (slot, (state, detail)) in &prepared.outcomes {
            self.store.finish(batch[*slot].id, state, detail.as_deref(), &Info::new())?;
            results[*slot] = (state.clone(), detail.clone());
        }
        let payload = std::mem::replace(&mut prepared.payload, Payload::Nothing);
        let outcome = match payload {
            Payload::Nothing => Ok(()),
            Payload::Images { screenshot, ready } => self.images(&batch, screenshot, ready, &mut results),
            Payload::Pdf { pages, read, total, title } => {
                self.pdf(&batch[0], &pages, read, total, title, later).map(|result| results[0] = result)
            }
            Payload::Doc { chunks, read, total, characters, locations, book_title, images, info } => {
                self.doc(&batch[0], &chunks, read, total, characters, locations.as_deref(), book_title.as_deref(), images.as_deref(), &info, later).map(|result| results[0] = result)
            }
            Payload::Audio { pieces, duration } => self.audio(&batch[0], &pieces, duration).map(|r| results[0] = r),
            Payload::Video { frames, sound, duration } => {
                self.index_video_faces(&batch[0], &frames, duration);
                self.video(&batch[0], &frames, &sound, duration).map(|result| results[0] = result)
            }
            Payload::Code { code, images } => self.code(&batch[0], &code, &images).map(|result| results[0] = result),
        };
        if let Err(error) = outcome {
            if stops_the_run(&error) {
                return Err(error);
            }
            let why = error.to_string();
            if let Some(step) = &step {
                return Ok(vec![self.stop_reading(&batch[0], step.start, &why)?]);
            }
            for (slot, file) in batch.iter().enumerate() {
                if !prepared.outcomes.contains_key(&slot) {
                    self.store.finish(file.id, "failed", Some(&why), &Info::new())?;
                    results[slot] = ("failed".into(), Some(why.clone()));
                }
            }
        }
        Ok(results)
    }

    /// A long file that can't be read any further: it keeps the pages or chunks read so far, which stay searchable,
    /// and counts as done rather than failed or waiting to be tried again and again.
    fn stop_reading(&self, file: &FileRecord, place: usize, problem: &str) -> Result<Outcome> {
        let mut info = self.store.info(file.id)?;
        info.remove("read_to");
        info.remove("read_end");
        let unit = if file.kind == FileKind::Pdf { "page" } else { "chunk" };
        self.store.finish(file.id, "done", Some(&format!("read to {unit} {place}, not after: {problem}")), &info)?;
        Ok(("done".into(), Some(format!("stopped before {unit} {}: {problem}", place + 1))))
    }

    fn images(&mut self, batch: &[FileRecord], screenshot: bool, ready: Vec<ReadyImage>, results: &mut [Outcome])
        -> Result<()> {
        if ready.is_empty() {
            return Ok(());
        }
        let budget = if screenshot { self.options.screenshot_budget } else { self.options.photo_budget };
        let paths: Vec<String> = ready.iter().map(|item| item.image.path.clone()).collect();
        let vectors = self.full_worker()?.embed_images(&paths, budget)?;
        self.store_images(batch, screenshot, ready, &vectors, results)
    }

    fn store_images(&self, batch: &[FileRecord], screenshot: bool, ready: Vec<ReadyImage>, vectors: &[Embedding], results: &mut [Outcome])
        -> Result<()> {
        let store = &self.store;
        store.transaction(|| {
            for (position, item) in ready.iter().enumerate() {
                let file = &batch[item.slot];
                let Some(vector) = &vectors[position].vector else {
                    store.finish(file.id, "failed", vectors[position].error.as_deref(), &Info::new())?;
                    results[item.slot] = ("failed".into(), vectors[position].error.clone());
                    continue;
                };
                store.add_segment(file.id, SegmentKind::Image, Modality::Image, None, None, None, None, Some(vector))?;
                // The words on screen are for keyword search: codes, names and errors typed exactly. Meaning comes from
                // the picture alone; a vector of the words made screenshots outrank better matches.
                if !item.ocr.is_empty() {
                    store.add_segment(file.id, SegmentKind::Ocr, Modality::Text, None, None,
                                      Some(&excerpt(&item.ocr, 240)), Some(&item.ocr), None)?;
                }
                let mut info = Info::new();
                info.insert("width".into(), item.image.width.to_string());
                info.insert("height".into(), item.image.height.to_string());
                if let Some(taken) = &item.image.taken {
                    info.insert("taken".into(), taken.clone());
                }
                let characters = text::length_chars(&item.ocr);
                if screenshot {
                    info.insert("ocr_chars".into(), characters.to_string());
                }
                store.complete_rebuild(file.id)?;
                store.finish(file.id, "done", None, &info)?;
                results[item.slot] = ("done".into(), screenshot.then(|| format!("ocr {characters} chars")));
            }
            Ok(())
        })
    }

    /// Pages `read` of a PDF (all of a short one, a step of a long one). A long one stays `partial` with `read_to` and
    /// `read_end` (pages, from 0) in its info until its last step.
    fn pdf(&mut self, file: &FileRecord, pages: &[pdf::Page], read: Range<usize>, total: usize, title: Option<String>,
           later: bool) -> Result<Outcome> {
        let end = total.min(self.options.max_pages);
        let unread = read.end < end;
        if pages.is_empty() && !later && !unread {
            self.store.finish(file.id, "skipped", Some("no pages"), &Info::from([("embedded_image_version".into(), "1".into()), ("pdf_text_version".into(), "2".into())]))?;
            return Ok(("skipped".into(), Some("no pages".into())));
        }
        let title = title.unwrap_or_else(|| stem(&file.path));
        let text_pages: Vec<&pdf::Page> = pages.iter().filter(|page| !page.text.is_empty()).collect();
        // A page that's mostly digits (a table, a data listing) gets keyword search only.
        let word_pages: Vec<&pdf::Page> = text_pages.iter().copied().filter(|page| text::has_words(&page.text)).collect();
        let image_pages: Vec<&pdf::Page> = pages.iter().filter(|page| page.image_path.is_some()).collect();
        let garbled_pages: Vec<&pdf::Page> = pages.iter().filter(|page| page.garbled.is_some()).collect();
        let mut text_vectors: HashMap<usize, Vec<f32>> = HashMap::new(); // by page number
        let mut image_vectors: Vec<Embedding> = Vec::new();
        let regions: Vec<_> = pages.iter().flat_map(|page| page.regions.iter().map(move |region| (page.number, region))).collect();
        let mut region_vectors = Vec::new();
        let mut garbled_vectors: Vec<Vec<f32>> = Vec::new();
        if !word_pages.is_empty() || !image_pages.is_empty() {
            let page_budget = self.options.page_budget;
            let worker = self.full_worker()?;
            let inputs: Vec<String> = word_pages
                .iter()
                .map(|page| prompts::document(Some(&title), text::prefix(&page.text, 4000)))
                .collect();
            let vectors = worker.embed_texts(&inputs)?;
            text_vectors = word_pages.iter().map(|page| page.number).zip(vectors).collect();
            let images: Vec<String> = image_pages.iter().filter_map(|page| page.image_path.clone()).collect();
            image_vectors = worker.embed_images(&images, page_budget)?;
            for batch in regions.chunks(32) {
                let inputs = batch.iter().map(|(_, r)| prompts::document(Some(&title), text::prefix(&r.text, 4000))).collect::<Vec<_>>();
                region_vectors.extend(worker.embed_texts(&inputs)?);
            }
            let inputs: Vec<String> = garbled_pages
                .iter()
                .map(|page| prompts::document(Some(&title), text::prefix(page.garbled.as_deref().unwrap_or(""), 4000)))
                .collect();
            garbled_vectors = worker.embed_texts(&inputs)?;
        }
        let store = &self.store;
        store.transaction(|| {
            // Meaning only: the garbled words are never shown or matched against what you type.
            for (page, vector) in garbled_pages.iter().zip(&garbled_vectors) {
                store.add_segment(file.id, SegmentKind::Page, Modality::Text, Some(page.number as f64), None, None,
                                  None, Some(vector))?;
            }
            for page in &text_pages {
                store.add_segment(file.id, SegmentKind::Page, Modality::Text, Some(page.number as f64), None,
                                  Some(&excerpt(&page.text, 240)), Some(&page.text),
                                  text_vectors.get(&page.number).map(Vec::as_slice))?;
            }
            for ((page, region), vector) in regions.iter().zip(&region_vectors) {
                store.add_segment(file.id, SegmentKind::Ocr, Modality::Text, Some(*page as f64), None,
                    Some(&excerpt(&region.text, 240)), Some(&region.text), Some(vector))?;
                store.db.execute("INSERT INTO segment_locations(segment,chapter,href)
                    SELECT max(id),'pdf-region',? FROM segments WHERE file=? AND kind='ocr' AND loc=?",
                    (serde_json::to_string(&region.crop)?, file.id, *page as f64))?;
            }
            for (page, embedding) in image_pages.iter().zip(&image_vectors) {
                let page_excerpt = (!page.text.is_empty()).then(|| excerpt(&page.text, 240));
                store.add_segment(file.id, SegmentKind::PageImage, Modality::Image, Some(page.number as f64), None,
                                  page_excerpt.as_deref(), Some(&page.text), embedding.vector.as_deref())?;
            }
            let mut info = if later { store.info(file.id)? } else { Info::new() };
            info.insert("embedded_image_version".into(), "1".into());
            info.insert("pdf_text_version".into(), "2".into());
            info.insert("pages".into(), total.to_string());
            let scanned = info.get("scanned_pages").and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
            info.insert("scanned_pages".into(), (scanned + image_pages.len()).to_string());
            if unread {
                info.insert("read_to".into(), read.end.to_string());
                info.insert("read_end".into(), end.to_string());
            } else {
                info.remove("read_to");
                info.remove("read_end");
            }
            let detail = if unread {
                Some(format!("read to page {} of {total}", read.end))
            } else if end < total {
                Some(format!("the first {end} of {total} pages"))
            } else {
                None
            };
            if !unread { store.complete_rebuild(file.id)?; }
            store.finish(file.id, if unread { "partial" } else { "done" }, detail.as_deref(), &info)
        })?;
        self.index_pdf_sentences(&[file.id], &mut || false)?;
        let ocr = pages.iter().filter(|page| page.ocr).count();
        let span = if later {
            format!("pages {}–{} of {total}", read.start + 1, read.end)
        } else {
            format!("{}/{total} pages", pages.len())
        };
        let mut note = format!("{span}, {} as images", image_pages.len());
        if ocr > 0 { write!(&mut note, ", {ocr} read by OCR").unwrap(); }
        Ok((if unread { "partial" } else { "done" }.into(), Some(note)))
    }

    /// Chunks `read` of a document (all of a short one, a step of a long one), the way `pdf` reads pages.
    fn doc(&mut self, file: &FileRecord, chunks: &[String], read: Range<usize>, total: usize, characters: usize,
           locations: Option<&[(String, String)]>, book_title: Option<&str>, images: Option<&[Option<String>]>,
           extra: &Info, later: bool) -> Result<Outcome> {
        if total == 0 {
            let mut info = extra.clone();
            info.insert("embedded_image_version".into(), "1".into());
            info.insert("chunks".into(), "0".into());
            self.store.finish(file.id, "skipped", Some("no text"), &info)?;
            return Ok(("skipped".into(), Some("no text".into())));
        }
        let title = book_title.filter(|title| !title.trim().is_empty()).map(String::from).unwrap_or_else(|| stem(&file.path));
        // Text that's mostly digits (a data dump saved as .txt) gets keyword search only.
        let is_image = |index: usize| images.and_then(|v| v.get(index)).is_some_and(Option::is_some);
        let worded: Vec<usize> = (0..chunks.len()).filter(|index| !is_image(*index) && text::has_words(&chunks[*index])).collect();
        let vectors = if worded.is_empty() {
            Vec::new()
        } else {
            let inputs: Vec<String> =
                worded.iter().map(|index| prompts::document(Some(&title), &chunks[*index])).collect();
            self.full_worker()?.embed_texts(&inputs)?
        };
        let mut vector: HashMap<usize, Vec<f32>> = worded.iter().copied().zip(vectors).collect();
        let image_paths: Vec<(usize, String)> = images.unwrap_or(&[]).iter().enumerate()
            .filter_map(|(i, path)| path.as_ref().filter(|p| !p.is_empty()).map(|p| (i, p.clone()))).collect();
        let mut skipped = images.unwrap_or(&[]).iter().filter(|path| path.as_ref().is_some_and(String::is_empty)).count();
        if !image_paths.is_empty() {
            let paths: Vec<String> = image_paths.iter().map(|(_, path)| path.clone()).collect();
            let budget = self.options.page_budget;
            let embeddings = self.full_worker()?.embed_images(&paths, budget)?;
            for ((index, _), embedding) in image_paths.iter().zip(embeddings) {
                if let Some(value) = embedding.vector { vector.insert(*index, value); } else { skipped += 1; }
            }
        }
        let end = total.min(self.options.max_chunks);
        let unread = read.end < end;
        let store = &self.store;
        store.transaction(|| {
            for (offset, chunk) in chunks.iter().enumerate() {
                if is_image(offset) && !vector.contains_key(&offset) && chunk.is_empty() { continue; }
                let modality = if is_image(offset) { Modality::Image } else { Modality::Text };
                store.add_segment(file.id, SegmentKind::Chunk, modality, Some((read.start + offset + 1) as f64),
                                  None, Some(&excerpt(chunk, 240)), Some(chunk),
                                  vector.get(&offset).map(Vec::as_slice))?;
                if let Some((chapter, href)) = locations.and_then(|items| items.get(offset)) {
                    store.set_chunk_location(file.id, read.start + offset + 1, chapter, href)?;
                }
            }
            let mut info = if images.is_some() { store.info(file.id)? } else { Info::new() };
            for (key, value) in extra {
                info.insert(key.clone(), value.clone());
            }
            info.insert("embedded_image_version".into(), "1".into());
            let skipped_total = info.get("skipped_images").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) + skipped;
            if skipped_total > 0 { info.insert("skipped_images".into(), skipped_total.to_string()); }
            info.remove("read_to"); info.remove("read_end");
            info.insert("chunks".into(), end.to_string());
            info.insert("chars".into(), characters.to_string());
            if let Some(title) = book_title.filter(|title| !title.trim().is_empty()) {
                info.insert("title".into(), title.into());
            }
            if unread {
                info.insert("read_to".into(), read.end.to_string());
                info.insert("read_end".into(), end.to_string());
            }
            let detail = if unread {
                Some(format!("read to chunk {} of {end}", read.end))
            } else if end < total {
                Some(format!("the first {end} chunks"))
            } else if skipped_total > 0 {
                Some(format!("{skipped_total} embedded images could not be indexed"))
            } else {
                info.get("image_extraction_warning").cloned()
            };
            // A note is found by its title and notebook, not by the virtual path it is stored under.
            if extra.get("source").is_some_and(|source| source == "obsidian" || source == "joplin") {
                let title = info.get("title").map(String::as_str).unwrap_or("");
                let mut place = String::new();
                for key in ["notebook", "tags"] {
                    if let Some(value) = info.get(key).filter(|value| !value.trim().is_empty()) {
                        if !place.is_empty() { place.push(' '); }
                        place.push_str(value);
                    }
                }
                store.set_name_text(file.id, title, &place)?;
            }
            if !unread { store.complete_rebuild(file.id)?; }
            store.finish(file.id, if unread { "partial" } else { "done" }, detail.as_deref(), &info)
        })?;
        let span = if later {
            format!("chunks {}–{} of {end}", read.start + 1, read.end)
        } else if unread {
            format!("{} of {end} chunks", chunks.len())
        } else {
            format!("{} chunks", chunks.len())
        };
        let text_chunks = (0..chunks.len()).filter(|index| !is_image(*index)).count();
        let keywords_only = text_chunks - worded.len();
        let mut note = span;
        if keywords_only > 0 { write!(&mut note, ", {keywords_only} for keywords only").unwrap(); }
        Ok((if unread { "partial" } else { "done" }.into(), Some(note)))
    }

    /// A code file's stretches of lines (a notebook's of cells), each embedded with the file's path in its repo as its
    /// title, and kept with its lines for keyword search and for opening at the place.
    fn code(&mut self, file: &FileRecord, code: &code::File, images: &[(usize, String, String)]) -> Result<Outcome> {
        if code.pieces.is_empty() && images.is_empty() {
            self.store.finish(file.id, "skipped", Some("no code"), &Info::from([("embedded_image_version".into(), "1".into())]))?;
            return Ok(("skipped".into(), Some("no code".into())));
        }
        // Lines that are mostly numbers and symbols (a table of constants) get keyword search only.
        let worded: Vec<usize> = (0..code.pieces.len()).filter(|index| text::has_words(&code.pieces[*index].text)).collect();
        let vectors = if worded.is_empty() {
            Vec::new()
        } else {
            let inputs: Vec<String> =
                worded.iter().map(|index| prompts::document(Some(&code.title), &code.pieces[*index].text)).collect();
            self.full_worker()?.embed_texts(&inputs)?
        };
        let vector: HashMap<usize, Vec<f32>> = worded.iter().copied().zip(vectors).collect();
        let mut image_vectors = Vec::new();
        for batch in images.chunks(self.options.image_batch_size.max(1)) {
            let paths: Vec<String> = batch.iter().map(|(_, path, _)| path.clone()).collect();
            let budget = self.options.page_budget;
            image_vectors.extend(self.full_worker()?.embed_images(&paths, budget)?);
        }
        let kind = if code.cells.is_none() { SegmentKind::Lines } else { SegmentKind::Cells };
        let store = &self.store;
        store.transaction(|| {
            for (offset, piece) in code.pieces.iter().enumerate() {
                store.add_segment(file.id, kind, Modality::Text, Some(piece.first as f64), Some(piece.last as f64),
                                  Some(&code::summary(&piece.text)), Some(&piece.text),
                                  vector.get(&offset).map(Vec::as_slice))?;
            }
            for ((cell, _, recognized), embedding) in images.iter().zip(&image_vectors) {
                if embedding.vector.is_some() || !recognized.is_empty() {
                    store.add_segment(file.id, SegmentKind::Cells, Modality::Image, Some(*cell as f64), Some(*cell as f64),
                                      Some(&excerpt(recognized, 240)), Some(recognized), embedding.vector.as_deref())?;
                }
            }
            let mut info = Info::new();
            info.insert("embedded_image_version".into(), "1".into());
            info.insert("lines".into(), code.lines.to_string());
            if let Some(cells) = code.cells {
                info.insert("cells".into(), cells.to_string());
            }
            if let Some(repo) = &code.repo {
                info.insert("repo".into(), repo.clone());
            }
            store.complete_rebuild(file.id)?;
            store.finish(file.id, "done", None, &info)
        })?;
        let size = match code.cells {
            Some(cells) => format!("{cells} cells"),
            None => format!("{} lines", code.lines),
        };
        let keywords_only = code.pieces.len() - worded.len();
        let mut note = format!("{} stretches, {size}", code.pieces.len());
        if keywords_only > 0 { write!(&mut note, ", {keywords_only} for keywords only").unwrap(); }
        Ok(("done".into(), Some(note)))
    }

    fn audio(&mut self, file: &FileRecord, pieces: &[Piece], duration: f64) -> Result<Outcome> {
        if pieces.is_empty() {
            self.store.finish(file.id, "skipped", Some("silent or shorter than 2 s"), &Info::new())?;
            return Ok(("skipped".into(), Some("silent or too short".into())));
        }
        let paths: Vec<String> = pieces.iter().map(|piece| piece.path.clone()).collect();
        let vectors = self.full_worker()?.embed_audio(&paths)?;
        let store = &self.store;
        store.transaction(|| {
            for (piece, embedding) in pieces.iter().zip(&vectors) {
                store.add_segment(file.id, SegmentKind::Audio, Modality::Audio, Some(piece.start), Some(piece.end),
                                  None, None, embedding.vector.as_deref())?;
            }
            let mut info = Info::new();
            info.insert("duration".into(), format!("{duration:.1}"));
            store.complete_rebuild(file.id)?;
            store.finish(file.id, "done", None, &info)
        })?;
        Ok(("done".into(), Some(format!("{} windows, {} s", pieces.len(), duration as i64))))
    }

    fn index_video_faces(&self, file: &FileRecord, frames: &[Piece], duration: f64) {
        if !self.options.faces || self.store.is_code() { return; }
        let settings = crate::faces::Settings::read();
        let path = Path::new(&file.path);
        if settings.kind(path) != Some(FileKind::Video) { return; }
        let result = crate::faces::Scan::open(&self.store.directory, settings)
            .and_then(|mut scan| scan.shared_video(path, frames, duration));
        if let Err(error) = result { eprintln!("Face indexing {}: {error:#}", file.path); }
    }

    fn video(&mut self, file: &FileRecord, frames: &[Piece], sound: &[Piece], duration: f64) -> Result<Outcome> {
        if frames.is_empty() && sound.is_empty() {
            self.store.finish(file.id, "skipped", Some("no frames or sound"), &Info::new())?;
            return Ok(("skipped".into(), Some("no frames or sound".into())));
        }
        let budget = self.options.frame_budget;
        let worker = self.full_worker()?;
        let frame_paths: Vec<String> = frames.iter().map(|piece| piece.path.clone()).collect();
        let frame_vectors = worker.embed_images(&frame_paths, budget)?;
        let sound_paths: Vec<String> = sound.iter().map(|piece| piece.path.clone()).collect();
        let sound_vectors = worker.embed_audio(&sound_paths)?;
        let store = &self.store;
        store.transaction(|| {
            for (frame, embedding) in frames.iter().zip(&frame_vectors) {
                store.add_segment(file.id, SegmentKind::Frame, Modality::Image, Some(frame.start), Some(frame.end),
                                  None, None, embedding.vector.as_deref())?;
            }
            for (piece, embedding) in sound.iter().zip(&sound_vectors) {
                store.add_segment(file.id, SegmentKind::Audio, Modality::Audio, Some(piece.start), Some(piece.end),
                                  None, None, embedding.vector.as_deref())?;
            }
            let mut info = Info::new();
            info.insert("duration".into(), format!("{duration:.1}"));
            info.insert("frames".into(), frames.len().to_string());
            info.insert("sound_windows".into(), sound.len().to_string());
            store.complete_rebuild(file.id)?;
            store.finish(file.id, "done", None, &info)
        })?;
        Ok((
            "done".into(),
            Some(format!("{} frames, {} sound windows, {} s", frames.len(), sound.len(), duration as i64)),
        ))
    }
}

impl Drop for Indexer {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Images and screenshots go to the model in bounded batches; other files one by one.
fn batches(queue: &[FileRecord], image_batch_size: usize) -> Vec<Vec<FileRecord>> {
    let mut batches = Vec::new();
    let mut index = 0;
    while index < queue.len() {
        let mut batch = vec![queue[index].clone()];
        if matches!(batch[0].kind, FileKind::Image | FileKind::Screenshot) {
            while index + batch.len() < queue.len()
                && batch.len() < image_batch_size.max(1)
                && queue[index + batch.len()].kind == batch[0].kind
            {
                batch.push(queue[index + batch.len()].clone());
            }
        }
        index += batch.len();
        batches.push(batch);
    }
    batches
}

fn image_warning(mut payload: Payload, warning: &str) -> Payload {
    if let Payload::Doc { info, .. } = &mut payload { info.insert("image_extraction_warning".into(), warning.into()); }
    payload
}

#[derive(Clone)]
enum DocumentImage { Archive(PathBuf, String), Local(PathBuf), Inline(Vec<u8>, String) }

/// Text chunks and images share stable positions so long files can resume in bounded batches.
fn prepare_document_units(
    units: Vec<(String, (String, String), Option<DocumentImage>)>, characters: usize,
    title: Option<String>, info: Info, job: &Job, options: &IndexOptions, folder: &Path,
    report: &mut impl FnMut(usize, usize, &'static str, usize),
) -> Payload {
    let total = units.len();
    let mut read = clamped(job.step.clone().unwrap_or(0..options.doc_step), total.min(options.max_chunks));
    let mut count = 0;
    for (offset, unit) in units[read.clone()].iter().enumerate() {
        if unit.2.is_some() { count += 1; }
        if count > 8 { read.end = read.start + offset; break; }
    }
    let mut chunks = Vec::new(); let mut images = Vec::new(); let mut locations = Vec::new();
    report(read.start, total, "chunks", options.max_chunks);
    for (offset, (text, location, source)) in units[read.clone()].iter().enumerate() {
        locations.push(location.clone());
        if let Some(source) = source {
            let raw = match source {
                DocumentImage::Archive(archive, member) => epub::image(archive, member, folder),
                DocumentImage::Local(path) => Ok(path.clone()),
                DocumentImage::Inline(bytes, ext) => {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    let path = folder.join(format!("{}.{}", uuid::Uuid::new_v4(), ext));
                    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)
                        .and_then(|mut output| output.write_all(bytes)).map(|_| path)
                        .map_err(|e| ExtractError::Unreadable(e.to_string()))
                },
            };
            let prepared = raw.and_then(|raw| {
                let result = image::prepare(&raw, 1400, 128, folder, true);
                if !matches!(source, DocumentImage::Local(..)) { let _ = std::fs::remove_file(raw); }
                result
            });
            match prepared {
                Ok(image) => { chunks.push(ocr::text(Path::new(&image.path))); images.push(Some(image.path)); }
                Err(_) => { chunks.push(String::new()); images.push(Some(String::new())); }
            }
        } else { chunks.push(text.clone()); images.push(None); }
        report(read.start + offset + 1, total, "chunks", options.max_chunks);
    }
    Payload::Doc { chunks, read, total, characters, locations: Some(locations), book_title: title, images: Some(images), info }
}

fn prepare(job: Job, options: &IndexOptions, folder: PathBuf, job_id: usize, dispatch: Option<ProgressHandle>) -> Prepared {
    let batch = job.files.clone();
    let mut prepared =
        Prepared { batch: batch.clone(), step: job.step.clone(), folder, outcomes: BTreeMap::new(), payload: Payload::Nothing };
    let path = PathBuf::from(&batch[0].path);
    let mut last_done = None::<usize>;
    let mut last_time = Instant::now();
    let mut report = |done: usize, total: usize, unit: &'static str, cap: usize| {
        let now = Instant::now();
        let processed = last_done.map(|old| done.saturating_sub(old)).unwrap_or(0);
        let seconds = (processed > 0).then(|| now.duration_since(last_time).as_secs_f64());
        last_done = Some(done);
        last_time = now;
        report_progress(&dispatch, job_id, FileProgress { path: batch[0].path.clone(), phase: "preparing", unit,
            done: Some(done.min(cap)), total: Some(total.min(cap)), limited: total > cap, processed, seconds });
    };
    let read = (|| -> std::result::Result<Payload, ExtractError> {
        if !matches!(batch[0].kind, FileKind::Image | FileKind::Screenshot) && crate::cloud_files::online_only(&path) {
            return Err(ExtractError::Unreadable("online-only cloud item; download it in OneDrive first".into()));
        }
        std::fs::create_dir_all(&prepared.folder).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
        let folder = &prepared.folder;
        Ok(match batch[0].kind {
            FileKind::Image | FileKind::Screenshot => {
                let screenshot = batch[0].kind == FileKind::Screenshot;
                let mut ready = Vec::new();
                for (slot, file) in batch.iter().enumerate() {
                    let path = Path::new(&file.path);
                    if crate::cloud_files::online_only(path) {
                        prepared.outcomes.insert(slot, ("skipped".into(), Some("online-only cloud item; download it in OneDrive first".into())));
                        continue;
                    }
                    let max_pixel = if screenshot { 1536 } else { 1024 };
                    match image::prepare(path, max_pixel, options.min_image_side, folder, screenshot) {
                        Ok(image) => {
                            let ocr = if screenshot {
                                ocr::text(if image::is_heif(path) { Path::new(&image.path) } else { path })
                            } else { String::new() };
                            ready.push(ReadyImage { slot, image, ocr });
                        }
                        Err(error @ ExtractError::TooSmall(..)) => {
                            prepared.outcomes.insert(slot, ("skipped".into(), Some(error.to_string())));
                        }
                        Err(error) => {
                            prepared.outcomes.insert(slot, ("failed".into(), Some(error.to_string())));
                        }
                    }
                }
                Payload::Images { screenshot, ready }
            }
            FileKind::Pdf => {
                // Long PDFs (books) get their first pages now and the rest after everything else.
                let mut wanted = 0..0;
                let range = |total: usize| {
                    let range = job.step.clone().unwrap_or(if total > options.big_pdf_pages {
                        0..options.pdf_step
                    } else {
                        0..options.max_pages
                    });
                    wanted = clamped(range, total.min(options.max_pages));
                    wanted.clone()
                };
                let read = if matches!(crate::rules::extension(&path).as_str(), "cbz" | "cbr" | "cb7") {
                    crate::comic::pages_with_progress(&path, range, 1400, folder, |done, total| report(done, total, "pages", options.max_pages))?
                } else if matches!(crate::rules::extension(&path).as_str(), "djvu" | "djv") {
                    crate::djvu::pages_with_progress(&path, range, options.min_page_text, 1400, folder, |done, total| report(done, total, "pages", options.max_pages))?
                } else {
                    pdf::pages_with_progress(&path, range, options.min_page_text, 1400, folder, |done, total| report(done, total, "pages", options.max_pages))?
                };
                Payload::Pdf { pages: read.pages, read: wanted, total: read.total, title: read.title }
            }
            FileKind::Doc => {
                // The chunks are cut the same way every time, so a later step goes on where the last one stopped.
                if matches!(crate::rules::extension(&path).as_str(), "epub" | "kepub") {
                    let book = epub::read(&path)?;
                    let book_title = Some(book.title);
                    // Each text chunk or referenced image is a stable unit. Only eight images are decoded per pass.
                    let mut units: Vec<(String, String, String, Option<String>)> = Vec::new();
                    let mut characters = 0;
                    for part in book.parts {
                        characters += text::length_chars(&part.text);
                        for chunk in docs::chunks(&part.text, 1800, 200, options.max_chunks + 1 - units.len()) {
                            units.push((chunk, part.title.clone(), part.href.clone(), None));
                        }
                        for image in part.images {
                            if units.len() > options.max_chunks { break; }
                            units.push((String::new(), part.title.clone(), part.href.clone(), Some(image)));
                        }
                        if units.len() > options.max_chunks { break; }
                    }
                    let mut read = clamped(job.step.clone().unwrap_or(0..options.doc_step), units.len().min(options.max_chunks));
                    let mut image_count = 0;
                    for (offset, item) in units[read.clone()].iter().enumerate() {
                        if item.3.is_some() { image_count += 1; }
                        if image_count > 8 { read.end = read.start + offset; break; }
                    }
                    let total = units.len();
                    let mut chunks = Vec::new();
                    let mut locations = Vec::new();
                    let mut images = Vec::new();
                    report(read.start, total, "chunks", options.max_chunks);
                    for (offset, (text, chapter, href, image_href)) in units[read.clone()].iter().enumerate() {
                        locations.push((chapter.clone(), href.clone()));
                        if let Some(image_href) = image_href {
                            let prepared = epub::image(&path, image_href, folder).and_then(|raw| {
                                let result = image::prepare(&raw, 1400, 128, folder, true);
                                let _ = std::fs::remove_file(raw);
                                result
                            });
                            if let Ok(image) = prepared {
                                chunks.push(ocr::text(Path::new(&image.path)));
                                images.push(Some(image.path));
                            } else {
                                chunks.push(String::new());
                                images.push(Some(String::new()));
                            }
                        } else {
                            chunks.push(text.clone());
                            images.push(None);
                        }
                        report(read.start + offset + 1, total, "chunks", options.max_chunks);
                    }
                    Payload::Doc { chunks, locations: Some(locations), images: Some(images),
                                   book_title, total, read, characters, info: Info::new() }
                } else {
                    let ext = crate::rules::extension(&path);
                    let make = |source: &Path, book: Option<&Path>, report: &mut _| -> crate::tools::Result<Payload> {
                        let text = docs::text_of(source)?;
                        let characters = text::length_chars(&text);
                        let mut units: Vec<_> = docs::chunks(&text, 1800, 200, options.max_chunks + 1).into_iter()
                            .map(|text| (text, (String::new(), String::new()), None)).collect();
                        if embedded::office_archive(&crate::rules::extension(source)) {
                            for member in embedded::office_images(source)? {
                                if units.len() > options.max_chunks { break; }
                                units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Archive(source.to_path_buf(), member))));
                            }
                        }
                        if let Some(book_path) = book {
                            for part in epub::read(book_path)?.parts {
                                for member in part.images {
                                    if units.len() > options.max_chunks { break; }
                                    units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Archive(book_path.to_path_buf(), member))));
                                }
                                if units.len() > options.max_chunks { break; }
                            }
                        }
                        let mut info = Info::new();
                        if matches!(ext.as_str(), "md" | "markdown" | "html" | "htm") {
                            let root = path.parent().unwrap_or(Path::new("/"));
                            let body = docs::read_text(&path)?;
                            let images = embedded::allowed_local_images(&body, &path, root, options);
                            for (bytes, ext) in embedded::inline_images(&body) {
                                if units.len() > options.max_chunks { break; }
                                units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Inline(bytes, ext))));
                            }
                            info.insert("attachment_fingerprint".into(), embedded::fingerprint(&images));
                            for image in images {
                                if units.len() > options.max_chunks { break; }
                                units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Local(image))));
                            }
                        }
                        Ok(prepare_document_units(units, characters, None, info, &job, options, folder, report))
                    };
                    if let Some(format) = embedded::office_format(&ext) {
                        let converted = docs::with_converted_office(&path, format, |converted| make(converted, None, &mut report));
                        if matches!(ext.as_str(), "doc" | "rtf") {
                            converted.or_else(|_| make(&path, None, &mut report).map(|p| image_warning(p, "LibreOffice could not extract embedded images")))?
                        } else { converted? }
                    } else if embedded::convertible_book(&ext) {
                        docs::with_converted_book(&path, |book| make(&path, Some(book), &mut report))
                            .or_else(|_| make(&path, None, &mut report).map(|p| image_warning(p, "Calibre could not extract embedded images")))?
                    } else { make(&path, None, &mut report)? }
                }
            }
            FileKind::Note => {
                // Obsidian notes are Markdown files; Joplin notes live in its database under a virtual path. Both are
                // chunked by heading, and the heading is kept as the place the passage opens at.
                let (parsed, source) = if joplin::is_note_path(&batch[0].path) {
                    let database = options.joplin.as_ref().ok_or_else(|| {
                        ExtractError::Unreadable("Joplin notes are configured but no database is set".into())
                    })?;
                    let id = joplin::note_id(&batch[0].path)
                        .ok_or_else(|| ExtractError::Unreadable("invalid Joplin note path".into()))?;
                    (joplin::read(database, id, options).map_err(|error| ExtractError::Unreadable(format!("{error:#}")))?, "joplin")
                } else {
                    let mut parsed = markdown::parse_file(&path).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
                    if let Some(vault) = notes::vault_for(&batch[0].path, &options.obsidian_vaults) {
                        parsed.notebook = notes::vault_place(&batch[0].path, vault);
                        if let Ok(body) = docs::read_text(&path) {
                            parsed.images = embedded::allowed_local_images(&body, &path, vault, options);
                            parsed.inline_images = embedded::inline_images(&body);
                        }
                    }
                    (parsed, "obsidian")
                };
                let characters = parsed.characters();
                let mut units = Vec::new();
                for section in &parsed.sections {
                    for chunk in docs::chunks(&section.text, 1800, 200, (options.max_chunks + 1).saturating_sub(units.len())) {
                        units.push((chunk, (section.heading.clone(), String::new()), None));
                    }
                    if units.len() > options.max_chunks { break; }
                }
                for image in &parsed.images {
                    if units.len() > options.max_chunks { break; }
                    units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Local(image.clone()))));
                }
                for (bytes, ext) in &parsed.inline_images {
                    if units.len() > options.max_chunks { break; }
                    units.push((String::new(), (String::new(), String::new()), Some(DocumentImage::Inline(bytes.clone(), ext.clone()))));
                }
                let mut info = Info::new();
                info.insert("attachment_fingerprint".into(), embedded::fingerprint(&parsed.images));
                info.insert("source".into(), source.into());
                info.insert("title".into(), parsed.title.clone());
                if !parsed.notebook.is_empty() {
                    info.insert("notebook".into(), parsed.notebook.clone());
                }
                if !parsed.tags.is_empty() {
                    info.insert("tags".into(), parsed.tags.join(" "));
                }
                if let Some(id) = joplin::note_id(&batch[0].path) {
                    info.insert("note_id".into(), id.to_string());
                }
                let title = parsed.title.clone();
                prepare_document_units(units, characters, Some(title), info, &job, options, folder, &mut report)
            }
            FileKind::Audio => {
                let (pieces, duration) = media::audio_windows(&path, options.audio_window, options.audio_hop, folder)?;
                Payload::Audio { pieces, duration }
            }
            FileKind::Video => {
                let keyframes = media::keyframes(&path, options.frame_interval, 1024, 1200, folder)?;
                let sound = if keyframes.has_audio {
                    media::audio_windows(&path, options.audio_window, options.audio_hop, folder)?.0
                } else {
                    Vec::new()
                };
                Payload::Video { frames: keyframes.frames, sound, duration: keyframes.duration }
            }
            FileKind::Code => {
                let code = code::read(&path, options)?;
                let mut images = Vec::new();
                if crate::rules::extension(&path) == "ipynb" {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    let data = std::fs::read(&path).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
                    for (cell, bytes, ext) in embedded::notebook_images(&data) {
                        let raw = folder.join(format!("{}.{}", uuid::Uuid::new_v4(), ext));
                        let written = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&raw)
                            .and_then(|mut f| f.write_all(&bytes));
                        if written.is_ok() {
                            if let Ok(image) = image::prepare(&raw, 1400, 128, folder, true) {
                                let text = ocr::text(Path::new(&image.path)); images.push((cell, image.path, text));
                            }
                        }
                        let _ = std::fs::remove_file(raw);
                    }
                }
                Payload::Code { code, images }
            },
        })
    })();
    match read {
        Ok(payload) => prepared.payload = payload,
        Err(error @ ExtractError::LeftOut(_)) => {
            prepared.outcomes.insert(0, ("skipped".into(), Some(error.to_string())));
        }
        Err(error) => {
            for slot in 0..batch.len() {
                prepared.outcomes.entry(slot).or_insert_with(|| ("failed".into(), Some(error.to_string())));
            }
        }
    }
    prepared
}
