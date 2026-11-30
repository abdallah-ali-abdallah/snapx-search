//! Keyboard bindings and their presentation in the GTK launcher.
use super::{launcher_text, localization};
use gtk::gdk::{Key, ModifierType as Mods};
use gtk::glib::translate::ToGlibPtr;
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::{cell::RefCell, rc::Rc};

const ACCELERATOR_MODIFIERS: Mods = Mods::SHIFT_MASK
    .union(Mods::CONTROL_MASK)
    .union(Mods::ALT_MASK)
    .union(Mods::SUPER_MASK)
    .union(Mods::HYPER_MASK)
    .union(Mods::META_MASK);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Binding {
    key: Key,
    modifiers: Mods,
}

impl Binding {
    const fn new(key: Key, modifiers: Mods) -> Self {
        Self { key, modifiers }
    }

    pub(super) const fn plain(key: Key) -> Self {
        Self::new(key, Mods::empty())
    }

    pub(super) const fn ctrl(key: Key) -> Self {
        Self::new(key, Mods::CONTROL_MASK)
    }

    pub(super) const fn alt(key: Key) -> Self {
        Self::new(key, Mods::ALT_MASK)
    }

    const fn ctrl_shift(key: Key) -> Self {
        Self::new(key, Mods::CONTROL_MASK.union(Mods::SHIFT_MASK))
    }

    pub(super) fn matches(self, key: Key, modifiers: Mods) -> bool {
        let (key, modifiers) = match key {
            Key::KP_Enter => (Key::Return, modifiers),
            Key::ISO_Left_Tab => (Key::Tab, modifiers | Mods::SHIFT_MASK),
            _ => (key.to_lower(), modifiers),
        };
        key == self.key && (modifiers & ACCELERATOR_MODIFIERS) == self.modifiers
    }

    fn keys(self, accessible: bool) -> Vec<String> {
        let mut keys = Vec::with_capacity(3);
        if self.modifiers.contains(Mods::CONTROL_MASK) {
            keys.push(if accessible { "Control" } else { "Ctrl" }.to_owned());
        }
        if self.modifiers.contains(Mods::ALT_MASK) {
            keys.push("Alt".to_owned());
        }
        if self.modifiers.contains(Mods::SHIFT_MASK) {
            keys.push("Shift".to_owned());
        }
        keys.push(match self.key {
            Key::Return => "Enter".to_owned(),
            Key::Escape => if accessible { "Escape" } else { "Esc" }.to_owned(),
            Key::Up => if accessible { "ArrowUp" } else { "↑" }.to_owned(),
            Key::Down => if accessible { "ArrowDown" } else { "↓" }.to_owned(),
            Key::space => "Space".to_owned(),
            key => key
                .to_unicode()
                .filter(|ch| !ch.is_control())
                .map(|ch| ch.to_uppercase().collect())
                .unwrap_or_else(|| key.name().map(|name| name.to_string()).unwrap_or_default()),
        });
        keys
    }

    pub(super) fn text(self) -> String {
        self.keys(false).join("+")
    }
}

pub(super) const OPEN: Binding = Binding::plain(Key::Return);
pub(super) const DISMISS: Binding = Binding::plain(Key::Escape);
pub(super) const UP: Binding = Binding::plain(Key::Up);
pub(super) const DOWN: Binding = Binding::plain(Key::Down);
pub(super) const ACTIONS: Binding = Binding::ctrl(Key::k);
pub(super) const REVEAL: Binding = Binding::ctrl(Key::Return);
pub(super) const COPY: Binding = Binding::ctrl(Key::c);
pub(super) const BUFFER: Binding = Binding::ctrl(Key::b);
pub(super) const REVIEW_BUFFER: Binding = Binding::ctrl_shift(Key::b);
pub(super) const CLIP_PIN: Binding = Binding::ctrl(Key::p);
pub(super) const CLIP_DELETE: Binding = Binding::ctrl(Key::Delete);
pub(super) const CLIP_CLEAR: Binding = Binding::ctrl_shift(Key::Delete);
pub(super) const COMPLETE: Binding = Binding::plain(Key::Tab);
pub(super) const NEXT_CATEGORY: Binding = Binding::new(Key::Tab, Mods::SHIFT_MASK);
pub(super) const PREVIOUS_CATEGORY: Binding = Binding::ctrl(Key::Tab);
pub(super) const MORE_NOTES: Binding = Binding::ctrl(Key::n);
pub(super) const MORE_FILES: Binding = Binding::alt(Key::l);
pub(super) const IMAGE_PASTE: Binding = Binding::ctrl(Key::v);
pub(super) const IMAGE_PASTE_ALTERNATE: Binding = Binding::new(Key::Insert, Mods::SHIFT_MASK);
pub(super) const STOCK_DAY: Binding = Binding::ctrl(Key::_1);
pub(super) const STOCK_WEEK: Binding = Binding::ctrl(Key::_2);
pub(super) const STOCK_MONTH: Binding = Binding::ctrl(Key::_3);
pub(super) const HELP: Binding = Binding::plain(Key::F1);
pub(super) const SETTINGS: Binding = Binding::ctrl(Key::comma);
pub(super) const FILTERS: Binding = Binding::alt(Key::f);
pub(super) const CLEAR_IMAGE: Binding = Binding::alt(Key::i);
pub(super) const FILE_COPY: Binding = Binding::alt(Key::c);
pub(super) const PLAY: Binding = Binding::alt(Key::p);
pub(super) const COPY_NAME: Binding = Binding::plain(Key::n);
pub(super) const COPY_URI: Binding = Binding::plain(Key::u);
pub(super) const SAVE: Binding = Binding::ctrl(Key::s);
pub(super) const FOCUSED: Binding = Binding::plain(Key::space);
pub(super) const APPLY_FILTERS: Binding = Binding::ctrl(Key::Return);

