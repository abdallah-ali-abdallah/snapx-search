//! Installed desktop applications: an index over the `.desktop` entries a launcher would show.
//!
//! Matching copies the overlay's Python lane: strip an "open"/"app for"/"تطبيق لـ" prefix, then score an exact name
//! match (120), a name prefix (100), a name containment (80), all query words at a word start (60) or any of them
//! (35). `rank` adds frecency from `~/.local/share/snapx/usage.json`, so the apps the user actually opens rise above
//! the noise without displacing an exact name match.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};

mod discovery;
pub use discovery::Discovery;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
#[cfg(not(target_os = "macos"))]
use anyhow::bail;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::paths;

/// A searchable section inside a settings pane. Its aliases identify the section; they are not
/// executable deep links, and selecting a result still opens its owning pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingsTopic {
    pub name: String,
    pub keywords: Vec<String>,
}

/// One installed application, as its desktop entry describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppEntry {
    /// The file stem: what `gtk-launch` takes.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: Vec<String>,
    /// The `Exec` line, field codes and quoting included.
    pub exec: String,
    pub icon: String,
    /// The desktop file itself, for `gio launch`.
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settings_topics: Vec<SettingsTopic>,
    pub terminal: bool,
}

/// Words a launcher's phrasing adds that the app's own name never contains.
const PREFIXES: [&str; 16] = [
    "app for ",
    "apps for ",
    "application for ",
    "program for ",
    "تطبيق لـ ",
    "تطبيق ل ",
    "برنامج لـ ",
    "برنامج ل ",
    "open ",
    "launch ",
    "app ",
    "run ",
    "افتح ",
    "شغل ",
    "تطبيق ",
    "برنامج ",
];

/// Filler and file types: a phrase like "open a photo in gimp" names the app by "gimp" alone.
const STOP: [&str; 30] = [
    "to", "in", "of", "the", "a", "an", "and", "or", "is", "for", "on", "at", "by", "with", "usd", "egp", "eur",
    "gbp", "sar", "aed", "photo", "picture", "image", "video", "document", "app", "open", "launch", "run", "start",
];

/// "open firefox", "app for notes", "تطبيق لـ الصور".
pub fn is_app_request(query: &str) -> bool {
    REQUEST.is_match(query)
}

static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^\s*(?:app|apps|application|applications|program|programs|open|launch|run|start|",
        r"تطبيق|تطبيقات|برنامج|برامج|افتح|شغل)\b|",
        r"\b(?:app|apps|application|applications|program|programs)\s+(?:for|to|that)\b|",
        r"(?:تطبيق|برنامج)\s+(?:ل|لـ|عن|يقوم)"
    ))
    .expect("the app request pattern compiles")
});

/// A resolved XDG application environment. Kept explicit so tests do not mutate process globals.
#[derive(Clone, Debug)]
pub(crate) struct AppEnv {
    desktops: Vec<String>,
    locales: Vec<String>,
    path: Option<std::ffi::OsString>,
}

impl AppEnv {
    fn current() -> Self {
        let desktops = desktop_tokens(
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            snapx_platform_api::platform::detect(),
        );
        let raw = std::env::var("LC_ALL").ok().filter(|value| !value.is_empty())
            .or_else(|| std::env::var("LC_MESSAGES").ok().filter(|value| !value.is_empty()))
            .or_else(|| std::env::var("LANG").ok().filter(|value| !value.is_empty()))
            .unwrap_or_default();
        let mut locales = Vec::new();
        let base = raw.split('.').next().unwrap_or("").split('@').next().unwrap_or("");
        if !base.is_empty() && base != "C" && base != "POSIX" {
            locales.push(base.to_string());
            if let Some(language) = base.split('_').next().filter(|language| *language != base) {
                locales.push(language.to_string());
            }
        }
        Self { desktops, locales, path: std::env::var_os("PATH") }
    }
}

/// XDG desktop tokens, with the platform detector's fallback when only
/// `XDG_SESSION_DESKTOP`, `DESKTOP_SESSION` or `GDMSESSION` is set.
fn desktop_tokens(current: Option<&str>, fallback: snapx_platform_api::platform::Desktop) -> Vec<String> {
    let mut desktops: Vec<String> = current.unwrap_or_default()
        .split(':')
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    use snapx_platform_api::platform::{desktop_named, Desktop};
    if fallback != Desktop::Other && desktop_named(current.unwrap_or_default()) == Desktop::Other {
        desktops.push(fallback.key().to_string());
    }
    desktops
}

/// The application folders the launcher reads, in XDG precedence order.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn directories() -> Vec<(PathBuf, bool)> {
    let home = paths::home();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    directories_from(&data_home, &data_dirs)
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn directories_from(data_home: &Path, data_dirs: &str) -> Vec<(PathBuf, bool)> {
    let mut found: Vec<(PathBuf, bool)> = Vec::new();
    let mut add = |directory: PathBuf, user: bool| {
        if directory.is_dir() && !found.iter().any(|(known, _)| *known == directory) {
            found.push((directory, user));
        }
    };
    add(data_home.join("applications"), true);
    for directory in data_dirs.split(':').filter(|value| !value.is_empty()) {
        let path = PathBuf::from(directory);
        if path.is_absolute() {
            add(path.join("applications"), path.starts_with(data_home));
        }
    }
    found
}

/// Every installed application, sorted by display name.
pub fn scan() -> Vec<AppEntry> {
    platform_scan()
}

/// The one platform scan used by both the synchronous CLI and the background discovery worker:
/// app bundles on macOS, XDG desktop entries everywhere else.
#[cfg(target_os = "macos")]
fn platform_scan() -> Vec<AppEntry> {
    super::apps_macos::scan()
}

#[cfg(not(target_os = "macos"))]
fn platform_scan() -> Vec<AppEntry> {
    scan_in(&directories())
}

fn scan_in(dirs: &[(PathBuf, bool)]) -> Vec<AppEntry> {
    scan_in_with(dirs, &AppEnv::current())
}

/// Every native settings panel the current desktop exposes.
pub fn scan_settings() -> Vec<AppEntry> {
    scan_settings_in(&settings_directories(), &AppEnv::current())
}

/// The folders KDE and GNOME keep their settings panels in, under the same XDG roots as applications.
/// Panels purposely live outside the app menu, so they need their own scan. Plasma 6 ships most KCMs as
/// `KPluginMetaData` JSON, while external modules remain desktop entries.
fn settings_directories() -> Vec<(PathBuf, bool)> {
    let mut found: Vec<(PathBuf, bool)> = Vec::new();
    for (root, user) in crate::quick::integration::data_roots() {
        let mut add = |relative: &str| {
            let directory = root.join(relative);
            // `plasma/kcms` is recursive, so its nested search paths are already covered.
            if !directory.is_dir() || found.iter().any(|(known, _)| directory.starts_with(known)) {
                return;
            }
            found.push((directory, user));
        };
        add("applications");
        add("kservices6");
        add("kservices5");
        // Upstream System Settings metadata search paths (KDE/systemsettings app/kcmmetadatahelpers.h).
        add("plasma/kcms");
        add("plasma/kcms/systemsettings");
        add("plasma/kcms/systemsettings_qwidgets");
        add("plasma/systemsettings/externalmodules");
    }
    found
}

pub(crate) fn scan_settings_in(dirs: &[(PathBuf, bool)], env: &AppEnv) -> Vec<AppEntry> {
    scan_with(dirs, env, parse_setting_with, collect_settings_files)
}

fn scan_in_with(dirs: &[(PathBuf, bool)], env: &AppEnv) -> Vec<AppEntry> {
    scan_with(dirs, env, parse_entry_with, collect_desktop_files)
}

fn scan_with(
    dirs: &[(PathBuf, bool)],
    env: &AppEnv,
    parse: fn(&Path, &str, &AppEnv) -> Option<AppEntry>,
    collect: fn(&Path, &Path, &mut Vec<(PathBuf, String)>),
) -> Vec<AppEntry> {
    let mut found: BTreeMap<String, (bool, Option<AppEntry>)> = BTreeMap::new();
    for (directory, user) in dirs {
        let mut paths = Vec::new();
        collect(directory, directory, &mut paths);
        paths.sort();
        for (path, id) in paths {
            // Hidden entries are tombstones: a user can hide a system application by
            // installing a desktop file with only Hidden=true and the same ID.
            let hidden = fs::read_to_string(&path)
                .ok()
                .is_some_and(|text| flagged(&desktop_fields(&text), "Hidden"));
            let entry = if hidden { None } else { parse(&path, &id, env) };
            match found.get(&id) {
                // A system entry never takes a user entry back, whichever folder was read first.
                Some((already_user, _)) if !user && *already_user => {}
                _ => {
                    found.insert(id, (*user, entry));
                }
            }
        }
    }
    let mut entries: Vec<AppEntry> = found.into_values().filter_map(|(_, entry)| entry).collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    entries
}

