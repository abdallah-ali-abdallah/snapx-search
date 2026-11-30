//! Frame-clock reveal with a stable allocation and a single snapshot of the glass panel.
use gtk::{glib, graphene, prelude::*, subclass::prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, OnceCell, RefCell};

const OPEN_MILLIS: f64 = 98.0;
const CLOSE_MILLIS: f64 = 84.0;
const REDUCED_MOTION: &str = "gtk-interface-reduced-motion";

#[derive(Clone, Copy, Default)]
struct Frame {
    travel: f64,
    opacity: f64,
    content: f64,
}

impl Frame {
    const OPEN: Self = Self {
        travel: 1.0,
        opacity: 1.0,
        content: 1.0,
    };
    const CLOSED: Self = Self {
        travel: 0.0,
        opacity: 0.0,
        content: 0.0,
    };

    fn interpolate(self, target: Self, t: f64, opening: bool) -> Self {
        let ease_out = |t: f64| 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
        let travel = if opening { ease_out(t) } else { t * t };
        let opacity = if opening {
            ease_out(t * 2.4)
        } else {
            t * (2.0 - t)
        };
        let t = if opening {
            ((t - 0.08) / 0.72).clamp(0.0, 1.0)
        } else {
            (t / 0.70).min(1.0)
        };
        let content = t * t * (3.0 - 2.0 * t);
        Self {
            travel: self.travel + (target.travel - self.travel) * travel,
            opacity: self.opacity + (target.opacity - self.opacity) * opacity,
            content: self.content + (target.content - self.content) * content,
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Motion {
        pub(super) panel: OnceCell<gtk::Box>,
        pub(super) content: OnceCell<gtk::Box>,
        pub(super) frame: Cell<Frame>,
        pub(super) closing: Cell<bool>,
        pub(super) reduced: Cell<bool>,
        pub(super) tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Motion {
        const NAME: &'static str = "SnapxPanelMotion";
        type Type = super::Motion;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Motion {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_layout_manager(Some(gtk::BinLayout::new()));
        }

        fn dispose(&self) {
            if let Some(tick) = self.tick.take() {
                tick.remove();
            }
            if let Some(panel) = self.obj().first_child() {
                panel.unparent();
            }
        }
    }

    impl WidgetImpl for Motion {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(panel) = self.panel.get() else {
                return;
            };
            let frame = self.frame.get();
            if frame.opacity <= 0.0 {
                return;
            }
            let widget = self.obj();
            let settled = frame.travel >= 1.0;
            if !self.closing.get() {
                super::super::motion_trace::snapshot(&*widget, settled);
            }
            if settled && frame.opacity >= 1.0 {
                widget.snapshot_child(panel, snapshot);
                return;
            }
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                0.0,
                ((frame.travel - 1.0) * 6.0) as f32,
            ));
            if frame.opacity < 1.0 {
                snapshot.push_opacity(frame.opacity);
            }
            widget.snapshot_child(panel, snapshot);
            if frame.opacity < 1.0 {
                snapshot.pop();
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct Motion(ObjectSubclass<imp::Motion>)
        @extends gtk::Widget,
        @implements gtk::Buildable, gtk::ConstraintTarget;
}

impl Motion {
    pub fn new(panel: &gtk::Box, content: &gtk::Box) -> Self {
        let motion: Self = glib::Object::new();
        motion
            .imp()
            .panel
            .set(panel.clone())
            .expect("one motion panel");
        motion
            .imp()
            .content
            .set(content.clone())
            .expect("one motion content group");
        content.set_opacity(0.0);
        panel.set_parent(&motion);
        motion.set_hexpand(true);
        motion.set_vexpand(true);
        let settings = motion.settings();
        motion.update_reduced_motion(&settings);
        let handlers: Vec<_> = ["gtk-enable-animations", REDUCED_MOTION]
            .into_iter()
            .filter(|property| settings.find_property(property).is_some())
            .map(|property| {
                let weak = motion.downgrade();
                settings.connect_notify_local(Some(property), move |settings, _| {
                    if let Some(motion) = weak.upgrade() {
                        motion.update_reduced_motion(settings);
                    }
                })
            })
            .collect();
        let handlers = RefCell::new(handlers);
        motion.connect_destroy(move |_| {
            for handler in handlers.take() {
                settings.disconnect(handler);
            }
        });
        motion
    }

    pub fn is_closing(&self) -> bool {
        self.imp().closing.get()
    }

    pub fn open(&self) {
        self.animate(true, None);
    }

    pub fn close(&self, window: &gtk::ApplicationWindow) {
        self.animate(false, Some(window.downgrade()));
    }

    fn update_reduced_motion(&self, settings: &gtk::Settings) {
        let reduced = !settings.is_gtk_enable_animations()
            || (settings.find_property(REDUCED_MOTION).is_some()
                && glib::EnumValue::from_value(&settings.property_value(REDUCED_MOTION))
                    .is_some_and(|(_, value)| value.nick() == "reduce"));
        self.imp().reduced.set(reduced);
        if reduced {
            self.add_css_class("motion-reduced");
        } else {
            self.remove_css_class("motion-reduced");
        }
    }

    fn set_frame(&self, frame: Frame) {
        let imp = self.imp();
        let previous = imp.frame.replace(frame);
        if previous.content != frame.content {
            if let Some(content) = imp.content.get() {
                content.set_opacity(frame.content);
            }
        }
        self.queue_draw();
    }

    fn animate(&self, opening: bool, window: Option<glib::WeakRef<gtk::ApplicationWindow>>) {
        let imp = self.imp();
        let closing = !opening;
        if self.is_closing() == closing && imp.tick.borrow().is_some() && !imp.reduced.get() {
            return;
        }
        if let Some(tick) = imp.tick.take() {
            tick.remove();
        }
        imp.closing.set(closing);
        self.set_sensitive(opening);
        let target = if opening { Frame::OPEN } else { Frame::CLOSED };
        let mut start = imp.frame.get();
        let finish = move || {
            if let Some(window) = window.as_ref().and_then(glib::WeakRef::upgrade) {
                window.set_visible(false);
            }
        };
        if imp.reduced.get()
            || (!opening && !self.is_mapped())
            || start.travel == target.travel && start.opacity == target.opacity
        {
            self.set_frame(target);
            finish();
            return;
        }
        if opening && start.opacity == 0.0 {
            start.opacity = 0.88;
            self.set_frame(start);
        }
        let distance = (target.travel - start.travel).abs();
        let duration =
            (if opening { OPEN_MILLIS } else { CLOSE_MILLIS }) * distance.clamp(0.35, 1.0);
        let started = Cell::new(None);
        let tick = self.add_tick_callback(move |motion, clock| {
            let now = clock.frame_time();
            let first = started.get().unwrap_or_else(|| {
                started.set(Some(now));
                now
            });
            let t = ((now - first) as f64 / (duration * 1000.0)).clamp(0.0, 1.0);
            if t >= 1.0 || motion.imp().reduced.get() {
                motion.imp().tick.take();
                motion.set_frame(target);
                finish();
                return glib::ControlFlow::Break;
            }
            motion.set_frame(start.interpolate(target, t, opening));
            glib::ControlFlow::Continue
        });
        imp.tick.replace(Some(tick));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_and_reversal_are_continuous_and_without_overshoot() {
        let start = Frame {
            opacity: 0.88,
            ..Frame::CLOSED
        };
        let intermediate = start.interpolate(Frame::OPEN, 0.4, true);
        for (start, end, opening) in [
            (start, Frame::OPEN, true),
            (intermediate, Frame::CLOSED, false),
        ] {
            let mut previous = start;
            for step in 0..=100 {
                let next = start.interpolate(end, f64::from(step) / 100.0, opening);
                for (before, value, target) in [
                    (previous.travel, next.travel, end.travel),
                    (previous.opacity, next.opacity, end.opacity),
                    (previous.content, next.content, end.content),
                ] {
                    assert!(value >= before.min(target) && value <= before.max(target));
                }
                previous = next;
            }
            assert_eq!(previous.travel, end.travel);
            assert_eq!(previous.opacity, end.opacity);
            assert_eq!(previous.content, end.content);
        }
    }
}
