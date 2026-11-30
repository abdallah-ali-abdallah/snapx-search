//! Clipboard capture settings shared by the launcher, settings UI and config writers.
use std::path::Path;

use anyhow::{bail, Result};
use serde::Deserialize;

/// Clipboard capture settings, read from `clipboard.json` in Snapx's config directory.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    pub enabled: bool,
    /// Image capture is explicitly opt-in and is Wayland-only.
    pub capture_images: bool,
    /// Local file URI history is opt-in and stores paths, never file contents.
    pub capture_files: bool,
    /// Literal, case-sensitive substrings that prevent text capture.
    pub exclude_text: Vec<String>,
    pub max_entries: usize,
    /// Maximum age in days for unpinned entries; null disables age-based expiry.
    pub max_age_days: Option<u64>,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self { enabled: true, capture_images: false, capture_files: false, exclude_text: Vec::new(), max_entries: 500, max_age_days: None }
    }
}

impl ClipboardConfig {
    pub fn path() -> std::path::PathBuf {
        crate::paths::settings_file().with_file_name("clipboard.json")
    }

    /// Empty exclusions are ignored; matching is literal and case-sensitive.
    pub fn allows_text(&self, text: &str) -> bool {
        !self.exclude_text.iter().any(|pattern| !pattern.is_empty() && text.contains(pattern))
    }

    /// Read strictly for editing; malformed or unsupported settings are never overwritten.
    pub fn load_checked(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Change capture state using the same lock and atomic replacement as the settings dialog.
    pub fn set_enabled(path: &Path, enabled: bool) -> Result<()> {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let parent = path.parent().ok_or_else(|| anyhow::anyhow!("missing clipboard configuration directory"))?;
        std::fs::create_dir_all(parent)?;
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).open(path.with_extension("lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error().into()); }
        let original = match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let mut object = match &original {
            Some(bytes) => {
                serde_json::from_slice::<Self>(bytes)?;
                serde_json::from_slice::<serde_json::Value>(bytes)?.as_object().cloned().ok_or_else(|| anyhow::anyhow!("clipboard settings must be an object"))?
            }
            None => serde_json::Map::new(),
        };
        object.insert("enabled".into(), serde_json::Value::Bool(enabled));
        let value = serde_json::Value::Object(object);
        serde_json::from_value::<Self>(value.clone())?;
        let bytes = serde_json::to_vec_pretty(&value)?;
        let temp = parent.join(format!(".clipboard-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
            if let Ok(metadata) = std::fs::metadata(path) { file.set_permissions(std::fs::Permissions::from_mode(metadata.permissions().mode() & 0o777))?; }
            file.write_all(&bytes)?; file.sync_all()?;
            let current = match std::fs::read(path) { Ok(bytes) => Some(bytes), Err(error) if error.kind() == std::io::ErrorKind::NotFound => None, Err(error) => return Err(error.into()) };
            if current != original { bail!("clipboard settings changed while saving"); }
            std::fs::rename(&temp, path)?; Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&temp); }
        result
    }

    /// Missing configuration uses defaults. An unreadable or invalid file disables capture.
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes).unwrap_or_else(|_| Self { enabled: false, ..Self::default() }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(_) => Self { enabled: false, ..Self::default() },
        }
    }
}

