//! Wheel zoom for the image preview: fit inside the pane, zoom around the cursor, drag to pan.
use super::*;

/// Fraction of the current zoom per wheel notch; the graph preview uses the same feel.
const ZOOM_STEP: f64 = 0.15;
const MIN_ZOOM: f64 = 1.0;
const MAX_ZOOM: f64 = 8.0;
const ZOOM_EPSILON: f64 = 1e-6;

/// One image in its pane: the fitted size at 1x, the pane, and the current zoom.
#[derive(Clone, Copy, Debug)]
struct Frame {
    zoom: f64,
    image: (f64, f64),
    viewport: (f64, f64),
}

impl Frame {
    /// The picture widget's size: the pane at 1x, then scaled with the zoom.
    fn content(&self) -> (f64, f64) {
        (self.viewport.0 * self.zoom, self.viewport.1 * self.zoom)
    }

    /// The image's size inside that widget, letterboxed by `GtkPicture`.
    fn displayed(&self) -> (f64, f64) {
        (self.image.0 * self.zoom, self.image.1 * self.zoom)
    }

    /// The image's top-left corner inside the picture widget.
    fn origin(&self) -> (f64, f64) {
        let content = self.content();
        let displayed = self.displayed();
        ((content.0 - displayed.0) / 2.0, (content.1 - displayed.1) / 2.0)
    }
}

/// The largest image that fits inside the pane, preserving the image's aspect.
fn fit(image: (f64, f64), viewport: (f64, f64)) -> (f64, f64) {
    if image.0 <= 0.0 || image.1 <= 0.0 || viewport.0 <= 0.0 || viewport.1 <= 0.0 {
        return (viewport.0.max(1.0), viewport.1.max(1.0));
    }
    let factor = (viewport.0 / image.0).min(viewport.1 / image.1);
    (image.0 * factor, image.1 * factor)
}

/// Multiplier for one wheel delta: up (negative) zooms in, down zooms out.
fn factor(dy: f64) -> f64 {
    (1.0 - dy * ZOOM_STEP).clamp(0.5, 2.0)
}

/// Keep an offset inside the image: a small image stays centred, a large one stays covered.
fn clamp_offset(offset: f64, content: f64, viewport: f64, displayed: f64) -> f64 {
    if displayed <= viewport {
        (content - viewport) / 2.0
    } else {
        let origin = (content - displayed) / 2.0;
        offset.clamp(origin, origin + displayed - viewport)
    }
}

/// One wheel step, keeping the image point under `cursor` where it is.
/// `None` means the zoom is at its limit, so the wheel may belong to the pane instead.
fn wheel(frame: &Frame, offset: (f64, f64), cursor: (f64, f64), dy: f64) -> Option<(f64, (f64, f64))> {
    let zoom = (frame.zoom * factor(dy)).clamp(MIN_ZOOM, MAX_ZOOM);
    if (zoom - frame.zoom).abs() < ZOOM_EPSILON {
        return None;
    }
    let origin = frame.origin();
    let displayed = frame.displayed();
    let u = (offset.0 + cursor.0 - origin.0) / displayed.0.max(1.0);
    let v = (offset.1 + cursor.1 - origin.1) / displayed.1.max(1.0);
    let next = Frame { zoom, ..*frame };
    let content = next.content();
    let displayed = next.displayed();
    let origin = next.origin();
    Some((
        zoom,
        (
            clamp_offset(u * displayed.0 + origin.0 - cursor.0, content.0, frame.viewport.0, displayed.0),
            clamp_offset(v * displayed.1 + origin.1 - cursor.1, content.1, frame.viewport.1, displayed.1),
        ),
    ))
}

/// One drag step: the image follows the pointer, kept inside the pane where it can be reached.
fn drag(frame: &Frame, start: (f64, f64), delta: (f64, f64)) -> Option<(f64, f64)> {
    if frame.zoom <= MIN_ZOOM + ZOOM_EPSILON {
        return None;
    }
    let content = frame.content();
    let displayed = frame.displayed();
    Some((
        clamp_offset(start.0 - delta.0, content.0, frame.viewport.0, displayed.0),
        clamp_offset(start.1 - delta.1, content.1, frame.viewport.1, displayed.1),
    ))
}

/// The frame for the current pane and zoom, or `None` before the preview has an allocation.
fn current(scroller: &gtk::ScrolledWindow, intrinsic: (f64, f64), zoom: f64) -> Option<Frame> {
    let viewport = (f64::from(scroller.width()), f64::from(scroller.height()));
    if viewport.0 < 2.0 || viewport.1 < 2.0 {
        return None;
    }
    let image = if intrinsic.0 > 0.0 && intrinsic.1 > 0.0 { intrinsic } else { viewport };
    Some(Frame { zoom, image: fit(image, viewport), viewport })
}

