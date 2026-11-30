//! Session facade for ordered result providers and the shared action dispatcher.
//!
//! Providers construct rows; the coordinator schedules required reads/refreshes through session services.
//! Legacy entry points and action JSON remain available to desktop, CLI and serve clients.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use snapx_platform_api::{IntegrationPlan, SettingsSource};

use crate::paths;
use crate::quick::apps::{self, AppEntry};
use crate::quick::city_time;
use crate::quick::clipboard::ClipboardStore;
use crate::quick::emoji;
use crate::quick::symbols;
use crate::quick::intent;
use crate::quick::notes;
use crate::quick::quicklinks::{self, Kind};
use crate::quick::rates;
use crate::quick::stocks::{self, Instrument, Point, StockEvent, StockProvider, StockStore, View};
use crate::quick::stock_view;
use crate::quick::snippets::Snippets;
use crate::quick::web;
use crate::quick::{self, Action as QuickAction};

pub use crate::actions::Action;
mod model;
pub use model::{QueryContext, QueryPlan, Reply, Row};
pub mod providers;
mod coordinator;
pub mod settings;
mod services;
pub(crate) mod routing;

/// How many rows each lane may contribute.
const APP_LIMIT: usize = 4;
const CLIPBOARD_LIMIT: usize = 5;
const SNIPPET_LIMIT: usize = 5;
const EMOJI_LIMIT: usize = 8;

/// The clipboard history kept in memory: enough for a session, trims itself on write anyway.
const CLIPBOARD_CAPACITY: usize = 500;

pub struct Launcher {
    /// The installed applications. Behind a `RefCell` because a package can be installed while the panel lives.
    apps: RefCell<Vec<AppEntry>>,
    /// Native desktop settings panels (GNOME control center panels and KDE KCMs).
    settings: RefCell<Vec<AppEntry>>,
    integration: Option<IntegrationPlan>,
    omarchy_menu: RefCell<quick::omarchy::MenuCache>,
    /// Explicit clients and tests may own their usage history; the desktop reads the live default when absent.
    usage_cache: RefCell<apps::UsageCache>,
    query_usage: RefCell<Option<apps::UsageSnapshot>>,
    query_active: Cell<bool>,
    discovery: RefCell<Option<apps::Discovery>>,
    settings_discovery: RefCell<Option<apps::Discovery>>,
    discovery_since: Option<Instant>,
    catalog: RefCell<CatalogState>,

    pub clipboard: Option<ClipboardStore>,
    pub snippets: Snippets,
    quicklinks: quicklinks::Quicklinks,
    pub shortcuts: HashMap<String, String>,
    pub aliases: HashMap<String, String>,
    pub rates: Option<HashMap<String, f64>>,
    pub timer: RefCell<crate::quick::timer::Timer>,
    rate_state: RefCell<RateState>,
    backfill: RefCell<BackfillState>,
    stock_state: RefCell<stocks::StockState>,
    stock_store: StockStore,
    stock_provider: Arc<dyn StockProvider>,
    stock_events: RefCell<Receiver<StockEvent>>,
    stock_sender: mpsc::Sender<StockEvent>,
    stock_debounce: RefCell<Option<(Instrument, View, Instant)>>,
    resolution_debounce: RefCell<Option<(String, Vec<Instrument>, Instant)>>,
    settings_cache: RefCell<Option<crate::settings::SettingsCache>>,
}

/// Scope guard for one query's usage snapshot, with no RefCell borrow held across UI callbacks.
#[must_use]
pub struct QuerySession<'a> {
    launcher: &'a Launcher,
    previous: Option<apps::UsageSnapshot>,
    previous_active: bool,
}
impl Drop for QuerySession<'_> {
    fn drop(&mut self) {
        self.launcher.query_usage.replace(self.previous.take());
        self.launcher.query_active.set(self.previous_active);
    }
}

#[derive(Default)]
struct CatalogState {
    query: Option<String>,
    changed: Option<Instant>,
    pending: Option<Receiver<Vec<Row>>>,
    result: Option<(String, Instant, Vec<Row>)>,
}

/// When each pair's recent days were last requested, and the workers still running.
/// A pair is retried after a failure; a completed pair costs only the history read.
#[derive(Default)]
struct BackfillState {
    requested: HashMap<String, Instant>,
    pending: Vec<Receiver<()>>,
}

/// How long a pair's backfill request is left alone before it may run again.
const BACKFILL_RETRY: Duration = Duration::from_secs(300);

#[derive(Default)]
struct RateState {
    enabled: bool,
    table: Option<rates::Rates>,
    pending: Option<Receiver<(Option<rates::Rates>, bool)>>,
    last_refresh_succeeded: Option<bool>,
    last_attempt: Option<Instant>,
}

impl RateState {
    fn can_start(&self, force: bool) -> bool {
        self.enabled && self.pending.is_none()
            && (force || !self.last_attempt.is_some_and(|t| t.elapsed() < Duration::from_secs(60)))
    }
}


fn startup_instruments(state: &stocks::StockState, defaults: &[Instrument]) -> Vec<Instrument> {
    let mut instruments = defaults.to_vec();
    for id in state.history.tracked().into_iter().take(20) {
        let Some(instrument) = stocks::instrument_for_id(&id) else {
            continue;
        };
        if !instruments.iter().any(|known| known.id == instrument.id) {
            instruments.push(instrument);
        }
    }
    instruments.truncate(20);
    instruments
}

/// Keep desktop discovery across protocol requests. Other launcher inputs are still read
/// from disk for each request, so edits to aliases, snippets and shortcuts remain live.
pub struct DesktopCatalog {
    integration: IntegrationPlan,
    apps: Vec<AppEntry>,
    settings: Vec<AppEntry>,
    app_scan: apps::Discovery,
    settings_scan: Option<apps::Discovery>,
}

impl DesktopCatalog {
    pub fn from_environment() -> Self {
        let integration = quick::integration::detect();
        let apps = apps::scan();
        let settings = quick::desktop_settings::scan(&integration);
        let since = Instant::now();
        let settings_scan = matches!(integration.settings, Some(SettingsSource::Gnome | SettingsSource::Kde))
            .then(|| apps::Discovery::settings_after_initial_scan_at(integration.clone(), since));
        Self { integration, apps, settings,
            app_scan: apps::Discovery::after_initial_scan_at(since), settings_scan }
    }

    pub fn suggest(&mut self, query: &str) -> Reply {
        self.app_scan.request();
        if let Some(apps) = self.app_scan.poll() {
            self.apps = apps;
        }
        if let Some(scan) = &mut self.settings_scan {
            scan.request();
            if let Some(settings) = scan.poll() {
                self.settings = settings;
            }
        }
        let mut launcher = Launcher::with_environment_data(self.apps.clone());
        launcher.integration = Some(self.integration.clone());
        launcher.settings.replace(self.settings.clone());
        launcher.suggest_headless(query)
    }
}

impl Launcher {
    pub fn new(
        apps: Vec<AppEntry>,
        clipboard: Option<ClipboardStore>,
        snippets: Snippets,
        shortcuts: HashMap<String, String>,
        aliases: HashMap<String, String>,
        rates: Option<HashMap<String, f64>>,
    ) -> Self {
        let quicklinks = quicklinks::Quicklinks::new(snippets.path().with_file_name("quicklinks.json"));
        let (stock_sender, stock_events) = mpsc::channel();
        Self {
            apps: RefCell::new(apps),
            settings: RefCell::new(Vec::new()),
            integration: None,
            omarchy_menu: RefCell::new(Default::default()),
            usage_cache: RefCell::new(apps::UsageCache::new(apps::usage_path())),
            query_usage: RefCell::new(None),
            query_active: Cell::new(false),
            discovery: RefCell::new(None),
            settings_discovery: RefCell::new(None),
            discovery_since: None,
            catalog: RefCell::new(CatalogState::default()),

            clipboard,
            snippets,
            quicklinks,
            shortcuts,
            aliases,
            rates,
            timer: RefCell::new(Default::default()),
            rate_state: RefCell::new(RateState::default()),
            backfill: RefCell::new(BackfillState::default()),
            stock_state: RefCell::new(stocks::StockState::default()),
            stock_store: StockStore::default(),
            stock_provider: Arc::new(stocks::LiveProvider),
            stock_events: RefCell::new(stock_events),
            stock_sender,
            stock_debounce: RefCell::new(None),
            resolution_debounce: RefCell::new(None),
            settings_cache: RefCell::new(None),
        }
    }

