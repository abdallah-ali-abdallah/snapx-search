//! One navigation registry shared by the sidebar and mounted page titles.
use super::{gtk, launcher_text, localization, settings_mcp};
use gtk::prelude::*;

pub(super) struct Page {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
}
pub(super) fn pages() -> Vec<Page> {
    [
        (
            "general",
            localization::tr("tab_general"),
            "emblem-system-symbolic",
        ),
        (
            "theme",
            localization::tr("tab_theme"),
            "preferences-desktop-appearance-symbolic",
        ),
        (
            "search_engine",
            localization::tr("tab_search_engine"),
            "system-search-symbolic",
        ),
        (
            "launcher",
            launcher_text("Launcher", "المشغل"),
            "applications-system-symbolic",
        ),
        ("mcp", settings_mcp::title(), "network-workgroup-symbolic"),
        (
            "history",
            localization::tr("tab_history"),
            "document-open-recent-symbolic",
        ),
        (
            "folders",
            localization::tr("tab_folders"),
            "folder-symbolic",
        ),
        (
            "maps",
            launcher_text("Offline maps", "خرائط دون اتصال"),
            "mark-location-symbolic",
        ),
        (
            "ocr",
            launcher_text("OCR and extraction", "التعرّف على النصوص والاستخراج"),
            "document-edit-symbolic",
        ),
        (
            "face-indexing",
            launcher_text("Face indexing", "فهرسة الوجوه"),
            "image-x-generic-symbolic",
        ),
        (
            "people",
            launcher_text("People", "الأشخاص"),
            "system-users-symbolic",
        ),
        (
            "notes",
            launcher_text("Notes", "الملاحظات"),
            "x-office-document-symbolic",
        ),
        (
            "remote_cloud",
            launcher_text("Remote cloud server", "خادم سحابي بعيد"),
            "network-server-symbolic",
        ),
        (
            "code",
            localization::tr("code"),
            "utilities-terminal-symbolic",
        ),
        (
            "containers",
            launcher_text("Containers", "الحاويات"),
            "applications-system-symbolic",
        ),
        (
            "indexing",
            localization::tr("tab_indexing_status"),
            "view-refresh-symbolic",
        ),
        (
            "database",
            localization::tr("tab_database"),
            "drive-harddisk-symbolic",
        ),
        (
            "backup",
            launcher_text("Backup & Restore", "النسخ الاحتياطي والاستعادة"),
            "document-save-symbolic",
        ),
        (
            "doctor",
            launcher_text("Doctor", "التشخيص"),
            "dialog-information-symbolic",
        ),
    ]
    .into_iter()
    .map(|(id, title, icon)| Page { id, title, icon })
    .collect()
}
pub(super) fn mount(stack: &gtk::Stack, id: &str, page: &impl IsA<gtk::Widget>) {
    let spec = pages()
        .into_iter()
        .find(|page| page.id == id)
        .expect("registered settings page");
    assert!(stack.child_by_name(id).is_none(), "duplicate settings page");
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(page));
    stack.add_titled(&scroll, Some(id), spec.title);
}
pub(super) fn sidebar(pages: Option<&gtk::Stack>) -> gtk::ListBox {
    let sidebar = gtk::ListBox::new();
    sidebar.set_selection_mode(gtk::SelectionMode::Single);
    sidebar.set_size_request(170, -1);
    sidebar.add_css_class("snapx-settings-sidebar");
    sidebar.set_header_func(|row, _| {
        let key = match row.widget_name().as_str() {
            "general" => "group_app_search",
            "folders" => "group_sources",
            "indexing" => "group_index_diagnostics",
            _ => {
                row.set_header(None::<&gtk::Widget>);
                return;
            }
        };
        let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
        header.add_css_class("snapx-sidebar-section");
        if key != "group_app_search" {
            header.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        let label = gtk::Label::new(Some(localization::tr(key)));
        label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
        label.set_wrap(true);
        label.add_css_class("snapx-sidebar-section-label");
        header.append(&label);
        row.set_header(Some(&header));
    });
    for spec in self::pages() {
        if pages.is_some_and(|pages| pages.child_by_name(spec.id).is_none()) {
            continue;
        }
        let (name, title, icon) = (spec.id, spec.title, spec.icon);
        let row = gtk::ListBoxRow::new();
        row.set_widget_name(name);
        let contents = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let image = gtk::Image::from_icon_name(icon);
        image.set_pixel_size(16);
        contents.append(&image);
        let label = gtk::Label::new(Some(crate::localization::text(title)));
        label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
        contents.append(&label);
        row.set_child(Some(&contents));
        sidebar.append(&row);
    }
    sidebar
}

#[cfg(test)]
mod tests {
    #[test]
    fn settings_symbolic_icons_are_bundled_for_macos() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sources = workspace.join("apps/snapx-gtk/src/bin/snapx-quick");
        let icons = workspace.join("app/data/icons/Snapx/scalable");
        for entry in std::fs::read_dir(sources).unwrap().flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("settings") || entry.path().extension().is_none_or(|ext| ext != "rs") { continue; }
            let source = std::fs::read_to_string(entry.path()).unwrap();
            for name in source.split('"').filter(|name| name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && name.ends_with("-symbolic") && name.chars().all(|c| c.is_ascii_lowercase() || c == '-')) {
                assert!(icons.join(format!("{name}.svg")).is_file(), "Settings icon is not bundled: {name}");
            }
        }
    }
    #[test]
    fn page_ids_are_unique_and_mcp_has_one_dedicated_destination() {
        let pages = super::pages();
        let ids: std::collections::HashSet<_> = pages.iter().map(|page| page.id).collect();
        assert_eq!(ids.len(), pages.len());
        assert_eq!(pages.iter().filter(|page| page.id == "mcp").count(), 1);
        assert!(pages
            .iter()
            .all(|page| !page.title.is_empty() && !page.icon.is_empty()));
    }
}
