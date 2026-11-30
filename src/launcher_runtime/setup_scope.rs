//! The wizard's portable indexing and hardware policy. GTK owns widgets; this
//! module owns scope conversion, defaults, exclusions and recommendation order.

use std::collections::HashSet;

use serde_json::{Map, Value};
use snapx_config::{folder_settings, note_settings, setup::{SetupRecord, SetupStatus}};

use crate::rules;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileGroup {
    Documents,
    Pictures,
    AudioVideo,
}

pub const FILE_GROUPS: [FileGroup; 3] = [FileGroup::Documents, FileGroup::Pictures, FileGroup::AudioVideo];

impl FileGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Documents => "Documents and books",
            Self::Pictures => "Pictures, screenshots and scans",
            Self::AudioVideo => "Audio and video",
        }
    }

    /// The engine's supported extension registry, sorted for deterministic
    /// settings changes. Code and secret rules are deliberately not overridden.
    pub fn extensions(self) -> Vec<&'static str> {
        let mut values = match self {
            Self::Documents => rules::document_extensions(),
            Self::Pictures => rules::picture_extensions(),
            Self::AudioVideo => rules::media_extensions(),
        };
        values.sort_unstable();
        values.dedup();
        values
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 { format!("{:.2} GB", bytes as f64 / 1_000_000_000.0) }
    else { format!("{:.0} MB", bytes as f64 / 1_000_000.0) }
}

/// Apply a single explicit group change to fine-grained existing exclusions.
/// An untouched re-run leaves every custom exclusion and its ordering intact.
pub fn apply_group(excluded: &[String], group: FileGroup, enabled: bool) -> Vec<String> {
    let owned: HashSet<&'static str> = group.extensions().into_iter().collect();
    let mut result: Vec<String> = excluded.iter().filter(|ext| !owned.contains(ext.as_str())).cloned().collect();
    if !enabled {
        let mut present: HashSet<String> = result.iter().cloned().collect();
        for ext in group.extensions() {
            if present.insert(ext.to_string()) { result.push(ext.to_string()); }
        }
    }
    result
}

