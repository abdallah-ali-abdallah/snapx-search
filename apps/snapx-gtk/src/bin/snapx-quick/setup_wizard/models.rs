//! Both model roles share the same source selector, but retain their own
//! settings, compatibility checks, device choices and credentials.
use super::*;

pub(super) fn tabs(body: &gtk::Box) -> gtk::Stack {
    let tabs = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    tabs.set_widget_name("setup-model-tabs");
    let switcher = gtk::StackSwitcher::builder()
        .stack(&tabs)
        .halign(gtk::Align::Start)
        .build();
    switcher.set_widget_name("setup-model-switcher");
    switcher.add_css_class("setup-model-switcher");
    body.append(&switcher);
    body.append(&tabs);
    tabs
}

fn muted(text: &str) -> gtk::Label {
    let label = note_label(text);
    label.add_css_class("setup-muted");
    label
}

fn model_row(group: &gtk::Box, title: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let title = note_label(title);
    title.set_hexpand(true);
    row.append(&title);
    row.append(widget);
    group.append(&row);
    row
}

fn setting_group(parent: &gtk::Box) -> gtk::Box {
    let group = gtk::Box::new(gtk::Orientation::Vertical, 10);
    group.add_css_class("setup-card");
    parent.append(&group);
    group
}

fn source_card(
    row: &gtk::Box,
    id: &str,
    title: &str,
    detail: &str,
    icon_name: &str,
) -> gtk::CheckButton {
    // GtkCheckButton gained a custom child in GTK 4.8. A non-interactive
    // overlay keeps the entire native radio target operable on GTK 4.6 too.
    let radio = gtk::CheckButton::new();
    radio.set_widget_name(id);
    radio.add_css_class("setup-source-card");
    crate::shortcuts::set_accessible_label(&radio, &format!("{title}. {detail}"));
    let overlay = gtk::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_child(Some(&radio));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.set_can_target(false);
    content.set_valign(gtk::Align::Center);
    content.set_margin_start(40);
    content.set_margin_end(10);
    content.set_margin_top(10);
    content.set_margin_bottom(10);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(20);
    icon.add_css_class("setup-accent-icon");
    content.append(&icon);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let title = note_label(title);
    title.add_css_class("setup-choice-title");
    labels.append(&title);
    labels.append(&muted(detail));
    content.append(&labels);
    overlay.add_overlay(&content);
    overlay.set_measure_overlay(&content, true);
    row.append(&overlay);
    radio
}

fn sources(
    parent: &gtk::Box,
    local_id: &str,
    server_id: &str,
    local_detail: &str,
    is_local: bool,
    local: &gtk::Box,
    server: &gtk::Box,
) -> gtk::CheckButton {
    let title = setting_label(tr("Run this model", "تشغيل النموذج"));
    title.add_css_class("setup-subheading");
    parent.append(&title);
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    cards.set_homogeneous(true);
    let on_device = source_card(
        &cards,
        local_id,
        tr("On this device", "على هذا الجهاز"),
        local_detail,
        "utilities-system-monitor-symbolic",
    );
    let on_server = source_card(
        &cards,
        server_id,
        tr("Existing server", "خادم موجود"),
        tr("Use your own endpoint.", "استخدم عنوان خادمك."),
        "web-browser-symbolic",
    );
    on_server.set_group(Some(&on_device));
    if is_local {
        on_device.set_active(true);
    } else {
        on_server.set_active(true);
    }
    parent.append(&cards);
    parent.append(local);
    parent.append(server);
    on_device
        .bind_property("active", local, "visible")
        .sync_create()
        .build();
    on_server
        .bind_property("active", server, "visible")
        .sync_create()
        .build();
    on_device
}

fn disclosure(parent: &gtk::Box, title: &str, child: &gtk::Box) -> gtk::Expander {
    let expander = gtk::Expander::new(Some(title));
    child.set_margin_top(8);
    expander.set_child(Some(child));
    parent.append(&expander);
    expander
}

fn download_note(parent: &gtk::Box) {
    parent.append(&muted(tr(
        "Downloads begin after review.",
        "تبدأ التنزيلات بعد المراجعة.",
    )));
}

