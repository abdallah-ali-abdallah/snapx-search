//! Theme controls and the glass sample styled by the shared palette.
use super::{
    appearance::{Accent, Appearance, Color, Preferences, MAX_TRANSPARENCY},
    localization::tr,
    typography::{self, Typography},
};
use gtk4::{self as gtk, prelude::*};
use std::cell::Cell;
use std::rc::Rc;

pub struct Page {
    pub root: gtk::Box,
    pub controls: Rc<Controls>,
}

pub struct Controls {
    colors: ColorControls,
    transparency: gtk::Scale,
    glass_strength: gtk::Scale,
    font: gtk::DropDown,
    arabic_font: gtk::DropDown,
    cjk_font: gtk::DropDown,
    font_size: gtk::SpinButton,
    font_size_mode: Rc<Cell<typography::FontSize>>,
    font_system: gtk::Button,
    families: Vec<String>,
    blur_hint: gtk::Label,
}

impl Controls {
    pub fn snapshot(&self) -> Vec<String> {
        vec![
            self.colors.mode.selected().to_string(),
            self.colors.accent.selected().to_string(),
            self.colors.custom.text().to_string(),
            self.transparency.value().to_string(),
            self.glass_strength.value().to_string(),
            self.font.selected().to_string(),
            self.arabic_font.selected().to_string(),
            self.cjk_font.selected().to_string(),
            format!("{:?}", self.font_size_mode.get()),
            self.font_size.text().to_string(),
        ]
    }

    pub fn preferences(&self) -> Result<Preferences, &'static str> {
        Ok(self.with_effects(self.colors.validate()?))
    }

    pub fn draft(&self) -> Preferences {
        self.with_effects(self.colors.draft())
    }

    fn with_effects(&self, preferences: Preferences) -> Preferences {
        Preferences {
            transparency: self.transparency.value() as u8,
            glass_strength: self.glass_strength.value() as u8,
            ..preferences
        }
    }

    pub fn typography(&self) -> Typography {
        let family = |control: &gtk::DropDown| self.families.get(control.selected() as usize).cloned().unwrap_or_default();
        Typography {
            family: family(&self.font),
            arabic: family(&self.arabic_font),
            cjk: family(&self.cjk_font),
            size: self.font_size_mode.get(),
        }
    }

    pub fn commit_font_size(&self) {
        self.font_size.update();
    }

    pub fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        self.colors.connect_changed(changed.clone());
        let notify = changed.clone();
        self.transparency.connect_value_changed(move |_| notify());
        let notify = changed.clone();
        self.glass_strength.connect_value_changed(move |_| notify());
        let notify = changed.clone();
        self.font.connect_selected_notify(move |_| notify());
        let notify = changed.clone();
        self.arabic_font.connect_selected_notify(move |_| notify());
        let notify = changed.clone();
        self.cjk_font.connect_selected_notify(move |_| notify());
        let notify = changed.clone();
        self.font_size.connect_value_changed(move |_| notify());
        self.font_system.connect_clicked(move |_| changed());
    }

    pub fn set_palette_status(&self, uses_omarchy: bool, backdrop_blur: bool) {
        self.colors.set_palette_status(uses_omarchy);
        self.transparency
            .set_sensitive(backdrop_blur && self.glass_strength.value() > 0.0);
        self.blur_hint.set_text(tr("theme_blur_unavailable"));
        self.blur_hint.set_visible(!backdrop_blur);
    }
}

/// The wizard and Settings share the same theme choices, validation and Omarchy fallback.
pub(super) struct ColorControls {
    mode: gtk::DropDown,
    accent: gtk::DropDown,
    custom: gtk::Entry,
    saved: Preferences,
    last_valid_custom: Cell<Color>,
    accent_row: gtk::Widget,
    theme_accent_row: gtk::Widget,
    custom_row: gtk::Widget,
    pub(super) status: gtk::Label,
}

pub(super) fn mode_label(mode: Appearance) -> &'static str {
    match mode {
        Appearance::Dark => tr("dark"),
        Appearance::Light => tr("light"),
        Appearance::System => tr("theme_system"),
        Appearance::Omarchy => tr("theme_omarchy"),
    }
}

