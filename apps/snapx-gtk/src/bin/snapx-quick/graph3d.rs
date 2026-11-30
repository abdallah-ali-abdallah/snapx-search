//! Interactive 3D surface preview for the calculator: drag to rotate, scroll to zoom.
//!
//! The mesh is sampled once in `calc::surface`; every frame only rotates,
//! projects and sorts it, so dragging stays cheap. Cairo has no depth buffer,
//! so quads are painted back to front (painter's algorithm).
//! Renders like MATLAB 3D `surf`: Parula colormap elevation, black mesh wireframe,
//! back-wall grid planes, and 3D bounding box with axis ticks and values.
use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use image::ImageEncoder;
use snapx_app::quick::calc::Surface3D;

use crate::graph;

/// Camera distance in normalized units; small enough for a mild perspective.
const DISTANCE: f64 = 3.6;
/// Radians per dragged pixel.
const ORBIT: f64 = 0.012;
/// Fraction of the current zoom per scrolled unit.
const ZOOM: f64 = 0.12;
/// Keep the surface from collapsing or filling the whole card.
const MIN_ZOOM: f64 = 0.35;
const MAX_ZOOM: f64 = 4.5;
/// Vertical squash of the normalized z axis so tall surfaces still fit.
const Z_ASPECT: f64 = 0.72;
/// Number of grid intervals along each axis of the bounding box.
const BOX_DIVISIONS: usize = 4;

/// MATLAB's canonical Parula colormap (64 RGB control points).
const PARULA: &[(f64, f64, f64)] = &[
    (0.2081, 0.1663, 0.5292), (0.2116, 0.1898, 0.5777), (0.2123, 0.2138, 0.6270),
    (0.2081, 0.2386, 0.6771), (0.1959, 0.2645, 0.7279), (0.1707, 0.2919, 0.7792),
    (0.1253, 0.3242, 0.8303), (0.0591, 0.3598, 0.8683), (0.0117, 0.3875, 0.8819),
    (0.0060, 0.4086, 0.8828), (0.0165, 0.4266, 0.8786), (0.0329, 0.4430, 0.8720),
    (0.0498, 0.4586, 0.8641), (0.0629, 0.4737, 0.8554), (0.0723, 0.4887, 0.8467),
    (0.0779, 0.5040, 0.8384), (0.0793, 0.5200, 0.8312), (0.0749, 0.5375, 0.8263),
    (0.0641, 0.5570, 0.8240), (0.0488, 0.5772, 0.8228), (0.0343, 0.5966, 0.8199),
    (0.0265, 0.6137, 0.8135), (0.0239, 0.6287, 0.8038), (0.0231, 0.6418, 0.7913),
    (0.0228, 0.6535, 0.7768), (0.0267, 0.6642, 0.7607), (0.0384, 0.6743, 0.7436),
    (0.0590, 0.6838, 0.7254), (0.0843, 0.6928, 0.7062), (0.1133, 0.7015, 0.6859),
    (0.1453, 0.7098, 0.6646), (0.1801, 0.7177, 0.6424), (0.2178, 0.7250, 0.6193),
    (0.2586, 0.7317, 0.5954), (0.3022, 0.7376, 0.5712), (0.3482, 0.7424, 0.5472),
    (0.3953, 0.7460, 0.5240), (0.4420, 0.7481, 0.5024), (0.4873, 0.7488, 0.4828),
    (0.5303, 0.7481, 0.4656), (0.5708, 0.7461, 0.4506), (0.6089, 0.7430, 0.4373),
    (0.6449, 0.7390, 0.4249), (0.6792, 0.7342, 0.4129), (0.7121, 0.7287, 0.4007),
    (0.7439, 0.7224, 0.3879), (0.7749, 0.7154, 0.3741), (0.8053, 0.7076, 0.3589),
    (0.8353, 0.6989, 0.3422), (0.8649, 0.6893, 0.3239), (0.8940, 0.6787, 0.3043),
    (0.9223, 0.6670, 0.2840), (0.9493, 0.6540, 0.2647), (0.9741, 0.6400, 0.2490),
    (0.9880, 0.6520, 0.2100), (0.9950, 0.6840, 0.1700), (0.9920, 0.7240, 0.1300),
    (0.9840, 0.7720, 0.0900), (0.9720, 0.8250, 0.0600), (0.9600, 0.8780, 0.0400),
    (0.9520, 0.9250, 0.0350), (0.9550, 0.9580, 0.0450), (0.9660, 0.9750, 0.0500),
    (0.9763, 0.9831, 0.0538),
];

