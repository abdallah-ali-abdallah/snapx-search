//! Atomic updates to the shared Snapx settings object.
use std::{fs::{self, OpenOptions}, io::{self, Write}, os::fd::AsRawFd, os::unix::fs::{OpenOptionsExt, PermissionsExt}, path::Path};
use serde_json::{Map, Value};

pub fn update(path: &Path, changes: Map<String, Value>) -> Result<(), Box<dyn std::error::Error>> {
    update_checked(path, changes, |_| Ok(()))
}

pub fn update_checked(path: &Path, changes: Map<String, Value>, validate: impl FnOnce(&Value) -> Result<(), Box<dyn std::error::Error>>) -> Result<(), Box<dyn std::error::Error>> {
    update_nested_checked(path, changes, &[], validate)
}

/// Merge selected nested objects under the same lock as the ordinary update.
/// Other top-level values retain the existing replacement semantics.
pub fn update_nested_checked(path: &Path, changes: Map<String, Value>, nested: &[&str], validate: impl FnOnce(&Value) -> Result<(), Box<dyn std::error::Error>>) -> Result<(), Box<dyn std::error::Error>> {
    update_nested_with(path, nested, |_| Ok(Some(changes)), validate)
}

/// Choose the patch from the settings read under the write lock. Returning
/// `None` leaves the file untouched, including its modification time.
pub(crate) fn update_nested_with<T>(
    path: &Path,
    nested: &[&str],
    changes: impl FnOnce(&Value) -> Result<Option<Map<String, Value>>, Box<dyn std::error::Error>>,
    validate: impl FnOnce(&Value) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    let parent = path.parent().ok_or("Settings path has no parent")?;
    fs::create_dir_all(parent)?;
    // Both the GTK and legacy Python writers use this stable sibling lock.
    let lock = OpenOptions::new().create(true).read(true).write(true).mode(0o600).open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(io::Error::last_os_error().into()); }
    let mut current: Value = match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(error) => return Err(error.into()),
    };
    if !current.is_object() { return Err("Settings must contain a JSON object".into()); }
    let Some(changes) = changes(&current)? else { return validate(&current) };
    let object = current.as_object_mut().expect("settings object checked above");
    for (key, value) in changes {
        if nested.contains(&key.as_str()) {
            merge_value(object.entry(key).or_insert(Value::Null), value);
        } else { object.insert(key, value); }
    }
    // Retire the former chat-model settings only in the main settings file.
    if path.file_name().is_some_and(|name| name == "settings.json") {
        for key in ["answer_endpoint", "answer_model", "emoji_endpoint", "emoji_model", "agentic_search", "web_search"] {
            object.remove(key);
        }
    }
    let validated = validate(&current)?;
    let bytes = serde_json::to_vec_pretty(&current)?;
    let temp_path = parent.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp_path)?;
        if let Ok(metadata) = fs::metadata(path) { file.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & 0o777))?; }
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temp_path); }
    result?;
    Ok(validated)
}

