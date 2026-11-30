//! Local face indexing, with its own SQLite database and opt-in source rules.

mod index;
mod worker;
pub use index::{file_faces, match_image, scan, FileFace, ImageFaceMatch, ImagePersonMatch, Index, Person, Scan, Stats};
pub use worker::{available, Detector};

use crate::{model::FileKind, paths, rules};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Source {
    pub path: PathBuf,
    pub recursive: bool,
    pub photos: bool,
    pub documents: bool,
    pub videos: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            recursive: true,
            photos: true,
            documents: false,
            videos: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// Draw the stored face locations over image previews.
    pub show_boxes: bool,
    pub sources: Vec<Source>,
    pub excluded: Vec<PathBuf>,
    pub photo_extensions: Vec<String>,
    pub document_extensions: Vec<String>,
    pub video_extensions: Vec<String>,
    pub embedded_images: bool,
    pub pdf_pages: bool,
    pub page_limit: usize,
    pub video_minutes: usize,
    pub video_frame_limit: usize,
    pub extra_video_frames: bool,
    pub extra_video_interval: f64,
    pub min_face: u32,
    pub confidence: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_boxes: true,
            sources: Vec::new(),
            excluded: Vec::new(),
            photo_extensions: ["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "heic", "heif"]
                .map(String::from)
                .to_vec(),
            document_extensions: ["pdf", "docx", "pptx", "xlsx", "odt"]
                .map(String::from)
                .to_vec(),
            video_extensions: ["mp4", "mkv", "webm", "mov", "avi"]
                .map(String::from)
                .to_vec(),
            embedded_images: true,
            pdf_pages: false,
            page_limit: 60,
            video_minutes: 30,
            video_frame_limit: 180,
            extra_video_frames: false,
            extra_video_interval: 1.0,
            min_face: 48,
            confidence: 0.8,
        }
    }
}

