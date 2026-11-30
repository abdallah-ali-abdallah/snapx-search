//! First-run setup state, migration and locked persistence.
//!
//! Opening setup is a foreground, additive action. A draft lives in the UI;
//! only Defer and Finish write this small state object. Model bytes, download
//! jobs and folder drafts never belong in settings.json.

use std::{path::Path, time::{SystemTime, UNIX_EPOCH}};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::{folder_settings, note_settings, settings_store};

pub const SCHEMA_VERSION: u32 = 1;
pub const FLOW_REVISION: u32 = 2;
const EXPLICIT_MACOS_SHORTCUT_REVISION: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStatus {
    #[default]
    NotStarted,
    Deferred,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupRecord {
    pub status: SetupStatus,
    pub flow_revision: u32,
}

impl SetupRecord {
    /// Read new state or recognize a pre-upgrade installation. Invalid new
    /// state is NotStarted but does not trigger replacement of the user's file.
    pub fn from_settings(settings: &Value) -> Self {
        let Some(setup) = settings.get("setup") else {
            return Self { status: if configured_before_setup(settings) { SetupStatus::Complete } else { SetupStatus::NotStarted }, flow_revision: FLOW_REVISION };
        };
        let status = match setup.get("status").and_then(Value::as_str) {
            Some("deferred") => SetupStatus::Deferred,
            Some("complete") => SetupStatus::Complete,
            _ => SetupStatus::NotStarted,
        };
        Self { status, flow_revision: setup.get("flow_revision").and_then(Value::as_u64).unwrap_or(FLOW_REVISION as u64) as u32 }
    }

    pub fn should_show_first_run(&self) -> bool { self.status == SetupStatus::NotStarted }

    pub fn can_register_shortcut(&self) -> bool { self.status == SetupStatus::Complete }

    pub fn restore_macos_shortcut(settings: &Value) -> bool {
        settings.get("macos_hotkey_enabled").and_then(Value::as_bool).unwrap_or_else(|| {
            let setup = Self::from_settings(settings);
            settings.get("hotkey").and_then(Value::as_str).is_some()
                || (settings.is_object() && setup.can_register_shortcut()
                    && (settings.get("setup").is_none() || setup.flow_revision < EXPLICIT_MACOS_SHORTCUT_REVISION))
        })
    }

    /// An explicit user decision, not an automatic upgrade/re-prompt hook.
    pub fn save(path: &Path, status: SetupStatus) -> Result<(), String> {
        settings_store::update_nested_with(
            path,
            &["setup"],
            |current| {
                folder_settings::validate(current)?;
                if status == SetupStatus::Deferred && !Self::from_settings(current).should_show_first_run() {
                    return Ok(None);
                }
                Ok(Some(Map::from_iter([("setup".into(), marker(status)?)])))
            },
            |_| Ok(()),
        ).map_err(|error| error.to_string())
    }

    /// Save the wizard's settings and completion marker in one replacement.
    /// Return the validated configuration from that same write for live reload.
    pub fn complete<T>(
        path: &Path,
        original: &Value,
        mut changes: Map<String, Value>,
        read_committed: impl FnOnce(&Value) -> Result<T, String>,
    ) -> Result<T, String> {
        changes.insert("setup".into(), marker(SetupStatus::Complete)?);
        settings_store::update_nested_with(
            path,
            &["setup", "decision", "ocr", "faces"],
            |current| {
                folder_settings::validate(current)?;
                // Note sources also contribute to the draft's indexing scope.
                for key in changes.keys().map(String::as_str).chain(["notes"]) {
                    if original.get(key) != current.get(key) {
                        return Err(format!("Settings changed elsewhere while setup was open ({key}). Reopen setup to use the latest settings. Nothing was overwritten.").into());
                    }
                }
                if cfg!(target_os = "macos") && current.get("macos_hotkey_enabled").is_none()
                    && Self::restore_macos_shortcut(current)
                {
                    changes.insert("macos_hotkey_enabled".into(), Value::Bool(true));
                }
                Ok(Some(changes))
            },
            |merged| {
                folder_settings::validate(merged)?;
                Ok(read_committed(merged)?)
            },
        ).map_err(|error| error.to_string())
    }
}

fn marker(status: SetupStatus) -> Result<Value, String> {
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|error| error.to_string())?.as_secs();
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "flow_revision": FLOW_REVISION,
        "status": status,
        "updated_at_unix": timestamp,
    }))
}

fn nonempty_paths(settings: &Value, key: &str) -> bool {
    settings.get(key).and_then(Value::as_array).is_some_and(|values| values.iter().any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())))
}

