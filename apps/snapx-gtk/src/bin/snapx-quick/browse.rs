//! Non-recursive browsing for explicitly typed paths.
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Entry { pub path: String, pub directory: bool }

pub fn is_path_query(query: &str) -> bool {
    query.starts_with('/') || query == "~" || query.starts_with("~/")
}

pub fn list(query: &str, home: Option<&Path>) -> std::io::Result<Vec<Entry>> {
    let expanded = if query == "~" { home.ok_or_else(|| std::io::Error::other("HOME is not set"))?.to_path_buf() }
        else if let Some(rest) = query.strip_prefix("~/") { home.ok_or_else(|| std::io::Error::other("HOME is not set"))?.join(rest) }
        else { PathBuf::from(query) };
    let (dir, prefix) = if query.ends_with("/.") {
        (expanded, ".".to_string())
    } else if query.ends_with('/') || expanded.is_dir() {
        (expanded, String::new())
    } else {
        (expanded.parent().unwrap_or(Path::new("/")).to_path_buf(),
         expanded.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase())
    };
    let mut entries = Vec::new();
    // Bound work even for exceptionally large directories. No subtree is traversed.
    for item in std::fs::read_dir(dir)?.take(5000) {
        let Ok(item) = item else { continue };
        let Some(name) = item.file_name().to_str().map(str::to_string) else { continue };
        if (name.starts_with('.') && !prefix.starts_with('.')) || !name.to_lowercase().starts_with(&prefix) { continue; }
        let Some(path) = item.path().to_str().map(str::to_string) else { continue };
        let directory = item.path().is_dir();
        entries.push(Entry { path, directory });
    }
    entries.sort_by(|a, b| b.directory.cmp(&a.directory).then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase())).then_with(|| a.path.cmp(&b.path)));
    entries.truncate(100);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_paths_list_only_matching_immediate_children() {
        let root = std::env::temp_dir().join(format!("snapx-browse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Folder/nested")).unwrap();
        std::fs::write(root.join("First.txt"), "").unwrap();
        std::fs::write(root.join(".hidden"), "").unwrap();
        assert!(is_path_query("~/foo")); assert!(is_path_query("/tmp")); assert!(!is_path_query("report")); assert!(!is_path_query("~other"));
        let entries = list("~/", Some(&root)).unwrap();
        assert_eq!(entries.len(), 2); assert!(entries[0].directory);
        assert!(list("~/fi", Some(&root)).unwrap()[0].path.ends_with("First.txt"));
        assert!(list("~/.", Some(&root)).unwrap()[0].path.ends_with(".hidden"));
        assert!(list("~/missing/", Some(&root)).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
