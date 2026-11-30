//! Session activity and read-only queue snapshots for the Indexing settings page.
use std::{collections::{HashMap, HashSet, VecDeque}, path::Path, sync::{Arc, Mutex}, time::{Duration, Instant}};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

pub type Shared = Arc<Mutex<Activity>>;

/// One recent queue read for the supervisor and visible settings page.
#[derive(Clone, Default)]
pub struct QueueCache(Arc<Mutex<Option<(std::path::PathBuf, Instant, Queue)>>>);
impl QueueCache {
    pub fn recent(&self, index: &Path, age: Duration) -> Option<Queue> {
        let cache = self.0.lock().ok()?;
        let (path, time, queue) = cache.as_ref()?;
        (path == index && time.elapsed() <= age).then(|| queue.clone())
    }
    pub fn publish(&self, index: &Path, queue: Option<&Queue>) {
        if let Ok(mut cache) = self.0.lock() {
            *cache = queue.map(|queue| (index.into(), Instant::now(), queue.clone()));
        }
    }
}

// Early text-only pages are often much cheaper than the illustrated pages that follow.
// Keep a recent window instead of letting those early steps dominate a whole session.
const RATE_WINDOW: Duration = Duration::from_secs(5 * 60);
const RATE_SAMPLES: usize = 8;

#[derive(Default)]
struct Rate { samples: VecDeque<(Instant, u64, f64)> }
impl Rate {
    fn record(&mut self, now: Instant, units: u64, seconds: f64) {
        self.samples.push_back((now, units, seconds));
        while self.samples.len() > RATE_SAMPLES || self.samples.front().is_some_and(|(time, _, _)| now.saturating_duration_since(*time) > RATE_WINDOW) {
            self.samples.pop_front();
        }
    }
    fn seconds_per_unit(&self, now: Instant) -> Option<f64> {
        let (units, seconds) = self.samples.iter()
            .filter(|(time, _, _)| now.saturating_duration_since(*time) <= RATE_WINDOW)
            .fold((0u64, 0.0), |(units, seconds), (_, count, elapsed)| (units + count, seconds + elapsed));
        if units > 0 { Some(seconds / units as f64) }
        else {
            // A PDF batch can take longer than the window. Keep the last measured
            // rate until a new sample replaces it or a new helper resets it.
            self.samples.back().map(|(_, units, seconds)| seconds / *units as f64)
        }
    }
}

#[derive(Default)]
struct CompletionPace { started: Option<Instant>, completed: u64, samples: VecDeque<(Instant, u64)> }
impl CompletionPace {
    fn start(&mut self, now: Instant) { *self = Self { started: Some(now), ..Default::default() }; self.samples.push_back((now, 0)); }
    fn record(&mut self, now: Instant) {
        self.completed += 1;
        self.samples.push_back((now, self.completed));
        while self.samples.len() > 128 || (self.samples.len() > 2 && self.samples.get(1).is_some_and(|(time, _)| now.saturating_duration_since(*time) > RATE_WINDOW)) {
            self.samples.pop_front();
        }
    }
    fn seconds_per_file(&self, now: Instant) -> Option<f64> {
        let (start, before) = self.samples.front().copied()?;
        let elapsed = now.saturating_duration_since(start).as_secs_f64();
        let count = self.completed.saturating_sub(before);
        if count > 0 && elapsed > 0.0 { Some(elapsed / count as f64) }
        else {
            let elapsed = now.saturating_duration_since(self.started?).as_secs_f64();
            (self.completed > 0 && elapsed > 0.0).then(|| elapsed / self.completed as f64)
        }
    }
}

#[derive(Default)]
struct FileTiming { seconds: f64, first_unit: Option<u64>, units: u64, total: Option<u64> }

#[derive(Default)]
pub struct Activity {
    pub running: bool,
    pub current: String,
    pub current_code: bool,
    pub detail: String,
    pub recent: VecDeque<String>,
    progress: Option<FileProgress>,
    files: Rate,
    file_kinds: HashMap<String, Rate>,
    file_timings: HashMap<String, FileTiming>,
    completed_paths: HashSet<String>,
    completion_pace: CompletionPace,
    pages: Rate,
    chunks: Rate,
    preparing_pages: Rate,
    preparing_chunks: Rate,
    step: Option<Step>,
    embedding_requests: Option<(u64, u64)>,
}
struct FileProgress { done: u64, total: u64, unit: String, preparing: bool, limited: bool, committed: Option<u64> }
struct Step { started: Instant, unit: String, from: Option<u64>, prepared: u64, known_start: bool }