impl Settings {
    pub fn from_value(settings: &Value) -> Self {
        settings
            .get("faces")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    pub fn read() -> Self {
        let raw = std::fs::read(paths::settings_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or_default();
        Self::effective(&raw)
    }

    pub fn effective(raw: &Value) -> Self {
        let mut settings = Self::from_value(raw);
        if let Some(excluded) = raw.get("excluded_folders").and_then(Value::as_array) {
            settings
                .excluded
                .extend(excluded.iter().filter_map(Value::as_str).map(paths::expand));
        }
        if let Some(excluded) = raw.get("excluded_types").and_then(Value::as_array) {
            for extensions in [
                &mut settings.photo_extensions,
                &mut settings.document_extensions,
                &mut settings.video_extensions,
            ] {
                extensions.retain(|e| {
                    !excluded
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|skip| e.eq_ignore_ascii_case(skip.trim_start_matches('.')))
                });
            }
        }
        settings
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.sources.iter().any(|s| !s.path.is_absolute())
            || self.excluded.iter().any(|p| !p.is_absolute())
        {
            anyhow::bail!("Face folders and exclusions must use absolute paths");
        }
        if !(0.05..=1.0).contains(&self.confidence)
            || !(12..=500).contains(&self.min_face)
            || !(1..=2000).contains(&self.page_limit)
            || !(1..=1440).contains(&self.video_minutes)
            || !(1..=1200).contains(&self.video_frame_limit)
            || !(0.5..=3.0).contains(&self.extra_video_interval)
        {
            anyhow::bail!("Face indexing limits or confidence are out of range");
        }
        Ok(())
    }

    pub fn kind(&self, path: &Path) -> Option<FileKind> {
        // APFS may report the real path (`/private/var/...`) while the configured root keeps
        // the user's spelling (`/var/...`). Compare through the resolved path on both sides;
        // the stored index path is canonicalized by `Scan::replace`.
        let path = crate::fs_ops::canonicalize_existing(path);
        if !self.enabled
            || self.excluded.iter().any(|root| {
                let root = crate::fs_ops::canonicalize_existing(root);
                path.starts_with(root)
            })
        {
            return None;
        }
        let source = self
            .sources
            .iter()
            .filter(|source| {
                if !source.path.is_absolute() {
                    return false;
                }
                let root = crate::fs_ops::canonicalize_existing(&source.path);
                path != root
                    && if source.recursive {
                        path.starts_with(&root)
                    } else {
                        path.parent() == Some(root.as_path())
                    }
            })
            .max_by_key(|source| source.path.components().count())?;
        let suffix = rules::extension(&path);
        let allowed = |extensions: &[String]| {
            extensions
                .iter()
                .any(|ext| suffix.eq_ignore_ascii_case(ext))
        };
        let rules::Classification::Index(kind) = rules::classify(&path, &Default::default()) else {
            return None;
        };
        match kind {
            FileKind::Image | FileKind::Screenshot
                if source.photos && allowed(&self.photo_extensions) =>
            {
                Some(kind)
            }
            FileKind::Pdf
                if source.documents
                    && (self.pdf_pages || self.embedded_images)
                    && allowed(&self.document_extensions) =>
            {
                Some(kind)
            }
            FileKind::Doc
                if source.documents
                    && self.embedded_images
                    && crate::embedded::office_archive(&suffix)
                    && allowed(&self.document_extensions) =>
            {
                Some(kind)
            }
            FileKind::Video if source.videos && allowed(&self.video_extensions) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn extraction_key(&self) -> String {
        format!(
            "yunet-2023mar-sface-2021dec-v1/{}/{}/{}/{}/{}/{}/{}/{}/{}",
            self.confidence,
            self.min_face,
            self.embedded_images,
            self.pdf_pages,
            self.page_limit,
            self.video_minutes,
            self.extra_video_frames,
            self.extra_video_interval,
            self.video_frame_limit
        )
    }
}

pub fn save(path: &Path, settings: &Settings) -> anyhow::Result<()> {
    settings.validate()?;
    crate::launcher_runtime::settings_store::update(
        path,
        serde_json::Map::from_iter([("faces".into(), serde_json::to_value(settings)?)]),
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(())
}

pub fn set_enabled(path: &Path, enabled: bool) -> anyhow::Result<()> {
    let changes =
        serde_json::Map::from_iter([("faces".into(), serde_json::json!({"enabled":enabled}))]);
    crate::launcher_runtime::settings_store::update_nested_checked(
        path,
        changes,
        &["faces"],
        |_| Ok(()),
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(())
}

/// Toggle preview face boxes without disturbing the rest of the face settings.
pub fn set_show_boxes(path: &Path, show: bool) -> anyhow::Result<()> {
    let changes = serde_json::Map::from_iter([(
        "faces".into(),
        serde_json::json!({"show_boxes":show}),
    )]);
    crate::launcher_runtime::settings_store::update_nested_checked(
        path,
        changes,
        &["faces"],
        |_| Ok(()),
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(())
}

/// The person query lane can be handled without loading the general search encoder.
pub fn query(text: &str) -> Option<&str> {
    let (prefix, rest) = text.trim().split_once(':')?;
    (prefix.eq_ignore_ascii_case("person") || prefix.eq_ignore_ascii_case("faces"))
        .then(|| rest.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heif_defaults_do_not_override_saved_extensions_or_exclusions() {
        let defaults = Settings::from_value(&serde_json::json!({}));
        assert!(defaults.show_boxes, "preview boxes are on unless saved off");
        assert!(defaults.photo_extensions.contains(&"heic".into()));
        assert!(defaults.photo_extensions.contains(&"heif".into()));
        let raw = serde_json::json!({
            "faces": {"enabled":true, "sources":[{"path":"/photos"}], "photo_extensions":["jpg","HEIC"]},
            "excluded_types":["heic"]
        });
        let saved = Settings::from_value(&raw);
        assert_eq!(saved.photo_extensions, ["jpg", "HEIC"]);
        let effective = Settings::effective(&raw);
        assert_eq!(effective.kind(Path::new("/photos/image.HEIC")), None);
        assert_eq!(effective.kind(Path::new("/photos/image.jpg")), Some(FileKind::Image));
    }

    #[test]
    fn enabling_and_disabling_keeps_the_saved_scope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = serde_json::json!({
            "roots": ["/document-search"],
            "faces": {"sources": [{"path": "/photos", "videos": true}], "min_face": 36}
        });
        std::fs::write(&path, original.to_string()).unwrap();
        set_enabled(&path, true).unwrap();
        let enabled: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(enabled["roots"], original["roots"]);
        assert_eq!(enabled["faces"]["sources"], original["faces"]["sources"]);
        assert_eq!(enabled["faces"]["min_face"], 36);
        assert!(Settings::from_value(&enabled).enabled);
        set_enabled(&path, false).unwrap();
        let disabled: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(disabled["faces"]["sources"], original["faces"]["sources"]);
        assert!(!Settings::from_value(&disabled).enabled);
    }

    #[test]
    fn preview_boxes_toggle_keeps_the_saved_scope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = serde_json::json!({
            "roots": ["/document-search"],
            "faces": {"enabled": true, "sources": [{"path": "/photos"}], "min_face": 36}
        });
        std::fs::write(&path, original.to_string()).unwrap();
        set_show_boxes(&path, false).unwrap();
        let hidden: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(hidden["roots"], original["roots"]);
        assert_eq!(hidden["faces"]["sources"], original["faces"]["sources"]);
        assert_eq!(hidden["faces"]["min_face"], 36);
        assert!(!Settings::from_value(&hidden).show_boxes);
        set_show_boxes(&path, true).unwrap();
        let shown: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(Settings::from_value(&shown).show_boxes);
    }
}