pub(super) struct EmbeddingFields {
    pub(super) local_source: gtk::CheckButton,
    pub(super) model_directory: gtk::Entry,
    pub(super) endpoint: gtk::Entry,
    pub(super) embedding_model: gtk::Entry,
    pub(super) backend: gtk::DropDown,
    pub(super) search_backend: gtk::DropDown,
    pub(super) backend_status: gtk::Label,
}

pub(super) fn embedding(tabs: &gtk::Stack, initial: &Embedding) -> EmbeddingFields {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&muted(tr(
        "Find files by what’s inside them.",
        "ابحث عن الملفات حسب محتواها.",
    )));
    let local = gtk::Box::new(gtk::Orientation::Vertical, 10);
    local.set_widget_name("setup-local-embedding-section");
    let server = gtk::Box::new(gtk::Orientation::Vertical, 8);
    server.set_widget_name("setup-embedding-server-section");
    let local_source = sources(
        &page,
        "setup-local-embedding",
        "setup-embedding-server",
        tr("Process files here.", "عالج الملفات هنا."),
        initial.source == EmbeddingSource::Local,
        &local,
        &server,
    );

    let group = setting_group(&local);
    let name = setting_label(model_catalog::embedding().display_name);
    model_row(&group, tr("Model", "النموذج"), &name);
    let detecting = tr("Automatic (detecting…)", "تلقائي (جارٍ الكشف…)");
    let backend = choice(&[detecting], 0, "setup-indexing-backend");
    let search_backend = choice(&[detecting], 0, "setup-search-backend");
    let acceleration = tr("Acceleration", "التسريع");
    let search_title = tr("Search acceleration", "تسريع البحث");
    crate::shortcuts::set_accessible_label(&backend, acceleration);
    crate::shortcuts::set_accessible_label(&search_backend, search_title);
    model_row(&group, acceleration, &backend);

    let unavailable = muted(tr(
        "Choose Existing server to use file search with this build.",
        "اختر خادمًا موجودًا لاستخدام البحث في الملفات مع هذا الإصدار.",
    ));
    local.append(&unavailable);
    backend
        .bind_property("sensitive", &unavailable, "visible")
        .invert_boolean()
        .sync_create()
        .build();

    let advanced = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let separate = gtk::CheckButton::with_label(tr(
        "Use separate acceleration for interactive search",
        "استخدام تسريع مختلف للبحث التفاعلي",
    ));
    separate.set_widget_name("setup-separate-search-backend");
    separate.set_active(initial.search_backend != initial.indexing_backend);
    advanced.append(&separate);
    let search_row = model_row(&advanced, search_title, &search_backend);
    separate
        .bind_property("active", &search_row, "visible")
        .sync_create()
        .build();
    {
        let separate = separate.downgrade();
        let search = search_backend.downgrade();
        backend.connect_selected_notify(move |indexing| {
            if let (Some(separate), Some(search)) = (separate.upgrade(), search.upgrade()) {
                if !separate.is_active() {
                    search.set_selected(indexing.selected());
                }
            }
        });
    }
    {
        let index = backend.downgrade();
        let search = search_backend.downgrade();
        separate.connect_toggled(move |toggle| {
            if let (Some(index), Some(search)) = (index.upgrade(), search.upgrade()) {
                if !toggle.is_active() {
                    search.set_selected(index.selected());
                }
            }
        });
    }
    let model_directory = form_entry(
        &advanced,
        tr("Model directory", "مجلد النموذج"),
        "setup-model-directory",
        &initial.model_directory,
        &snapx::model_files::installed().display().to_string(),
    );
    let backend_status = muted(tr(
        "Detecting available hardware…",
        "جارٍ الكشف عن الأجهزة المتاحة…",
    ));
    backend_status.set_widget_name("setup-indexing-backend-status");
    advanced.append(&backend_status);
    let advanced_title = |separate: bool| {
        if separate {
            tr(
                "Advanced settings · separate search acceleration",
                "الإعدادات المتقدمة · تسريع بحث منفصل",
            )
        } else {
            tr("Advanced settings", "الإعدادات المتقدمة")
        }
    };
    let expander = disclosure(&local, advanced_title(separate.is_active()), &advanced).downgrade();
    separate.connect_toggled(move |toggle| {
        if let Some(expander) = expander.upgrade() {
            expander.set_label(Some(advanced_title(toggle.is_active())));
        }
    });
    download_note(&local);

    let endpoint = form_entry(
        &server,
        tr("Server URL", "عنوان الخادم"),
        "setup-embedding-endpoint",
        &initial.endpoint,
        "http://127.0.0.1:8080/v1/embeddings",
    );
    let embedding_model = form_entry(
        &server,
        tr("Model ID", "معرّف النموذج"),
        "setup-embedding-model",
        &initial.model,
        "embeddinggemma-2",
    );
    server.append(&muted(tr("This server receives indexed content and search queries. Use localhost or a private network address.",
        "يتلقى الخادم محتوى الملفات المفهرسة واستعلامات البحث. استخدم الجهاز المحلي أو عنوانًا على شبكة خاصة.")));
    let test = gtk::Button::with_label(tr("Test connection", "اختبر الاتصال"));
    test.set_halign(gtk::Align::Start);
    test.set_widget_name("setup-test-embedding-server");
    server.append(&test);
    let status = note_label("");
    server.append(&status);
    bind_embedding_test(&endpoint, &embedding_model, &local_source, &status, &test);
    tabs.add_titled(
        &page,
        Some("embedding"),
        tr("File search", "البحث في الملفات"),
    );
    EmbeddingFields {
        local_source,
        model_directory,
        endpoint,
        embedding_model,
        backend,
        search_backend,
        backend_status,
    }
}