fn offsets(scroller: &gtk::ScrolledWindow) -> (f64, f64) {
    (scroller.hadjustment().value(), scroller.vadjustment().value())
}

/// Move the picture and the scroll offsets in one step. Configuring the adjustment here keeps the
/// anchor exact: `GtkViewport` only updates the upper bound on the next frame.
fn place(picture: &gtk::Picture, scroller: &gtk::ScrolledWindow, frame: &Frame, offset: (f64, f64)) {
    let content = frame.content();
    if frame.zoom <= MIN_ZOOM + ZOOM_EPSILON {
        // Zero request lets `GtkViewport` size the picture to the pane again: a fit, no scroll range.
        picture.set_size_request(0, 0);
    } else {
        picture.set_size_request(content.0.round() as i32, content.1.round() as i32);
    }
    let horizontal = scroller.hadjustment();
    horizontal.set_page_size(frame.viewport.0);
    horizontal.set_upper(content.0.max(frame.viewport.0));
    horizontal.set_value(offset.0);
    let vertical = scroller.vadjustment();
    vertical.set_page_size(frame.viewport.1);
    vertical.set_upper(content.1.max(frame.viewport.1));
    vertical.set_value(offset.1);
}

/// A picture that fills the pane at 1x, zooms under the wheel, and pans by dragging.
pub(super) fn view(picture: gtk::Picture) -> gtk::ScrolledWindow {
    view_with_overlay(picture, None)
}

