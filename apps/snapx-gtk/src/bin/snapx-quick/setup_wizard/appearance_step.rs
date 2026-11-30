//! The wizard previews the same theme choices as Settings and keeps the
//! existing glass and transparency preferences.
use super::{body, note_label, tr, APPEARANCE};
use crate::{
    appearance::{Accent, Appearance, Preferences},
    localization,
    settings_theme::{mode_label, ColorControls},
};
use gtk4::{self as gtk, prelude::*};

pub(super) struct Page {
    pub(super) page: gtk::ScrolledWindow,
    colors: ColorControls,
}

pub(super) fn build(saved: Preferences) -> Page {
    let page = super::page(
        localization::tr("appearance"),
        tr(
            "Choose how Snapx looks. Your changes appear here as you go.",
            "اختار شكل Snapx، وشوف التغيير هنا وإنت بتجرّب.",
        ),
        APPEARANCE,
    );
    let content = body(&page);
    let group = crate::settings_group(&content);
    let colors = ColorControls::new(
        &group,
        saved,
        [
            "setup-theme-mode",
            "setup-theme-accent",
            "setup-theme-custom",
        ],
    );
    colors.status.set_widget_name("setup-theme-omarchy-status");
    content.append(&colors.status);
    colors.set_palette_status(false);

    let sample = gtk::Box::new(gtk::Orientation::Vertical, 10);
    sample.set_widget_name("setup-theme-preview");
    sample.add_css_class("setup-example");
    let caption = note_label(tr("Search preview", "معاينة البحث"));
    caption.add_css_class("setup-example-caption");
    sample.append(&caption);
    let query = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    query.add_css_class("setup-example-query");
    query.append(&gtk::Image::from_icon_name("system-search-symbolic"));
    query.append(&note_label(tr("a cabin beside a lake", "كوخ جنب بحيرة")));
    sample.append(&query);
    let result = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    result.add_css_class("setup-source-card");
    result.add_css_class("selected");
    let icon = gtk::Image::from_icon_name("image-x-generic-symbolic");
    icon.add_css_class("setup-icon");
    result.append(&icon);
    result.append(&note_label(tr("Lakeside cabin.jpg", "كوخ البحيرة.jpg")));
    sample.append(&result);
    content.append(&sample);

    Page { page, colors }
}

impl Page {
    pub(super) fn draft(&self) -> Preferences {
        self.colors.draft()
    }

    pub(super) fn validate(&self) -> Result<Preferences, &'static str> {
        self.colors
            .validate()
            .inspect_err(|_| self.colors.focus_custom())
    }

    pub(super) fn summary(&self) -> String {
        let prefs = self.draft();
        let mode = mode_label(prefs.mode);
        if prefs.mode == Appearance::Omarchy && !self.colors.status.get_visible() {
            return format!("{mode} · {}", localization::tr("theme_omarchy_accent"));
        }
        let accent_name = localization::tr(prefs.accent.value());
        let accent = if prefs.accent == Accent::Custom {
            format!("{accent_name} {}", prefs.custom.hex())
        } else {
            accent_name.to_owned()
        };
        if prefs.mode == Appearance::Omarchy {
            format!("{mode} → {} · {accent}", mode_label(Appearance::System))
        } else {
            format!("{mode} · {accent}")
        }
    }

    pub(super) fn set_palette_status(&self, uses_omarchy: bool) {
        self.colors.set_palette_status(uses_omarchy);
    }

    pub(super) fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        self.colors.connect_changed(changed);
    }
}