enum Eta {
    NotRunning, IdleNoWork, WaitingForQueue, Finishing, Learning,
    Estimate { seconds: u64, incomplete: bool, rough: bool },
}
impl Activity {
    pub fn event(&mut self, event: &Value) {
        self.event_at(event, Instant::now());
    }
    fn event_at(&mut self, event: &Value, now: Instant) {
        let kind = event.get("event").and_then(Value::as_str).unwrap_or("");
        let path = event.get("path").and_then(Value::as_str).unwrap_or("");
        let code = event.get("code").and_then(Value::as_bool).unwrap_or(false);
        let key = if code { format!("code:{path}") } else { path.into() };
        if matches!(kind, "sync" | "file_progress") && !self.running {
            // A resumed helper may have a different workload or server capacity. Learn its speed again.
            self.files = Rate::default(); self.pages = Rate::default(); self.chunks = Rate::default();
            self.preparing_pages = Rate::default(); self.preparing_chunks = Rate::default(); self.step = None;
            self.file_kinds.clear(); self.file_timings.clear(); self.completed_paths.clear(); self.completion_pace.start(now);
        }
        match kind {
            "embedding_requests" => {
                self.embedding_requests = if event.get("available").and_then(Value::as_bool) == Some(true) {
                    event.get("active").and_then(Value::as_u64).zip(event.get("limit").and_then(Value::as_u64))
                } else { None };
            }
            "sync" => { self.running = true; self.current.clear(); self.progress = None; self.step = None; self.detail = "Scanning sources…".into(); }
            "file_progress" => {
                self.running = true;
                let phase = event.get("phase").and_then(Value::as_str).unwrap_or("");
                if phase == "starting" || self.current != path || self.current_code != code || self.step.is_none() {
                    self.step = Some(Step { started: now, unit: String::new(), from: None, prepared: 0, known_start: false });
                }
                self.current = path.into();
                self.current_code = code;
                let done = event.get("done").and_then(Value::as_u64);
                let total = event.get("total").and_then(Value::as_u64);
                let unit = event.get("unit").and_then(Value::as_str).unwrap_or("");
                let processed = event.get("processed").and_then(Value::as_u64).filter(|n| *n > 0);
                let seconds = event.get("seconds").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
                if let Some(step) = &mut self.step {
                    step.unit = unit.into();
                    if let Some(done) = done {
                        if phase == "preparing" {
                            if step.from.is_none() {
                                step.from = Some(done.saturating_sub(processed.unwrap_or(0)));
                                step.known_start = processed.is_none();
                            }
                            step.prepared = done;
                        } else if phase == "indexing" { step.from = Some(done); step.known_start = true; }
                    }
                }
                if !path.is_empty() && matches!(unit, "pages" | "chunks") {
                    let timing = self.file_timings.entry(key.clone()).or_default();
                    if phase == "indexing" { if let Some(done) = done { timing.first_unit.get_or_insert(done); } }
                    if phase == "indexed" {
                        if let Some(units) = processed {
                            if let Some(done) = done { timing.first_unit.get_or_insert(done.saturating_sub(units)); }
                            timing.units += units;
                        }
                        timing.total = total;
                    }
                }
                self.progress = match (done, total) {
                    (Some(done), Some(total)) if total > 0 => Some(FileProgress {
                        done: done.min(total), total, unit: unit.into(),
                        preparing: event.get("phase").and_then(Value::as_str) == Some("preparing"),
                        limited: event.get("limited").and_then(Value::as_bool).unwrap_or(false),
                        committed: if matches!(phase, "indexed" | "indexing") { Some(done.min(total)) }
                            else { self.step.as_ref().filter(|step| step.known_start).and_then(|step| step.from) },
                    }),
                    _ => None,
                };
                if let (Some(units), Some(seconds)) = (processed, seconds) {
                    match (phase, unit) {
                        ("indexed", "pages") => self.pages.record(now, units, seconds),
                        ("indexed", "chunks") => self.chunks.record(now, units, seconds),
                        ("preparing", "pages") => self.preparing_pages.record(now, units, seconds),
                        ("preparing", "chunks") => self.preparing_chunks.record(now, units, seconds),
                        _ => {},
                    }
                }
                if phase == "indexed" { self.step = None; }
                self.detail = match (done, total) { (Some(done), Some(total)) if total > 0 => format!("{done} of {total} {unit}"), _ => "Preparing or indexing…".into() };
            }
            "file" | "rest" => {
                let state = event.get("state").and_then(Value::as_str).unwrap_or("");
                let interrupted = event.get("note").and_then(Value::as_str).is_some_and(|note| note.starts_with("stopped before"));
                self.step = None;
                if matches!(state, "done" | "partial") && !interrupted && !path.is_empty() && !self.completed_paths.contains(&key) {
                    let timing = self.file_timings.entry(key.clone()).or_default();
                    if let Some(seconds) = event.get("seconds").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0) {
                        timing.seconds += seconds;
                    }
                    if state == "done" {
                        let timing = self.file_timings.remove(&key).expect("active file timing");
                        // A final step of a file resumed halfway through is not a
                        // full-file sample. Unit rates still learn from that step.
                        let whole_file = timing.first_unit.is_none() || (timing.first_unit == Some(0) && timing.total.is_some_and(|total| timing.units >= total));
                        if whole_file && timing.seconds > 0.0 {
                            self.files.record(now, 1, timing.seconds);
                            let file_kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
                            self.file_kinds.entry(file_kind.into()).or_default().record(now, 1, timing.seconds);
                        }
                        self.completed_paths.insert(key.clone());
                        self.completion_pace.record(now);
                    }
                } else if matches!(state, "failed" | "skipped") || interrupted {
                    self.file_timings.remove(&key);
                }
                if state == "done" && !path.is_empty() {
                    self.recent.retain(|item| item != path);
                    self.recent.push_front(path.into());
                    self.recent.truncate(10);
                }
            }
            "idle" | "error" | "waiting" | "exit" => self.finish(),
            _ => {}
        }
    }
    pub fn finish(&mut self) { self.running = false; self.current.clear(); self.detail.clear(); self.progress = None; self.step = None; self.embedding_requests = None; }
    /// Short, separate rows keep the important numbers visible in narrow tray menus.
    pub fn tray_status(&self, queue: Option<&Queue>) -> String {
        let mut lines = vec![queue.and_then(Queue::completion_percent)
            .map(|percent| format!("Files indexed: {percent:.1}%"))
            .unwrap_or_else(|| "Indexing files…".into()), self.eta_summary(queue)];
        if let Some((active, limit)) = self.embedding_requests {
            lines.push(format!("Embedding: {active}/{limit}"));
        }
        if let Some(queue) = queue.filter(|queue| queue.total() > 0) {
            lines.push(format!("{}/{} files indexed", queue.done, queue.total()));
            if queue.failed > 0 || queue.skipped > 0 {
                lines.push(format!("{} failed · {} skipped", queue.failed, queue.skipped));
            }
        }
        if let Some(progress) = &self.progress {
            let label = if progress.preparing { "Preparing file" } else if progress.limited { "File limit" } else { "Current file" };
            lines.push(format!("{label}: {:.1}%", completion_percent(progress.done, progress.total)));
            let phase = if progress.preparing { "read" } else { "indexed" };
            lines.push(format!("{}/{} {} {phase}", progress.done, progress.total, progress.unit));
        } else if !self.detail.is_empty() { lines.push(self.detail.clone()); }
        if !self.current.is_empty() {
            let name = Path::new(&self.current).file_name().and_then(|name| name.to_str()).unwrap_or(&self.current);
            // A filename must never introduce extra status rows or displace the ETA.
            let name: String = name.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
            lines.push(format!("File: {name}"));
        }
        lines.join("\n")
    }
    pub fn eta(&self, queue: Option<&Queue>) -> String {
        self.eta_at(queue, Instant::now())
    }
    fn eta_at(&self, queue: Option<&Queue>, now: Instant) -> String {
        match self.estimate(queue, now) {
            Eta::NotRunning => "ETA unavailable while indexing is not running".into(),
            Eta::IdleNoWork => "No files are waiting for indexing".into(),
            Eta::WaitingForQueue => "ETA: waiting for queue information".into(),
            Eta::Finishing => "ETA: finishing current work".into(),
            Eta::Learning => "ETA: calculating after the first indexing step or timed page read".into(),
            Eta::Estimate { seconds, incomplete, rough } => {
                let duration = if seconds < 60 { "less than a minute".into() }
                    else if seconds < 3600 { format!("about {} min", (seconds + 30) / 60) }
                    else { format!("about {} hr {} min", seconds / 3600, (seconds % 3600) / 60) };
                let basis = if rough { "rough estimate using live preparation or the elapsed current step; embedding and waiting file lengths may vary" }
                    else { "based on recent completed steps; waiting file lengths may vary" };
                if incomplete { format!("Estimated time for measured work: {duration}; some remaining work is not yet estimated ({basis})") }
                else { format!("Estimated time remaining: {duration} ({basis})") }
            }
        }
    }
    fn eta_summary(&self, queue: Option<&Queue>) -> String {
        match self.estimate(queue, Instant::now()) {
            Eta::NotRunning => "ETA: waiting for indexing".into(),
            Eta::IdleNoWork => "No files waiting for indexing".into(),
            Eta::WaitingForQueue => "ETA: checking queue…".into(),
            Eta::Finishing => "ETA: finishing…".into(),
            Eta::Learning => "ETA: calculating…".into(),
            Eta::Estimate { seconds, incomplete, rough } => {
                let duration = if seconds < 60 { "<1 min".into() }
                    else if seconds < 3600 { format!("~{} min", (seconds + 30) / 60) }
                    else { format!("~{} hr {} min", seconds / 3600, (seconds % 3600) / 60) };
                let qualifier = if incomplete { " + unknown" } else if rough { " (rough)" } else { "" };
                format!("ETA: {duration}{qualifier}")
            }
        }
    }
    fn estimate(&self, queue: Option<&Queue>, now: Instant) -> Eta {
        if !self.running {
            return if queue.is_some_and(|queue| queue.remaining() == 0) {
                Eta::IdleNoWork
            } else {
                Eta::NotRunning
            };
        }
        let Some(queue) = queue else { return Eta::WaitingForQueue; };
        if queue.remaining() == 0 { return Eta::Finishing; }
        let mut seconds = 0.0;
        let mut unknown = false;
        let mut rough = false;
        let groups = queue.work_groups(self);
        let mut measured_units = Vec::new();
        // Keep pages and chunks separate: a PDF page and a text chunk can have very different costs.
        for (unit, committed, preparation) in [
            ("pages", &self.pages, &self.preparing_pages),
            ("chunks", &self.chunks, &self.preparing_chunks),
        ] {
            let units = groups.iter().filter(|group| group.unit == unit).map(|group| group.units).sum();
            if units > 0 {
                if let Some((duration, provisional)) = self.unit_estimate(unit, units, committed, preparation, now) {
                    seconds += duration; rough |= provisional;
                    measured_units.push(unit);
                }
            }
        }
        for group in &groups {
            if group.files == 0 && group.units == 0 { continue; }
            if measured_units.contains(&group.unit.as_str()) { continue; }
            if group.file_equivalents <= 0.0 { unknown = true; continue; }
            if let Some((per_file, fallback)) = self.file_estimate(&group.kind, now) {
                // This work has no measured unit rate (or no known length).
                // Charge it once, scaled by its still-unindexed file fraction.
                seconds += per_file * group.file_equivalents;
                rough |= fallback || !group.unit.is_empty() || group.partial;
            } else { unknown = true; }
        }
        if seconds <= 0.0 {
            if groups.iter().all(|group| group.files == 0 && group.units == 0) { return Eta::Finishing; }
            return Eta::Learning;
        }
        Eta::Estimate { seconds: seconds.round() as u64, incomplete: unknown, rough }
    }
    fn file_estimate(&self, kind: &str, now: Instant) -> Option<(f64, bool)> {
        if let Some(rate) = self.file_kinds.get(kind).and_then(|rate| rate.seconds_per_unit(now)) {
            return Some((rate, false));
        }
        if let Some(rate) = self.files.seconds_per_unit(now) {
            return Some((rate, !kind.is_empty()));
        }
        // Completion pace includes active wall time, model waits and preparation
        // overhead. It is a coarse fallback, not another cost added to unit work.
        self.completion_pace.seconds_per_file(now).map(|rate| (rate, true))
    }
    fn unit_estimate(&self, unit: &str, units: u64, committed: &Rate, preparation: &Rate, now: Instant) -> Option<(f64, bool)> {
        let measured = committed.seconds_per_unit(now);
        let preparing = preparation.seconds_per_unit(now);
        // Preparation is useful before the first commit, but does not yet include
        // embedding. Mark it as rough and replace it with a full-step rate later.
        let mut rate = measured.or(preparing)?;
        let mut rough = measured.is_none();
        if let Some(preparing) = preparing.filter(|preparing| *preparing > rate) { rate = preparing; rough = true; }
        let mut elapsed = 0.0;
        if let Some(step) = self.step.as_ref().filter(|step| step.unit == unit && step.known_start) {
            let prepared = step.prepared.saturating_sub(step.from.unwrap_or(step.prepared));
            // A prefetched file may first appear partway through preparation.
            // Use its elapsed batch time only once its true start offset is known.
            if prepared > 0 {
                elapsed = now.saturating_duration_since(step.started).as_secs_f64();
                let minimum = elapsed / prepared.min(units) as f64;
                if minimum > rate { rate = minimum; rough = true; }
            }
        }
        // The queue still includes uncommitted units. Deduct time already spent
        // on this step; an overrunning final batch keeps a nonzero rough estimate.
        Some(((rate * units as f64 - elapsed).max(rate), rough))
    }
}
fn completion_percent(done: u64, total: u64) -> f64 {
    let percent = done as f64 / total as f64 * 100.0;
    // Rounding must not announce 100% while some files or pages are still unfinished.
    if done < total { percent.min(99.9) } else { 100.0 }
}
#[derive(Clone, Default)]
struct WorkGroup { kind: String, unit: String, files: u64, units: u64, file_equivalents: f64, partial: bool }
#[derive(Clone)]
struct CurrentFile { path: String, code: bool, kind: String, partial: bool, unit: String, from: u64, total: u64 }
impl CurrentFile {
    fn units(&self) -> u64 { self.total.saturating_sub(self.from) }
    fn fraction(&self) -> f64 { if self.total > 0 { self.units() as f64 / self.total as f64 } else { 1.0 } }
}
fn add_work(groups: &mut Vec<WorkGroup>, kind: &str, unit: &str, files: u64, units: u64, fraction: f64, partial: bool) {
    if let Some(group) = groups.iter_mut().find(|group| group.kind == kind && group.unit == unit && group.partial == partial) {
        group.files += files; group.units += units; group.file_equivalents += fraction;
    } else { groups.push(WorkGroup { kind: kind.into(), unit: unit.into(), files, units, file_equivalents: fraction, partial }); }
}
#[derive(Clone, Default)]
pub struct Queue {
    pub done: u64, pub pending: u64, pub partial: u64, pub failed: u64, pub skipped: u64,
    pub pages_remaining: u64, pub chunks_remaining: u64, pub partial_unknown: u64, pub paths: Vec<String>,
    groups: Vec<WorkGroup>, current: Option<CurrentFile>,
}
impl Queue {
    pub fn remaining(&self) -> u64 { self.pending + self.partial }
    pub fn total(&self) -> u64 { self.done + self.remaining() + self.failed + self.skipped }
    pub fn completion_percent(&self) -> Option<f64> { (self.total() > 0).then(|| completion_percent(self.done, self.total())) }
    fn work_groups(&self, activity: &Activity) -> Vec<WorkGroup> {
        let mut groups = self.groups.clone();
        if groups.is_empty() {
            // Aggregate snapshots are also useful without per-kind database data.
            add_work(&mut groups, "", "pages", 0, self.pages_remaining, 0.0, true);
            add_work(&mut groups, "", "chunks", 0, self.chunks_remaining, 0.0, true);
            add_work(&mut groups, "", "", self.pending, 0, self.pending as f64, false);
            add_work(&mut groups, "", "", self.partial_unknown, 0, self.partial_unknown as f64, true);
        }
        if let Some(progress) = activity.progress.as_ref().filter(|progress| matches!(progress.unit.as_str(), "pages" | "chunks")) {
            let key = if activity.current_code { format!("code:{}", activity.current) } else { activity.current.clone() };
            let current = self.current.as_ref().filter(|current| current.path == activity.current && current.code == activity.current_code).cloned()
                .or_else(|| (self.groups.is_empty() && self.partial == 0 && self.pending > 0 && !activity.completed_paths.contains(&key)).then(|| CurrentFile {
                    path: activity.current.clone(), code: activity.current_code, kind: String::new(), partial: false, unit: String::new(), from: 0, total: 0,
                }));
            if let Some(current) = current {
                if let Some(group) = groups.iter_mut().find(|group| group.kind == current.kind && group.unit == current.unit && group.partial == current.partial && group.files > 0) {
                    group.files -= 1;
                    group.units = group.units.saturating_sub(current.units());
                    group.file_equivalents = (group.file_equivalents - current.fraction()).max(0.0);
                    let committed = progress.committed.unwrap_or(current.from).max(current.from).min(progress.total);
                    let remaining = progress.total - committed;
                    if remaining > 0 {
                        add_work(&mut groups, &current.kind, &progress.unit, 1, remaining, remaining as f64 / progress.total as f64, current.partial);
                    }
                }
            }
        }
        groups
    }
}
pub fn read_queue(index: &Path) -> Result<Queue, String> {
    read_queue_for(index, "", false)
}
fn read_range(info: Option<&str>) -> Option<(u64, u64)> {
    let info: Value = serde_json::from_str(info?).ok()?;
    let number = |key: &str| info.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
    match (number("read_to"), number("read_end")) { (Some(from), Some(to)) if to > from => Some((from, to)), _ => None }
}
pub fn read_queue_for(index: &Path, current: &str, current_code: bool) -> Result<Queue, String> {
    let mut queue = Queue::default();
    for file in ["index.sqlite", "code.sqlite"] {
        let path = index.join(file);
        if !path.is_file() { continue; }
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
        connection.busy_timeout(Duration::from_secs(2)).map_err(|e| e.to_string())?;
        // Counts, lengths and the active file must describe the same snapshot.
        let db = connection.unchecked_transaction().map_err(|e| e.to_string())?;
        let mut counts = db.prepare("SELECT state, kind, count(*) FROM files WHERE state IN ('done', 'pending', 'partial', 'failed', 'skipped') GROUP BY state, kind").map_err(|e| e.to_string())?;
        let rows = counts.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, u64>(2)?))).map_err(|e| e.to_string())?;
        for row in rows {
            let (state, kind, count) = row.map_err(|e| e.to_string())?;
            match state.as_str() {
                "done" => queue.done += count,
                "pending" => { queue.pending += count; add_work(&mut queue.groups, &kind, "", count, 0, count as f64, false); }
                "partial" => queue.partial += count, "failed" => queue.failed += count, "skipped" => queue.skipped += count, _ => {}
            }
        }
        let mut partial = db.prepare("SELECT kind, info FROM files WHERE state = 'partial'").map_err(|e| e.to_string())?;
        let rows = partial.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))).map_err(|e| e.to_string())?;
        for row in rows {
            let (kind, info) = row.map_err(|e| e.to_string())?;
            match read_range(info.as_deref()) {
                Some((from, to)) => {
                    if kind == "pdf" { queue.pages_remaining += to - from; }
                    else { queue.chunks_remaining += to - from; }
                    add_work(&mut queue.groups, &kind, if kind == "pdf" { "pages" } else { "chunks" }, 1, to - from, (to - from) as f64 / to as f64, true);
                }
                None => { queue.partial_unknown += 1; add_work(&mut queue.groups, &kind, "", 1, 0, 1.0, true); }
            }
        }
        if !current.is_empty() && (file == "code.sqlite") == current_code {
            let row = db.query_row("SELECT state, kind, info FROM files WHERE path = ?1 AND state IN ('pending','partial')", [current], |row|
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?))).optional().map_err(|e| e.to_string())?;
            if let Some((state, kind, info)) = row {
                let range = (state == "partial").then(|| read_range(info.as_deref())).flatten();
                let (from, total) = range.unwrap_or((0, 0));
                let unit = if range.is_some() { if kind == "pdf" { "pages" } else { "chunks" } } else { "" };
                queue.current = Some(CurrentFile { path: current.into(), code: current_code, kind, partial: state == "partial", unit: unit.into(), from, total });
            }
        }
        let mut paths = db.prepare("SELECT path FROM files WHERE state IN ('pending', 'partial') ORDER BY CASE state WHEN 'partial' THEN 0 ELSE 1 END, mtime DESC LIMIT 50").map_err(|e| e.to_string())?;
        for path in paths.query_map([], |row| row.get::<_, String>(0)).map_err(|e| e.to_string())? { if queue.paths.len() < 50 { queue.paths.push(path.map_err(|e| e.to_string())?); } }
    }
    Ok(queue)
}

