//! Shared interpretation of search settings. Reads are strict for MCP; the desktop's tolerant read remains at
//! its existing UI boundary. Neither reading nor projecting settings writes or drops client-owned fields.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub use crate::cache;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{note_settings, paths, protocol::{ConfigureRequest, SearchScope}};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct SearchSettings {
    pub roots: Vec<String>,
    pub excluded_folders: Vec<String>,
    pub excluded_types: Vec<String>,
    pub code_roots: Vec<String>,
    pub code_excluded: Vec<String>,
    pub index_directory: Option<String>,
    pub encoder_idle_seconds: Option<f64>,
    pub search_profile: Option<String>,
    pub notes: Option<Value>,
    pub remote_cloud: Option<Value>,
    pub embedding_source: Option<Value>,
    pub embedding_endpoint: Option<Value>,
    pub embedding_model: Option<Value>,
}

impl SearchSettings {
    pub fn load() -> Result<Self> { Self::load_from(&paths::settings_file()) }

    pub fn load_from(file: &Path) -> Result<Self> {
        match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("invalid Snapx settings: {}", file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("can't read Snapx settings: {}", file.display())),
        }
    }

    pub fn embedding(&self) -> crate::embedding::Embedding {
        let mut saved = serde_json::Map::new();
        for (key, value) in [("embedding_source", &self.embedding_source),
            ("embedding_endpoint", &self.embedding_endpoint), ("embedding_model", &self.embedding_model)] {
            if let Some(value) = value {
                saved.insert(key.into(), value.clone());
            }
        }
        crate::embedding::Embedding::for_engine(&Value::Object(saved))
    }

    pub fn index(&self) -> PathBuf {
        index_directory(self.index_directory.as_deref())
    }

    /// Preserve the MCP client's existing root ordering and deduplication rules.
    pub fn all_roots(&self) -> Vec<String> {
        let mut roots = self.roots.clone();
        let settings = json!({"notes": self.notes});
        for vault in note_settings::vaults(&settings) {
            if !roots.contains(&vault) { roots.push(vault); }
        }
        if note_settings::joplin_enabled(&settings) && note_settings::joplin_database(&settings).is_some() {
            roots.push(crate::note_settings::ROOT.to_string());
        }
        for root in crate::macos_sources::onedrive_roots(&json!({"remote_cloud":self.remote_cloud})) {
            if !roots.contains(&root) { roots.push(root); }
        }
        roots
    }

    pub fn configure_request(&self) -> ConfigureRequest {
        ConfigureRequest::from_scope(SearchScope {
            roots: self.all_roots(), skipped: self.excluded_folders.clone(), types: self.excluded_types.clone(),
            code_roots: self.code_roots.clone(), code_skipped: self.code_excluded.clone(),
        })
    }
}

fn index_directory(saved: Option<&str>) -> PathBuf {
    saved.map(paths::expand).unwrap_or_else(paths::default_index)
}

