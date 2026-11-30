//! The user's own notes: Markdown files in Obsidian vaults, and Joplin's database. Both are read as text notes
//! (`FileKind::Note`), with a title and the heading each passage sits under.

pub mod joplin;
pub mod markdown;

use std::path::{Path, PathBuf};

use crate::folders;

pub use joplin::ROOT as JOPLIN_ROOT;

/// The vault a path is in, if it is in one.
pub fn vault_for<'a>(path: &str, vaults: &'a [PathBuf]) -> Option<&'a Path> {
    vaults.iter().find(|vault| {
        let vault = vault.to_string_lossy();
        path == vault || folders::is_inside(path, &vault)
    }).map(PathBuf::as_path)
}

/// A note's place for the preview: the vault's name, then the folders below it.
pub fn vault_place(path: &str, vault: &Path) -> String {
    let name = vault.file_name().and_then(|name| name.to_str()).unwrap_or("Vault");
    let Some(parent) = Path::new(path).parent() else { return name.to_string() };
    let Ok(relative) = parent.strip_prefix(vault) else { return name.to_string() };
    let rest = relative.to_string_lossy();
    if rest.is_empty() {
        name.to_string()
    } else {
        format!("{name} / {rest}")
    }
}

/// Markdown that belongs to a configured vault, and is therefore a note rather than a document.
pub fn is_vault_markdown(path: &Path, vaults: &[PathBuf]) -> bool {
    matches!(crate::rules::extension(path).as_str(), "md" | "markdown")
        && vault_for(&path.to_string_lossy(), vaults).is_some()
}
