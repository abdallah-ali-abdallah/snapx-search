//! Persistent query history for the launcher: the queries the user acted on or hid, newest first.
//!
//! The file is local and private to the user. Entries are bounded, ordinary query repeats move to the top,
//! and a malformed file starts an empty history.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Enough previous queries to browse, without keeping an unbounded record of everything typed.
const MAX_ENTRIES: usize = 200;
const MAX_FILE_BYTES: usize = 32_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub query: String,
    /// The mode the query was used in: `all`, `pdf`, `agent`, `clipboard`, and so on.
    pub mode: String,
    /// Unix seconds; zero when an older file omitted it.
    #[serde(default)]
    pub at: i64,
    /// Stable identity for a saved run; older query-only entries have no ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Preserved legacy result data from earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Versioned file-search context; independent of preserved legacy result data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<serde_json::Value>,
    /// Number of visits using this query, including a viewed query on dismissal.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub uses: u32,
}

fn is_zero(value: &u32) -> bool { *value == 0 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Selection {
    query: String,
    mode: String,
    target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<serde_json::Value>,
    count: u32,
    at: i64,
}

/// An opened item, independent of the query or filter used to find it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recent {
    pub category: String,
    pub id: String,
    #[serde(default)]
    pub info: serde_json::Value,
    pub at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    selections: Vec<Selection>,
    #[serde(default)]
    pub recents: Vec<Recent>,
}

impl History {
    /// `$XDG_DATA_HOME/snapx/history.json`, normally `~/.local/share/snapx/history.json`.
    pub fn path() -> PathBuf {
        crate::paths::support().join("history.json")
    }

    pub fn load_default() -> Self {
        Self::load(&Self::path())
    }

    /// A missing, unreadable, oversized or malformed file is an empty history.
    pub fn load(path: &Path) -> Self {
        let Ok(metadata) = fs::metadata(path) else { return Self::default() };
        if metadata.len() > MAX_FILE_BYTES as u64 {
            return Self::default();
        }
        let Ok(bytes) = fs::read(path) else { return Self::default() };
        let mut history: Self = serde_json::from_slice(&bytes).unwrap_or_default();
        history.entries.retain(|entry| !entry.query.trim().is_empty() || entry.context.is_some());
        history.entries.truncate(MAX_ENTRIES);
        history.selections.truncate(500);
        history.recents.truncate(500);
        history
    }

    pub fn save_default(&self) -> io::Result<()> {
        self.save(&Self::path())
    }

