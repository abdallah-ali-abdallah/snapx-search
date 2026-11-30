//! Launcher appearance preference and GTK theme fallback.
use gtk4::{glib, prelude::*};
use serde_json::{Map, Value};

pub const DEFAULT_TRANSPARENCY: u8 = 15;
pub const MAX_TRANSPARENCY: u8 = 25;
pub const DEFAULT_GLASS_STRENGTH: u8 = 50;
pub const CUSTOM_ACCENT: Color = Color([130, 183, 255]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub mode: Appearance,
    pub accent: Accent,
    pub custom: Color,
    pub transparency: u8,
    pub glass_strength: u8,
}

impl Preferences {
    pub fn from_settings(settings: &Value) -> Self {
        Self {
            mode: Appearance::parse(settings.get("launcher_appearance").and_then(Value::as_str)),
            accent: Accent::parse(settings.get("launcher_accent").and_then(Value::as_str)),
            custom: settings.get("launcher_custom_accent").and_then(Value::as_str).and_then(Color::parse)
                .unwrap_or(CUSTOM_ACCENT),
            transparency: settings.get("launcher_transparency").and_then(Value::as_u64)
                .map(|value| value.min(u64::from(MAX_TRANSPARENCY)) as u8).unwrap_or(DEFAULT_TRANSPARENCY),
            glass_strength: settings.get("launcher_glass_strength").and_then(Value::as_u64)
                .map(|value| value.min(100) as u8)
                .unwrap_or_else(|| if settings.get("launcher_transparency").and_then(Value::as_u64) == Some(0) { 0 } else { DEFAULT_GLASS_STRENGTH }),
        }
    }

    pub fn changes(self) -> Map<String, Value> {
        Map::from_iter([
            ("launcher_appearance".into(), self.mode.value().into()),
            ("launcher_accent".into(), self.accent.value().into()),
            ("launcher_custom_accent".into(), self.custom.hex().into()),
            ("launcher_transparency".into(), self.transparency.into()),
            ("launcher_glass_strength".into(), self.glass_strength.into()),
        ])
    }
}

impl Default for Preferences {
    fn default() -> Self { Self::from_settings(&Value::Null) }
}

const COLOR_SCHEME: &str = "gtk-interface-color-scheme";

/// Listen to the desktop color preference on newer GTK, and to the legacy GTK theme hints.
pub fn watch_system(widget: &impl IsA<gtk4::Widget>, notify: impl Fn() + Clone + 'static) {
    let settings = widget.settings();
    let handlers: Vec<_> = [COLOR_SCHEME, "gtk-theme-name", "gtk-application-prefer-dark-theme"].into_iter()
        .filter(|property| settings.find_property(property).is_some())
        .map(|property| {
            let notify = notify.clone();
            settings.connect_notify_local(Some(property), move |_, _| notify())
        }).collect();
    let handlers = std::cell::RefCell::new(handlers);
    widget.connect_destroy(move |_| {
        for handler in handlers.take() { settings.disconnect(handler); }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance { Dark, Light, System, Omarchy }

impl Appearance {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("light") => Self::Light,
            Some("system") => Self::System,
            Some("omarchy") => Self::Omarchy,
            _ => Self::Dark,
        }
    }
    pub fn value(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
            Self::Omarchy => "omarchy",
        }
    }
    pub fn from_index(index: u32) -> Self {
        match index { 1 => Self::Light, 2 => Self::System, 3 => Self::Omarchy, _ => Self::Dark }
    }
    pub fn index(self) -> u32 {
        match self { Self::Dark => 0, Self::Light => 1, Self::System => 2, Self::Omarchy => 3 }
    }
    pub fn light(self, prefer_dark: bool, theme: Option<&str>) -> bool {
        match self {
            Self::Dark => false, Self::Light => true,
            Self::System | Self::Omarchy => {
                !prefer_dark && !theme.unwrap_or("").to_ascii_lowercase().contains("dark")
            }
        }
    }

    pub fn resolve(self, settings: &gtk4::Settings) -> bool {
        if matches!(self, Self::System | Self::Omarchy) && settings.find_property(COLOR_SCHEME).is_some() {
            let value = settings.property_value(COLOR_SCHEME);
            match glib::EnumValue::from_value(&value).map(|(_, scheme)| scheme.nick()) {
                Some("light") => return true,
                Some("dark") => return false,
                _ => {}
            }
        }
        self.light(settings.is_gtk_application_prefer_dark_theme(), settings.gtk_theme_name().as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_and_missing_preferences_keep_existing_dark_appearance() {
        assert_eq!(Appearance::parse(None), Appearance::Dark);
        assert_eq!(Appearance::parse(Some("garbage")), Appearance::Dark);
        for value in [Appearance::Dark, Appearance::Light, Appearance::System, Appearance::Omarchy] {
            assert_eq!(Appearance::parse(Some(value.value())), value);
            assert_eq!(Appearance::from_index(value.index()), value);
        }
    }
    #[test]
    fn system_follows_gtk_preference_or_dark_named_theme() {
        assert!(!Appearance::System.light(true, Some("Adwaita")));
        assert!(!Appearance::System.light(false, Some("Adwaita-dark")));
        assert!(Appearance::System.light(false, Some("Adwaita")));
        assert!(Appearance::Light.light(true, None));
        assert!(!Appearance::Dark.light(false, None));
    }

    #[test]
    fn preferences_keep_legacy_choices_and_bound_transparency() {
        let old = serde_json::json!({"launcher_appearance":"light", "launcher_accent":"custom", "launcher_custom_accent":"#12AB90"});
        let mut preferences = Preferences::from_settings(&old);
        assert_eq!(preferences.mode, Appearance::Light);
        assert_eq!(preferences.accent, Accent::Custom);
        assert_eq!(preferences.custom.hex(), "#12ab90");
        assert_eq!(preferences.transparency, DEFAULT_TRANSPARENCY);
        assert_eq!(preferences.glass_strength, DEFAULT_GLASS_STRENGTH);
        preferences.transparency = 0;
        assert_eq!(Preferences::from_settings(&Value::Object(preferences.changes())), preferences);
        assert_eq!(Preferences::from_settings(&serde_json::json!({"launcher_transparency":999})).transparency, MAX_TRANSPARENCY);
        assert_eq!(Preferences::from_settings(&serde_json::json!({"launcher_glass_strength":999})).glass_strength, 100);
        assert_eq!(Preferences::from_settings(&serde_json::json!({"launcher_transparency":0})).glass_strength, 0);
        assert_eq!(Preferences::from_settings(&serde_json::json!({"launcher_transparency":0,"launcher_glass_strength":50})).glass_strength, 50);
        assert_eq!(Preferences::from_settings(&serde_json::json!({"launcher_transparency":"bad"})), Preferences::default());
    }
}

/// Fixed class names only; settings never become CSS text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent { Amber, Blue, Green, Purple, Black, Custom }
impl Accent {
    pub const ALL: [Self; 6] = [Self::Amber, Self::Blue, Self::Green, Self::Purple, Self::Black, Self::Custom];

    pub fn parse(value: Option<&str>) -> Self {
        Self::ALL.into_iter().find(|accent| Some(accent.value()) == value).unwrap_or(Self::Amber)
    }
    pub fn value(self) -> &'static str {
        match self {
            Self::Amber => "amber",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Purple => "purple",
            Self::Black => "black",
            Self::Custom => "custom",
        }
    }
    pub fn class(self) -> &'static str {
        match self {
            Self::Amber => "accent-amber",
            Self::Blue => "accent-blue",
            Self::Green => "accent-green",
            Self::Purple => "accent-purple",
            Self::Black => "accent-black",
            Self::Custom => "accent-custom",
        }
    }
    pub fn index(self) -> u32 { Self::ALL.iter().position(|accent| *accent == self).unwrap() as u32 }
    pub fn from_index(index: u32) -> Self { Self::ALL.get(index as usize).copied().unwrap_or(Self::Amber) }
}

