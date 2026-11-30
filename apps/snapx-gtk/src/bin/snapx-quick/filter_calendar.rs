//! Lazy calendar controls edit the draft; applying remains an explicit action.
use super::*;
use chrono::Datelike;

pub(super) fn button(entry: &gtk::Entry, timezone: &gtk::Entry, title: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.set_widget_name(&format!("{}-calendar", entry.widget_name()));
    button.set_child(Some(&shortcuts::content(
        None, Some("x-office-calendar-symbolic"), shortcuts::FOCUSED, false,
    )));
    shortcuts::describe_focused(&button, title);
    button.add_css_class("filter-calendar-button");
    let entry = entry.downgrade();
    let timezone = timezone.downgrade();
    button.set_create_popup_func(move |button| {
        if button.popover().is_some() {
            return;
        }
        let (Some(entry), Some(timezone)) = (entry.upgrade(), timezone.upgrade()) else {
            return;
        };
        let popover = gtk::Popover::new();
        popover.add_css_class("file-date-picker");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_margin_start(8);
        content.set_margin_end(8);
        let calendar = gtk::Calendar::new();
        content.append(&calendar);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let keys = shortcuts::Controls::attach(&popover);
        let clear = keys.button(shortcuts::Binding::alt(gtk::gdk::Key::c), "Clear date");
        let choose = keys.button(shortcuts::Binding::alt(gtk::gdk::Key::u), "Use date");
        choose.add_css_class("suggested-action");
        actions.append(&clear);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        actions.append(&spacer);
        actions.append(&choose);
        content.append(&actions);
        popover.set_child(Some(&content));
        let select: Rc<dyn Fn()> = {
            let entry = entry.downgrade();
            let timezone = timezone.downgrade();
            let calendar = calendar.downgrade();
            Rc::new(move || {
                let (Some(entry), Some(timezone), Some(calendar)) =
                    (entry.upgrade(), timezone.upgrade(), calendar.upgrade())
                else {
                    return;
                };
                let day =
                    filter_dates::calendar_day(&entry.text(), &timezone.text(), chrono::Utc::now());
                // GTK/GLib calendars represent years 1..9999; retain other draft text untouched.
                if !(1..=9999).contains(&day.year()) {
                    return;
                }
                if let Ok(date) = glib::DateTime::from_utc(
                    day.year(),
                    day.month() as i32,
                    day.day() as i32,
                    12,
                    0,
                    0.,
                ) {
                    calendar.select_day(&date);
                }
            })
        };
        select();
        // Keep an existing picker current even if its close animation is reopened quickly.
        {
            let select = select.clone();
            entry.connect_changed(move |_| select());
        }
        {
            let select = select.clone();
            timezone.connect_changed(move |_| select());
        }
        popover.connect_visible_notify(move |popup| {
            if popup.is_visible() {
                select();
            }
        });
        {
            let entry = entry.downgrade();
            let popup = popover.downgrade();
            choose.connect_clicked(move |_| {
                if let Some(entry) = entry.upgrade() {
                    let day = calendar.date();
                    entry.set_text(&format!(
                        "{:04}-{:02}-{:02}",
                        day.year(),
                        day.month(),
                        day.day_of_month()
                    ));
                    entry.set_position(0);
                }
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
            });
        }
        {
            let entry = entry.downgrade();
            let popup = popover.downgrade();
            clear.connect_clicked(move |_| {
                if let Some(entry) = entry.upgrade() {
                    entry.set_text("");
                }
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
            });
        }
        button.set_popover(Some(&popover));
    });
    button
}
