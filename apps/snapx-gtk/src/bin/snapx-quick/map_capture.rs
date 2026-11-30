//! Compose a print-ready Full HD map image and deliver it to a file or the clipboard.
//!
//! The map itself is rendered offscreen by `map_view`; this module adds the
//! coordinate caption, scale bar, north arrow and OSM attribution around it.
use gtk::{gdk, gio, graphene, pango, prelude::*};
use gtk4 as gtk;
use snapx::geo_location::Coordinates;

use super::launcher_text as tr;

pub(super) const WIDTH: i32 = 1920;
pub(super) const HEIGHT: i32 = 1080;
pub(super) const HEADER: f32 = 136.0;
pub(super) const FOOTER: f32 = 48.0;
pub(super) const MAP_HEIGHT: f32 = HEIGHT as f32 - HEADER - FOOTER;
const PADDING: f32 = 56.0;
const CIRCUMFERENCE: f64 = 40_075_016.686;
const TILE_SIZE: f64 = 512.0;

/// Metadata printed above the map. Text is already localized by the caller.
pub(super) struct Meta {
    pub(super) coordinates: Coordinates,
    pub(super) zoom: f64,
    pub(super) dark: bool,
    pub(super) city: Option<String>,
    pub(super) country: Option<String>,
}

#[derive(Debug)]
pub(super) enum RenderError {
    Empty,
    Renderer(String),
}

impl RenderError {
    pub(super) fn message(&self) -> String {
        match self {
            Self::Empty => tr("The offline map produced no drawable content.", "لم تنتج الخريطة دون اتصال محتوى قابلًا للرسم.").into(),
            Self::Renderer(error) => format!("{}: {error}", tr("The image renderer is unavailable", "محرّك الصور غير متاح")),
        }
    }
}

