//! Panel data and deterministic state transitions, independent of GTK initialization.
use std::path::PathBuf;
use serde_json::Value;
use snapx_app::quick::launcher::Action;
use super::localization;

/// The file kinds a chip asks the index for. `All` asks for every kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Filter {
    All,
    Folders,
    Apps,
    Images,
    Docs,
    Notes,
    Audio,
    Video,
    Code,
    Clipboard,
    History,
}

impl Filter {
    pub(super) const ALL: [Filter; 11] =
        [Filter::All, Filter::Folders, Filter::Apps, Filter::Images, Filter::Docs, Filter::Notes, Filter::Audio, Filter::Video, Filter::Code, Filter::Clipboard, Filter::History];

    pub(super) fn label(self) -> &'static str {
        match self {
            Filter::All => localization::tr("all"),
            Filter::Folders => localization::text("Folders"),
            Filter::Apps => localization::text("Apps"),
            Filter::Images => localization::tr("images"),
            Filter::Docs => localization::tr("docs"),
            Filter::Notes => localization::text("Notes"),
            Filter::Audio => localization::tr("audio"),
            Filter::Video => localization::tr("video"),
            Filter::Code => localization::tr("code"),
            Filter::Clipboard => localization::tr("clipboard"),
            Filter::History => localization::text("History"),
        }
    }

    /// Standard symbolic icons follow the active desktop icon theme.
    pub(super) fn icon(self) -> &'static str {
        match self {
            Filter::All => "system-search-symbolic",
            Filter::Folders => "folder-symbolic",
            Filter::Apps => "view-grid-symbolic",
            Filter::Images => "image-x-generic-symbolic",
            Filter::Docs => "folder-documents-symbolic",
            Filter::Notes => "text-x-generic-symbolic",
            Filter::Audio => "audio-x-generic-symbolic",
            Filter::Video => "video-x-generic-symbolic",
            Filter::Code => "utilities-terminal-symbolic",
            Filter::Clipboard => "edit-paste-symbolic",
            Filter::History => "document-open-recent-symbolic",
        }
    }

    /// The `kinds` array of a search request; `None` searches every kind.
    pub(super) fn kinds(self) -> Option<&'static [&'static str]> {
        match self {
            Filter::All | Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History => None,
            Filter::Images => Some(&["screenshot", "image"][..]),
            Filter::Docs => Some(&["doc", "pdf"][..]),
            Filter::Notes => Some(&["note"][..]),
            Filter::Audio => Some(&["audio"][..]),
            Filter::Video => Some(&["video"][..]),
            Filter::Code => Some(&["code"][..]),
        }
    }

    /// The stable name stored with a history entry.
    pub(super) fn mode(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Folders => "folders",
            Filter::Apps => "apps",
            Filter::Images => "images",
            Filter::Docs => "docs",
            Filter::Notes => "notes",
            Filter::Audio => "audio",
            Filter::Video => "video",
            Filter::Code => "code",
            Filter::Clipboard => "clipboard",
            Filter::History => "history",
        }
    }

    pub(super) fn from_mode(mode: &str) -> Option<Self> {
        match mode.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Filter::All),
            "folders" => Some(Filter::Folders),
            "apps" => Some(Filter::Apps),
            "pdf" => Some(Filter::Docs),
            "images" => Some(Filter::Images),
            "docs" => Some(Filter::Docs),
            "notes" => Some(Filter::Notes),
            "audio" => Some(Filter::Audio),
            "video" => Some(Filter::Video),
            "code" => Some(Filter::Code),
            "clipboard" => Some(Filter::Clipboard),
            _ => None,
        }
    }
}

/// How the rows are sectioned on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    Recent,
    Quick,
    Apps,
    Settings,
    Clipboard,
    History,
    Name,
    Screenshot,
    Image,
    Document,
    Note,
    Video,
    Audio,
    Code,
}

impl Group {
    pub(super) fn title(self) -> &'static str {
        localization::text(match self {
            Group::Recent => "RECENT",
            Group::Quick => "QUICK",
            Group::Apps => "APPS",
            Group::Settings => "SETTINGS",
            Group::Clipboard => "CLIPBOARD",
            Group::History => "HISTORY",
            Group::Name => "NAMES",
            Group::Screenshot => "SCREENSHOTS",
            Group::Image => "IMAGES",
            Group::Document => "DOCUMENTS",
            Group::Note => "NOTES",
            Group::Video => "VIDEO",
            Group::Audio => "AUDIO",
            Group::Code => "CODE",
        })
    }

    pub(super) fn from_kind(kind: &str) -> Group {
        match kind {
            "screenshot" => Group::Screenshot,
            "setting" => Group::Settings,
            "image" => Group::Image,
            "note" => Group::Note,
            "video" => Group::Video,
            "audio" => Group::Audio,
            "code" => Group::Code,
            _ => Group::Document,
        }
    }
}

/// A hit as the panel keeps it: the identity the search returned and the text around the match.
#[derive(Clone)]
pub(super) struct FileHit {
    pub(super) path: String,
    pub(super) kind: String,
    pub(super) segment: String,
    pub(super) segment_id: Option<i64>,
    pub(super) loc: Option<f64>,
    pub(super) loc_end: Option<f64>,
    pub(super) excerpt: String,
    pub(super) phrase_match: Option<PhraseMatch>,
    pub(super) info: Value,
    pub(super) modified: Option<f64>,
    pub(super) size: Option<u64>,
    pub(super) focus: Option<f64>,
    pub(super) cosine: Option<f64>,
    pub(super) index_state: Option<String>,
    pub(super) index_detail: Option<String>,
    pub(super) content_searchable: Option<bool>,
}

#[derive(Clone, Debug)]
pub(super) struct PhraseMatch {
    pub(super) loc: Option<f64>,
    pub(super) excerpt: String,
}

