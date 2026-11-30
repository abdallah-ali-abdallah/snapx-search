//! Palette and glass surfaces shared by the launcher and Settings preview.
use super::{
    appearance::{Accent, Appearance, Color, Preferences},
    omarchy_colors::{self, Colors},
};
use gtk4::{gdk, prelude::*};

fn blend(a: Color, b: Color, amount: f64) -> Color {
    Color(std::array::from_fn(|i| {
        (f64::from(a.0[i]) * (1.0 - amount) + f64::from(b.0[i]) * amount).round() as u8
    }))
}

fn readable(color: Color, background: Color) -> Color {
    let target = background.button_foreground();
    toward(color, target, |candidate| {
        candidate.contrast(background) >= 4.5
    })
}

fn toward(color: Color, target: Color, accepts: impl Fn(Color) -> bool) -> Color {
    (0..=255)
        .map(|step| blend(color, target, f64::from(step) / 255.0))
        .find(|candidate| accepts(*candidate))
        .unwrap_or(target)
}

fn glass_stops(
    surface: Color,
    strength: f64,
    readable: impl Fn(Color) -> bool,
) -> Option<[Color; 3]> {
    if strength == 0.0 {
        return None;
    }
    Some(
        [
            blend(surface, WHITE, strength * 0.10),
            surface,
            blend(surface, BLACK, strength * 0.06),
        ]
        .map(|color| toward(color, surface, &readable)),
    )
}

pub fn supports_backdrop(display: &gdk::Display) -> bool {
    #[cfg(target_os = "macos")]
    if display.type_().name() == "GdkMacosDisplay" {
        return super::macos_backdrop::available();
    }
    const PROTOCOL: &str = "ext_background_effect_manager_v1";
    if (gtk4::major_version(), gtk4::minor_version()) < (4, 24)
        || display.type_().name() != "GdkWaylandDisplay"
        || std::env::var("GDK_WAYLAND_DISABLE")
            .is_ok_and(|value| value.split(',').any(|name| name.trim() == PROTOCOL))
    {
        return false;
    }
    // Wayland is an optional GDK backend. Look up its public registry query only on Wayland.
    unsafe {
        let symbol = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"gdk_wayland_display_query_registry".as_ptr(),
        );
        if symbol.is_null() {
            return false;
        }
        let query: unsafe extern "C" fn(
            *mut gdk::ffi::GdkDisplay,
            *const libc::c_char,
        ) -> libc::c_int = std::mem::transmute(symbol);
        query(
            display.as_ptr(),
            c"ext_background_effect_manager_v1".as_ptr(),
        ) != 0
            && super::window_actions::backdrop_blur_enabled()
    }
}

pub fn dark_appearance(widget: &impl IsA<gtk4::Widget>, fallback: bool) -> bool {
    widget
        .root()
        .and_downcast::<gtk4::Window>()
        .map_or(fallback, |window| !window.has_css_class("appearance-light"))
}

#[allow(deprecated)]
pub fn drawing_color(
    widget: &impl IsA<gtk4::Widget>,
    name: &str,
    fallback: (f64, f64, f64),
) -> (f64, f64, f64) {
    widget
        .style_context()
        .lookup_color(name)
        .map_or(fallback, |color| {
            (
                color.red().into(),
                color.green().into(),
                color.blue().into(),
            )
        })
}

const SELECTION: f64 = 0.10;
const BLACK: Color = Color([0; 3]);
const WHITE: Color = Color([255; 3]);

struct ControlColors {
    track: Color,
    edge: Color,
    fill: Color,
    thumb: Color,
}

pub struct Palette {
    surface: Color,
    foreground: Color,
    secondary: Color,
    muted: Color,
    footer: Color,
    field: Color,
    media: Color,
    success: Color,
    error: Color,
    selection: Option<Color>,
    accent: Color,
    accent_text: Color,
    opacity: f64,
    glass: Option<[Color; 3]>,
    pub light: bool,
}