struct Palette {
    page: gdk::RGBA,
    header: gdk::RGBA,
    ink: gdk::RGBA,
    muted: gdk::RGBA,
    rule: gdk::RGBA,
    accent: gdk::RGBA,
    overlay: gdk::RGBA,
    overlay_ink: gdk::RGBA,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            page: gdk::RGBA::new(0.082, 0.114, 0.129, 1.0),
            header: gdk::RGBA::new(0.082, 0.114, 0.129, 1.0),
            ink: gdk::RGBA::new(0.937, 0.925, 0.878, 1.0),
            muted: gdk::RGBA::new(0.663, 0.722, 0.749, 1.0),
            rule: gdk::RGBA::new(0.192, 0.259, 0.290, 1.0),
            accent: gdk::RGBA::new(0.416, 0.663, 0.914, 1.0),
            overlay: gdk::RGBA::new(0.082, 0.114, 0.129, 0.86),
            overlay_ink: gdk::RGBA::new(0.937, 0.925, 0.878, 1.0),
        }
    } else {
        Palette {
            page: gdk::RGBA::new(0.969, 0.953, 0.910, 1.0),
            header: gdk::RGBA::new(0.969, 0.953, 0.910, 1.0),
            ink: gdk::RGBA::new(0.075, 0.133, 0.169, 1.0),
            muted: gdk::RGBA::new(0.345, 0.400, 0.427, 1.0),
            rule: gdk::RGBA::new(0.824, 0.800, 0.741, 1.0),
            accent: gdk::RGBA::new(0.110, 0.369, 0.659, 1.0),
            overlay: gdk::RGBA::new(1.0, 1.0, 1.0, 0.88),
            overlay_ink: gdk::RGBA::new(0.075, 0.133, 0.169, 1.0),
        }
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> graphene::Rect {
    graphene::Rect::new(x, y, width, height)
}

fn text_layout(context: &pango::Context, value: &str, size: f32, weight: pango::Weight, max_width: Option<f32>) -> pango::Layout {
    let mut description = pango::FontDescription::new();
    description.set_family("Inter");
    description.set_absolute_size(f64::from(size) * f64::from(pango::SCALE));
    description.set_weight(weight);
    let layout = pango::Layout::new(context);
    layout.set_font_description(Some(&description));
    layout.set_text(value);
    layout.set_single_paragraph_mode(true);
    if let Some(width) = max_width {
        layout.set_width((width * pango::SCALE as f32) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
    }
    layout
}

fn text_width(context: &pango::Context, value: &str, size: f32, weight: pango::Weight, max_width: Option<f32>) -> f32 {
    text_layout(context, value, size, weight, max_width).pixel_size().0 as f32
}

/// Draw a caption line.
#[allow(clippy::too_many_arguments)]
fn text(
    snapshot: &gtk::Snapshot,
    context: &pango::Context,
    value: &str,
    x: f32,
    y: f32,
    size: f32,
    weight: pango::Weight,
    color: &gdk::RGBA,
    max_width: Option<f32>,
) {
    let layout = text_layout(context, value, size, weight, max_width);
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    snapshot.append_layout(&layout, color);
    snapshot.restore();
}

/// Web Mercator ground resolution for the 512-pixel tiles this map uses.
pub(super) fn meters_per_pixel(latitude: f64, zoom: f64) -> f64 {
    CIRCUMFERENCE * latitude.to_radians().cos().max(0.0) / (TILE_SIZE * 2f64.powf(zoom))
}

/// Pick a round distance and its bar width (in pixels).
pub(super) fn scale_bar(meters_per_pixel: f64) -> (f32, String) {
    const TARGET: f64 = 190.0;
    const NICE: [f64; 17] = [
        5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0,
        5_000.0, 10_000.0, 20_000.0, 50_000.0, 100_000.0, 200_000.0, 500_000.0, 1_000_000.0,
    ];
    if !meters_per_pixel.is_finite() || meters_per_pixel <= 0.0 {
        return (TARGET as f32, "—".into());
    }
    let mut chosen = NICE[0];
    let mut best = f64::INFINITY;
    for value in NICE {
        let difference = (value / meters_per_pixel - TARGET).abs();
        if difference < best {
            best = difference;
            chosen = value;
        }
    }
    let label = if chosen >= 1_000.0 {
        format!("{} km", chosen / 1_000.0)
    } else {
        format!("{chosen} m")
    };
    ((chosen / meters_per_pixel) as f32, label)
}

/// Zoom that keeps the preview's geographic width while printing at 1920 px.
pub(super) fn capture_zoom(preview_zoom: f64, preview_width: i32) -> f64 {
    (preview_zoom + (f64::from(WIDTH) / f64::from(preview_width.max(1))).log2()).clamp(0.0, 16.0)
}

fn degrees_minutes_seconds(value: f64, positive: char, negative: char) -> String {
    let hemisphere = if value < 0.0 { negative } else { positive };
    let magnitude = value.abs();
    let tenths = (magnitude * 36_000.0).round() as u64;
    let degrees = tenths / 36_000;
    let minutes = (tenths % 36_000) / 600;
    let seconds = (tenths % 600) as f64 / 10.0;
    format!("{degrees}°{minutes:02}′{seconds:04.1}″{hemisphere}")
}

pub(super) fn coordinate_caption(coordinates: Coordinates) -> String {
    format!(
        "{:.6}, {:.6}  ·  {}, {}",
        coordinates.latitude,
        coordinates.longitude,
        degrees_minutes_seconds(coordinates.latitude, 'N', 'S'),
        degrees_minutes_seconds(coordinates.longitude, 'E', 'W'),
    )
}

fn map_title(meta: &Meta) -> String {
    match (&meta.city, &meta.country) {
        (Some(city), Some(country)) => format!("{city}, {country}"),
        (Some(city), None) => city.clone(),
        (None, Some(country)) => country.clone(),
        (None, None) => tr("GPS location", "موقع GPS").into(),
    }
}

fn set_source(cr: &gtk::cairo::Context, color: &gdk::RGBA) {
    cr.set_source_rgba(
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
        f64::from(color.alpha()),
    );
}

fn rounded_rectangle(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let (right, bottom) = (x + width, y + height);
    cr.new_sub_path();
    cr.arc(right - radius, y + radius, radius, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(right - radius, bottom - radius, radius, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + radius, bottom - radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + radius, y + radius, radius, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

/// Draw the caption, marker, scale bar and attribution around a 1920×896 map node.
/// The context must come from a GTK widget: a bare Pango context has no font map.
pub(super) fn compose(map: &gtk::gsk::RenderNode, meta: &Meta, context: &pango::Context) -> Result<gdk::Texture, RenderError> {
    let palette = palette(meta.dark);
    let snapshot = gtk::Snapshot::new();
    let width = WIDTH as f32;

    snapshot.append_color(&palette.page, &rect(0.0, 0.0, width, HEIGHT as f32));
    snapshot.append_color(&palette.header, &rect(0.0, 0.0, width, HEADER));
    snapshot.append_color(&palette.accent, &rect(0.0, HEADER - 3.0, width, 3.0));

    text(&snapshot, &context, "SNAPX · OFFLINE MAP", PADDING, 22.0, 12.0,
        pango::Weight::Semibold, &palette.accent, None);
    let title = map_title(meta);
    text(&snapshot, &context, &title, PADDING, 45.0, 38.0,
        pango::Weight::Bold, &palette.ink, Some(width - PADDING * 2.0 - 330.0));
    text(&snapshot, &context, &coordinate_caption(meta.coordinates), PADDING, 100.0, 18.0,
        pango::Weight::Normal, &palette.muted, Some(width - PADDING * 2.0));

    let date = chrono::Local::now().format("%d %b %Y").to_string();
    let date_width = text_width(&context, &date, 18.0, pango::Weight::Semibold, None);
    text(&snapshot, &context, &date, width - PADDING - date_width, 54.0, 18.0,
        pango::Weight::Semibold, &palette.muted, None);
    let kind = tr("Full HD · Offline", "دقة كاملة · دون اتصال");
    let kind_width = text_width(&context, kind, 15.0, pango::Weight::Normal, None);
    text(&snapshot, &context, kind, width - PADDING - kind_width, 88.0, 15.0,
        pango::Weight::Normal, &palette.muted, None);

    snapshot.append_color(&palette.page, &rect(0.0, HEADER, width, MAP_HEIGHT));
    snapshot.save();
    snapshot.translate(&graphene::Point::new(0.0, HEADER));
    snapshot.append_node(map);
    snapshot.restore();

    let center_x = width / 2.0;
    let center_y = HEADER + MAP_HEIGHT / 2.0;
    let marker = snapshot.append_cairo(&rect(center_x - 32.0, center_y - 32.0, 64.0, 64.0));
    marker.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    marker.arc(center_x as f64, (center_y + 2.0) as f64, 20.0, 0.0, std::f64::consts::TAU);
    let _ = marker.fill();
    marker.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    marker.arc(center_x as f64, center_y as f64, 15.0, 0.0, std::f64::consts::TAU);
    let _ = marker.fill();
    marker.set_source_rgb(0.08, 0.36, 0.87);
    marker.arc(center_x as f64, center_y as f64, 10.0, 0.0, std::f64::consts::TAU);
    let _ = marker.fill();
    marker.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    marker.set_line_width(1.6);
    marker.arc(center_x as f64, center_y as f64, 21.0, 0.0, std::f64::consts::TAU);
    let _ = marker.stroke();

    let (bar_width, bar_label) = scale_bar(meters_per_pixel(meta.coordinates.latitude, meta.zoom));
    let bar_x = PADDING + 16.0;
    let bar_y = HEADER + MAP_HEIGHT - 30.0;
    let overlay_width = bar_width.max(120.0) + 32.0;
    let overlay_height = 64.0;
    let overlay_top = bar_y - 34.0;
    let overlay = snapshot.append_cairo(&rect(PADDING, overlay_top, overlay_width, overlay_height));
    set_source(&overlay, &palette.overlay);
    rounded_rectangle(&overlay, f64::from(PADDING), f64::from(overlay_top),
        f64::from(overlay_width), f64::from(overlay_height), 8.0);
    let _ = overlay.fill();
    let segments = 4;
    let white = gdk::RGBA::new(1.0, 1.0, 1.0, 1.0);
    for index in 0..segments {
        let left = f64::from(bar_x) + f64::from(bar_width) * f64::from(index) / f64::from(segments);
        let segment = f64::from(bar_width) / f64::from(segments);
        set_source(&overlay, if index % 2 == 0 { &palette.overlay_ink } else { &white });
        overlay.rectangle(left, f64::from(bar_y), segment, 8.0);
        let _ = overlay.fill();
    }
    overlay.rectangle(f64::from(bar_x), f64::from(bar_y), f64::from(bar_width), 8.0);
    set_source(&overlay, &palette.overlay_ink);
    overlay.set_line_width(1.4);
    let _ = overlay.stroke();
    text(&snapshot, &context, "0", bar_x, overlay_top + 10.0, 13.0,
        pango::Weight::Semibold, &palette.overlay_ink, None);
    let label_width = text_width(&context, &bar_label, 13.0, pango::Weight::Semibold, None);
    text(&snapshot, &context, &bar_label, bar_x + bar_width - label_width, overlay_top + 10.0,
        13.0, pango::Weight::Semibold, &palette.overlay_ink, None);

    let north_x = width - 78.0;
    let north_y = HEADER + 74.0;
    let north = snapshot.append_cairo(&rect(north_x - 30.0, north_y - 30.0, 60.0, 60.0));
    set_source(&north, &palette.overlay);
    north.arc(f64::from(north_x), f64::from(north_y), 28.0, 0.0, std::f64::consts::TAU);
    let _ = north.fill();
    set_source(&north, &palette.overlay_ink);
    north.move_to(f64::from(north_x), f64::from(north_y) - 15.0);
    north.line_to(f64::from(north_x) - 8.0, f64::from(north_y) + 7.0);
    north.line_to(f64::from(north_x), f64::from(north_y) + 2.0);
    north.line_to(f64::from(north_x) + 8.0, f64::from(north_y) + 7.0);
    north.close_path();
    let _ = north.fill();
    text(&snapshot, &context, "N", north_x - 5.0, north_y + 10.0, 11.0,
        pango::Weight::Bold, &palette.overlay_ink, None);

    let footer_top = HEADER + MAP_HEIGHT;
    snapshot.append_color(&palette.page, &rect(0.0, footer_top, width, FOOTER));
    snapshot.append_color(&palette.rule, &rect(0.0, footer_top, width, 1.0));
    text(&snapshot, &context,
        "© OpenStreetMap contributors · Vector tiles: VersaTiles · Offline",
        PADDING, footer_top + 15.0, 14.0, pango::Weight::Normal, &palette.muted, None);
    let brand = "Snapx · 1920 × 1080";
    let brand_width = text_width(&context, brand, 14.0, pango::Weight::Normal, None);
    text(&snapshot, &context, brand, width - PADDING - brand_width, footer_top + 15.0, 14.0,
        pango::Weight::Normal, &palette.muted, None);

    let node = snapshot.to_node().ok_or(RenderError::Empty)?;
    let renderer = gtk::gsk::CairoRenderer::new();
    renderer.realize(None).map_err(|error| RenderError::Renderer(error.to_string()))?;
    let texture = renderer.render_texture(&node, Some(&rect(0.0, 0.0, width, HEIGHT as f32)));
    renderer.unrealize();
    Ok(texture)
}

fn report(parent: &gtk::Window, message: &str, detail: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .message_type(gtk::MessageType::Error)
        .buttons(gtk::ButtonsType::Close)
        .text(message)
        .secondary_text(detail)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

/// Ensure a chosen destination is a PNG so a file named `map` does not become
/// an unopenable image. Existing suffixes are preserved.
fn png_target(file: gio::File) -> gio::File {
    let Some(path) = file.path() else { return file };
    match path.extension().and_then(|s| s.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => file,
        _ => gio::File::for_path(path.with_extension("png")),
    }
}

/// Show the save dialog after the image is ready. A native dialog can obscure
/// the preview, so the texture is already rendered when this runs.
pub(super) fn save(texture: &gdk::Texture, window: &gtk::Window, suggested: &str) {
    let bytes = texture.save_to_png_bytes();
    let dialog = gtk::FileChooserNative::new(
        Some(tr("Save map image", "حفظ صورة الخريطة")),
        Some(window),
        gtk::FileChooserAction::Save,
        Some(tr("Save", "حفظ")),
        Some(tr("Cancel", "إلغاء")),
    );
    dialog.set_current_name(suggested);
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(tr("PNG image", "صورة PNG")));
    filter.add_suffix("png");
    filter.add_mime_type("image/png");
    dialog.add_filter(&filter);

    let weak_window = window.downgrade();
    dialog.connect_response(move |dialog, response| {
        let file = (response == gtk::ResponseType::Accept).then(|| dialog.file()).flatten();
        dialog.destroy();
        let Some(file) = file else { return };
        let file = png_target(file);
        let weak_window = weak_window.clone();
        file.replace_contents_bytes_async(&bytes, None, false, gio::FileCreateFlags::REPLACE_DESTINATION,
            None::<&gio::Cancellable>, move |result| {
                let Err(error) = result else { return };
                let Some(window) = weak_window.upgrade() else { return };
                report(&window, tr("Cannot save the map image", "تعذّر حفظ صورة الخريطة"), &error.to_string());
            });
    });
    dialog.show();
}

/// Put the rendered image on the desktop clipboard as `image/png`.
pub(super) fn copy(texture: &gdk::Texture) -> Result<(), String> {
    let display = gdk::Display::default()
        .ok_or_else(|| tr("No display is available for the clipboard.", "لا تتوفر شاشة للحافظة.").to_string())?;
    display.clipboard().set_texture(texture);
    Ok(())
}

pub(super) fn report_failure(window: &gtk::Window, error: &str) {
    report(window, tr("Cannot export the map image", "تعذّر تصدير صورة الخريطة"), error);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dms_rounds_without_overflowing_minutes_or_degrees() {
        assert_eq!(degrees_minutes_seconds(30.049_11, 'N', 'S'), "30°02′56.8″N");
        assert_eq!(degrees_minutes_seconds(-0.000_004, 'N', 'S'), "0°00′00.0″S");
        assert_eq!(degrees_minutes_seconds(12.999_999_99, 'N', 'S'), "13°00′00.0″N");
    }

    #[test]
    fn scale_bar_chooses_round_print_distances() {
        let (width, label) = scale_bar(meters_per_pixel(30.0, 13.7));
        assert_eq!(label, "1 km");
        assert!((width - 196.0).abs() < 10.0, "{width}");
        let (_, label) = scale_bar(meters_per_pixel(48.8, 4.0));
        assert!(label.ends_with("km"), "{label}");
        assert_eq!(scale_bar(0.0).1, "—");
    }

    #[test]
    fn capture_zoom_preserves_the_preview_width() {
        assert!((capture_zoom(12.0, WIDTH) - 12.0).abs() < f64::EPSILON);
        assert!((capture_zoom(12.0, 960) - 13.0).abs() < 1e-9);
        assert!((capture_zoom(12.0, 600) - 13.678_071_8).abs() < 1e-6);
        assert_eq!(capture_zoom(40.0, 1), 16.0);
    }

    #[test]
    fn coordinate_caption_uses_decimal_and_dms() {
        let caption = coordinate_caption(Coordinates { latitude: 30.0491, longitude: 31.310_72 });
        assert!(caption.starts_with("30.049100, 31.310720"));
        assert!(caption.contains("30°02′56.8″N"));
        assert!(caption.contains("31°18′38.6″E"));
    }

    #[test]
    fn bare_filename_becomes_png_without_touching_other_suffixes() {
        let directory = std::env::temp_dir();
        assert_eq!(png_target(gio::File::for_path(directory.join("map"))).path().unwrap(),
            directory.join("map.png"));
        assert_eq!(png_target(gio::File::for_path(directory.join("map.PNG"))).path().unwrap(),
            directory.join("map.PNG"));
        assert_eq!(png_target(gio::File::for_path(directory.join("map.jpeg"))).path().unwrap(),
            directory.join("map.png"));
    }
}