/// What Enter does with a row.
#[derive(Clone)]
pub(super) enum Target {
    Quick(Action),
    File(FileHit),
}

/// One rendered row.
#[derive(Clone)]
pub(super) struct RowData {
    pub(super) group: Group,
    pub(super) other_match: bool,
    pub(super) kind: String,
    pub(super) icon: String,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) badge: String,
    pub(super) target: Target,
}

/// A picture pasted into the query. The file stays available while the search process reads it.
#[derive(Clone, Debug)]
pub(super) struct QueryImage {
    pub(super) path: PathBuf,
}


/// The panel's model.
pub(super) struct State<Transport> {
    pub(super) quick_rows: Vec<RowData>,
    /// Independent name matches, retained when the content/meaning pass returns.
    pub(super) name_rows: Vec<RowData>,
    pub(super) file_rows: Vec<RowData>,
    /// GPS results and their clocks are independent of words and meaning.
    pub(super) location_rows: Vec<RowData>,
    pub(super) location_clocks: Vec<RowData>,
    pub(super) location_suggestions: Vec<RowData>,
    pub(super) location_candidates: Vec<(String, String)>,
    pub(super) location_place_span: Option<(usize, usize)>,
    pub(super) location_assist_id: Option<u64>,
    pub(super) location_scope_revision: Option<u64>,
    pub(super) location_settings_revision: Option<u64>,
    pub(super) location_constrained: bool,
    pub(super) location_meaning_ready: bool,
    pub(super) pending_location_meaning: Option<u64>,
    pub(super) location_active: bool,
    pub(super) location_more_available: bool,
    pub(super) location_offset: u64,
    pub(super) pending_location: Option<(u64, u64, u64)>,
    pub(super) location_refresh: bool,
    pub(super) rows: Vec<RowData>,
    pub(super) selected: usize,
    /// Set only by pointer/arrow navigation, not by automatic render updates.
    manual_selection: bool,
    pub(super) exclusive: bool,
    pub(super) filter: Filter,
    pub(super) intent_kinds: Vec<String>,
    pub(super) document_extensions: std::collections::HashSet<String>,
    pub(super) local_query: String,
    pub(super) file_more_available: bool,
    pub(super) natural_browse: bool,
    pub(super) typed_constraints: bool,
    pub(super) typed_filters: Vec<super::filter_controls::TypedFilter>,
    pub(super) metadata_limit: u64,
    pub(super) metadata_expansion: Option<u64>,
    pub(super) file_search_requested: bool,
    pub(super) file_search_scheduled: bool,
    pub(super) file_search_error: Option<String>,
    pub(super) face_count: Option<u64>,
    pub(super) file_query: Option<super::filter_controls::FileQuery>,
    pub(super) filter_error: Option<String>,
    pub(super) filter_support_pending: bool,
    pub(super) pending: Option<u64>,
    pub(super) pending_meaning: Option<u64>,
    pub(super) meaning_ready: bool,
    pub(super) note_cursor: Option<snapx_app::quick::notes::SearchCursor>,
    pub(super) note_pending: bool,
    pub(super) emoji_pending: bool,
    pub(super) note_truncated: bool,
    pub(super) note_error: Option<String>,
    /// The picture the query is about, and why the encoder couldn't read it (if it couldn't).
    pub(super) query_image: Option<QueryImage>,
    pub(super) image_error: Option<String>,
    /// Guards for the two delayed passes: only the newest generation may fire.
    pub(super) debounce_generation: u64,
    pub(super) meaning_generation: u64,
    pub(super) search: Option<Transport>,
    pub(super) search_off: bool,
    pub(super) preview_pending: bool,
}

/// The pass that owns an engine response. Unrecognized IDs belong to obsolete work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchPass { Words, Meaning, Location }

impl<Transport> Default for State<Transport> {
    fn default() -> Self {
        Self {
            quick_rows: Vec::new(), name_rows: Vec::new(), file_rows: Vec::new(), rows: Vec::new(), selected: 0, manual_selection:false,
            location_rows: Vec::new(), location_clocks: Vec::new(), location_suggestions: Vec::new(),
            location_candidates: Vec::new(), location_place_span: None, location_assist_id: None,
            location_scope_revision: None, location_settings_revision: None, location_constrained: false, location_meaning_ready: false,
            pending_location_meaning: None, location_active: false,
            location_more_available: false, location_offset: 0, pending_location: None, location_refresh: false,
            exclusive: false, filter: Filter::All, intent_kinds: Vec::new(),
            document_extensions: Default::default(),
            file_more_available: false, natural_browse: false, typed_constraints: false, typed_filters: Vec::new(), metadata_limit: super::SEARCH_LIMIT, metadata_expansion: None,
            file_search_requested: false, file_search_scheduled: false, file_search_error: None, face_count: None,
            file_query: None, filter_error: None, filter_support_pending: false,
            local_query: String::new(), pending: None, pending_meaning: None, meaning_ready:false,
            note_cursor: None, note_pending: false, emoji_pending: false,
            note_truncated: false, note_error: None, query_image: None, image_error: None,
            debounce_generation: 0, meaning_generation: 0, search: None,
            search_off: false, preview_pending: false,
        }
    }
}

/// Query routing is decided from data before scheduling work or touching widgets.
#[derive(Debug)]
pub(super) struct QueryModes {
    pub(super) file: bool,
    pub(super) document: bool,
    pub(super) notes: bool,
    pub(super) apps: bool,
    pub(super) clipboard: bool,
    pub(super) history: bool,
    pub(super) empty_recents: bool,
}

