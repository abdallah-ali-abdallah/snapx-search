//! Preview details and presentation helpers: labels, badges, metadata and theme installation.
use super::*;

// MARK: Preview

pub(super) fn picture_widget(path: &Path) -> (gtk::ScrolledWindow, face_boxes::View) {
    let picture = gtk::Picture::for_filename(path);
    let boxes = face_boxes::View::new(&picture);
    let scroller = image_zoom::view_with_overlay(picture, Some(boxes.widget().upcast()));
    (scroller, boxes)
}

/// A row icon: an icon name, or a file path for an application's own icon.
pub(super) fn icon_widget(name: &str) -> gtk::Image {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        gtk::Image::from_icon_name("application-x-executable-symbolic")
    } else if trimmed.starts_with('/') {
        gtk::Image::from_file(trimmed)
    } else {
        gtk::Image::from_icon_name(trimmed)
    }
}

/// A row icon: symbolic names keep the theme's look, an application's own file icon is shrunk into the tile.
pub(super) fn row_icon_widget(name: &str) -> gtk::Widget {
    let trimmed = name.trim();
    if let Some(icon) = omarchy_glyph_widget(trimmed, 20) { return icon; }
    if trimmed.starts_with('/') {
        // Loading at the target size prevents large app icons from expanding their row.
        if let Ok(pixbuf) = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(trimmed, 22, 22, true) {
            let image = gtk::Image::from_pixbuf(Some(&pixbuf));
            image.set_halign(gtk::Align::Center);
            image.set_valign(gtk::Align::Center);
            image.set_hexpand(true);
            image.set_vexpand(true);
            image.add_css_class("row-icon-image");
            return image.upcast();
        }
    }
    let image = icon_widget(name);
    image.set_pixel_size(20);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image.set_hexpand(true);
    image.set_vexpand(true);
    image.add_css_class("row-icon-image");
    image.upcast()
}

/// A large muted icon centred in the media slot.
pub(super) fn centered_icon(name: &str) -> gtk::Widget {
    media_icon_widget(name, 96)
}

/// A big preview icon: symbolic names scale to `size`; an application's own file icon is shown as a picture so it
/// cannot spill past the media area.
pub(super) fn media_icon_widget(name: &str, size: i32) -> gtk::Widget {
    let trimmed = name.trim();
    if let Some(icon) = omarchy_glyph_widget(trimmed, size) { return icon; }
    if trimmed.starts_with('/') {
        // Source resolution is independent of layout size: a 1024px native icon
        // supplies Retina detail without requesting a 1024-point preview.
        let paintable = gtk::IconPaintable::for_file(&gtk::gio::File::for_path(trimmed), 256, 4);
        let picture = gtk::Picture::for_paintable(&paintable);
        picture.set_can_shrink(true);
        picture.set_size_request(size, size);
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.add_css_class("media-icon");
        return picture.upcast();
    }
    let icon_name = if trimmed.is_empty() { "application-x-executable-symbolic" } else { trimmed };
    let image = gtk::Image::from_icon_name(icon_name);
    image.set_pixel_size(size);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image.set_hexpand(true);
    image.set_vexpand(true);
    image.add_css_class("media-icon");
    image.upcast()
}

pub(super) fn omarchy_glyph_widget(name: &str, size: i32) -> Option<gtk::Widget> {
    let (font, glyph) = name.strip_prefix("omarchy-glyph:")?.split_once('\n')?;
    let font = if font.is_empty() { std::env::var("OMARCHY_MENU_FONT").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "monospace".into()) } else { font.to_string() };
    let label = gtk::Label::new(None);
    label.set_markup(&format!("<span font_family=\"{}\" size=\"{}\">{}</span>", glib::markup_escape_text(&font), size * 1024, glib::markup_escape_text(glyph)));
    label.set_halign(gtk::Align::Center); label.set_valign(gtk::Align::Center);
    label.set_hexpand(true); label.set_vexpand(true); label.add_css_class("row-icon-image");
    Some(label.upcast())
}