pub fn group_enabled(settings: &Value, group: FileGroup) -> bool {
    let excluded: HashSet<&str> = settings.get("excluded_types").and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    group.extensions().into_iter().any(|ext| !excluded.contains(ext))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScopeDraft {
    pub roots: String,
    pub excluded_folders: String,
    pub excluded_types: Vec<String>,
    pub code_roots: String,
    pub code_excluded: String,
    pub code_enabled: bool,
    pub automatic: bool,
    /// Existing note sources are a complete indexing scope without extra ordinary/code roots.
    pub has_notes: bool,
}

impl ScopeDraft {
    pub fn from_settings(settings: &Value) -> Self {
        let joined = |key| settings.get(key).and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default();
        let excluded_types = settings.get("excluded_types").and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        Self {
            roots: joined("roots"), excluded_folders: joined("excluded_folders"), excluded_types,
            code_roots: joined("code_roots"), code_excluded: joined("code_excluded"),
            code_enabled: !joined("code_roots").trim().is_empty()
                || (SetupRecord::from_settings(settings).status != SetupStatus::Complete
                    && settings.get("code_roots").is_none()),
            automatic: settings.get("launcher_auto_index").and_then(Value::as_bool).unwrap_or(false),
            has_notes: note_settings::enabled(settings),
        }
    }

    /// A blank code override follows the selected search folders.
    pub fn effective_code_roots(&self) -> &str {
        if !self.code_enabled { "" }
        else if self.code_roots.trim().is_empty() { &self.roots }
        else { &self.code_roots }
    }

    pub fn changes(&self) -> Result<Map<String, Value>, String> {
        let excluded_types = self.excluded_types.join("\n");
        let code_roots = self.effective_code_roots();
        let mut changes = folder_settings::parse([
            self.roots.as_str(), self.excluded_folders.as_str(), &excluded_types,
            code_roots, self.code_excluded.as_str(),
        ])?;
        if self.code_enabled && code_roots.trim().is_empty() {
            return Err("Choose a code folder or turn off code indexing.".into());
        }
        if self.roots.trim().is_empty() && !self.code_enabled && !self.has_notes {
            return Err("Choose at least one folder before indexing.".into());
        }
        changes.insert("launcher_auto_index".into(), Value::Bool(self.automatic));
        Ok(changes)
    }
}

/// Recommend only a backend from the live ggml result. Empty means this build
/// has no local embedding backend, not an implicit CPU fallback.
pub fn recommended_backend(available: &[String]) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        if available.iter().any(|backend| backend == "metal") { return Some("metal"); }
    } else {
        for preferred in ["cuda", "vulkan"] {
            if available.iter().any(|backend| backend == preferred) { return Some(preferred); }
        }
    }
    available.iter().any(|backend| backend == "cpu").then_some("cpu")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn code_toggle_preserves_explicit_roots_and_requires_a_search_scope() {
        let mut draft = ScopeDraft::from_settings(&serde_json::json!({"roots":["~/Documents"], "code_roots":["/project"]}));
        assert_eq!(draft.changes().unwrap()["code_roots"], serde_json::json!(["/project"]));
        draft.code_enabled = false;
        let changes = draft.changes().unwrap();
        assert_eq!(changes["code_roots"], serde_json::json!([]));
        let empty = ScopeDraft::from_settings(&serde_json::json!({}));
        assert!(empty.changes().is_err());
        let notes = ScopeDraft::from_settings(&serde_json::json!({"notes":{"obsidian_vaults":["/vault"]}}));
        assert_eq!(notes.changes().unwrap()["code_roots"], serde_json::json!([]));
    }

    #[test]
    fn first_setup_code_follows_search_folders_and_preserves_saved_opt_outs() {
        for settings in [serde_json::json!({}), serde_json::json!({"setup":{"status":"deferred"}})] {
            let mut draft = ScopeDraft::from_settings(&settings);
            assert!(draft.code_enabled);
            draft.roots = "~/Documents\n~/Pictures".into();
            let changes = draft.changes().unwrap();
            assert_eq!(changes["code_roots"], changes["roots"]);
            draft.roots = "~/Downloads".into();
            let changes = draft.changes().unwrap();
            assert_eq!(changes["code_roots"], changes["roots"]);
            draft.code_enabled = false;
            assert_eq!(draft.changes().unwrap()["code_roots"], serde_json::json!([]));
        }
        for settings in [
            serde_json::json!({"setup":{"status":"complete"}}),
            serde_json::json!({"onboarded":true}),
            serde_json::json!({"roots":["~/Documents"]}),
            serde_json::json!({"setup":{"status":"deferred"},"code_roots":[]}),
        ] {
            assert!(!ScopeDraft::from_settings(&settings).code_enabled, "{settings}");
        }
    }

    #[test]
    fn toggling_groups_preserves_custom_exceptions() {
        let original = vec!["custom-type".into(), "pdf".into(), "py".into()];
        let disabled = apply_group(&original, FileGroup::Documents, false);
        assert!(disabled.contains(&"custom-type".to_string()));
        assert!(disabled.contains(&"py".to_string())); // code safety unchanged
        assert!(disabled.contains(&"docx".to_string()));
        let enabled = apply_group(&disabled, FileGroup::Documents, true);
        assert!(!enabled.contains(&"pdf".to_string()));
        assert!(!enabled.contains(&"docx".to_string()));
        assert!(enabled.contains(&"custom-type".to_string()));
    }

    #[test]
    fn every_group_effect_uses_the_real_classifier() {
        for (group, path) in [
            (FileGroup::Documents, "fixture/book.pdf"),
            (FileGroup::Documents, "fixture/book.docx"),
            (FileGroup::Pictures, "fixture/photo.heic"),
            (FileGroup::AudioVideo, "fixture/recording.mp3"),
            (FileGroup::AudioVideo, "fixture/movie.mp4"),
        ] {
            let excluded = apply_group(&[], group, false);
            let mut options = crate::model::IndexOptions::default();
            options.excluded_extensions = excluded.iter().cloned().collect();
            assert!(matches!(rules::classify(Path::new(path), &options), rules::Classification::Skip(_)), "{path}");
            let saved = ScopeDraft {
                roots: "~/Documents".into(), excluded_folders: String::new(), excluded_types: excluded,
                code_roots: String::new(), code_excluded: String::new(), code_enabled: false, automatic: false, has_notes: false,
            };
            assert!(saved.changes().is_ok());
        }
    }

    #[test]
    fn backend_policy_never_invents_hardware() {
        assert_eq!(recommended_backend(&[]), None);
        assert_eq!(recommended_backend(&["cpu".into()]), Some("cpu"));
        assert_eq!(recommended_backend(&["cpu".into(), "vulkan".into()]), Some(if cfg!(target_os = "macos") { "cpu" } else { "vulkan" }));
        assert_eq!(recommended_backend(&["cpu".into(), "cuda".into(), "vulkan".into()]), Some(if cfg!(target_os = "macos") { "cpu" } else { "cuda" }));
        if cfg!(target_os = "macos") {
            assert_eq!(recommended_backend(&["cpu".into(), "metal".into()]), Some("metal"));
        }
    }
}