fn bind_device_menu(menu: &gtk::MenuButton, device: &gtk::Entry, advanced: &gtk::Expander) {
    let automatic = tr("Automatic", "تلقائي");
    let set_label = {
        let menu = menu.downgrade();
        move |entry: &gtk::Entry| {
            if let Some(menu) = menu.upgrade() {
                let value = entry.text();
                menu.set_label(if value.trim().is_empty() {
                    automatic
                } else {
                    value.trim()
                });
            }
        }
    };
    set_label(device);
    device.connect_changed(set_label);
    let popover = gtk::Popover::new();
    let items = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let auto = gtk::Button::with_label(automatic);
    auto.add_css_class("flat");
    items.append(&auto);
    let choose = gtk::Button::with_label(tr("Choose a device…", "اختيار جهاز…"));
    choose.add_css_class("flat");
    items.append(&choose);
    popover.set_child(Some(&items));
    menu.set_popover(Some(&popover));
    let target = device.downgrade();
    let popup = popover.downgrade();
    auto.connect_clicked(move |_| {
        if let Some(popup) = popup.upgrade() {
            popup.popdown();
        }
        if let Some(target) = target.upgrade() {
            target.set_text("");
        }
    });
    let target = device.downgrade();
    let advanced = advanced.downgrade();
    let popup = popover.downgrade();
    choose.connect_clicked(move |_| {
        if let Some(popup) = popup.upgrade() {
            popup.popdown();
        }
        if let (Some(advanced), Some(target)) = (advanced.upgrade(), target.upgrade()) {
            advanced.set_expanded(true);
            target.grab_focus();
        }
    });
}

pub(super) struct DecisionFields {
    pub(super) decision_enabled: gtk::Switch,
    pub(super) decision_local: gtk::CheckButton,
    pub(super) model_id: gtk::DropDown,
    pub(super) device: gtk::Entry,
    pub(super) decision_api: DecisionApiFields,
}

