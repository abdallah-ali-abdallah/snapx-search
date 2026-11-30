//! Folder rows and the advanced text editors share the same draft buffers.
use super::{body, note_label, page, setting_label, tr, FileGroup, ScopeDraft, FILES, FILE_GROUPS};
use gtk::{prelude::*, Orientation};
use gtk4 as gtk;
use snapx::{launcher_runtime::setup_scope, paths};
use std::{cell::Cell, rc::Rc};

pub(super) struct Folders {
    pub page: gtk::ScrolledWindow,
    pub advanced: gtk::Expander,
    pub roots: gtk::TextView,
    pub excluded_folders: gtk::TextView,
    pub excluded_types: gtk::TextView,
    pub code_roots: gtk::TextView,
    pub code_excluded: gtk::TextView,
    pub automatic: gtk::CheckButton,
    pub code_enabled: gtk::CheckButton,
}

fn section_title(title: &str) -> gtk::Label {
    let label = setting_label(title);
    label.add_css_class("setup-subheading");
    label
}

fn add_picker(window: &gtk::Window, view: &gtk::TextView) -> gtk::Button {
    let button = gtk::Button::with_label(tr("Add folders…", "إضافة مجلدات…"));
    let window = window.downgrade();
    let view = view.downgrade();
    button.connect_clicked(move |_| {
        if let (Some(window), Some(view)) = (window.upgrade(), view.upgrade()) {
            crate::folder_picker::show(&window, &view);
        }
    });
    button
}

fn add_error_label(parent: &gtk::Box, view: &gtk::TextView) {
    let label = note_label("");
    label.set_widget_name(&format!("{}-error", view.widget_name()));
    label.add_css_class("error");
    label.set_focusable(true);
    label.set_visible(false);
    parent.append(&label);
    let label = label.downgrade();
    view.buffer().connect_changed(move |_| {
        if let Some(label) = label.upgrade() {
            label.set_visible(false);
        }
    });
}

pub(super) fn editor(
    parent: &gtk::Box,
    title: &str,
    name: &str,
    initial: &str,
    picker: Option<&gtk::Window>,
) -> gtk::TextView {
    let heading = gtk::Box::new(Orientation::Horizontal, 8);
    let label = setting_label(title);
    label.set_hexpand(true);
    heading.append(&label);
    let view = gtk::TextView::new();
    view.set_widget_name(name);
    view.set_monospace(true);
    view.set_left_margin(8);
    view.set_right_margin(8);
    view.set_top_margin(5);
    view.set_bottom_margin(5);
    view.buffer().set_text(initial);
    crate::shortcuts::set_accessible_label(&view, title);
    if let Some(window) = picker {
        heading.append(&add_picker(window, &view));
    }
    let scroll = gtk::ScrolledWindow::builder()
        .min_content_height(58)
        .has_frame(true)
        .child(&view)
        .build();
    parent.append(&heading);
    parent.append(&scroll);
    if name != "setup-roots" {
        add_error_label(parent, &view);
    }
    view
}

fn buffer_text(buffer: &gtk::TextBuffer) -> gtk::glib::GString {
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false)
}