impl QueryModes {
    pub(super) fn new(filter: Filter, query: &str, has_image: bool) -> Self {
        let notes = matches!(filter, Filter::All | Filter::Notes)
            && snapx::model::note_query::text(query).is_some();
        let clipboard = filter == Filter::Clipboard && !notes;
        let history = filter == Filter::History && !notes;
        Self {
            file: filter.kinds().is_some(), document: filter == Filter::Docs, notes,
            apps: filter == Filter::Apps && !notes, clipboard, history,
            empty_recents: query.trim().is_empty() && !has_image && !clipboard && !history,
        }
    }
}

impl<Transport> State<Transport> {
    pub(super) fn metadata_browse(&self) -> bool {
        self.natural_browse || self.file_query.as_ref().is_some_and(|q| q.metadata)
    }

    /// Begin a new keystroke, invalidating both delayed passes and all previous request IDs.
    /// Session settings, the query image and the live transport remain owned by the session.
    pub(super) fn begin_query(&mut self, quick_rows: Vec<RowData>, exclusive: bool,
        intent_kinds: Vec<String>, query: String, notes: bool, emoji: bool) -> u64 {
        self.invalidate_delays();
        self.quick_rows = quick_rows;
        self.exclusive = exclusive;
        self.intent_kinds = intent_kinds;
        self.local_query = query;
        self.name_rows.clear();
        self.file_rows.clear();
        self.location_rows.clear();
        self.location_clocks.clear();
        self.location_suggestions.clear();
        self.location_candidates.clear();
        self.location_place_span = None;
        self.location_assist_id = None;
        self.location_scope_revision = None;
        self.location_settings_revision = None;
        self.location_constrained = false;
        self.location_meaning_ready = false;
        self.pending_location_meaning = None;
        self.location_active = false;
        self.location_more_available = false;
        self.location_offset = 0;
        self.pending_location = None;
        self.location_refresh = false;
        self.file_more_available = false;
        self.natural_browse = false;
        self.typed_constraints = false;
        self.typed_filters.clear();
        self.metadata_limit = super::SEARCH_LIMIT;
        self.metadata_expansion = None;
        self.file_search_requested = false;
        self.file_search_error = None;
        self.face_count = None;
        self.rows.clear();
        self.selected = 0;
        self.manual_selection = false;
        self.pending = None;
        self.pending_meaning = None;
        self.meaning_ready = false;
        self.note_cursor = None;
        self.note_pending = notes;
        self.emoji_pending = emoji;
        self.note_truncated = false;
        self.note_error = None;
        self.image_error = None;
        self.rebuild();
        self.debounce_generation
    }

    pub(super) fn invalidate_delays(&mut self) {
        self.debounce_generation = self.debounce_generation.wrapping_add(1);
        self.meaning_generation = self.meaning_generation.wrapping_add(1);
        self.file_search_scheduled = false;
    }

    /// Mark an actual user navigation before changing the selected row.
    pub(super) fn select_manually(&mut self) { self.manual_selection=true; }

    pub(super) fn select_new_search_lead(&mut self) {
        if !self.manual_selection {
            self.rows.clear();
            self.selected = 0;
        }
    }

    pub(super) fn response_pass(&self, id: u64) -> Option<SearchPass> {
        if self.pending == Some(id) { Some(SearchPass::Words) }
        else if self.pending_meaning == Some(id) { Some(SearchPass::Meaning) }
        else if self.pending_location.is_some_and(|(pending, _, _)| pending == id) { Some(SearchPass::Location) }
        else { None }
    }

    /// Outer None means no response; inner None means a failed or skipped pass.
    /// A successful meaning response takes precedence over words received in the same poll.
    pub(super) fn complete_search(&mut self, words: Option<Option<Vec<RowData>>>,
        meaning: Option<Option<Vec<RowData>>>, image_error: Option<String>) {
        if let Some(rows) = words {
            self.pending = None;
            if let Some(rows) = rows { self.file_rows = rows; }
        }
        if let Some(rows) = meaning {
            self.pending_meaning = None;
            if let Some(rows) = rows { self.file_rows = rows; }
        }
        if let Some(error) = image_error { self.image_error = Some(error); }
    }