impl Palette {
    pub fn resolve(settings: &gtk4::Settings, preferences: Preferences, backdrop: bool) -> Self {
        let colors = (preferences.mode == Appearance::Omarchy)
            .then(omarchy_colors::load)
            .flatten();
        Self::new(
            preferences.mode.resolve(settings),
            preferences,
            backdrop,
            colors,
        )
    }

    pub fn new(
        light: bool,
        preferences: Preferences,
        backdrop: bool,
        omarchy: Option<Colors>,
    ) -> Self {
        let omarchy = omarchy.filter(|_| preferences.mode == Appearance::Omarchy);
        let light = omarchy.map_or(light, |colors| colors.light);
        let accent = match preferences.accent {
            Accent::Amber => Color([244, 183, 94]),
            Accent::Blue => Color([130, 183, 255]),
            Accent::Green => Color([131, 215, 173]),
            Accent::Purple => Color([205, 175, 255]),
            Accent::Black => BLACK,
            Accent::Custom => preferences.custom,
        };
        let (surface, foreground, muted, worst_backdrop) = if light {
            (
                Color([242, 245, 249]),
                Color([26, 29, 36]),
                Color([67, 76, 92]),
                BLACK,
            )
        } else {
            (
                Color([24, 28, 37]),
                Color([247, 248, 252]),
                Color([195, 201, 213]),
                WHITE,
            )
        };
        let strength = f64::from(preferences.glass_strength) / 100.0;
        let transmission = if backdrop && strength > 0.0 {
            f64::from(preferences.transparency) / 100.0
        } else {
            0.0
        };
        let selected_on = |color| {
            blend(
                blend(color, worst_backdrop, transmission),
                foreground,
                SELECTION,
            )
        };
        let glass = glass_stops(surface, strength, |color| {
            foreground.contrast(selected_on(color)) >= 4.5
        });
        let worst_selected = glass
            .unwrap_or([surface; 3])
            .map(selected_on)
            .into_iter()
            .min_by(|a, b| foreground.contrast(*a).total_cmp(&foreground.contrast(*b)))
            .unwrap();
        let mut palette = Self {
            surface,
            foreground,
            secondary: if light {
                Color([48, 57, 73])
            } else {
                Color([227, 231, 238])
            },
            footer: if light {
                Color([233, 237, 243])
            } else {
                Color([29, 34, 44])
            },
            field: if light {
                Color([248, 250, 253])
            } else {
                Color([35, 41, 52])
            },
            media: if light {
                Color([231, 235, 241])
            } else {
                Color([22, 26, 35])
            },
            success: if light {
                Color([39, 108, 74])
            } else {
                Color([151, 217, 181])
            },
            error: if light {
                Color([175, 50, 50])
            } else {
                Color([255, 170, 160])
            },
            selection: None,
            accent,
            light,
            opacity: 1.0 - transmission,
            glass,
            muted: readable(muted, worst_selected),
            accent_text: readable(accent, worst_selected),
        };
        if let Some(colors) = omarchy {
            palette.apply_omarchy(colors, strength, transmission);
        }
        palette
    }

    pub fn uses_omarchy(&self) -> bool {
        self.selection.is_some()
    }