fn sample_parula(t: f64, brightness: f64) -> (f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    let index = t * (PARULA.len() - 1) as f64;
    let i = index.floor() as usize;
    let (r, g, b) = if i >= PARULA.len() - 1 {
        PARULA[PARULA.len() - 1]
    } else {
        let frac = index - i as f64;
        let c0 = PARULA[i];
        let c1 = PARULA[i + 1];
        (
            c0.0 + frac * (c1.0 - c0.0),
            c0.1 + frac * (c1.1 - c0.1),
            c0.2 + frac * (c1.2 - c0.2),
        )
    };
    (
        (r * brightness).clamp(0.0, 1.0),
        (g * brightness).clamp(0.0, 1.0),
        (b * brightness).clamp(0.0, 1.0),
    )
}

#[derive(Debug, Clone, Copy)]
struct View {
    yaw: f64,
    pitch: f64,
    zoom: f64,
}

impl Default for View {
    fn default() -> Self {
        View { yaw: 0.65, pitch: 0.5, zoom: 1.0 }
    }
}

pub fn widget(surface: &Surface3D, dark: bool) -> gtk::DrawingArea {
    let surface = surface.clone();
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_focusable(true);
    area.set_tooltip_text(Some("Drag to rotate · Scroll to zoom"));

    let view = Rc::new(RefCell::new(View::default()));
    let draw_view = view.clone();
    area.add_css_class("themed-drawing");
    area.set_draw_func(move |area, cr, width, height| {
        draw(cr, width, height, &surface, &draw_view.borrow(), super::theme::dark_appearance(area, dark));
    });

    let origin = Rc::new(RefCell::new((0.0f64, 0.0f64, View::default())));
    let drag = gtk::GestureDrag::new();
    let begin_view = view.clone();
    let begin_origin = origin.clone();
    drag.connect_drag_begin(move |_, x, y| {
        *begin_origin.borrow_mut() = (x, y, *begin_view.borrow());
    });
    let update_view = view.clone();
    let update_origin = origin.clone();
    let update_area = area.clone();
    drag.connect_drag_update(move |_, dx, dy| {
        let (_, _, start) = *update_origin.borrow();
        let next = orbit(start, dx, dy);
        *update_view.borrow_mut() = next;
        update_area.queue_draw();
    });
    area.add_controller(drag);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let scroll_view = view.clone();
    let scroll_area = area.clone();
    scroll.connect_scroll(move |_, _dx, dy| {
        let next = zoomed(*scroll_view.borrow(), dy);
        *scroll_view.borrow_mut() = next;
        scroll_area.queue_draw();
        glib::Propagation::Stop
    });
    area.add_controller(scroll);

    area
}

