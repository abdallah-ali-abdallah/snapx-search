//! User typography, with Pango font attributes on script runs rather than changing bidi order.
use std::cell::RefCell;

use gtk4::{self as gtk, prelude::*};
use serde_json::{json, Map, Value};
use unicode_segmentation::UnicodeSegmentation;

pub const MIN_SIZE: u8 = 6;
pub const MAX_SIZE: u8 = 72;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontSize {
    System,
    Points(u8),
    // Preserve the exact appearance of sizes saved before the point-size control.
    LegacyScale(u8),
}

impl FontSize {
    pub fn points(self, system: f64) -> f64 {
        match self {
            Self::System => system,
            Self::Points(size) => f64::from(size),
            Self::LegacyScale(scale) => system * f64::from(scale) / 100.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typography {
    pub family: String,
    pub arabic: String,
    pub cjk: String,
    pub size: FontSize,
}

impl Typography {
    pub fn from_settings(settings: &Value) -> Self {
        let family = |key: &str| settings.get(key).and_then(Value::as_str)
            .filter(|s| valid_family(s)).unwrap_or("").to_owned();
        Self {
            family: family("launcher_font"),
            arabic: family("launcher_font_arabic"),
            cjk: family("launcher_font_cjk"),
            size: match settings.get("launcher_font_size") {
                Some(value) => value.as_u64().map_or(FontSize::System, |size| {
                    FontSize::Points(size.clamp(u64::from(MIN_SIZE), u64::from(MAX_SIZE)) as u8)
                }),
                None => match settings.get("launcher_font_scale").and_then(Value::as_u64).unwrap_or(100).clamp(80, 150) {
                    100 => FontSize::System,
                    scale => FontSize::LegacyScale(scale as u8),
                },
            },
        }
    }

    pub fn changes(&self) -> Map<String, Value> {
        let mut changes = Map::from_iter([
            ("launcher_font".into(), json!(self.family)),
            ("launcher_font_arabic".into(), json!(self.arabic)),
            ("launcher_font_cjk".into(), json!(self.cjk)),
        ]);
        match self.size {
            FontSize::System => { changes.insert("launcher_font_size".into(), Value::Null); }
            FontSize::Points(size) => { changes.insert("launcher_font_size".into(), json!(size)); }
            FontSize::LegacyScale(_) => {}
        }
        changes
    }
}

fn valid_family(s: &str) -> bool {
    s.len() <= 256 && !s.chars().any(char::is_control)
}

thread_local! {
    static CURRENT: RefCell<Typography> = RefCell::new(Typography::from_settings(&Value::Null));
}

pub fn set_current(value: Typography) { CURRENT.with(|current| *current.borrow_mut() = value); }

/// Read GTK's desktop font size in points, including fonts specified in pixels.
pub fn system_size(settings: &gtk::Settings) -> f64 {
    let Some(name) = settings.gtk_font_name() else { return 11.0 };
    let description = gtk::pango::FontDescription::from_string(name.as_str());
    let size = f64::from(description.size()) / f64::from(gtk::pango::SCALE);
    if size <= 0.0 { return 11.0; }
    if description.is_size_absolute() {
        let dpi = f64::from(settings.gtk_xft_dpi()) / 1024.0;
        size * 72.0 / if dpi > 0.0 { dpi } else { 96.0 }
    } else {
        size
    }
}

/// Fonts supplied by Pango, rather than an executable or a hardcoded list.
pub fn families(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
    let mut names: Vec<String> = widget.pango_context().list_families().into_iter()
        .map(|family| family.name().to_string()).filter(|name| valid_family(name)).collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

/// Scale the application's fixed pixel sizes while setting the selected point size.
pub fn stylesheet(css: &str, typography: &Typography, system_size: f64) -> String {
    if typography.size == FontSize::System && typography.family.is_empty() {
        return css.to_owned();
    }
    let factor = typography.size.points(system_size) / system_size;
    let mut result = String::with_capacity(css.len() + 150);
    let mut rest = css;
    while let Some(at) = rest.find("font-size:") {
        let (before, after) = rest.split_at(at + "font-size:".len());
        result.push_str(before);
        let end = after.find(';').unwrap_or(after.len());
        let (value, remaining) = after.split_at(end);
        let trimmed = value.trim();
        if let Some(number) = trimmed.strip_suffix("px").and_then(|s| s.trim().parse::<f64>().ok()) {
            result.push_str(&format!(" {:.2}px", number * factor));
        } else {
            result.push_str(value);
        }
        rest = remaining;
    }
    result.push_str(rest);
    result.push_str("\nwindow, .panel {");
    match typography.size {
        FontSize::System => {}
        FontSize::Points(size) => result.push_str(&format!(" font-size: {size}pt;")),
        FontSize::LegacyScale(scale) => result.push_str(&format!(" font-size: {scale}%;")),
    }
    if !typography.family.is_empty() {
        // GTK CSS strings escape both quote and backslash; no control characters are accepted.
        let escaped = typography.family.replace('\\', "\\\\").replace('"', "\\\"");
        result.push_str(&format!(" font-family: \"{escaped}\", sans-serif;"));
    }
    result.push_str(" }\n");
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Script { Arabic, Cjk, Indic }

fn script(c: char) -> Option<Script> {
    match c as u32 {
        0x0900..=0x09ff | 0xa8e0..=0xa8ff => Some(Script::Indic),
        0x0600..=0x06ff | 0x0750..=0x077f | 0x0870..=0x08ff |
        0xfb50..=0xfdff | 0xfe70..=0xfeff | 0x10e60..=0x10e7f | 0x1ee00..=0x1eeff => Some(Script::Arabic),
        0x2e80..=0x2fff | 0x3040..=0x312f | 0x31a0..=0x31bf | 0x31f0..=0x31ff |
        0x3400..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff | 0x20000..=0x323af => Some(Script::Cjk),
        _ => None,
    }
}

/// Byte ranges are grapheme-aligned so combining marks stay with their base character.
fn runs(text: &str) -> Vec<(usize, usize, Script)> {
    let mut ranges: Vec<(usize, usize, Script)> = Vec::new();
    for (start, grapheme) in text.grapheme_indices(true) {
        let Some(kind) = grapheme.chars().find_map(script) else { continue };
        let end = start + grapheme.len();
        if let Some(last) = ranges.last_mut() {
            if last.1 == start && last.2 == kind { last.1 = end; continue; }
        }
        ranges.push((start, end, kind));
    }
    ranges
}

fn attributes(text: &str) -> gtk::pango::AttrList {
    let attrs = gtk::pango::AttrList::new();
    CURRENT.with(|current| {
        let typography = current.borrow();
        if !cfg!(target_os = "macos") && typography.arabic.is_empty() && typography.cjk.is_empty() { return; }
        for (start, end, kind) in runs(text) {
            let family = match kind {
                Script::Arabic => typography.arabic.as_str(),
                Script::Cjk => typography.cjk.as_str(),
                // Apple's system alias resolves Hindi to .AppleIndicFont,
                // which lacks its glyphs. The generic family uses installed
                // Indic fonts. Explicit user font choices keep their own fallback.
                Script::Indic if cfg!(target_os = "macos") && typography.family.is_empty() => "sans-serif",
                Script::Indic => "",
            };
            if family.is_empty() || end > u32::MAX as usize { continue; }
            let mut attribute: gtk::pango::Attribute = gtk::pango::AttrString::new_family(family).into();
            attribute.set_start_index(start as u32);
            attribute.set_end_index(end as u32);
            attrs.insert(attribute);
        }
    });
    attrs
}

fn apply_label(label: &gtk::Label) {
    label.set_attributes(Some(&attributes(&label.text())));
}

fn apply_entry(entry: &gtk::Entry) {
    entry.set_attributes(&attributes(&entry.text()));
}

fn apply_buffer(buffer: &gtk::TextBuffer) {
    CURRENT.with(|current| {
        let typography = current.borrow();
        let table = buffer.tag_table();
        let tag = |name: &str| {
            table.lookup(name).unwrap_or_else(|| {
                let tag = gtk::TextTag::builder().name(name).build();
                table.add(&tag);
                tag
            })
        };
        let arabic = tag("snapx-arabic-font");
        let cjk = tag("snapx-cjk-font");
        let indic = tag("snapx-indic-font");
        indic.set_family(Some("sans-serif"));
        let begin = buffer.start_iter();
        let end = buffer.end_iter();
        buffer.remove_tag(&arabic, &begin, &end);
        buffer.remove_tag(&cjk, &begin, &end);
        buffer.remove_tag(&indic, &begin, &end);
        if !cfg!(target_os = "macos") && typography.arabic.is_empty() && typography.cjk.is_empty() { return; }
        if !typography.arabic.is_empty() { arabic.set_family(Some(&typography.arabic)); }
        if !typography.cjk.is_empty() { cjk.set_family(Some(&typography.cjk)); }
        let text = buffer.text(&begin, &end, true);
        let mut previous_byte = 0;
        let mut previous_char = 0usize;
        for (start, end, kind) in runs(&text) {
            previous_char += text[previous_byte..start].chars().count();
            let start_char = previous_char;
            previous_char += text[start..end].chars().count();
            previous_byte = end;
            let chosen = match kind {
                Script::Arabic if !typography.arabic.is_empty() => &arabic,
                Script::Cjk if !typography.cjk.is_empty() => &cjk,
                Script::Indic if cfg!(target_os = "macos") && typography.family.is_empty() => &indic,
                _ => continue,
            };
            if previous_char <= i32::MAX as usize {
                buffer.apply_tag(chosen, &buffer.iter_at_offset(start_char as i32), &buffer.iter_at_offset(previous_char as i32));
            }
        }
    });
}

/// Apply to existing widgets and attach one update handler to changing text. Call again when
/// result/preview widgets are rebuilt; markup and bidi shaping remain GTK/Pango's responsibility.
pub fn apply_tree(root: &impl IsA<gtk::Widget>) {
    let enabled = CURRENT.with(|current| {
        let typography = current.borrow();
        cfg!(target_os = "macos") || !typography.arabic.is_empty() || !typography.cjk.is_empty()
    });
    fn visit(widget: &gtk::Widget, enabled: bool) {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            if enabled && !label.has_css_class("snapx-script-fonts") {
                label.add_css_class("snapx-script-fonts");
                label.connect_label_notify(apply_label);
            }
            if label.has_css_class("snapx-script-fonts") { apply_label(label); }
        } else if let Some(entry) = widget.downcast_ref::<gtk::Entry>() {
            if enabled && !entry.has_css_class("snapx-script-fonts") {
                entry.add_css_class("snapx-script-fonts");
                entry.connect_changed(apply_entry);
            }
            if entry.has_css_class("snapx-script-fonts") { apply_entry(entry); }
        } else if let Some(view) = widget.downcast_ref::<gtk::TextView>() {
            let buffer = view.buffer();
            if enabled && !view.has_css_class("snapx-script-fonts") {
                view.add_css_class("snapx-script-fonts");
                buffer.connect_changed(apply_buffer);
            }
            if view.has_css_class("snapx-script-fonts") { apply_buffer(&buffer); }
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            visit(&current, enabled);
        }
    }
    visit(root.as_ref(), enabled);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_script_ranges_keep_combining_marks_and_utf8_offsets() {
        let text = "hello سَلام 日本";
        let spans = runs(text);
        assert_eq!(&text[spans[0].0..spans[0].1], "سَلام");
        assert_eq!(spans[0].2, Script::Arabic);
        assert_eq!(&text[spans[1].0..spans[1].1], "日本");
        assert_eq!(spans[1].2, Script::Cjk);
    }

    #[test]
    fn point_sizes_preserve_system_defaults_and_legacy_settings() {
        let system = Typography::from_settings(&json!({}));
        assert_eq!(system.size, FontSize::System);
        assert_eq!(stylesheet("label { font-size: 12px; }", &system, 12.0), "label { font-size: 12px; }");
        let legacy = Typography::from_settings(&json!({"launcher_font_scale": 120}));
        assert_eq!(legacy.size, FontSize::LegacyScale(120));
        assert!(stylesheet("label { font-size: 12px; }", &legacy, 12.0).contains("font-size: 14.40px"));
        assert!(!legacy.changes().contains_key("launcher_font_size"));
        let preferences = Typography::from_settings(&json!({"launcher_font": "A\"B", "launcher_font_size": 14, "launcher_font_scale": 120}));
        assert_eq!(preferences.size, FontSize::Points(14));
        let css = stylesheet("label { font-size: 12px; }", &preferences, 12.0);
        assert!(css.contains("font-size: 14.00px"));
        assert!(css.contains("font-size: 14pt"));
        assert!(css.contains("\"A\\\"B\""));
        assert_eq!(preferences.changes()["launcher_font_size"], 14);
        assert_eq!(Typography::from_settings(&json!({"launcher_font_size": null, "launcher_font_scale": 120})).size, FontSize::System);
        assert_eq!(Typography::from_settings(&json!({"launcher_font_size": 200})).size, FontSize::Points(MAX_SIZE));
        assert_eq!(Typography::from_settings(&json!({"launcher_font": "bad\nfont"})).family, "");
    }
}