    fn apply_omarchy(&mut self, colors: Colors, strength: f64, transmission: f64) {
        let (ink, base) = if self.light {
            (BLACK, WHITE)
        } else {
            (WHITE, BLACK)
        };
        // Keep the palette legible even with custom colors and a high-contrast wallpaper.
        self.surface = toward(colors.background, base, |color| {
            blend(color, ink, transmission).contrast(ink) >= 4.5
        });
        let surface = self.surface;
        let for_text = |color| toward(color, base, |candidate| candidate.contrast(ink) >= 4.5);
        self.field = for_text(
            colors
                .lighter_background
                .unwrap_or_else(|| blend(surface, ink, 0.07)),
        );
        self.footer = for_text(
            colors
                .dark_background
                .unwrap_or_else(|| blend(surface, base, 0.12)),
        );
        self.media = for_text(colors.darker_background.unwrap_or(self.footer));
        let selection = for_text(
            colors
                .selection
                .unwrap_or_else(|| blend(surface, ink, SELECTION)),
        );
        self.selection = Some(selection);
        self.accent = colors.accent.unwrap_or(colors.foreground);
        self.glass = glass_stops(surface, strength, |color| {
            blend(color, ink, transmission).contrast(ink) >= 4.5
        });

        let backgrounds = self
            .glass
            .unwrap_or([surface; 3])
            .into_iter()
            .flat_map(|color| {
                [
                    blend(color, ink, transmission),
                    blend(color, base, transmission),
                ]
            })
            .chain([selection, self.field, self.footer, self.media]);
        let readable = |color| {
            toward(color, ink, |candidate| {
                backgrounds
                    .clone()
                    .all(|background| candidate.contrast(background) >= 4.5)
            })
        };
        self.foreground = readable(colors.foreground);
        self.secondary = readable(blend(self.foreground, surface, 0.14));
        self.muted = readable(
            colors
                .muted
                .unwrap_or_else(|| blend(surface, self.foreground, 0.7)),
        );
        self.accent_text = readable(self.accent);
        self.success = readable(colors.success.unwrap_or(self.success));
        self.error = readable(colors.error.unwrap_or(self.error));
    }

    fn button(&self) -> Color {
        if self.light && !self.uses_omarchy() {
            readable(self.accent, WHITE)
        } else {
            self.accent
        }
    }

    // Search icons sit on an almost-opaque field, not directly on the glass.
    // Use that surface for contrast so colors don't all fade toward white.
    fn field_accent(&self) -> Color {
        let backdrop = if self.light { BLACK } else { WHITE };
        let background = blend(
            self.field,
            backdrop,
            if self.opacity < 1.0 { 0.05 } else { 0.0 },
        );
        readable(self.accent, background)
    }

    fn button_edge(&self) -> Color {
        let button = self.button();
        if button.contrast(self.surface) < 3.0 || button.contrast(self.field) < 3.0 {
            readable(self.accent, self.field)
        } else {
            button
        }
    }

    fn control_colors(&self) -> ControlColors {
        let ink = self.field.button_foreground();
        let track = toward(blend(self.field, ink, 0.18), self.field, |color| {
            color.contrast(ink) >= 4.5
        });
        let edge = toward(blend(self.field, self.foreground, 0.45), ink, |color| {
            color.contrast(self.field) >= 3.0
        });
        let fill = toward(self.accent, ink, |color| {
            color.contrast(track) >= 3.0 && color.contrast(self.field) >= 3.0
        });
        let thumb = toward(self.foreground, ink, |color| {
            color.contrast(track) >= 4.5 && color.contrast(self.field) >= 4.5
        });
        ControlColors {
            track,
            edge,
            fill,
            thumb,
        }
    }

    fn control_selection(&self, tint: f64) -> Color {
        let color = self
            .selection
            .unwrap_or_else(|| blend(self.field, self.accent, tint));
        toward(color, self.field, |color| {
            color.contrast(self.foreground) >= 4.5
        })
    }

    fn edge(&self) -> String {
        if self.uses_omarchy() {
            format!("alpha({}, 0.19)", self.foreground.hex())
        } else if self.light {
            "rgba(25, 35, 54, 0.19)".into()
        } else {
            "rgba(234, 241, 255, 0.19)".into()
        }
    }

    fn selection(&self) -> String {
        self.selection.map_or_else(
            || format!("alpha({}, {SELECTION})", self.foreground.hex()),
            Color::hex,
        )
    }

    fn glass_background(&self) -> String {
        self.glass_background_with_opacity(self.opacity)
    }