    /// Use a client-owned app history without reading or changing the desktop's usage file.
    /// Reads stay live, so launches made by another client are visible on the next query.
    pub fn with_app_usage_path(mut self, path: PathBuf) -> Self {
        self.usage_cache = RefCell::new(apps::UsageCache::new(path));
        self
    }

    fn usage_snapshot(&self) -> apps::UsageSnapshot {
        if let Some(snapshot) = self.query_usage.borrow().clone() {
            return snapshot;
        }
        let snapshot = self.usage_cache.borrow_mut().snapshot();
        if self.query_active.get() {
            self.query_usage.replace(Some(snapshot.clone()));
        }
        snapshot
    }
    fn rank_apps(&self, query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
        self.usage_snapshot().rank(query, entries, limit)
    }
    /// Pin one usage revision for all lanes in this query. Nested callbacks restore the outer snapshot.
    pub fn query_session(&self) -> QuerySession<'_> {
        let snapshot = self.usage_cache.borrow_mut().snapshot();
        self.lazy_query_session(Some(snapshot))
    }
    /// A provider query does not read usage until the app lane actually needs it.
    fn lazy_query_session(&self, usage: Option<apps::UsageSnapshot>) -> QuerySession<'_> {
        let pinned = usage.or_else(|| self.query_usage.borrow().clone());
        QuerySession {
            launcher: self,
            previous: self.query_usage.replace(pinned),
            previous_active: self.query_active.replace(true),
        }
    }
    pub fn usage_content_reads(&self) -> u64 {
        self.usage_cache.borrow().content_reads()
    }

    /// The launcher as the desktop session configures it: installed apps, the clipboard database, the snippet file,
    /// the shortcut and alias maps, and the cached currency table (read, never fetched).
    pub fn from_environment() -> Self {
        Self::environment(false)
    }

    /// Desktop construction returns immediately and discovers apps on one bounded background worker.
    /// The synchronous constructor remains available for one-shot CLI clients.
    pub fn from_environment_async() -> Self {
        Self::environment(true)
    }

    fn environment(background_apps: bool) -> Self {
        let mut launcher = Self::with_environment_data(if background_apps { Vec::new() } else { apps::scan() });
        launcher.discovery_since = Some(Instant::now());
        let integration = quick::integration::detect();
        if background_apps {
            *launcher.discovery.borrow_mut() = Some(apps::Discovery::new());
            if integration.settings.is_some_and(|source| source != SettingsSource::Omarchy) {
                *launcher.settings_discovery.borrow_mut() = Some(apps::Discovery::settings(integration.clone()));
            }
        } else {
            *launcher.settings.borrow_mut() = quick::desktop_settings::scan(&integration);
        }
        launcher.integration = Some(integration);
        launcher
    }

    fn with_environment_data(apps: Vec<AppEntry>) -> Self {
        let config = config_directory();
        let cached = rates::Rates::load(&rates::default_path());
        // Seed the saved history with the table already on disk.
        if let Some(table) = &cached {
            rates::record(&rates::default_history_path(), table);
        }
        let mut launcher = Self::new(
            apps,
            ClipboardStore::open(
                &paths::support().join("clipboard.sqlite"),
                CLIPBOARD_CAPACITY,
            )
            .ok(),
            Snippets::load(&Snippets::default_path()),
            read_map(&config.join("shortcuts.json"), "shortcuts"),
            read_map(&config.join("aliases.json"), "aliases"),
            cached.as_ref().map(|table| table.rates.clone()),
        );
        *launcher.settings_cache.borrow_mut() = Some(crate::settings::SettingsCache::new(paths::settings_file()));
        { let mut state = launcher.rate_state.borrow_mut(); state.enabled = true; state.table = cached; }
        let store = StockStore::default();
        let mut stock_state = stocks::StockState { enabled: true, ..Default::default() };
        stock_state.quotes = store.load_quotes();
        stock_state.history = store.load_history();
        stock_state.symbols = store.load_symbols();
        *launcher.stock_state.borrow_mut() = stock_state;
        launcher.stock_store = store;
        launcher
    }

    /// Schedule discovery at the existing two-second cadence and install any completed snapshot.
    /// Directory reads and desktop-entry parsing never run on the caller's typing/GTK thread.
    pub fn rescan_apps(&self) -> bool {
        {
            let mut slot = self.discovery.borrow_mut();
            if slot.is_none() {
                if let Some(since) = self.discovery_since {
                    *slot = Some(apps::Discovery::after_initial_scan_at(since));
                }
            }
            if let Some(discovery) = slot.as_mut() {
                discovery.request();
            }
        }
        {
            let mut slot = self.settings_discovery.borrow_mut();
            if slot.is_none() {
                if let Some(plan) = self.integration().filter(|plan| matches!(plan.settings, Some(SettingsSource::Gnome | SettingsSource::Kde))) {
                    if let Some(since) = self.discovery_since {
                        *slot = Some(apps::Discovery::settings_after_initial_scan_at(plan.clone(), since));
                    }
                }
            }
            if let Some(discovery) = slot.as_mut() {
                discovery.request();
            }
        }
        let apps_changed = self.poll_apps();
        let settings_changed = self.poll_settings();
        apps_changed || settings_changed
    }
    pub fn poll_apps(&self) -> bool {
        let scanned = self
            .discovery
            .borrow_mut()
            .as_mut()
            .and_then(apps::Discovery::poll);
        let Some(scanned) = scanned else {
            return false;
        };
        let mut current = self.apps.borrow_mut();
        if *current == scanned {
            return false;
        }
        *current = scanned;
        true
    }
    pub fn poll_settings(&self) -> bool {
        let scanned = self
            .settings_discovery
            .borrow_mut()
            .as_mut()
            .and_then(apps::Discovery::poll);
        let Some(scanned) = scanned else {
            return false;
        };
        let mut current = self.settings.borrow_mut();
        if *current == scanned {
            return false;
        }
        *current = scanned;
        true
    }

    /// The Apps tab: installed apps ranked by the query, or by frecency when it is empty.
    pub fn app_rows(&self, query: &str, limit: usize) -> Vec<Row> {
        let entries = self.apps.borrow();
        self.rank_apps(query, &entries, limit)
            .into_iter()
            .enumerate()
            .map(|(index, entry)| app_row(&entry, 880.0 - index as f64))
            .collect()
    }

    pub fn recent_app_rows(&self, limit: usize) -> Vec<(Row, i64)> {
        let entries = self.apps.borrow();
        let recent = self.usage_snapshot().recent(&entries, limit);
        recent
            .into_iter()
            .map(|(entry, at)| (app_row(&entry, 880.0), at))
            .collect()
    }

    pub fn integration(&self) -> Option<&IntegrationPlan> {
        self.integration.as_ref()
    }

    pub fn with_omarchy_entries<T>(&self, visit: impl FnOnce(&[quick::omarchy::Entry]) -> T) -> T {
        if self.integration().is_some_and(|plan| plan.actions.is_some()) {
            if let Some((default, extension)) = quick::omarchy::paths() {
                return visit(self.omarchy_menu.borrow_mut().entries(&default, &extension));
            }
        }
        visit(&[])
    }

    pub fn settings_rows(&self, query: &str, limit: usize) -> Vec<Row> {
        if query.trim().chars().count() < 2 {
            return Vec::new();
        }
        let Some(source) = self.integration().and_then(|plan| plan.settings) else { return Vec::new() };
        let entries = self.settings.borrow();
        self.usage_snapshot().rank_settings(query, &entries, limit)
            .into_iter()
            .enumerate()
            .map(|(index, entry)| setting_row(source, &entry, query, 860.0 - index as f64))
            .collect()
    }

    /// Every row for one keystroke, quick first, then alias/apps, clipboard, snippets and emoji.
    pub fn suggest(&self, query: &str) -> Reply {
        self.suggest_inner(query, true)
    }

    /// Resolve resource commands for one-shot clients without blocking GTK's keystroke path.
    pub fn suggest_headless(&self, query: &str) -> Reply {
        let mut context = self.query_context(query, true);
        context.sample_resources = true;
        self.suggest_context(&context)
    }

    /// For graphical clients that run note searches on a worker thread.
    pub fn suggest_deferred_notes(&self, query: &str) -> Reply {
        self.suggest_inner(query, false)
    }

    /// Installed app entries used by the background resource sampler.
    pub fn resource_apps(&self) -> Vec<AppEntry> { self.apps.borrow().clone() }

    /// Every clipboard row for an explicit history view: an empty query lists pins first and then the newest
    /// entries, while a query searches all saved text, image titles and file-list titles.
    pub fn clipboard_rows(&self, query: &str, limit: usize) -> Vec<Row> {
        let Some(store) = &self.clipboard else { return Vec::new() };
        let text = query.trim();
        let entries = if text.is_empty() {
            store.entries(limit)
        } else {
            store.search(text, limit)
        };
        entries.unwrap_or_default().into_iter().enumerate()
            .map(|(index, entry)| clipboard_row(&entry, 900.0 - index as f64))
            .collect()
    }

    fn suggest_inner(&self, query: &str, search_notes: bool) -> Reply {
        self.suggest_context(&self.query_context(query, search_notes))
    }

    fn query_context(&self, query: &str, search_notes: bool) -> QueryContext {
        let mut context = QueryContext::new(query, 0, search_notes);
        context.settings = self.settings_cache.borrow_mut().as_mut().map(|cache| cache.snapshot());
        context
    }
    pub fn suggest_context(&self, context: &QueryContext) -> Reply {
        self.query_plan(context).reply
    }
    pub fn query_plan(&self, context: &QueryContext) -> QueryPlan {
        // Network services use the latest on-disk policy even if a worker outlives this query.
        coordinator::plan(self, context)
    }

    /// Resolve placeholders only when a snippet is selected, never while building search results.
    pub(crate) fn expand_snippet(&self, text: &str, read_clipboard: impl FnOnce() -> Result<String>) -> Result<String> {
        let clipboard = if text.contains("{clipboard}") { read_clipboard()? } else { String::new() };
        self.snippets.expand(text, &clipboard)
    }

    /// Execute using the direct client's historical policy.
    pub fn execute(&self, action: &Action) -> Result<()> {
        self.execute_for(action, crate::actions::ClientContext::cli())
    }
    pub fn execute_for(&self, action: &Action, context: crate::actions::ClientContext) -> Result<()> {
        crate::actions::execute(action, &context, self, &mut crate::actions::NativePorts::default()).map(|_| ())
    }
    /// Settings gate shared by in-process execution and remote-shell effect planning.
    pub fn action_enabled(&self, action: &Action) -> bool {
        self.settings_cache.borrow_mut().as_mut().map(|cache| {
            let snapshot = cache.snapshot();
            snapshot.status().is_none() && self.action_allowed(action, "", snapshot.value())
        }).unwrap_or(true)
    }
    /// Reject a stale row after its provider or command action has been disabled.
    pub fn action_allowed(&self, action: &Action, kind: &str, value: &serde_json::Value) -> bool {
        let config = settings::Config::from_settings(value);
        if let Some((source, id)) = self.legacy_setting_target(action) {
            return config.action_allowed(&Action::OpenSetting { source, id }, "setting");
        }
        config.action_allowed(action, kind)
    }
    /// The market bare tickers try first; explicit `VENUE:TICKER` always wins.
    pub fn home_market(&self) -> String {
        let mut cache = self.settings_cache.borrow_mut();
        let Some(cache) = cache.as_mut() else { return "EGX".into() };
        let snapshot = cache.snapshot();
        if snapshot.status().is_some() { return "EGX".into(); }
        settings::Config::from_settings(snapshot.value()).home_market
    }

    fn network_policy(&self, stocks: bool) -> settings::NetworkPolicy {
        let mut cache = self.settings_cache.borrow_mut();
        let Some(cache) = cache.as_mut() else { return settings::NetworkPolicy::default() };
        let snapshot = cache.snapshot();
        if snapshot.status().is_some() { return settings::NetworkPolicy { cache_only: true, ..Default::default() }; }
        settings::network_policy(snapshot.value(), stocks)
    }
    fn provider_enabled(&self, id: &str) -> bool {
        let mut cache = self.settings_cache.borrow_mut();
        let Some(cache) = cache.as_mut() else { return true };
        let snapshot = cache.snapshot();
        snapshot.status().is_none() && snapshot.value().get("launcher").and_then(|v| v.get("providers"))
            .and_then(|v| v.get(id)).and_then(|v| v.get("enabled")).and_then(serde_json::Value::as_bool).unwrap_or(true)
    }
    fn network_settings_path(&self) -> Option<PathBuf> {
        self.settings_cache.borrow_mut().as_mut().map(|cache| cache.snapshot().path().to_path_buf())
    }
    pub(crate) fn action_app(&self, id: &str) -> Result<AppEntry> {
        self.apps.borrow().iter().find(|app| app.id == id).cloned()
            .with_context(|| format!("no installed application {id}"))
    }

    pub(crate) fn action_setting(&self, source: SettingsSource, id: &str) -> Result<AppEntry> {
        anyhow::ensure!(self.integration().and_then(|plan| plan.settings) == Some(source),
            "This settings provider is unavailable in the current desktop session");
        self.settings.borrow().iter().find(|entry| entry.id == id).cloned()
            .with_context(|| format!("no installed settings panel {id}"))
    }

    // Older clients used the application ID or the System Settings URL as the entire action.
    pub(crate) fn legacy_setting_target(&self, action: &Action) -> Option<(SettingsSource, String)> {
        let source = self.integration()?.settings?;
        let entries = self.settings.borrow();
        let entry = match action {
            Action::LaunchApp { id, files } if files.is_empty() && self.action_app(id).is_err() => {
                entries.iter().find(|entry| entry.id == *id)
            }
            Action::OpenUrl { url } if source == SettingsSource::MacOs => {
                entries.iter().find(|entry| entry.exec == *url)
            }
            _ => None,
        };
        entry.map(|entry| (source, entry.id.clone()))
    }
    pub(crate) fn record_app_launch(&self, id: &str) {
        let _ = self.usage_cache.borrow_mut().record_launch(id);
    }

    /// The exact alias row: a URL template opens, anything else names a desktop entry.
    fn alias_row(&self, query: &str) -> Option<Row> {
        let key = query.trim();
        if key.is_empty() {
            return None;
        }
        let (name, target) = self
            .aliases
            .iter()
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(key))
            .map(|(name, target)| (name.as_str(), target.trim()))?;
        if target.is_empty() {
            return None;
        }
        if target.starts_with("http://") || target.starts_with("https://") {
            let url = target.replace("{query}", &web::encode_component(key));
            return Some(Row {
                kind: "alias".into(),
                title: name.trim().to_string(),
                subtitle: url.clone(),
                icon: "web-browser-symbolic".into(),
                action: Action::OpenUrl { url },
                score: 900.0,
            });
        }
        Some(Row {
            kind: "alias".into(),
            title: name.trim().to_string(),
            subtitle: target.to_string(),
            icon: "application-x-executable-symbolic".into(),
            action: Action::LaunchApp { id: target.to_string(), files: Vec::new() },
            score: 900.0,
        })
    }
}