pub(super) fn keycaps(binding: Binding) -> gtk::Box {
    let caps = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    caps.set_direction(gtk::TextDirection::Ltr);
    caps.set_valign(gtk::Align::Center);
    caps.add_css_class("shortcut-keys");
    for key in binding.keys(false) {
        let cap = gtk::Label::new(Some(&key));
        cap.add_css_class("shortcut-key");
        caps.append(&cap);
    }
    caps
}

pub(super) fn describe(
    widget: &impl IsA<gtk::Widget>,
    title: &str,
    binding: Binding,
    detail: Option<&str>,
) {
    set_accessible_label(widget, title);
    accessible_text(
        widget.as_ref(),
        gtk::ffi::GTK_ACCESSIBLE_PROPERTY_KEY_SHORTCUTS,
        &binding.keys(true).join("+"),
    );
    tooltip(widget, detail.unwrap_or(title), binding);
}

pub(super) fn set_accessible_label(widget: &impl IsA<gtk::Widget>, title: &str) {
    accessible_text(
        widget.as_ref(),
        gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
        title,
    );
}

fn accessible_text(
    widget: &gtk::Widget,
    mut property: gtk::ffi::GtkAccessibleProperty,
    text: &str,
) {
    // GTK 4.6 exports this function and every GtkWidget implements GtkAccessible.
    // gtk-rs gates the entire interface on GTK 4.10.
    unsafe extern "C" {
        fn gtk_accessible_update_property_value(
            accessible: *mut std::ffi::c_void,
            count: std::ffi::c_int,
            properties: *mut gtk::ffi::GtkAccessibleProperty,
            values: *const glib::gobject_ffi::GValue,
        );
    }
    let value = text.to_value();
    unsafe {
        let widget: *mut gtk::ffi::GtkWidget = widget.to_glib_none().0;
        gtk_accessible_update_property_value(
            widget.cast(),
            1,
            &mut property,
            value.to_glib_none().0,
        );
    }
}

pub(super) fn tooltip(widget: &impl IsA<gtk::Widget>, detail: &str, binding: Binding) {
    widget.set_tooltip_text(Some(&format!("{detail} ({})", binding.text())));
}

pub(super) fn content(
    title: Option<&str>,
    icon: Option<&str>,
    binding: Binding,
    wide: bool,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.add_css_class("shortcut-content");
    row.set_direction(if localization::rtl() {
        gtk::TextDirection::Rtl
    } else {
        gtk::TextDirection::Ltr
    });
    if let Some(icon) = icon {
        let image = gtk::Image::from_icon_name(icon);
        image.set_pixel_size(16);
        row.append(&image);
    }
    if let Some(title) = title {
        let label = gtk::Label::new(Some(title));
        label.add_css_class("shortcut-title");
        label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_hexpand(wide);
        row.append(&label);
    }
    row.append(&keycaps(binding));
    row
}

pub(super) fn decorate(
    button: &impl IsA<gtk::Button>,
    title: &str,
    icon: Option<&str>,
    binding: Binding,
    detail: Option<&str>,
    wide: bool,
) {
    let text = (icon.is_none() || wide).then_some(title);
    button.set_child(Some(&content(text, icon, binding, wide)));
    describe(button.as_ref(), title, binding, detail);
}

pub(super) fn focused_button(title: &str) -> gtk::Button {
    let button = gtk::Button::new();
    decorate_focused(&button, title);
    button
}

fn decorate_focused(button: &gtk::Button, title: &str) {
    button.set_child(Some(&content(Some(title), None, FOCUSED, false)));
    describe_focused(button, title);
}