impl ColorControls {
    pub(super) fn new(
        group: &gtk::ListBox,
        saved: Preferences,
        [mode_name, accent_name, custom_name]: [&str; 3],
    ) -> Self {
        let mut modes = vec![Appearance::Dark, Appearance::Light, Appearance::System];
        if snapx_app::quick::integration::detect().settings
            == Some(snapx_platform_api::integration::SettingsSource::Omarchy)
        {
            modes.push(Appearance::Omarchy);
        }
        let labels: Vec<_> = modes.iter().copied().map(mode_label).collect();
        let mode = gtk::DropDown::from_strings(&labels);
        mode.set_widget_name(mode_name);
        // A preference copied from Omarchy follows the system on other desktops.
        mode.set_selected(if modes.contains(&saved.mode) { saved.mode.index() } else { Appearance::System.index() });
        super::settings_control(group, tr("appearance"), &mode);

        let accent = gtk::DropDown::from_strings(&Accent::ALL.map(|accent| tr(accent.value())));
        accent.set_widget_name(accent_name);
        accent.set_selected(saved.accent.index());
        super::settings_control(group, tr("accent"), &accent);
        let accent_row = accent
            .ancestor(gtk::ListBoxRow::static_type())
            .expect("settings control row");

        let theme_accent = gtk::Label::new(Some(tr("theme_omarchy_accent")));
        theme_accent.add_css_class("dim-label");
        super::settings_control(group, tr("accent"), &theme_accent);
        let theme_accent_row = theme_accent
            .ancestor(gtk::ListBoxRow::static_type())
            .expect("settings control row");

        let custom = gtk::Entry::new();
        custom.set_widget_name(custom_name);
        custom.set_placeholder_text(Some("#RRGGBB"));
        custom.set_text(&saved.custom.hex());
        custom.set_width_chars(10);
        custom.set_tooltip_text(Some(tr("custom_hint")));
        super::settings_control(group, tr("theme_custom_accent"), &custom);
        let custom_row = custom
            .ancestor(gtk::ListBoxRow::static_type())
            .expect("settings control row");

        let status = gtk::Label::new(Some(tr("theme_omarchy_unavailable")));
        status.set_halign(gtk::Align::Start);
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.add_css_class("dim-label");

        Self {
            mode, accent, custom, saved,
            last_valid_custom: Cell::new(saved.custom),
            accent_row, theme_accent_row, custom_row, status,
        }
    }

    pub(super) fn validate(&self) -> Result<Preferences, &'static str> {
        let preview = self.draft();
        if preview.mode != Appearance::Omarchy
            && preview.accent == Accent::Custom
            && Color::parse(self.custom.text().trim()).is_none()
        {
            return Err(tr("custom_hint"));
        }
        Ok(preview)
    }

    pub(super) fn draft(&self) -> Preferences {
        let custom =
            Color::parse(self.custom.text().trim()).unwrap_or(self.last_valid_custom.get());
        self.last_valid_custom.set(custom);
        Preferences {
            mode: Appearance::from_index(self.mode.selected()),
            accent: Accent::from_index(self.accent.selected()),
            custom,
            ..self.saved
        }
    }

    pub(super) fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        let notify = changed.clone();
        self.mode.connect_selected_notify(move |_| notify());
        let notify = changed.clone();
        self.accent.connect_selected_notify(move |_| notify());
        self.custom.connect_changed(move |_| changed());
    }

    pub(super) fn set_palette_status(&self, uses_omarchy: bool) {
        let follows_omarchy = self.mode.selected() == Appearance::Omarchy.index();
        self.accent_row.set_visible(!follows_omarchy);
        self.theme_accent_row.set_visible(uses_omarchy);
        self.custom_row
            .set_visible(!follows_omarchy && self.accent.selected() == Accent::Custom.index());
        self.status.set_visible(follows_omarchy && !uses_omarchy);
    }

    pub(super) fn focus_custom(&self) {
        self.custom.grab_focus();
    }
}