/// Parse an explicit note search for clients that schedule I/O separately.
pub fn note_search_query(query: &str) -> Option<String> {
    match note_command(query) {
        Some(NoteCommand::Search(query)) => Some(query),
        _ => None,
    }
}

pub fn note_rows(query: &str) -> Vec<Row> {
    notes::search(&notes::directory(), query, 20).into_iter().map(note_row).collect()
}

pub fn note_row(note: notes::Note) -> Row {
    Row {
        kind: "note".into(), title: note.text.lines().next().unwrap_or("").chars().take(120).collect(),
        subtitle: "Local note · Enter edits or deletes".into(), icon: "text-x-generic-symbolic".into(),
        action: Action::OpenNote { id: note.id }, score: 900.0,
    }
}

fn quicklink_query(query: &str) -> Option<String> {
    let query = query.trim();
    if query.eq_ignore_ascii_case("links") { Some(String::new()) } else { strip_word(query, "links") }
}

enum NoteCommand { Create(String), Search(String) }

fn note_command(query: &str) -> Option<NoteCommand> {
    let query = query.trim();
    if query.eq_ignore_ascii_case("notes") { return Some(NoteCommand::Search(String::new())); }
    if let Some((prefix, rest)) = query.split_once(char::is_whitespace) {
        let rest = rest.trim();
        if prefix.eq_ignore_ascii_case("notes") { return Some(NoteCommand::Search(rest.to_string())); }
        if prefix.eq_ignore_ascii_case("note") {
            if let Some((verb, text)) = rest.split_once(char::is_whitespace) {
                let text = text.trim();
                if verb.eq_ignore_ascii_case("new") && !text.is_empty() { return Some(NoteCommand::Create(text.to_string())); }
            }
        }
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
enum ClipboardControl { Pause, Resume, Status }

fn clipboard_control_query(query: &str) -> Option<ClipboardControl> {
    let query = query.trim();
    let rest = strip_word(query, "cb").or_else(|| strip_word(query, "clipboard"))?;
    if rest.eq_ignore_ascii_case("pause") { Some(ClipboardControl::Pause) }
    else if rest.eq_ignore_ascii_case("resume") { Some(ClipboardControl::Resume) }
    else if rest.eq_ignore_ascii_case("status") { Some(ClipboardControl::Status) }
    else { None }
}

/// `cb words` and `clipboard words`; `recent` lists newest first, and bare lists pins first.
fn clipboard_query(query: &str) -> Option<String> {
    let trimmed = query.trim();
    for prefix in ["clipboard", "cb"] {
        if trimmed.eq_ignore_ascii_case(prefix) {
            return Some(String::new());
        }
        if let Some(rest) = strip_word(trimmed, prefix) {
            return Some(rest);
        }
    }
    None
}

/// `snip words` and `snippet words`; the bare words list the first snippets.
fn snippet_query(query: &str) -> Option<String> {
    let trimmed = query.trim();
    for prefix in ["snippet", "snip"] {
        if trimmed.eq_ignore_ascii_case(prefix) {
            return Some(String::new());
        }
        if let Some(rest) = strip_word(trimmed, prefix) {
            return Some(rest);
        }
    }
    None
}

/// `:smile` and `emoji smile`.
fn emoji_query(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if let Some(rest) = trimmed.strip_prefix(':') {
        let name = rest.trim();
        return (!name.is_empty()).then(|| name.to_string());
    }
    strip_word(trimmed, "emoji")
}

fn picker_query(query: &str) -> Option<(symbols::Kind, String)> {
    let query = query.trim();
    for (word, kind) in [("symbol", symbols::Kind::Symbol), ("symbols", symbols::Kind::Symbol), ("emoticon", symbols::Kind::Emoticon), ("emoticons", symbols::Kind::Emoticon)] {
        if query.eq_ignore_ascii_case(word) { return Some((kind, String::new())); }
        if let Some(text) = strip_word(query, word) { return Some((kind, text)); }
    }
    None
}

/// The remainder after `prefix` and its following space, case-insensitively; `None` when the space is missing.
fn strip_word(text: &str, prefix: &str) -> Option<String> {
    let head = text.get(..prefix.len())?;
    if text.len() <= prefix.len() || !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &text[prefix.len()..];
    rest.strip_prefix(char::is_whitespace).map(|rest| rest.trim().to_string())
}

fn app_row(entry: &AppEntry, score: f64) -> Row {
    let subtitle = if !entry.comment.trim().is_empty() {
        entry.comment.trim().to_string()
    } else {
        entry.generic.trim().to_string()
    };
    Row {
        kind: "app".into(),
        title: entry.name.clone(),
        subtitle,
        icon: if entry.icon.trim().is_empty() {
            "application-x-executable-symbolic".into()
        } else {
            entry.icon.clone()
        },
        action: Action::LaunchApp { id: entry.id.clone(), files: Vec::new() },
        score,
    }
}

fn setting_row(source: SettingsSource, entry: &AppEntry, query: &str, score: f64) -> Row {
    let subtitle = if source == SettingsSource::MacOs {
        let mut path = format!("{} → {}", source.label(), entry.name);
        if let Some(topic) = apps::matching_settings_topic(query, entry) {
            path.push_str(" → ");
            path.push_str(topic);
        }
        path
    } else if !entry.comment.trim().is_empty() {
        entry.comment.trim().to_string()
    } else {
        entry.generic.trim().to_string()
    };
    Row {
        kind: "setting".into(),
        title: entry.name.clone(),
        subtitle,
        icon: if entry.icon.trim().is_empty() {
            "preferences-system-symbolic".into()
        } else {
            entry.icon.clone()
        },
        action: Action::OpenSetting { source, id: entry.id.clone() },
        score,
    }
}

fn clipboard_row(entry: &crate::quick::clipboard::ClipboardEntry, score: f64) -> Row {
    Row {
        kind: "clipboard".into(),
        title: entry.text.clone(),
        subtitle: format!("Clipboard · {}{}", entry.kind, if entry.pinned { " · Pinned" } else { "" }),
        icon: "edit-paste-symbolic".into(),
        action: if entry.kind == "image" { Action::RestoreClipboardImage { text: entry.text.clone(), id: entry.id, pinned: entry.pinned } }
            else if entry.kind == "files" { Action::RestoreClipboardFiles { text: entry.text.clone(), id: entry.id, pinned: entry.pinned } }
            else { Action::CopyClipboard { text: entry.text.clone(), id: entry.id, pinned: entry.pinned } },
        score,
    }
}

fn snippet_row(snippet: &crate::quick::snippets::Snippet, score: f64) -> Row {
    Row {
        kind: "snippet".into(),
        title: snippet.title.clone(),
        subtitle: format!("Snippet · {}", snippet.trigger),
        icon: "accessories-text-editor-symbolic".into(),
        action: Action::CopySnippet { text: snippet.text.clone() },
        score,
    }
}

fn emoji_row(found: &emoji::Emoji, score: f64) -> Row {
    Row {
        kind: "emoji".into(),
        title: found.character.clone(),
        subtitle: found.name.clone(),
        icon: "face-smile-symbolic".into(),
        action: Action::Copy { text: found.character.clone() },
        score,
    }
}

/// The identity dedupe uses: a row is only a twin when kind, title and effect all match.
fn row_key(row: &Row) -> String {
    let effect = match &row.action {
        Action::Copy { text } => format!("copy:{text}"),
        Action::CopySnippet { text } => format!("snippet:{text}"),
        Action::CopyClipboard { id, .. } | Action::RestoreClipboardImage { id, .. } | Action::RestoreClipboardFiles { id, .. } => format!("clipboard:{id}"),
        Action::PinClipboard { id, pinned } => format!("clipboard-pin:{id}:{pinned}"),
        Action::SetClipboardCapture { enabled } => format!("clipboard-capture:{enabled}"),
        Action::DeleteClipboard { id, text } => format!("clipboard-delete:{id}:{text}"),
        Action::ClearClipboard => "clipboard-clear".into(),
        Action::OpenFileBuffer => "file-buffer".into(),
        Action::AddBundleToBuffer => "bundle-to-buffer".into(),
        Action::StartTimer { seconds, name } => format!("timer:{seconds}:{name}"),
        Action::CancelTimer { name } => format!("timer:cancel:{name}"),
        Action::RestoreBackup { source } => format!("restore:{source}"),
        Action::ExportBackup { destination } => format!("backup:{destination}"),
        Action::ReopenHistory { query, mode, id } => format!("history-reopen:{mode}:{query}:{}", id.as_deref().unwrap_or("")),
        Action::EditSnippets => "snippet-edit".into(),
        Action::EditQuicklinks => "quicklinks-edit".into(),
        Action::CompleteReminder { id } => format!("reminder-complete:{id}"),
        Action::CreateEvent { date, title, recurrence } => format!("event-create:{date}:{title}:{recurrence:?}"),
        Action::DeleteEvent { id, .. } => format!("event-delete:{id}"),
        Action::CreateNote { text } => format!("note-create:{text}"),
        Action::OpenPath { path, directory } => format!("path:{directory}:{path}"),
        Action::OpenNote { id } => format!("note-open:{id}"),
        Action::OpenUrl { url } => format!("url:{url}"),
        Action::LaunchApp { id, .. } => format!("app:{id}"),
        Action::OpenSetting { source, id } => format!("setting:{}:{id}", source.key()),
        Action::InstallApp { source, package, remote } => format!("install:{source:?}:{remote}:{package}"),
        Action::Container { engine, id, operation, .. } => format!("container:{engine:?}:{id}:{operation:?}"),
        Action::KillApp { pids, name } => format!("kill:{name}:{pids:?}"),
        Action::TerminateProcesses { processes, name, .. } => format!("terminate:{name}:{processes:?}"),
        Action::InspectProcesses { processes, .. } => format!("inspect-processes:{processes:?}"),
        Action::SetSearch { text } => format!("search:{text}"),
        Action::OmarchyMenu { id, .. } => format!("omarchy:{id}"),
        Action::System { id } => format!("system:{id}"),
        Action::Shell { command } => format!("shell:{command}"),
        Action::Agent { prompt } => format!("agent:{prompt}"),
        Action::None => "none".into(),
    };
    format!("{}\u{1f}{}\u{1f}{effect}", row.kind, row.title)
}

fn push_unique(rows: &mut Vec<Row>, seen: &mut HashSet<String>, row: Row) {
    if seen.insert(row_key(&row)) {
        rows.push(row);
    }
}

/// The config folder the snippet file already lives in.
fn config_directory() -> PathBuf {
    paths::settings_file()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::config)
}

/// A `name -> value` JSON file. Both a flat object and an object wrapped under `key` are accepted; anything else
/// reads as empty, as a launcher setting must never break the launcher.
fn read_map(path: &Path, key: &str) -> HashMap<String, String> {
    let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return HashMap::new() };
    let Some(object) = value.as_object() else { return HashMap::new() };
    let entries = match object.get(key).and_then(|inner| inner.as_object()) {
        Some(inner) => inner,
        None => object,
    };
    entries
        .iter()
        .filter_map(|(name, target)| {
            target.as_str().map(|target| (name.clone(), target.trim().to_string()))
        })
        .filter(|(name, target)| !name.trim().is_empty() && !target.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick::stocks::{Point, Quote, Series, Source};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn app(id: &str, name: &str) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: name.into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: format!("{id} %U"),
            icon: String::new(),
            path: String::new(),
            settings_topics: Vec::new(),
            terminal: false,
        }
    }

    fn launcher(apps: Vec<AppEntry>) -> Launcher {
        Launcher::new(
            apps,
            None,
            Snippets::load(&PathBuf::from("/nonexistent/snapx-test/snippets.json")),
            HashMap::new(),
            HashMap::new(),
            None,
        ).with_app_usage_path(temporary("usage.json"))
    }

    fn temporary(name: &str) -> PathBuf {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_nanos()).unwrap_or(0);
        let directory = std::env::temp_dir().join(format!("snapx-launcher-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp directory");
        directory.join(name)
    }

    #[test]
    fn catalog_results_are_incremental_and_old_queries_are_discarded() {
        let launcher = launcher(vec![app("gimp", "GIMP")]);
        assert!(launcher.request_catalog("gimp", true).is_empty());
        assert!(launcher.catalog.borrow().query.is_none());
        launcher.request_catalog("krita", true);
        let (sender, receiver) = mpsc::channel();
        {
            let mut state = launcher.catalog.borrow_mut();
            state.pending = Some(receiver);
            state.result = Some(("krita".into(), Instant::now(), Vec::new()));
        }
        let result = Row { kind: "install_app".into(), title: "Install Krita".into(), subtitle: "Pacman".into(),
            icon: String::new(), action: Action::InstallApp { source: crate::quick::catalog::Source::Pacman,
                package: "krita".into(), remote: "extra".into() }, score: 1.0 };
        sender.send(vec![result.clone()]).unwrap();
        assert!(launcher.poll_catalog());
        assert_eq!(launcher.request_catalog("krita", true).len(), 1);
        launcher.request_catalog("inkscape", true);
        assert!(sender.send(vec![result]).is_err());
        assert!(launcher.request_catalog("inkscape", true).is_empty());
        assert!(!launcher.poll_catalog());
    }

    #[test]
    fn manual_refresh_bypasses_throttle_but_not_in_flight_request() {
        let mut state = RateState { enabled: true, last_attempt: Some(Instant::now()), ..Default::default() };
        assert!(!state.can_start(false));
        assert!(state.can_start(true));
        let (_sender, receiver) = mpsc::channel();
        state.pending = Some(receiver);
        assert!(!state.can_start(true));
    }

    #[test]
    fn failed_refresh_keeps_existing_table_and_reports_failure() {
        let launcher = launcher(Vec::new());
        let table = rates::Rates { base: "USD".into(), rates: HashMap::from([("USD".into(), 1.0)]), updated: "Tue, 10 Nov 2026 00:02:31 +0000".into(), fetched: 0.0 };
        let (sender, receiver) = mpsc::channel();
        { let mut state = launcher.rate_state.borrow_mut(); state.table = Some(table); state.pending = Some(receiver); }
        sender.send((None, false)).unwrap();
        assert!(launcher.poll_rates());
        assert_eq!(launcher.last_rate_refresh_succeeded(), Some(false));
        assert_eq!(launcher.rate_state.borrow().table.as_ref().unwrap().updated, "Tue, 10 Nov 2026 00:02:31 +0000");
    }

    #[test]
    fn graphical_note_search_is_deferred_but_creation_stays_immediate() {
        let launcher = launcher(Vec::new());
        assert_eq!(note_search_query("notes cairo"), Some("cairo".to_string()));
        let reply = launcher.suggest_deferred_notes("notes cairo");
        assert!(reply.exclusive && reply.rows.is_empty());
        assert!(matches!(launcher.suggest_deferred_notes("note new hello").rows[0].action, Action::CreateNote { .. }));
    }

    #[test]
    fn note_creation_is_an_explicit_deferred_action() {
        let launcher = launcher(Vec::new());
        let reply = launcher.suggest("note new Remember the Nile");
        assert!(reply.exclusive);
        assert!(matches!(&reply.rows[0].action, Action::CreateNote { text } if text == "Remember the Nile"));
        assert!(matches!(note_command("notes cairo"), Some(NoteCommand::Search(q)) if q == "cairo"));
        assert!(note_command("notebook").is_none());
        assert!(note_command("note new ").is_none());
    }

    #[test]
    fn calc_is_exclusive_and_copies() {
        let reply = launcher(Vec::new()).suggest("3+3");
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 1);
        assert_eq!(reply.rows[0].kind, "calc");
        assert_eq!(reply.rows[0].title, "6");
        match &reply.rows[0].action {
            Action::Copy { text } => assert_eq!(text, "6"),
            other => panic!("unexpected action: {other:?}"),
        }
        assert_eq!(reply.rows[0].score, 1000.0);
    }

    fn stock_quote() -> Quote {
        Quote {
            symbol: "EGX:EGX70EWI".into(),
            name: "EGX 70 EWI Index".into(),
            price: 18_527.4,
            change_percent: Some(0.4347),
            week_percent: Some(7.65),
            month_percent: Some(3.31),
            open: None,
            high: None,
            low: None,
            volume: None,
            currency: "EGP".into(),
            kind: crate::quick::stocks::InstrumentKind::Index,
            delay_seconds: Some(900),
            market_time: Some(1_794_470_400),
            source: Source::TradingView,
            fetched: 1_794_486_302,
        }
    }

    #[test]
    fn stock_rows_are_exclusive_and_copy_the_quote() {
        let launcher = launcher(Vec::new());
        launcher
            .stock_state
            .borrow_mut()
            .quotes
            .insert("EGX:EGX70EWI".into(), stock_quote());
        let reply = launcher.suggest("stocks: EGX70");
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 1, "the stock lane owns the query");
        let row = &reply.rows[0];
        assert_eq!(row.kind, "stock");
        assert!(row.title.contains("18,527.40"), "{}", row.title);
        assert!(row.title.contains("pts"), "{}", row.title);
        assert!(!row.title.contains("EGP"), "{}", row.title);
        assert!(row.subtitle.contains("+0.43%"), "{}", row.subtitle);
        match &row.action {
            Action::Copy { text } => {
                assert!(text.contains("18,527.40 pts"), "{text}");
                assert!(!text.contains("EGP"), "{text}");
                assert!(text.contains("+0.43%"), "{text}");
            }
            other => panic!("unexpected stock action: {other:?}"),
        }
    }

    #[test]
    fn gold_and_silver_use_the_same_exclusive_lane() {
        let launcher = launcher(Vec::new());
        let mut quote = stock_quote();
        quote.symbol = "TVC:GOLD".into();
        quote.name = "Gold".into();
        quote.price = 3_883.89;
        quote.currency = "USD".into();
        quote.kind = crate::quick::stocks::InstrumentKind::Commodity;
        launcher
            .stock_state
            .borrow_mut()
            .quotes
            .insert("TVC:GOLD".into(), quote);
        let reply = launcher.suggest("st: gold");
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 1);
        assert_eq!(reply.rows[0].kind, "stock");
        assert!(reply.rows[0].title.contains("Gold"), "{}", reply.rows[0].title);
        assert!(reply.rows[0].title.contains("USD/oz"), "{}", reply.rows[0].title);
        match &reply.rows[0].action {
            Action::Copy { text } => assert!(text.contains("USD/oz"), "{text}"),
            other => panic!("unexpected metal action: {other:?}"),
        }
    }

    #[test]
    fn a_bare_stocks_prefix_does_not_own_the_lane() {
        let reply = launcher(Vec::new()).suggest("stocks:");
        assert!(!reply.exclusive);
        assert!(reply.rows.iter().all(|row| row.kind != "stock"));
    }

    #[test]
    fn ambiguous_tickers_resolve_from_the_cache() {
        let launcher = launcher(Vec::new());
        let reply = launcher.suggest("st: AAPL");
        assert_eq!(reply.rows[0].title, "Resolving AAPL…");
        assert!(launcher.stock_query("st: AAPL").is_none());

        launcher.stock_state.borrow_mut().apply_resolution(
            "AAPL".into(),
            Ok(Some("NASDAQ:AAPL".into())),
            stocks::now_secs(),
        );
        let query = launcher.stock_query("st: AAPL").unwrap().unwrap();
        assert_eq!(query.instrument.id, "NASDAQ:AAPL");
        let reply = launcher.suggest("st: AAPL");
        assert!(reply.rows[0].title.contains("AAPL"), "{}", reply.rows[0].title);
    }

    #[test]
    fn stock_aliases_and_errors_are_exclusive() {
        let reply = launcher(Vec::new()).suggest("stocks: egx33");
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 1);
        assert_eq!(reply.rows[0].kind, "stock");
        assert_eq!(reply.rows[0].title, "EGX 33 Shariah");
        assert!(matches!(reply.rows[0].action, Action::None));

        let error = launcher(Vec::new()).suggest("stocks: ???");
        assert!(error.exclusive);
        assert_eq!(error.rows.len(), 1);
        assert!(error.rows[0].title.contains("???"), "{}", error.rows[0].title);
        assert!(matches!(error.rows[0].action, Action::None));
    }

    #[test]
    fn a_stock_with_history_but_no_quote_still_shows_the_latest_close_hint() {
        let launcher = launcher(Vec::new());
        let now = stocks::now_secs();
        launcher
            .stock_state
            .borrow_mut()
            .history
            .merge_series(
                &stocks::instrument_for_id("EGX:EGX70EWI").unwrap(),
                &Series {
                    symbol: "EGX:EGX70EWI".into(),
                    view: View::Day,
                    points: vec![Point { ts: now - 86_400, close: 18_527.4 }],
                },
                now,
            );
        let reply = launcher.suggest("stocks: EGX70");
        assert_eq!(reply.rows[0].subtitle, "Latest close · saved history");
    }

    #[test]
    fn a_blocked_stock_request_is_requeued_not_dropped() {
        let launcher = launcher(Vec::new());
        let now = stocks::now_secs();
        {
            let mut state = launcher.stock_state.borrow_mut();
            state.enabled = true;
            state.quote_started = Some(now);
            state.history_started.insert(("EGX:EGX70EWI".into(), View::Day), now);
        }
        *launcher.stock_debounce.borrow_mut() = Some((
            stocks::instrument_for_id("EGX:EGX70EWI").unwrap(),
            View::Day,
            Instant::now() - Duration::from_secs(1),
        ));
        launcher.start_debounced_stock();
        assert!(launcher.stock_debounce.borrow().is_some(), "a blocked query must retry");
    }

    #[test]
    fn apps_tab_lists_installed_apps_and_ranks_the_query() {
        let launcher = launcher(vec![app("firefox", "Firefox"), app("gimp", "GIMP")]);
        let all = launcher.app_rows("", 10);
        let mut titles = all.iter().map(|row| row.title.as_str()).collect::<Vec<_>>();
        titles.sort_unstable();
        assert_eq!(titles, ["Firefox", "GIMP"]);
        assert!(all.iter().all(|row| row.kind == "app"));
        let ranked = launcher.app_rows("gimp", 10);
        assert_eq!(ranked[0].title, "GIMP");
        assert!(matches!(ranked[0].action, Action::LaunchApp { .. }));
    }

    #[test]
    fn settings_breadcrumb_identifies_the_matched_topic_and_keeps_the_pane_action() {
        use crate::quick::apps::SettingsTopic;
        let mut launcher = launcher(Vec::new());
        let mut plan = quick::integration::detect();
        plan.settings = Some(SettingsSource::MacOs);
        launcher.integration = Some(plan);
        let mut network = app("com.apple.Network-Settings.extension", "Network");
        network.keywords = vec!["Ethernet".into(), "DNS".into(), "wired connection".into()];
        network.settings_topics = vec![
            SettingsTopic { name: "Advanced Ethernet".into(), keywords: vec!["Ethernet speed".into()] },
            SettingsTopic { name: "Ethernet".into(), keywords: vec!["wired connection".into(), "إيثرنت".into()] },
            SettingsTopic { name: "DNS".into(), keywords: vec!["DNS servers".into()] },
        ];
        launcher.settings.borrow_mut().push(network);
        for (query, path) in [
            ("ethernet", "System Settings → Network → Ethernet"),
            ("Eth", "System Settings → Network → Ethernet"),
            ("network ethernet", "System Settings → Network → Ethernet"),
            ("wired connection", "System Settings → Network → Ethernet"),
            ("DNS", "System Settings → Network → DNS"),
            ("Network", "System Settings → Network"),
            // Words matching separate sections must not imply a single nonexistent subpanel.
            ("ethernet dns", "System Settings → Network"),
        ] {
            let rows = launcher.settings_rows(query, 10);
            assert_eq!(rows.len(), 1, "{query}");
            assert_eq!(rows[0].subtitle, path, "{query}");
            assert_eq!(rows[0].title, "Network");
            assert!(matches!(&rows[0].action, Action::OpenSetting { source: SettingsSource::MacOs, id }
                if id == "com.apple.Network-Settings.extension"));
        }
        let ethernet = launcher.suggest("ethernet");
        assert!(ethernet.rows.iter().any(|row| row.kind == "setting"
            && row.subtitle == "System Settings → Network → Ethernet"));
    }

    #[test]
    fn settings_rows_search_the_settings_catalog_and_actions_resolve_panels() {
        use snapx_platform_api::platform::Desktop;
        let mut launcher = launcher(vec![app("firefox", "Firefox")]);
        let mut plan = quick::integration::detect();
        plan.environment.desktop = Desktop::Gnome;
        plan.settings = Some(SettingsSource::Gnome);
        launcher.integration = Some(plan);
        let mut panel = app("gnome-display-panel", "Display");
        panel.comment = "Change screen settings".into();
        panel.exec = "gnome-control-center display".into();
        launcher.settings.borrow_mut().push(panel);

        assert!(launcher.app_rows("display", 10).is_empty(), "panels stay out of the app tab");
        let rows = launcher.settings_rows("display", 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "setting");
        assert_eq!(rows[0].title, "Display");
        assert_eq!(rows[0].subtitle, "Change screen settings");
        assert_eq!(rows[0].icon, "preferences-system-symbolic");
        match &rows[0].action {
            Action::OpenSetting { source, id } => {
                assert_eq!(id, "gnome-display-panel");
                assert_eq!(*source, SettingsSource::Gnome);
                let entry = launcher.action_setting(*source, id).expect("the panel resolves through its provider id");
                assert_eq!(entry.name, "Display");
                assert_eq!(entry.exec, "gnome-control-center display");
            }
            other => panic!("unexpected setting action: {other:?}"),
        }
        assert!(launcher.settings_rows("firefox", 10).is_empty(), "apps are not settings");
        assert!(launcher.suggest("display").rows.iter().any(|row| row.kind == "setting"));

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        *launcher.settings_cache.borrow_mut() = Some(crate::settings::SettingsCache::new(&path));
        let legacy = Action::LaunchApp { id: "gnome-display-panel".into(), files: Vec::new() };
        for (apps, settings) in [(false, true), (true, false), (true, true), (false, false)] {
            let replacement = temp.path().join("replacement.json");
            std::fs::write(&replacement, serde_json::json!({
                "launcher": {"providers": {"apps": {"enabled": apps}, "settings": {"enabled": settings}}}
            }).to_string()).unwrap();
            std::fs::rename(&replacement, &path).unwrap();
            for action in [&rows[0].action, &legacy] {
                let crate::actions::ActionDecision::Ready(prepared) =
                    crate::actions::decide(action, &crate::actions::ClientContext::shell()) else {
                        panic!("settings actions must be ready for effects");
                    };
                let effect = crate::actions::plan(&prepared, &launcher, &mut crate::actions::NativePorts::default());
                if settings {
                    assert!(matches!(effect.unwrap().effects.as_slice(),
                        [snapx_platform_api::Effect::LaunchSetting { argv }] if argv == &["gnome-control-center", "display"]));
                } else {
                    assert!(effect.unwrap_err().to_string().contains("disabled"));
                }
            }
            assert_eq!(launcher.suggest("display").rows.iter().any(|row| row.kind == "setting"), settings);
            assert_eq!(launcher.suggest("firefox").rows.iter().any(|row| row.kind == "app"), apps);
        }
    }

    #[test]
    fn explicit_usage_is_shared_by_app_tab_quick_lane_and_recents() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        let launcher = launcher(vec![app("alpha", "Browser Alpha"), app("zulu", "Browser Zulu")])
            .with_app_usage_path(path.clone());
        assert_eq!(launcher.app_rows("", 10)[0].title, "Browser Alpha");
        assert!(launcher.recent_app_rows(10).is_empty());
        // The launcher must observe another client's write without a restart or a cached fixture snapshot.
        apps::record_launch_at(&path, "zulu").unwrap();
        assert_eq!(launcher.app_rows("", 10)[0].title, "Browser Zulu");
        assert_eq!(launcher.recent_app_rows(10)[0].0.title, "Browser Zulu");
        let reply = launcher.suggest("app for browser");
        assert_eq!(reply.rows.iter().find(|row| row.kind == "app").unwrap().title, "Browser Zulu");
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(launcher.app_rows("", 10)[0].title, "Browser Alpha");
        assert!(launcher.recent_app_rows(10).is_empty());
    }

    #[test]
    fn query_session_pins_usage_across_lanes_and_nested_callbacks_restore_the_outer_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let launcher = launcher(vec![app("alpha", "Alpha"), app("zulu", "Zulu")])
            .with_app_usage_path(path.clone());
        apps::record_launch_at(&path, "zulu").unwrap();
        let outer = launcher.query_session();
        assert_eq!(launcher.app_rows("", 10)[0].title, "Zulu");
        apps::record_launch_at(&path, "alpha").unwrap();
        apps::record_launch_at(&path, "alpha").unwrap();
        assert_eq!(launcher.app_rows("", 10)[0].title, "Zulu");
        assert_eq!(launcher.recent_app_rows(10)[0].0.title, "Zulu");
        assert_eq!(launcher.usage_content_reads(), 1);
        {
            let _inner = launcher.query_session();
            assert_eq!(launcher.app_rows("", 10)[0].title, "Alpha");
        }
        assert_eq!(launcher.app_rows("", 10)[0].title, "Zulu");
        drop(outer);
        assert_eq!(launcher.app_rows("", 10)[0].title, "Alpha");
    }

    #[test]
    fn manual_launchers_do_not_rescan_the_system_apps() {
        let launcher = launcher(vec![app("firefox", "Firefox")]);
        assert!(!launcher.rescan_apps(), "entries passed in explicitly are never replaced by a system scan");
        assert_eq!(launcher.app_rows("", 10).len(), 1);
    }

    #[test]
    fn app_query_finds_the_app() {
        let apps = vec![app("firefox", "Firefox"), app("gimp", "GIMP")];
        let reply = launcher(apps).suggest("open firefox");
        let found = reply.rows.iter().find(|row| row.kind == "app").expect("an app row");
        assert_eq!(found.title, "Firefox");
        match &found.action {
            Action::LaunchApp { id, .. } => assert_eq!(id, "firefox"),
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn clipboard_lane_reads_the_store() {
        let path = temporary("clipboard.sqlite");
        let mut store = ClipboardStore::open(&path, 50).expect("clipboard store");
        store.record("the Nile is long").expect("record");
        let launcher = Launcher::new(
            Vec::new(),
            Some(store),
            Snippets::load(&PathBuf::from("/nonexistent/snapx-test/snippets.json")),
            HashMap::new(),
            HashMap::new(),
            None,
        );
        let reply = launcher.suggest("cb nile");
        let found = reply.rows.iter().find(|row| row.kind == "clipboard").expect("a clipboard row");
        assert_eq!(found.title, "the Nile is long");
        assert_eq!(found.subtitle, "Clipboard · text");
        match &found.action {
            Action::CopyClipboard { text, pinned, .. } => { assert_eq!(text, "the Nile is long"); assert!(!pinned); },
            other => panic!("unexpected action: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn snippet_lane_defers_expansion_until_execution() {
        let path = temporary("snippets.json");
        std::fs::write(
            &path,
            r#"{"snippets":[{"trigger":";addr","title":"Home address","text":"12 Nile Street {clipboard}"}]}"#,
        )
        .expect("snippet file");
        let launcher = Launcher::new(
            Vec::new(),
            None,
            Snippets::load(&path),
            HashMap::new(),
            HashMap::new(),
            None,
        );
        let reply = launcher.suggest("snip ;addr");
        let found = reply.rows.iter().find(|row| row.kind == "snippet").expect("a snippet row");
        assert_eq!(found.title, "Home address");
        assert_eq!(found.subtitle, "Snippet · ;addr");
        match &found.action {
            Action::CopySnippet { text } => assert_eq!(text, "12 Nile Street {clipboard}"),
            other => panic!("unexpected action: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn quicklink_editor_is_an_explicit_action() {
        let path = temporary("snippets.json");
        let launcher = Launcher::new(Vec::new(), None, Snippets::load(&path), HashMap::new(), HashMap::new(), None);
        let reply = launcher.suggest("links edit");
        assert!(matches!(reply.rows[0].action, Action::EditQuicklinks));
        assert!(!path.with_file_name("quicklinks.json").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn quicklinks_produce_validated_actions_and_reload() {
        let path = temporary("snippets.json");
        let links = path.with_file_name("quicklinks.json");
        std::fs::write(&links, r#"{"quicklinks":[{"name":"Folder","kind":"folder","target":"/tmp"},{"name":"Unsafe","kind":"file","target":"../x"},{"name":"Web","kind":"url","target":"https://example.com"}]}"#).unwrap();
        let launcher = Launcher::new(Vec::new(), None, Snippets::load(&path), HashMap::new(), HashMap::new(), None);
        let reply = launcher.suggest("links");
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 2);
        assert!(matches!(&reply.rows[0].action, Action::OpenPath { path, directory: true } if path == "/tmp"));
        std::fs::write(&links, r#"{"quicklinks":[]}"#).unwrap();
        assert!(launcher.suggest("links").rows.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn clipboard_controls_require_explicit_commands() {
        assert_eq!(clipboard_control_query("cb pause"), Some(ClipboardControl::Pause));
        assert_eq!(clipboard_control_query("clipboard RESUME"), Some(ClipboardControl::Resume));
        assert_eq!(clipboard_control_query("cb status"), Some(ClipboardControl::Status));
        assert_eq!(clipboard_control_query("cb pause later"), None);
        assert_eq!(clipboard_control_query("cb"), None);
    }

    #[test]
    fn edit_snippets_command_is_deferred() {
        let launcher = launcher(Vec::new());
        let reply = launcher.suggest("snippets edit");
        assert!(reply.exclusive);
        assert!(matches!(reply.rows[0].action, Action::EditSnippets));
    }

    #[test]
    fn snippet_expansion_reads_clipboard_only_when_needed() {
        let launcher = launcher(Vec::new());
        assert_eq!(launcher.expand_snippet("Today {date}", || panic!("unexpected clipboard read")).unwrap().len(), 16);
        assert_eq!(launcher.expand_snippet("Value: {clipboard}", || Ok("{date}".into())).unwrap(), "Value: {date}");
        assert!(launcher.expand_snippet("{clipboard}", || anyhow::bail!("clipboard unavailable")).is_err());
    }

    #[test]
    fn emoji_lane_returns_the_glyph() {
        let reply = launcher(Vec::new()).suggest(":smile");
        assert!(reply.exclusive);
        let found = reply.rows.iter().find(|row| row.kind == "emoji").expect("an emoji row");
        assert!(!found.title.is_empty());
        match &found.action {
            Action::Copy { text } => assert_eq!(text, &found.title),
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn laughter_query_is_exclusive_and_copies_the_emoji() {
        let reply = launcher(Vec::new()).suggest(":haha");
        assert!(reply.exclusive);
        assert!(matches!(&reply.rows[0].action, Action::Copy { text } if text == "😂"));
        assert!(reply.rows.iter().all(|row| row.kind == "emoji"));
        let no_match = launcher(Vec::new()).suggest(":no_such_emoji_zzzz");
        assert!(no_match.exclusive && no_match.rows.is_empty());
    }

    #[test]
    fn semantic_emoji_query_copies_a_check_mark() {
        let reply = launcher(Vec::new()).suggest(":correct");
        assert!(reply.exclusive);
        assert!(reply.rows.iter().any(|row| matches!(&row.action, Action::Copy { text } if text == "✅")));
        assert!(reply.rows.iter().any(|row| matches!(&row.action, Action::Copy { text } if text == "✔️")));
        let no_match = launcher(Vec::new()).suggest(":no_such_emoji_zzzz");
        assert!(no_match.exclusive && no_match.rows.is_empty());
    }

    #[test]
    fn explicit_symbol_and_emoticon_search_returns_copy_actions() {
        let launcher = launcher(Vec::new());
        let arrows = launcher.suggest("symbols left arrow");
        assert!(arrows.exclusive);
        assert!(arrows.rows.iter().any(|row| row.kind == "symbol" && matches!(&row.action, Action::Copy { text } if text == "←")));
        let shrug = launcher.suggest("emoticon shrug");
        assert!(shrug.exclusive);
        assert!(shrug.rows.iter().any(|row| row.kind == "emoticon" && row.title.contains("ツ")));
        assert!(!launcher.suggest("symbols").rows.is_empty());
    }

    #[test]
    fn alias_opens_a_url_template() {
        let mut aliases = HashMap::new();
        aliases.insert("gh".to_string(), "https://github.com/{query}".to_string());
        let launcher = Launcher::new(
            Vec::new(),
            None,
            Snippets::load(&PathBuf::from("/nonexistent/snapx-test/snippets.json")),
            HashMap::new(),
            aliases,
            None,
        );
        let reply = launcher.suggest("gh");
        let found = reply.rows.iter().find(|row| row.kind == "alias").expect("an alias row");
        match &found.action {
            Action::OpenUrl { url } => assert_eq!(url, "https://github.com/gh"),
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn exclusive_reply_hides_app_rows() {
        let apps = vec![app("firefox", "Firefox"), app("gimp", "GIMP")];
        let reply = launcher(apps).suggest("3+3");
        assert!(reply.exclusive);
        assert!(reply.rows.iter().all(|row| row.kind != "app"));
        assert_eq!(reply.rows.len(), 1);
    }

    #[test]
    fn container_modes_are_exclusive_and_start_with_a_loading_row() {
        let launcher = launcher(Vec::new());
        for query in ["docker:", "dk:web", "podman:", "pd:nginx"] {
            let reply = launcher.suggest(query);
            assert!(reply.exclusive);
            assert_eq!(reply.rows.len(), 1);
            assert_eq!(reply.rows[0].kind, "container-info");
        }
    }

    #[test]
    fn kill_query_is_exclusive_and_returns_kill_actions() {
        let apps = vec![app("firefox", "Firefox"), app("google-chrome", "Google Chrome")];
        let reply = launcher(apps).suggest("kill");
        assert!(reply.exclusive);
        assert!(!reply.rows.is_empty());
        assert_eq!(reply.rows[0].title, "Top CPU consumption");
        assert!(matches!(reply.rows[0].action, Action::SetSearch { ref text } if text == "kill cpu"));

        let reply_chr = launcher(vec![app("google-chrome", "Google Chrome")]).suggest("kill chr");
        assert!(reply_chr.exclusive);
    }
}

#[cfg(test)]
mod contracts;

#[cfg(test)]
mod routing_tests;