    /// Move an opened item to the front, regardless of the query that opened it.
    pub fn record_recent(&mut self, category: &str, id: &str, info: serde_json::Value) {
        if category.is_empty() || id.is_empty() { return; }
        self.recents.retain(|item| !(item.id == id && (item.category == category || (item.category != "local_note" && category != "local_note"))));
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis().min(i64::MAX as u128) as i64).unwrap_or(0);
        self.recents.insert(0, Recent { category: category.into(), id: id.into(), info, at });
        self.recents.truncate(500);
    }

    /// Write atomically: a private sibling file, fsync, then rename over the old history.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "history is too large"));
        }
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "history path has no file name"))?;
        let mut temporary = path.to_path_buf();
        temporary.set_file_name(format!(".{}.{}.tmp", name.to_string_lossy(), uuid::Uuid::new_v4()));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    /// Add a query at the top, preserving any legacy saved results.
    pub fn record(&mut self, query: &str, mode: &str) {
        self.record_context(query, mode, None);
    }

    pub fn record_context(&mut self, query: &str, mode: &str, context: Option<&serde_json::Value>) {
        let query = query.trim();
        if query.is_empty() && context.is_none() {
            return;
        }
        let mode = mode.trim().to_ascii_lowercase();
        let mode = if mode.is_empty() { "all".to_string() } else { mode };
        // Recording a query on dismissal must never overwrite completed research.
        if self.entries.iter().any(|entry| entry.result.is_some()
            && entry.query.eq_ignore_ascii_case(query) && entry.mode.eq_ignore_ascii_case(&mode) && entry.context.as_ref() == context) {
            return;
        }
        let existing = self.entries.iter().find(|entry| entry.query.eq_ignore_ascii_case(query) && entry.mode.eq_ignore_ascii_case(&mode) && entry.context.as_ref() == context);
        let uses = existing.map_or(0, |entry| entry.uses);
        let id = existing.and_then(|entry| entry.id.clone()).or_else(|| context.map(|_|uuid::Uuid::new_v4().to_string()));
        self.entries.retain(|entry| !(entry.query.eq_ignore_ascii_case(query) && entry.mode.eq_ignore_ascii_case(&mode) && entry.context.as_ref() == context));
        self.entries.insert(0, Entry { query: query.to_string(), mode, at: now_secs(), id, result: None, context: context.cloned(), uses });
        self.entries.truncate(MAX_ENTRIES);
    }

    /// Remember an actual activation separately from ordinary query dismissals.
    pub fn record_use(&mut self, query: &str, mode: &str, target: Option<&str>) {
        self.record_use_context(query, mode, target, None);
    }

    pub fn record_use_context(&mut self, query: &str, mode: &str, target: Option<&str>, context: Option<&serde_json::Value>) {
        let query = query.trim();
        if query.is_empty() && context.is_none() { return; }
        self.record_context(query, mode, context);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.query.eq_ignore_ascii_case(query) && entry.mode.eq_ignore_ascii_case(mode) && entry.context.as_ref() == context) {
            entry.uses = entry.uses.saturating_add(1);
        }
        if let Some(target) = target {
            let position = self.selections.iter().position(|item| item.query.eq_ignore_ascii_case(query) && item.mode.eq_ignore_ascii_case(mode) && item.target == target && item.context.as_ref() == context);
            let count = position.map(|index| self.selections.remove(index).count).unwrap_or(0).saturating_add(1);
            self.selections.insert(0, Selection { query: query.to_string(), mode: mode.to_ascii_lowercase(), target: target.to_string(), context: context.cloned(), count, at: now_secs() });
            self.selections.truncate(500);
        }
    }

    /// A prefix completion in the current mode, favouring repeated uses then recency.
    pub fn completion(&self, prefix: &str, mode: &str) -> Option<&str> {
        self.completion_context(prefix, mode, None)
    }

    pub fn completion_context(&self, prefix: &str, mode: &str, context: Option<&serde_json::Value>) -> Option<&str> {
        if prefix.trim().is_empty() { return None; }
        let needle = completion_key(prefix);
        self.entries.iter().enumerate().filter(|(_, entry)| {
            let candidate = completion_key(&entry.query);
            entry.mode.eq_ignore_ascii_case(mode) && entry.context.as_ref() == context && candidate.starts_with(&needle)
                && candidate.chars().count() > needle.chars().count()
        }).max_by_key(|(index, entry)| (entry.uses, entry.at, std::cmp::Reverse(*index))).map(|(_, entry)| entry.query.as_str())
    }

    /// Preference for an existing candidate. Similar queries contribute less than exact ones.
    pub fn preference(&self, query: &str, mode: &str, target: &str) -> u64 {
        self.preference_context(query, mode, target, None)
    }

    pub fn preference_context(&self, query: &str, mode: &str, target: &str, context: Option<&serde_json::Value>) -> u64 {
        self.selections.iter().filter(|item| item.mode.eq_ignore_ascii_case(mode) && item.target == target && item.context.as_ref() == context)
            .filter_map(|item| query_similarity(query, &item.query).map(|similarity| {
                let age_days = now_secs().saturating_sub(item.at).max(0) as u64 / 86_400;
                let recency = 1000 / (1 + age_days / 30);
                similarity * (100 + (item.count.min(20) as u64) * 30 + recency / 10)
            })).sum()
    }

    /// Entries whose query or mode contains `query`, newest first. An empty query returns every entry.
    pub fn search<'a>(&'a self, query: &str) -> impl Iterator<Item = &'a Entry> + 'a {
        let needle = query.trim().to_lowercase();
        self.entries.iter().filter(move |entry| {
            needle.is_empty()
                || entry.query.to_lowercase().contains(&needle)
                || entry.mode.to_lowercase().contains(&needle)
        })
    }
}

