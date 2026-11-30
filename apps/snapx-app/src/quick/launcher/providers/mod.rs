//! Build-time ordered provider registry. Providers describe work; the coordinator owns service effects.
use super::*;
mod commands;
mod coordinates;
pub use coordinates::coordinate_row;
mod data;
mod text;
mod time;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub struct ProviderId(pub &'static str);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    NoMatch,
    Contribute,
    Exclusive,
}

pub struct ProviderSnapshots<'a> {
    pub(super) launcher: &'a Launcher,
    pub(super) quick: Option<quick::QuickReply>,
}
type Lane = fn(&QueryContext, &ProviderSnapshots<'_>) -> Option<Reply>;
type Probe = fn(&QueryContext) -> bool;
#[derive(Clone)]
pub(super) enum WorkKind {
    Markets,
    QuickPrelude,
    Read(Lane),
    NoteSearch(String),
}
/// Owned identity travels with deferred work, so a stale completion cannot replace a newer query.
#[derive(Clone)]
pub struct WorkRequest {
    pub provider_id: ProviderId,
    pub context: QueryContext,
    pub(super) kind: WorkKind,
}
impl WorkRequest {
    pub fn matches(&self, current: &QueryContext) -> bool {
        self.context.generation == current.generation
            && self.context.query == current.query
            && self.context.mode == current.mode
            && self.context.file_filters == current.file_filters
            && self
                .context
                .settings
                .as_ref()
                .map(|s| (s.path(), s.revision()))
                == current.settings.as_ref().map(|s| (s.path(), s.revision()))
    }
}
/// A completed deferred response keeps the full context that authorized its work.
pub struct ProviderCompletion {
    pub provider_id: ProviderId,
    context: QueryContext,
    outcome: ProviderOutcome,
}
impl ProviderCompletion {
    pub fn accept(self, current: &QueryContext) -> Option<ProviderOutcome> {
        let same = WorkRequest {
            provider_id: self.provider_id,
            context: self.context,
            kind: WorkKind::QuickPrelude,
        }
        .matches(current);
        same.then_some(self.outcome)
    }
}
impl WorkRequest {
    /// Stamp rows produced by an adapter's bounded/paginated reader without repeating its I/O.
    pub fn complete_rows(self, rows: Vec<Row>, claim: Claim) -> ProviderCompletion {
        let outcome = ProviderOutcome {
            claim,
            rows,
            work: Vec::new(),
            intent: Some(self.context.intent.clone()),
        };
        ProviderCompletion {
            provider_id: self.provider_id,
            context: self.context,
            outcome,
        }
    }
    pub fn note_query(&self) -> Option<&str> {
        if let WorkKind::NoteSearch(query) = &self.kind {
            Some(query)
        } else {
            None
        }
    }
}
pub struct ProviderOutcome {
    pub claim: Claim,
    pub rows: Vec<Row>,
    pub work: Vec<WorkRequest>,
    pub(super) intent: Option<intent::Intent>,
}
impl ProviderOutcome {
    pub fn no_match() -> Self {
        Self {
            claim: Claim::NoMatch,
            rows: Vec::new(),
            work: Vec::new(),
            intent: None,
        }
    }
    pub fn from_reply(reply: Reply) -> Self {
        Self {
            claim: if reply.exclusive {
                Claim::Exclusive
            } else {
                Claim::Contribute
            },
            rows: reply.rows,
            work: Vec::new(),
            intent: Some(reply.intent),
        }
    }
}
pub trait ResultProvider {
    fn id(&self) -> ProviderId;
    fn query(&self, context: &QueryContext, data: &ProviderSnapshots<'_>) -> ProviderOutcome;
}
#[derive(Clone, Copy)]
enum Execution {
    Pure(Lane),
    Read(Probe, Lane),
    Markets,
    QuickPrelude,
    Notes,
}
pub struct Provider {
    id: ProviderId,
    execution: Execution,
    /// Original contribution budget; None denotes a command-owned lane.
    pub limit: Option<usize>,
    pub(super) merge: fn(&mut Vec<Row>, &mut HashSet<String>, Row),
}
impl ResultProvider for Provider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn query(&self, context: &QueryContext, data: &ProviderSnapshots<'_>) -> ProviderOutcome {
        let work = match self.execution {
            Execution::Pure(lane) => {
                return lane(context, data)
                    .map(ProviderOutcome::from_reply)
                    .unwrap_or_else(ProviderOutcome::no_match)
            }
            Execution::Read(probe, lane) => {
                if !probe(context) {
                    return ProviderOutcome::no_match();
                }
                WorkKind::Read(lane)
            }
            Execution::Notes => match note_command(&context.query) {
                None => return ProviderOutcome::no_match(),
                Some(NoteCommand::Create(_)) => {
                    return data::notes(context, data)
                        .map(ProviderOutcome::from_reply)
                        .unwrap_or_else(ProviderOutcome::no_match)
                }
                Some(NoteCommand::Search(query)) => WorkKind::NoteSearch(query),
            },
            Execution::Markets => WorkKind::Markets,
            Execution::QuickPrelude => WorkKind::QuickPrelude,
        };
        let claim = if matches!(work, WorkKind::NoteSearch(_)) {
            Claim::Exclusive
        } else {
            Claim::NoMatch
        };
        ProviderOutcome {
            claim,
            rows: Vec::new(),
            intent: None,
            work: vec![WorkRequest {
                provider_id: self.id,
                context: context.clone(),
                kind: work,
            }],
        }
    }
}
fn merge_append(rows: &mut Vec<Row>, _seen: &mut HashSet<String>, row: Row) {
    rows.push(row);
}
fn merge_seed(rows: &mut Vec<Row>, seen: &mut HashSet<String>, row: Row) {
    seen.insert(row_key(&row));
    rows.push(row);
}
fn merge_unique(rows: &mut Vec<Row>, seen: &mut HashSet<String>, row: Row) {
    push_unique(rows, seen, row);
}
fn merge_clipboard(rows: &mut Vec<Row>, seen: &mut HashSet<String>, row: Row) {
    if row.kind == "status" {
        rows.push(row);
    } else {
        push_unique(rows, seen, row);
    }
}
macro_rules! pure {
    ($id:literal, $lane:path, $limit:expr, $dedup:expr) => {
        Provider {
            id: ProviderId($id),
            execution: Execution::Pure($lane),
            limit: $limit,
            merge: if $dedup { merge_unique } else { merge_append },
        }
    };
}
macro_rules! read {
    ($id:literal, $probe:expr, $lane:path, $limit:expr, $dedup:expr) => {
        Provider {
            id: ProviderId($id),
            execution: Execution::Read($probe, $lane),
            limit: $limit,
            merge: if $dedup { merge_unique } else { merge_append },
        }
    };
}
/// The first exclusive outcome stops this ordered list. There is no global re-sort.
pub static REGISTRY: &[Provider] = &[
    pure!("coordinates", coordinates::query, Some(1), false),
    pure!("city-mode", time::city_mode, None, false),
    pure!("resources", commands::resources, None, false),
    Provider {
        id: ProviderId("stocks"),
        execution: Execution::Markets,
        limit: None,
        merge: merge_append,
    },
    Provider {
        id: ProviderId("quick-prelude"),
        execution: Execution::QuickPrelude,
        limit: None,
        merge: merge_append,
    },
    pure!("emoji", text::emoji, Some(EMOJI_LIMIT), false),
    pure!("symbols", text::symbols, Some(20), false),
    pure!("containers", commands::containers, None, false),
    read!(
        "kill",
        |c| crate::quick::kill::parse_query(&c.query).is_some(),
        data::kill,
        None,
        false
    ),
    pure!("buffer", commands::buffer, None, false),
    pure!("backup-restore", commands::backup_restore, None, false),
    pure!("backup-export", commands::backup_export, None, false),
    read!(
        "reminders",
        |c| c.query.trim() == "reminders",
        data::reminders,
        None,
        false
    ),
    pure!("create-event", commands::create_event, None, false),
    read!(
        "events",
        |c| c.query.trim() == "events" || c.query.trim().starts_with("events "),
        data::events,
        None,
        false
    ),
    pure!("timer", time::timer, None, false),
    read!(
        "clipboard-control",
        |c| clipboard_control_query(&c.query).is_some(),
        data::clipboard_control,
        None,
        false
    ),
    pure!("snippet-editor", commands::snippet_editor, None, false),
    pure!("quicklink-editor", commands::quicklink_editor, None, false),
    read!(
        "quicklinks",
        |c| quicklink_query(&c.query).is_some(),
        data::quicklinks,
        None,
        false
    ),
    Provider {
        id: ProviderId("notes"),
        execution: Execution::Notes,
        limit: None,
        merge: merge_append,
    },
    Provider {
        id: ProviderId("quick"),
        execution: Execution::Pure(commands::quick),
        limit: None,
        merge: merge_seed,
    },
    pure!("city-conversions", time::city_conversions, None, false),
    pure!("city-lookup", time::city_lookup, None, true),
    pure!("aliases", text::aliases, None, true),
    pure!("apps", text::apps, Some(APP_LIMIT), true),
    pure!("settings", text::desktop_settings, Some(3), true),
    Provider {
        id: ProviderId("clipboard"),
        execution: Execution::Read(|c| clipboard_query(&c.query).is_some(), data::clipboard),
        limit: Some(CLIPBOARD_LIMIT),
        merge: merge_clipboard,
    },
    read!(
        "snippets",
        |c| snippet_query(&c.query).is_some(),
        data::snippets,
        Some(SNIPPET_LIMIT),
        true
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merge_contract_keeps_append_only_status_and_conversion_rows_without_changing_seen_keys() {
        let row = |kind: &str| Row {
            kind: kind.into(),
            title: kind.into(),
            subtitle: String::new(),
            icon: String::new(),
            action: Action::None,
            score: 1.0,
        };
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        merge_seed(&mut rows, &mut seen, row("quick"));
        merge_unique(&mut rows, &mut seen, row("quick"));
        assert_eq!(rows.len(), 1);
        merge_seed(&mut rows, &mut seen, row("status"));
        merge_clipboard(&mut rows, &mut seen, row("status"));
        assert_eq!(rows.len(), 3);
        merge_clipboard(&mut rows, &mut seen, row("quick"));
        assert_eq!(rows.len(), 3);
        seen.clear();
        merge_append(&mut rows, &mut seen, row("city_time_conversion"));
        assert!(seen.is_empty());
        merge_unique(&mut rows, &mut seen, row("city_time"));
        assert_eq!(
            rows.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(),
            vec![
                "quick",
                "status",
                "status",
                "city_time_conversion",
                "city_time"
            ]
        );
        assert_eq!(
            REGISTRY
                .iter()
                .map(|p| p.id().0)
                .collect::<HashSet<_>>()
                .len(),
            REGISTRY.len()
        );
    }
}