    pub(super) fn disconnect_search(&mut self) {
        self.search = None;
        self.search_off = true;
        self.filter_support_pending=false;
        if self.file_search_requested {
            self.file_search_scheduled = false;
        }
        self.metadata_expansion = None;
        self.pending = None;
        self.pending_meaning = None;
        self.pending_location = None;
        self.pending_location_meaning = None;
        self.location_assist_id = None;
        self.location_refresh = false;
    }
    pub(super) fn rebuild(&mut self) {
        let selected_row = self.rows.get(self.selected).cloned();
        // The name lane is already scoped and history-ranked. An exact full
        // basename wins the normal All view over notes and other results; a
        // fuzzy or partial name must not perturb the engine's leading order.
        let exact_path = if self.filter==Filter::All && !self.exclusive && !self.location_active && self.file_query.is_none()
            && self.query_image.is_none() && self.filter_error.is_none()
            && !self.quick_rows.iter().any(|row| row.kind == "coordinates") {
            self.name_rows.iter().find_map(|row| match &row.target {
                Target::File(hit) if snapx_app::quick::name_search::exact_basename(&self.local_query,&hit.path)=>Some(hit.path.clone()),
                _=>None,
            })
        } else {None};
        let same_path = |row:&RowData| matches!(&row.target,Target::File(hit) if exact_path.as_ref()==Some(&hit.path));
        // Prefer the rich content result over its name-only duplicate, so the
        // top row still opens at its matching page or time.
        let promoted=exact_path.as_ref().and_then(|_|self.file_rows.iter().find(|row|same_path(row))
            .or_else(||self.quick_rows.iter().find(|row|same_path(row)))
            .or_else(||self.name_rows.iter().find(|row|same_path(row)))).cloned();
        let location_paths: std::collections::HashSet<_> = self.location_rows.iter().filter_map(|row| match &row.target {
            Target::File(hit) => Some(hit.path.as_str()), _ => None,
        }).collect();
        // Incidental application metadata (for example "smart" in a printer app)
        // should not take focus from a confirmed Chinese sentence. Explicit app
        // names, launcher actions and manual selections retain their usual behavior.
        let sentence_first = self.filter == Filter::All && !self.exclusive && !self.location_active
            && self.file_query.is_none() && self.query_image.is_none() && self.filter_error.is_none()
            && self.file_rows.first().is_some_and(|row| matches!(&row.target, Target::File(hit)
                if hit.info["matched_sentence_language"].as_str() == Some("zh")))
            && self.quick_rows.iter().all(|row| row.kind == "app" &&
                !self.local_query.to_lowercase().contains(&row.title.to_lowercase()));
        self.rows.clear();
        if let Some(row)=&promoted {self.rows.push(row.clone());}
        let location_first = self.location_active && !self.exclusive && !self.location_rows.is_empty();
        let keep_quick = |row: &RowData| !same_path(row) && match &row.target {
            Target::File(hit) => !self.location_constrained && !location_paths.contains(hit.path.as_str()), _ => true,
        };
        self.rows.extend(self.quick_rows.iter().filter(|row| row.kind == "coordinates" && keep_quick(row)).cloned());
        self.rows.extend(self.quick_rows.iter().filter(|row| !sentence_first && row.kind != "coordinates" && keep_quick(row) && (!location_first || row.kind == "city_time")).cloned());
        self.rows.extend(self.location_clocks.iter().cloned());
        self.rows.extend(self.location_suggestions.iter().cloned());
        if !self.exclusive {
            self.rows.extend(self.location_rows.iter().cloned());
            if location_first {
                self.rows.extend(self.quick_rows.iter().filter(|row| keep_quick(row) && !matches!(row.kind.as_str(), "city_time" | "coordinates")).cloned());
            }
            let paths: std::collections::HashSet<_> = self.quick_rows.iter().chain(&self.location_rows).chain(&self.file_rows).filter_map(|row| match &row.target {
                Target::File(hit) => Some(hit.path.as_str()), _ => None,
            }).collect();
            let names: Vec<_> = self.name_rows.iter().filter(|_| !self.location_constrained).filter(|row| match &row.target {
                Target::File(hit) => !paths.contains(hit.path.as_str()) && exact_path.as_ref()!=Some(&hit.path), _ => true,
            }).collect();
            // Keep the first five content results together; name matches follow
            // without displacing the engine's first five relevance results.
            // Reserve a slot for a directory so folders stay discoverable.
            let files:Vec<_>=self.file_rows.iter().filter(|row| !self.location_constrained && !same_path(row) && match &row.target {
                Target::File(hit) => !location_paths.contains(hit.path.as_str()), _ => true,
            }).collect();
            let early = files.len().min(5);
            self.rows.extend(files[..early].iter().map(|row|(*row).clone()));
            let directory = names.iter().position(|row| row.kind == "folder");
            let mut picked = Vec::new();
            if let Some(index) = directory { picked.push(index); }
            for index in 0..names.len() { if picked.len() >= 3 { break; } if !picked.contains(&index) { picked.push(index); } }
            picked.sort_unstable();
            self.rows.extend(picked.iter().map(|&index| names[index].clone()));
            self.rows.extend(files[early..].iter().map(|row|(*row).clone()));
            self.rows.extend(names.iter().enumerate().filter(|(index,_)| !picked.contains(index)).map(|(_,row)| (*row).clone()));
        }
        if sentence_first { self.rows.extend(self.quick_rows.iter().filter(|row| keep_quick(row)).cloned()); }
        if (promoted.is_some() || sentence_first) && !self.manual_selection {
            self.selected=0;
        } else if let Some(previous) = selected_row {
            self.selected = match &previous.target {
                Target::File(file)=>self.rows.iter().position(|row| match &row.target {
                    Target::File(candidate) => same_file_hit(file, candidate), Target::Quick(_) => false,
                }).or_else(|| {
                    (file.segment=="fuzzy_name" || (self.manual_selection && location_paths.contains(file.path.as_str()))).then(|| self.rows.iter().position(|row| match &row.target {
                        Target::File(candidate)=>candidate.path==file.path, _=>false,
                    })).flatten()
                }),
                Target::Quick(action) if self.manual_selection => {
                    let action=serde_json::to_value(action).ok();
                    self.rows.iter().position(|row| row.title==previous.title && match &row.target {
                        Target::Quick(candidate)=>serde_json::to_value(candidate).ok()==action, _=>false,
                    })
                },
                Target::Quick(_)=>(self.selected<self.rows.len()).then_some(self.selected),
            }.unwrap_or(0);
        } else if self.selected >= self.rows.len() {
            self.selected = 0;
        }
    }
}

pub(super) fn same_file_hit(a: &FileHit, b: &FileHit) -> bool {
    a.path == b.path && a.segment == b.segment && a.loc == b.loc && a.loc_end == b.loc_end
}

/// Search is active while work is scheduled or a provider response is outstanding.
pub(super) fn is_searching(state: &State<impl Sized>) -> bool {
    state.file_search_scheduled || state.pending.is_some() || state.pending_meaning.is_some() || state.pending_location.is_some() || state.pending_location_meaning.is_some()
        || state.note_pending || state.filter_support_pending
}


/// Explicit file chips keep file recents only; command and application rows belong in All or Apps.
pub(super) fn quick_rows_under(mut rows: Vec<RowData>, filter: Filter, has_image: bool, notes_mode: bool) -> Vec<RowData> {
    if filter.kinds().is_some() {
        rows.retain(|row| matches!(row.target, Target::File(_))
            || row.kind == "coordinates"
            || (filter == Filter::Notes && matches!(row.target, Target::Quick(Action::OpenNote { .. }))));
    } else if notes_mode || has_image {
        rows.clear();
    }
    rows
}


