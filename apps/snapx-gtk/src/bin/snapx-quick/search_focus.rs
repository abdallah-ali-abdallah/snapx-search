//! Route search-result shortcuts only while the search field has keyboard focus.
use gtk4 as gtk;
use gtk::prelude::*;

pub fn is_search_focus(focus: Option<&gtk::Widget>, entry: &gtk::Entry) -> bool {
    focus.is_some_and(|widget| widget == entry.upcast_ref::<gtk::Widget>() || widget.is_ancestor(entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn only_search_field_and_its_internal_widget_route_result_keys() {
        gtk::init().expect("GTK display");
        let entry = gtk::Entry::new();
        let button = gtk::Button::with_label("Settings");
        assert!(is_search_focus(Some(entry.upcast_ref()), &entry));
        let child = entry.first_child().expect("entry text widget");
        assert!(is_search_focus(Some(&child), &entry));
        assert!(!is_search_focus(Some(button.upcast_ref()), &entry));
        assert!(!is_search_focus(None, &entry));
    }
}