fn merge_value(target: &mut Value, incoming: Value) {
    match (target, incoming) {
        (Value::Object(current), Value::Object(next)) if !next.contains_key("kind") || current.get("kind") == next.get("kind") => {
            for (key, value) in next { merge_value(current.entry(key).or_insert(Value::Null), value); }
        }
        (target, next) => *target = next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_decision_merge_preserves_future_and_concurrent_fields_without_merging_notes() {
        let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"decision":{"future":true,"api":{"future_transport":3,"model":"old"}},"notes":{"old":true}}"#).unwrap();
        let threads: Vec<_> = (0..8).map(|n| { let path = path.clone(); std::thread::spawn(move || {
            let changes = serde_json::json!({"decision":{"policy":{format!("future_{n}"):n}}}).as_object().unwrap().clone();
            update_nested_checked(&path, changes, &["decision"], |_| Ok(())).unwrap();
        }) }).collect();
        for thread in threads { thread.join().unwrap(); }
        let changes = serde_json::json!({"decision":{"api":{"model":"new"}},"notes":{"new":true}}).as_object().unwrap().clone();
        update_nested_checked(&path, changes, &["decision"], |_| Ok(())).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["decision"]["future"], true); assert_eq!(saved["decision"]["api"]["future_transport"], 3);
        assert_eq!(saved["decision"]["api"]["model"], "new"); assert_eq!(saved["notes"], serde_json::json!({"new":true}));
        for n in 0..8 { assert_eq!(saved["decision"]["policy"][format!("future_{n}")], n); }
    }
    #[test]
    fn preserves_other_fields_and_rejects_invalid_existing_data() {
        let dir = tempfile::tempdir().unwrap(); let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"roots":["/docs"],"unknown":true}"#).unwrap();
        let changes = serde_json::json!({"launcher_appearance":"light"}).as_object().unwrap().clone();
        update(&file, changes.clone()).unwrap();
        let result: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(result["roots"][0], "/docs"); assert_eq!(result["unknown"], true); assert_eq!(result["launcher_appearance"], "light");
        for broken in ["{invalid", "[]"] {
            fs::write(&file, broken).unwrap();
            assert!(update(&file, changes.clone()).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), broken);
        }
    }
    #[test]
    fn retired_agent_and_emoji_chat_settings_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"roots":["/docs"],"answer_endpoint":"http://127.0.0.1:8080/v1","answer_model":"local","agentic_search":{"enabled":true},"web_search":{"brave_api_key":"secret"}}"#).unwrap();
        update(&file, Map::new()).unwrap();
        let value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(value["roots"][0], "/docs");
        for key in ["agentic_search", "web_search", "answer_endpoint", "answer_model", "emoji_endpoint", "emoji_model"] {
            assert!(value.get(key).is_none(), "{key} should be retired");
        }
    }

    #[test]
    fn clipboard_update_preserves_other_valid_controls() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clipboard.json");
        fs::write(&file, r#"{"enabled":true,"capture_images":false,"capture_files":true,"max_entries":42,"max_age_days":7,"exclude_text":[" spaced ","line\nbreak",""]}"#).unwrap();
        let changes = serde_json::json!({"capture_images":true}).as_object().unwrap().clone();
        update_checked(&file, changes, |value| {
            serde_json::from_value::<crate::clipboard::ClipboardConfig>(value.clone())?;
            Ok(())
        }).unwrap();
        let value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(value["enabled"], true);
        assert_eq!(value["capture_images"], true);
        assert_eq!(value["capture_files"], true);
        assert_eq!(value["max_entries"], 42);
        assert_eq!(value["max_age_days"], 7);
        assert_eq!(value["exclude_text"], serde_json::json!([" spaced ", "line\nbreak", ""]));
    }

    #[test]
    fn validation_failure_keeps_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clipboard.json");
        let original = r#"{"enabled":true,"future":1}"#;
        fs::write(&file, original).unwrap();
        let changes = serde_json::json!({"enabled":false}).as_object().unwrap().clone();
        let result = update_checked(&file, changes, |value| {
            serde_json::from_value::<crate::clipboard::ClipboardConfig>(value.clone())?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), original);
    }

    #[test]
    fn concurrent_writers_merge_without_lost_fields() {
        let dir = tempfile::tempdir().unwrap(); let file = dir.path().join("settings.json");
        let threads: Vec<_> = (0..12).map(|n| { let path = file.clone(); std::thread::spawn(move || {
            let mut changes = Map::new(); changes.insert(format!("field{n}"), Value::from(n)); update(&path, changes).unwrap();
        }) }).collect();
        for thread in threads { thread.join().unwrap(); }
        let value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        for n in 0..12 { assert_eq!(value[format!("field{n}")], n); }
    }

    #[test]
    fn new_settings_are_private_and_updates_keep_permissions_and_foreign_fields() {
        let dir = tempfile::tempdir().unwrap(); let file = dir.path().join("nested/settings.json");
        update(&file, serde_json::json!({"emoji_endpoint":"http://127.0.0.1:1", "answer_endpoint":"legacy", "future":{"value":3}}).as_object().unwrap().clone()).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        update(&file, Map::new()).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
        let value: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(value.get("emoji_endpoint").is_none());
        assert_eq!(value["future"]["value"], 3);
        assert!(value.get("answer_endpoint").is_none());
        assert!(fs::read_dir(file.parent().unwrap()).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        let other = dir.path().join("clipboard.json");
        update(&other, serde_json::json!({"answer_model":"owned by another client"}).as_object().unwrap().clone()).unwrap();
        let value: Value = serde_json::from_slice(&fs::read(other).unwrap()).unwrap();
        assert_eq!(value["answer_model"], "owned by another client");
    }
}
