use super::{body, tr};
use gtk::{glib, prelude::*};
use gtk4 as gtk;

// Fictional, generated scenery for the sample search in the setup wizard.
const CABIN_PHOTO: &[u8] = include_bytes!("../../../../../../app/data/setup/demo-lake.jpg");

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .build()
}

pub(super) fn page() -> gtk::ScrolledWindow {
    let welcome = super::page(
        tr("find it in a snap", "اعثر عليه في لمح البصر"),
        tr(
            "Search your files using words you remember.",
            "ابحث في ملفاتك بكلمات من اللي فاكره عنها.",
        ),
        0,
    );
    let content = body(&welcome);
    let example = gtk::Box::new(gtk::Orientation::Vertical, 12);
    example.add_css_class("setup-example");

    let caption = label(tr("Example search", "مثال على البحث"));
    caption.add_css_class("setup-example-caption");
    example.append(&caption);

    let query = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    query.add_css_class("setup-example-query");
    query.append(&gtk::Image::from_icon_name("system-search-symbolic"));
    query.append(&label(tr("a cabin beside a lake", "كوخ جنب بحيرة")));
    example.append(&query);

    if let Ok(texture) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_static(CABIN_PHOTO)) {
        let picture = gtk::Picture::for_paintable(&texture);
        picture.set_widget_name("setup-example-photo");
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_alternative_text(Some(tr(
            "A wooden cabin and pine trees reflected in a mountain lake.",
            "كوخ خشب وشجر صنوبر منعكسين على ميّه بحيرة وسط الجبال.",
        )));
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.add_css_class("setup-example-photo");
        frame.append(&picture);
        example.append(&frame);
    }

    let result = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let image_icon = gtk::Image::from_icon_name("image-x-generic-symbolic");
    image_icon.set_pixel_size(24);
    result.append(&image_icon);
    let details = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let filename = label(tr("Lakeside cabin.jpg", "كوخ البحيرة.jpg"));
    filename.add_css_class("setup-example-filename");
    details.append(&filename);
    let location = label(tr("Pictures / Summer trip", "الصور / رحلة الصيف"));
    location.add_css_class("setup-muted");
    details.append(&location);
    result.append(&details);
    example.append(&result);
    content.append(&example);

    let privacy = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    privacy.add_css_class("setup-privacy");
    privacy.append(&gtk::Image::from_icon_name("folder-symbolic"));
    privacy.append(&label(tr(
        "You choose which folders Snapx can search.",
        "إنت اللي بتختار المجلدات اللي Snapx يقدر يبحث فيها.",
    )));
    content.append(&privacy);
    welcome
}