/// Consecutive sections preserve relevance order rather than collecting all rows of a kind.
pub(super) fn section_runs(rows: &[RowData]) -> Vec<(usize, usize, Group)> {
    let mut runs = Vec::new();
    let mut start = 0;
    while start < rows.len() {
        let group = rows[start].group;
        let mut end = start + 1;
        while end < rows.len() && rows[end].group == group {
            end += 1;
        }
        runs.push((start, end, group));
        start = end;
    }
    runs
}


#[cfg(test)]
mod tests {
    use super::*;

    fn quick(title: &str) -> RowData {
        RowData { group: Group::Quick, other_match: false, kind: "command".into(), icon: String::new(),
            title: title.into(), subtitle: String::new(), badge: String::new(), target: Target::Quick(Action::None) }
    }

    fn file(path: &str, page: f64) -> RowData {
        RowData { group: Group::Document, kind: "pdf".into(), target: Target::File(FileHit {
            path: path.into(), kind: "pdf".into(), segment: "page".into(), segment_id: Some(1),
            loc: Some(page), loc_end: None, excerpt: "matching passage".into(), phrase_match: None, info: Value::Null,
            modified: None, size: None, focus: None, cosine: None, index_state: None, index_detail: None, content_searchable: None,
        }), ..quick(path) }
    }

    fn titles(state: &State<()>) -> Vec<&str> { state.rows.iter().map(|row| row.title.as_str()).collect() }
    #[test]
    fn coordinates_stay_selected_and_keep_filtered_file_results() {
        let coordinate = RowData { kind: "coordinates".into(), title: "30, 31".into(),
            target: Target::Quick(Action::Copy { text: "30, 31".into() }), ..quick("location") };
        let filtered = quick_rows_under(vec![quick("command"), coordinate.clone(), file("photo.jpg", 1.0)], Filter::Images, false, false);
        assert_eq!(filtered.len(), 2);
        let mut state = State::<()>::default();
        state.begin_query(vec![quick("another"), coordinate], false, vec![], "30, 31".into(), false, false);
        state.file_rows = vec![file("photo.jpg", 1.0)];
        state.name_rows = vec![file("/tmp/30, 31", 1.0)];
        state.rebuild();
        assert_eq!(state.rows[0].kind, "coordinates");
        assert_eq!(state.selected, 0);
        assert!(state.rows.iter().any(|row| row.title == "photo.jpg"));
        state.selected = state.rows.iter().position(|row| row.title == "photo.jpg").unwrap();
        state.select_manually();
        state.rebuild();
        assert_eq!(state.rows[state.selected].title, "photo.jpg");
    }


    #[test]
    fn rebuild_preserves_a_selected_passage_when_ranking_changes() {
        let mut state = State::<()>::default();
        state.file_rows = vec![file("book.pdf", 1.0), file("book.pdf", 2.0)];
        state.rebuild(); state.selected = 1;
        state.quick_rows = vec![quick("calculator")];
        state.file_rows.reverse();
        if let Target::File(hit) = &mut state.file_rows[0].target { hit.excerpt = "a refreshed excerpt".into(); }
        state.rebuild();
        assert_eq!(state.selected, 1);
        assert!(matches!(&state.rows[state.selected].target, Target::File(hit) if hit.loc == Some(2.0)));
    }

    #[test]
    fn rebuilding_a_removed_selection_falls_back_to_first_row() {
        let mut state = State::<()>::default();
        state.file_rows = vec![file("gone.pdf", 1.0)]; state.rebuild();
        state.file_rows = vec![file("remaining.pdf", 1.0)];
        state.rebuild();
        assert_eq!(state.selected, 0); assert_eq!(titles(&state), ["remaining.pdf"]);
        state.file_rows.clear(); state.rebuild();
        assert!(state.rows.is_empty()); assert_eq!(state.selected, 0);
    }

    #[test]
    fn chinese_sentence_opens_before_incidental_app_metadata() {
        let mut state = State::<()>::default();
        state.local_query = "switch to smart charging mode".into();
        state.quick_rows = vec![RowData { kind: "app".into(), ..quick("HP") }];
        state.rebuild();
        let mut row = file("charging.pdf", 9.);
        if let Target::File(hit) = &mut row.target { hit.info = serde_json::json!({"matched_sentence_language":"zh"}); }
        state.file_rows = vec![row];
        state.rebuild();
        assert_eq!(titles(&state), ["charging.pdf","HP"]);
        assert_eq!(state.selected, 0);
        state.selected = 1; state.manual_selection = true; state.rebuild();
        assert_eq!(state.selected, 1);
        state.local_query = "switch HP to smart charging mode".into();
        state.rebuild();
        assert_eq!(titles(&state), ["HP","charging.pdf"]);
    }

    #[test]
    fn quick_selection_is_bounded_and_exclusive_rows_hide_files() {
        let mut state = State::<()>::default();
        state.quick_rows = vec![quick("first"), quick("second")];
        state.file_rows = vec![file("report.pdf", 1.0)]; state.rebuild();
        state.selected = 1; state.rebuild(); assert_eq!(state.selected, 1);
        state.exclusive = true; state.rebuild(); assert_eq!(titles(&state), ["first", "second"]);
        state.selected = 9; state.rebuild(); assert_eq!(state.selected, 0);
    }

    #[test]
    fn passage_identity_distinguishes_path_segment_and_both_locations() {
        let Target::File(hit) = file("book.pdf", 1.0).target else { unreachable!() };
        assert!(same_file_hit(&hit, &hit));
        let mut changed = hit.clone(); changed.path = "other.pdf".into(); assert!(!same_file_hit(&hit, &changed));
        let mut changed = hit.clone(); changed.segment = "chunk".into(); assert!(!same_file_hit(&hit, &changed));
        let mut changed = hit.clone(); changed.loc = Some(2.0); assert!(!same_file_hit(&hit, &changed));
        let mut changed = hit.clone(); changed.loc_end = Some(3.0); assert!(!same_file_hit(&hit, &changed));
    }