pub(super) fn describe_focused(widget: &impl IsA<gtk::Widget>, title: &str) {
    describe(widget, title, FOCUSED, None);
    let instruction = launcher_text("Press Space when focused", "اضغط مفتاح المسافة عند التركيز");
    widget.set_tooltip_text(Some(&format!("{title} · {instruction}")));
    accessible_text(
        widget.as_ref(),
        gtk::ffi::GTK_ACCESSIBLE_PROPERTY_DESCRIPTION,
        instruction,
    );
}

pub(super) fn response_button(
    dialog: &impl IsA<gtk::Dialog>,
    title: &str,
    response: gtk::ResponseType,
) -> gtk::Widget {
    let widget = dialog.add_button(title, response);
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if matches!(
            response,
            gtk::ResponseType::Cancel | gtk::ResponseType::Close
        ) {
            decorate(button, title, None, DISMISS, None, false);
        } else {
            decorate_focused(button, title);
        }
    }
    widget
}

pub(super) fn set_label(button: &gtk::Button, text: &str) {
    if let Some(label) = title_label(button) {
        if label.text() != text {
            label.set_text(text);
            set_accessible_label(button, text);
        }
    } else {
        button.set_label(text);
    }
}

fn title_label(button: &gtk::Button) -> Option<gtk::Label> {
    if let Some(content) = button
        .child()
        .and_downcast::<gtk::Box>()
        .filter(|content| content.has_css_class("shortcut-content"))
    {
        let mut child = content.first_child();
        while let Some(widget) = child {
            if widget.has_css_class("shortcut-title") {
                return widget.downcast().ok();
            }
            child = widget.next_sibling();
        }
    }
    None
}

#[cfg(test)]
pub(super) fn button_text(button: &gtk::Button) -> Option<glib::GString> {
    title_label(button)
        .map(|label| label.text())
        .or_else(|| button.label())
}

/// Dispatch displayed bindings through the click handlers of the controls in this scope.
#[derive(Default)]
pub(super) struct Controls(RefCell<Vec<(Binding, glib::WeakRef<gtk::Button>)>>);

impl Controls {
    pub(super) fn add(&self, button: &impl IsA<gtk::Button>, binding: Binding) {
        let mut buttons = self.0.borrow_mut();
        buttons.retain(|(existing, button)| *existing != binding && button.upgrade().is_some());
        buttons.push((binding, button.as_ref().downgrade()));
    }

    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub(super) fn dispatch(&self, key: Key, modifiers: Mods) -> bool {
        self.dispatch_after(key, modifiers, || {})
    }

    pub(super) fn dispatch_after(&self, key: Key, modifiers: Mods, before: impl FnOnce()) -> bool {
        let button = self
            .0
            .borrow()
            .iter()
            .find(|(binding, _)| binding.matches(key, modifiers))
            .and_then(|(_, button)| button.upgrade());
        if let Some(button) = button.filter(|button| button.is_mapped() && button.is_sensitive()) {
            before();
            button.emit_clicked();
            return true;
        }
        false
    }

    pub(super) fn attach(widget: &impl IsA<gtk::Widget>) -> Rc<Self> {
        Self::attach_with(widget, |_, _| false)
    }

    pub(super) fn attach_with(
        widget: &impl IsA<gtk::Widget>,
        fallback: impl Fn(Key, Mods) -> bool + 'static,
    ) -> Rc<Self> {
        let controls = Rc::new(Self::default());
        let shortcuts = controls.clone();
        let keys = gtk::EventControllerKey::new();
        keys.set_name(Some("snapx-action-shortcuts"));
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |controller, key, code, modifiers| {
            let key = accelerator_key(controller, key, code);
            (shortcuts.dispatch(key, modifiers) || fallback(key, modifiers)).into()
        });
        widget.add_controller(keys);
        controls
    }

    pub(super) fn button(&self, binding: Binding, title: &str) -> gtk::Button {
        let button = gtk::Button::new();
        decorate(&button, title, None, binding, None, false);
        self.add(&button, binding);
        button
    }
}

pub(super) fn accelerator_key(controller: &gtk::EventControllerKey, key: Key, code: u32) -> Key {
    if !key
        .to_unicode()
        .is_some_and(|ch| !ch.is_ascii() && ch.is_alphanumeric())
    {
        return key;
    }
    // When an alternate keyboard group is active, use the matching Latin key if one is configured.
    controller
        .widget()
        .and_then(|widget| widget.display().map_keycode(code))
        .and_then(|keys| {
            keys.into_iter().map(|(_, key)| key).find(|key| {
                key.to_unicode()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric())
            })
        })
        .unwrap_or(key)
}

pub(super) fn action_flow() -> gtk::FlowBox {
    let actions = gtk::FlowBox::new();
    actions.set_selection_mode(gtk::SelectionMode::None);
    actions.set_min_children_per_line(1);
    actions.set_max_children_per_line(8);
    actions.set_row_spacing(4);
    actions.set_column_spacing(5);
    actions.set_hexpand(true);
    actions.add_css_class("shortcut-action-flow");
    actions
}
