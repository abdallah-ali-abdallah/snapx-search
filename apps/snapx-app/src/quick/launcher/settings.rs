//! Launcher provider budgets and the two market sources' network policies.
use serde_json::{json, Map, Value};
use super::Action;

pub const CATEGORIES: &[(&str, &str, usize)] = &[
    ("quick", "Quick answers", 0), ("time", "Time and cities", 0),
    ("aliases", "Aliases", 0), ("apps", "Applications", 4),
    ("settings", "Desktop settings", 3),
    ("clipboard", "Clipboard results", 5), ("snippets", "Snippets", 5),
    ("emoji", "Emoji", 8), ("symbols", "Symbols and emoticons", 20),
    ("stocks", "Stocks and commodities", 0), ("notes", "Quick notes", 20),
    ("quicklinks", "Quicklinks", 0),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request { Startup, Query, Manual }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkPolicy { pub startup: bool, pub query: bool, pub manual: bool, pub cache_only: bool }
impl Default for NetworkPolicy {
    fn default() -> Self { Self { startup: true, query: true, manual: true, cache_only: false } }
}
impl NetworkPolicy {
    pub fn allows(self, request: Request) -> bool {
        !self.cache_only && match request { Request::Startup => self.startup, Request::Query => self.query, Request::Manual => self.manual }
    }
}
fn read_policy(root: Option<&Value>, name: &str) -> NetworkPolicy {
    let value = root.and_then(|v| v.get("network")).and_then(|v| v.get(name));
    let read = |key: &str, default| value.and_then(|v| v.get(key)).and_then(Value::as_bool).unwrap_or(default);
    NetworkPolicy { startup: read("startup", true), query: read("query", true), manual: read("manual", true), cache_only: read("cache_only", false) }
}
pub(super) fn network_policy(settings: &Value, stocks: bool) -> NetworkPolicy {
    let root = settings.get("launcher");
    let mut policy = read_policy(root, if stocks { "stocks" } else { "currency" });
    if stocks && root.and_then(|v| v.get("providers")).and_then(|v| v.get("stocks"))
        .and_then(|v| v.get("enabled")).and_then(Value::as_bool) == Some(false) { policy.cache_only = true; }
    policy
}


/// A worker rechecks the saved policy before each subsequent provider operation.
pub(super) fn allows_path(path: Option<&std::path::Path>, stocks: bool, request: Request) -> bool {
    let Some(path) = path else { return true };
    let value = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) { Ok(value) if value.is_object() => value, _ => return false },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(_) => return false,
    };
    network_policy(&value, stocks).allows(request)
}
#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: Vec<bool>, pub limits: Vec<usize>, pub order: Vec<String>,
    pub commands: bool, pub actions: bool, pub stocks: NetworkPolicy, pub currency: NetworkPolicy,
    /// Market that bare tickers try first. Explicit `VENUE:TICKER` always wins.
    pub home_market: String,
}
pub(super) fn context_limit(context: &super::QueryContext, id: &str, default: usize) -> usize {
    context.settings.as_ref().and_then(|s| s.value().get("launcher"))
        .and_then(|v| v.get("providers")).and_then(|v| v.get(id))
        .and_then(|v| v.get("limit")).and_then(Value::as_u64).filter(|v| *v <= 100)
        .filter(|v| *v > 0).map(|v| v as usize).unwrap_or(default)
}
pub(super) fn context_enabled(context: &super::QueryContext, id: &str) -> bool {
    context.settings.as_ref().and_then(|s| s.value().get("launcher"))
        .and_then(|v| v.get("providers")).and_then(|v| v.get(id))
        .and_then(|v| v.get("enabled")).and_then(Value::as_bool).unwrap_or(true)
}
impl Default for Config {
    fn default() -> Self { Self {
        enabled: vec![true; CATEGORIES.len()], limits: vec![0; CATEGORIES.len()],
        order: CATEGORIES.iter().map(|c| c.0.to_string()).collect(), commands: true, actions: true,
        stocks: NetworkPolicy::default(), currency: NetworkPolicy::default(),
        home_market: "EGX".into(),
    } }
}
impl Config {
    pub fn from_settings(settings: &Value) -> Self {
        let mut config = Self::default();
        let Some(root) = settings.get("launcher").and_then(Value::as_object) else { return config };
        if let Some(providers) = root.get("providers").and_then(Value::as_object) {
            for (index, (id, _, _)) in CATEGORIES.iter().enumerate() {
                if let Some(provider) = providers.get(*id) {
                    config.enabled[index] = provider.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    if let Some(limit) = provider.get("limit").and_then(Value::as_u64).filter(|v| *v <= 100) { config.limits[index] = limit as usize; }
                }
            }
        }
        if let Some(order) = root.get("order").and_then(Value::as_array) {
            let mut selected = Vec::new();
            for id in order.iter().filter_map(Value::as_str) {
                if CATEGORIES.iter().any(|category| category.0 == id) && !selected.iter().any(|value| value == id) { selected.push(id.to_string()); }
            }
            for (id, _, _) in CATEGORIES { if !selected.iter().any(|value| value.as_str() == *id) { selected.push((*id).to_string()); } }
            config.order = selected;
        }
        config.commands = root.get("commands").and_then(Value::as_bool).unwrap_or(true);
        config.actions = root.get("actions").and_then(Value::as_bool).unwrap_or(true);
        config.stocks = read_policy(settings.get("launcher"), "stocks");
        config.currency = read_policy(settings.get("launcher"), "currency");
        if let Some(home) = root.get("stocks").and_then(|stocks| stocks.get("home_market")).and_then(Value::as_str)
            .filter(|home| !crate::quick::stocks::Market::by_country_code(home).is_empty())
        {
            config.home_market = home.to_string();
        }
        config
    }
    pub fn enabled(&self, id: &str) -> bool { CATEGORIES.iter().position(|c| c.0 == id).is_none_or(|i| self.enabled[i]) }
    pub fn has_custom_order(&self) -> bool {
        self.order.len() != CATEGORIES.len() || self.order.iter().zip(CATEGORIES).any(|(id, category)| id.as_str() != category.0)
    }
    pub fn configured_limit(&self, id: &str) -> Option<usize> {
        CATEGORIES.iter().position(|c| c.0 == id).map(|i| self.limits[i]).filter(|limit| *limit > 0)
    }
    pub fn limit(&self, id: &str) -> usize {
        self.configured_limit(id).or_else(|| CATEGORIES.iter().find(|c| c.0 == id).map(|c| c.2).filter(|limit| *limit > 0)).unwrap_or(usize::MAX)
    }
    pub fn changes(&self) -> Map<String, Value> {
        let providers: Map<String, Value> = CATEGORIES.iter().enumerate().map(|(i, (id, _, _))| ((*id).into(), json!({"enabled": self.enabled[i], "limit": self.limits[i]}))).collect();
        let policy = |p: NetworkPolicy| json!({"startup":p.startup,"query":p.query,"manual":p.manual,"cache_only":p.cache_only});
        Map::from_iter([("launcher".into(), json!({"providers":providers,"order":self.order,"commands":self.commands,"actions":self.actions,"stocks":{"home_market":self.home_market},"network":{"stocks":policy(self.stocks),"currency":policy(self.currency)}}))])
    }
    pub fn action_allowed(&self, action: &Action, kind: &str) -> bool {
        if row_category(kind).is_some_and(|id| !self.enabled(id))
            || action_category(action, kind).is_some_and(|id| !self.enabled(id)) { return false; }
        if !self.commands && (is_command_provider_kind(kind) || is_provider_command_action(action)) { return false; }
        if !self.actions && is_command_action(action) { return false; }
        true
    }
}
fn action_category(action: &Action, kind: &str) -> Option<&'static str> {
    match action {
        // A settings panel launches like an app, but hiding Applications must not hide it (and vice versa).
        Action::OpenSetting { .. } | Action::OmarchyMenu { .. } => Some("settings"),
        Action::OpenUrl { url } if crate::quick::desktop_settings::is_macos_url(url.trim_start())
            => Some("settings"),
        Action::LaunchApp {..} if kind == "setting" => Some("settings"),
        Action::CopySnippet {..} | Action::EditSnippets => Some("snippets"),
        Action::EditQuicklinks => Some("quicklinks"),
        Action::CopyClipboard {..} | Action::RestoreClipboardImage {..} | Action::RestoreClipboardFiles {..}
        | Action::PinClipboard {..} | Action::DeleteClipboard {..} | Action::ClearClipboard => Some("clipboard"),
        Action::LaunchApp {..} | Action::InstallApp {..} => Some("apps"),
        Action::OpenNote {..} | Action::CreateNote {..} => Some("notes"),
        _ => None,
    }
}
fn is_provider_command_action(action: &Action) -> bool {
    matches!(action, Action::OpenFileBuffer | Action::AddBundleToBuffer | Action::ExportBackup {..} | Action::RestoreBackup {..}
        | Action::EditSnippets | Action::EditQuicklinks | Action::StartTimer {..} | Action::CancelTimer {..}
        | Action::CompleteReminder {..} | Action::CreateEvent {..} | Action::DeleteEvent {..}
        | Action::Container {..} | Action::KillApp {..} | Action::TerminateProcesses {..} | Action::InspectProcesses {..}
        | Action::OmarchyMenu {..} | Action::System {..} | Action::Shell {..} | Action::Agent {..} | Action::SetClipboardCapture {..})
}