    fn glass_background_with_opacity(&self, opacity: f64) -> String {
        let Some(stops) = self.glass else {
            return if opacity == 1.0 {
                self.surface.hex()
            } else {
                format!("alpha({}, {:.3})", self.surface.hex(), opacity)
            };
        };
        let [highlight, center, base] = stops.map(|color| {
            if opacity == 1.0 {
                color.hex()
            } else {
                format!("alpha({}, {:.3})", color.hex(), opacity)
            }
        });
        format!("linear-gradient(153deg, {highlight} 0%, {center} 38%, {base} 100%)")
    }

    pub fn preview_styles(&self) -> String {
        let button = self.button();
        format!(
            ".theme-preview-panel {{ background: {}; color: {}; border-color: {}; }}
             .theme-preview-panel .preview-example-selection {{ background-color: {}; }}
             .theme-preview-panel .preview-example-icon {{ color: {}; background: {}; border-radius: 5px; padding: 3px; }}
             .theme-preview-panel .preview-example-meta {{ background-color: {}; color: {}; border: 1px solid {}; border-radius: 5px; padding: 1px 5px; }}",
            self.glass_background(),
            self.foreground.hex(),
            self.edge(),
            self.selection(),
            self.field_accent().hex(),
            self.field.hex(),
            button.hex(),
            button.button_foreground().hex(),
            self.button_edge().hex(),
        )
    }
}

