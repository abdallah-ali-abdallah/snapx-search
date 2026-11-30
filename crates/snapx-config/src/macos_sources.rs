//! Opt-in local OneDrive sources. Settings are portable; activation is macOS-only.
use serde_json::{json, Map, Value};
use std::path::Path;

pub const UNSUPPORTED: &str = "Not supported — macOS only";

fn absolute(value: &str) -> Result<String, String> {
    if value.contains(['\0', '\n', '\r']) {
        return Err("Folder paths cannot contain control characters".into());
    }
    let path = crate::paths::expand(value.trim());
    if !path.is_absolute() {
        return Err(format!("Use an absolute or ~/ folder path: {value}"));
    }
    Ok(crate::paths::standardize(&path)
        .to_string_lossy()
        .into_owned())
}
pub fn cloud_changes(enabled: bool, folders: &str) -> Result<Map<String, Value>, String> {
    let mut paths = Vec::new();
    for line in folders.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let path = absolute(line)?;
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if enabled && paths.is_empty() {
        return Err("Add or detect a OneDrive folder before enabling search".into());
    }
    Ok(Map::from_iter([(
        "remote_cloud".into(),
        json!({"onedrive":{"enabled":enabled,"folders":paths}}),
    )]))
}
pub fn onedrive_roots(settings: &Value) -> Vec<String> {
    roots_for(settings, cfg!(target_os = "macos"))
}
fn roots_for(settings: &Value, supported: bool) -> Vec<String> {
    if !supported
        || settings
            .pointer("/remote_cloud/onedrive/enabled")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Vec::new();
    }
    let Some(values) = settings
        .pointer("/remote_cloud/onedrive/folders")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for value in values {
        let Some(value) = value.as_str() else {
            return Vec::new();
        };
        let Ok(path) = absolute(value) else {
            return Vec::new();
        };
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}
/// Enumerate account directories, never their files or credentials. Detection does not enable them.
pub fn discover_onedrive(home: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    for parent in [home.join("Library/CloudStorage"), home.to_path_buf()] {
        let Ok(entries) = std::fs::read_dir(parent) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !(name == "OneDrive"
                || name.starts_with("OneDrive-")
                || name.starts_with("OneDrive - "))
            {
                continue;
            }
            if !entry.path().is_dir() {
                continue;
            }
            if let Ok(path) = std::fs::canonicalize(entry.path()) {
                let path = path.to_string_lossy().into_owned();
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
    }
    paths.sort();
    paths
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roots_require_opt_in_and_supported_platform_and_fail_closed() {
        let settings = json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":["/cloud/a/../b","/cloud/b"]}}});
        assert_eq!(roots_for(&settings, true), ["/cloud/b"]);
        assert!(roots_for(&settings, false).is_empty());
        assert!(roots_for(&json!({}), true).is_empty());
        for folders in [
            json!(["relative"]),
            json!(["/valid", false]),
            json!("/cloud"),
        ] {
            assert!(roots_for(
                &json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":folders}}}),
                true
            )
            .is_empty());
        }
    }
    #[test]
    fn cloud_drafts_validate_and_deduplicate_folders() {
        assert!(cloud_changes(true, "").is_err());
        assert!(cloud_changes(true, "relative").is_err());
        assert!(cloud_changes(true, "/a\0b").is_err());
        assert_eq!(
            cloud_changes(true, "/a\n/a\n/b").unwrap()["remote_cloud"]["onedrive"]["folders"],
            json!(["/a", "/b"])
        );
    }
    #[test]
    fn discovery_handles_multiple_accounts_legacy_aliases_and_missing_install() {
        let dir = tempfile::tempdir().unwrap();
        assert!(discover_onedrive(dir.path()).is_empty());
        let account = dir.path().join("Library/CloudStorage/OneDrive-Work");
        std::fs::create_dir_all(&account).unwrap();
        std::fs::create_dir_all(dir.path().join("Library/CloudStorage/Dropbox")).unwrap();
        std::fs::create_dir(dir.path().join("OneDrive - Personal")).unwrap();
        std::fs::write(dir.path().join("OneDrive-not-a-folder"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&account, dir.path().join("OneDrive")).unwrap();
        assert_eq!(discover_onedrive(dir.path()).len(), 2);
    }
}