    #[test]
    fn new_query_discards_old_results_requests_and_errors_but_keeps_session_inputs() {
        let mut state = State::<()>::default();
        state.search = Some(()); state.filter = Filter::Docs;
        state.document_extensions.insert("pdf".into());
        state.query_image = Some(QueryImage { path: "pasted.png".into() });
        state.file_rows = vec![file("old.pdf", 1.0)]; state.rebuild();
        state.pending = Some(7); state.pending_meaning = Some(8); state.meaning_ready=true;
        state.note_error = Some("old error".into()); state.note_truncated = true;
        state.image_error = Some("old image error".into());
        let generation = state.begin_query(vec![quick("new")], false, vec!["pdf".into()], "invoice".into(), true, true);
        assert_eq!(generation, 1); assert_eq!(state.meaning_generation, 1);
        assert_eq!(titles(&state), ["new"]); assert!(state.file_rows.is_empty());
        assert_eq!(state.local_query, "invoice"); assert_eq!(state.intent_kinds, ["pdf"]);
        assert!(state.note_pending && state.emoji_pending);
        assert!(!state.note_truncated); assert!(state.note_error.is_none() && state.image_error.is_none());
        assert!(state.pending.is_none() && state.pending_meaning.is_none());assert!(!state.meaning_ready);
        assert!(state.search.is_some()); assert_eq!(state.filter, Filter::Docs);
        assert!(state.document_extensions.contains("pdf"));
        assert_eq!(state.query_image.unwrap().path, PathBuf::from("pasted.png"));
    }

    #[test]
    fn invalidating_delays_wraps_and_does_not_discard_session_rows() {
        let mut state = State::<()>::default(); state.quick_rows = vec![quick("existing")];
        state.debounce_generation = u64::MAX; state.meaning_generation = u64::MAX;
        state.invalidate_delays();
        assert_eq!((state.debounce_generation, state.meaning_generation), (0, 0));
        assert_eq!(state.quick_rows.len(), 1);
    }

    #[test]
    fn reply_ids_are_rejected_after_a_new_query_or_disconnect() {
        let mut state = State::<()>::default(); state.pending = Some(10); state.pending_meaning = Some(11);
        assert_eq!(state.response_pass(10), Some(SearchPass::Words));
        assert_eq!(state.response_pass(11), Some(SearchPass::Meaning)); assert_eq!(state.response_pass(9), None);
        state.begin_query(Vec::new(), false, Vec::new(), "next".into(), false, false);
        assert_eq!(state.response_pass(10), None); assert_eq!(state.response_pass(11), None);
        state.search = Some(()); state.pending = Some(12); state.pending_meaning = Some(13);
        state.disconnect_search();
        assert!(state.search.is_none() && state.search_off); assert!(!is_searching(&state));
        assert_eq!(state.response_pass(12), None); assert_eq!(state.response_pass(13), None);
    }

    #[test]
    fn semantic_reply_wins_a_poll_while_failed_semantic_reply_preserves_words() {
        let mut state = State::<()>::default(); state.pending = Some(1); state.pending_meaning = Some(2);
        state.complete_search(Some(Some(vec![file("word.pdf", 1.0)])), Some(None), Some("image rejected".into()));
        assert_eq!(state.file_rows[0].title, "word.pdf");
        assert_eq!(state.image_error.as_deref(), Some("image rejected")); assert!(!is_searching(&state));
        state.complete_search(Some(Some(vec![file("word.pdf", 1.0)])), Some(Some(vec![file("meaning.pdf", 2.0)])), None);
        assert_eq!(state.file_rows[0].title, "meaning.pdf");
        state.complete_search(None, Some(None), None); assert_eq!(state.file_rows[0].title, "meaning.pdf");
        state.complete_search(Some(None), None, None); assert_eq!(state.file_rows[0].title, "meaning.pdf");
        state.complete_search(None, None, None); assert_eq!(state.file_rows[0].title, "meaning.pdf");
    }

    #[test]
    fn location_lane_survives_both_passes_and_preserves_manual_selection() {
        let mut state = State::<()>::default();
        let mut clock = quick("Cairo clock"); clock.kind = "city_time".into();
        state.begin_query(vec![clock, quick("Install cairo-git")], false, Vec::new(), "Cairo".into(), false, false);
        state.pending_location = Some((7, 0, 30));
        assert_eq!(state.response_pass(7), Some(SearchPass::Location));
        state.file_rows = vec![file("chosen.jpg", 1.0), file("ordinary.pdf", 1.0)];
        state.rebuild(); state.selected = 2; state.select_manually();
        state.location_active = true;
        state.location_rows = vec![file("chosen.jpg", 0.0), file("geo.jpg", 0.0)];
        state.pending_location = None;
        state.complete_search(Some(Some(vec![file("chosen.jpg", 2.0), file("word.pdf", 1.0)])),
            Some(Some(vec![file("chosen.jpg", 3.0), file("meaning.pdf", 1.0)])), None);
        state.rebuild();
        assert_eq!(titles(&state), ["Cairo clock", "chosen.jpg", "geo.jpg", "Install cairo-git", "meaning.pdf"]);
        assert_eq!(state.rows[state.selected].title, "chosen.jpg");
        state.pending_location = Some((8, 30, 30));
        state.begin_query(Vec::new(), false, Vec::new(), "Berlin".into(), false, false);
        assert_eq!(state.response_pass(8), None);
        assert!(state.location_rows.is_empty() && state.location_clocks.is_empty());
    }

