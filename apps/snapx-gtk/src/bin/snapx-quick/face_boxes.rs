//! Face boxes painted over a picture preview, aligned with the letterboxed image.
use super::*;
use snapx::faces::FileFace;

/// A drawing area over one previewed picture. `set_faces` can arrive after the picture is shown.
pub(super) struct View {
    area: gtk::DrawingArea,
    faces: Rc<RefCell<Vec<FileFace>>>,
}

impl View {
    pub(super) fn new(picture: &gtk::Picture) -> Self {
        let intrinsic = picture
            .paintable()
            .map(|paintable| {
                (
                    f64::from(paintable.intrinsic_width()),
                    f64::from(paintable.intrinsic_height()),
                )
            })
            .unwrap_or((0.0, 0.0));
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_halign(gtk::Align::Fill);
        area.set_valign(gtk::Align::Fill);
        // Wheel, drag and double-click stay with the picture underneath.
        area.set_can_target(false);
        let faces = Rc::new(RefCell::new(Vec::<FileFace>::new()));
        let marks = faces.clone();
        area.set_draw_func(move |_, cr, width, height| {
            draw(cr, width, height, intrinsic, &marks.borrow());
        });
        Self { area, faces }
    }

    pub(super) fn widget(&self) -> gtk::DrawingArea {
        self.area.clone()
    }

    pub(super) fn set_faces(&self, faces: Vec<FileFace>) {
        *self.faces.borrow_mut() = faces;
        self.area.queue_draw();
    }
}

fn draw(
    cr: &gtk::cairo::Context,
    width: i32,
    height: i32,
    intrinsic: (f64, f64),
    faces: &[FileFace],
) {
    let Some((left, top, image_width, image_height)) =
        displayed(intrinsic, (f64::from(width), f64::from(height)))
    else {
        return;
    };
    for face in faces {
        let Some((x, y, box_width, box_height)) =
            face_rect(left, top, image_width, image_height, face.bounds)
        else {
            continue;
        };
        outline(cr, x, y, box_width, box_height);
        if let Some(name) = face
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            nameplate(cr, x, y, f64::from(width), name);
        }
    }
}

/// The picture's drawn rectangle inside its widget, after `GtkPicture` letterboxing.
fn displayed(image: (f64, f64), area: (f64, f64)) -> Option<(f64, f64, f64, f64)> {
    if image.0 <= 0.0 || image.1 <= 0.0 || area.0 <= 0.0 || area.1 <= 0.0 {
        return None;
    }
    let scale = (area.0 / image.0).min(area.1 / image.1);
    let (width, height) = (image.0 * scale, image.1 * scale);
    Some((
        (area.0 - width) / 2.0,
        (area.1 - height) / 2.0,
        width,
        height,
    ))
}

/// A normalized `[x, y, width, height]` face box in widget pixels, clamped to the picture.
fn face_rect(
    left: f64,
    top: f64,
    image_width: f64,
    image_height: f64,
    [x, y, width, height]: [f32; 4],
) -> Option<(f64, f64, f64, f64)> {
    let values = [x, y, width, height];
    if !values.iter().all(|value| value.is_finite()) || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let (x, y, width, height) = (
        f64::from(x),
        f64::from(y),
        f64::from(width),
        f64::from(height),
    );
    let x0 = x.clamp(0.0, 1.0);
    let y0 = y.clamp(0.0, 1.0);
    let x1 = (x + width).clamp(x0, 1.0);
    let y1 = (y + height).clamp(y0, 1.0);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((
        left + x0 * image_width,
        top + y0 * image_height,
        (x1 - x0) * image_width,
        (y1 - y0) * image_height,
    ))
}

/// GTK decodes these formats without applying EXIF orientation, while the face worker
/// does apply it. Their stored boxes therefore need the inverse rotation for the preview.
pub(super) fn gtk_reads_raw(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg"
    )
}

/// The EXIF orientation of the source picture, or 1 when it is absent or unreadable.
pub(super) fn orientation(path: &Path) -> u8 {
    let Ok(file) = std::fs::File::open(path) else {
        return 1;
    };
    let exif = match exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) {
        Ok(exif) => exif,
        Err(exif::Error::PartialResult(partial)) => partial.into_inner().0,
        Err(_) => return 1,
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .filter(|value| (1..=8).contains(value))
        .unwrap_or(1) as u8
}

/// Move an oriented normalized box back into the unrotated picture GTK displays.
pub(super) fn unorient(mut face: FileFace, orientation: u8) -> FileFace {
    let [u, v, width, height] = face.bounds;
    let (x, y, box_width, box_height) = match orientation {
        2 => (1.0 - u - width, v, width, height),
        3 => (1.0 - u - width, 1.0 - v - height, width, height),
        4 => (u, 1.0 - v - height, width, height),
        5 => (v, u, height, width),
        6 => (v, 1.0 - u - width, height, width),
        7 => (1.0 - v - height, 1.0 - u - width, height, width),
        8 => (1.0 - v - height, u, height, width),
        _ => (u, v, width, height),
    };
    face.bounds = [x, y, box_width, box_height];
    face
}

