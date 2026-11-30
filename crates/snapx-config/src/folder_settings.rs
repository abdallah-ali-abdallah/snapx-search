//! Validation and argument construction for explicit indexing passes.
use std::path::Path;
use serde_json::{Map, Value};

use crate::note_settings;

pub const FIELDS: [&str; 5] = ["roots", "excluded_folders", "excluded_types", "code_roots", "code_excluded"];
pub fn read(path: &Path) -> Result<Value, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({})),
        Err(error) => return Err(format!("Cannot read settings: {error}")),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| format!("Invalid settings: {error}"))?;
    validate(&value)?;
    Ok(value)
}

pub(crate) fn validate(value: &Value) -> Result<(), String> {
    if !value.is_object() { return Err("Settings must contain a JSON object".into()); }
    for key in FIELDS {
        if let Some(value) = value.get(key) {
            if !value.as_array().is_some_and(|items| items.iter().all(Value::is_string)) {
                return Err(format!("Setting {key} must be a list of strings"));
            }
        }
    }
    for key in ["launcher_auto_index", "index_on_battery", "index_on_power_saver"] {
        if value.get(key).is_some_and(|v| !v.is_boolean()) { return Err(format!("Setting {key} must be true or false")); }
    }
    note_settings::validate(value)
}

pub fn parse(inputs: [&str; 5]) -> Result<Map<String, Value>, String> {
    let mut result = Map::new();
    for (i, key) in FIELDS.iter().enumerate() {
        let mut entries = Vec::new();
        for line in inputs[i].lines().map(str::trim).filter(|line| !line.is_empty()) {
            let value = if *key == "excluded_types" {
                let ext = line.trim_start_matches('.').to_ascii_lowercase();
                if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { return Err(format!("Invalid extension: {line}")); }
                ext
            } else {
                let path = crate::paths::expand(line);
                if !path.is_absolute() { return Err(format!("Use an absolute or ~/ path: {line}")); }
                crate::paths::standardize(&path).to_string_lossy().into_owned()
            };
            if !entries.contains(&value) { entries.push(value); }
        }
        result.insert((*key).into(), serde_json::json!(entries));
    }
    Ok(result)
}

pub fn args(settings: &Value, index: &Path) -> Result<Vec<String>, String> {
    let list = |key: &str| -> Vec<String> { settings.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default() };
    let mut roots = list("roots"); let code_roots = list("code_roots");
    for root in crate::macos_sources::onedrive_roots(settings) {
        if !roots.contains(&root) { roots.push(root); }
    }
    let vaults = note_settings::vaults(settings);
    for vault in &vaults {
        if !roots.contains(vault) { roots.push(vault.clone()); }
    }
    let joplin = note_settings::joplin_enabled(settings)
        .then(|| note_settings::joplin_database(settings))
        .flatten();
    if roots.is_empty() && code_roots.is_empty() && joplin.is_none() {
        return Err("Add at least one folder or note source before indexing".into());
    }
    let mut args = vec!["index-service".into(), "--index".into(), index.to_string_lossy().into_owned(), "--backfill".into(), "--linger".into(), "0".into()];
    for (key, flag) in [("excluded_folders", "--exclude"), ("excluded_types", "--exclude-ext"), ("code_roots", "--code-root"), ("code_excluded", "--code-exclude")] {
        for item in list(key) { args.push(flag.into()); args.push(item); }
    }
    for vault in &vaults {
        args.push("--obsidian-vault".into()); args.push(vault.clone());
    }
    if let Some(database) = &joplin {
        args.push("--joplin-db".into()); args.push(database.clone());
        if !note_settings::joplin_ocr(settings) { args.push("--no-joplin-ocr".into()); }
    }
    args.extend(roots); Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_normalizes_without_requiring_drive_online() {
        let fields = parse(["/a/../b\n/b\n", "/b/tmp", ".PDF\ntxt\n", "/code", ""]).unwrap();
        assert_eq!(fields["roots"], serde_json::json!(["/b"])); assert_eq!(fields["excluded_types"], serde_json::json!(["pdf", "txt"]));
        assert!(parse(["relative", "", "", "", ""]).is_err()); assert!(parse(["/a", "", "../../etc", "", ""]).is_err());
        let built = args(&Value::Object(fields), Path::new("/index")).unwrap();
        assert!(!built.contains(&"--prune".to_string())); assert!(built.contains(&"--code-root".to_string()));

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("joplin.sqlite");
        // Argument construction validates the path without reading the database contents.
        std::fs::File::create(&database).unwrap();
        let notes = super::note_settings::parse("/notes", true, database.to_str().unwrap(), false).unwrap();
        let with_notes = Value::Object(Map::from_iter([("roots".to_string(), serde_json::json!([])), ("notes".to_string(), notes["notes"].clone())]));
        let built = args(&with_notes, Path::new("/index")).unwrap();
        assert!(built.contains(&"/notes".to_string()));
        assert!(built.iter().any(|arg| arg == "--obsidian-vault"));
        let joplin_arg = built.iter().position(|arg| arg == "--joplin-db").unwrap();
        assert_eq!(built[joplin_arg + 1], database.to_str().unwrap());
        assert!(built.iter().any(|arg| arg == "--no-joplin-ocr"));
    }
    #[test]
    fn malformed_files_are_not_treated_as_empty_configuration() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("settings.json");
        assert!(read(&path).is_ok());
        for data in ["{broken", "[]", r#"{"roots":"/a"}"#, r#"{"roots":[1]}"#, r#"{"index_on_battery":"yes"}"#] { std::fs::write(&path, data).unwrap(); assert!(read(&path).is_err()); }
    }
}