/// Legacy onboarded, configured scope or an already configured helper/model
/// means this is not a fresh install. Merely choosing an unrelated launcher
/// language does not suppress first-run setup.
fn configured_before_setup(settings: &Value) -> bool {
    !settings.is_object()
        || settings.get("onboarded").and_then(Value::as_bool) == Some(true)
        || nonempty_paths(settings, "roots")
        || nonempty_paths(settings, "code_roots")
        || note_settings::enabled(settings)
        || settings.get("faces").and_then(|v| v.get("enabled")).and_then(Value::as_bool) == Some(true)
        || settings.get("decision").and_then(|v| v.get("enabled")).and_then(Value::as_bool) == Some(true)
        || settings.get("embedding_source").and_then(Value::as_str).is_some()
        || settings.get("embedding_endpoint").and_then(Value::as_str).is_some()
        || settings.get("embedding_model_directory").and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty())
        || settings.get("ocr").and_then(|v| v.get("helper_path")).and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unconfigured_new_objects_need_first_run() {
        assert!(SetupRecord::from_settings(&json!({})).should_show_first_run());
        for value in [
            json!({"setup":{"status":"complete","flow_revision":1}}),
            json!({"setup":{"status":"deferred","flow_revision":1}}),
            json!({"setup":{"status":"complete","flow_revision":99}}),
            json!({"onboarded":true}), json!({"roots":["/documents"]}),
            json!({"code_roots":["/projects"]}),
            json!({"notes":{"obsidian_vaults":["/vault"]}}),
            json!({"embedding_source":"local"}),
            json!({"ocr":{"helper_path":"/tools/ocr"}}),
            Value::Null,
        ] {
            assert!(!SetupRecord::from_settings(&value).should_show_first_run(), "{value}");
        }
        assert!(SetupRecord::from_settings(&json!({"launcher_language":"ar"})).should_show_first_run());
    }

    #[test]
    fn deferred_and_complete_are_explicit_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"future":{"keep":true},"roots":["/documents"],"excluded_types":["pdf"]}"#).unwrap();
        // An old configured installation is migrated on read, not overwritten on open.
        let before = std::fs::read(&path).unwrap();
        assert_eq!(SetupRecord::from_settings(&folder_settings::read(&path).unwrap()).status, SetupStatus::Complete);
        SetupRecord::save(&path, SetupStatus::Complete).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["setup"]["status"], "complete");
        assert_eq!(saved["roots"], json!(["/documents"]));
        assert_eq!(saved["future"], json!({"keep":true}));
        assert_eq!(saved["excluded_types"], json!(["pdf"]));
        assert!(saved["setup"]["updated_at_unix"].as_u64().unwrap() > 0);
        assert!(std::fs::read(&path).unwrap().len() >= before.len());

        let deferred = tempfile::tempdir().unwrap();
        let path = deferred.path().join("settings.json");
        SetupRecord::save(&path, SetupStatus::Deferred).unwrap();
        assert_eq!(SetupRecord::from_settings(&folder_settings::read(&path).unwrap()).status, SetupStatus::Deferred);
    }

    #[test]
    fn malformed_settings_are_never_replaced() {
        for raw in ["{bad", "[]", r#"{"roots":false}"#] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            std::fs::write(&path, raw).unwrap();
            assert!(SetupRecord::save(&path, SetupStatus::Deferred).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn completion_preserves_unrelated_edits_and_nested_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = json!({
            "setup": {"status": "deferred", "future": true},
            "decision": {"api": {"future_transport": 3, "model": "old"}},
        });
        std::fs::write(&path, original.to_string()).unwrap();
        settings_store::update(&path, Map::from_iter([("launcher_appearance".into(), json!("light"))])).unwrap();
        let changes = json!({"roots": ["/documents"], "decision": {"api": {"model": "new"}}});
        let saved = SetupRecord::complete(&path, &original, changes.as_object().unwrap().clone(), |value| Ok(value.clone())).unwrap();
        assert_eq!(folder_settings::read(&path).unwrap(), saved);
        assert_eq!(saved["setup"]["status"], "complete");
        assert_eq!(saved["setup"]["future"], true);
        assert_eq!(saved["roots"], json!(["/documents"]));
        assert_eq!(saved["decision"]["api"], json!({"future_transport": 3, "model": "new"}));
        assert_eq!(saved["launcher_appearance"], "light");
    }

    #[test]
    fn only_one_completion_can_commit_from_the_same_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = json!({});
        let barrier = std::sync::Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            let finish = |root| {
                barrier.wait();
                let changes = Map::from_iter([("roots".into(), json!([root]))]);
                SetupRecord::complete(&path, &original, changes, |_| Ok(root))
            };
            let first = scope.spawn(move || finish("/first"));
            let second = scope.spawn(move || finish("/second"));
            [first.join().unwrap(), second.join().unwrap()]
        });
        let saved = folder_settings::read(&path).unwrap();
        assert_eq!(saved["setup"]["status"], "complete");
        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
        for outcome in outcomes {
            match outcome {
                Ok(root) => assert_eq!(saved["roots"], json!([root])),
                Err(error) => assert!(error.contains("Settings changed elsewhere"), "{error}"),
            }
        }
    }

    #[test]
    fn completion_leaves_original_bytes_on_validation_or_write_failure() {
        use std::{fs, os::unix::fs::PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = r#"{"setup":{"status":"deferred"},"roots":["/keep"]}"#;
        fs::write(&path, original).unwrap();
        let snapshot = folder_settings::read(&path).unwrap();
        let changes = Map::from_iter([("roots".into(), json!(["/new"]))]);
        let error = SetupRecord::complete(&path, &snapshot, changes.clone(), |_| Err::<(), _>("Invalid runtime settings".into())).unwrap_err();
        assert_eq!(error, "Invalid runtime settings");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        if unsafe { libc::geteuid() } != 0 {
            // The existing sibling lock can still be taken, but staging a new
            // settings file must fail because the directory is read-only.
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
            let result = SetupRecord::complete(&path, &snapshot, changes, |_| Ok(()));
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
    }
}