pub(super) fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_use_markup(false);
    label.set_xalign(0.0);
    label.add_css_class(class);
    typography::apply_tree(&label);
    label
}

pub(super) fn update_footer_shortcuts(hint: &gtk::Box, compact: bool) {
    use shortcuts::*;
    clear_box(hint);
    let open = launcher_text("Activate result", "تنفيذ إجراء النتيجة");
    let close = launcher_text("Close launcher", "إغلاق المشغّل");
    let navigation = launcher_text("Move through results", "التنقل بين النتائج");
    let complete = launcher_text("Complete the query", "إكمال عبارة البحث");
    let hints: &[(&str, &[Binding])] = if compact {
        &[(open, &[OPEN]), (close, &[DISMISS])]
    } else {
        &[(navigation, &[UP, DOWN]), (open, &[OPEN]), (complete, &[COMPLETE]), (close, &[DISMISS])]
    };
    for (description, bindings) in hints {
        let group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        group.set_tooltip_text(Some(description));
        for binding in *bindings { group.append(&keycaps(*binding)); }
        hint.append(&group);
    }
}

pub(super) fn preview_button(ui: &Ui, text: &str, primary: bool, binding: shortcuts::Binding) -> gtk::Button {
    let button = gtk::Button::new();
    shortcuts::decorate(&button, text, None, binding, None, false);
    if binding != shortcuts::OPEN {
        ui.preview_shortcuts.add(&button, binding);
    }
    button.add_css_class("preview-action");
    if primary {
        button.add_css_class("primary");
    }
    button.set_cursor_from_name(Some("pointer"));
    button
}

pub(super) fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub(super) fn icon_for(kind: &str) -> &'static str {
    match kind {
        "folder" => "folder-symbolic",
        "image" | "screenshot" => "image-x-generic-symbolic",
        "pdf" => "application-pdf-symbolic",
        "doc" => "x-office-document-symbolic",
        "audio" => "audio-x-generic-symbolic",
        "video" => "video-x-generic-symbolic",
        "code" => "text-x-script-symbolic",
        "note" => "text-x-generic-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

// MARK: Text

pub(super) fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_string())
        .unwrap_or_else(|| path.to_string())
}

pub(super) fn folder_of(path: &str) -> String {
    match Path::new(path).parent() {
        Some(parent) => paths::tilde(parent),
        None => path.to_string(),
    }
}

/// Where in the file the match is, as the badge says it: `p. 4`, `0:06`, `L12`.
pub(super) fn place_badge(hit: &FileHit) -> String {
    match hit.segment.as_str() {
        "page" | "page_image" => hit.loc.map(|loc| format!("p. {}", loc as i64)).unwrap_or_default(),
        "frame" => hit.loc.map(clock).unwrap_or_default(),
        "audio" => hit
            .loc
            .map(|loc| if hit.kind == "video" { format!("♪ {}", clock(loc)) } else { clock(loc) })
            .unwrap_or_default(),
        "lines" => match hit.loc.or(hit.focus) {
            Some(loc) => {
                let start = loc as i64;
                let end = hit.loc_end.unwrap_or(loc) as i64;
                if end != start {
                    format!("L{start}–{end}")
                } else {
                    format!("L{start}")
                }
            }
            None => String::new(),
        },
        "cells" => match hit.loc {
            Some(loc) => {
                let start = loc as i64;
                let end = hit.loc_end.unwrap_or(loc) as i64;
                if end != start {
                    format!("cells {start}–{end}")
                } else {
                    format!("cell {start}")
                }
            }
            None => String::new(),
        },
        _ => String::new(),
    }
}

/// `Kind · date · W × H · N pages · duration · size · why it matched`.
/// Raw cosine describes the best semantic segment, not a probability or the fused search rank.
pub(super) fn semantic_similarity(cosine: Option<f64>) -> Option<String> {
    let value = cosine.filter(|value| value.is_finite() && (0.0..=1.002).contains(value))?;
    Some(format!("Best semantic similarity: {:.0}%", value.clamp(-1.0, 1.0) * 100.0))
}