pub fn build(saved: Preferences, saved_typography: Typography) -> Page {
    let root = super::settings_page();
    let preview = gtk::Box::new(gtk::Orientation::Vertical, 0);
    preview.set_widget_name("theme-preview");
    preview.add_css_class("theme-preview");
    root.append(&preview);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("theme-preview-panel");
    preview.append(&card);
    card.append(&sample_row(
        "system-search-symbolic",
        tr("search"),
        "preview-example-entry",
    ));
    let selected = sample_row(
        "text-x-generic-symbolic",
        tr("docs"),
        "preview-example-selection",
    );
    let meta = gtk::Label::new(Some("↵"));
    meta.add_css_class("preview-example-meta");
    selected.append(&meta);
    card.append(&selected);
    let language_sample = gtk::Label::new(Some("English · العربية · 日本語"));
    language_sample.set_widget_name("theme-language-preview");
    language_sample.set_xalign(0.0);
    language_sample.set_wrap(true);
    card.append(&language_sample);

    let group = super::settings_group(&root);
    let colors = ColorControls::new(&group, saved, ["theme-mode", "theme-accent", "theme-custom-accent"]);

    let transparency = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        0.0,
        f64::from(MAX_TRANSPARENCY),
        1.0,
    );
    transparency.set_widget_name("theme-transparency");
    transparency.set_size_request(150, -1);
    transparency.set_digits(0);
    transparency.set_draw_value(true);
    transparency.set_value_pos(if super::localization::rtl() {
        gtk::PositionType::Left
    } else {
        gtk::PositionType::Right
    });
    transparency.set_format_value_func(|_, value| format!("{value:.0}%", value = value));
    transparency.set_value(f64::from(saved.transparency));
    super::settings_control(&group, tr("theme_transparency"), &transparency);

    let glass_strength = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    glass_strength.set_widget_name("theme-glass-strength");
    glass_strength.set_size_request(150, -1);
    glass_strength.set_digits(0);
    glass_strength.set_draw_value(true);
    glass_strength.set_value_pos(if super::localization::rtl() {
        gtk::PositionType::Left
    } else {
        gtk::PositionType::Right
    });
    glass_strength.set_format_value_func(|_, value| {
        if value == 0.0 {
            tr("theme_glass_off").into()
        } else {
            format!("{value:.0}%", value = value)
        }
    });
    glass_strength.set_value(f64::from(saved.glass_strength));
    super::settings_control(&group, tr("theme_glass_strength"), &glass_strength);

    super::settings_heading(&root, "Fonts", "Choose installed fonts. System uses the desktop's font and fallback.");
    let fonts_group = super::settings_group(&root);
    let mut families = vec![String::new()];
    families.extend(typography::families(&root));
    // Keep a missing saved family visible until the user explicitly changes it.
    for family in [&saved_typography.family, &saved_typography.arabic, &saved_typography.cjk] {
        if !family.is_empty() && !families.contains(family) { families.push(family.clone()); }
    }
    let names: Vec<&str> = std::iter::once(crate::localization::text("System / automatic")).chain(families.iter().skip(1).map(String::as_str)).collect();
    let make_font = |saved: &str, name: &str| {
        let choice = gtk::DropDown::from_strings(&names);
        choice.set_widget_name(name);
        choice.set_selected(families.iter().position(|family| family == saved).unwrap_or(0) as u32);
        choice.set_size_request(170, -1);
        choice
    };
    let font = make_font(&saved_typography.family, "theme-font");
    let arabic_font = make_font(&saved_typography.arabic, "theme-font-arabic");
    let cjk_font = make_font(&saved_typography.cjk, "theme-font-cjk");
    arabic_font.set_tooltip_text(Some(crate::localization::text("Noto Sans Arabic is recommended when installed. Arabic runs use this font even in mixed-language text.")));
    cjk_font.set_tooltip_text(Some(crate::localization::text("Font for Chinese, Japanese and Korean text; other scripts use the main font or system fallback.")));
    super::settings_control(&fonts_group, "Main font", &font);
    super::settings_control(&fonts_group, "Arabic font", &arabic_font);
    super::settings_control(&fonts_group, "CJK font", &cjk_font);
    let system_size = typography::system_size(&root.settings());
    let font_size_mode = Rc::new(Cell::new(saved_typography.size));
    let resetting_size = Rc::new(Cell::new(false));
    let font_size = gtk::SpinButton::with_range(f64::from(typography::MIN_SIZE), f64::from(typography::MAX_SIZE), 1.0);
    font_size.set_widget_name("theme-font-size");
    font_size.set_numeric(true);
    font_size.set_digits(0);
    font_size.set_value(saved_typography.size.points(system_size).round());
    let unit = gtk::Label::new(Some("pt"));
    let font_system = gtk::Button::with_label(crate::localization::text("System"));
    font_system.set_widget_name("theme-font-size-system");
    font_system.set_tooltip_text(Some(crate::localization::text("Use the desktop's text size")));
    font_system.set_sensitive(saved_typography.size != typography::FontSize::System);
    {
        let mode = font_size_mode.clone();
        let resetting = resetting_size.clone();
        let system = font_system.downgrade();
        font_size.connect_value_changed(move |spin| {
            if !resetting.get() {
                mode.set(typography::FontSize::Points(spin.value_as_int() as u8));
                if let Some(system) = system.upgrade() { system.set_sensitive(true); }
            }
        });
    }
    {
        let mode = font_size_mode.clone();
        let resetting = resetting_size.clone();
        let size = font_size.downgrade();
        font_system.connect_clicked(move |button| {
            mode.set(typography::FontSize::System);
            resetting.set(true);
            if let Some(size) = size.upgrade() { size.set_value(system_size.round()); }
            resetting.set(false);
            button.set_sensitive(false);
        });
    }
    let size_control = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    size_control.append(&font_size);
    size_control.append(&unit);
    size_control.append(&font_system);
    super::settings_control(&fonts_group, "Text size", &size_control);

    let blur_hint = gtk::Label::new(Some(tr("theme_tint_fallback")));
    blur_hint.set_widget_name("theme-blur-hint");
    blur_hint.set_halign(gtk::Align::Start);
    blur_hint.set_wrap(true);
    blur_hint.add_css_class("dim-label");
    root.append(&blur_hint);

    colors.status.set_widget_name("theme-omarchy-status");
    root.append(&colors.status);

    let controls = Rc::new(Controls {
        colors,
        transparency,
        glass_strength,
        font,
        arabic_font,
        cjk_font,
        font_size,
        font_size_mode,
        font_system,
        families,
        blur_hint,
    });
    controls.set_palette_status(false, true);
    Page { root, controls }
}

fn sample_row(icon: &str, text: &str, class: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class(class);
    let icon = gtk::Image::from_icon_name(icon);
    icon.add_css_class("preview-example-icon");
    row.append(&icon);
    let label = gtk::Label::new(Some(crate::localization::text(text)));
    label.set_halign(gtk::Align::Start);
    label.set_hexpand(true);
    row.append(&label);
    row
}
