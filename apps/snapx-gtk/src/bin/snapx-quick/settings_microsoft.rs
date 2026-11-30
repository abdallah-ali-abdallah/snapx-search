//! Local OneDrive source settings.
use super::*;
use serde_json::Map;
use snapx::launcher_runtime::macos_sources;

pub struct Page {
    pub root: gtk::Box,
    pub changes: Rc<dyn Fn() -> Result<Map<String, Value>, String>>,
}
fn help(page: &gtk::Box, text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text(text)));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_max_width_chars(58);
    label.set_selectable(true);
    page.append(&label);
    label
}
fn unavailable(title: &str) -> Page {
    let root = settings_page();
    settings_heading(&root, title, macos_sources::UNSUPPORTED);
    help(&root, "This integration is available on macOS only.");
    Page {
        root,
        changes: Rc::new(|| Ok(Map::new())),
    }
}
pub fn cloud(settings: &Value) -> Page {
    cloud_for(settings, cfg!(target_os = "macos"))
}
fn cloud_for(settings: &Value, supported: bool) -> Page {
    if !supported {
        return unavailable("Remote cloud server");
    }
    let root = settings_page();
    settings_heading(&root, "Remote cloud server", "OneDrive on this Mac");
    let enabled = gtk::Switch::new();
    enabled.set_widget_name("onedrive-enabled");
    enabled.set_active(
        settings
            .pointer("/remote_cloud/onedrive/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    );
    let group = settings_group(&root);
    settings_control(&group, "Search OneDrive folders", &enabled);
    help(&root, "Folders to search — one absolute or ~/ path per line. Personal and work accounts can be selected independently.");
    let folders = gtk::TextView::new();
    folders.set_widget_name("onedrive-folders");
    folders.set_wrap_mode(gtk::WrapMode::None);
    folders.buffer().set_text(
        &settings
            .pointer("/remote_cloud/onedrive/folders")
            .and_then(Value::as_array)
            .map(|v| {
                v.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
    );
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_min_content_height(110);
    scroll.set_child(Some(&folders));
    root.append(&scroll);
    let detect = gtk::Button::with_label(crate::localization::text("Detect OneDrive folders"));
    detect.set_widget_name("onedrive-detect");
    detect.set_halign(gtk::Align::Start);
    root.append(&detect);
    let status = help(&root, "Save to apply. Use Folders → Save and index now, or enable automatic indexing there, to search file contents.");
    status.set_widget_name("onedrive-status");
    {
        let folders = folders.clone();
        let status = status.clone();
        detect.connect_clicked(move |_| {
            let found = std::env::var_os("HOME").map(PathBuf::from).map(|home| macos_sources::discover_onedrive(&home)).unwrap_or_default();
            let buffer = folders.buffer();
            let mut paths: Vec<String> = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).lines().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
            for path in &found { if !paths.contains(path) { paths.push(path.clone()); } }
            buffer.set_text(&paths.join("\n"));
            status.set_text(crate::localization::text(if found.is_empty() { "No OneDrive folders found. Install and sign in to OneDrive, or enter its sync folder above." } else { "Detected folders added. Review the list, enable search, and save to apply." }));
        });
    }
    help(&root, "Snapx searches the local OneDrive sync folders. Download files or choose Always Keep on This Device in Finder before indexing their contents. Online-only placeholders are skipped; filename search can still list them. Opening a file may ask OneDrive to download it.");
    help(&root, "Sign in and manage synchronization in the OneDrive app. Disabling this source removes its folders from search unless they are also selected in Folders; existing indexed copies remain on disk.");
    Page {
        root,
        changes: Rc::new(move || {
            let buffer = folders.buffer();
            macos_sources::cloud_changes(
                enabled.is_active(),
                &buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a GTK display"]
    fn cloud_tab_shows_linux_message_and_keeps_settings_untouched() {
        gtk::init().unwrap();
        let settings = serde_json::json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":["/saved"]}}});
        let page = cloud_for(&settings, false);
        let mut child = page.root.first_child();
        let mut found = false;
        while let Some(widget) = child {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                found |= label.text() == macos_sources::UNSUPPORTED;
            }
            child = widget.next_sibling();
        }
        assert!(found);
        assert!((page.changes)().unwrap().is_empty());
    }
    #[test]
    #[ignore = "requires a GTK display"]
    fn cloud_tab_validates_editable_mac_drafts() {
        gtk::init().unwrap();
        let cloud = cloud_for(
            &serde_json::json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":["relative"]}}}),
            true,
        );
        assert!((cloud.changes)().is_err());
    }
}
