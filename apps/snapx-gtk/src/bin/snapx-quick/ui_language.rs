//! Live language bindings for launcher chrome. Query data and user values are
//! kept outside the bindings; Settings rebuilds from its saved configuration.
use super::*;

enum Property { Label { markup: bool }, Tooltip { suffix: String }, Placeholder }
struct Binding { widget: glib::WeakRef<gtk::Widget>, source: String, property: Property }

#[derive(Default)]
pub(super) struct Bindings {
    text: Vec<Binding>,
    widgets: Vec<glib::WeakRef<gtk::Widget>>,
}

impl Bindings {
    pub(super) fn capture(ui: &Ui) -> Self {
        let mut bindings = Self::default();
        let excluded: [&gtk::Widget; 5] = [ui.list.upcast_ref(), ui.preview.upcast_ref(),
            ui.image_query_label.upcast_ref(), ui.active_file_filters.widget().upcast_ref(),
            ui.document_extension_list.upcast_ref()];
        fn visit(widget: &gtk::Widget, excluded: &[&gtk::Widget], bindings: &mut Bindings) {
            if excluded.contains(&widget) { return; }
            bindings.widgets.push(widget.downgrade());
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                if let Some(source) = localization::source_key(&label.label(), localization::current()) {
                    bindings.text.push(Binding { widget: widget.downgrade(), source: source.into(),
                        property: Property::Label { markup: label.uses_markup() } });
                }
            }
            let placeholder = widget.downcast_ref::<gtk::Entry>().and_then(|entry| entry.placeholder_text())
                .or_else(|| widget.downcast_ref::<gtk::SearchEntry>().and_then(|entry| entry.placeholder_text()));
            if let Some(placeholder) = placeholder {
                if let Some(source) = localization::source_key(&placeholder, localization::current()) {
                    bindings.text.push(Binding { widget: widget.downgrade(), source: source.into(), property: Property::Placeholder });
                }
            }
            if let Some(tooltip) = widget.tooltip_text() {
                let source = localization::source_key(&tooltip, localization::current()).map(|key| (key, ""));
                let source = source.or_else(|| {
                    let (title, suffix) = tooltip.rsplit_once(" (")?;
                    if !suffix.ends_with(')') { return None; }
                    let source = localization::source_key(title, localization::current())?;
                    Some((source, &tooltip[title.len()..]))
                });
                if let Some((source, suffix)) = source {
                    bindings.text.push(Binding { widget: widget.downgrade(), source: source.into(),
                        property: Property::Tooltip { suffix: suffix.into() } });
                }
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                visit(&widget, excluded, bindings);
            }
        }
        visit(ui.window.upcast_ref(), &excluded, &mut bindings);
        bindings
    }

    pub(super) fn apply(&self) {
        for binding in &self.text {
            let Some(widget) = binding.widget.upgrade() else { continue };
            let text = localization::text(&binding.source);
            match &binding.property {
                Property::Label { markup } => {
                    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                        if *markup { label.set_markup(text); } else { label.set_text(text); }
                    }
                }
                Property::Placeholder => {
                    if let Some(entry) = widget.downcast_ref::<gtk::Entry>() { entry.set_placeholder_text(Some(text)); }
                    if let Some(entry) = widget.downcast_ref::<gtk::SearchEntry>() { entry.set_placeholder_text(Some(text)); }
                }
                Property::Tooltip { suffix } => {
                    widget.set_tooltip_text(Some(&format!("{text}{suffix}")));
                    if widget.is::<gtk::Button>() || widget.is::<gtk::MenuButton>() {
                        shortcuts::set_accessible_label(&widget, text);
                    }
                }
            }
        }
        let direction = if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr };
        for widget in self.widgets.iter().filter_map(glib::WeakRef::upgrade) {
            if widget.has_css_class("shortcut-content") { widget.set_direction(direction); }
            if widget.has_css_class("shortcut-title") {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
                }
            }
        }
    }
}