/// Settings live in both desktop entries and Plasma 6 `KPluginMetaData` JSON files.
fn collect_settings_files(directory: &Path, root: &Path, found: &mut Vec<(PathBuf, String)>) {
    collect_desktop_files(directory, root, found);
    collect_metadata_files(directory, found);
}

fn collect_metadata_files(directory: &Path, found: &mut Vec<(PathBuf, String)>) {
    let Ok(listing) = fs::read_dir(directory) else { return };
    for item in listing.flatten() {
        let path = item.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if name.starts_with('.') { continue; }
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_dir() {
            collect_metadata_files(&path, found);
            continue;
        }
        if !path.is_file() || path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        found.push((path, id));
    }
}

fn collect_desktop_files(directory: &Path, root: &Path, found: &mut Vec<(PathBuf, String)>) {
    let Ok(listing) = fs::read_dir(directory) else { return };
    for item in listing.flatten() {
        let path = item.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if name.starts_with('.') { continue; }
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_dir() {
            collect_desktop_files(&path, root, found);
            continue;
        }
        // A desktop entry may be a symlink (some packaging systems link it); directories are never followed.
        if !path.is_file() || path.extension().and_then(|extension| extension.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else { continue };
        let id = relative.with_extension("").components()
            .filter_map(|component| component.as_os_str().to_str())
            .collect::<Vec<_>>().join("-");
        if !id.is_empty() { found.push((path, id)); }
    }
}

/// One `.desktop` file, or nothing when a launcher would not show it.
#[cfg(test)]
fn parse_entry(path: &Path) -> Option<AppEntry> {
    let id = path.file_stem()?.to_string_lossy().into_owned();
    parse_entry_with(path, &id, &AppEnv::current())
}

/// What a desktop entry has to be for the catalog reading it: an app-menu entry or a settings panel.
/// Settings panels are intentionally hidden from app menus, so `NoDisplay` is expected and KDE writes
/// them as `Type=Service`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Application,
    Setting,
}

fn parse_entry_with(path: &Path, id: &str, env: &AppEnv) -> Option<AppEntry> {
    parse_desktop_entry(path, id, env, EntryKind::Application)
}

fn parse_setting_with(path: &Path, id: &str, env: &AppEnv) -> Option<AppEntry> {
    if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
        return parse_setting_metadata(path, id, env);
    }
    parse_desktop_entry(path, id, env, EntryKind::Setting)
}

/// One Plasma 6 `KPluginMetaData` file. KCMs are JSON there instead of desktop entries, but a launcher
/// still reaches them through `kcmshell6` by plugin id.
fn parse_setting_metadata(path: &Path, id: &str, env: &AppEnv) -> Option<AppEntry> {
    let bytes = fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let plugin = value.get("KPlugin")?.as_object()?;
    let name = metadata_localized(plugin, "Name", env).unwrap_or_default().trim().to_string();
    Some(AppEntry {
        id: id.to_string(),
        name: if name.is_empty() { id.to_string() } else { name },
        generic: String::new(),
        comment: metadata_localized(plugin, "Description", env).unwrap_or_default().trim().to_string(),
        keywords: value
            .get("X-KDE-Keywords")
            .and_then(serde_json::Value::as_str)
            .map(|value| value.split([',', ';']).map(str::trim).filter(|word| !word.is_empty()).map(str::to_string).collect())
            .unwrap_or_default(),
        exec: format!("kcmshell6 {id}"),
        icon: plugin.get("Icon").and_then(serde_json::Value::as_str).unwrap_or("").trim().to_string(),
        path: path.display().to_string(),
        settings_topics: Vec::new(),
        terminal: false,
    })
}

fn metadata_localized(object: &serde_json::Map<String, serde_json::Value>, key: &str, env: &AppEnv) -> Option<String> {
    for locale in &env.locales {
        if let Some(value) = object.get(&format!("{key}[{locale}]")).and_then(serde_json::Value::as_str) {
            if !value.trim().is_empty() { return Some(value.to_string()); }
        }
    }
    object.get(key).and_then(serde_json::Value::as_str).map(str::to_string)
}

fn parse_desktop_entry(path: &Path, id: &str, env: &AppEnv, kind: EntryKind) -> Option<AppEntry> {
    let bytes = fs::read(path).ok()?;
    let fields = desktop_fields(&String::from_utf8_lossy(&bytes));
    let entry_type = fields.get("Type").map(String::as_str).unwrap_or("Application");
    let accepted = match kind {
        EntryKind::Application => entry_type == "Application",
        EntryKind::Setting => entry_type == "Application" || entry_type == "Service",
    };
    if !accepted
        || flagged(&fields, "Hidden")
        || (kind == EntryKind::Application && flagged(&fields, "NoDisplay"))
        || (kind == EntryKind::Setting && !settings_panel(&fields, path))
    {
        return None;
    }
    let listed = |key: &str| -> Vec<String> {
        fields.get(key).map(|value| value.split(';').filter(|item| !item.is_empty()).map(str::to_ascii_lowercase).collect()).unwrap_or_default()
    };
    let only = listed("OnlyShowIn");
    if !only.is_empty() && !env.desktops.iter().any(|desktop| only.contains(desktop)) {
        return None;
    }
    if listed("NotShowIn").iter().any(|desktop| env.desktops.contains(desktop)) {
        return None;
    }
    let try_exec = fields.get("TryExec").map(String::as_str).unwrap_or("").trim();
    if !try_exec.is_empty() && !executable(try_exec, env.path.as_deref()) {
        return None;
    }
    let name = localized(&fields, "Name", &env.locales)?.trim().to_string();
    let mut exec = fields.get("Exec").map(|value| value.trim().to_string()).unwrap_or_default();
    // Legacy KCM services may name a library instead of an Exec line.
    if kind == EntryKind::Setting && exec.is_empty() && kde_settings_entry(&fields, path) {
        let library = fields.get("X-KDE-Library").map(|value| value.trim()).unwrap_or("");
        let legacy = path.components().any(|part| part.as_os_str() == "kservices5")
            || (!executable("kcmshell6", env.path.as_deref()) && executable("kcmshell5", env.path.as_deref()));
        let program = if legacy { "kcmshell5" } else { "kcmshell6" };
        exec = format!("{program} {}", if library.is_empty() { id } else { library });
    }
    let dbus = flagged(&fields, "DBusActivatable");
    // Settings panels always name their control-center command; only apps may rely on D-Bus activation.
    if name.is_empty() || (exec.is_empty() && !(kind == EntryKind::Application && dbus)) {
        return None;
    }
    Some(AppEntry {
        id: id.to_string(),
        name,
        generic: localized(&fields, "GenericName", &env.locales).unwrap_or_default().trim().to_string(),
        comment: localized(&fields, "Comment", &env.locales).unwrap_or_default().trim().to_string(),
        keywords: localized(&fields, "Keywords", &env.locales)
            .map(|value| value.split(';').map(str::trim).filter(|word| !word.is_empty()).map(str::to_string).collect())
            .unwrap_or_default(),
        exec,
        icon: fields.get("Icon").map(|value| value.trim().to_string()).unwrap_or_default(),
        path: path.display().to_string(),
        settings_topics: Vec::new(),
        terminal: kind == EntryKind::Application && flagged(&fields, "Terminal"),
    })
}

/// Whether a desktop entry belongs to a native settings catalog: a GNOME control-center panel or a KDE KCM.
fn settings_panel(fields: &BTreeMap<String, String>, path: &Path) -> bool {
    let category = |name: &str| {
        fields
            .get("Categories")
            .is_some_and(|value| value.split(';').any(|item| item.trim().eq_ignore_ascii_case(name)))
    };
    if category("x-gnome-settings-panel") || fields.contains_key("X-GNOME-Settings-Panel") {
        return true;
    }
    let service_type = fields.get("X-KDE-ServiceTypes").is_some_and(|value| {
        value.split(';').any(|item| item.trim().eq_ignore_ascii_case("kcmodule"))
    });
    // Plasma 6 also ships stock System Settings entries that alias the System Settings app and
    // launch a module as `systemsettings kcm_*`; they carry neither X-KDE-ServiceTypes nor Exec=kcmshell.
    let alias = fields
        .get("X-KDE-AliasFor")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("systemsettings"));
    let settings_exec = fields.get("Exec").is_some_and(|value| {
        let mut words = value.split_whitespace();
        let program = words.next().unwrap_or("");
        let has_module = words.next().is_some();
        has_module && matches!(program, "systemsettings" | "systemsettings5" | "kcmshell5" | "kcmshell6")
    });
    service_type
        || fields.contains_key("X-KDE-System-Settings-Parent-Category")
        || category("x-kde-settings-system")
        || alias
        || settings_exec
        || external_module(path)
}