/// Both supported agent prefixes describe the same mode; retain the saved spelling in the result.
fn completion_key(query: &str) -> String {
    let lower = query.to_lowercase();
    if lower == "agent" { return "ag".into(); }
    if let Some(rest) = lower.strip_prefix("agent:") { return format!("ag:{rest}"); }
    lower
}

fn query_similarity(a: &str, b: &str) -> Option<u64> {
    let a = a.trim().to_lowercase();
    let b = b.trim().to_lowercase();
    if a.is_empty() || b.is_empty() { return None; }
    if a == b { return Some(100); }
    let (short, long) = if a.chars().count() <= b.chars().count() { (&a, &b) } else { (&b, &a) };
    let (n, m) = (short.chars().count(), long.chars().count());
    if n < 3 || n * 2 < m { return None; }
    if long.starts_with(short) { return Some((80 * n / m) as u64); }
    // Bounded edit distance handles typos without relating unrelated short queries.
    let mut previous: Vec<usize> = (0..=m).collect();
    for (i, ca) in short.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in long.chars().enumerate() {
            current.push((current[j] + 1).min(previous[j + 1] + 1).min(previous[j] + usize::from(ca != cb)));
        }
        previous = current;
    }
    let distance = previous[m];
    (distance <= 2 && distance * 3 <= m).then_some((60 * (m - distance) / m) as u64)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn repeats_move_to_the_top_and_modes_stay_separate() {
        let mut history = History::default();
        history.record("first", "all");
        history.record("second", "agent");
        history.record("first", "all");
        assert_eq!(history.entries.len(), 2);
        assert_eq!(history.entries[0].query, "first");
        assert_eq!(history.entries[0].mode, "all");
        history.record("first", "agent");
        assert_eq!(history.entries.len(), 3);
        assert_eq!(history.entries[0].mode, "agent");
    }

    #[test]
    fn history_is_bounded_and_newest_first() {
        let mut history = History::default();
        for index in 0..MAX_ENTRIES + 5 {
            history.record(&format!("query {index}"), "all");
        }
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        assert_eq!(history.entries[0].query, format!("query {}", MAX_ENTRIES + 4));
        assert_eq!(history.entries[MAX_ENTRIES - 1].query, "query 5");
    }

    #[test]
    fn search_matches_query_and_mode() {
        let mut history = History::default();
        history.record("usd to egp", "all");
        history.record("where is the contract", "agent");
        assert_eq!(history.search("USD").count(), 1);
        assert_eq!(history.search("agent").count(), 1);
        assert_eq!(history.search("").count(), 2);
        assert_eq!(history.search("nothing").count(), 0);
    }

    #[test]
    fn saves_and_loads_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        let mut history = History::default();
        history.record("usd to egp", "all");
        history.record("summarize the lease", "agent");
        history.save(&path).unwrap();
        let loaded = History::load(&path);
        assert_eq!(loaded.entries, history.entries);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }


    #[test]
    fn legacy_saved_results_survive_new_searches() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        fs::write(&path, r#"{"entries":[{"query":"old question","mode":"agent","id":"old","result":{"answer":"saved"}}]}"#).unwrap();
        let mut history = History::load(&path);
        history.record("new search", "all");
        history.save(&path).unwrap();
        let loaded = History::load(&path);
        assert_eq!(loaded.entries[0].query, "new search");
        assert_eq!(loaded.entries[1].result.as_ref().unwrap()["answer"], "saved");
    }

    #[test]
    fn malformed_or_empty_files_start_clean() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        fs::write(&path, "{not json").unwrap();
        assert!(History::load(&path).entries.is_empty());
        fs::write(&path, r#"{"entries":[{"query":"kept","mode":"all","at":1},{"query":"  ","mode":"agent"}]}"#).unwrap();
        let loaded = History::load(&path);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].query, "kept");
    }

    #[test]
    fn completion_uses_frequency_recency_and_mode_without_completing_empty_or_exact_queries() {
        let mut history = History::default();
        history.record_use("stocks: gold", "all", None);
        history.record_use("stocks: gold", "all", None);
        history.record_use("stocks: silver", "all", None);
        history.record_use("stocks: platinum", "apps", None);
        assert_eq!(history.completion("sto", "all"), Some("stocks: gold"));
        assert_eq!(history.completion("STOCKS:", "all"), Some("stocks: gold"));
        assert_eq!(history.completion("stocks: g", "all"), Some("stocks: gold"));
        assert_eq!(history.completion("stocks: gold", "all"), None);
        assert_eq!(history.completion("", "all"), None);
        assert_eq!(history.completion("sto", "apps"), Some("stocks: platinum"));
        history.record_use("stocks: silver", "all", None);
        assert_eq!(history.completion("sto", "all"), Some("stocks: silver"));
    }

    #[test]
    fn preferences_learn_selections_for_similar_queries_and_survive_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        let mut history = History::default();
        history.record_use("update", "all", Some("os"));
        history.record_use("update", "all", Some("os"));
        history.record_use("update", "all", Some("firmware"));
        history.record("update", "all"); // A dismissal does not create a selection.
        history.save(&path).unwrap();
        let history = History::load(&path);
        assert!(history.preference("update", "all", "os") > history.preference("update", "all", "firmware"));
        assert!(history.preference("updte", "all", "os") > 0);
        assert!(history.preference("upd", "all", "os") > 0);
        assert_eq!(history.preference("unrelated", "all", "os"), 0);
        assert_eq!(history.preference("update", "apps", "os"), 0);
        assert_eq!(history.preference("update", "all", "unknown"), 0);
    }

    #[test]
    fn completion_supports_unicode_and_legacy_queries_without_crossing_modes() {
        let mut history: History = serde_json::from_str(r#"{"entries":[{"query":"أسهم: ذهب","mode":"all"},{"query":"stocks: GOLD","mode":"apps"}]}"#).unwrap();
        assert_eq!(history.completion("أس", "all"), Some("أسهم: ذهب"));
        assert_eq!(history.completion("STOCKS:", "apps"), Some("stocks: GOLD"));
        assert_eq!(history.completion("STOCKS:", "all"), None);
        history.record("أسهم: ذهب", "all");
        assert_eq!(history.completion("أسهم:", "all"), Some("أسهم: ذهب"));
    }

    #[test]
    fn fuzzy_preference_is_stronger_for_exact_matches_and_decays_with_age() {
        let mut history = History::default();
        history.record_use("update", "all", Some("os"));
        let exact = history.preference("update", "all", "os");
        let typo = history.preference("updte", "all", "os");
        assert!(exact > typo && typo > 0);
        assert_eq!(history.preference("up", "all", "os"), 0);
        assert_eq!(history.preference("updated firmware", "all", "os"), 0);
        history.selections[0].at = now_secs() - 365 * 86_400;
        assert!(history.preference("update", "all", "os") < exact);
    }

    #[test]
    fn learned_selections_are_bounded() {
        let mut history = History::default();
        for index in 0..505 {
            history.record_use("update", "all", Some(&format!("target-{index}")));
        }
        assert_eq!(history.selections.len(), 500);
        assert_eq!(history.preference("update", "all", "target-0"), 0);
        assert!(history.preference("update", "all", "target-504") > 0);
    }

    #[test]
    fn recent_items_are_deduplicated_bounded_and_persisted_without_a_query() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        let mut history = History::default();
        history.record_recent("image", "/tmp/picture", serde_json::Value::Null);
        history.record_recent("video", "/tmp/movie", serde_json::Value::Null);
        history.record_recent("screenshot", "/tmp/picture", serde_json::Value::Null);
        assert_eq!(history.recents.len(), 2);
        assert_eq!(history.recents[0].category, "screenshot");
        history.save(&path).unwrap();
        let mut loaded = History::load(&path);
        assert_eq!(loaded.recents[0].id, "/tmp/picture");
        assert!(loaded.entries.is_empty());
        for index in 0..510 { loaded.record_recent("video", &format!("/tmp/{index}"), serde_json::Value::Null); }
        assert_eq!(loaded.recents.len(), 500);
        assert_eq!(loaded.recents[0].id, "/tmp/509");
    }

    #[test]
    fn command_histories_complete_from_prefixes_and_agent_aliases() {
        let mut history = History::default();
        history.record_use("ag: what is cairo", "all", None);
        history.record_use("sh: echo hello", "all", None);
        history.record_use("stocks: gold", "all", None);
        for prefix in ["a", "ag", "ag:", "ag: what", "agent", "agent:", "agent: what"] {
            assert_eq!(history.completion(prefix, "all"), Some("ag: what is cairo"), "{prefix}");
        }
        for prefix in ["sh", "sh:", "sh: echo"] {
            assert_eq!(history.completion(prefix, "all"), Some("sh: echo hello"), "{prefix}");
        }
        assert_eq!(history.completion("sto", "all"), Some("stocks: gold"));
        assert_eq!(history.completion("ag: what is cairo", "all"), None);
        assert_eq!(history.completion("agent: what is cairo", "all"), None);
        assert_eq!(history.completion("ag:", "apps"), None);

        let mut reverse = History::default();
        reverse.record_use("agent: what is cairo", "all", None);
        assert_eq!(reverse.completion("ag: what", "all"), Some("agent: what is cairo"));
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;
    fn context(path:&str)->serde_json::Value {serde_json::json!({"version":1,"mode":"search","filters":{"version":1,"folders":[path]}})}
    #[test]
    fn identical_queries_keep_distinct_filter_contexts_and_stable_reopen_ids(){
        let mut history=History::default();let a=context("/Work");let b=context("/Other");
        history.record_context("invoice","all",Some(&a));let id=history.entries[0].id.clone();
        history.record_context("invoice","all",Some(&b));history.record("invoice","all");history.record_context("invoice","all",Some(&a));
        assert_eq!(history.entries.len(),3);assert_eq!(history.entries[0].id,id);assert_eq!(history.entries[0].context,Some(a));assert_eq!(history.entries[1].context,None);assert_eq!(history.entries[2].context,Some(b));
    }
    #[test]
    fn uses_completions_and_selection_preferences_do_not_cross_filter_contexts(){
        let mut history=History::default();let a=context("/Work");let b=context("/Other");
        history.record_use_context("invoice2026","all",Some("file"),Some(&a));history.record_use_context("invoice2026","all",Some("file"),Some(&a));
        history.record_use_context("invoice2026","all",Some("file"),Some(&b));
        assert_eq!(history.completion("inv","all"),None);assert_eq!(history.completion_context("inv","all",Some(&a)),Some("invoice2026"));
        assert_eq!(history.preference("invoice2026","all","file"),0);
        assert!(history.preference_context("invoice2026","all","file",Some(&a))>history.preference_context("invoice2026","all","file",Some(&b)));
        assert_eq!(history.entries.iter().find(|entry|entry.context.as_ref()==Some(&a)).unwrap().uses,2);
    }
    #[test]
    fn legacy_results_unknown_contexts_and_metadata_only_queries_round_trip(){
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("history.json");
        fs::write(&path,r#"{"entries":[{"query":"legacy","mode":"all","result":{"opaque":"kept"}},{"query":"future","mode":"all","context":{"version":99,"unknown":true}}]}"#).unwrap();
        let mut history=History::load(&path);history.record("legacy","all");let metadata=serde_json::json!({"version":1,"mode":"metadata","filters":{"version":1,"size":{"min_bytes":0}}});
        history.record_context("","all",Some(&metadata));history.save(&path).unwrap();let loaded=History::load(&path);
        assert_eq!(loaded.entries.len(),3);assert_eq!(loaded.entries[0].context,Some(metadata));assert!(loaded.entries[0].query.is_empty());
        assert_eq!(loaded.entries[1].result.as_ref().unwrap()["opaque"],"kept");assert_eq!(loaded.entries[2].context.as_ref().unwrap()["version"],99);
    }
}
