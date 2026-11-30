//! The setup stages share one frame, including the final installation result.
use super::{setting_label, tr, REVIEW};
use gtk4::{self as gtk, glib, prelude::*};

pub(super) struct Shell {
    pub content: gtk::Box,
    stages: Vec<(gtk::Button, gtk::Label)>,
    compact_step: gtk::Label,
    titles: [&'static str; REVIEW + 1],
}

impl Shell {
    pub fn new(window: &gtk::Window) -> Self {
        #[cfg(target_os = "macos")]
        crate::macos_backdrop::install(window, window, 12.0);
        let titles = [
            tr("Welcome", "الترحيب"),
            crate::localization::tr("appearance"),
            tr("Folders", "المجلدات"),
            tr("Models", "النماذج"),
            tr("Extras", "الإضافات"),
            tr("Review", "المراجعة"),
        ];
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.add_css_class("snapx-setup-content");
        window.set_child(Some(&outer));

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        header.add_css_class("setup-header");
        let logo = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/data/snapx-logo.png")
        )))
        .expect("bundled Snapx logo");
        let icon = gtk::Image::from_paintable(Some(&logo));
        icon.set_pixel_size(32);
        header.append(&icon);
        let brand = setting_label("Snapx");
        brand.add_css_class("setup-brand");
        brand.set_hexpand(true);
        header.append(&brand);
        let compact_step = gtk::Label::new(None);
        compact_step.set_widget_name("setup-compact-step");
        compact_step.add_css_class("setup-muted");
        compact_step.set_visible(false);
        header.append(&compact_step);
        outer.append(&header);

        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        columns.set_vexpand(true);
        outer.append(&columns);
        let rail = gtk::Box::new(gtk::Orientation::Vertical, 5);
        rail.set_widget_name("setup-stages");
        rail.add_css_class("setup-rail");
        columns.append(&rail);
        let mut stages = Vec::new();
        for (index, title) in titles.iter().enumerate() {
            let button = gtk::Button::new();
            button.add_css_class("setup-stage");
            button.set_widget_name(&format!("setup-stage-{}", super::PAGES[index]));
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 11);
            let number = gtk::Label::new(None);
            number.add_css_class("setup-stage-number");
            row.append(&number);
            row.append(&setting_label(title));
            button.set_child(Some(&row));
            crate::shortcuts::set_accessible_label(&button, title);
            rail.append(&button);
            stages.push((button, number));
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_hexpand(true);
        columns.append(&content);

        let compact = compact_step.clone();
        window.connect_realize(move |window| {
            if let Some(surface) = window.surface() {
                let rail = rail.downgrade();
                let compact = compact.downgrade();
                surface.connect_layout(move |_, width, _| {
                    if let (Some(rail), Some(compact)) = (rail.upgrade(), compact.upgrade()) {
                        let narrow = width < 760;
                        rail.set_visible(!narrow);
                        compact.set_visible(narrow);
                    }
                });
            }
        });
        Self {
            content,
            stages,
            compact_step,
            titles,
        }
    }

    pub fn show_stage(&self, page: usize, locked: bool) {
        let current = page.min(REVIEW);
        self.compact_step.set_text(&format!(
            "{} / {}  ·  {}",
            current + 1,
            self.stages.len(),
            self.titles[current]
        ));
        for (index, (button, number)) in self.stages.iter().enumerate() {
            number.set_text(&if index < current {
                "✓".into()
            } else {
                (index + 1).to_string()
            });
            for (class, enabled) in [("current", current == index), ("complete", index < current)] {
                if enabled {
                    button.add_css_class(class);
                } else {
                    button.remove_css_class(class);
                }
            }
            button.set_sensitive(index < current && !locked);
        }
    }

    pub fn connect_stage(&self, visit: impl Fn(usize) + Clone + 'static) {
        for (index, (button, _)) in self.stages.iter().enumerate() {
            let visit = visit.clone();
            button.connect_clicked(move |_| visit(index));
        }
    }
}