fn external_module(path: &Path) -> bool {
    path.components().any(|component| {
        component.as_os_str().to_string_lossy().eq_ignore_ascii_case("externalmodules")
    })
}

/// KDE settings entries may name a plugin library instead of an `Exec` line; `kcmshell6` can launch both.
fn kde_settings_entry(fields: &BTreeMap<String, String>, path: &Path) -> bool {
    let known_location = path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        ["kservices5", "kservices6", "externalmodules"].iter().any(|known| name.eq_ignore_ascii_case(known))
    });
    known_location
        || fields.contains_key("X-KDE-Library")
        || fields.get("X-KDE-ServiceTypes").is_some_and(|value| {
            value.split(';').any(|item| item.trim().eq_ignore_ascii_case("kcmodule"))
        })
}

fn localized(fields: &BTreeMap<String, String>, key: &str, locales: &[String]) -> Option<String> {
    for locale in locales {
        if let Some(value) = fields.get(&format!("{key}[{locale}]")) {
            if !value.trim().is_empty() { return Some(value.clone()); }
        }
    }
    fields.get(key).cloned()
}

fn executable(command: &str, path: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let is_executable = |path: &Path| path.metadata().ok().is_some_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    if command.contains('/') {
        return is_executable(Path::new(command));
    }
    path.and_then(|path| std::env::split_paths(path).map(|directory| directory.join(command)).find(|candidate| is_executable(candidate)))
        .is_some()
}

/// The `[Desktop Entry]` keys, first occurrence winning; other groups (desktop actions) are ignored.
fn desktop_fields(text: &str) -> BTreeMap<String, String> {
    let mut group = String::new();
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            group = line[1..line.len() - 1].to_string();
            continue;
        }
        if group != "Desktop Entry" {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        fields.entry(key.trim().to_string()).or_insert_with(|| value.trim().to_string());
    }
    fields
}

fn flagged(fields: &BTreeMap<String, String>, key: &str) -> bool {
    fields.get(key).map(|value| value.eq_ignore_ascii_case("true")).unwrap_or(false)
}

/// The query without its launcher phrasing, for both matching and display.
fn strip_prefix(query: &str) -> String {
    let trimmed = query.trim();
    let lowered = trimmed.to_lowercase();
    for prefix in PREFIXES {
        if lowered.starts_with(prefix) {
            if let Some(rest) = trimmed.get(prefix.len()..) {
                return rest.trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

/// The query's meaningful words: below three characters, or filler, they only add noise.
fn query_words(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .filter(|word| word.chars().count() >= 3 && !STOP.contains(word))
        .collect()
}

pub fn search(query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
    ranked(query, entries).into_iter().take(limit).map(|(_, entry)| entry.clone()).collect()
}

/// Applications retain partial metadata discovery; settings require the whole query.
#[derive(Clone, Copy)]
enum MatchPolicy {
    AnyWord,
    AllWords,
}

fn ranked<'a>(query: &str, entries: &'a [AppEntry]) -> Vec<(f64, &'a AppEntry)> {
    ranked_with(query, entries, MatchPolicy::AnyWord)
}

fn ranked_with<'a>(query: &str, entries: &'a [AppEntry], policy: MatchPolicy) -> Vec<(f64, &'a AppEntry)> {
    let text = search_text(&strip_prefix(query));
    if text.chars().count() < 2 {
        return Vec::new();
    }
    let words = query_words(&text);
    // Two-character app names and prefixes (for example "Settings" via "se")
    // still match the name; short words are only excluded from metadata matching.
    if words.is_empty() && text.split_whitespace().all(|word| STOP.contains(&word)) {
        return Vec::new();
    }
    let mut scored: Vec<(f64, &AppEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let score = score(&text, &words, entry, policy);
            (score > 0.0).then_some((score, entry))
        })
        .collect();
    scored.sort_by(|left, right| {
        right.0.total_cmp(&left.0).then_with(|| left.1.name.to_lowercase().cmp(&right.1.name.to_lowercase()))
    });
    scored
}

fn search_text(text: &str) -> String {
    let text = text.to_lowercase().replace(['‐', '‑', '‒', '–', '—', '−'], "-");
    if text == "wi fi" { "wi-fi".into() } else { text }
}

/// Find a grounded section for the query without reading metadata on a keystroke. Require every
/// meaningful query word to match one section, so a broad match cannot invent a navigation path.
pub(crate) fn matching_settings_topic<'a>(query: &str, entry: &'a AppEntry) -> Option<&'a str> {
    let text = search_text(&strip_prefix(query));
    let pane = search_text(&entry.name);
    let pane_words: Vec<_> = pane.split_whitespace().collect();
    let words: Vec<_> = query_words(&text).into_iter()
        .filter(|word| !pane_words.contains(word) && !["system", "settings", "preferences"].contains(word))
        .collect();
    if words.is_empty() { return None; }
    let text = words.join(" ");
    let mut best: Option<(u16, usize, &str)> = None;
    for topic in &entry.settings_topics {
        let name = search_text(&topic.name);
        let aliases: Vec<_> = topic.keywords.iter().map(|word| search_text(word)).collect();
        let haystack = format!("{name} {}", aliases.join(" "));
        if !words.iter().all(|word| starts_a_word(&haystack, word)) { continue; }
        let score = if name == text { 120 }
            else if name.starts_with(&text) { 100 }
            else if aliases.iter().any(|alias| *alias == text) { 90 }
            else if name.contains(&text) { 80 }
            else if aliases.iter().any(|alias| alias.starts_with(&text)) { 70 }
            else { 60 };
        // A direct topic match wins over an advanced section mentioning it. Shorter names break
        // remaining ties deterministically, independently of bundle enumeration order.
        if best.is_none_or(|(previous, length, _)| score > previous || (score == previous && topic.name.len() < length)) {
            best = Some((score, topic.name.len(), &topic.name));
        }
    }
    best.map(|(_, _, name)| name).filter(|name| search_text(name) != pane)
}

fn score(text: &str, words: &[&str], entry: &AppEntry, policy: MatchPolicy) -> f64 {
    let name = search_text(&entry.name);
    if name == text {
        return 120.0;
    }
    if name.starts_with(text) {
        return 100.0;
    }
    if name.contains(text) {
        return 80.0;
    }
    let haystack = format!(
        "{} {} {} {} {}",
        name,
        search_text(&entry.generic),
        search_text(&entry.comment),
        search_text(&entry.keywords.join(" ")),
        entry.id.to_lowercase()
    );
    if !words.is_empty() && words.iter().all(|word| starts_a_word(&haystack, word)) {
        return 60.0;
    }
    if matches!(policy, MatchPolicy::AnyWord) && words.iter().any(|word| starts_a_word(&haystack, word)) {
        return 35.0;
    }
    0.0
}

/// Whether `needle` occurs at the start of any word in `haystack`: "off" must not match "office" from the middle, but
/// "code" does start the word "codium".
fn starts_a_word(haystack: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = haystack[from..].find(needle) {
        let at = from + offset;
        let boundary = haystack[..at].chars().next_back().is_none_or(|character| !is_word_char(character));
        if boundary {
            return true;
        }
        from = at + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// How often an app was launched, and when it last was.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct UsageStat {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    last: f64,
}

type Usage = BTreeMap<String, UsageStat>;

pub fn usage_path() -> PathBuf {
    paths::support().join("usage.json")
}

/// A query's immutable app-usage revision; ranking itself retains the existing algorithm.
#[derive(Clone)]
pub struct UsageSnapshot {
    usage: Arc<Usage>,
    revision: u64,
}
impl UsageSnapshot {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn rank(&self, query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
        rank_with(&self.usage, query, entries, limit)
    }
    pub fn rank_settings(&self, query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
        rank_with_policy(&self.usage, query, entries, limit, MatchPolicy::AllWords)
    }
    pub fn recent(&self, entries: &[AppEntry], limit: usize) -> Vec<(AppEntry, i64)> {
        recent_with(&self.usage, entries, limit)
    }
}
/// A session-owned cache. Internal and external writes are observed without reparsing unchanged JSON.
pub struct UsageCache {
    file: crate::settings::cache::FileCache<Usage>,
}
impl UsageCache {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            file: crate::settings::cache::FileCache::new(path.into(), Usage::new(), |bytes| {
                serde_json::from_slice(bytes).map_err(|error| error.to_string())
            }),
        }
    }
    pub fn snapshot(&mut self) -> UsageSnapshot {
        let snapshot = self.file.snapshot();
        UsageSnapshot {
            usage: snapshot.value,
            revision: snapshot.revision,
        }
    }
    pub fn record_launch(&mut self, id: &str) -> Result<()> {
        record_launch_at(self.file.path(), id)?;
        self.file.invalidate();
        Ok(())
    }
    pub fn content_reads(&self) -> u64 {
        self.file.reads()
    }
}