#[cfg(test)]
mod tests {
    #[test]
    fn queue_cache_never_crosses_index_paths_or_reuses_expired_or_failed_reads() {
        let cache = super::QueueCache::default();
        let index = std::path::Path::new("/one");
        cache.publish(index, Some(&super::Queue { pending: 7, ..Default::default() }));
        assert_eq!(cache.recent(index, std::time::Duration::from_secs(4)).unwrap().pending, 7);
        assert!(cache.recent(std::path::Path::new("/two"), std::time::Duration::from_secs(4)).is_none());
        cache.0.lock().unwrap().as_mut().unwrap().1 = std::time::Instant::now() - std::time::Duration::from_secs(10);
        assert!(cache.recent(index, std::time::Duration::from_secs(4)).is_none());
        cache.publish(index, None);
        assert!(cache.recent(index, std::time::Duration::MAX).is_none());
    }

    use super::*;
    use serde_json::json;
    fn seconds(activity: &Activity, queue: &Queue, now: Instant) -> (u64, bool, bool) {
        match activity.estimate(Some(queue), now) {
            Eta::Estimate { seconds, incomplete, rough } => (seconds, incomplete, rough),
            _ => panic!("expected a numeric estimate: {}", activity.eta_at(Some(queue), now)),
        }
    }
    #[test]
    fn combines_file_page_and_chunk_times_once_and_excludes_completed_work() {
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"sync"}), now);
        activity.event_at(&json!({"event":"file","path":"/sample.png","kind":"image","state":"done","seconds":8}), now);
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","unit":"pages","processed":30,"seconds":60}), now);
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","unit":"chunks","processed":20,"seconds":60}), now);
        let mut queue = Queue { done: 100, pending: 2, partial: 2, pages_remaining: 30, chunks_remaining: 20, groups: vec![
            WorkGroup { kind:"image".into(), files:2, file_equivalents:2.0, ..Default::default() },
            WorkGroup { kind:"pdf".into(), unit:"pages".into(), files:1, units:30, file_equivalents:0.5, partial:true },
            WorkGroup { kind:"note".into(), unit:"chunks".into(), files:1, units:20, file_equivalents:0.5, partial:true },
        ], ..Default::default() };
        // 2 files × 8 sec + 30 pages × 2 sec + 20 chunks × 3 sec.
        assert_eq!(seconds(&activity, &queue, now), (136, false, false));
        queue.done = 10_000;
        assert_eq!(seconds(&activity, &queue, now).0, 136, "previously indexed files must not inflate this session's elapsed rate");
        queue.groups[0].files = 1; queue.groups[0].file_equivalents = 1.0; queue.pending = 1;
        assert_eq!(seconds(&activity, &queue, now).0, 128, "finishing a file removes its remaining cost");
    }
    #[test]
    fn whole_file_timings_accumulate_partial_steps_and_include_the_later_pass() {
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"sync"}), now);
        for (i, elapsed) in [(1, 10), (2, 20), (3, 30)] {
            activity.event_at(&json!({"event":"file_progress","phase":"indexed","path":"/book.pdf","unit":"pages","done":i*10,"total":30,"processed":10,"seconds":elapsed}), now);
            activity.event_at(&json!({"event":if i==1 {"file"} else {"rest"},"path":"/book.pdf","kind":"pdf","state":if i==3 {"done"} else {"partial"},"seconds":elapsed}), now);
            if i < 3 { assert!(activity.files.seconds_per_unit(now).is_none(), "a partial step is not a completed file"); }
        }
        assert_eq!(activity.file_estimate("pdf", now), Some((60.0, false)));
        assert_eq!(activity.completion_pace.completed, 1);
        activity.event_at(&json!({"event":"rest","path":"/book.pdf","kind":"pdf","state":"done","seconds":30}), now);
        assert_eq!(activity.file_estimate("pdf", now), Some((60.0, false)), "a duplicate completion must not add a second sample");
        assert_eq!(activity.completion_pace.completed, 1);
    }
    #[test]
    fn per_file_rates_keep_file_kinds_separate_and_scale_partial_completion() {
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"sync"}), now);
        activity.event_at(&json!({"event":"file","path":"/image","kind":"image","state":"done","seconds":4}), now);
        activity.event_at(&json!({"event":"rest","path":"/doc","kind":"doc","state":"done","seconds":100}), now);
        let queue = Queue { pending: 2, partial: 1, chunks_remaining: 40, groups:vec![
            WorkGroup { kind:"image".into(), files:2, file_equivalents:2.0, ..Default::default() },
            WorkGroup { kind:"doc".into(), unit:"chunks".into(), files:1, units:40, file_equivalents:0.4, partial:true },
        ], ..Default::default() };
        // No chunk rate yet: 40% of a measured full document, plus two images.
        assert_eq!(seconds(&activity, &queue, now), (48, false, true));
    }
    #[test]
    fn observed_completion_pace_is_a_fallback_and_resumed_tails_are_not_full_files() {
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"sync"}), now);
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","path":"/tail.pdf","unit":"pages","done":100,"total":100,"processed":20,"seconds":5}), now + Duration::from_secs(10));
        activity.event_at(&json!({"event":"rest","path":"/tail.pdf","kind":"pdf","state":"done","seconds":5}), now + Duration::from_secs(10));
        assert!(activity.files.seconds_per_unit(now).is_none(), "five seconds for a resumed tail cannot stand for the whole PDF");
        activity.event_at(&json!({"event":"file","path":"/without-timing","state":"done"}), now + Duration::from_secs(20));
        let queue = Queue { pending:3, done:5000, ..Default::default() };
        // Two actual completions in 20 active seconds: 10 sec/file × 3 files.
        assert_eq!(seconds(&activity, &queue, now + Duration::from_secs(20)), (30, false, true));
        assert_eq!(seconds(&activity, &queue, now + Duration::from_secs(40)).0, 60, "pace accounts for time spent without another completion");
        activity.event_at(&json!({"event":"error"}), now + Duration::from_secs(40));
        activity.event_at(&json!({"event":"sync"}), now + Duration::from_secs(50));
        assert!(matches!(activity.estimate(Some(&queue), now + Duration::from_secs(50)), Eta::Learning), "a new helper starts a new rate observation");
    }
    #[test]
    fn failed_skipped_and_interrupted_work_do_not_train_successful_file_rates() {
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"sync"}), now);
        for state in ["failed", "skipped", "done"] {
            activity.event_at(&json!({"event":"file","path":format!("/{state}"),"kind":"image","state":state,"seconds":60,"note":"stopped before embedding"}), now + Duration::from_secs(60));
        }
        assert!(activity.file_estimate("image", now + Duration::from_secs(60)).is_none());
        assert_eq!(activity.completion_pace.completed, 0);
    }
    #[test]
    fn live_file_lengths_in_mixed_queues_replace_file_fallbacks_without_double_counting() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("index.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT, state TEXT, mtime REAL, kind TEXT, info TEXT);
            INSERT INTO files VALUES('/new','pending',1,'pdf',NULL),
            ('/old','partial',1,'pdf','{\"read_to\":10,\"read_end\":100}'),
            ('/note','partial',1,'note','{\"read_to\":5,\"read_end\":25}');").unwrap();
        let queue = read_queue_for(dir.path(), "/new", false).unwrap();
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","unit":"pages","processed":1,"seconds":1}), now);
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","unit":"chunks","processed":1,"seconds":2}), now);
        activity.event_at(&json!({"event":"file_progress","phase":"preparing","path":"/new","unit":"pages","done":50,"total":60,"processed":1,"seconds":1}), now);
        // Preparation is not committed: all 60 new pages + 90 old pages + 20 chunks.
        assert_eq!(seconds(&activity, &queue, now), (190, false, false));
        activity.event_at(&json!({"event":"file_progress","phase":"indexed","path":"/new","unit":"pages","done":30,"total":60,"processed":30,"seconds":30}), now);
        assert_eq!(seconds(&activity, &queue, now).0, 160, "subtract a new commit even before the queue snapshot refreshes");
    }
    #[test]
    fn active_code_index_offsets_do_not_replace_the_main_index_for_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["index.sqlite", "code.sqlite"] {
            let db = Connection::open(dir.path().join(file)).unwrap();
            db.execute_batch("CREATE TABLE files(path TEXT, state TEXT, mtime REAL, kind TEXT, info TEXT);
                INSERT INTO files VALUES('/same','partial',1,'doc','{\"read_to\":10,\"read_end\":50}');").unwrap();
        }
        let queue = read_queue_for(dir.path(), "/same", true).unwrap();
        let now = Instant::now();
        let mut activity = Activity::default();
        activity.event_at(&json!({"event":"file_progress","code":true,"phase":"indexed","path":"/same","unit":"chunks","done":20,"total":50,"processed":10,"seconds":10}), now);
        assert_eq!(seconds(&activity, &queue, now).0, 70, "40 main-index chunks plus 30 code-index chunks");
    }
    #[test]
    fn tray_summary_separates_overall_file_completion_from_current_file_progress() {
        let mut activity = Activity::default();
        let queue = Queue { done: 6, partial: 2, pages_remaining: 60, ..Default::default() };
        activity.event(&json!({"event":"file_progress", "phase":"indexed", "path":"/books/Example.pdf",
            "unit":"pages", "done":2, "total":5, "processed":2, "seconds":4}));
        let status = activity.tray_status(Some(&queue));
        assert_eq!(status.lines().collect::<Vec<_>>(), [
            "Files indexed: 75.0%", "ETA: ~2 min", "6/8 files indexed",
            "Current file: 40.0%", "2/5 pages indexed", "File: Example.pdf",
        ]);
        activity.event(&json!({"event":"file_progress", "phase":"starting", "path":"/next"}));
        assert!(!activity.tray_status(Some(&queue)).contains("40.0%"), "a new file clears the old percentage");
    }

    #[test]
    fn tray_shows_live_http_embedding_requests_and_clears_stale_counts() {
        let mut activity = Activity::default();
        activity.event(&json!({"event":"embedding_requests", "available":true, "active":0, "limit":20}));
        assert!(activity.tray_status(None).contains("Embedding: 0/20"));
        activity.event(&json!({"event":"sync"}));
        activity.event(&json!({"event":"embedding_requests", "available":true, "active":12, "limit":20}));
        assert!(activity.tray_status(None).contains("Embedding: 12/20"));
        activity.event(&json!({"event":"embedding_requests", "available":false}));
        assert!(!activity.tray_status(None).contains("Embedding:"));
        activity.event(&json!({"event":"embedding_requests", "available":true, "active":3, "limit":20}));
        activity.finish();
        assert!(!activity.tray_status(None).contains("Embedding:"));
    }

    #[test]
    fn tray_summary_identifies_preparation_limits_unknown_work_and_empty_queues() {
        let mut activity = Activity::default();
        activity.event(&json!({"event":"sync"}));
        assert!(activity.tray_status(None).starts_with("Indexing files…\nETA: checking queue…"));
        assert!(!activity.tray_status(Some(&Queue::default())).contains("100.0%"));
        let queue = Queue { pending: 1, partial: 1, pages_remaining: 60, ..Default::default() };
        activity.event(&json!({"event":"file_progress", "phase":"preparing", "path":"/book.pdf", "unit":"pages", "done":2, "total":5}));
        let preparing = activity.tray_status(Some(&queue));
        assert!(preparing.contains("Preparing file: 40.0%\n2/5 pages read"));
        assert!(preparing.contains("ETA: calculating…"));
        activity.event(&json!({"event":"file_progress", "phase":"indexed", "path":"/book.pdf", "unit":"pages", "done":5, "total":5, "limited":true, "processed":5, "seconds":10}));
        let limited = activity.tray_status(Some(&queue));
        assert!(limited.contains("File limit: 100.0%"));
        assert!(limited.contains("ETA: ~2 min + unknown"));
        assert!(limited.starts_with("Files indexed: 0.0%"));
    }

    #[test]
    fn completion_does_not_count_partial_failed_or_skipped_files_as_indexed_or_round_up_early() {
        let queue = Queue { done: 75, pending: 10, partial: 5, failed: 5, skipped: 5, ..Default::default() };
        assert_eq!(queue.total(), 100);
        assert_eq!(queue.completion_percent(), Some(75.0));
        assert_eq!(Queue::default().completion_percent(), None);
        assert_eq!(completion_percent(99999, 100000), 99.9);
        assert_eq!(completion_percent(100000, 100000), 100.0);
        let activity = Activity::default();
        assert!(activity.tray_status(Some(&queue)).contains("5 failed · 5 skipped"));
    }

    #[test]
    fn idle_empty_queue_is_clear_even_with_skipped_or_failed_files() {
        let mut activity = Activity::default();
        let queue = Queue { done: 4552, skipped: 6, ..Default::default() };
        assert_eq!(activity.eta(Some(&queue)), "No files are waiting for indexing");
        let summary = activity.tray_status(Some(&queue));
        assert!(summary.contains("Files indexed: 99.9%"));
        assert!(summary.contains("No files waiting for indexing"));
        assert!(summary.contains("0 failed · 6 skipped"));
        let failed = Queue { failed: 1, ..Default::default() };
        assert_eq!(activity.eta(Some(&failed)), "No files are waiting for indexing");
        let pending = Queue { pending: 1, ..Default::default() };
        assert_eq!(activity.eta(Some(&pending)), "ETA unavailable while indexing is not running");
        assert_eq!(activity.eta(None), "ETA unavailable while indexing is not running");
        activity.event(&json!({"event":"sync"}));
        assert_eq!(activity.eta(Some(&queue)), "ETA: finishing current work");
    }
    #[test]
    fn eta_adapts_when_cheap_early_pages_are_followed_by_slow_pages() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 10, pages_remaining: 300, ..Default::default() };
        // A large set of quick text-only pages must not hide the cost of later illustrated pages.
        for _ in 0..100 {
            activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":3}), now);
        }
        for _ in 0..8 {
            activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":90}), now);
        }
        assert!(activity.eta_at(Some(&queue), now).contains("about 15 min"));
    }
    #[test]
    fn eta_stays_numeric_and_adapts_during_a_long_uncommitted_step() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 10, pages_remaining: 3000, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":3}), now);
        assert!(activity.eta_at(Some(&queue), now).contains("about 5 min"));
        activity.event_at(&json!({"event":"file_progress", "phase":"starting", "path":"/slow.pdf"}), now);
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/slow.pdf", "unit":"pages", "done":0, "total":30}), now);
        let later = now + Duration::from_secs(125);
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/slow.pdf", "unit":"pages", "done":10, "total":30}), later);
        let adjusted = activity.eta_at(Some(&queue), later);
        assert!(adjusted.contains("time remaining") && adjusted.contains("rough estimate"));
        assert!(!adjusted.contains("about 5 min") && !adjusted.contains("recalculating"));
        let much_later = now + Duration::from_secs(10 * 60);
        let ongoing = activity.eta_at(Some(&queue), much_later);
        assert!(ongoing.contains("time remaining") && ongoing.contains("rough estimate"));
        assert_ne!(ongoing, adjusted, "an overrunning step must update the estimate instead of freezing it");
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":125}), later);
        let updated = activity.eta_at(Some(&queue), later);
        assert!(updated.contains("time remaining"));
        assert!(!updated.contains("about 5 min"));
    }
    #[test]
    fn last_measured_rate_survives_a_batch_longer_than_the_sample_window() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 1, pages_remaining: 3000, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":3}), now);
        let later = now + RATE_WINDOW + Duration::from_secs(60);
        assert!(activity.eta_at(Some(&queue), later).contains("about 5 min"));
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":30}), later);
        assert!(activity.eta_at(Some(&queue), later).contains("about 50 min"));
    }
    #[test]
    fn late_prefetch_progress_does_not_treat_the_last_observed_page_as_the_entire_batch() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 1, pages_remaining: 3000, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":30}), now);
        activity.event_at(&json!({"event":"file_progress", "phase":"starting", "path":"/prefetched.pdf"}), now);
        // Prefetching retained only its latest event; earlier pages were prepared
        // while another file was active, so the real batch offset is not known yet.
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/prefetched.pdf", "unit":"pages", "done":149, "total":308, "processed":1, "seconds":1}), now);
        let later = now + Duration::from_secs(125);
        assert!(activity.eta_at(Some(&queue), later).contains("about 50 min"));
        let pending = Queue { pending: 1, ..Default::default() };
        assert!(activity.eta_at(Some(&pending), later).contains("about 5 min"), "all pages of a pending file still need indexing, including prefetched pages");
        activity.event_at(&json!({"event":"file_progress", "phase":"indexing", "path":"/prefetched.pdf", "unit":"pages", "done":120, "total":308}), later);
        assert!(activity.eta_at(Some(&queue), later).contains("rough estimate"));
    }
    #[test]
    fn live_preparation_gives_a_rough_eta_before_the_first_committed_batch() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 1, pages_remaining: 60, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/slow.pdf", "unit":"pages", "done":0, "total":60}), now);
        let later = now + Duration::from_secs(90);
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/slow.pdf", "unit":"pages", "done":10, "total":60, "processed":10, "seconds":90}), later);
        let eta = activity.eta_at(Some(&queue), later);
        assert!(eta.contains("about 8 min") && eta.contains("rough estimate"), "{eta}");
        assert!(!eta.contains("calculating"));
        activity.event_at(&json!({"event":"file_progress", "phase":"indexing", "path":"/slow.pdf", "unit":"pages", "done":0, "total":60}), later);
        let embedding = activity.eta_at(Some(&queue), later + Duration::from_secs(600));
        assert!(embedding.contains("time remaining") && embedding.contains("rough estimate"));
        assert_ne!(eta, embedding);
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "path":"/slow.pdf", "unit":"pages", "done":10, "total":60, "processed":10, "seconds":600}), later + Duration::from_secs(600));
        assert!(!activity.eta_at(Some(&queue), later + Duration::from_secs(600)).contains("rough estimate"));
    }
    #[test]
    fn first_pending_file_uses_its_live_length_before_it_enters_the_partial_queue() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { pending: 1, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/new.pdf", "unit":"pages", "done":0, "total":60}), now);
        let later = now + Duration::from_secs(30);
        activity.event_at(&json!({"event":"file_progress", "phase":"preparing", "path":"/new.pdf", "unit":"pages", "done":10, "total":60, "processed":10, "seconds":30}), later);
        let eta = activity.eta_at(Some(&queue), later);
        assert!(eta.contains("about 3 min") && eta.contains("rough estimate"), "{eta}");
        assert!(!eta.contains("not yet estimated"), "the current file must not also count as an unknown pending file");
        let more = Queue { pending: 2, ..Default::default() };
        assert!(activity.eta_at(Some(&more), later).contains("some remaining work is not yet estimated"));
    }
    #[test]
    fn eta_relearns_after_a_helper_restart_instead_of_reusing_old_speed() {
        let mut activity = Activity::default();
        let now = Instant::now();
        let queue = Queue { partial: 10, pages_remaining: 3000, ..Default::default() };
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":3}), now);
        assert!(activity.eta_at(Some(&queue), now).contains("about 5 min"));
        activity.event_at(&json!({"event":"error"}), now);
        let later = now + Duration::from_secs(61);
        activity.event_at(&json!({"event":"sync"}), later);
        assert!(activity.eta_at(Some(&queue), later).contains("first indexing step"));
        activity.event_at(&json!({"event":"file_progress", "phase":"indexed", "unit":"pages", "processed":30, "seconds":30}), later);
        assert!(activity.eta_at(Some(&queue), later).contains("about 50 min"));
    }
    #[test]
    fn tracks_only_completed_files_and_limits_history() {
        let mut a = Activity::default();
        a.event(&json!({"event":"file_progress", "path":"/active", "done":1, "total":4, "unit":"pages"}));
        assert_eq!(a.current, "/active");
        a.event(&json!({"event":"file", "path":"/partial", "state":"partial"}));
        for i in 0..12 { a.event(&json!({"event":"file", "path":format!("/{i}"), "state":"done", "seconds":2})); }
        assert_eq!(a.recent.len(), 10); assert_eq!(a.recent[0], "/11");
        assert!(a.eta(Some(&Queue { pending: 60, ..Default::default() })).contains("2 min"));
        a.event(&json!({"event":"idle"})); assert!(!a.running); assert!(a.current.is_empty());
    }
    #[test]
    fn eta_uses_committed_partial_steps_and_identifies_unmeasured_work() {
        let mut activity = Activity::default();
        let queue = Queue { partial: 2, chunks_remaining: 100, pages_remaining: 20, ..Default::default() };
        activity.event(&json!({"event":"file_progress", "phase":"indexed", "path":"joplin://notes/one", "unit":"chunks", "processed":10, "seconds":20}));
        activity.event(&json!({"event":"file", "path":"joplin://notes/one", "state":"partial", "seconds":20}));
        assert!(activity.recent.is_empty());
        let partial_eta = activity.eta(Some(&queue));
        assert!(partial_eta.contains("measured work: about 3 min"));
        assert!(partial_eta.contains("some remaining work is not yet estimated"));
        activity.event(&json!({"event":"file_progress", "phase":"indexed", "path":"/book.pdf", "unit":"pages", "processed":10, "seconds":100}));
        assert!(activity.eta(Some(&queue)).contains("about 7 min"));
    }
    #[test]
    fn eta_waits_for_a_queue_and_a_successful_sample() {
        let mut activity = Activity::default();
        activity.event(&json!({"event":"file_progress", "phase":"indexing", "path":"/note", "unit":"chunks", "done":10, "total":40}));
        assert!(activity.eta(None).contains("queue information"));
        let queue = Queue { partial: 1, chunks_remaining: 30, ..Default::default() };
        assert!(activity.eta(Some(&queue)).contains("first indexing step"));
        activity.event(&json!({"event":"file_progress", "phase":"indexed", "unit":"chunks", "processed":10, "seconds":30}));
        assert!(activity.eta(Some(&queue)).contains("about 2 min"));
        activity.finish();
        assert!(activity.eta(Some(&queue)).contains("not running"));
    }
    #[test]
    fn queue_combines_main_and_code_without_counting_failures_as_remaining() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["index.sqlite", "code.sqlite"] {
            let db = Connection::open(dir.path().join(name)).unwrap();
            db.execute_batch("CREATE TABLE files(path TEXT, state TEXT, mtime REAL, kind TEXT, info TEXT); INSERT INTO files VALUES('/pending','pending',1,'note',NULL),('/partial','partial',2,'note','{\"read_to\":\"10\",\"read_end\":\"50\"}'),('/failed','failed',3,'note',NULL),('/done','done',4,'note',NULL);").unwrap();
        }
        let queue = read_queue(dir.path()).unwrap();
        assert_eq!((queue.remaining(), queue.failed, queue.paths.len()), (4, 2, 4));
        assert_eq!(queue.chunks_remaining, 80);
        assert_eq!((queue.done, queue.total(), queue.completion_percent()), (2, 8, Some(25.0)));
    }

    #[test]
    fn queue_is_read_only_bounded_and_handles_unknown_partial_lengths() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_queue(dir.path()).unwrap().remaining(), 0);
        assert!(!dir.path().join("index.sqlite").exists());
        let path = dir.path().join("index.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT, state TEXT, mtime REAL, kind TEXT, info TEXT)").unwrap();
        for i in 0..60 {
            db.execute("INSERT INTO files VALUES(?1, 'pending', ?2, 'doc', NULL)", rusqlite::params![format!("/pending/{i}"), i]).unwrap();
        }
        for (kind, info) in [
            ("pdf", Some(r#"{"read_to":2,"read_end":12}"#)),
            ("doc", Some(r#"{"read_to":"4","read_end":"14"}"#)),
            ("pdf", Some("not JSON")),
            ("pdf", Some(r#"{"read_to":9,"read_end":3}"#)),
            ("doc", None),
        ] {
            db.execute("INSERT INTO files VALUES('/partial', 'partial', 100, ?1, ?2)", rusqlite::params![kind, info]).unwrap();
        }
        db.execute_batch("INSERT INTO files VALUES('/skipped','skipped',101,'doc',NULL)").unwrap();
        drop(db);
        let queue = read_queue(dir.path()).unwrap();
        assert_eq!((queue.pending, queue.partial, queue.skipped), (60, 5, 1));
        assert_eq!((queue.pages_remaining, queue.chunks_remaining, queue.partial_unknown), (10, 10, 3));
        assert_eq!(queue.paths.len(), 50);
        assert_eq!(queue.paths[0], "/partial");
        assert!(!dir.path().join("code.sqlite").exists());
        std::fs::write(dir.path().join("code.sqlite"), "corrupt database").unwrap();
        assert!(read_queue(dir.path()).is_err());
    }

    #[test]
    fn activity_lifecycle_and_eta_distinguish_preparation_commits_and_terminal_events() {
        let mut activity = Activity::default();
        activity.event(&json!({"event":"sync"}));
        assert!(activity.running);
        assert_eq!(activity.detail, "Scanning sources…");
        assert!(activity.eta(Some(&Queue::default())).contains("finishing"));
        for seconds in [0.0, -1.0] {
            activity.event(&json!({"event":"file_progress","phase":"indexed","unit":"pages","processed":3,"seconds":seconds}));
        }
        activity.event(&json!({"event":"file_progress","phase":"preparing","unit":"pages","processed":3,"seconds":10}));
        activity.event(&json!({"event":"file_progress","phase":"indexed","unit":"unknown","processed":3,"seconds":10}));
        let pages = Queue { partial:1, pages_remaining:1, ..Default::default() };
        assert!(activity.eta(Some(&pages)).contains("rough estimate"));
        activity.event(&json!({"event":"file_progress","phase":"indexed","unit":"pages","processed":1,"seconds":30}));
        assert!(activity.eta(Some(&pages)).contains("less than a minute"));
        let hours = Queue { partial:1, pages_remaining:200, ..Default::default() };
        assert!(activity.eta(Some(&hours)).contains("hr"));
        activity.event(&json!({"event":"file","state":"done","path":"/same","seconds":3}));
        activity.event(&json!({"event":"rest","state":"done","path":"/other","seconds":500}));
        activity.event(&json!({"event":"rest","state":"done","path":"/same","seconds":500}));
        assert_eq!(activity.recent.iter().map(String::as_str).collect::<Vec<_>>(), ["/same", "/other"]);
        let pending = Queue { pending:2, ..Default::default() };
        assert!(activity.eta(Some(&pending)).contains("about 8 min"), "completed files in the later pass must contribute their full timing too");
        activity.event(&json!({"event":"unrecognized"}));
        assert!(activity.running);
        for event in ["idle", "error", "waiting", "exit"] {
            activity.event(&json!({"event":"sync"}));
            activity.event(&json!({"event":event}));
            assert!(!activity.running);
            assert!(activity.current.is_empty() && activity.detail.is_empty());
        }
    }
}