    #[test]
    fn name_lane_survives_semantic_completion_without_duplicate_files() {
        let mut state = State::<()>::default();
        state.name_rows = vec![file("report.pdf", 1.0), file("empty-folder", 1.0)];
        state.rebuild();
        assert_eq!(titles(&state), ["report.pdf", "empty-folder"]);
        state.complete_search(None, Some(Some(vec![file("report.pdf", 2.0), file("other.pdf", 1.0)])), None);
        state.rebuild();
        assert_eq!(titles(&state), ["report.pdf", "other.pdf", "empty-folder"]);
        state.begin_query(Vec::new(), false, Vec::new(), "different".into(), false, false);
        assert!(state.name_rows.is_empty() && state.rows.is_empty());
    }
    #[test]
    fn name_results_include_a_folder_near_the_top_without_reordering_content() {
        let mut state=State::<()>::default();
        state.file_rows=(0..30).map(|n|file(&format!("content{n}.pdf"), 1.0)).collect();
        state.name_rows=(0..7).map(|n|file(&format!("name{n}.pdf"), 1.0)).collect();
        state.name_rows.push(file("content0.pdf", 1.0));
        let mut folder=file("empty folder", 1.0); folder.kind="folder".into();
        state.name_rows.push(folder); state.rebuild();
        assert_eq!(state.rows[..5].iter().map(|row| row.title.clone()).collect::<Vec<_>>(),
                   (0..5).map(|n|format!("content{n}.pdf")).collect::<Vec<_>>());
        assert!(state.rows[5..8].iter().any(|row|row.kind=="folder"));
        assert_eq!(state.rows.iter().filter(|row|row.title=="content0.pdf").count(),1);
        let content: Vec<_>=state.rows.iter().filter(|row|row.title.starts_with("content")).map(|row|row.title.clone()).collect();
        assert_eq!(content,(0..30).map(|n|format!("content{n}.pdf")).collect::<Vec<_>>());
    }
    #[test]
    fn selection_tracks_a_name_result_when_content_supersedes_it() {
        let mut state=State::<()>::default();
        let mut name=file("report.pdf",1.0);
        if let Target::File(hit)=&mut name.target {hit.segment="fuzzy_name".into();}
        state.name_rows=vec![file("other.pdf",1.0),name]; state.rebuild(); state.selected=1;
        state.file_rows=vec![file("different.pdf",1.0),file("report.pdf",7.0)]; state.rebuild();
        assert!(matches!(&state.rows[state.selected].target,Target::File(hit) if hit.path=="report.pdf" && hit.loc==Some(7.0)));
    }
    #[test]
    fn exact_folder_arriving_after_notes_becomes_first_and_auto_selected() {
        let mut state=State::<()>::default();
        state.begin_query(vec![quick("note one"),quick("note two")],false,Vec::new(),"downloads".into(),false,false);
        state.file_rows=vec![file("/docs/content.pdf",1.0)]; state.rebuild();
        let mut folder=file("/home/me/Downloads",1.0); folder.kind="folder".into();
        if let Target::File(hit)=&mut folder.target {hit.kind="folder".into();hit.segment="fuzzy_name".into();}
        state.name_rows=vec![folder]; state.rebuild();
        assert_eq!(titles(&state),["/home/me/Downloads","note one","note two","/docs/content.pdf"]);
        assert_eq!(state.selected,0);
    }
    #[test]
    fn exact_file_reuses_rich_result_after_rank_five_and_deduplicates() {
        let mut state=State::<()>::default(); state.local_query="report.pdf".into();
        state.file_rows=(0..8).map(|n|file(&format!("/other/{n}.pdf"),1.0)).collect();
        state.file_rows.push(file("/docs/report.pdf",7.0));
        state.quick_rows=vec![file("/docs/report.pdf",1.0),quick("note")];
        state.name_rows=vec![file("/docs/report.pdf",1.0)];state.rebuild();
        assert!(matches!(&state.rows[0].target,Target::File(hit) if hit.path=="/docs/report.pdf" && hit.loc==Some(7.0)));
        assert_eq!(state.rows.iter().filter(|row|matches!(&row.target,Target::File(hit) if hit.path=="/docs/report.pdf")).count(),1);
        let others:Vec<_>=state.rows.iter().filter(|row|row.title.starts_with("/other/")).map(|row|row.title.clone()).collect();
        assert_eq!(others,(0..8).map(|n|format!("/other/{n}.pdf")).collect::<Vec<_>>());
    }
    #[test]
    fn partial_fuzzy_and_no_answer_never_promote_a_name_over_notes() {
        let mut state=State::<()>::default();state.quick_rows=vec![quick("note")];
        state.file_rows=vec![file("/content/a.pdf",1.0)]; state.name_rows=vec![file("/home/Downloads",1.0)];
        for query in ["down","downlods","unrelated",""] {
            state.local_query=query.into();state.rebuild();assert_eq!(state.rows[0].title,"note","{query}");
        }
        state.exclusive=true;state.local_query="Downloads".into();state.rebuild();assert_eq!(titles(&state),["note"]);
    }
    #[test]
    fn exact_collisions_keep_name_lane_history_order_and_manual_selection() {
        let mut state=State::<()>::default();
        state.begin_query(vec![quick("chosen note"),quick("another note")],false,Vec::new(),"الاردن".into(),false,false);
        state.selected=1;state.select_manually();
        state.name_rows=vec![file("/partial/الاردن القديم",1.0),file("/chosen/الأُردن",1.0),file("/other/الاردن",1.0)];
        state.rebuild();
        assert_eq!(state.rows[0].title,"/chosen/الأُردن");
        assert_eq!(state.rows[state.selected].title,"another note");
        state.begin_query(vec![quick("note")],false,Vec::new(),"الاردن".into(),false,false);
        state.name_rows=vec![file("/other/الاردن",1.0),file("/chosen/الأُردن",1.0)];state.rebuild();
        assert_eq!(state.rows[0].title,"/other/الاردن");assert_eq!(state.selected,0);
    }
    #[test]
    fn exact_name_preserves_a_manually_selected_content_file() {
        let mut state=State::<()>::default();
        state.begin_query(Vec::new(),false,Vec::new(),"downloads".into(),false,false);
        state.file_rows=vec![file("/docs/first.pdf",1.0),file("/docs/selected.pdf",2.0)];state.rebuild();
        state.selected=1;state.select_manually();
        let mut folder=file("/home/Downloads",1.0);folder.kind="folder".into();
        state.name_rows=vec![folder];state.rebuild();
        assert_eq!(state.rows[0].title,"/home/Downloads");
        assert_eq!(state.rows[state.selected].title,"/docs/selected.pdf");
    }