/// Black under-stroke then white: visible on light and dark pictures alike.
fn outline(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64) {
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
    cr.set_line_width(4.0);
    cr.rectangle(x, y, width, height);
    cr.stroke().ok();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(2.0);
    cr.rectangle(x, y, width, height);
    cr.stroke().ok();
}

/// A named person's name above the box, moved inside when the box touches the top.
fn nameplate(cr: &gtk::cairo::Context, x: f64, y: f64, area_width: f64, name: &str) {
    cr.select_font_face(
        "Sans",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Bold,
    );
    cr.set_font_size(12.0);
    let Ok(extents) = cr.text_extents(name) else {
        return;
    };
    let label_width = extents.width() + 8.0;
    let label_height = extents.height() + 6.0;
    let label_x = x.min((area_width - label_width).max(0.0)).max(0.0);
    let mut label_y = y - label_height - 2.0;
    if label_y < 0.0 {
        label_y = y + 2.0;
    }
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.72);
    cr.rectangle(label_x, label_y, label_width, label_height);
    cr.fill().ok();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
    cr.move_to(label_x + 4.0, label_y + 3.0 - extents.y_bearing());
    cr.show_text(name).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displayed_area_matches_the_letterboxed_picture() {
        assert_eq!(
            displayed((400.0, 200.0), (360.0, 260.0)),
            Some((0.0, 40.0, 360.0, 180.0))
        );
        assert_eq!(
            displayed((200.0, 400.0), (360.0, 260.0)),
            Some((115.0, 0.0, 130.0, 260.0))
        );
        assert_eq!(displayed((0.0, 0.0), (360.0, 260.0)), None);
    }

    fn near(actual: Option<(f64, f64, f64, f64)>, expected: (f64, f64, f64, f64)) {
        let actual = actual.expect("a visible rectangle");
        for (actual, expected) in [actual.0, actual.1, actual.2, actual.3]
            .into_iter()
            .zip([expected.0, expected.1, expected.2, expected.3])
        {
            assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
        }
    }

    #[test]
    fn face_rect_maps_normalized_bounds_and_clamps_to_the_picture() {
        near(
            face_rect(0.0, 40.0, 360.0, 180.0, [0.1, 0.2, 0.3, 0.4]),
            (36.0, 76.0, 108.0, 72.0),
        );
        near(
            face_rect(0.0, 40.0, 360.0, 180.0, [0.9, 0.9, 0.5, 0.5]),
            (324.0, 202.0, 36.0, 18.0),
        );
        near(
            face_rect(0.0, 0.0, 360.0, 180.0, [-0.2, -0.1, 0.3, 0.2]),
            (0.0, 0.0, 36.0, 18.0),
        );
        assert_eq!(
            face_rect(0.0, 0.0, 360.0, 180.0, [0.5, 0.5, 0.0, 0.1]),
            None
        );
        assert_eq!(
            face_rect(0.0, 0.0, 360.0, 180.0, [0.5, 0.5, f32::NAN, 0.1]),
            None
        );
    }

    #[test]
    fn exif_orientation_moves_boxes_back_to_the_unrotated_picture() {
        let face = FileFace {
            name: None,
            bounds: [0.1, 0.2, 0.3, 0.4],
        };
        let mapped = |orientation| {
            let [x, y, width, height] = unorient(face.clone(), orientation).bounds;
            (
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            )
        };
        for (orientation, expected) in [
            (1, (0.1, 0.2, 0.3, 0.4)),
            (2, (0.6, 0.2, 0.3, 0.4)),
            (3, (0.6, 0.4, 0.3, 0.4)),
            (4, (0.1, 0.4, 0.3, 0.4)),
            (5, (0.2, 0.1, 0.4, 0.3)),
            (6, (0.2, 0.6, 0.4, 0.3)),
            (7, (0.4, 0.6, 0.4, 0.3)),
            (8, (0.4, 0.1, 0.4, 0.3)),
        ] {
            near(Some(mapped(orientation)), expected);
        }
        assert!(gtk_reads_raw(Path::new("photo.JPG")));
        assert!(!gtk_reads_raw(Path::new("photo.heic")));
    }

    #[test]
    fn draw_paints_the_box_inside_the_letterboxed_image() {
        let mut surface =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 360, 260).unwrap();
        let cr = gtk::cairo::Context::new(&surface).unwrap();
        let face = FileFace {
            name: Some("Mira".into()),
            bounds: [0.1, 0.2, 0.3, 0.4],
        };
        draw(&cr, 360, 260, (360.0, 180.0), std::slice::from_ref(&face));
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        // The face's left edge sits at x=36; y=80 is inside the 72px-tall box.
        let pixel = 80 * stride + 36 * 4;
        let alpha = if cfg!(target_endian = "little") {
            data[pixel + 3]
        } else {
            data[pixel]
        };
        assert!(alpha > 100, "the box stroke must be visible");
    }
}