fn show_selected(rows: &gtk::Box, buffer: &gtk::TextBuffer, has_notes: bool) {
    while let Some(child) = rows.first_child() {
        rows.remove(&child);
    }
    let contents = buffer_text(buffer);
    for (index, value) in contents
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
    {
        let value = value.trim();
        let path = paths::expand(value);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(value);
        let row = gtk::Box::new(Orientation::Horizontal, 12);
        let icon = gtk::Image::from_icon_name("folder-symbolic");
        icon.add_css_class("setup-accent-icon");
        icon.set_pixel_size(24);
        row.append(&icon);
        let labels = gtk::Box::new(Orientation::Vertical, 1);
        labels.set_hexpand(true);
        let primary = setting_label(name);
        primary.add_css_class("heading");
        primary.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let secondary = setting_label(&paths::tilde(&path));
        secondary.add_css_class("setup-muted");
        secondary.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        labels.set_tooltip_text(Some(value));
        labels.append(&primary);
        labels.append(&secondary);
        row.append(&labels);
        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.set_widget_name("setup-remove-folder");
        remove.add_css_class("flat");
        remove.set_valign(gtk::Align::Center);
        let description = format!("{} {}", tr("Remove folder", "إزالة المجلد"), value);
        crate::shortcuts::set_accessible_label(&remove, &description);
        remove.set_tooltip_text(Some(&description));
        let buffer = buffer.downgrade();
        remove.connect_clicked(move |_| {
            if let Some(buffer) = buffer.upgrade() {
                let current = buffer_text(&buffer);
                let remaining: Vec<_> = current
                    .lines()
                    .enumerate()
                    .filter_map(|(i, line)| (i != index).then_some(line))
                    .collect();
                buffer.set_text(&remaining.join("\n"));
            }
        });
        row.append(&remove);
        if rows.first_child().is_some() {
            rows.append(&gtk::Separator::new(Orientation::Horizontal));
        }
        rows.append(&row);
    }
    if rows.first_child().is_none() {
        let empty = note_label(if has_notes {
            tr(
                "Your existing note sources are included. Add folders to search more files.",
                "مصادر الملاحظات الحالية مشمولة. أضف مجلدات للبحث في ملفات أخرى.",
            )
        } else {
            tr(
                "Add a folder to start choosing what Snapx can search.",
                "أضف مجلدًا لتحديد الملفات التي يمكن لـ Snapx البحث فيها.",
            )
        });
        empty.add_css_class("setup-muted");
        rows.append(&empty);
    }
}

fn exclusions(buffer: &gtk::TextBuffer) -> Vec<String> {
    buffer_text(buffer)
        .lines()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.trim_start_matches('.').to_ascii_lowercase())
        .collect()
}

fn file_group(group: FileGroup, buffer: &gtk::TextBuffer) -> gtk::CheckButton {
    let (label, id) = match group {
        FileGroup::Documents => (tr("Documents", "المستندات"), "setup-documents"),
        FileGroup::Pictures => (tr("Images", "الصور"), "setup-pictures"),
        FileGroup::AudioVideo => (tr("Audio & video", "الصوت والفيديو"), "setup-audio-video"),
    };
    let check = gtk::CheckButton::with_label(label);
    check.set_widget_name(id);
    let extensions = group.extensions();
    let syncing = Rc::new(Cell::new(false));
    let refresh = {
        let check = check.downgrade();
        let syncing = syncing.clone();
        move |buffer: &gtk::TextBuffer| {
            if let Some(check) = check.upgrade() {
                let excluded = exclusions(buffer);
                let disabled = extensions
                    .iter()
                    .filter(|ext| excluded.iter().any(|e| e == **ext))
                    .count();
                syncing.set(true);
                check.set_active(disabled < extensions.len());
                check.set_inconsistent(disabled > 0 && disabled < extensions.len());
                syncing.set(false);
            }
        }
    };
    refresh(buffer);
    buffer.connect_changed(refresh);
    let buffer = buffer.downgrade();
    check.connect_toggled(move |check| {
        if !syncing.get() {
            if let Some(buffer) = buffer.upgrade() {
                let next = setup_scope::apply_group(&exclusions(&buffer), group, check.is_active());
                buffer.set_text(&next.join("\n"));
            }
        }
    });
    check
}

fn quick_folder(name: &str, view: &gtk::TextView) -> Option<gtk::Button> {
    let path = paths::home().join(name);
    if !path.is_dir() {
        return None;
    }
    let button = gtk::Button::with_label(&format!("+ {name}"));
    button.set_tooltip_text(Some(&path.to_string_lossy()));
    let view = view.downgrade();
    button.connect_clicked(move |_| {
        let Some(view) = view.upgrade() else { return };
        let buffer = view.buffer();
        let current = buffer_text(&buffer);
        if !current
            .lines()
            .any(|line| paths::standardize(&paths::expand(line.trim())) == path)
        {
            let mut next = current.trim_end().to_owned();
            if !next.is_empty() {
                next.push('\n');
            }
            next.push_str(&path.to_string_lossy());
            buffer.set_text(&next);
        }
    });
    Some(button)
}

pub(super) fn draft(controls: &super::Controls, has_notes: bool) -> ScopeDraft {
    ScopeDraft {
        roots: super::text(&controls.roots),
        excluded_folders: super::text(&controls.excluded_folders),
        excluded_types: super::text(&controls.excluded_types)
            .lines()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect(),
        code_roots: super::text(&controls.code_roots),
        code_excluded: super::text(&controls.code_excluded),
        code_enabled: controls.code_enabled.is_active(),
        automatic: controls.automatic.is_active(),
        has_notes,
    }
}