pub fn stylesheet(palette: &Palette, backdrop: bool) -> String {
    let button = palette.button();
    let controls = palette.control_colors();
    let mut css = String::new();
    for (name, value) in [
        ("surface", palette.surface.hex()),
        ("selection", palette.selection()),
        ("control_selection", palette.control_selection(0.16).hex()),
        ("text_selection", palette.control_selection(0.28).hex()),
        ("control_track", controls.track.hex()),
        ("control_edge", controls.edge.hex()),
        ("control_fill", controls.fill.hex()),
        ("control_thumb", controls.thumb.hex()),
        ("footer", palette.footer.hex()),
        ("field", palette.field.hex()),
        ("media", palette.media.hex()),
        ("fg", palette.foreground.hex()),
        ("secondary", palette.secondary.hex()),
        ("muted", palette.muted.hex()),
        ("ink", palette.foreground.hex()),
        ("edge", palette.edge()),
        (
            "sheen",
            if palette.light {
                "rgba(255, 255, 255, 0.66)"
            } else {
                "rgba(236, 244, 255, 0.09)"
            }
            .into(),
        ),
        ("shadow", "#000000".into()),
        ("success", palette.success.hex()),
        ("error", palette.error.hex()),
        ("accent", palette.accent.hex()),
        ("accent_text", palette.accent_text.hex()),
        ("field_accent", palette.field_accent().hex()),
        ("button", button.hex()),
        ("button_edge", palette.button_edge().hex()),
        ("button_text", button.button_foreground().hex()),
    ] {
        css.push_str(&format!("@define-color sx_{name} {value};\n"));
    }
    css.push_str(include_str!("theme.css"));
    #[cfg(target_os = "macos")]
    css.push_str(include_str!("macos_backdrop.css"));
    css.push_str(include_str!("setup_wizard/shell.css"));
    css.push_str(&palette.preview_styles());
    css.push_str(&format!(
        "\nwindow#snapx-setup-wizard, .panel, window.snapx-settings-dialog {{ background: {}; }}\n",
        palette.glass_background()
    ));
    #[cfg(target_os = "macos")]
    if backdrop && palette.opacity < 1.0 {
        // AppKit already supplies the frosted, appearance-aware backing.
        // Painting the ordinary 75–100% matte tint over it hides the material.
        // Use a lighter wash over native glass; the preview above keeps the
        // ordinary palette because its backdrop is the decorative GTK sample.
        let wash = 1.0 - (1.0 - palette.opacity) * 3.0;
        css.push_str(&format!(
            "\nwindow#snapx-setup-wizard, .panel, window.snapx-settings-dialog {{ background: {}; }}\n",
            palette.glass_background_with_opacity(wash)
        ));
    }
    if backdrop && palette.opacity < 1.0 && !cfg!(target_os = "macos") {
        css.push_str("\nwindow#snapx-setup-wizard, .panel, window.snapx-settings-dialog { backdrop-filter: blur(28px); }\n");
    }
    #[cfg(target_os = "macos")]
    css.push_str("\nwindow#snapx-setup-wizard.macos-backdrop-unavailable, window.snapx-settings-dialog.macos-backdrop-unavailable, window.macos-backdrop-unavailable .panel { background: @sx_surface; }\n");
    css
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::MAX_TRANSPARENCY;

    #[test]
    fn glass_text_remains_readable_on_extreme_backdrops_and_selected_rows() {
        let custom_colors = [[0; 3], [255; 3], [255, 0, 0], [0, 255, 0], [0, 0, 255]];
        for light in [false, true] {
            for backdrop in [false, true] {
                for accent in Accent::ALL {
                    let custom_values = if accent == Accent::Custom {
                        custom_colors.as_slice()
                    } else {
                        &custom_colors[..1]
                    };
                    for &custom in custom_values {
                        for glass_strength in [0, 50, 100] {
                            for transparency in 0..=MAX_TRANSPARENCY {
                                let preferences = Preferences {
                                    accent,
                                    custom: Color(custom),
                                    transparency,
                                    glass_strength,
                                    ..Preferences::default()
                                };
                                let palette = Palette::new(light, preferences, backdrop, None);
                                let expected = if backdrop && glass_strength > 0 {
                                    1.0 - f64::from(transparency) / 100.0
                                } else {
                                    1.0
                                };
                                assert_eq!(palette.opacity, expected);
                                assert_eq!(palette.glass.is_some(), glass_strength > 0);
                                for stop in palette.glass.unwrap_or([palette.surface; 3]) {
                                    for desktop in [BLACK, WHITE] {
                                        let surface = blend(stop, desktop, 1.0 - palette.opacity);
                                        let selected =
                                            blend(surface, palette.foreground, SELECTION);
                                        for text in
                                            [palette.foreground, palette.muted, palette.accent_text]
                                        {
                                            assert!(
                                                text.contrast(surface) >= 4.5,
                                                "{light} {accent:?}: {text:?} on {surface:?}"
                                            );
                                            assert!(
                                                text.contrast(selected) >= 4.5,
                                                "{light} {accent:?}: {text:?} on {selected:?}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn native_filter_requires_runtime_support_and_a_translucent_surface() {
        let preferences = Preferences::default();
        assert_eq!(
            stylesheet(&Palette::new(false, preferences, true, None), true)
                .contains("backdrop-filter"),
            !cfg!(target_os = "macos")
        );
        assert!(
            !stylesheet(&Palette::new(false, preferences, false, None), false)
                .contains("backdrop-filter")
        );
        let opaque = Preferences {
            transparency: 0,
            ..preferences
        };
        assert!(
            !stylesheet(&Palette::new(false, opaque, true, None), true).contains("backdrop-filter")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_glass_uses_a_light_wash_and_off_remains_solid() {
        let preferences = Preferences { transparency: MAX_TRANSPARENCY, ..Preferences::default() };
        let palette = Palette::new(false, preferences, true, None);
        let css = stylesheet(&palette, true);
        // The native material remains visible inside the panel. Keeping the
        // ordinary matte tint here would cover it with 75% opaque paint.
        let native = palette.glass_background_with_opacity(0.25);
        assert!(css.contains(&format!(".panel, window.snapx-settings-dialog {{ background: {native}; }}")));
        assert!(palette.preview_styles().contains(&palette.glass_background()));
        for preferences in [Preferences { transparency: 0, ..preferences }, Preferences { glass_strength: 0, ..preferences }] {
            let palette = Palette::new(false, preferences, true, None);
            let css = stylesheet(&palette, true);
            assert!(css.contains(&format!(".panel, window.snapx-settings-dialog {{ background: {}; }}", palette.glass_background())));
            assert_eq!(palette.opacity, 1.0);
        }
    }

    #[test]
    fn launcher_settings_preview_and_setup_share_neutral_glass() {
        let preferences = Preferences {
            transparency: 3,
            ..Preferences::default()
        };
        let amber = Palette::new(false, preferences, false, None);
        let blue = Palette::new(
            false,
            Preferences {
                accent: Accent::Blue,
                ..preferences
            },
            false,
            None,
        );
        let tinted = blue.glass_background();
        assert_eq!(amber.glass, blue.glass);
        let [highlight, _, base] = blue.glass.unwrap();
        assert_ne!(highlight, base);
        assert!(tinted.contains("linear-gradient("));
        assert!(!tinted.contains("alpha("));
        assert!(blue.preview_styles().contains(&tinted));
        assert!(stylesheet(&blue, false).contains(&format!(
            "window#snapx-setup-wizard, .panel, window.snapx-settings-dialog {{ background: {tinted}; }}"
        )));
        let opaque = Palette::new(
            false,
            Preferences {
                glass_strength: 0,
                ..preferences
            },
            false,
            None,
        );
        assert_eq!(opaque.glass_background(), opaque.surface.hex());
    }

    #[test]
    fn accent_choices_remain_distinct_on_search_field_and_preview() {
        for light in [false, true] {
            let mut icons = std::collections::HashSet::new();
            for accent in [Accent::Amber, Accent::Blue, Accent::Green, Accent::Purple] {
                let palette = Palette::new(
                    light,
                    Preferences {
                        accent,
                        transparency: MAX_TRANSPARENCY,
                        glass_strength: 100,
                        ..Preferences::default()
                    },
                    true,
                    None,
                );
                let worst = blend(palette.field, if light { BLACK } else { WHITE }, 0.05);
                let icon = palette.field_accent();
                assert!(icon.contrast(worst) >= 4.5);
                assert!(
                    icons.insert(icon.hex()),
                    "{light} {accent:?} lost its color"
                );
                let css = palette.preview_styles();
                assert!(css.contains(&format!(
                    "background-color: {}; color: {};",
                    palette.button().hex(),
                    palette.button().button_foreground().hex()
                )));
                assert!(css.contains(&format!(
                    "color: {}; background: {};",
                    icon.hex(),
                    palette.field.hex()
                )));
            }
        }
    }

    #[test]
    fn glass_strength_is_independent_of_transparency_and_can_be_disabled() {
        for light in [false, true] {
            for accent in Accent::ALL {
                let preferences = Preferences {
                    accent,
                    glass_strength: 100,
                    transparency: MAX_TRANSPARENCY,
                    ..Preferences::default()
                };
                let tinted = Palette::new(light, preferences, false, None);
                let opaque = Palette::new(
                    light,
                    Preferences {
                        glass_strength: 0,
                        ..preferences
                    },
                    false,
                    None,
                );
                for (surface, original) in [
                    (tinted.field, opaque.field),
                    (tinted.footer, opaque.footer),
                    (tinted.media, opaque.media),
                ] {
                    assert_eq!(surface, original, "{light} {accent:?}");
                    for text in [tinted.foreground, tinted.secondary, tinted.muted] {
                        assert!(
                            text.contrast(surface) >= 4.5,
                            "{light} {accent:?}: {text:?} on {surface:?}"
                        );
                    }
                }
                assert!(tinted.glass.is_some());
                assert!(opaque.glass.is_none());
                assert_eq!(opaque.opacity, 1.0);
                let disabled = Palette::new(
                    light,
                    Preferences {
                        glass_strength: 0,
                        ..preferences
                    },
                    true,
                    None,
                );
                assert_eq!(disabled.opacity, 1.0);
                assert!(!stylesheet(&disabled, true).contains("backdrop-filter"));
            }
        }
    }

    #[test]
    fn black_uses_black_fills_and_visible_edges() {
        for light in [false, true] {
            let preferences = Preferences {
                accent: Accent::Black,
                ..Preferences::default()
            };
            let palette = Palette::new(light, preferences, true, None);
            assert_eq!(palette.button(), BLACK);
            assert_eq!(palette.button().button_foreground(), WHITE);
            assert!(palette.button_edge().contrast(palette.surface) >= 3.0);
            assert!(palette
                .preview_styles()
                .contains("background-color: #000000; color: #ffffff"));
        }
    }

    #[test]
    fn interactive_colors_keep_visible_edges_and_range_fill_in_both_variants() {
        for light in [false, true] {
            for accent in Accent::ALL {
                let preferences = Preferences {
                    accent,
                    custom: if light { WHITE } else { BLACK },
                    ..Preferences::default()
                };
                let palette = Palette::new(light, preferences, false, None);
                let colors = palette.control_colors();
                assert!(colors.edge.contrast(palette.field) >= 3.0);
                assert!(colors.fill.contrast(palette.field) >= 3.0);
                assert!(colors.fill.contrast(colors.track) >= 3.0);
                assert!(colors.thumb.contrast(colors.track) >= 4.5);
                for tint in [0.16, 0.28] {
                    assert!(palette.control_selection(tint).contrast(palette.foreground) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn omarchy_palette_uses_sources_and_keeps_text_readable() {
        let colors = Colors {
            light: false,
            background: Color([18; 3]),
            foreground: Color([190; 3]),
            accent: Some(Color([230, 142, 13])),
            muted: Some(Color([51; 3])),
            selection: Some(Color([42; 3])),
            dark_background: Some(Color([13; 3])),
            darker_background: Some(Color([9; 3])),
            lighter_background: Some(Color([30; 3])),
            success: None,
            error: None,
        };
        let preferences = Preferences {
            mode: Appearance::Omarchy,
            accent: Accent::Black,
            transparency: MAX_TRANSPARENCY,
            ..Preferences::default()
        };
        let palette = Palette::new(true, preferences, true, Some(colors));
        assert!(!palette.light);
        assert_eq!(palette.surface, colors.background);
        assert_eq!(palette.button(), colors.accent.unwrap());
        assert_eq!(palette.selection, colors.selection);
        let css = stylesheet(&palette, true);
        assert_eq!(palette.field, colors.lighter_background.unwrap());
        assert!(palette.glass_background().contains("alpha(#121212, 0.750)"));
        assert!(css.contains(&format!("@define-color sx_field {};", palette.field.hex())));
        assert!(css.contains("@define-color sx_selection #2a2a2a;"));
        assert!(palette
            .preview_styles()
            .contains("background-color: #2a2a2a;"));
        assert!(palette
            .preview_styles()
            .contains("background-color: #e68e0d;"));
        for background in palette
            .glass
            .unwrap_or([palette.surface; 3])
            .into_iter()
            .flat_map(|stop| [blend(stop, BLACK, 0.25), blend(stop, WHITE, 0.25)])
            .chain(palette.selection)
        {
            for text in [palette.foreground, palette.muted, palette.accent_text] {
                assert!(text.contrast(background) >= 4.5);
            }
        }

        let missing = Palette::new(true, preferences, true, None);
        assert!(missing.light);
        assert_eq!(missing.button(), BLACK);
        let fixed = Palette::new(
            true,
            Preferences {
                mode: Appearance::Light,
                ..preferences
            },
            true,
            Some(colors),
        );
        assert!(fixed.light);
        assert_eq!(fixed.button(), BLACK);
        let no_blur = Palette::new(true, preferences, false, Some(colors));
        assert_eq!(no_blur.glass.unwrap()[1], colors.background);
    }
}