fn load_usage(path: &Path) -> Usage {
    fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Write beside the file and rename: a launch can never leave a half-written usage file behind.
fn save_usage(path: &Path, usage: &Usage) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&temporary, serde_json::to_vec_pretty(usage)?)?;
    fs::rename(&temporary, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs_f64()).unwrap_or(0.0)
}

/// `min(count, 20) * 2`, plus 10 when the app was launched within the week.
fn usage_score(usage: &Usage, id: &str) -> f64 {
    let Some(stat) = usage.get(id) else { return 0.0 };
    let mut score = f64::from(stat.count.min(20)) * 2.0;
    if stat.last > 0.0 && now() - stat.last < 7.0 * 86_400.0 {
        score += 10.0;
    }
    score
}

pub fn record_launch(id: &str) -> Result<()> {
    record_launch_at(&usage_path(), id)
}

pub fn record_launch_at(path: &Path, id: &str) -> Result<()> {
    if id.is_empty() {
        return Ok(());
    }
    let mut usage = load_usage(path);
    let stat = usage.entry(id.to_string()).or_default();
    stat.count = stat.count.saturating_add(1);
    stat.last = now();
    save_usage(path, &usage)
}

/// Search results ordered by match quality plus frecency. An empty query lists what the user opens most.
pub fn rank(query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
    rank_at(&usage_path(), query, entries, limit)
}

/// Rank against an explicit usage file. Missing or malformed history is an empty history.
pub fn rank_at(path: &Path, query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
    rank_with(&load_usage(path), query, entries, limit)
}

/// Installed applications previously launched through Snapx, newest first.
pub fn recent(entries: &[AppEntry], limit: usize) -> Vec<(AppEntry, i64)> {
    recent_at(&usage_path(), entries, limit)
}

/// Recent launches from an explicit usage file, allowing a client or fixture to own its history.
pub fn recent_at(path: &Path, entries: &[AppEntry], limit: usize) -> Vec<(AppEntry, i64)> {
    recent_with(&load_usage(path), entries, limit)
}

fn recent_with(usage: &Usage, entries: &[AppEntry], limit: usize) -> Vec<(AppEntry, i64)> {
    let mut found: Vec<_> = entries.iter().filter_map(|entry| {
        let last = usage.get(&entry.id)?.last;
        (last.is_finite() && last > 0.0).then_some((entry.clone(), last))
    }).collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
    found.into_iter().take(limit).map(|(entry, last)| (entry, (last * 1000.0) as i64)).collect()
}

fn rank_with(usage: &Usage, query: &str, entries: &[AppEntry], limit: usize) -> Vec<AppEntry> {
    rank_with_policy(usage, query, entries, limit, MatchPolicy::AnyWord)
}

fn rank_with_policy(usage: &Usage, query: &str, entries: &[AppEntry], limit: usize, policy: MatchPolicy) -> Vec<AppEntry> {
    let mut scored: Vec<(f64, &AppEntry)> = if strip_prefix(query).trim().is_empty() {
        entries.iter().map(|entry| (usage_score(usage, &entry.id), entry)).collect()
    } else {
        ranked_with(query, entries, policy)
            .into_iter()
            .map(|(score, entry)| (score + usage_score(usage, &entry.id), entry))
            .collect()
    };
    scored.sort_by(|left, right| {
        right.0.total_cmp(&left.0).then_with(|| left.1.name.to_lowercase().cmp(&right.1.name.to_lowercase()))
    });
    scored.into_iter().take(limit).map(|(_, entry)| entry.clone()).collect()
}

/// Relative documents get a `./` prefix so `open`, `gio launch` and an `Exec` fallback never
/// mistake a filename such as `--args` for an option. Absolute paths are already unambiguous.
pub(crate) fn document_for_launcher(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || matches!(path.components().next(), Some(std::path::Component::CurDir))
    {
        return path.to_path_buf();
    }
    let mut document = PathBuf::from(".");
    document.push(path);
    document
}

/// Start an app the way the desktop session would, handing it any selected documents. On macOS the shared bundle
/// launcher validates and waits; elsewhere this is `gio launch` on the desktop file (which accepts files), then
/// `gtk-launch` by id, then the `Exec` line itself with the file field codes substituted.
pub fn launch(entry: &AppEntry, files: &[PathBuf]) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        return super::apps_macos::launch(entry, files);
    }
    #[cfg(not(target_os = "macos"))]
    {
        launch_xdg(entry, files, Path::new("gio"), Path::new("gtk-launch"))
    }
}

/// The XDG launch lanes, with the helper programs named explicitly so tests can prove the argv without
/// touching the machine's desktop tools.
#[cfg(not(target_os = "macos"))]
fn launch_xdg(entry: &AppEntry, files: &[PathBuf], gio: &Path, gtk_launch: &Path) -> Result<()> {
    if files.is_empty() && !entry.id.is_empty() && succeeds(gtk_launch, &[entry.id.as_str()]) {
        return Ok(());
    }
    if !entry.path.is_empty() && Path::new(&entry.path).exists() {
        let mut arguments = vec![
            std::ffi::OsString::from("launch"),
            std::ffi::OsString::from(entry.path.as_str()),
        ];
        for file in files {
            arguments.push(document_for_launcher(file).into_os_string());
        }
        if succeeds(gio, &arguments) {
            return Ok(());
        }
    }
    let argv = exec_argv_with(&entry.exec, files);
    if entry.terminal && !argv.is_empty() {
        let borrowed: Vec<&str> = argv.iter().map(String::as_str).collect();
        return super::terminal::launch_argv(&borrowed);
    }
    let Some((program, arguments)) = argv.split_first() else {
        bail!("{} has no command to run", entry.name)
    };
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("launching {program}"))?;
    Ok(())
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn succeeds<P: AsRef<std::ffi::OsStr>, A: AsRef<std::ffi::OsStr>>(
    program: P,
    arguments: &[A],
) -> bool {
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// The `Exec` line as an argument vector, without the field codes (tests pin the desktop-entry split).
#[cfg(test)]
fn exec_argv(exec: &str) -> Vec<String> {
    split_exec(exec).into_iter().filter(|part| !part.starts_with('%')).collect()
}

/// The `Exec` line with the document field codes replaced literally. A desktop entry without a file field code gets
/// the selected paths appended, so opening a document never silently drops it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(super) fn exec_argv_with(exec: &str, files: &[PathBuf]) -> Vec<String> {
    let parts = split_exec(exec);
    // Without a real program token the paths are not an argv: returning them would execute a document.
    if !parts.iter().any(|part| !part.starts_with('%')) {
        return Vec::new();
    }
    let mut used = 0;
    let mut argv = Vec::new();
    for part in parts {
        match part.as_str() {
            "%f" | "%u" => {
                if let Some(path) = files.get(used) {
                    argv.push(document_for_launcher(path).to_string_lossy().into_owned());
                    used += 1;
                }
            }
            "%F" | "%U" => {
                for path in &files[used..] {
                    argv.push(document_for_launcher(path).to_string_lossy().into_owned());
                }
                used = files.len();
            }
            other if other.starts_with('%') => {}
            other => argv.push(other.to_string()),
        }
    }
    // A desktop entry with only one file field still receives every selected document.
    if !argv.is_empty() {
        for path in &files[used..] {
            argv.push(document_for_launcher(path).to_string_lossy().into_owned());
        }
    }
    argv
}