pub(super) fn apply(ui: &Rc<Ui>) {
    #[cfg(target_os = "macos")]
    localization::select_gtk_language();
    ui.language_bindings.borrow().apply();
    let direction = if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr };
    if let Some(panel) = ui.window.child() { panel.set_direction(direction); }
    // Match the constructor's order for each direction, including when
    // returning from RTL to LTR. Input contents are never recreated.
    if let Some(search_box) = ui.entry.parent().and_then(|w| w.downcast::<gtk::Box>().ok()) {
        if let Some(icon) = std::iter::successors(search_box.first_child(), |w| w.next_sibling()).find(|w| w.is::<gtk::Image>()) {
            let entry = ui.entry.upcast_ref::<gtk::Widget>();
            let spinner = ui.spinner.upcast_ref::<gtk::Widget>();
            let status = ui.status.upcast_ref::<gtk::Widget>();
            let order = if localization::rtl() { [status, spinner, entry, &icon] } else { [&icon, entry, spinner, status] };
            reorder(&search_box, &order);
        }
        if let Some(row) = search_box.parent().and_then(|w| w.downcast::<gtk::Box>().ok()) {
            let children: Vec<_> = std::iter::successors(row.first_child(), |w| w.next_sibling()).collect();
            let help = children.iter().find(|w| w.widget_name() == "help-button");
            let photo = children.iter().find(|w| w.widget_name() == "choose-query-image");
            let settings = children.iter().find(|w| w.has_css_class("search-settings-btn") && Some(*w) != help && Some(*w) != photo);
            if let (Some(help), Some(photo), Some(settings)) = (help, photo, settings) {
                let search = search_box.upcast_ref::<gtk::Widget>();
                let filters = ui.document_menu.upcast_ref::<gtk::Widget>();
                let order = if localization::rtl() { [help, settings, filters, search, photo] } else { [search, filters, photo, settings, help] };
                reorder(&row, &order);
            }
        }
    }
    ui.entry.set_placeholder_text(Some(localization::tr("search")));
    ui.entry.set_tooltip_text(Some(localization::tr("search")));
    gtk::prelude::EditableExt::set_alignment(&ui.entry, if localization::rtl() { 1.0 } else { 0.0 });
    let chips = ui.chips.borrow();
    for (filter, chip) in chips.iter() {
        shortcuts::set_accessible_label(chip, filter.label());
        chip.set_tooltip_text(Some(filter.label()));
        if let Some(contents) = chip.child() {
            for label in std::iter::successors(contents.first_child(), |w| w.next_sibling()).filter_map(|w| w.downcast::<gtk::Label>().ok()) {
                label.set_text(filter.label());
            }
        }
    }
    let mut ordered: Vec<_> = chips.iter().map(|(_, chip)| chip.upcast_ref::<gtk::Widget>()).collect();
    if localization::rtl() { ordered.reverse(); }
    reorder(&ui.chips_row, &ordered);
    drop(chips);
    if let (Some(results), Some(preview)) = (ui.result_column.parent().and_then(|p| p.downcast::<gtk::Box>().ok()), ui.preview_actions.parent()) {
        let mut child = results.first_child();
        let mut divider = None;
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget != preview && widget != ui.result_column { divider = Some(widget); break; }
        }
        if let Some(divider) = divider {
            let left: &gtk::Widget = ui.result_column.upcast_ref();
            let ordered = if localization::rtl() { [&preview, left, &divider] } else { [left, &divider, &preview] };
            let mut previous = None::<&gtk::Widget>;
            for widget in ordered { results.reorder_child_after(widget, previous); previous = Some(widget); }
        }
    }
    settings_ui::localize_toolkit_controls(ui.window.upcast_ref());
    filter_controls::sync(ui);
    // Recreate only rendered rows, keeping query inputs, selection, pending
    // requests and the worker supervisor unchanged.
    while let Some(child) = ui.list.first_child() { ui.list.remove(&child); }
    *ui.row_cache.borrow_mut() = Default::default();
    render(ui);
    ui.preview_key.borrow_mut().clear();
    show_preview(ui);
}

fn reorder(container: &gtk::Box, widgets: &[&gtk::Widget]) {
    let mut previous = None::<&gtk::Widget>;
    for widget in widgets { container.reorder_child_after(*widget, previous); previous = Some(widget); }
}
