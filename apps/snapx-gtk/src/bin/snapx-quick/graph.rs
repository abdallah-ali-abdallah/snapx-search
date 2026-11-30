//! Small, bounded equation plot for the calculator preview.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use image::ImageEncoder;
use snapx_app::quick::calc::GraphResult;

const PAD: f64 = 24.0;
const TEXT_GAP: f64 = 8.0;
pub const EXPORT_WIDTH: i32 = 1600;
pub const EXPORT_HEIGHT: i32 = 1200;
const EXPORT_SCALE: f64 = 4.0;

const MIN_ZOOM: f64 = 0.5;
const MAX_ZOOM: f64 = 24.0;
const ZOOM_STEP: f64 = 0.15;

fn position(value: f64, min: f64, max: f64, start: f64, extent: f64) -> f64 {
    start + (value - min) / (max - min) * extent
}

/// Interactive view of the graph: `zoom` scales the visible domain
/// and `pan_x`/`pan_y` shift its centre in domain units.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub zoom: f64,
    pub pan_x: f64,
    pub pan_y: f64,
}

impl Default for View {
    fn default() -> Self {
        View { zoom: 1.0, pan_x: 0.0, pan_y: 0.0 }
    }
}

impl View {
    /// Visible domain, `(x_min, x_max, y_min, y_max)`, after zoom and pan.
    fn domain(&self, graph: &GraphResult) -> (f64, f64, f64, f64) {
        let zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let width = (graph.x_max - graph.x_min) / zoom;
        let height = (graph.y_max - graph.y_min) / zoom;
        let centre_x = (graph.x_min + graph.x_max) / 2.0 + self.pan_x;
        let centre_y = (graph.y_min + graph.y_max) / 2.0 + self.pan_y;
        (centre_x - width / 2.0, centre_x + width / 2.0, centre_y - height / 2.0, centre_y + height / 2.0)
    }
}