pub(super) fn decision(tabs: &gtk::Stack, _window: &gtk::Window, initial: &Draft) -> DecisionFields {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let (enable_row, decision_enabled) = switch_row(
        tr(
            "Help interpret complex searches",
            "المساعدة في فهم عمليات البحث المعقدة",
        ),
        "setup-decision-enabled",
        initial.decision.enabled,
    );
    page.append(&enable_row);
    let options = gtk::Box::new(gtk::Orientation::Vertical, 12);
    options.set_widget_name("setup-decision-details");
    page.append(&options);
    decision_enabled
        .bind_property("active", &options, "visible")
        .sync_create()
        .build();
    let local = gtk::Box::new(gtk::Orientation::Vertical, 10);
    local.set_widget_name("setup-decision-managed");
    let server = gtk::Box::new(gtk::Orientation::Vertical, 8);
    server.set_widget_name("setup-decision-api");
    let decision_local = sources(
        &options,
        "setup-decision-local",
        "setup-decision-server",
        tr("Process queries here.", "عالج الاستعلامات هنا."),
        initial.decision.source == DecisionSource::Managed,
        &local,
        &server,
    );

    let managed = &initial.decision.managed;
    let group = setting_group(&local);
    let model_id = choice(
        &[
            "D3 Lite Q8",
            "D1 Omni 600M Q8",
            "D1 Omni 2B Q8",
        ],
        initial
            .selected_decision
            .and_then(|selected| DecisionModelId::ALL.iter().position(|id| *id == selected))
            .unwrap_or(0),
        "setup-decision-model",
    );
    crate::shortcuts::set_accessible_label(&model_id, tr("Model", "النموذج"));
    model_row(&group, tr("Model", "النموذج"), &model_id);
    let device_menu = gtk::MenuButton::new();
    device_menu.set_widget_name("setup-decision-acceleration");
    model_row(&group, tr("Acceleration", "التسريع"), &device_menu);

    let runtime = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let model_details = muted("");
    model_details.set_widget_name("setup-decision-model-details");
    local.append(&model_details);
    render_model_details(&model_id, &model_details);
    model_id.connect_selected_notify(move |drop| render_model_details(drop, &model_details));
    let device = form_entry(
        &runtime,
        tr("Device override", "تحديد الجهاز يدويًا"),
        "setup-decision-device",
        managed.device.as_deref().unwrap_or(""),
        tr("Automatic", "تلقائي"),
    );
    runtime.append(&muted(tr(
        "Snapx checks the decision runtime and device after installation.",
        "يتحقق Snapx من مشغّل نموذج فهم البحث والجهاز بعد التثبيت.",
    )));
    let advanced = disclosure(
        &local,
        tr("Advanced settings", "الإعدادات المتقدمة"),
        &runtime,
    );
    bind_device_menu(&device_menu, &device, &advanced);
    download_note(&local);

    let api = &initial.decision.api;
    let endpoint = form_entry(
        &server,
        tr("Server URL", "عنوان الخادم"),
        "setup-decision-url",
        &api.base_url,
        "http://127.0.0.1:8080",
    );
    let model = form_entry(
        &server,
        tr("Model ID", "معرّف النموذج"),
        "setup-decision-api-model",
        &api.model,
        "d3-lite-q8",
    );
    let auth = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let key = gtk::PasswordEntry::new();
    key.set_widget_name("setup-decision-key");
    key.set_show_peek_icon(true);
    let key_title = tr("API key (optional)", "مفتاح API (اختياري)");
    crate::shortcuts::set_accessible_label(&key, key_title);
    auth.append(&setting_label(key_title));
    auth.append(&key);
    if api.credential_ref.is_some() {
        auth.append(&muted(tr(
            "Leave blank to keep this server’s saved key.",
            "اتركه فارغًا للاحتفاظ بالمفتاح المحفوظ لهذا الخادم.",
        )));
    }
    let chat = gtk::CheckButton::with_label(tr(
        "Allow structured chat for compatible models",
        "السماح بالمحادثة المنظمة للنماذج المتوافقة",
    ));
    chat.set_active(initial.decision.source == DecisionSource::Api && api.allow_chat_fallback);
    auth.append(&chat);
    disclosure(
        &server,
        tr(
            "Authentication & advanced settings",
            "المصادقة والإعدادات المتقدمة",
        ),
        &auth,
    );
    server.append(&muted(tr(
        "This server receives your query and relevant indexed text.",
        "يتلقى الخادم استعلامك والنص المفهرس المرتبط به.",
    )));
    let test = gtk::Button::with_label(tr("Test connection", "اختبر الاتصال"));
    test.set_widget_name("setup-test-decision-server");
    test.set_halign(gtk::Align::Start);
    server.append(&test);
    let status = note_label("");
    server.append(&status);
    let decision_api = DecisionApiFields {
        endpoint,
        model,
        key,
        chat,
    };
    bind_decision_test(
        &decision_api,
        &initial.decision,
        &decision_local,
        &decision_enabled,
        &status,
        &test,
    );
    tabs.add_titled(
        &page,
        Some("decision"),
        tr("Search understanding", "فهم البحث"),
    );
    DecisionFields {
        decision_enabled,
        decision_local,
        model_id,
        device,
        decision_api,
    }
}