/// Render a large, opaque PNG of the surface for the clipboard or file export.
pub fn png(surface: &Surface3D, dark: bool) -> Option<Vec<u8>> {
    let mut image = gtk::cairo::ImageSurface::create(
        gtk::cairo::Format::ARgb32, graph::EXPORT_WIDTH, graph::EXPORT_HEIGHT,
    ).ok()?;
    {
        let cr = gtk::cairo::Context::new(&image).ok()?;
        let (r, g, b) = graph::background(dark);
        cr.set_source_rgb(r, g, b);
        cr.paint().ok()?;
        draw(&cr, graph::EXPORT_WIDTH, graph::EXPORT_HEIGHT, surface, &View::default(), dark);
    }
    image.flush();
    let stride = image.stride() as usize;
    let data = image.data().ok()?;
    let mut rgba = Vec::with_capacity((graph::EXPORT_WIDTH * graph::EXPORT_HEIGHT * 4) as usize);
    for y in 0..graph::EXPORT_HEIGHT as usize {
        for x in 0..graph::EXPORT_WIDTH as usize {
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
        .write_image(&rgba, graph::EXPORT_WIDTH as u32, graph::EXPORT_HEIGHT as u32, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(bytes)
}

/// Apply a drag to the camera: horizontal drags orbit, vertical drags tilt.
fn orbit(start: View, dx: f64, dy: f64) -> View {
    View {
        yaw: start.yaw + dx * ORBIT,
        pitch: (start.pitch + dy * ORBIT).clamp(-1.45, 1.45),
        zoom: start.zoom,
    }
}

/// Apply a scroll step to the camera zoom.
fn zoomed(view: View, dy: f64) -> View {
    View { zoom: (view.zoom * (1.0 - dy * ZOOM)).clamp(MIN_ZOOM, MAX_ZOOM), ..view }
}

/// Rotate a point around z (yaw) and then around x (pitch). The returned third
/// value is the depth along the view axis, used for sorting.
fn rotate(x: f64, y: f64, z: f64, yaw: f64, pitch: f64) -> (f64, f64, f64) {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let (sin_pitch, cos_pitch) = pitch.sin_cos();
    let x1 = x * cos_yaw - y * sin_yaw;
    let y1 = x * sin_yaw + y * cos_yaw;
    let y2 = y1 * cos_pitch - z * sin_pitch;
    let z2 = y1 * sin_pitch + z * cos_pitch;
    (x1, y2, z2)
}

fn normalize(value: f64, min: f64, max: f64) -> f64 {
    if max - min < 1e-12 {
        return 0.0;
    }
    (value - min) / (max - min) * 2.0 - 1.0
}

fn draw(cr: &gtk::cairo::Context, width: i32, height: i32, surface: &Surface3D, view: &View, dark: bool) {
    let (w, h) = (f64::from(width), f64::from(height));
    if w <= 0.0 || h <= 0.0 || surface.rows < 2 || surface.cols < 2 {
        return;
    }
    let ui_scale = (w.min(h) / 360.0).max(1.0);
    let scale = w.min(h) * 0.31 * view.zoom;
    let (cx, cy) = (w / 2.0, h / 2.0);
    let project = |x: f64, y: f64, z: f64| -> (f64, f64, f64) {
        let (rx, depth, rz) = rotate(x, y, z, view.yaw, view.pitch);
        let perspective = DISTANCE / (DISTANCE + depth);
        (cx + rx * perspective * scale, cy - rz * perspective * scale, depth)
    };
    let nx = |x: f64| normalize(x, surface.x_min, surface.x_max);
    let ny = |y: f64| normalize(y, surface.y_min, surface.y_max);
    let nz = |z: f64| normalize(z.clamp(surface.z_min, surface.z_max), surface.z_min, surface.z_max) * Z_ASPECT;

    // MATLAB theme palette: clean white walls in light mode, dark elevation in dark mode.
    let (wall_fill, grid_color, axis_color, text_color) = if dark {
        (
            (0.18, 0.18, 0.20),
            (0.26, 0.26, 0.28),
            (0.48, 0.48, 0.50),
            (0.72, 0.72, 0.75),
        )
    } else {
        (
            (1.0, 1.0, 1.0),
            (0.86, 0.86, 0.88),
            (0.50, 0.50, 0.53),
            (0.30, 0.30, 0.33),
        )
    };

    // 1. Identify which 3 faces of the bounding box form the back backdrop for this camera angle.
    let rot_depth = |nx: f64, ny: f64, nz: f64| -> f64 {
        rotate(nx, ny, nz, view.yaw, view.pitch).1
    };
    let back_x_max = rot_depth(-1.0, 0.0, 0.0) < rot_depth(1.0, 0.0, 0.0);
    let back_y_max = rot_depth(0.0, -1.0, 0.0) < rot_depth(0.0, 1.0, 0.0);
    let back_z_max = rot_depth(0.0, 0.0, -1.0) < rot_depth(0.0, 0.0, 1.0);

    let wall_x = if back_x_max { 1.0 } else { -1.0 };
    let wall_y = if back_y_max { 1.0 } else { -1.0 };
    let wall_z = if back_z_max { Z_ASPECT } else { -Z_ASPECT };

    // Fill the 3 back walls
    cr.set_source_rgb(wall_fill.0, wall_fill.1, wall_fill.2);
    for corners in [
        [(-1.0, -1.0, wall_z), (1.0, -1.0, wall_z), (1.0, 1.0, wall_z), (-1.0, 1.0, wall_z)],
        [(wall_x, -1.0, -Z_ASPECT), (wall_x, 1.0, -Z_ASPECT), (wall_x, 1.0, Z_ASPECT), (wall_x, -1.0, Z_ASPECT)],
        [(-1.0, wall_y, -Z_ASPECT), (1.0, wall_y, -Z_ASPECT), (1.0, wall_y, Z_ASPECT), (-1.0, wall_y, Z_ASPECT)],
    ] {
        let p0 = project(corners[0].0, corners[0].1, corners[0].2);
        cr.move_to(p0.0, p0.1);
        for c in &corners[1..] {
            let p = project(c.0, c.1, c.2);
            cr.line_to(p.0, p.1);
        }
        cr.close_path();
        cr.fill().ok();
    }

    // Grid lines on back walls
    cr.set_source_rgb(grid_color.0, grid_color.1, grid_color.2);
    cr.set_line_width(0.7 * ui_scale);
    for step in 0..=BOX_DIVISIONS {
        let f = -1.0 + 2.0 * step as f64 / BOX_DIVISIONS as f64;
        let fz = -Z_ASPECT + 2.0 * Z_ASPECT * step as f64 / BOX_DIVISIONS as f64;

        // Lines on Z wall (parallel to X and Y)
        let (p0, p1) = (project(-1.0, f, wall_z), project(1.0, f, wall_z));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);
        let (p0, p1) = (project(f, -1.0, wall_z), project(f, 1.0, wall_z));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);

        // Lines on X wall (parallel to Y and Z)
        let (p0, p1) = (project(wall_x, -1.0, fz), project(wall_x, 1.0, fz));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);
        let (p0, p1) = (project(wall_x, f, -Z_ASPECT), project(wall_x, f, Z_ASPECT));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);

        // Lines on Y wall (parallel to X and Z)
        let (p0, p1) = (project(-1.0, wall_y, fz), project(1.0, wall_y, fz));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);
        let (p0, p1) = (project(f, wall_y, -Z_ASPECT), project(f, wall_y, Z_ASPECT));
        cr.move_to(p0.0, p0.1); cr.line_to(p1.0, p1.1);
    }
    cr.stroke().ok();

    // Outlines of back walls
    cr.set_source_rgb(axis_color.0, axis_color.1, axis_color.2);
    cr.set_line_width(0.9 * ui_scale);
    for corners in [
        [(-1.0, -1.0, wall_z), (1.0, -1.0, wall_z), (1.0, 1.0, wall_z), (-1.0, 1.0, wall_z)],
        [(wall_x, -1.0, -Z_ASPECT), (wall_x, 1.0, -Z_ASPECT), (wall_x, 1.0, Z_ASPECT), (wall_x, -1.0, Z_ASPECT)],
        [(-1.0, wall_y, -Z_ASPECT), (1.0, wall_y, -Z_ASPECT), (1.0, wall_y, Z_ASPECT), (-1.0, wall_y, Z_ASPECT)],
    ] {
        let p0 = project(corners[0].0, corners[0].1, corners[0].2);
        cr.move_to(p0.0, p0.1);
        for c in &corners[1..] {
            let p = project(c.0, c.1, c.2);
            cr.line_to(p.0, p.1);
        }
        cr.close_path();
        cr.stroke().ok();
    }

    // 2. Project surface vertices
    let projected: Vec<Option<(f64, f64, f64)>> = (0..surface.rows * surface.cols)
        .map(|index| {
            let (row, col) = (index / surface.cols, index % surface.cols);
            surface.value(row, col).map(|z| project(nx(surface.x_at(col)), ny(surface.y_at(row)), nz(z)))
        })
        .collect();

    let (lx, ly, lz): (f64, f64, f64) = (-0.35, -0.55, 0.75);
    let light_length = (lx * lx + ly * ly + lz * lz).sqrt();
    let (lx, ly, lz) = (lx / light_length, ly / light_length, lz / light_length);

    let z_range = surface.z_max - surface.z_min;
    let z_span = if z_range.abs() < 1e-12 { 1.0 } else { z_range };

    // 3. Assemble and sort quads back to front
    let mut quads: Vec<(f64, [[f64; 2]; 4], f64, f64)> = Vec::new();
    for row in 0..surface.rows - 1 {
        for col in 0..surface.cols - 1 {
            let corners = [
                (row, col),
                (row, col + 1),
                (row + 1, col + 1),
                (row + 1, col),
            ];
            let Some(points) = corners
                .iter()
                .map(|&(r, c)| projected[r * surface.cols + c].map(|p| (p.0, p.1)))
                .collect::<Option<Vec<_>>>()
            else { continue };
            let depth = corners
                .iter()
                .map(|&(r, c)| projected[r * surface.cols + c].map_or(0.0, |p| p.2))
                .sum::<f64>() / 4.0;
            let (z0, z1, z2, z3) = (
                surface.value(row, col).unwrap_or(surface.z_min),
                surface.value(row, col + 1).unwrap_or(surface.z_min),
                surface.value(row + 1, col + 1).unwrap_or(surface.z_min),
                surface.value(row + 1, col).unwrap_or(surface.z_min),
            );
            let avg_z = (z0 + z1 + z2 + z3) / 4.0;
            let world = [
                [nx(surface.x_at(col)), ny(surface.y_at(row)), nz(z0)],
                [nx(surface.x_at(col + 1)), ny(surface.y_at(row)), nz(z1)],
                [nx(surface.x_at(col)), ny(surface.y_at(row + 1)), nz(z3)],
            ];
            let u = [world[1][0] - world[0][0], world[1][1] - world[0][1], world[1][2] - world[0][2]];
            let v = [world[2][0] - world[0][0], world[2][1] - world[0][1], world[2][2] - world[0][2]];
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            let brightness = if length > 1e-12 {
                let facing = ((n[0] * lx + n[1] * ly + n[2] * lz) / length).abs();
                0.62 + 0.38 * facing
            } else {
                0.62
            };
            let quad = [[points[0].0, points[0].1], [points[1].0, points[1].1],
                        [points[2].0, points[2].1], [points[3].0, points[3].1]];
            quads.push((depth, quad, avg_z, brightness));
        }
    }
    quads.sort_by(|a, b| b.0.total_cmp(&a.0));

    // 4. Render surface: Parula colormap face + black mesh wireframe lines
    let mesh_edge = (0.0, 0.0, 0.0);
    for (_, quad, avg_z, brightness) in quads {
        let t = (avg_z - surface.z_min) / z_span;
        let fill = sample_parula(t, brightness);
        cr.set_source_rgb(fill.0, fill.1, fill.2);
        cr.move_to(quad[0][0], quad[0][1]);
        for point in &quad[1..] {
            cr.line_to(point[0], point[1]);
        }
        cr.close_path();
        cr.fill_preserve().ok();
        cr.set_source_rgb(mesh_edge.0, mesh_edge.1, mesh_edge.2);
        cr.set_line_width(0.6 * ui_scale);
        cr.stroke().ok();
    }

    // 5. Complete box frame edges
    cr.set_line_width(0.8 * ui_scale);
    cr.set_source_rgb(axis_color.0, axis_color.1, axis_color.2);
    let all_edges = [
        ((-1.0, -1.0, -Z_ASPECT), (1.0, -1.0, -Z_ASPECT)),
        ((-1.0, 1.0, -Z_ASPECT), (1.0, 1.0, -Z_ASPECT)),
        ((-1.0, -1.0, Z_ASPECT), (1.0, -1.0, Z_ASPECT)),
        ((-1.0, 1.0, Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
        ((-1.0, -1.0, -Z_ASPECT), (-1.0, 1.0, -Z_ASPECT)),
        ((1.0, -1.0, -Z_ASPECT), (1.0, 1.0, -Z_ASPECT)),
        ((-1.0, -1.0, Z_ASPECT), (-1.0, 1.0, Z_ASPECT)),
        ((1.0, -1.0, Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
        ((-1.0, -1.0, -Z_ASPECT), (-1.0, -1.0, Z_ASPECT)),
        ((1.0, -1.0, -Z_ASPECT), (1.0, -1.0, Z_ASPECT)),
        ((-1.0, 1.0, -Z_ASPECT), (-1.0, 1.0, Z_ASPECT)),
        ((1.0, 1.0, -Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
    ];
    for edge in all_edges {
        let p0 = project(edge.0.0, edge.0.1, edge.0.2);
        let p1 = project(edge.1.0, edge.1.1, edge.1.2);
        cr.move_to(p0.0, p0.1);
        cr.line_to(p1.0, p1.1);
    }
    cr.stroke().ok();

    // 6. Draw front axes with ticks and numeric values
    let z_edges = [
        ((-1.0, -1.0, -Z_ASPECT), (-1.0, -1.0, Z_ASPECT)),
        ((1.0, -1.0, -Z_ASPECT), (1.0, -1.0, Z_ASPECT)),
        ((-1.0, 1.0, -Z_ASPECT), (-1.0, 1.0, Z_ASPECT)),
        ((1.0, 1.0, -Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
    ];
    let closest_z = z_edges.into_iter().min_by(|a, b| {
        let da = (rotate(a.0.0, a.0.1, a.0.2, view.yaw, view.pitch).1 + rotate(a.1.0, a.1.1, a.1.2, view.yaw, view.pitch).1) / 2.0;
        let db = (rotate(b.0.0, b.0.1, b.0.2, view.yaw, view.pitch).1 + rotate(b.1.0, b.1.1, b.1.2, view.yaw, view.pitch).1) / 2.0;
        da.total_cmp(&db)
    }).unwrap_or(z_edges[0]);

    let x_edges = [
        ((-1.0, -1.0, -Z_ASPECT), (1.0, -1.0, -Z_ASPECT)),
        ((-1.0, 1.0, -Z_ASPECT), (1.0, 1.0, -Z_ASPECT)),
        ((-1.0, -1.0, Z_ASPECT), (1.0, -1.0, Z_ASPECT)),
        ((-1.0, 1.0, Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
    ];
    let closest_x = x_edges.into_iter().min_by(|a, b| {
        let da = (rotate(a.0.0, a.0.1, a.0.2, view.yaw, view.pitch).1 + rotate(a.1.0, a.1.1, a.1.2, view.yaw, view.pitch).1) / 2.0;
        let db = (rotate(b.0.0, b.0.1, b.0.2, view.yaw, view.pitch).1 + rotate(b.1.0, b.1.1, b.1.2, view.yaw, view.pitch).1) / 2.0;
        da.total_cmp(&db)
    }).unwrap_or(x_edges[0]);

    let y_edges = [
        ((-1.0, -1.0, -Z_ASPECT), (-1.0, 1.0, -Z_ASPECT)),
        ((1.0, -1.0, -Z_ASPECT), (1.0, 1.0, -Z_ASPECT)),
        ((-1.0, -1.0, Z_ASPECT), (-1.0, 1.0, Z_ASPECT)),
        ((1.0, -1.0, Z_ASPECT), (1.0, 1.0, Z_ASPECT)),
    ];
    let closest_y = y_edges.into_iter().min_by(|a, b| {
        let da = (rotate(a.0.0, a.0.1, a.0.2, view.yaw, view.pitch).1 + rotate(a.1.0, a.1.1, a.1.2, view.yaw, view.pitch).1) / 2.0;
        let db = (rotate(b.0.0, b.0.1, b.0.2, view.yaw, view.pitch).1 + rotate(b.1.0, b.1.1, b.1.2, view.yaw, view.pitch).1) / 2.0;
        da.total_cmp(&db)
    }).unwrap_or(y_edges[0]);

    let draw_axis_ticks = |p_start: (f64, f64, f64), p_end: (f64, f64, f64), min_val: f64, max_val: f64| {
        let s0 = project(p_start.0, p_start.1, p_start.2);
        let s1 = project(p_end.0, p_end.1, p_end.2);
        cr.set_line_width(1.2 * ui_scale);
        cr.set_source_rgb(axis_color.0, axis_color.1, axis_color.2);
        cr.move_to(s0.0, s0.1);
        cr.line_to(s1.0, s1.1);
        cr.stroke().ok();

        let vx = s1.0 - s0.0;
        let vy = s1.1 - s0.1;
        let len = (vx * vx + vy * vy).sqrt();
        if len < 1e-6 { return; }
        let (ux, uy) = (vx / len, vy / len);
        let (n1x, n1y) = (-uy, ux);
        let (n2x, n2y) = (uy, -ux);
        let (mx, my) = ((s0.0 + s1.0) / 2.0, (s0.1 + s1.1) / 2.0);
        let (cx_vec_x, cx_vec_y) = (mx - cx, my - cy);
        let dot1 = n1x * cx_vec_x + n1y * cx_vec_y;
        let dot2 = n2x * cx_vec_x + n2y * cx_vec_y;
        let (nx, ny) = if dot1 >= dot2 { (n1x, n1y) } else { (n2x, n2y) };

        let tick_len = 5.0 * ui_scale;
        let gap = 4.0 * ui_scale;
        cr.set_font_size(9.0 * ui_scale);

        for i in 0..=BOX_DIVISIONS {
            let f = i as f64 / BOX_DIVISIONS as f64;
            let px3 = p_start.0 + f * (p_end.0 - p_start.0);
            let py3 = p_start.1 + f * (p_end.1 - p_start.1);
            let pz3 = p_start.2 + f * (p_end.2 - p_start.2);
            let s = project(px3, py3, pz3);

            let (tx, ty) = (s.0 + nx * tick_len, s.1 + ny * tick_len);
            cr.set_line_width(1.0 * ui_scale);
            cr.set_source_rgb(axis_color.0, axis_color.1, axis_color.2);
            cr.move_to(s.0, s.1);
            cr.line_to(tx, ty);
            cr.stroke().ok();

            let val = min_val + f * (max_val - min_val);
            let label = graph::tick_text(val);
            let extents = cr.text_extents(&label).ok();
            let (tw, th) = extents.map(|e| (e.width(), e.height())).unwrap_or((0.0, 0.0));

            let mut lx = s.0 + nx * (tick_len + gap);
            let mut ly = s.1 + ny * (tick_len + gap);

            if nx < -0.3 {
                lx -= tw;
            } else if nx <= 0.3 {
                lx -= tw / 2.0;
            }

            if ny < -0.3 {
                ly -= th * 0.4;
            } else if ny > 0.3 {
                ly += th * 0.9;
            } else {
                ly += th * 0.35;
            }

            cr.set_source_rgb(text_color.0, text_color.1, text_color.2);
            cr.move_to(lx, ly);
            cr.show_text(&label).ok();
        }
    };

    draw_axis_ticks(closest_z.0, closest_z.1, surface.z_min, surface.z_max);
    draw_axis_ticks(closest_x.0, closest_x.1, surface.x_min, surface.x_max);
    draw_axis_ticks(closest_y.0, closest_y.1, surface.y_min, surface.y_max);
}

#[cfg(test)]
mod tests {
    use super::{draw, rotate, View};
    use gtk4::cairo::{Context, Format, ImageSurface};
    use snapx_app::quick::calc::surface;

    fn render(surface: &snapx_app::quick::calc::Surface3D, view: View, width: i32, height: i32) -> Vec<u8> {
        let mut image = ImageSurface::create(Format::ARgb32, width, height).unwrap();
        {
            let cr = Context::new(&image).unwrap();
            draw(&cr, width, height, surface, &view, true);
        }
        image.flush();
        let data = image.data().unwrap().to_vec();
        data
    }

    #[test]
    fn exports_an_opaque_png_at_export_size() {
        use image::GenericImageView;
        let surface = surface("sin(x)*cos(y)").unwrap();
        let bytes = super::png(&surface, true).expect("PNG export");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let image = image::load_from_memory(&bytes).expect("decodable PNG");
        assert_eq!(image.dimensions(), (super::graph::EXPORT_WIDTH as u32, super::graph::EXPORT_HEIGHT as u32));
        assert_eq!(image.to_rgba8().get_pixel(0, 0).0[..3], [35, 35, 38]);
    }

    #[test]
    fn drag_and_scroll_update_the_camera() {
        let start = View::default();
        let dragged = super::orbit(start, 100.0, 50.0);
        assert!(dragged.yaw > start.yaw && dragged.pitch > start.pitch);
        assert_eq!(super::orbit(start, 0.0, 10_000.0).pitch, 1.45);
        assert!(super::zoomed(start, -1.0).zoom > start.zoom);
        assert!(super::zoomed(start, 1.0).zoom < start.zoom);
        assert_eq!(super::zoomed(start, 10_000.0).zoom, super::MIN_ZOOM);
    }

    #[test]
    fn rotation_moves_a_point_off_the_view_axis() {
        assert_eq!(rotate(1.0, 2.0, 3.0, 0.0, 0.0), (1.0, 2.0, 3.0));
        let quarter = rotate(1.0, 0.0, 0.0, std::f64::consts::FRAC_PI_2, 0.0);
        assert!(quarter.0.abs() < 1e-12 && (quarter.1 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn renders_and_reacts_to_orbit_and_zoom() {
        let surface = surface("sin(x)*cos(y)").unwrap();
        let default = render(&surface, View::default(), 400, 300);
        let stride = 400 * 4;
        let matlab_colored = (0..300).any(|y| (0..400).any(|x| {
            let p = y * stride + x * 4;
            let (r, g, b) = (default[p + 2], default[p + 1], default[p]);
            // MATLAB Parula paints cool blues in valleys and warm yellows/greens at peaks
            (b > 100 && b > r) || (r > 120 && g > 40)
        }));
        assert!(matlab_colored, "the surface paints MATLAB colormap pixels");
        let rotated = render(&surface, View { yaw: 2.1, ..View::default() }, 400, 300);
        assert_ne!(default, rotated, "orbiting changes the image");
        let zoomed = render(&surface, View { zoom: 1.8, ..View::default() }, 400, 300);
        assert_ne!(default, zoomed, "zooming changes the image");
    }

    #[test]
    fn renders_various_surface_topologies_safely() {
        for expr in ["x^2 - y^2", "z = 2", "sqrt(x*y)", "1 / (x^2 + y^2 + 0.1)"] {
            let s = surface(expr).expect(expr);
            let img = render(&s, View::default(), 400, 300);
            assert_eq!(img.len(), 400 * 300 * 4);
        }
    }
}
