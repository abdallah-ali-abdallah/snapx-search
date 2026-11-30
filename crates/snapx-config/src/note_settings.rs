//! Note sources in the shared settings object: Obsidian vaults and the Joplin database.
//!
//! ```json
//! "notes": {
//!   "obsidian_vaults": ["/home/me/Notes"],
//!   "joplin": {"enabled": true, "database": "/home/me/.config/joplin-desktop/database.sqlite"},
//!   "joplin_ocr": true
//! }
//! ```

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::paths;

pub const ROOT: &str = "joplin://notes";

/// A Joplin profile folder is as good a choice as its `database.sqlite` file.
pub fn database_file(database: &Path) -> PathBuf {
    if database.is_dir() {
        let inside = database.join("database.sqlite");
        if inside.is_file() {
            return inside;
        }
    }
    database.to_path_buf()
}

/// Where Joplin keeps its profile database, for the usual and the Flatpak installs.
pub fn detect_database() -> Option<PathBuf> {
    let home = paths::home();
    let config = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|path| path.starts_with('/'))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut candidates = vec![
        config.join("joplin-desktop/database.sqlite"),
        home.join(".config/joplin-desktop/database.sqlite"),
        home.join(".var/app/net.cozic.joplin_desktop/config/joplin-desktop/database.sqlite"),
    ];
    // Joplin Desktop is an Electron app: on macOS its profile lives under Application Support.
    #[cfg(target_os = "macos")]
    {
        candidates.push(home.join("Library/Application Support/Joplin/database.sqlite"));
        candidates.push(home.join("Library/Application Support/joplin-desktop/database.sqlite"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

pub fn object(settings: &Value) -> Option<&Value> {
    settings.get("notes").filter(|value| value.is_object())
}

pub fn vaults(settings: &Value) -> Vec<String> {
    object(settings)
        .and_then(|notes| notes.get("obsidian_vaults"))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn joplin_enabled(settings: &Value) -> bool {
    object(settings)
        .and_then(|notes| notes.get("joplin"))
        .and_then(|joplin| joplin.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn joplin_database(settings: &Value) -> Option<String> {
    object(settings)
        .and_then(|notes| notes.get("joplin"))
        .and_then(|joplin| joplin.get("database"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

pub fn joplin_ocr(settings: &Value) -> bool {
    object(settings).and_then(|notes| notes.get("joplin_ocr")).and_then(Value::as_bool).unwrap_or(true)
}

pub fn enabled(settings: &Value) -> bool {
    !vaults(settings).is_empty() || (joplin_enabled(settings) && joplin_database(settings).is_some())
}

/// Roots the search server adds to its scope: vaults are real folders, Joplin is a virtual root.
pub fn search_roots(settings: &Value) -> Vec<String> {
    let mut roots = vaults(settings);
    if joplin_enabled(settings) && joplin_database(settings).is_some() {
        roots.push(ROOT.to_string());
    }
    roots
}

/// The `notes` object a save writes. Paths are made absolute and tidy; a relative one is an error.
pub fn parse(vaults_text: &str, joplin_enabled: bool, database: &str, ocr: bool) -> Result<Map<String, Value>, String> {
    let mut paths = Vec::new();
    for line in vaults_text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let path = absolute(line)?;
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let database = database.trim();
    let database = if joplin_enabled && !database.is_empty() { Some(resolve_database(&absolute(database)?)?) } else { None };
    if joplin_enabled && database.is_none() {
        return Err("Choose Joplin’s database.sqlite before enabling Joplin notes.".into());
    }
    let notes = serde_json::json!({
        "obsidian_vaults": paths,
        "joplin": {"enabled": joplin_enabled, "database": database},
        "joplin_ocr": ocr,
    });
    Ok(Map::from_iter([("notes".to_string(), notes)]))
}

/// Accept a Joplin profile folder as well as its database file, and say clearly when neither exists.
pub fn resolve_database(path: &str) -> Result<String, String> {
    let path = database_file(Path::new(path));
    if !path.is_file() {
        return Err(format!("Joplin database not found: {}", path.display()));
    }
    Ok(path.to_string_lossy().into_owned())
}

fn absolute(path: &str) -> Result<String, String> {
    let path = paths::expand(path);
    if !path.is_absolute() {
        return Err(format!("Use an absolute or ~/ path: {path:?}"));
    }
    Ok(paths::standardize(&path).to_string_lossy().into_owned())
}

/// Check the shape another writer may have left, so a malformed notes object is reported instead of ignored.
pub fn validate(settings: &Value) -> Result<(), String> {
    let Some(notes) = settings.get("notes") else { return Ok(()) };
    let Some(object) = notes.as_object() else { return Err("Setting notes must be an object".into()) };
    if let Some(vaults) = object.get("obsidian_vaults") {
        if !vaults.as_array().is_some_and(|items| items.iter().all(Value::is_string)) {
            return Err("Setting notes.obsidian_vaults must be a list of paths".into());
        }
    }
    if let Some(joplin) = object.get("joplin") {
        if !joplin.is_object() {
            return Err("Setting notes.joplin must be an object".into());
        }
        if joplin.get("enabled").is_some_and(|value| !value.is_boolean()) {
            return Err("Setting notes.joplin.enabled must be true or false".into());
        }
        if let Some(database) = joplin.get("database") {
            // Saving a disabled Joplin source serializes its absent path as JSON null.
            let unset = database.is_null() && !joplin_enabled(settings);
            if !database.is_string() && !unset {
                return Err("Setting notes.joplin.database must be a path".into());
            }
        }
    }
    if object.get("joplin_ocr").is_some_and(|value| !value.is_boolean()) {
        return Err("Setting notes.joplin_ocr must be true or false".into());
    }
    Ok(())
}

/// Vaults the installed Obsidian knows about, across the native and Flatpak config folders.
pub fn detect_obsidian_vaults() -> Vec<String> {
    let home = paths::home();
    let config = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|path| path.starts_with('/'))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut files = vec![
        config.join("obsidian/obsidian.json"),
        home.join(".config/obsidian/obsidian.json"),
        home.join(".var/app/md.obsidian.Obsidian/config/obsidian/obsidian.json"),
    ];
    // Obsidian's macOS app data lives in Application Support.
    #[cfg(target_os = "macos")]
    files.push(home.join("Library/Application Support/obsidian/obsidian.json"));
    let mut found = Vec::new();
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else { continue };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else { continue };
        let Some(vaults) = value.get("vaults").and_then(Value::as_object) else { continue };
        for vault in vaults.values() {
            let Some(path) = vault.get("path").and_then(Value::as_str) else { continue };
            if Path::new(path).is_dir() && !found.iter().any(|known| known == path) {
                found.push(path.to_string());
            }
        }
    }
    found.sort();
    found
}

pub fn detect_joplin_database() -> Option<String> {
    detect_database().map(|path| path.to_string_lossy().into_owned())
}

/// The sources the tracker counts, by display name and index root. No file or database is read here.
pub fn tracker_sources(settings: &Value) -> Vec<(String, String)> {
    let mut sources: Vec<(String, String)> = vaults(settings)
        .into_iter()
        .map(|vault| {
            let label = Path::new(&vault).file_name().and_then(|name| name.to_str())
                .filter(|name| !name.is_empty()).unwrap_or("Obsidian").to_string();
            (label, vault)
        })
        .collect();
    if joplin_enabled(settings) && joplin_database(settings).is_some() {
        sources.push(("Joplin".into(), ROOT.into()));
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paths_and_rejects_relative_ones() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("joplin-desktop");
        std::fs::create_dir_all(&profile).unwrap();
        let database = profile.join("database.sqlite");
        std::fs::write(&database, b"not opened here").unwrap();
        let value = Value::Object(parse("/a/../b\n/b\n", true, profile.to_str().unwrap(), false).unwrap());
        assert_eq!(vaults(&value), ["/b"]);
        assert!(joplin_enabled(&value));
        assert_eq!(joplin_database(&value).as_deref(), database.to_str());
        assert_eq!(search_roots(&value), ["/b", ROOT]);
        assert_eq!(tracker_sources(&value), [("b".to_string(), "/b".to_string()), ("Joplin".to_string(), ROOT.to_string())]);
        assert!(parse("relative", false, "", true).is_err());
        assert!(parse("", true, "", true).is_err());
        assert!(parse("", true, dir.path().to_str().unwrap(), true).is_err(), "a folder without database.sqlite is an error");
        let value = Value::Object(parse("", false, "", true).unwrap());
        validate(&value).unwrap();
        assert!(search_roots(&value).is_empty());
        assert!(!enabled(&value));
    }

    #[test]
    fn validation_fails_closed_on_bad_shapes() {
        assert!(validate(&serde_json::json!({"notes": {"joplin": {"enabled": "yes"}}})).is_err());
        assert!(validate(&serde_json::json!({"notes": {"obsidian_vaults": [1]}})).is_err());
        assert!(validate(&serde_json::json!({"notes": {"joplin": {"enabled": true, "database": "/x"}}})).is_ok());
        for notes in [
            serde_json::json!([]),
            serde_json::json!({"joplin": []}),
            serde_json::json!({"joplin":{"database":42}}),
            serde_json::json!({"joplin":{"enabled":true,"database":null}}),
            serde_json::json!({"joplin_ocr":"yes"}),
        ] {
            assert!(validate(&serde_json::json!({"notes":notes})).is_err());
        }
        assert!(validate(&serde_json::json!({})).is_ok());
        assert!(validate(&serde_json::json!({"notes":{}})).is_ok());
    }

    #[test]
    fn disabled_and_incomplete_note_sources_do_not_expand_search_scope() {
        for settings in [
            serde_json::json!({}),
            serde_json::json!({"notes": []}),
            serde_json::json!({"notes":{"joplin":{"enabled":true,"database":" "}}}),
            serde_json::json!({"notes":{"joplin":{"enabled":false,"database":"/database.sqlite"}}}),
        ] {
            assert!(!enabled(&settings));
            assert!(search_roots(&settings).is_empty());
            assert!(tracker_sources(&settings).is_empty());
            assert!(joplin_ocr(&settings));
        }
        let settings = serde_json::json!({"notes":{"obsidian_vaults":["/",17],"joplin_ocr":false}});
        assert!(enabled(&settings));
        assert!(!joplin_ocr(&settings));
        assert_eq!(vaults(&settings), ["/"]);
        assert_eq!(tracker_sources(&settings), [("Obsidian".to_string(), "/".to_string())]);
    }
}
