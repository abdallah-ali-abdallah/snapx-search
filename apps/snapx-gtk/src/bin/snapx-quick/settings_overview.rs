//! Read-only information used by the settings window.
//!
//! This module never creates directories, changes settings, or starts an editor.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::os::unix::fs::PermissionsExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageOverview {
    pub index_directory: PathBuf,
    pub models_directory: PathBuf,
    /// `None` means the file is absent or its metadata could not be read.
    pub index_bytes: Option<u64>,
    pub code_index_bytes: Option<u64>,
    /// Presence only: this does not verify checksums or indicate an active download.
    pub model_status: ModelStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStatus { Missing, Partial, Present }

fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len())
}

impl StorageOverview {
    pub fn read(index_directory: &Path, models_directory: &Path) -> Self {
        let found = snapx::model_files::ALL.iter()
            .filter(|file| file_size(&models_directory.join(file.name)).is_some()).count();
        let model_status = if found == 0 { ModelStatus::Missing }
            else if found == snapx::model_files::ALL.len() { ModelStatus::Present }
            else { ModelStatus::Partial };
        Self {
            index_directory: index_directory.to_path_buf(), models_directory: models_directory.to_path_buf(),
            index_bytes: file_size(&index_directory.join("index.sqlite")),
            code_index_bytes: file_size(&index_directory.join("code.sqlite")), model_status,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Editor { pub id: &'static str, pub name: &'static str }

// IDs match the legacy code_editor setting and executable names.
pub const EDITORS: &[Editor] = &[
    Editor { id: "code", name: "Visual Studio Code" }, Editor { id: "codium", name: "VSCodium" },
    Editor { id: "cursor", name: "Cursor" }, Editor { id: "windsurf", name: "Windsurf" },
    Editor { id: "zed", name: "Zed" }, Editor { id: "subl", name: "Sublime Text" },
    Editor { id: "pycharm", name: "PyCharm" }, Editor { id: "idea", name: "IntelliJ IDEA" },
    Editor { id: "clion", name: "CLion" }, Editor { id: "goland", name: "GoLand" },
    Editor { id: "webstorm", name: "WebStorm" }, Editor { id: "rustrover", name: "RustRover" },
    Editor { id: "kate", name: "Kate" }, Editor { id: "gnome-text-editor", name: "Text Editor" },
    Editor { id: "gedit", name: "gedit" },
];

/// Discover known executable editors in PATH, following symlinks and excluding directories.
pub fn installed_editors() -> Vec<Editor> {
    installed_editors_in_path(std::env::var_os("PATH").as_deref())
}

fn installed_editors_in_path(path: Option<&OsStr>) -> Vec<Editor> {
    let dirs: Vec<_> = path.map(std::env::split_paths).into_iter().flatten().collect();
    EDITORS.iter().copied().filter(|editor| dirs.iter().any(|dir| {
        std::fs::metadata(dir.join(editor.id)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })).collect()
}

/// Legacy selection semantics: empty selects the file's default app; an unavailable
/// nonempty ID falls back to the first installed editor, if any.
#[cfg(test)]
pub fn selected_editor<'a>(id: &str, installed: &'a [Editor]) -> Option<&'a Editor> {
    if id.is_empty() { None } else { installed.iter().find(|editor| editor.id == id).or_else(|| installed.first()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn reports_storage_without_creating_files() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index"); let models = dir.path().join("models");
        let empty = StorageOverview::read(&index, &models);
        assert_eq!(empty.index_bytes, None); assert_eq!(empty.model_status, ModelStatus::Missing);
        assert!(!index.exists()); assert!(!models.exists());
        std::fs::create_dir_all(&index).unwrap(); std::fs::create_dir_all(&models).unwrap();
        std::fs::write(index.join("index.sqlite"), b"abc").unwrap();
        std::fs::write(models.join(snapx::model_files::ALL[0].name), b"partial").unwrap();
        let partial = StorageOverview::read(&index, &models);
        assert_eq!(partial.index_bytes, Some(3)); assert_eq!(partial.code_index_bytes, None);
        assert_eq!(partial.model_status, ModelStatus::Partial);
        std::fs::write(models.join(snapx::model_files::ALL[1].name), b"partial").unwrap();
        assert_eq!(StorageOverview::read(&index, &models).model_status, ModelStatus::Present);
    }

    #[test]
    fn discovers_only_executables_and_preserves_selection_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("code"); std::fs::write(&code, b"").unwrap();
        std::fs::set_permissions(&code, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir(dir.path().join("kate")).unwrap();
        std::fs::write(dir.path().join("gedit"), b"").unwrap();
        std::fs::set_permissions(dir.path().join("gedit"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let editors = installed_editors_in_path(Some(dir.path().as_os_str()));
        assert_eq!(editors.iter().map(|e| e.id).collect::<Vec<_>>(), ["code"]);
        assert_eq!(selected_editor("", &editors), None);
        assert_eq!(selected_editor("code", &editors).unwrap().id, "code");
        assert_eq!(selected_editor("missing", &editors).unwrap().id, "code");
        assert_eq!(selected_editor("missing", &[]), None);
    }
}