/// The plot rectangle inside the widget, so gestures map pixels to domain units.
#[derive(Debug, Clone, Copy, Default)]
struct Rect {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

fn clamp_pan(value: f64, range: f64) -> f64 {
    value.clamp(-range, range)
}

/// Zoom by `factor`, keeping the domain point under the cursor fraction fixed.
fn zoom_at(view: View, graph: &GraphResult, factor: f64, fx: f64, fy: f64) -> View {
    let zoom = (view.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    let (x_min, x_max, y_min, y_max) = view.domain(graph);
    let fx = fx.clamp(0.0, 1.0);
    let fy = fy.clamp(0.0, 1.0);
    let anchor_x = x_min + (x_max - x_min) * fx;
    let anchor_y = y_min + (y_max - y_min) * fy;
    let width = (graph.x_max - graph.x_min) / zoom;
    let height = (graph.y_max - graph.y_min) / zoom;
    let centre_x = anchor_x - fx * width + width / 2.0;
    let centre_y = anchor_y - fy * height + height / 2.0;
    View {
        zoom,
        pan_x: clamp_pan(centre_x - (graph.x_min + graph.x_max) / 2.0, graph.x_max - graph.x_min),
        pan_y: clamp_pan(centre_y - (graph.y_min + graph.y_max) / 2.0, graph.y_max - graph.y_min),
    }
}

/// Move the content by `(dx, dy)` domain units; dragging right/down follows the pointer.
fn pan(view: View, graph: &GraphResult, dx: f64, dy: f64) -> View {
    View {
        zoom: view.zoom,
        pan_x: clamp_pan(view.pan_x - dx, graph.x_max - graph.x_min),
        pan_y: clamp_pan(view.pan_y + dy, graph.y_max - graph.y_min),
    }
}

/// Compact axis value: trim the decimals a grid step does not need.
pub(crate) fn tick_text(value: f64) -> String {
    if !value.is_finite() { return String::new(); }
    let mut text = format!("{value:.4}");
    while text.contains('.') && text.ends_with('0') { text.pop(); }
    if text.ends_with('.') { text.pop(); }
    if text == "-0" { text = "0".to_string(); }
    text
}

struct Palette {
    grid: (f64, f64, f64),
    axis: (f64, f64, f64),
    text: (f64, f64, f64),
    curve: (f64, f64, f64),
}

fn palette(dark: bool) -> Palette {
    let curve = (0.91, 0.53, 0.18);
    if dark {
        Palette { grid: (0.20, 0.20, 0.22), axis: (0.43, 0.43, 0.46), text: (0.65, 0.65, 0.68), curve }
    } else {
        Palette { grid: (0.82, 0.80, 0.77), axis: (0.55, 0.53, 0.50), text: (0.35, 0.33, 0.31), curve }
    }
}

pub(crate) fn background(dark: bool) -> (f64, f64, f64) {
    if dark { (0.137, 0.137, 0.149) } else { (0.925, 0.914, 0.894) }
}

pub fn widget(graph: &GraphResult, dark: bool) -> gtk::DrawingArea {
    let graph = graph.clone();
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_focusable(true);
    area.set_tooltip_text(Some("Drag to pan · Scroll to zoom · Double-click to reset"));

    let view = Rc::new(RefCell::new(View::default()));
    let geometry = Rc::new(Cell::new(Rect::default()));
    let draw_view = view.clone();
    let draw_geometry = geometry.clone();
    let draw_graph = graph.clone();
    area.add_css_class("themed-drawing");
    area.set_draw_func(move |area, cr, width, height| {
        let mut colors = palette(super::theme::dark_appearance(area, dark));
        colors.text = super::theme::drawing_color(area, "sx_muted", colors.text);
        colors.curve = super::theme::drawing_color(area, "sx_accent_text", colors.curve);
        let rect = draw(cr, width, height, &draw_graph, &draw_view.borrow(), 1.0, colors);
        draw_geometry.set(rect);
    });

    // Cursor position as a fraction of the plot rectangle, for anchored zoom.
    let pointer = Rc::new(Cell::new((0.5, 0.5)));
    let motion = gtk::EventControllerMotion::new();
    let motion_pointer = pointer.clone();
    let motion_geometry = geometry.clone();
    motion.connect_motion(move |_, x, y| {
        let rect = motion_geometry.get();
        if rect.width > 0.0 && rect.height > 0.0 {
            motion_pointer.set(((x - rect.left) / rect.width, (y - rect.top) / rect.height));
        }
    });
    area.add_controller(motion);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let scroll_view = view.clone();
    let scroll_pointer = pointer.clone();
    let scroll_graph = graph.clone();
    let scroll_area = area.clone();
    scroll.connect_scroll(move |_, _dx, dy| {
        let factor = (1.0 - dy * ZOOM_STEP).clamp(0.5, 2.0);
        let (fx, fy) = scroll_pointer.get();
        let next = zoom_at(*scroll_view.borrow(), &scroll_graph, factor, fx, fy);
        *scroll_view.borrow_mut() = next;
        scroll_area.queue_draw();
        glib::Propagation::Stop
    });
    area.add_controller(scroll);

    let drag = gtk::GestureDrag::new();
    let origin = Rc::new(RefCell::new((0.0, 0.0, View::default())));
    let drag_view = view.clone();
    let drag_origin = origin.clone();
    let drag_geometry = geometry.clone();
    let drag_graph = graph.clone();
    let drag_begin_view = drag_view.clone();
    let drag_begin_origin = drag_origin.clone();
    drag.connect_drag_begin(move |_, x, y| {
        *drag_begin_origin.borrow_mut() = (x, y, *drag_begin_view.borrow());
    });
    let drag_area = area.clone();
    drag.connect_drag_update(move |_, dx, dy| {
        let (_, _, start) = *drag_origin.borrow();
        let rect = drag_geometry.get();
        if rect.width <= 0.0 || rect.height <= 0.0 { return; }
        let (x_min, x_max, y_min, y_max) = start.domain(&drag_graph);
        let units_x = dx * (x_max - x_min) / rect.width;
        let units_y = dy * (y_max - y_min) / rect.height;
        let next = pan(start, &drag_graph, units_x, units_y);
        *drag_view.borrow_mut() = next;
        drag_area.queue_draw();
    });
    area.add_controller(drag);

    let reset = gtk::GestureClick::new();
    let reset_view = view.clone();
    let reset_area = area.clone();
    reset.connect_released(move |_, presses, _, _| {
        if presses == 2 {
            *reset_view.borrow_mut() = View::default();
            reset_area.queue_draw();
        }
    });
    area.add_controller(reset);

    area
}

/// Render a large, opaque PNG of the graph for the clipboard or file export.
pub fn png(graph: &GraphResult, dark: bool) -> Option<Vec<u8>> {
    let mut surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, EXPORT_WIDTH, EXPORT_HEIGHT).ok()?;
    {
        let cr = gtk::cairo::Context::new(&surface).ok()?;
        let (r, g, b) = background(dark);
        cr.set_source_rgb(r, g, b);
        cr.paint().ok()?;
        draw(&cr, EXPORT_WIDTH, EXPORT_HEIGHT, graph, &View::default(), EXPORT_SCALE, palette(dark));
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let mut rgba = Vec::with_capacity((EXPORT_WIDTH * EXPORT_HEIGHT * 4) as usize);
    for y in 0..EXPORT_HEIGHT as usize {
        for x in 0..EXPORT_WIDTH as usize {
            let p = y * stride + x * 4;
            // Cairo ARgb32 uses native-endian premultiplied bytes; the export is opaque.
            #[cfg(target_endian = "little")]
            let (r, g, b) = (data[p + 2], data[p + 1], data[p]);
            #[cfg(target_endian = "big")]
            let (r, g, b) = (data[p + 1], data[p + 2], data[p + 3]);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&rgba, EXPORT_WIDTH as u32, EXPORT_HEIGHT as u32, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(bytes)
}

fn draw(cr: &gtk::cairo::Context, width: i32, height: i32, graph: &GraphResult, view: &View, scale: f64, colors: Palette) -> Rect {
    let outer = PAD * scale;
    let gap = TEXT_GAP * scale;
    let font = 10.0 * scale;
    if graph.x_max <= graph.x_min || graph.y_max <= graph.y_min { return Rect::default(); }
    let (view_x_min, view_x_max, view_y_min, view_y_max) = view.domain(graph);
    cr.set_font_size(font);

    // Reserve room outside the plot for the tick labels, so no value covers the curve.
    let widest_y = (0..=4)
        .map(|i| {
            let value = view_y_max - (view_y_max - view_y_min) * f64::from(i) / 4.0;
            cr.text_extents(&tick_text(value)).map(|extents| extents.width()).unwrap_or(0.0)
        })
        .fold(0.0, f64::max);
    let left = outer + widest_y + gap;
    let bottom = outer + font + gap;
    let plot_w = f64::from(width) - left - outer;
    let plot_h = f64::from(height) - outer - bottom;
    if plot_w <= 0.0 || plot_h <= 0.0 { return Rect::default(); }
    let y_divisions = ((plot_h / (font * 2.4)).floor() as usize).clamp(1, 4);

    let x = |v| position(v, view_x_min, view_x_max, left, plot_w);
    let y = |v| position(v, view_y_min, view_y_max, outer + plot_h, -plot_h);

    cr.save().ok();
    cr.rectangle(left, outer, plot_w, plot_h);
    cr.clip();
    // A restrained grid keeps the shape readable without crowding the compact preview.
    cr.set_source_rgb(colors.grid.0, colors.grid.1, colors.grid.2);
    cr.set_line_width(scale);
    for i in 0..=4 {
        let px = left + plot_w * f64::from(i) / 4.0;
        cr.move_to(px, outer); cr.line_to(px, outer + plot_h);
    }
    for i in 0..=y_divisions {
        let py = outer + plot_h * i as f64 / y_divisions as f64;
        cr.move_to(left, py); cr.line_to(left + plot_w, py);
    }
    cr.stroke().ok();
    cr.set_source_rgb(colors.axis.0, colors.axis.1, colors.axis.2);
    if view_x_min <= 0.0 && view_x_max >= 0.0 { cr.move_to(x(0.0), outer); cr.line_to(x(0.0), outer + plot_h); }
    if view_y_min <= 0.0 && view_y_max >= 0.0 { cr.move_to(left, y(0.0)); cr.line_to(left + plot_w, y(0.0)); }
    cr.stroke().ok();
    cr.set_source_rgb(colors.curve.0, colors.curve.1, colors.curve.2);
    cr.set_line_width(2.5 * scale);
    let resampled;
    let segments = if (view_x_min, view_x_max, view_y_min, view_y_max) == (graph.x_min, graph.x_max, graph.y_min, graph.y_max) {
        &graph.segments
    } else {
        resampled = graph.segments_in_view(view_x_min, view_x_max, view_y_min, view_y_max);
        &resampled
    };
    for segment in segments {
        let mut started = false;
        for &(px, py) in segment {
            if !px.is_finite() || !py.is_finite() { started = false; continue; }
            if started { cr.line_to(x(px), y(py)); } else { cr.move_to(x(px), y(py)); started = true; }
        }
    }
    cr.stroke().ok();
    if view_y_min <= 0.0 && view_y_max >= 0.0 {
        for root in &graph.roots {
            if root.is_finite() && *root >= view_x_min && *root <= view_x_max {
                cr.arc(x(*root), y(0.0), 4.0 * scale, 0.0, std::f64::consts::TAU);
                cr.fill().ok();
            }
        }
    }
    cr.restore().ok();

    cr.set_source_rgb(colors.text.0, colors.text.1, colors.text.2);
    for i in 0..=y_divisions {
        let value = view_y_max - (view_y_max - view_y_min) * i as f64 / y_divisions as f64;
        let label = tick_text(value);
        let width = cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0);
        let py = outer + plot_h * i as f64 / y_divisions as f64;
        cr.move_to(left - gap - width, py + font * 0.35);
        cr.show_text(&label).ok();
    }
    let baseline = outer + plot_h + gap + font * 0.8;
    for i in 0..=4 {
        let value = view_x_min + (view_x_max - view_x_min) * f64::from(i) / 4.0;
        let label = tick_text(value);
        let width = cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0);
        let px = left + plot_w * f64::from(i) / 4.0;
        cr.move_to(px - width / 2.0, baseline);
        cr.show_text(&label).ok();
    }
    Rect { left, top: outer, width: plot_w, height: plot_h }
}

#[cfg(test)]
mod tests {
    use super::{draw, pan, png, position, zoom_at, View, EXPORT_HEIGHT, EXPORT_WIDTH, MAX_ZOOM};
    use gtk4::cairo::{Context, Format, ImageSurface};
    use image::GenericImageView;
    use snapx_app::quick::calc::graph;

    #[test]
    fn renders_axes_curve_and_root_markers_offscreen() {
        let mut surface = ImageSurface::create(Format::ARgb32, 400, 300).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.paint().unwrap();
            draw(&cr, 400, 300, &graph("x^2 - 4 = 0").unwrap(), &View::default(), 1.0, super::palette(true));
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let pixel = |x: usize, y: usize| -> (u8, u8, u8) {
            let p = y * stride + x * 4;
            // Cairo ARgb32 uses native-endian premultiplied bytes.
            #[cfg(target_endian = "little")]
            { (data[p + 2], data[p + 1], data[p]) }
            #[cfg(target_endian = "big")]
            { (data[p + 1], data[p + 2], data[p + 3]) }
        };
        let orange = |(r, g, b): (u8, u8, u8)| r > 150 && g > 60 && r > g && g > b;
        let orange_near = |y: usize, from: usize, to: usize| (from..to).any(|x| orange(pixel(x, y)));
        let grey_near = |y: usize, from: usize, to: usize| (from..to).any(|x| {
            // Cairo/font versions can place a one-pixel stroke between columns.
            // Integrate both columns: the axis remains brighter than the grid
            // even when antialiasing distributes its coverage equally.
            let (r1, g1, b1) = pixel(x, y);
            let (r2, g2, b2) = pixel(x + 1, y);
            let (r, g, b) = (u16::from(r1) + u16::from(r2), u16::from(g1) + u16::from(g2), u16::from(b1) + u16::from(b2));
            r > 90 && r.abs_diff(g) < 10 && g.abs_diff(b) < 20
        });
        // Roots at x = +/-2 lie on the horizontal axis in a -10..10 domain.
        assert!(orange_near(141, 170, 195));
        assert!(orange_near(141, 235, 260));
        // The vertical axis is grey away from the plotted parabola.
        assert!(grey_near(60, 190, 230));
        // At x = 0 the parabola reaches y = -4.
        assert!(orange_near(188, 205, 220));
    }

    #[test]
    fn exports_an_opaque_png_at_export_size() {
        let bytes = png(&graph("sin(x)").unwrap(), true).expect("PNG export");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let image = image::load_from_memory(&bytes).expect("decodable PNG");
        assert_eq!(image.dimensions(), (EXPORT_WIDTH as u32, EXPORT_HEIGHT as u32));
        assert_eq!(image.to_rgba8().get_pixel(0, 0).0[..3], [35, 35, 38]);
    }

    fn assert_curve_at(name: &str, expression: &str, view: View, points: &[(f64, f64)]) {
        let graph = graph(expression).unwrap();
        let mut surface = ImageSurface::create(Format::ARgb32, 556, 340).unwrap();
        let rect = {
            let cr = Context::new(&surface).unwrap();
            let (r, g, b) = super::background(true);
            cr.set_source_rgb(r, g, b);
            cr.paint().unwrap();
            draw(&cr, 556, 340, &graph, &view, 1.0, super::palette(true))
        };
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rendered = image::RgbImage::from_fn(556, 340, |x, y| {
            let p = y as usize * stride + x as usize * 4;
            #[cfg(target_endian = "little")]
            { image::Rgb([data[p + 2], data[p + 1], data[p]]) }
            #[cfg(target_endian = "big")]
            { image::Rgb([data[p + 1], data[p + 2], data[p + 3]]) }
        });
        if let Some(directory) = std::env::var_os("SNAPX_GRAPH_EVIDENCE_DIR") {
            rendered.save(std::path::Path::new(&directory).join(format!("{name}.png"))).unwrap();
        }
        let (x_min, x_max, y_min, y_max) = view.domain(&graph);
        for &(x, y) in points {
            let px = position(x, x_min, x_max, rect.left, rect.width).round() as i32;
            let py = position(y, y_min, y_max, rect.top + rect.height, -rect.height).round() as i32;
            assert!((-2..=2).any(|dy| (-2..=2).any(|dx| {
                let image::Rgb([r, g, b]) = *rendered.get_pixel((px + dx) as u32, (py + dy) as u32);
                r > 150 && g > 60 && r > g && g > b
            })), "{name}: missing curve at ({x}, {y})");
        }
    }

    #[test]
    fn renders_newly_visible_curve_after_zooming_out() {
        assert_curve_at("zoomed-out-parabola", "x^2 - 4 = 0", View { zoom: 0.5, ..View::default() },
            &[(-4.0, 12.0), (0.0, -4.0), (4.0, 12.0)]);
        let graph = graph("x^2 - 4 = 0").unwrap();
        let anchored = zoom_at(View::default(), &graph, 0.5, 0.45, 0.25);
        assert_curve_at("anchored-zoomed-out-parabola", "x^2 - 4 = 0", anchored,
            &[(-4.0, 12.0), (0.0, -4.0), (5.2, 23.04)]);
    }

    #[test]
    fn renders_newly_visible_curve_after_panning() {
        assert_curve_at("panned-parabola", "x^2 - 4 = 0", View { pan_y: 10.0, ..View::default() },
            &[(-4.0, 12.0), (4.0, 12.0)]);
        assert_curve_at("panned-sine", "sin(x)", View { pan_x: 15.0, ..View::default() },
            &[(12.0, 12.0_f64.sin()), (20.0, 20.0_f64.sin())]);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor_fixed() {
        let graph = graph("x^2 - 4 = 0").unwrap();
        let start = View::default();
        let (x0, x1, y0, y1) = start.domain(&graph);
        let zoomed = zoom_at(start, &graph, 2.5, 0.2, 0.8);
        let (nx0, nx1, ny0, ny1) = zoomed.domain(&graph);
        assert!((nx0 + (nx1 - nx0) * 0.2 - (x0 + (x1 - x0) * 0.2)).abs() < 1e-9);
        assert!((ny0 + (ny1 - ny0) * 0.8 - (y0 + (y1 - y0) * 0.8)).abs() < 1e-9);
        assert!(zoomed.zoom > start.zoom);
        assert_eq!(zoom_at(start, &graph, 1e6, 0.5, 0.5).zoom, MAX_ZOOM);
    }

    #[test]
    fn pan_follows_the_pointer_and_clamps_to_the_sampled_range() {
        let graph = graph("x^2 - 4 = 0").unwrap();
        let start = View::default();
        let (x0, _, y0, _) = start.domain(&graph);
        let moved = pan(start, &graph, 2.0, 3.0);
        let (mx0, _, my0, _) = moved.domain(&graph);
        assert!((mx0 - (x0 - 2.0)).abs() < 1e-9);
        assert!((my0 - (y0 + 3.0)).abs() < 1e-9);
        let far = pan(start, &graph, 1e9, -1e9);
        assert_eq!(far.pan_x, -(graph.x_max - graph.x_min));
        assert_eq!(far.pan_y, graph.y_min - graph.y_max);
    }

    #[test]
    fn maps_domain_to_plot_extent() {
        assert_eq!(position(-10.0, -10.0, 10.0, 24.0, 200.0), 24.0);
        assert_eq!(position(0.0, -10.0, 10.0, 24.0, 200.0), 124.0);
        assert_eq!(position(10.0, -10.0, 10.0, 24.0, 200.0), 224.0);
        assert_eq!(position(10.0, -10.0, 10.0, 224.0, -200.0), 24.0);
    }
}
