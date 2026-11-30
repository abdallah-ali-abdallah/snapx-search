//! Optional features and the final, editable summary of the selected setup.

use super::*;

fn card() -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("setup-card");
    card
}

fn title_label(text: &str) -> gtk::Label {
    let label = note_label(text);
    label.add_css_class("setup-subheading");
    label
}

fn feature(
    parent: &gtk::Box,
    icon: &str,
    title: &str,
    description: &str,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let card = card();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(22);
    image.add_css_class("setup-accent-icon");
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
    labels.set_hexpand(true);
    labels.append(&title_label(title));
    let subtitle = note_label(description);
    subtitle.add_css_class("setup-muted");
    labels.append(&subtitle);
    row.append(&image);
    row.append(&labels);
    row.append(control);
    card.append(&row);
    parent.append(&card);
    card
}

fn toggle(title: &str, name: &str, active: bool) -> gtk::Switch {
    let switch = gtk::Switch::new();
    switch.set_widget_name(name);
    switch.set_valign(gtk::Align::Center);
    switch.set_active(active);
    crate::shortcuts::set_accessible_label(&switch, title);
    switch
}

fn options(card: &gtk::Box, toggle: &gtk::Switch, title: &str, child: &impl IsA<gtk::Widget>) {
    let expander = gtk::Expander::new(Some(title));
    expander.set_child(Some(child));
    toggle
        .bind_property("active", &expander, "visible")
        .sync_create()
        .build();
    card.append(&expander);
}

pub(super) struct Extras {
    pub ocr_enabled: gtk::Switch,
    pub ocr_model: gtk::DropDown,
    pub face_enabled: gtk::Switch,
    pub face_sources: gtk::TextView,
    pub shortcut_entry: gtk::Entry,
    pub shortcut_button: gtk::Button,
}

