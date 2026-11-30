//! Page-aware opening decisions shared by the action and its preview label.
use gtk4::{gio, prelude::*};

pub(super) fn default_app(path: &str) -> Option<gio::AppInfo> {
    let (content_type, _) = gio::content_type_guess(Some(path), None::<&[u8]>);
    gio::AppInfo::default_for_type(&content_type, false)
}

pub(super) fn default_viewer(path: &str) -> String {
    default_app(path).and_then(|app| app.id())
        .map(|id| id.trim_end_matches(".desktop").to_string()).unwrap_or_default()
}

pub(super) fn associated_apps(path: &str) -> Vec<(gio::AppInfo, bool)> {
    let (content_type, _) = gio::content_type_guess(Some(path), None::<&[u8]>);
    let mut apps = Vec::new();
    if let Some(app) = gio::AppInfo::default_for_type(&content_type, false) {
        apps.push((app, true));
    }
    for app in gio::AppInfo::all_for_type(&content_type) {
        if app.should_show() && (app.supports_files() || app.supports_uris())
            && !apps.iter().any(|(listed, _)| app.equal(listed))
        {
            apps.push((app, false));
        }
    }
    apps
}

pub(super) fn page_command(viewer:&str,page:f64,path:&str)->Option<(String,Vec<String>)>{
    snapx_app::actions::page_command(viewer,page,path)
}

pub(super) fn page_label(viewer: &str, page: Option<f64>, path: &str) -> String {
    match page.filter(|page| page_command(viewer, *page, path).is_some()) {
        Some(page) => format!("Open at page {}", page.max(1.0) as u64),
        None => "Open".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comic_and_djvu_use_the_viewers_page_argument_with_literal_paths() {
        for viewer in ["okularApplication_comicbook", "okularApplication_djvu", "org.kde.okular.desktop"] {
            assert_eq!(page_command(viewer, 2.0, "/books/معنى;$(literal).cbz"), Some(("okular".into(),
                vec!["-p".into(), "2".into(), "/books/معنى;$(literal).cbz".into()])));
            assert_eq!(page_label(viewer, Some(2.0), "book.cbz"), "Open at page 2");
        }
    }
    #[test]
    fn labels_never_promise_a_page_to_unknown_viewers_or_invalid_locations() {
        assert!(page_command("unknown", 2.0, "book.djvu").is_none());
        assert_eq!(page_label("unknown", Some(2.0), "book.djvu"), "Open");
        for page in [None, Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(page_label("org.kde.okular", page, "book.pdf"), "Open");
        }
    }
    #[test]
    fn supported_viewers_keep_existing_flags_and_one_based_pages() {
        for (viewer, expected) in [("org.gnome.Evince", "evince"), ("org.gnome.Papers", "papers"),
            ("atril", "atril"), ("xreader", "xreader"), ("org.pwmt.zathura", "zathura")] {
            let (program, args) = page_command(viewer, 0.0, "book.pdf").unwrap();
            assert_eq!(program, expected); assert_eq!(&args[1..], ["1", "book.pdf"]);
        }
    }
}