pub(super) fn check_readable(
    scope: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<(), String> {
    for value in scope
        .get(key)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        let path = paths::expand(value);
        let metadata = std::fs::metadata(&path).map_err(|error| {
            format!(
                "{} {} ({error})",
                tr("Folder unavailable:", "المجلد غير متاح:"),
                path.display()
            )
        })?;
        if !metadata.is_dir() {
            return Err(format!(
                "{} {}",
                tr(
                    "Choose a folder instead of this file:",
                    "اختر مجلدًا بدلًا من هذا الملف:"
                ),
                path.display()
            ));
        }
        std::fs::read_dir(&path).map_err(|error| {
            format!(
                "{} {} ({error})",
                tr("Cannot read folder:", "تعذرت قراءة المجلد:"),
                path.display()
            )
        })?;
    }
    Ok(())
}

pub(super) fn validate(wizard: &super::Wizard) -> bool {
    let c = &wizard.controls;
    let scope = draft(c, wizard.draft.borrow().scope.has_notes);
    let code = c.code_enabled.is_active();
    let fields = [
        &c.roots,
        &c.excluded_folders,
        &c.excluded_types,
        &c.code_roots,
        &c.code_excluded,
    ];
    // GTK unparents a collapsed expander's child. Keep the expander, and
    // search its retained content directly when clearing a previous error.
    let find_error = |index: usize| {
        let name = format!("{}-error", fields[index].widget_name());
        if index == 0 {
            super::find_named_label(wizard.window.upcast_ref(), &name)
        } else {
            c.folder_advanced
                .child()
                .and_then(|content| super::find_named_label(&content, &name))
        }
    };
    for index in 0..fields.len() {
        if let Some(label) = find_error(index) {
            label.set_visible(false);
        }
    }

    let invalid = |field: usize, message: &str| {
        let view = fields[field];
        if field != 0 {
            c.folder_advanced.set_expanded(true);
        }
        if let Some(label) = find_error(field) {
            label.set_text(message);
            label.set_visible(true);
            if field == 0 {
                label.grab_focus();
            } else {
                view.grab_focus();
            }
        } else {
            wizard.status.set_text(message);
        }
        false
    };
    if code && scope.effective_code_roots().trim().is_empty() {
        return invalid(
            3,
            tr(
                "Choose a code folder or turn off code indexing.",
                "اختر مجلد أكواد أو أوقف فهرسة الأكواد.",
            ),
        );
    }
    if !code && !scope.has_notes && scope.roots.trim().is_empty() {
        return invalid(
            0,
            tr(
                "Choose at least one folder to continue.",
                "اختر مجلدًا واحدًا على الأقل للمتابعة.",
            ),
        );
    }
    let settings = match scope.changes() {
        Ok(settings) => settings,
        Err(error) => {
            // The shared parser reports the invalid path/extension. Isolate its field
            // only on error so the wizard can expand the editor and focus the correction.
            for (index, view) in fields.iter().enumerate() {
                if index == 3 && !code {
                    continue;
                }
                let value = super::text(view);
                let mut single = [""; 5];
                single[index] = &value;
                if super::folder_settings::parse(single).is_err() {
                    return invalid(index, &error);
                }
            }
            return invalid(0, &error);
        }
    };
    for (key, field) in [("roots", 0), ("code_roots", 3)] {
        if let Err(error) = check_readable(&settings, key) {
            return invalid(field, &error);
        }
    }
    true
}