    #[test]
    fn busy_state_covers_each_search_source_but_not_emoji_or_preview_work() {
        let mut state = State::<()>::default(); assert!(!is_searching(&state));
        state.pending = Some(1); assert!(is_searching(&state)); state.pending = None;
        state.pending_meaning = Some(2); assert!(is_searching(&state)); state.pending_meaning = None;
        state.note_pending = true; assert!(is_searching(&state)); state.note_pending = false;
        state.emoji_pending = true; state.preview_pending = true; assert!(!is_searching(&state));
    }

    #[test]
    fn routing_respects_explicit_tabs_and_note_prefix_scope() {
        for filter in Filter::ALL {
            let modes = QueryModes::new(filter, "note: invoice", false);
            assert_eq!(modes.file, filter.kinds().is_some());
            assert_eq!(modes.document, filter == Filter::Docs);
            assert_eq!(modes.notes, matches!(filter, Filter::All | Filter::Notes));
            assert_eq!(modes.apps, filter == Filter::Apps);
            assert_eq!(modes.clipboard, filter == Filter::Clipboard);
            assert_eq!(modes.history, filter == Filter::History);
            assert!(!modes.empty_recents);
        }
        assert!(!QueryModes::new(Filter::All, "invoice", false).notes);
        for filter in Filter::ALL {
            assert_eq!(QueryModes::new(filter, "  ", false).empty_recents, !matches!(filter, Filter::Clipboard | Filter::History));
            assert!(!QueryModes::new(filter, "", true).empty_recents);
        }
    }

    #[test]
    fn file_filters_exclude_commands_and_notes_allow_only_local_note_actions() {
        let note = RowData { target: Target::Quick(Action::OpenNote { id: "local".into() }), ..quick("note") };
        let rows = vec![quick("command"), note, file("report.pdf", 1.0)];
        for filter in [Filter::Images, Filter::Docs, Filter::Audio, Filter::Video, Filter::Code] {
            let kept = quick_rows_under(rows.clone(), filter, false, false);
            assert_eq!(kept.len(), 1); assert_eq!(kept[0].title, "report.pdf");
        }
        let kept = quick_rows_under(rows.clone(), Filter::Notes, false, false);
        assert_eq!(kept.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["note", "report.pdf"]);
        assert_eq!(quick_rows_under(rows.clone(), Filter::All, false, false).len(), 3);
        assert!(quick_rows_under(rows.clone(), Filter::All, true, false).is_empty());
        assert!(quick_rows_under(rows, Filter::All, false, true).is_empty());
    }

    #[test]
    fn section_runs_preserve_interleaved_relevance_order() {
        let mut image = file("image.png", 1.0); image.group = Group::Image;
        let rows = vec![quick("first"), quick("second"), image, quick("third")];
        assert_eq!(section_runs(&rows), [(0, 2, Group::Quick), (2, 3, Group::Image), (3, 4, Group::Quick)]);
        assert!(section_runs(&[]).is_empty());
    }

    #[test]
    fn every_filter_and_result_kind_has_a_stable_nonempty_presentation() {
        for filter in Filter::ALL {
            assert!(!filter.label().is_empty()); assert!(!filter.icon().is_empty()); assert!(!filter.mode().is_empty());
            if filter != Filter::History { assert_eq!(Filter::from_mode(filter.mode()), Some(filter)); }
        }
        assert_eq!(Filter::from_mode(" PDF "), Some(Filter::Docs)); assert_eq!(Filter::from_mode("unknown"), None);
        for kind in ["screenshot", "image", "note", "video", "audio", "code", "setting", "pdf", "unknown"] {
            assert!(!Group::from_kind(kind).title().is_empty());
        }
        for group in [Group::Recent, Group::Apps, Group::Settings, Group::Clipboard, Group::History] { assert!(!group.title().is_empty()); }
    }
}

/// Keyboard movement clamps at either end; the sentinel means no row is selected yet.
pub(super) fn next_selection(selected: usize, length: usize, delta: i32) -> Option<usize> {
    if length == 0 { return None; }
    Some(if selected == usize::MAX {
        if delta < 0 { length - 1 } else { 0 }
    } else if delta < 0 {
        selected.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        (selected + delta.unsigned_abs() as usize).min(length - 1)
    })
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    #[test]
    fn navigation_handles_empty_unselected_boundaries_and_large_steps() {
        assert_eq!(next_selection(0, 0, 1), None);
        assert_eq!(next_selection(usize::MAX, 3, -1), Some(2));
        assert_eq!(next_selection(usize::MAX, 3, 1), Some(0));
        assert_eq!(next_selection(usize::MAX, 3, 0), Some(0));
        assert_eq!(next_selection(0, 3, -1), Some(0));
        assert_eq!(next_selection(1, 3, -1), Some(0));
        assert_eq!(next_selection(1, 3, 1), Some(2));
        assert_eq!(next_selection(2, 3, 1), Some(2));
        assert_eq!(next_selection(1, 3, i32::MIN), Some(0));
        assert_eq!(next_selection(1, 3, i32::MAX), Some(2));
        assert_eq!(next_selection(0, 1, 1), Some(0));
    }
}
