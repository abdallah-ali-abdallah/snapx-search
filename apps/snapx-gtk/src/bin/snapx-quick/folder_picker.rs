//! Native folder selection for the newline-separated folder settings fields.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gtk4 as gtk;
use gtk::prelude::*;

/// Show a non-blocking native chooser and append selected folders to `view`.
/// Closing the chooser without accepting leaves the text untouched.
pub fn show(parent: &impl IsA<gtk::Window>, view: &gtk::TextView) {
    let chooser = gtk::FileChooserNative::new(
        Some(crate::localization::text("Choose folders")), Some(parent), gtk::FileChooserAction::SelectFolder,
        Some(crate::localization::text("Add")), Some(crate::localization::text("Cancel")),
    );
    chooser.set_select_multiple(true);
    let view = view.downgrade();
    chooser.connect_response(move |chooser, response| {
        if response == gtk::ResponseType::Accept {
            if let Some(view) = view.upgrade() {
                let files = chooser.files();
                let paths = (0..files.n_items()).filter_map(|i| {
                    files.item(i)?.downcast::<gtk::gio::File>().ok()?.path()
                });
                let buffer = view.buffer();
                let current = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                if let Some(updated) = append_paths(&current, paths) {
                    buffer.set_text(&updated);
                }
            }
        }
        chooser.destroy();
    });
    chooser.show();
}

// Folder settings use one trimmed UTF-8 path per line. Ignore paths that cannot
// be represented without changing their meaning in that format.
fn representable(path: &Path) -> Option<&str> {
    let value = path.to_str()?;
    (path.is_absolute() && !value.contains(['\n', '\r']) && value.trim() == value).then_some(value)
}

fn append_paths(current: &str, paths: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    let mut seen: HashSet<PathBuf> = current.lines().map(str::trim).filter(|s| !s.is_empty())
        .map(|s| snapx::paths::standardize(&snapx::paths::expand(s))).collect();
    let mut additions = Vec::new();
    for path in paths {
        let Some(value) = representable(&path) else { continue };
        if seen.insert(snapx::paths::standardize(&path)) {
            additions.push(value.to_owned());
        }
    }
    if additions.is_empty() { return None; }
    let mut result = current.to_owned();
    if !result.is_empty() && !result.ends_with('\n') { result.push('\n'); }
    result.push_str(&additions.join("\n"));
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appends_unique_paths_without_rewriting_existing_text() {
        assert_eq!(append_paths("/a/../b\n", [PathBuf::from("/b"), PathBuf::from("/c"), PathBuf::from("/c")]), Some("/a/../b\n/c".into()));
        assert_eq!(append_paths("/a", [PathBuf::from("/a")]), None);
    }
    #[test]
    fn skips_paths_that_cannot_be_safely_stored() {
        assert_eq!(append_paths("", [PathBuf::from("relative"), PathBuf::from("/a\nb"), PathBuf::from("/space ")]), None);
    }
}