pub(super) fn details_line(hit: &FileHit) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(match note_source(hit) {
        Some("joplin") => "Joplin note".to_string(),
        Some("obsidian") => "Obsidian note".to_string(),
        _ => kind_title(&hit.kind, &hit.path),
    });
    if let Some(modified) = hit.modified {
        if let Some(date) = date_label(modified) {
            parts.push(date);
        }
    }
    if let (Some(width), Some(height)) = (info_number(&hit.info, "width"), info_number(&hit.info, "height")) {
        parts.push(format!("{width:.0} × {height:.0}"));
    }
    if let Some(pages) = info_number(&hit.info, "pages") {
        let pages = pages.round();
        parts.push(if pages == 1.0 { "1 page".to_string() } else { format!("{pages:.0} pages") });
    }
    if let Some(duration) = info_number(&hit.info, "duration") {
        parts.push(clock(duration));
    }
    if let Some(size) = hit.size {
        parts.push(rough_size(size));
    }
    if let Some(segment) = segment_line(hit) {
        parts.push(segment);
    }
    parts.join(" · ")
}

pub(super) fn segment_line(hit: &FileHit) -> Option<String> {
    match hit.segment.as_str() {
        "name" => Some("matched by name".into()),
        "page" => hit.loc.map(|loc| format!("page {}", loc as i64)),
        "page_image" => hit.loc.map(|loc| format!("page {} image", loc as i64)),
        "frame" => hit.loc.map(|loc| format!("frame at {}", clock(loc))),
        "audio" => hit.loc.map(|loc| format!("heard at {}", clock(loc))),
        "ocr" => Some("text in the picture".into()),
        "image" => Some("picture match".into()),
        "lines" => hit.loc.or(hit.focus).map(|loc| format!("line {}", loc as i64)),
        "cells" => hit.loc.map(|loc| format!("cell {}", loc as i64)),
        "chunk" => hit.info.get("chapter").and_then(Value::as_str)
            .map(str::trim).filter(|chapter| !chapter.is_empty())
            .map(str::to_string).or_else(|| Some("text match".into())),
        _ => None,
    }
}

pub(super) fn note_title(hit: &FileHit) -> Option<String> {
    hit.info.get("title").and_then(Value::as_str).map(str::trim).filter(|title| !title.is_empty()).map(str::to_string)
}

pub(super) fn note_source(hit: &FileHit) -> Option<&str> {
    hit.info.get("source").and_then(Value::as_str).filter(|source| *source == "joplin" || *source == "obsidian")
}

pub(super) fn kind_title(kind: &str, path: &str) -> String {
    if kind == "folder" {
        return "Folder".to_string();
    }
    if kind == "note" {
        return "Note".to_string();
    }
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let named = match extension.as_str() {
        "cbz" => Some("Comic (CBZ)"),
        "cbr" => Some("Comic (CBR)"),
        "cb7" => Some("Comic (CB7)"),
        "djvu" | "djv" => Some("DjVu"),
        "epub" | "kepub" => Some("EPUB"),
        "rs" => Some("Rust"),
        "py" => Some("Python"),
        "js" => Some("JavaScript"),
        "ts" | "tsx" => Some("TypeScript"),
        "go" => Some("Go"),
        "c" => Some("C"),
        "h" => Some("C header"),
        "cpp" | "cc" => Some("C++"),
        "java" => Some("Java"),
        "kt" => Some("Kotlin"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        "cs" => Some("C#"),
        "sh" => Some("Shell"),
        "md" => Some("Markdown"),
        "html" | "htm" => Some("HTML"),
        "css" => Some("CSS"),
        _ => None,
    };
    if let Some(name) = named {
        return name.to_string();
    }
    match kind {
        "screenshot" => "Screenshot".to_string(),
        "image" => "Image".to_string(),
        "pdf" => "PDF".to_string(),
        "doc" => "Document".to_string(),
        "audio" => "Audio".to_string(),
        "video" => "Video".to_string(),
        "code" => {
            if extension.is_empty() {
                "Code".to_string()
            } else {
                extension.to_ascii_uppercase()
            }
        }
        _ => "File".to_string(),
    }
}

pub(super) fn info_number(info: &Value, key: &str) -> Option<f64> {
    info.get(key).and_then(|value| value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()))
}