/// One query's immutable interpretation of the desktop settings file.
#[derive(Clone)]
pub struct SettingsSnapshot {
    path: Arc<PathBuf>,
    value: Arc<Value>,
    revision: u64,
    scope_revision: u64,
    scope: Arc<SearchScope>,
    error: Option<Arc<str>>,
}
impl SettingsSnapshot {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn value(&self) -> &Value {
        &self.value
    }
    pub fn index(&self) -> PathBuf {
        index_directory(self.value.get("index_directory").and_then(Value::as_str))
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn scope_revision(&self) -> u64 {
        self.scope_revision
    }
    pub fn scope(&self) -> &SearchScope {
        &self.scope
    }
    pub fn status(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn configure_request(&self, id: Value) -> Value {
        ConfigureRequest::from_settings(id, &self.value).into_value()
    }
}

/// A desktop session's cache. Strict MCP loading above remains unchanged; malformed,
/// missing or inaccessible desktop settings immediately project an empty search scope.
pub struct SettingsCache {
    file: cache::FileCache<Value>,
    snapshot: SettingsSnapshot,
}
impl SettingsCache {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut file = cache::FileCache::new(path.clone(), json!({}), |bytes| {
            let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
            if value.is_object() {
                Ok(value)
            } else {
                Err("settings must contain an object".into())
            }
        });
        let first = file.snapshot();
        let scope = normalized_scope(&first.value);
        Self {
            file,
            snapshot: SettingsSnapshot {
                path: Arc::new(path),
                value: first.value,
                revision: first.revision,
                scope_revision: cache::next_revision(),
                scope: Arc::new(scope),
                error: first.error,
            },
        }
    }
    pub fn snapshot(&mut self) -> SettingsSnapshot {
        let next = self.file.snapshot();
        if next.revision != self.snapshot.revision {
            let scope = normalized_scope(&next.value);
            if *self.snapshot.scope != scope {
                self.snapshot.scope = Arc::new(scope);
                self.snapshot.scope_revision = cache::next_revision();
            }
            self.snapshot.value = next.value;
            self.snapshot.revision = next.revision;
            self.snapshot.error = next.error;
        }
        self.snapshot.clone()
    }
    pub fn invalidate(&mut self) {
        self.file.invalidate();
    }
    /// Number of content reads, for diagnostics and deterministic performance checks.
    pub fn content_reads(&self) -> u64 {
        self.file.reads()
    }
}
fn normalized_scope(settings: &Value) -> SearchScope {
    let configure = ConfigureRequest::from_settings(json!(0), settings).into_value();
    let mut scope = SearchScope::from_request(&configure);
    scope
        .types
        .iter_mut()
        .for_each(|value| *value = value.to_lowercase());
    for values in [
        &mut scope.roots,
        &mut scope.skipped,
        &mut scope.types,
        &mut scope.code_roots,
        &mut scope.code_skipped,
    ] {
        values.sort();
        values.dedup();
    }
    scope
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_has_empty_scope_and_default_index() {
        let dir = tempfile::tempdir().unwrap();
        let settings = SearchSettings::load_from(&dir.path().join("missing.json")).unwrap();
        assert_eq!(settings, SearchSettings::default());
        assert!(settings.all_roots().is_empty());
        assert_eq!(settings.index(), paths::default_index());
    }

    #[test]
    fn strict_read_reports_malformed_and_unreadable_settings_without_changing_them() {
        let dir = tempfile::tempdir().unwrap(); let file = dir.path().join("settings.json");
        for malformed in ["{broken", "null", r#"{"roots":"/docs"}"#] {
            std::fs::write(&file, malformed).unwrap();
            let error = SearchSettings::load_from(&file).unwrap_err();
            assert!(error.to_string().contains("invalid Snapx settings"));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), malformed);
        }
        assert!(SearchSettings::load_from(dir.path()).unwrap_err().to_string().contains("can't read Snapx settings"));
    }

    #[test]
    fn legacy_empty_sequence_keeps_the_existing_empty_scope() {
        // Serde accepted this representation before the extraction; do not make ingress stricter here.
        let settings: SearchSettings = serde_json::from_str("[]").unwrap();
        assert_eq!(settings, SearchSettings::default());
        assert!(settings.all_roots().is_empty());
    }

    #[test]
    fn projection_keeps_unknown_fields_on_disk_and_uses_configured_index_and_notes() {
        let dir = tempfile::tempdir().unwrap(); let file = dir.path().join("settings.json");
        let bytes = json!({"roots":["/docs","/vault"],"excluded_folders":["/docs/cache"],"excluded_types":["PDF"],
            "code_roots":["/code"],"code_excluded":["/code/vendor"],"index_directory":"/custom-index","encoder_idle_seconds":30,
            "future":{"preserve":true},"notes":{"obsidian_vaults":["/vault","/other"],"joplin":{"enabled":true,"database":"/db"}}}).to_string();
        std::fs::write(&file, &bytes).unwrap();
        let settings = SearchSettings::load_from(&file).unwrap();
        assert_eq!(settings.index(), PathBuf::from("/custom-index"));
        assert_eq!(settings.encoder_idle_seconds, Some(30.0));
        assert_eq!(settings.configure_request().into_value(), json!({"op":"configure","roots":["/docs","/vault","/other",crate::note_settings::ROOT],
            "skipped":["/docs/cache"],"types":["PDF"],"code_roots":["/code"],"code_skipped":["/code/vendor"]}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
    }

    #[test]
    fn invalid_or_disabled_note_settings_never_widen_the_scope() {
        for notes in [Value::Null,json!([]),json!({"joplin":{"enabled":false,"database":"/db"}}),
                      json!({"joplin":{"enabled":true,"database":" "}})] {
            let settings = SearchSettings { roots: vec!["/docs".into()], notes: Some(notes), ..Default::default() };
            assert_eq!(settings.all_roots(), ["/docs"]);
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use std::fs::{self, FileTimes};

    #[test]
    fn unchanged_queries_share_a_revision_and_do_not_reread_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"roots":["/docs"],"appearance":"dark"}"#).unwrap();
        let mut cache = SettingsCache::new(&path);
        let first = cache.snapshot();
        for _ in 0..100 {
            let next = cache.snapshot();
            assert_eq!(next.revision(), first.revision());
            assert!(Arc::ptr_eq(&next.value, &first.value));
        }
        assert_eq!(cache.content_reads(), 1);
        assert_eq!(first.path(), path);
    }

    #[test]
    fn equal_sized_in_place_and_atomic_replacement_writes_invalidate_even_with_preserved_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"roots":["/a"]}"#).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut cache = SettingsCache::new(&path);
        let original = cache.snapshot();
        fs::write(&path, r#"{"roots":["/b"]}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        let in_place = cache.snapshot();
        assert_ne!(in_place.scope_revision(), original.scope_revision());
        assert_eq!(in_place.scope().roots, ["/b"]);
        let replacement = path.with_extension("replacement");
        fs::write(&replacement, r#"{"roots":["/c"]}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        fs::rename(&replacement, &path).unwrap();
        assert_eq!(cache.snapshot().scope().roots, ["/c"]);
        assert_eq!(
            original.scope().roots,
            ["/a"],
            "an existing query keeps its immutable snapshot"
        );
        assert_eq!(cache.content_reads(), 3);
    }

    #[test]
    fn missing_invalid_and_inaccessible_settings_fail_closed_and_recover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"roots":["/expanded"],"code_roots":["/code"]}"#).unwrap();
        let mut cache = SettingsCache::new(&path);
        let expanded = cache.snapshot();
        for invalid in ["{broken", "[]", "null"] {
            fs::write(&path, invalid).unwrap();
            let snapshot = cache.snapshot();
            assert!(snapshot.scope().roots.is_empty() && snapshot.scope().code_roots.is_empty());
            assert_eq!(snapshot.value(), &json!({}));
            assert!(snapshot.status().is_some());
            let reads = cache.content_reads();
            cache.snapshot();
            assert_eq!(
                cache.content_reads(),
                reads,
                "unchanged malformed data is not reparsed"
            );
        }
        fs::remove_file(&path).unwrap();
        let missing = cache.snapshot();
        assert!(missing.scope().roots.is_empty());
        fs::create_dir(&path).unwrap();
        let inaccessible = cache.snapshot();
        assert!(inaccessible.scope().roots.is_empty());
        assert!(inaccessible.status().is_some());
        fs::remove_dir(&path).unwrap();
        fs::write(&path, r#"{"roots":["/restored"]}"#).unwrap();
        let restored = cache.snapshot();
        assert_eq!(restored.scope().roots, ["/restored"]);
        assert!(restored.status().is_none());
        assert_ne!(restored.scope_revision(), expanded.scope_revision());
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = fs::read(&path).is_err();
        let changed = cache.snapshot();
        if denied {
            assert!(changed.scope().roots.is_empty());
            assert!(changed.status().is_some());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(cache.snapshot().scope().roots, ["/restored"]);
    }

    #[test]
    fn scope_revision_tracks_effective_scope_without_changing_the_wire_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"roots":["/b","/a","/a"],"excluded_types":["PDF","pdf"],"appearance":"dark"}"#,
        )
        .unwrap();
        let mut cache = SettingsCache::new(&path);
        let first = cache.snapshot();
        assert_eq!(first.scope().roots, ["/a", "/b"]);
        assert_eq!(first.scope().types, ["pdf"]);
        assert_eq!(
            first.configure_request(json!(7))["roots"],
            json!(["/b", "/a", "/a"])
        );
        fs::write(&path,r#"{"roots":["/a","/b"],"excluded_types":["pdf"],"appearance":"light","embedding_model":"other"}"#).unwrap();
        let second = cache.snapshot();
        assert_ne!(first.revision(), second.revision());
        assert_eq!(first.scope_revision(), second.scope_revision());
        let other = SettingsCache::new(&path).snapshot();
        assert_ne!(other.revision(), second.revision());
    }

    #[test]
    fn parent_directory_permission_failure_revokes_cached_scope_and_recovers() {
        use std::os::unix::fs::PermissionsExt;
        struct RestorePermissions(PathBuf, fs::Permissions);
        impl Drop for RestorePermissions {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, self.1.clone());
            }
        }
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("private");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("settings.json");
        fs::write(&path, r#"{"roots":["/documents"],"code_roots":["/projects"]}"#).unwrap();
        let mut cache = SettingsCache::new(&path);
        let query = cache.snapshot();
        assert_eq!(query.scope().roots, ["/documents"]);
        let restore = RestorePermissions(parent.clone(), fs::metadata(&parent).unwrap().permissions());
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).unwrap();
        match fs::metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let denied = cache.snapshot();
                assert!(denied.scope().roots.is_empty());
                assert!(denied.scope().code_roots.is_empty());
                assert!(denied.status().is_some());
                assert_ne!(denied.revision(), query.revision());
                assert_eq!(query.scope().roots, ["/documents"], "an existing query remains immutable");
            }
            Ok(_) => eprintln!("permission denial not enforced for this runtime (for example root); recovery still checked"),
            Err(error) => panic!("unexpected metadata failure: {error}"),
        }
        drop(restore);
        let restored = cache.snapshot();
        assert_eq!(restored.scope().roots, ["/documents"]);
        assert_eq!(restored.scope().code_roots, ["/projects"]);
        assert!(restored.status().is_none());
    }

}