/// A shell-like split of an `Exec` line: whitespace separates, and double or single quotes group (backslash escapes
/// inside double quotes, and unquoted, as the desktop entry spec has it).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn split_exec(exec: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut started = false;
    for character in exec.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            started = true;
            continue;
        }
        match quote {
            Some(delimiter) => {
                if character == '\\' && delimiter == '"' {
                    escaped = true;
                } else if character == delimiter {
                    quote = None;
                } else {
                    current.push(character);
                }
            }
            None => match character {
                '\\' => {
                    escaped = true;
                    started = true;
                }
                '\'' | '"' => {
                    quote = Some(character);
                    started = true;
                }
                character if character.is_whitespace() => {
                    if started {
                        parts.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                character => {
                    current.push(character);
                    started = true;
                }
            },
        }
    }
    if started {
        parts.push(current);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop(directory: &Path, file: &str, body: &str) -> PathBuf {
        fs::create_dir_all(directory).unwrap();
        let path = directory.join(file);
        fs::write(&path, body).unwrap();
        path
    }

    fn entry(id: &str, name: &str, generic: &str, comment: &str, keywords: &[&str]) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            generic: generic.to_string(),
            comment: comment.to_string(),
            keywords: keywords.iter().map(|word| word.to_string()).collect(),
            exec: id.to_string(),
            icon: String::new(),
            path: String::new(),
            settings_topics: Vec::new(),
            terminal: false,
        }
    }

    #[test]
    fn parses_a_desktop_entry() {
        let directory = tempfile::tempdir().unwrap();
        let path = desktop(
            directory.path(),
            "code.desktop",
            "[Desktop Entry]\nType=Application\nName=Code\nName=Second name\nGenericName=Editor\n\
             Comment=Code editor\nKeywords=ide; editor;\nExec=code %F\nIcon=vscode\nTerminal=true\n\
             \n[Desktop Action new]\nName=New Window\nExec=code --new-window\n",
        );
        let parsed = parse_entry(&path).unwrap();
        assert_eq!(parsed.id, "code");
        assert_eq!(parsed.name, "Code");
        assert_eq!(parsed.generic, "Editor");
        assert_eq!(parsed.comment, "Code editor");
        assert_eq!(parsed.keywords, ["ide", "editor"]);
        assert_eq!(parsed.exec, "code %F");
        assert_eq!(parsed.icon, "vscode");
        assert!(parsed.terminal);
        assert_eq!(parsed.path, path.display().to_string());
    }

    #[test]
    fn ignores_hidden_and_non_application_entries() {
        let directory = tempfile::tempdir().unwrap();
        for (file, body) in [
            ("nodisplay.desktop", "[Desktop Entry]\nName=Hidden app\nExec=hidden\nNoDisplay=true\n"),
            ("hidden.desktop", "[Desktop Entry]\nName=Hidden app\nExec=hidden\nHidden=true\n"),
            ("link.desktop", "[Desktop Entry]\nType=Link\nName=A link\nURL=https://example.com\n"),
            ("nameless.desktop", "[Desktop Entry]\nType=Application\nExec=nameless\n"),
            ("exec-less.desktop", "[Desktop Entry]\nType=Application\nName=No command\n"),
        ] {
            let path = desktop(directory.path(), file, body);
            assert!(parse_entry(&path).is_none(), "{file} should not be shown");
        }
    }

    #[test]
    fn a_user_entry_overrides_the_system_one() {
        let system = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        desktop(system.path(), "app.desktop", "[Desktop Entry]\nName=System App\nExec=system\n");
        desktop(system.path(), "zeta.desktop", "[Desktop Entry]\nName=Zeta\nExec=zeta\n");
        desktop(user.path(), "app.desktop", "[Desktop Entry]\nName=User App\nExec=user\n");
        desktop(user.path(), "alpha.desktop", "[Desktop Entry]\nName=Alpha\nExec=alpha\n");

        let entries =
            scan_in(&[(system.path().to_path_buf(), false), (user.path().to_path_buf(), true)]);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "User App", "Zeta"]);

        // Read in the other order, a system folder still cannot take the user's entry back.
        let entries =
            scan_in(&[(user.path().to_path_buf(), true), (system.path().to_path_buf(), false)]);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "User App", "Zeta"]);
        assert_eq!(entries[1].exec, "user");
    }

    #[test]
    fn desktop_tokens_use_the_detector_fallback_only_when_xdg_is_empty() {
        use snapx_platform_api::platform::Desktop;
        assert_eq!(desktop_tokens(None, Desktop::Gnome), vec!["gnome".to_string()]);
        assert_eq!(desktop_tokens(Some(""), Desktop::Kde), vec!["kde".to_string()]);
        assert_eq!(desktop_tokens(Some("ubuntu:GNOME"), Desktop::Kde), vec!["ubuntu".to_string(), "gnome".to_string()]);
        assert!(desktop_tokens(None, Desktop::Other).is_empty());
    }

    #[test]
    fn hidden_user_entry_masks_system_entry_in_either_scan_order() {
        let system = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        desktop(system.path(), "app.desktop", "[Desktop Entry]\nName=System App\nExec=system\n");
        desktop(user.path(), "app.desktop", "[Desktop Entry]\nHidden=true\n");
        for dirs in [
            vec![(system.path().to_path_buf(), false), (user.path().to_path_buf(), true)],
            vec![(user.path().to_path_buf(), true), (system.path().to_path_buf(), false)],
        ] {
            assert!(scan_in(&dirs).is_empty());
        }
    }

    #[test]
    fn xdg_directories_honour_home_and_data_dirs_order() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let system = root.path().join("system");
        let snap = root.path().join("snap");
        for directory in [home.join("applications"), system.join("applications"), snap.join("applications")] {
            fs::create_dir_all(directory).unwrap();
        }
        let found = directories_from(&home, &format!("{}:{}", system.display(), snap.display()));
        let paths: Vec<&Path> = found.iter().map(|(path, _)| path.as_path()).collect();
        assert_eq!(paths, [home.join("applications").as_path(), system.join("applications").as_path(), snap.join("applications").as_path()]);
        assert_eq!(found[0].1, true);
        assert_eq!(found[1].1, false);
        assert_eq!(found[2].1, false);
    }

    #[test]
    fn nested_entries_get_dash_ids_and_localized_names_for_the_session() {
        let directory = tempfile::tempdir().unwrap();
        desktop(
            &directory.path().join("kde"),
            "org.example.App.desktop",
            "[Desktop Entry]\nType=Application\nName=Example\nName[ar]=مثال\nExec=example %U\nOnlyShowIn=GNOME;\n",
        );
        let env = AppEnv {
            desktops: vec!["gnome".into()],
            locales: vec!["ar".into()],
            path: None,
        };
        let entries = scan_in_with(&[(directory.path().to_path_buf(), false)], &env);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "kde-org.example.App");
        assert_eq!(entries[0].name, "مثال");

        let kde = AppEnv { desktops: vec!["kde".into()], locales: vec![], path: None };
        assert!(scan_in_with(&[(directory.path().to_path_buf(), false)], &kde).is_empty());
    }

    #[test]
    fn try_exec_and_dbus_activation_follow_the_desktop_entry_spec() {
        let directory = tempfile::tempdir().unwrap();
        desktop(
            directory.path(),
            "missing.desktop",
            "[Desktop Entry]\nType=Application\nName=Missing\nExec=missing\nTryExec=snapx-command-that-does-not-exist\n",
        );
        desktop(
            directory.path(),
            "dbus.desktop",
            "[Desktop Entry]\nType=Application\nName=Bus app\nDBusActivatable=true\n",
        );
        let env = AppEnv { desktops: vec![], locales: vec![], path: None };
        let entries = scan_in_with(&[(directory.path().to_path_buf(), false)], &env);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Bus app");
        assert!(entries[0].exec.is_empty());
    }

    #[test]
    fn gnome_settings_panels_are_hidden_from_apps_but_listed_for_settings() {
        let directory = tempfile::tempdir().unwrap();
        desktop(
            directory.path(),
            "gnome-display-panel.desktop",
            "[Desktop Entry]\nType=Application\nName=Display\nName[ar]=العرض\nGenericName=Screen\n\
             Comment=Change screen settings\nKeywords=screen;monitor;\nKeywords[ar]=شاشة;\n\
             Exec=gnome-control-center display\nIcon=preferences-desktop-display\nNoDisplay=true\n\
             Categories=GNOME;GTK;Settings;X-GNOME-Settings-Panel;X-GNOME-DisplaySettings;\n",
        );
        let env = AppEnv { desktops: vec!["gnome".into()], locales: vec!["ar".into()], path: None };
        let dirs = [(directory.path().to_path_buf(), false)];
        assert!(scan_in_with(&dirs, &env).is_empty(), "settings panels never enter the app menu");

        let settings = scan_settings_in(&dirs, &env);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "gnome-display-panel");
        assert_eq!(settings[0].name, "العرض");
        assert_eq!(settings[0].generic, "Screen");
        assert_eq!(settings[0].comment, "Change screen settings");
        assert_eq!(settings[0].keywords, ["شاشة"]);
        assert_eq!(settings[0].exec, "gnome-control-center display");
        assert_eq!(settings[0].path, directory.path().join("gnome-display-panel.desktop").display().to_string());
        assert!(!settings[0].terminal);
    }

    #[test]
    fn kde_kcms_are_found_through_service_types_parent_categories_and_system_categories() {
        let directory = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "kcm_service.desktop",
                "[Desktop Entry]\nType=Service\nName=Service KCM\nExec=kcmshell6 kcm_service\n\
                 X-KDE-ServiceTypes=KCModule\nNoDisplay=true\n",
            ),
            (
                "kcm_parent.desktop",
                "[Desktop Entry]\nType=Application\nName=Parent KCM\nExec=kcmshell6 kcm_parent\n\
                 X-KDE-System-Settings-Parent-Category=appearance\nNoDisplay=true\n",
            ),
            (
                "kcm_category.desktop",
                "[Desktop Entry]\nType=Application\nName=Category KCM\nExec=kcmshell6 kcm_category\n\
                 Categories=KDE;Settings;X-KDE-settings-system;\nNoDisplay=true\n",
            ),
            (
                "kcm_legacy.desktop",
                "[Desktop Entry]\nType=Application\nName=Legacy KCM\nExec=kcmshell5 kcm_legacy\n\
                 NoDisplay=true\n",
            ),
        ] {
            desktop(directory.path(), file, body);
        }
        let env = AppEnv { desktops: vec!["kde".into()], locales: vec![], path: None };
        let dirs = [(directory.path().to_path_buf(), false)];
        assert!(scan_in_with(&dirs, &env).is_empty());
        let settings = scan_settings_in(&dirs, &env);
        let names: Vec<&str> = settings.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Category KCM", "Legacy KCM", "Parent KCM", "Service KCM"]);
        assert!(settings.iter().all(|entry| entry.exec.starts_with("kcmshell")));
    }

    #[test]
    fn stock_kde_systemsettings_alias_entries_are_settings() {
        let directory = tempfile::tempdir().unwrap();
        desktop(
            directory.path(),
            "kcm_display.desktop",
            "[Desktop Entry]\nType=Application\nName=Display Configuration\nExec=systemsettings kcm_display\n\
             Icon=preferences-system\nNoDisplay=true\nX-KDE-AliasFor=systemsettings\n",
        );
        desktop(
            directory.path(),
            "systemsettings.desktop",
            "[Desktop Entry]\nType=Application\nName=System Settings\nExec=systemsettings\n",
        );
        let env = AppEnv { desktops: vec!["kde".into()], locales: vec![], path: None };
        let dirs = [(directory.path().to_path_buf(), false)];
        assert!(scan_in_with(&dirs, &env).iter().any(|entry| entry.id == "systemsettings"));
        let settings = scan_settings_in(&dirs, &env);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "kcm_display");
        assert_eq!(settings[0].exec, "systemsettings kcm_display");
    }

    #[test]
    fn plasma_six_json_kcms_are_discovered_with_stable_plugin_ids() {
        let root = tempfile::tempdir().unwrap();
        let kcms = root.path().join("plasma/kcms/systemsettings");
        fs::create_dir_all(&kcms).unwrap();
        fs::write(
            kcms.join("kcm_testqml.json"),
            r#"{
                "KPlugin": {
                    "Description": "A test QML settings module",
                    "Icon": "preferences-system",
                    "Name": "Test QML Settings",
                    "Name[ar]": "إعدادات الاختبار"
                },
                "X-KDE-Keywords": "test, sample; kcm"
            }"#,
        )
        .unwrap();
        let env = AppEnv { desktops: vec!["kde".into()], locales: vec!["ar".into()], path: None };
        let dirs = [(root.path().to_path_buf(), true)];
        assert!(scan_in_with(&dirs, &env).is_empty(), "JSON metadata never enters the app menu");

        let settings = scan_settings_in(&dirs, &env);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "kcm_testqml");
        assert_eq!(settings[0].name, "إعدادات الاختبار");
        assert_eq!(settings[0].generic, "");
        assert_eq!(settings[0].comment, "A test QML settings module");
        assert_eq!(settings[0].icon, "preferences-system");
        assert_eq!(settings[0].keywords, ["test", "sample", "kcm"]);
        assert_eq!(settings[0].exec, "kcmshell6 kcm_testqml");
        assert_eq!(settings[0].path, kcms.join("kcm_testqml.json").display().to_string());
        assert!(!settings[0].terminal);
    }

    #[test]
    fn incomplete_json_kcms_fall_back_to_the_stem_while_malformed_metadata_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let kcms = root.path().join("plasma/kcms");
        fs::create_dir_all(&kcms).unwrap();
        fs::write(kcms.join("kcm_unnamed.json"), r#"{"KPlugin":{"Icon":"preferences-system"}}"#).unwrap();
        fs::write(kcms.join("kcm_broken.json"), "{broken").unwrap();
        fs::write(kcms.join("kcm_arbitrary.json"), r#"{"NotKPlugin":{"Name":"Not a KCM"}}"#).unwrap();
        fs::write(kcms.join("kcm_array.json"), r#"{"KPlugin":[]}"#).unwrap();
        let env = AppEnv { desktops: vec!["kde".into()], locales: vec![], path: None };
        let dirs = [(root.path().to_path_buf(), true)];
        let settings = scan_settings_in(&dirs, &env);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "kcm_unnamed");
        assert_eq!(settings[0].name, "kcm_unnamed");
        assert_eq!(settings[0].exec, "kcmshell6 kcm_unnamed");
        assert_eq!(settings[0].icon, "preferences-system");
        assert!(settings[0].comment.is_empty());
    }

    #[test]
    fn a_user_json_kcm_overrides_the_system_one_in_either_scan_order() {
        let system = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let write = |root: &Path, name: &str| {
            let kcms = root.join("plasma/kcms");
            fs::create_dir_all(&kcms).unwrap();
            fs::write(
                kcms.join("kcm_shared.json"),
                format!(r#"{{"KPlugin":{{"Name":"{name}","Icon":"preferences-system"}}}}"#),
            )
            .unwrap();
        };
        write(system.path(), "System KCM");
        write(user.path(), "User KCM");
        let env = AppEnv { desktops: vec![], locales: vec![], path: None };
        for dirs in [
            vec![(system.path().to_path_buf(), false), (user.path().to_path_buf(), true)],
            vec![(user.path().to_path_buf(), true), (system.path().to_path_buf(), false)],
        ] {
            let settings = scan_settings_in(&dirs, &env);
            assert_eq!(settings.len(), 1);
            assert_eq!(settings[0].id, "kcm_shared");
            assert_eq!(settings[0].name, "User KCM");
        }
    }

    #[test]
    fn plasma_external_module_desktop_entries_are_classified_by_location_and_launchable() {
        let root = tempfile::tempdir().unwrap();
        let modules = root.path().join("plasma/systemsettings/externalmodules");
        fs::create_dir_all(&modules).unwrap();
        fs::write(
            modules.join("org.kde.test.desktop"),
            "[Desktop Entry]\nType=Service\nName=External Module\nIcon=preferences-system\n\
             X-KDE-Library=kcm_external\nNoDisplay=true\n",
        )
        .unwrap();
        let env = AppEnv { desktops: vec!["kde".into()], locales: vec![], path: None };
        let dirs = [(modules.clone(), true)];
        assert!(scan_in_with(&dirs, &env).is_empty());
        let settings = scan_settings_in(&dirs, &env);
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "org.kde.test");
        assert_eq!(settings[0].name, "External Module");
        assert_eq!(settings[0].exec, "kcmshell6 kcm_external");
        assert_eq!(settings[0].path, modules.join("org.kde.test.desktop").display().to_string());
        assert!(!settings[0].terminal);
    }

    #[test]
    fn settings_scan_rejects_hidden_foreign_and_incomplete_entries_and_ignores_normal_apps() {
        let directory = tempfile::tempdir().unwrap();
        desktop(
            directory.path(),
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden Panel\nExec=gnome-control-center hidden\n\
             Hidden=true\nCategories=X-GNOME-Settings-Panel;\n",
        );
        desktop(
            directory.path(),
            "foreign.desktop",
            "[Desktop Entry]\nType=Application\nName=KDE only\nExec=gnome-control-center foreign\n\
             OnlyShowIn=KDE;\nCategories=X-GNOME-Settings-Panel;\n",
        );
        desktop(
            directory.path(),
            "exec-less.desktop",
            "[Desktop Entry]\nType=Application\nName=No command\nCategories=X-GNOME-Settings-Panel;\n",
        );
        desktop(
            directory.path(),
            "plain.desktop",
            "[Desktop Entry]\nType=Application\nName=Plain App\nExec=plain\nCategories=Utility;\n",
        );
        let env = AppEnv { desktops: vec!["gnome".into()], locales: vec![], path: None };
        let dirs = [(directory.path().to_path_buf(), false)];
        assert!(scan_settings_in(&dirs, &env).is_empty());
        let apps = scan_in_with(&dirs, &env);
        assert_eq!(apps.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["Plain App"]);
    }

    #[test]
    fn a_user_settings_panel_overrides_the_system_one() {
        let system = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let body = |label: &str, command: &str| {
            format!(
                "[Desktop Entry]\nType=Application\nName={label}\nExec=gnome-control-center {command}\n\
                 NoDisplay=true\nCategories=X-GNOME-Settings-Panel;\n"
            )
        };
        desktop(system.path(), "gnome-display-panel.desktop", &body("System Display", "display"));
        desktop(user.path(), "gnome-display-panel.desktop", &body("User Display", "user-display"));
        let env = AppEnv { desktops: vec![], locales: vec![], path: None };
        for dirs in [
            vec![(system.path().to_path_buf(), false), (user.path().to_path_buf(), true)],
            vec![(user.path().to_path_buf(), true), (system.path().to_path_buf(), false)],
        ] {
            let settings = scan_settings_in(&dirs, &env);
            assert_eq!(settings.len(), 1);
            assert_eq!(settings[0].name, "User Display");
            assert_eq!(settings[0].exec, "gnome-control-center user-display");
        }
    }

    #[test]
    fn two_character_names_and_prefixes_are_searchable() {
        let apps = vec![entry("se", "Settings", "", "", &[]), entry("go", "Go", "", "", &[])];
        assert_eq!(search("se", &apps, 3)[0].name, "Settings");
        assert_eq!(search("go", &apps, 3)[0].name, "Go");
        assert!(search("zz", &apps, 3).is_empty());
    }

    #[test]
    fn strips_launcher_phrasing_before_matching() {
        let apps = vec![
            entry("code", "Code", "Editor", "Code editor", &["ide"]),
            entry("files", "Files", "File Manager", "Browse files", &[]),
            entry("code-editor", "Code Editor", "Editor", "", &[]),
        ];
        assert_eq!(search("open code", &apps, 3)[0].name, "Code");
        assert_eq!(search("تطبيق لـ code", &apps, 3)[0].name, "Code");
        assert_eq!(search("code editor", &apps, 3)[0].name, "Code Editor");
        assert!(search("c", &apps, 3).is_empty(), "one character is not a query");
        assert!(search("open a", &apps, 3).is_empty(), "only filler is left");
    }

    #[test]
    fn scores_names_over_descriptions() {
        let apps = vec![
            entry("editor", "Editor", "", "", &[]),
            entry("code", "Code", "Text Editor", "Code editor", &["ide"]),
            entry("codium", "VSCodium", "", "", &[]),
        ];
        assert_eq!(search("editor", &apps, 3)[0].name, "Editor");
        assert_eq!(search("cod", &apps, 3)[0].name, "Code");

        let graphics = vec![entry("inkscape", "Inkscape", "Vector graphics", "", &[])];
        assert_eq!(search("graphics", &graphics, 1)[0].name, "Inkscape");
        assert_eq!(search("graphi", &graphics, 1)[0].name, "Inkscape");
        // A word is matched from its start: the middle of "graphics" is not a word.
        assert!(search("raphics", &graphics, 1).is_empty());
        assert_eq!(search("vector", &graphics, 1).len(), 1);
        assert_eq!(search("inkscape", &apps.into_iter().chain(graphics).collect::<Vec<_>>(), 1)[0].name, "Inkscape");
    }

    #[test]
    fn recognises_app_requests() {
        assert!(is_app_request("open firefox"));
        assert!(is_app_request("launch spotify"));
        assert!(is_app_request("app for notes"));
        assert!(is_app_request("program to edit video"));
        assert!(is_app_request("تطبيق لـ الصور"));
        assert!(is_app_request("برنامج ل تحرير"));
        assert!(!is_app_request("what is the weather"));
        assert!(!is_app_request("photos from cairo"));
        assert!(!is_app_request("openness"));
    }

    #[test]
    fn frecency_counts_launches_and_recent_ones() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        assert_eq!(usage_score(&load_usage(&path), "code"), 0.0);

        record_launch_at(&path, "code").unwrap();
        assert_eq!(usage_score(&load_usage(&path), "code"), 12.0, "2 for one launch and 10 for this week");
        record_launch_at(&path, "code").unwrap();
        assert_eq!(usage_score(&load_usage(&path), "code"), 14.0);
        assert!(!directory.path().join("usage.json.tmp").exists(), "the temporary write is renamed away");

        let mut capped = Usage::new();
        capped.insert("capped".to_string(), UsageStat { count: 40, last: 0.0 });
        assert_eq!(usage_score(&capped, "capped"), 40.0, "twenty launches is the cap");

        let mut old = Usage::new();
        old.insert("old".to_string(), UsageStat { count: 3, last: now() - 8.0 * 86_400.0 });
        assert_eq!(usage_score(&old, "old"), 6.0, "a launch older than a week adds nothing");
    }

    #[test]
    fn rank_puts_launched_apps_first() {
        let apps = vec![entry("alpha", "Alpha", "", "", &[]), entry("zulu", "Zulu", "", "", &[])];
        let mut usage = Usage::new();
        usage.insert("zulu".to_string(), UsageStat { count: 5, last: now() });

        assert_eq!(rank_with(&usage, "", &apps, 5)[0].name, "Zulu", "an empty query lists what is used");
        assert_eq!(rank_with(&usage, "zulu", &apps, 5)[0].name, "Zulu");
        assert_eq!(rank_with(&usage, "alpha", &apps, 5)[0].name, "Alpha", "an exact name beats usage");
        assert_eq!(rank_with(&usage, "", &apps, 1).len(), 1);
    }

    #[test]
    fn explicit_usage_files_are_live_and_do_not_need_existing_history() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("client/usage.json");
        let apps = vec![entry("alpha", "Alpha", "", "", &[]), entry("zulu", "Zulu", "", "", &[])];
        assert_eq!(rank_at(&path, "", &apps, 5)[0].id, "alpha");
        assert!(recent_at(&path, &apps, 5).is_empty());
        record_launch_at(&path, "").unwrap();
        assert!(!path.exists(), "an empty identity must not create history");
        record_launch_at(&path, "zulu").unwrap();
        assert_eq!(rank_at(&path, "", &apps, 5)[0].id, "zulu");
        assert_eq!(recent_at(&path, &apps, 5)[0].0.id, "zulu");
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(rank_at(&path, "", &apps, 5)[0].id, "alpha");
        assert!(recent_at(&path, &apps, 5).is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
    }

    #[test]
    fn recent_usage_rejects_invalid_times_and_uses_names_to_break_ties() {
        let apps = vec![entry("alpha", "Alpha", "", "", &[]), entry("zulu", "Zulu", "", "", &[]),
                        entry("zero", "Zero", "", "", &[]), entry("nan", "Nan", "", "", &[])];
        let mut usage = Usage::new();
        for id in ["alpha", "zulu"] { usage.insert(id.into(), UsageStat { count: 1, last: 20.0 }); }
        usage.insert("zero".into(), UsageStat { count: 100, last: 0.0 });
        usage.insert("nan".into(), UsageStat { count: 100, last: f64::NAN });
        assert_eq!(recent_with(&usage, &apps, 10).iter().map(|(app, _)| app.id.as_str()).collect::<Vec<_>>(), ["alpha", "zulu"]);
        assert_eq!(recent_with(&usage, &apps, 1).len(), 1);
        assert!(recent_with(&usage, &apps, 0).is_empty());
    }

    #[test]
    fn recent_apps_follow_last_launch_and_exclude_uninstalled() {
        let apps = vec![entry("alpha", "Alpha", "", "", &[]), entry("zulu", "Zulu", "", "", &[]), entry("unused", "Unused", "", "", &[])];
        let mut usage = Usage::new();
        usage.insert("alpha".into(), UsageStat { count: 100, last: 10.0 });
        usage.insert("zulu".into(), UsageStat { count: 1, last: 20.0 });
        usage.insert("removed".into(), UsageStat { count: 1, last: 30.0 });
        let rows = recent_with(&usage, &apps, 10);
        assert_eq!(rows.iter().map(|(app, _)| app.id.as_str()).collect::<Vec<_>>(), ["zulu", "alpha"]);
        assert_eq!(rows[0].1, 20_000);
    }

    #[test]
    fn splits_exec_lines_like_a_shell() {
        assert_eq!(split_exec("code %F"), ["code", "%F"]);
        assert_eq!(exec_argv("code %F"), ["code"]);
        assert_eq!(split_exec("\"/opt/My App/run\" --flag \"a b\""), ["/opt/My App/run", "--flag", "a b"]);
        assert_eq!(split_exec("sh -c 'echo hi'"), ["sh", "-c", "echo hi"]);
        assert_eq!(exec_argv("env FOO=1 /bin/app %U"), ["env", "FOO=1", "/bin/app"]);
    }

    #[test]
    fn exec_field_codes_carry_each_document_literally() {
        let files = [
            PathBuf::from("/tmp/النيل $HOME; report.pdf"),
            PathBuf::from("/tmp/-leading space.txt"),
        ];
        assert_eq!(
            exec_argv_with("viewer %f", &files),
            [
                "viewer",
                "/tmp/النيل $HOME; report.pdf",
                "/tmp/-leading space.txt"
            ]
        );
        assert_eq!(
            exec_argv_with("viewer %F --wait", &files),
            [
                "viewer",
                "/tmp/النيل $HOME; report.pdf",
                "/tmp/-leading space.txt",
                "--wait"
            ]
        );
        // An entry without file field codes still receives the selected documents.
        assert_eq!(
            exec_argv_with("viewer --new", &files),
            ["viewer", "--new", "/tmp/النيل $HOME; report.pdf", "/tmp/-leading space.txt"]
        );
        assert_eq!(exec_argv_with("viewer %U", &[]), ["viewer"]);
    }

    #[test]
    fn launcher_documents_are_option_safe_without_changing_absolute_paths() {
        assert_eq!(
            document_for_launcher(Path::new("/tmp/report.pdf")),
            PathBuf::from("/tmp/report.pdf")
        );
        assert_eq!(document_for_launcher(Path::new("--args")), PathBuf::from("./--args"));
        assert_eq!(
            document_for_launcher(Path::new("-leading name.txt")),
            PathBuf::from("./-leading name.txt")
        );
        assert_eq!(
            document_for_launcher(Path::new("./already.txt")),
            PathBuf::from("./already.txt")
        );
        assert_eq!(
            document_for_launcher(Path::new("folder/file.txt")),
            PathBuf::from("./folder/file.txt")
        );
        assert_eq!(document_for_launcher(Path::new("")), PathBuf::new());
    }

    #[test]
    fn an_exec_without_a_program_never_returns_documents_as_its_argv() {
        let files = [PathBuf::from("/tmp/report.pdf")];
        assert!(exec_argv_with("", &files).is_empty());
        assert!(exec_argv_with("%U", &files).is_empty());
        assert!(exec_argv_with(" %f ", &files).is_empty());
        assert_eq!(
            exec_argv_with("viewer %F", &files),
            ["viewer", "/tmp/report.pdf"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_gio_with_an_empty_exec_never_executes_a_document() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let document_marker = directory.path().join("document-ran.txt");
        let document = directory.path().join("--args");
        std::fs::write(
            &document,
            format!("#!/bin/sh\nprintf ran > '{}'\nexit 0\n", document_marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&document, std::fs::Permissions::from_mode(0o755)).unwrap();

        let gio_arguments = directory.path().join("gio-arguments.txt");
        let gio = directory.path().join("gio");
        std::fs::write(
            &gio,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
                gio_arguments.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gio, std::fs::Permissions::from_mode(0o755)).unwrap();

        let desktop = directory.path().join("fixture.desktop");
        std::fs::write(&desktop, "[Desktop Entry]\nName=Fixture\nExec=\n").unwrap();
        let entry = AppEntry {
            id: "fixture".into(),
            name: "Fixture".into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: String::new(),
            icon: String::new(),
            path: desktop.to_string_lossy().into_owned(),
            settings_topics: Vec::new(),
            terminal: false,
        };
        let files = [document.clone(), PathBuf::from("--args-relative")];
        let error = launch_xdg(&entry, &files, &gio, Path::new("gtk-launch-fixture"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("has no command to run"), "{error}");
        assert!(
            !document_marker.exists(),
            "a document must never become the fallback program"
        );
        let received = std::fs::read_to_string(&gio_arguments).unwrap();
        let received: Vec<&str> = received.lines().collect();
        assert_eq!(received[0], "launch");
        assert_eq!(received[1], desktop.to_str().unwrap());
        assert_eq!(received[2], document.to_str().unwrap());
        assert_eq!(received[3], "./--args-relative");
    }

    #[test]
    fn launch_without_a_command_reports_it() {
        let empty = entry("", "", "", "", &[]);
        assert!(launch(&empty, &[]).is_err());
        let field_codes_only = AppEntry { exec: "%U".to_string(), ..entry("", "Nothing", "", "", &[]) };
        assert!(launch(&field_codes_only, &[]).is_err());
    }
}

#[cfg(test)]
mod usage_cache_tests {
    use super::*;
    use std::fs::FileTimes;

    fn entries() -> Vec<AppEntry> {
        ["Alpha", "Zulu"]
            .into_iter()
            .map(|name| AppEntry {
                id: name.to_lowercase(),
                name: name.into(),
                generic: String::new(),
                comment: String::new(),
                keywords: vec![],
                exec: name.into(),
                icon: String::new(),
                path: String::new(),
                settings_topics: Vec::new(),
                terminal: false,
            })
            .collect()
    }

    #[test]
    fn usage_is_parsed_once_and_internal_external_writes_produce_fresh_immutable_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        record_launch_at(&path, "zulu").unwrap();
        let mut cache = UsageCache::new(&path);
        let first = cache.snapshot();
        let entries = entries();
        assert_eq!(first.rank("", &entries, 10)[0].id, "zulu");
        for _ in 0..100 {
            let next = cache.snapshot();
            assert_eq!(next.revision(), first.revision());
            assert_eq!(next.recent(&entries, 10)[0].0.id, "zulu");
        }
        assert_eq!(cache.content_reads(), 1);
        cache.record_launch("alpha").unwrap();
        cache.record_launch("alpha").unwrap();
        let second = cache.snapshot();
        assert_ne!(first.revision(), second.revision());
        assert_eq!(second.rank("", &entries, 10)[0].id, "alpha");
        assert_eq!(first.rank("", &entries, 10)[0].id, "zulu");
        record_launch_at(&path, "zulu").unwrap();
        record_launch_at(&path, "zulu").unwrap();
        record_launch_at(&path, "zulu").unwrap();
        assert_eq!(cache.snapshot().rank("", &entries, 10)[0].id, "zulu");
    }

    #[test]
    fn usage_replacement_deletion_malformed_data_and_permissions_do_not_retain_old_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let entries = entries();
        fs::write(&path, r#"{"zulu":{"count":8,"last":1.0}}"#).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut cache = UsageCache::new(&path);
        assert_eq!(cache.snapshot().rank("", &entries, 10)[0].id, "zulu");
        let replacement = path.with_extension("new");
        fs::write(&replacement, r#"{"alpha":{"count":8,"last":1.0}}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(cache.snapshot().rank("", &entries, 10)[0].id, "alpha");
        fs::write(&path, "{broken").unwrap();
        assert!(cache.snapshot().recent(&entries, 10).is_empty());
        let reads = cache.content_reads();
        cache.snapshot();
        assert_eq!(cache.content_reads(), reads);
        fs::remove_file(&path).unwrap();
        assert!(cache.snapshot().recent(&entries, 10).is_empty());
        record_launch_at(&path, "zulu").unwrap();
        assert_eq!(cache.snapshot().rank("", &entries, 10)[0].id, "zulu");
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0)).unwrap();
        if fs::read(&path).is_err() {
            assert!(cache.snapshot().recent(&entries, 10).is_empty());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(cache.snapshot().rank("", &entries, 10)[0].id, "zulu");
    }
}