pub fn is_command_action(action: &Action) -> bool {
    matches!(action, Action::OpenFileBuffer | Action::AddBundleToBuffer | Action::ExportBackup {..} | Action::RestoreBackup {..} | Action::EditSnippets | Action::EditQuicklinks | Action::StartTimer {..} | Action::CancelTimer {..} | Action::CompleteReminder {..} | Action::CreateEvent {..} | Action::DeleteEvent {..} | Action::CreateNote {..} | Action::InstallApp {..} | Action::Container {..} | Action::KillApp {..} | Action::TerminateProcesses {..} | Action::OmarchyMenu {..} | Action::System {..} | Action::Shell {..} | Action::Agent {..} | Action::SetClipboardCapture {..} | Action::PinClipboard {..} | Action::DeleteClipboard {..} | Action::ClearClipboard)
}
pub fn is_command_provider_kind(kind: &str) -> bool { matches!(kind, "system" | "shell" | "agent" | "container" | "container-info" | "kill" | "kill_menu" | "resource" | "timer" | "reminder" | "event" | "file-buffer" | "backup" | "omarchy" | "clipboard_status") }
pub fn row_category(kind: &str) -> Option<&'static str> {
    match kind {
        "app" | "application" | "catalog" | "install_app" => Some("apps"), "setting" | "omarchy" => Some("settings"),
        "alias" => Some("aliases"),
        "clipboard" | "clipboard-image" | "clipboard-files" => Some("clipboard"),
        "snippet" => Some("snippets"), "emoji" => Some("emoji"), "symbol" | "emoticon" => Some("symbols"),
        "stock" => Some("stocks"), "note" => Some("notes"), "quicklink" => Some("quicklinks"),
        "time" | "city" | "city_time" | "city_time_conversion" => Some("time"), "calc" | "convert" | "calendar" | "date" | "equation" | "web" => Some("quick"),
        _ => None,
    }
}
pub(super) fn provider_category(id: &str) -> Option<&'static str> {
    match id {
        "city-mode" | "city-conversions" | "city-lookup" => Some("time"),
        "stocks" => Some("stocks"), "emoji" => Some("emoji"), "symbols" => Some("symbols"),
        "notes" => Some("notes"), "quicklinks" => Some("quicklinks"), "quick" => Some("quick"),
        "aliases" => Some("aliases"), "apps" => Some("apps"), "settings" => Some("settings"),
        "clipboard" => Some("clipboard"), "snippets" => Some("snippets"),
        _ => None,
    }
}
pub(super) fn command_provider(id: &str) -> bool {
    matches!(id, "resources" | "containers" | "kill" | "buffer" | "backup-restore" | "backup-export" | "reminders" | "create-event" | "events" | "timer" | "clipboard-control" | "snippet-editor" | "quicklink-editor")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn defaults_and_cache_only_are_independent() {
        let cfg = Config::from_settings(&json!({}));
        assert!(cfg.stocks.allows(Request::Startup) && cfg.currency.allows(Request::Manual));
        let cfg = Config::from_settings(&json!({"launcher":{"network":{"stocks":{"cache_only":true}}}}));
        for request in [Request::Startup, Request::Query, Request::Manual] { assert!(!cfg.stocks.allows(request)); assert!(cfg.currency.allows(request)); }
    }
    #[test]
    fn home_market_accepts_venues_and_country_codes_and_rejects_unknown() {
        let cfg = Config::from_settings(&json!({"launcher":{"stocks":{"home_market":"NASDAQ"}}}));
        assert_eq!(cfg.home_market, "NASDAQ");
        let cfg = Config::from_settings(&json!({"launcher":{"stocks":{"home_market":"US"}}}));
        assert_eq!(cfg.home_market, "US");
        let cfg = Config::from_settings(&json!({"launcher":{"stocks":{"home_market":"NOPE"}}}));
        assert_eq!(cfg.home_market, "EGX");
        assert_eq!(Config::default().changes()["launcher"]["stocks"]["home_market"], "EGX");
    }
    #[test] fn stale_actions_obey_category_and_execution_gates() {
        let cfg = Config::from_settings(&json!({"launcher":{"providers":{"clipboard":{"enabled":false}},"actions":false}}));
        assert!(!cfg.action_allowed(&Action::Copy {text:"x".into()}, "clipboard"));
        assert!(!cfg.action_allowed(&Action::Shell {command:"x".into()}, "shell"));
        assert!(cfg.action_allowed(&Action::Copy {text:"x".into()}, "calc"));
        let cfg = Config::from_settings(&json!({"launcher":{"providers":{"clipboard":{"enabled":false}}}}));
        assert!(!cfg.action_allowed(&Action::ClearClipboard, "calc"));
    }
    #[test] fn setting_rows_use_the_settings_provider_not_apps() {
        let action = Action::LaunchApp { id: "gnome-display-panel".into(), files: vec![] };
        let no_apps = Config::from_settings(&json!({"launcher":{"providers":{"apps":{"enabled":false}}}}));
        assert!(no_apps.action_allowed(&action, "setting"));
        assert!(!no_apps.action_allowed(&action, "app"));
        let no_settings = Config::from_settings(&json!({"launcher":{"providers":{"settings":{"enabled":false}}}}));
        assert!(!no_settings.action_allowed(&action, "setting"));
        assert!(no_settings.action_allowed(&action, "app"));
        assert_eq!(row_category("setting"), Some("settings"));
        assert_eq!(CATEGORIES.iter().filter(|(id, _, _)| *id == "settings").count(), 1);
        assert!(Config::default().order.iter().any(|id| id == "settings"));
    }
    #[test] fn worker_rechecks_each_policy_and_fails_closed_on_invalid_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"launcher":{"network":{"currency":{"startup":false,"query":true,"manual":false}}}}"#).unwrap();
        assert!(!allows_path(Some(&path), false, Request::Startup));
        assert!(allows_path(Some(&path), false, Request::Query));
        assert!(!allows_path(Some(&path), false, Request::Manual));
        std::fs::write(&path, r#"{"launcher":{"network":{"currency":{"query":false}}}}"#).unwrap();
        assert!(!allows_path(Some(&path), false, Request::Query));
        std::fs::write(&path, "{broken").unwrap();
        assert!(!allows_path(Some(&path), false, Request::Query));
    }
}