pub(super) fn build_extras(
    window: &gtk::Window,
    body: &gtk::Box,
    initial: &Draft,
    original: &Value,
) -> Extras {
    let ocr_title = tr("Text in images", "النص داخل الصور");
    let ocr_enabled = toggle(ocr_title, "setup-ocr-enabled", initial.ocr.enabled);
    let ocr_card = feature(
        body,
        "text-x-generic-symbolic",
        ocr_title,
        tr(
            "Search words in screenshots and scanned pages.",
            "ابحث عن الكلمات في لقطات الشاشة والصفحات الممسوحة ضوئيًا.",
        ),
        &ocr_enabled,
    );
    let auto = tr("Automatic", "تلقائي");
    let ocr_model = choice(
        &[auto, "PP-OCRv5 mobile", "PP-OCRv6"],
        match initial.ocr.model.as_str() {
            "v5" => 1,
            "v6" => 2,
            _ => 0,
        },
        "setup-ocr-model",
    );
    let model_label = tr("Text recognition model", "نموذج التعرف على النص");
    crate::shortcuts::set_accessible_label(&ocr_model, model_label);
    options(&ocr_card, &ocr_enabled, model_label, &ocr_model);

    let face_title = tr("Face search", "البحث عن الوجوه");
    let face_enabled = toggle(face_title, "setup-face-enabled", initial.faces.enabled);
    let face_card = feature(
        body,
        "avatar-default-symbolic",
        face_title,
        tr(
            "Find the same person in photos, documents and videos.",
            "اعثر على نفس الشخص في الصور والمستندات والفيديو.",
        ),
        &face_enabled,
    );
    let folders = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if original.pointer("/faces/sources").is_none() {
        folders.append(&note_label(tr(
            "Leave empty to use your selected search folders.",
            "اتركها فارغة لاستخدام مجلدات البحث التي اخترتها.",
        )));
    }
    let paths = initial
        .faces
        .sources
        .iter()
        .map(|source| source.path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n");
    let face_label = tr("Face search folders", "مجلدات البحث عن الوجوه");
    let face_sources = folders::editor(
        &folders,
        face_label,
        "setup-face-sources",
        &paths,
        Some(window),
    );
    options(
        &face_card,
        &face_enabled,
        tr("Choose face folders", "اختيار مجلدات الوجوه"),
        &folders,
    );

    let configure = gtk::ToggleButton::with_label(tr("Set shortcut…", "تعيين اختصار…"));
    configure.set_widget_name("setup-shortcut-options");
    configure.set_valign(gtk::Align::Center);
    let shortcut_card = feature(
        body,
        "preferences-desktop-appearance-symbolic",
        tr("Keyboard shortcut", "اختصار لوحة المفاتيح"),
        tr("Open Snapx from any app.", "افتح Snapx من أي تطبيق."),
        &configure,
    );
    let editor = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let shortcut_entry = form_entry(
        &editor,
        tr("Search shortcut", "اختصار البحث"),
        "setup-search-shortcut",
        &crate::global_shortcut::configured(original),
        crate::global_shortcut::DEFAULT,
    );
    let shortcut_button = gtk::Button::with_label(tr("Register shortcut", "تسجيل الاختصار"));
    shortcut_button.set_widget_name("setup-shortcut");
    shortcut_button.set_halign(gtk::Align::Start);
    editor.append(&shortcut_button);
    configure
        .bind_property("active", &editor, "visible")
        .sync_create()
        .build();
    shortcut_card.append(&editor);

    Extras {
        ocr_enabled,
        ocr_model,
        face_enabled,
        face_sources,
        shortcut_entry,
        shortcut_button,
    }
}

fn summary_section(
    parent: &gtk::Box,
    title: &str,
    label_id: &str,
    edit_id: &str,
) -> (gtk::Label, gtk::Button) {
    let card = card();
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title_text = title_label(title);
    title_text.set_hexpand(true);
    let edit = gtk::Button::with_label(tr("Edit", "تعديل"));
    edit.set_widget_name(edit_id);
    edit.add_css_class("flat");
    crate::shortcuts::set_accessible_label(&edit, &format!("{} {title}", tr("Edit", "تعديل")));
    header.append(&title_text);
    header.append(&edit);
    card.append(&header);
    let text = note_label("");
    text.set_widget_name(label_id);
    text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    text.set_selectable(true);
    card.append(&text);
    parent.append(&card);
    (text, edit)
}

pub(super) struct Review {
    pub sections: gtk::Box,
    pub shortcut_request: Rc<RefCell<Option<String>>>,
    appearance: gtk::Label,
    folders: gtk::Label,
    models: gtk::Label,
    extras: gtk::Label,
    download: gtk::Label,
}

impl Review {
    pub fn new(body: &gtk::Box) -> (Self, [(gtk::Button, usize); 4]) {
        let sections = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.append(&sections);
        let (appearance, edit_appearance) = summary_section(
            &sections, crate::localization::tr("appearance"),
            "setup-review-appearance", "setup-review-edit-appearance",
        );
        let (folders, edit_folders) = summary_section(
            &sections,
            tr("Folders", "المجلدات"),
            "setup-review-folders",
            "setup-review-edit-folders",
        );
        let (models, edit_models) = summary_section(
            &sections,
            tr("Models", "النماذج"),
            "setup-review-summary",
            "setup-review-edit-models",
        );
        let (extras, edit_extras) = summary_section(
            &sections,
            tr("Extras", "الإضافات"),
            "setup-review-extras",
            "setup-review-edit-extras",
        );
        let download_card = card();
        download_card.add_css_class("setup-download-card");
        download_card.append(&title_label(tr(
            "Estimated download",
            "حجم التنزيل التقديري",
        )));
        let download = note_label("");
        download.set_widget_name("setup-review-download");
        download_card.append(&download);
        sections.append(&download_card);
        (
            Self {
                sections,
                shortcut_request: Rc::new(RefCell::new(None)),
                appearance,
                folders,
                models,
                extras,
                download,
            },
            [
                (edit_appearance, APPEARANCE),
                (edit_folders, FILES),
                (edit_models, ENGINE),
                (edit_extras, OPTIONAL),
            ],
        )
    }

    /// Refresh on entry and report whether the selected setup needs downloads.
    pub fn refresh(&self, wizard: &Wizard) -> bool {
        self.appearance.set_text(&wizard.appearance.summary());
        let c = &wizard.controls;
        let roots = text(&c.roots);
        let mut scope = Vec::new();
        if !roots.trim().is_empty() {
            scope.push(roots.trim().to_owned());
        }
        if wizard.draft.borrow().scope.has_notes {
            scope.push(tr("Saved note sources", "مصادر الملاحظات المحفوظة").into());
        }
        if c.code_enabled.is_active() {
            let code_roots = text(&c.code_roots);
            let roots = text(&c.roots);
            scope.push(format!(
                "{} · {}",
                tr("Source code", "الكود المصدري"),
                if code_roots.trim().is_empty() { roots.trim() } else { code_roots.trim() }
            ));
        }
        let types: Vec<_> = ["setup-documents", "setup-pictures", "setup-audio-video"]
            .iter()
            .filter_map(|id| find_named_toggle(wizard.window.upcast_ref(), id))
            .filter(|group| group.is_active())
            .filter_map(|group| group.label())
            .collect();
        if types.is_empty() {
            scope.push(tr("No file groups selected", "لم تُحدّد أنواع ملفات").to_owned());
        } else {
            scope.push(types.join(" · "));
        }
        if c.automatic.is_active() {
            scope.push(
                tr(
                    "Automatically monitor these folders",
                    "مراقبة هذه المجلدات تلقائيًا",
                )
                .into(),
            );
        }
        self.folders.set_text(&scope.join("\n"));

        let local = tr("On this device", "على هذا الجهاز");
        let external = tr("Existing server", "خادم موجود");
        let mut bytes = 0;
        let embedding = if c.local_source.is_active() {
            let mut embedding = wizard.draft.borrow().embedding.clone();
            embedding.model_directory = c.model_directory.text().trim().into();
            let package = model_catalog::embedding();
            bytes += remaining_artifact_bytes(package, &model_folder(&embedding));
            let indexing = selected_option(&c.backend);
            let search = selected_option(&c.search_backend);
            let hardware = if indexing == search {
                indexing
            } else {
                format!(
                    "{} {indexing} · {} {search}",
                    tr("Indexing", "الفهرسة"),
                    tr("Search", "البحث")
                )
            };
            format!("{local} · {} · {hardware}", package.display_name)
        } else {
            format!(
                "{external} · {}\n{}",
                c.embedding_model.text().trim(),
                c.endpoint.text().trim()
            )
        };
        let understanding = if !c.decision_enabled.is_active() {
            tr("Off", "متوقف").to_owned()
        } else if !c.decision_local.is_active() {
            format!(
                "{external} · {}\n{}",
                c.decision_api.model.text().trim(),
                c.decision_api.endpoint.text().trim()
            )
        } else {
            let identity = if let Some(model) = decision_model(&c.model_id) {
                let package = model.package();
                bytes += remaining_artifact_bytes(package, &decision_folder(model));
                format!("{} ({})", package.display_name, model.alias())
            } else {
                DecisionModelId::default().alias().into()
            };
            let device = c.device.text();
            let device = if device.trim().is_empty() {
                tr("Automatic", "تلقائي")
            } else {
                device.trim()
            };
            format!("{local} · {identity} · {device}")
        };
        self.models.set_text(&format!(
            "{} · {embedding}\n{} · {understanding}",
            tr("File search", "بحث الملفات"),
            tr("Search understanding", "فهم البحث")
        ));

        let mut extras = Vec::new();
        let mut missing_helpers = Vec::new();
        if c.ocr_enabled.is_active() {
            let title = tr("Text in images", "النص داخل الصور");
            extras.push(format!("{title} · {}", selected_option(&c.ocr_model)));
            if !ocr_ready() {
                missing_helpers.push(title);
            }
        }
        if c.face_enabled.is_active() {
            let title = tr("Face search", "البحث عن الوجوه");
            let folders = face_folder_input(wizard);
            let paths = if folders.trim().is_empty() {
                tr("No folders selected", "لم تُحدّد مجلدات")
            } else {
                folders.trim()
            };
            extras.push(format!("{title} · {paths}"));
            if !face_ready() {
                missing_helpers.push(title);
            }
        }
        if let Some(accelerator) = self.shortcut_request.borrow().as_ref() {
            extras.push(format!(
                "{} · {accelerator}",
                tr("Shortcut requested", "طُلب تسجيل الاختصار")
            ));
        }
        self.extras.set_text(&if extras.is_empty() {
            tr(
                "No optional search features selected",
                "لم تُحدّد ميزات بحث إضافية",
            )
            .into()
        } else {
            extras.join("\n")
        });
        let mut size = format!(
            "{} · {}",
            tr("Model files", "ملفات النماذج"),
            setup_scope::format_bytes(bytes)
        );
        if !missing_helpers.is_empty() {
            size.push_str(&format!(
                "\n{} · {}",
                tr(
                    "Additional downloads vary by device",
                    "تنزيلات إضافية تختلف حسب الجهاز"
                ),
                missing_helpers.join(", ")
            ));
        }
        self.download.set_text(&size);
        bytes > 0 || !missing_helpers.is_empty()
    }
}

fn selected_option(drop: &gtk::DropDown) -> String {
    drop.selected_item()
        .and_downcast::<gtk::StringObject>()
        .map(|value| value.string().to_string())
        .unwrap_or_else(|| tr("Unavailable", "غير متاح").into())
}