pub(super) fn build(window: &gtk::Window, scope: &ScopeDraft) -> Folders {
    let page = page(
        tr("Where should Snapx search?", "أين تريد أن يبحث Snapx؟"),
        tr(
            "Add the folders you want to include.",
            "أضف المجلدات التي تريد تضمينها في البحث.",
        ),
        FILES,
    );
    let main = body(&page);
    let advanced = gtk::Expander::new(Some(tr("Advanced options", "خيارات متقدمة")));
    advanced.set_widget_name("setup-folder-advanced");
    let advanced_body = gtk::Box::new(Orientation::Vertical, 8);
    advanced_body.set_margin_top(10);
    advanced.set_child(Some(&advanced_body));

    let roots = editor(
        &advanced_body,
        tr(
            "Folder paths (one per line)",
            "مسارات المجلدات (مسار في كل سطر)",
        ),
        "setup-roots",
        &scope.roots,
        None,
    );
    let header = gtk::Box::new(Orientation::Horizontal, 8);
    let heading = section_title(tr("Selected folders", "المجلدات المحددة"));
    heading.set_hexpand(true);
    header.append(&heading);
    let add = add_picker(window, &roots);
    add.set_widget_name("setup-add-folders");
    header.append(&add);
    main.append(&header);
    let rows = gtk::Box::new(Orientation::Vertical, 8);
    rows.set_widget_name("setup-selected-folders");
    rows.add_css_class("setup-card");
    main.append(&rows);
    add_error_label(&main, &roots);
    let suggestions = gtk::Box::new(Orientation::Horizontal, 6);
    for name in ["Documents", "Pictures", "Downloads"] {
        if let Some(button) = quick_folder(name, &roots) {
            suggestions.append(&button);
        }
    }
    main.append(&suggestions);
    let has_notes = scope.has_notes;
    let update = move |buffer: &gtk::TextBuffer| {
        show_selected(&rows, buffer, has_notes);
        suggestions.set_visible(
            suggestions.first_child().is_some() && buffer_text(buffer).trim().is_empty(),
        );
    };
    update(&roots.buffer());
    roots.buffer().connect_changed(update);

    let excluded_types = editor(
        &advanced_body,
        tr(
            "Excluded file extensions (one per line)",
            "امتدادات الملفات المستبعدة (امتداد في كل سطر)",
        ),
        "setup-excluded-types",
        &scope.excluded_types.join("\n"),
        None,
    );
    main.append(&section_title(tr("File types", "أنواع الملفات")));
    let types = gtk::FlowBox::new();
    types.set_selection_mode(gtk::SelectionMode::None);
    types.set_min_children_per_line(1);
    types.set_max_children_per_line(3);
    types.set_column_spacing(12);
    types.set_halign(gtk::Align::Start);
    for group in FILE_GROUPS {
        types.insert(&file_group(group, &excluded_types.buffer()), -1);
    }
    main.append(&types);
    let excluded_folders = editor(
        &advanced_body,
        tr("Excluded folders", "المجلدات المستبعدة"),
        "setup-excluded-folders",
        &scope.excluded_folders,
        Some(window),
    );
    let automatic = gtk::CheckButton::with_label(tr(
        "Monitor selected folders while Snapx is open",
        "راقب المجلدات المحددة أثناء تشغيل Snapx",
    ));
    automatic.set_widget_name("setup-automatic-monitoring");
    automatic.set_active(scope.automatic);
    advanced_body.append(&automatic);
    let code_enabled = gtk::CheckButton::with_label(tr(
        "Index source code in selected code folders",
        "فهرس التعليمات البرمجية في مجلدات الأكواد المحددة",
    ));
    code_enabled.set_widget_name("setup-code-enabled");
    code_enabled.set_active(scope.code_enabled);
    advanced_body.append(&code_enabled);
    let code = gtk::Box::new(Orientation::Vertical, 8);
    code.append(&note_label(tr(
        "Leave empty to search source code in your selected search folders.",
        "اتركها فارغة للبحث في الأكواد داخل مجلدات البحث التي اخترتها.",
    )));
    let code_roots = editor(
        &code,
        tr("Code folders", "مجلدات الأكواد"),
        "setup-code-roots",
        &scope.code_roots,
        Some(window),
    );
    if let Some(button) = quick_folder("Projects", &code_roots) {
        button.set_halign(gtk::Align::Start);
        code.append(&button);
    }
    code_enabled
        .bind_property("active", &code, "visible")
        .sync_create()
        .build();
    advanced_body.append(&code);
    let code_excluded = editor(
        &advanced_body,
        tr("Excluded code folders", "مجلدات الأكواد المستبعدة"),
        "setup-code-excluded",
        &scope.code_excluded,
        Some(window),
    );
    main.append(&advanced);
    let hint = note_label(tr(
        "Source code, exclusions and folder monitoring",
        "الأكواد والاستبعادات ومراقبة المجلدات",
    ));
    hint.add_css_class("setup-muted");
    advanced
        .bind_property("expanded", &hint, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    main.append(&hint);
    Folders {
        page,
        advanced,
        roots,
        excluded_folders,
        excluded_types,
        code_roots,
        code_excluded,
        automatic,
        code_enabled,
    }
}