/// `%e %b %Y`, in local time, for a file's modification second.
pub(super) fn date_label(seconds: f64) -> Option<String> {
    let seconds = seconds as i64;
    glib::DateTime::from_unix_local(seconds)
        .ok()
        .and_then(|date| date.format("%e %b %Y").ok())
        .map(|text| text.trim().to_string())
}

pub(super) fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as i64;
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

pub(super) fn rough_size(size: u64) -> String {
    let mut value = size as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if value < 1000.0 || unit == "GB" {
            return if unit == "bytes" {
                format!("{value:.0} bytes")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1000.0;
    }
    format!("{size} bytes")
}

/// The passage, without the search's «match» marks, cut at a character boundary.
pub(super) fn clean_excerpt(text: &str) -> String {
    let cleaned = text.replace('«', "").replace('»', "");
    truncate_chars(cleaned.trim(), EXCERPT_LIMIT)
}

/// One line for a row's subtitle: whitespace folded, «» dropped, cut at a character boundary.
pub(super) fn excerpt_one_line(text: &str) -> String {
    let cleaned = text.replace('«', "").replace('»', "");
    let mut line = String::with_capacity(180);
    for word in cleaned.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if line.chars().count() >= 160 {
            break;
        }
    }
    truncate_chars(&line, 160)
}

pub(super) fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(limit).collect();
    cut.push('…');
    cut
}

pub(super) fn refresh_backdrop(ui: &Ui) {
    let backdrop = theme::supports_backdrop(&WidgetExt::display(&ui.window));
    if ui.backdrop_blur.replace(backdrop) != backdrop {
        apply_appearance(ui);
    }
}

pub(super) fn apply_appearance(ui: &Ui) {
    let draft = ui.theme_draft.borrow().as_ref().and_then(std::rc::Weak::upgrade);
    let preferences = setup_wizard::preview_appearance().unwrap_or_else(|| draft.as_ref().map_or_else(
        || appearance::Preferences::from_settings(&read_settings()),
        |controls| controls.draft(),
    ));
    let window = &ui.window;
    let backdrop = ui.backdrop_blur.get();
    let palette = theme::Palette::resolve(&window.settings(), preferences, backdrop);
    #[cfg(target_os = "macos")]
    macos_backdrop::set_style(preferences, palette.light, backdrop);
    if palette.light {
        window.add_css_class("appearance-light");
    } else {
        window.remove_css_class("appearance-light");
    }
    for accent in appearance::Accent::ALL {
        window.remove_css_class(accent.class());
    }
    if !palette.uses_omarchy() {
        window.add_css_class(preferences.accent.class());
    }
    let fonts = draft.as_ref().map_or_else(
        || typography::Typography::from_settings(&read_settings()),
        |controls| controls.typography(),
    );
    typography::set_current(fonts.clone());
    THEME_PROVIDER.with(|provider| provider.load_from_data(&typography::stylesheet(
        &theme::stylesheet(&palette, backdrop), &fonts, typography::system_size(&window.settings()),
    )));
    typography::apply_tree(&ui.window);
    setup_wizard::update_appearance(palette.uses_omarchy());
    SETTINGS_WINDOW.with(|slot| {
        if let Some(window) = slot.borrow().as_ref() { typography::apply_tree(window); }
    });
    if let Some(controls) = draft {
        controls.set_palette_status(palette.uses_omarchy(), backdrop);
    }
}

thread_local! {
    pub(super) static THEME_PROVIDER: gtk::CssProvider = gtk::CssProvider::new();
    pub(super) static THEME_INSTALLED: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn install_css() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    THEME_INSTALLED.with(|installed| {
        if installed.replace(true) { return; }
        THEME_PROVIDER.with(|provider| gtk::style_context_add_provider_for_display(&display, provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION));
    });
}