/// Only a six-digit hex RGB color is accepted; no user text enters CSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 3]);
impl Color {
    pub fn parse(value: &str) -> Option<Self> {
        let bytes = value.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) { return None; }
        Some(Self([u8::from_str_radix(&value[1..3], 16).ok()?, u8::from_str_radix(&value[3..5], 16).ok()?, u8::from_str_radix(&value[5..7], 16).ok()?]))
    }
    pub fn hex(self) -> String { format!("#{:02x}{:02x}{:02x}", self.0[0], self.0[1], self.0[2]) }
    pub(super) fn luminance(self) -> f64 {
        let rgb = self.0.map(|n| { let x = f64::from(n) / 255.0; if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) } });
        0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
    }
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance()); (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    pub fn button_foreground(self) -> Self {
        let black = Self([0, 0, 0]); let white = Self([255, 255, 255]);
        if self.contrast(black) >= self.contrast(white) { black } else { white }
    }
}

#[cfg(test)]
mod accent_tests {
    use super::Accent;
    fn luminance(rgb: [u8; 3]) -> f64 {
        let v = rgb.map(|n| { let x = n as f64 / 255.0; if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) } });
        0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
    }
    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (a,b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn fixed_palette_round_trips_and_uses_safe_defaults() {
        for value in Accent::ALL {
            assert_eq!(Accent::parse(Some(value.value())), value);
            assert_eq!(Accent::from_index(value.index()), value);
            assert!(value.class().starts_with("accent-"));
        }
        assert_eq!(Accent::parse(Some("blue; color: red")), Accent::Amber);
        assert_eq!(Accent::from_index(999), Accent::Amber);
    }
    #[test]
    fn palette_text_contrast_meets_wcag_aa() {
        // Dark checked-chip text/background, light checked-chip text/background,
        // and dark text on primary button backgrounds used in both modes.
        for (dark_fg, dark_bg, light_fg, light_bg, button, button_fg) in [
            ([224,134,47], [44,33,24], [136,68,10], [246,223,201], [224,134,47], [36,26,16]),
            ([130,183,255], [24,42,64], [23,75,131], [218,234,255], [130,183,255], [16,24,32]),
            ([131,215,173], [23,49,37], [22,91,60], [218,244,229], [131,215,173], [16,30,23]),
            ([205,175,255], [45,31,64], [88,49,135], [237,225,255], [205,175,255], [27,20,36]),
        ] {
            assert!(contrast(dark_fg, dark_bg) >= 4.5);
            assert!(contrast(light_fg, light_bg) >= 4.5);
            assert!(contrast(button, button_fg) >= 4.5);
        }
    }
    #[test]
    fn custom_hex_validation_and_contrast() {
        use super::Color;
        for invalid in ["#123", "#abcdef; color:red", "red", "#ééé", "#0000000", "#ghijkl", " #ffffff"] { assert!(Color::parse(invalid).is_none()); }
        assert_eq!(Color::parse("#Ab12fF").unwrap().hex(), "#ab12ff");
        for raw in [[0,0,0], [255,255,255], [255,0,0], [0,255,0], [0,0,255], [127,127,127]] {
            let color = Color(raw);
            assert!(color.button_foreground().contrast(color) >= 4.5);
        }
    }

}