/// The same fitted, zooming picture with one child painted over it at its content size.
/// The overlay follows the picture's allocation, so marks stay aligned at every zoom.
pub(super) fn view_with_overlay(
    picture: gtk::Picture,
    overlay: Option<gtk::Widget>,
) -> gtk::ScrolledWindow {
    picture.set_can_shrink(true);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture.set_size_request(0, 0);
    picture.add_css_class("preview-picture");

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::External);
    scroller.set_kinetic_scrolling(false);
    scroller.set_hexpand(true);
    scroller.set_vexpand(true);
    scroller.set_margin_top(8);
    scroller.set_margin_bottom(8);
    scroller.set_margin_start(8);
    scroller.set_margin_end(8);
    scroller.set_overflow(gtk::Overflow::Hidden);
    scroller.add_css_class("preview-zoom");
    scroller.set_tooltip_text(Some("Scroll to zoom · Drag to pan · Double-click to fit"));
    let content: gtk::Widget = match overlay {
        Some(overlay) => {
            let stack = gtk::Overlay::new();
            stack.set_child(Some(&picture));
            stack.add_overlay(&overlay);
            stack.upcast()
        }
        None => picture.clone().upcast(),
    };
    scroller.set_child(Some(&content));

    let intrinsic = picture
        .paintable()
        .map(|paintable| (f64::from(paintable.intrinsic_width()), f64::from(paintable.intrinsic_height())))
        .unwrap_or((0.0, 0.0));
    let zoom = Rc::new(Cell::new(MIN_ZOOM));
    let pointer = Rc::new(Cell::new((-1.0, -1.0)));
    let drag_start = Rc::new(Cell::new((0.0, 0.0)));

    let motion = gtk::EventControllerMotion::new();
    let motion_pointer = pointer.clone();
    let motion_scroller = scroller.clone();
    motion.connect_motion(move |_, x, y| {
        let offset = offsets(&motion_scroller);
        motion_pointer.set((x - offset.0, y - offset.1));
    });
    picture.add_controller(motion);

    let wheel_controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let wheel_picture = picture.clone();
    let wheel_scroller = scroller.clone();
    let wheel_zoom = zoom.clone();
    let wheel_pointer = pointer.clone();
    wheel_controller.connect_scroll(move |_, _dx, dy| {
        if dy == 0.0 {
            return glib::Propagation::Proceed;
        }
        let Some(frame) = current(&wheel_scroller, intrinsic, wheel_zoom.get()) else {
            return glib::Propagation::Proceed;
        };
        let (x, y) = wheel_pointer.get();
        let cursor = if x < 0.0 { (frame.viewport.0 / 2.0, frame.viewport.1 / 2.0) } else { (x, y) };
        match wheel(&frame, offsets(&wheel_scroller), cursor, dy) {
            Some((zoom, offset)) => {
                wheel_zoom.set(zoom);
                place(&wheel_picture, &wheel_scroller, &Frame { zoom, ..frame }, offset);
                glib::Propagation::Stop
            }
            // At 1x, scrolling down belongs to the pane behind the picture.
            None if frame.zoom <= MIN_ZOOM + ZOOM_EPSILON && dy > 0.0 => glib::Propagation::Proceed,
            None => glib::Propagation::Stop,
        }
    });
    picture.add_controller(wheel_controller);

    let drag_controller = gtk::GestureDrag::new();
    let begin_scroller = scroller.clone();
    let begin_start = drag_start.clone();
    drag_controller.connect_drag_begin(move |_, _x, _y| {
        begin_start.set(offsets(&begin_scroller));
    });
    let drag_scroller = scroller.clone();
    let drag_picture = picture.clone();
    let drag_zoom = zoom.clone();
    drag_controller.connect_drag_update(move |_, dx, dy| {
        let Some(frame) = current(&drag_scroller, intrinsic, drag_zoom.get()) else { return };
        if let Some(offset) = drag(&frame, drag_start.get(), (dx, dy)) {
            place(&drag_picture, &drag_scroller, &frame, offset);
        }
    });
    picture.add_controller(drag_controller);

    let reset = gtk::GestureClick::new();
    let reset_scroller = scroller.clone();
    let reset_picture = picture.clone();
    let reset_zoom = zoom.clone();
    reset.connect_pressed(move |_, presses, _x, _y| {
        if presses != 2 {
            return;
        }
        reset_zoom.set(MIN_ZOOM);
        if let Some(frame) = current(&reset_scroller, intrinsic, MIN_ZOOM) {
            place(&reset_picture, &reset_scroller, &frame, (0.0, 0.0));
        }
    });
    picture.add_controller(reset);

    scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(zoom: f64, image: (f64, f64), viewport: (f64, f64)) -> Frame {
        Frame { zoom, image, viewport }
    }

    #[test]
    fn fit_preserves_the_aspect_and_upscales_small_images() {
        assert_eq!(fit((400.0, 200.0), (360.0, 260.0)), (360.0, 180.0));
        assert_eq!(fit((100.0, 100.0), (360.0, 260.0)), (260.0, 260.0));
        assert_eq!(fit((0.0, 0.0), (360.0, 260.0)), (360.0, 260.0));
    }

    #[test]
    fn wheel_keeps_the_point_under_the_cursor() {
        let start = frame(1.0, (360.0, 180.0), (360.0, 260.0));
        let cursor = (250.0, 100.0);
        let (zoom, offset) = wheel(&start, (0.0, 0.0), cursor, -1.0).expect("wheel up zooms in");
        assert!((zoom - 1.15).abs() < 1e-9);
        let next = Frame { zoom, ..start };
        let origin = next.origin();
        let displayed = next.displayed();
        let u = (offset.0 + cursor.0 - origin.0) / displayed.0;
        assert!((u - 250.0 / 360.0).abs() < 1e-9, "horizontal anchor moved");
        // The zoomed image is still shorter than the pane, so that axis stays centred.
        let image_centre = origin.1 - offset.1 + displayed.1 / 2.0;
        assert!((image_centre - next.viewport.1 / 2.0).abs() < 1e-9, "a fitted axis must stay centred");
    }

    #[test]
    fn wheel_stops_at_fit_and_at_the_maximum() {
        let fitted = frame(1.0, (360.0, 180.0), (360.0, 260.0));
        assert!(wheel(&fitted, (0.0, 0.0), (180.0, 130.0), 1.0).is_none(), "cannot zoom below a fit");
        assert!(wheel(&fitted, (0.0, 0.0), (180.0, 130.0), -100.0).is_some());
        let limit = frame(8.0, (360.0, 180.0), (360.0, 260.0));
        assert!(wheel(&limit, (0.0, 0.0), (180.0, 130.0), -1.0).is_none(), "zoom is bounded");
    }

    #[test]
    fn drag_pans_only_when_zoomed_and_clamps_to_the_image() {
        let fitted = frame(1.0, (360.0, 180.0), (360.0, 260.0));
        assert!(drag(&fitted, (0.0, 0.0), (30.0, 0.0)).is_none());
        let zoomed = frame(2.0, (360.0, 180.0), (360.0, 260.0));
        assert_eq!(drag(&zoomed, (100.0, 100.0), (50.0, 20.0)), Some((50.0, 80.0)));
        assert_eq!(drag(&zoomed, (100.0, 100.0), (-1000.0, -1000.0)), Some((360.0, 180.0)));
        let letterboxed = frame(1.2, (100.0, 100.0), (360.0, 260.0));
        assert_eq!(drag(&letterboxed, (0.0, 0.0), (40.0, 30.0)), Some((36.0, 26.0)));
    }
}
