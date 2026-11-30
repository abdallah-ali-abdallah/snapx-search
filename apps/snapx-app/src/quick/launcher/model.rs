use super::{intent, Action};
use serde::Serialize;

/// One launcher row.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub action: Action,
    pub score: f64,
}

/// A whole keystroke's answer. `exclusive` means the quick lane owns it and no other rows belong.
#[derive(Debug, Clone, Serialize)]
pub struct Reply {
    pub exclusive: bool,
    pub rows: Vec<Row>,
    pub intent: intent::Intent,
}

/// One immutable query identity, shared by every provider and its deferred work.
#[derive(Clone)]
pub struct QueryContext {
    pub query: String,
    pub generation: u64,
    pub mode: String,
    pub settings: Option<crate::settings::SettingsSnapshot>,
    pub file_filters: Option<crate::search_filters::FilterSpec>,
    pub now: chrono::DateTime<chrono::Utc>,
    pub monotonic_now: std::time::Instant,
    pub search_notes: bool,
    pub(super) sample_resources: bool,
    pub processes: Option<Vec<crate::quick::kill::ProcessStats>>,
    pub usage: Option<crate::quick::apps::UsageSnapshot>,
    pub intent: intent::Intent,
}
impl QueryContext {
    pub fn new(query: &str, generation: u64, search_notes: bool) -> Self {
        Self {
            query: query.into(),
            generation,
            mode: "all".into(),
            settings: None,
            file_filters: None,
            now: chrono::Utc::now(),
            monotonic_now: std::time::Instant::now(),
            search_notes,
            sample_resources: false,
            processes: None,
            usage: None,
            intent: if query.trim().is_empty() {
                intent::Intent::default()
            } else {
                intent::analyze(query.trim())
            },
        }
    }
}

/// Immediate rows and owned deferred requests from the same query snapshot.
pub struct QueryPlan {
    pub reply: Reply,
    pub deferred: Vec<super::providers::WorkRequest>,
}
