//! Panel construction: the card, its chrome and the settings/onboarding hooks it owns.
use super::*;

pub(super) fn show_onboarding(ui: &Rc<Ui>) {
    let finished = Rc::downgrade(ui);
    let saved = Rc::downgrade(ui);
    let theme_owner = Rc::downgrade(ui);
    #[cfg(not(target_os = "macos"))]
    let app = ui.window.application().map(|app| app.downgrade());
    onboarding::show(paths::settings_file(),
        move |decision| {
            let Some(ui) = saved.upgrade() else { return };
            ui.workers.close_serve();
            ui.state.borrow_mut().search = None;
            search_controller::decision_settings_changed(&decision);
            ui.preview_key.borrow_mut().clear();
            refresh(&ui);
            show_preview(&ui);
        },
        move |start_index| {
            if let Some(ui) = finished.upgrade() {
                refresh(&ui);
                if start_index {
                    if !ui.window.is_visible() { reveal_panel(&ui); }
                    let faces = snapx::faces::Settings::read();
                    if faces.enabled { ui.face_scanner.start(query_session::snapshot().index(), faces); }
                    show_folder_settings(&ui, ui.window.upcast_ref(), 0, true);
                }
            }
        },
        move |accelerator| {
            #[cfg(target_os = "macos")]
            {
                let clipboard = global_shortcut::configured_clipboard(&read_settings());
                macos_services::enable_hotkeys(accelerator, clipboard.as_deref())
            }
            #[cfg(not(target_os = "macos"))]
            {
                let app = app.as_ref().and_then(|app| app.upgrade()).ok_or("Snapx is closing.")?;
                let changes = serde_json::Map::from_iter([("hotkey".into(), Value::String(accelerator.into()))]);
                settings_store::update(&paths::settings_file(), changes).map_err(|error| format!("Could not save shortcut: {error}"))?;
                app.activate_action("register-shortcut", None);
                Ok("Shortcut requested. Confirm the desktop dialog if one appears.".into())
            }
        },
        move || {
            if let Some(ui) = theme_owner.upgrade() { apply_appearance(&ui); }
        });
}

/// Build the card: header (search field, chips), body (rows, preview or the empty state) and footer.
pub(super) fn build_ui(app: &gtk::Application, launcher: Rc<Launcher>, workers: Rc<WorkerSupervisor>) -> Rc<Ui> {
    #[cfg(target_os = "macos")]
    localization::bind_gtk_catalogs();
    install_css();
    let settings = read_settings();
    let language = localization::resolve_index(settings.get("launcher_language").and_then(Value::as_str), localization::system_index());
    localization::initialize(Some(localization::LANGUAGES[language].0));
    #[cfg(target_os = "macos")]
    localization::select_gtk_language();

    let window = gtk::ApplicationWindow::new(app);
    let (width, height) = gtk::gdk::Display::default()
        .and_then(|display| display.monitors().item(0))
        .and_then(|monitor| monitor.downcast::<gtk::gdk::Monitor>().ok())
        .map(|monitor| { let geometry = monitor.geometry(); (geometry.width(), geometry.height()) })
        .unwrap_or((WINDOW_WIDTH, WINDOW_HEIGHT));
    let compact = width < 700 || height < 500;
    window.set_title(Some("Snapx"));
    window.set_default_size(WINDOW_WIDTH.min(width), WINDOW_HEIGHT.min(height));
    window.set_resizable(false);
    window.set_decorated(false);
    window.set_hide_on_close(true);
    window.connect_realize(x11_window::configure);
    window.add_css_class("quick-window");

    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // Keep the toplevel LTR for correct window placement on X11; mirror its contents.
    panel.set_direction(if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
    panel.add_css_class("panel");
    #[cfg(target_os = "macos")]
    macos_backdrop::install(&window, &panel, 20.0);

    // Header: the field and its chips.
    let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
    header.add_css_class("header");

    let search_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    search_box.add_css_class("search-box");
    search_box.set_valign(gtk::Align::Center);
    search_box.set_hexpand(true);

    let search_icon = gtk::Image::from_icon_name("system-search-symbolic");
    search_icon.set_pixel_size(20);
    search_icon.set_valign(gtk::Align::Center);
    search_icon.add_css_class("search-icon");
    search_box.append(&search_icon);

    let entry = gtk::Entry::new();
    entry.set_width_chars(1);
    entry.set_has_frame(false);
    entry.set_placeholder_text(Some(localization::tr("search")));
    entry.set_tooltip_text(Some(localization::tr("search")));
    gtk::prelude::EditableExt::set_alignment(&entry, if localization::rtl() { 1.0 } else { 0.0 });
    entry.set_hexpand(true);
    entry.set_valign(gtk::Align::Center);
    entry.add_css_class("launcher-entry");
    motion_trace::watch(&window, &entry);
    search_box.append(&entry);

    let launcher_shortcuts = shortcuts::Controls::default();
    let settings_button = gtk::Button::from_icon_name("emblem-system-symbolic");
    shortcuts::describe(&settings_button, localization::tr("settings"), shortcuts::SETTINGS, None);
    launcher_shortcuts.add(&settings_button, shortcuts::SETTINGS);
    settings_button.add_css_class("search-settings-btn");

    let help_button = gtk::Button::from_icon_name("help-about-symbolic");
    shortcuts::describe(&help_button, localization::tr("help"), shortcuts::HELP, None);
    launcher_shortcuts.add(&help_button, shortcuts::HELP);
    help_button.set_widget_name("help-button");
    help_button.add_css_class("search-settings-btn");

    let spinner = gtk::Spinner::new();
    spinner.set_size_request(18, 18);
    spinner.set_valign(gtk::Align::Center);
    spinner.set_visible(false);
    spinner.add_css_class("header-spinner");
    search_box.append(&spinner);

    let status = gtk::Label::new(None);
    status.set_use_markup(false);
    status.set_xalign(1.0);
    status.set_valign(gtk::Align::Center);
    status.set_max_width_chars(22);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.add_css_class("header-status");
    if compact { status.set_visible(false); }
    search_box.append(&status);
    if localization::rtl() {
        for child in [search_icon.upcast_ref::<gtk::Widget>(), entry.upcast_ref(), spinner.upcast_ref(), status.upcast_ref()] {
            search_box.reorder_child_after(child, None::<&gtk::Widget>);
        }
    }

    let document_menu = gtk::MenuButton::new();
    let document_button_contents = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    // Draw the funnel locally: some icon themes map filter icon names to an error symbol.
    let document_icon = gtk::DrawingArea::new();
    document_icon.set_content_width(16);
    document_icon.set_content_height(16);
    document_icon.set_valign(gtk::Align::Center);
    document_icon.set_draw_func(|area, cr, width, height| {
        let color = area.style_context().color();
        cr.set_source_rgba(color.red() as f64, color.green() as f64, color.blue() as f64, color.alpha() as f64);
        cr.scale(width as f64 / 16.0, height as f64 / 16.0);
        cr.set_line_width(1.5);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.move_to(2.0, 3.0);
        cr.line_to(14.0, 3.0);
        cr.line_to(9.5, 8.2);
        cr.line_to(9.5, 13.0);
        cr.line_to(6.5, 11.5);
        cr.line_to(6.5, 8.2);
        cr.close_path();
        let _ = cr.stroke();
    });
    document_button_contents.append(&document_icon);
    let document_menu_label = gtk::Label::new(Some(crate::localization::text("All extensions")));

    let document_arrow = gtk::Image::from_icon_name("pan-down-symbolic");
    document_arrow.set_pixel_size(12);
    document_button_contents.append(&document_arrow);
    document_menu.set_child(Some(&document_button_contents));
    shortcuts::describe(&document_menu, launcher_text("Filter indexed files", "تصفية الملفات المفهرسة"), shortcuts::FILTERS, None);
    document_menu.add_css_class("document-filter");
    document_menu.set_valign(gtk::Align::Center);
    document_menu.set_visible(true);
    let document_popover = gtk::Popover::new();
    let filter_shortcuts = shortcuts::Controls::attach(&document_popover);
    document_popover.set_halign(gtk::Align::End);
    document_popover.add_css_class("file-filters");
    let filter_panel = gtk::Box::new(gtk::Orientation::Vertical, 8);
    filter_panel.add_css_class("file-filter-panel");
    filter_panel.set_margin_top(12);filter_panel.set_margin_bottom(12);
    filter_panel.set_margin_start(12);filter_panel.set_margin_end(12);
    let filter_title=gtk::Label::new(Some(crate::localization::text("File filters")));
    filter_title.set_xalign(0.0);filter_title.add_css_class("filter-title");
    filter_panel.append(&filter_title);
    let document_choices = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let extension_header=gtk::Box::new(gtk::Orientation::Horizontal,8);
    document_menu_label.set_xalign(0.0);
    document_menu_label.set_hexpand(true);
    document_menu_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    document_menu_label.set_max_width_chars(28);
    document_menu_label.add_css_class("filter-section");
    extension_header.append(&document_menu_label);
    let clear_extensions = filter_shortcuts.button(shortcuts::Binding::alt(gtk::gdk::Key::t), crate::localization::text("Clear types"));
    clear_extensions.add_css_class("flat");
    extension_header.append(&clear_extensions);
    document_choices.append(&extension_header);
    let extension_list = gtk::FlowBox::new();
    extension_list.set_selection_mode(gtk::SelectionMode::None);
    extension_list.set_min_children_per_line(2);
    extension_list.set_max_children_per_line(3);
    extension_list.set_homogeneous(true);
    extension_list.set_column_spacing(4);
    extension_list.set_row_spacing(2);
    let document_empty_extensions = gtk::Label::new(Some(crate::localization::text("No matching file types")));
    document_empty_extensions.set_xalign(0.0);
    document_empty_extensions.set_wrap(true);
    document_empty_extensions.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    document_empty_extensions.set_max_width_chars(40);
    document_empty_extensions.add_css_class("dim-label");
    document_choices.append(&document_empty_extensions);
    let extension_scroll = gtk::ScrolledWindow::new();
    extension_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    extension_scroll.set_max_content_height(96);
    extension_scroll.set_propagate_natural_height(true);
    extension_scroll.set_child(Some(&extension_list));
    document_choices.append(&extension_scroll);
    let filter_scroll=gtk::ScrolledWindow::new();
    filter_scroll.set_widget_name("filter-body-scroll");
    filter_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    filter_scroll.set_propagate_natural_height(true);
    filter_scroll.set_propagate_natural_width(false);
    filter_scroll.set_min_content_height(0);
    filter_scroll.set_child(Some(&document_choices));
    filter_panel.append(&filter_scroll);
    let filter_footer=gtk::Box::new(gtk::Orientation::Vertical,6);
    filter_panel.append(&filter_footer);
    document_popover.set_child(Some(&filter_panel));
    document_menu.set_popover(Some(&document_popover));

    let search_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let choose_image = gtk::Button::from_icon_name("image-x-generic-symbolic");
    choose_image.set_widget_name("choose-query-image");
    choose_image.add_css_class("search-settings-btn");
    choose_image.set_tooltip_text(Some(crate::localization::text("Choose a photo to search")));
    search_row.append(&search_box);
    search_row.append(&document_menu);
    search_row.append(&choose_image);
    search_row.append(&settings_button);
    search_row.append(&help_button);
    if localization::rtl() {
        search_row.reorder_child_after(&help_button, None::<&gtk::Widget>);
        search_row.reorder_child_after(&settings_button, Some(&help_button));
        search_row.reorder_child_after(&document_menu, Some(&settings_button));
    }
    header.append(&search_row);

    let completion = gtk::Label::new(None);
    completion.set_xalign(0.0);
    completion.set_ellipsize(gtk::pango::EllipsizeMode::End);
    completion.add_css_class("history-completion");
    completion.set_visible(false);
    header.append(&completion);

    let active_file_filters = filter_controls::ActiveFilters::new();
    header.append(active_file_filters.widget());

    // What a pasted picture is doing to the search: a thumbnail, a sentence and a way to drop it.
    let image_query_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    image_query_bar.add_css_class("image-query");
    image_query_bar.set_visible(false);
    // A picture requests its full natural size when measured, which would stretch this bar to
    // the pasted photo's height. The scroller caps the request at the fixed thumbnail frame.
    let image_query_thumb = gtk::ScrolledWindow::new();
    image_query_thumb.add_css_class("image-query-thumb-frame");
    image_query_thumb.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
    image_query_thumb.set_size_request(32, 32);
    image_query_thumb.set_halign(gtk::Align::Center);
    image_query_thumb.set_valign(gtk::Align::Center);
    image_query_thumb.set_hexpand(false);
    image_query_thumb.set_vexpand(false);
    let image_query_picture = gtk::Picture::new();
    image_query_picture.set_can_shrink(true);
    image_query_picture.set_hexpand(true);
    image_query_picture.set_vexpand(true);
    image_query_picture.add_css_class("image-query-thumb");
    image_query_thumb.set_child(Some(&image_query_picture));
    let image_query_label = gtk::Label::new(None);
    image_query_label.set_xalign(0.0);
    image_query_label.set_hexpand(true);
    image_query_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    image_query_label.add_css_class("image-query-label");
    let clear_image = gtk::Button::new();
    clear_image.add_css_class("image-query-clear");
    clear_image.set_valign(gtk::Align::Center);
    shortcuts::decorate(&clear_image, launcher_text("Remove the photo", "إزالة الصورة"), Some("window-close-symbolic"), shortcuts::CLEAR_IMAGE, None, false);
    launcher_shortcuts.add(&clear_image, shortcuts::CLEAR_IMAGE);
    image_query_bar.append(&image_query_thumb);
    image_query_bar.append(&image_query_label);
    let image_faces = image_faces::View::new();
    image_faces.add_tabs(&image_query_bar);
    image_query_bar.append(&clear_image);
    header.append(&image_query_bar);

    let focus = gtk::EventControllerFocus::new();
    let focused_box = search_box.clone();
    focus.connect_enter(move |_| focused_box.add_css_class("focused"));
    let blurred_box = search_box.clone();
    focus.connect_leave(move |_| blurred_box.remove_css_class("focused"));
    entry.add_controller(focus);

    let chips_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    chips_row.add_css_class("chips");
    if compact { chips_row.add_css_class("compact"); }
    let mut chips: Vec<(Filter, gtk::ToggleButton)> = Vec::with_capacity(Filter::ALL.len());
    for filter in Filter::ALL {
        let chip = gtk::ToggleButton::new();
        let contents = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        contents.set_halign(gtk::Align::Center);
        let icon = gtk::Image::from_icon_name(filter.icon());
        icon.set_pixel_size(16);
        contents.append(&icon);
        contents.append(&gtk::Label::new(Some(filter.label())));
        chip.set_child(Some(&contents));
        chip.set_tooltip_text(Some(filter.label()));
        chip.add_css_class("chip");
        chip.set_active(filter == Filter::All);
        chip.set_cursor_from_name(Some("pointer"));
        if localization::rtl() { chips_row.prepend(&chip); } else { chips_row.append(&chip); }
        chips.push((filter, chip));
    }
    let chips_scroll = gtk::ScrolledWindow::new();
    // The automatic overlay scrollbar sits on top of the tabs and steals clicks.
    // External keeps horizontal scrolling available without reserving or covering
    // any of the tabs' height with a visible scrollbar.
    chips_scroll.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
    chips_scroll.set_overlay_scrolling(false);
    chips_scroll.set_propagate_natural_width(false);
    chips_scroll.set_propagate_natural_height(true);
    chips_scroll.set_child(Some(&chips_row));
    chips_scroll.set_hexpand(true);
    let chips_wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    chips_wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let adjustment = chips_scroll.hadjustment();
    chips_wheel.connect_scroll(move |_, dx, dy| {
        let delta = if dx.abs() > dy.abs() { dx } else { dy };
        let maximum = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
        if delta == 0.0 || maximum <= adjustment.lower() { return glib::Propagation::Proceed; }
        adjustment.set_value((adjustment.value() + delta * 48.0).clamp(adjustment.lower(), maximum));
        glib::Propagation::Stop
    });
    chips_scroll.add_controller(chips_wheel);
    let filter_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    filter_row.set_margin_top(8);
    filter_row.append(&chips_scroll);
    header.append(&filter_row);
    panel.append(&header);

    // Body: the rows and the preview, or an invitation to type.
    let body = gtk::Stack::new();
    body.set_transition_type(gtk::StackTransitionType::Crossfade);
    body.set_transition_duration(ANIMATION_MILLIS);
    body.set_vexpand(true);
    body.set_hexpand(true);

    let results = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    results.set_hexpand(true);
    results.set_vexpand(true);

    let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
    left.set_width_request(if compact { 140 } else { 360 });
    left.set_vexpand(true);
    image_faces.add_strip(&left);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_activate_on_single_click(false);
    list.add_css_class("results");

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_child(Some(&list));
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_hexpand(true);
    scroller.set_margin_top(6);
    scroller.set_margin_bottom(4);
    scroller.set_margin_start(8);
    scroller.set_margin_end(6);
    scroller.add_css_class("results-scroll");
    left.append(&scroller);

    results.append(&left);

    let divider = gtk::Box::new(gtk::Orientation::Vertical, 0);
    divider.set_width_request(1);
    divider.set_vexpand(true);
    divider.add_css_class("divider");
    results.append(&divider);

    let preview = gtk::Box::new(gtk::Orientation::Vertical, 0);
    preview.set_hexpand(true);
    preview.set_margin_top(6);
    preview.set_margin_bottom(6);
    preview.set_margin_start(18);
    preview.set_margin_end(18);
    preview.add_css_class("preview");

    let preview_scroll = gtk::ScrolledWindow::new();
    preview_scroll.set_child(Some(&preview));
    preview_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    preview_scroll.set_vexpand(true);
    preview_scroll.set_hexpand(true);
    preview_scroll.add_css_class("preview-scroll");
    let preview_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    preview_column.set_hexpand(true);
    preview_column.set_vexpand(true);
    preview_column.append(&preview_scroll);
    let preview_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    preview_actions.set_margin_start(18);
    preview_actions.set_margin_end(18);
    preview_actions.set_margin_top(6);
    preview_actions.set_margin_bottom(8);
    preview_column.append(&preview_actions);
    results.append(&preview_column);
    if localization::rtl() { results.reorder_child_after(&preview_column, None::<&gtk::Widget>); }

    body.add_named(&results, Some("results"));
    image_faces.add_page(&body);

    let (empty, empty_subtitle, empty_examples) = build_empty_view(&entry, compact);
    body.add_named(&empty, Some("empty"));
    body.set_visible_child_name("empty");
    let lower = gtk::Box::new(gtk::Orientation::Vertical, 0);
    lower.set_vexpand(true);
    lower.append(&body);

    // Footer: how many answers, and what the keys do.
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.add_css_class("footer");

    let version = gtk::Label::new(Some(BUILD_ID));
    version.set_use_markup(false);
    version.set_xalign(0.0);
    version.add_css_class("footer-version");
    version.set_tooltip_text(Some(&format!("Snapx {} at commit {}", env!("CARGO_PKG_VERSION"), env!("SNAPX_COMMIT"))));
    footer.append(&version);

    let count = gtk::Label::new(Some(localization::tr("type")));
    count.set_use_markup(false);
    count.set_xalign(0.0);
    count.set_hexpand(true);
    count.set_ellipsize(gtk::pango::EllipsizeMode::End);
    count.add_css_class("footer-count");
    footer.append(&count);

    let hint = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    hint.add_css_class("footer-hint");
    update_footer_shortcuts(&hint, compact);
    footer.append(&hint);
    lower.append(&footer);
    panel.append(&lower);

    let panel_motion = motion::Motion::new(&panel, &lower);
    window.set_child(Some(&panel_motion));

    let (sender, receiver) = mpsc::channel();
    let (reply_wake, reply_notifications) = reply_wake::Wake::channel();
    // Only explicit reminder records can generate notifications. Past reminders are never replayed at startup.
    std::thread::spawn(|| {
        let dir = snapx_app::quick::reminders::directory();
        let mut scheduler = snapx_app::quick::reminders::Scheduler::new(chrono::Utc::now());
        loop {
            if let Err(error) = scheduler.poll(&dir, chrono::Utc::now(), |reminder| {
                notify_reminder(&reminder.title).map_err(anyhow::Error::msg)
            }) { eprintln!("Reminder scan failed: {error:#}"); }
            std::thread::sleep(Duration::from_secs(10));
        }
    });
    let ui = Rc::new(Ui {
        window: window.clone(),
        language_bindings: RefCell::new(Default::default()),
        theme_draft: RefCell::new(None),
        backdrop_blur: Cell::new(theme::supports_backdrop(&WidgetExt::display(&window))),
        previous_window: RefCell::new(None),
        file_buffer: RefCell::new(file_buffer::FileBuffer::default()),
        picker_recents: RefCell::new(snapx_app::quick::symbols::Recents::default()),
        workers: workers.clone(),
        index_supervisor: workers.index(),
        face_scanner: workers.face_scanner(),
        indexed_generation: Cell::new(0),
        name_cache: RefCell::new(Default::default()),
        compact: Cell::new(compact),
        layout_size: Cell::new((width, height)),
        result_column: left,
        chips_row,
        extension_scan:RefCell::new(Default::default()),
        extension_sync:Cell::new(false),
        file_filter_draft: RefCell::new(Default::default()),
        file_filters: RefCell::new(Default::default()),
        active_file_filters,
        document_menu,
        document_menu_label,
        document_extension_list: extension_list,
        document_empty_extensions,
        document_checks: RefCell::new(Vec::new()),
        image_query_bar,
        image_query_picture,
        image_query_label,
        image_query_request: Cell::new(0),
        image_faces,
        empty_subtitle,
        empty_examples,
        hint,
        panel_motion: panel_motion.clone(),
        entry: entry.clone(),
        list: list.clone(),
        scroller: scroller.clone(),
        body: body.clone(),
        preview: preview.clone(),
        preview_actions,
        preview_shortcuts: shortcuts::Controls::default(),
        result_shortcuts: shortcuts::Controls::default(),
        file_menu: RefCell::new(None),
        file_actions: RefCell::new(None),
        media_slot: RefCell::new(None),
        media_preview: RefCell::new(None),
        image_details: RefCell::new(None),
        face_boxes: RefCell::new(None),
        preview_generation: Cell::new(0),
        preview_cancel: RefCell::new(preview_cancel::Cancel::default()),
        preview_key: RefCell::new(String::new()),
        highlight_pending: RefCell::new(Default::default()),
        stock_view: Cell::new(snapx_app::quick::stocks::View::Day),
        stock_symbol: RefCell::new(String::new()),
        row_positions: RefCell::new(Vec::new()),
        row_cache: RefCell::new(Default::default()),
        spinner: spinner.clone(),
        status: status.clone(),
        count: count.clone(),
        chips: RefCell::new(chips),
        history: RefCell::new(snapx_app::quick::history::History::load_default()),
        history_counted: Cell::new(false),
        completion,
        integration: launcher.integration().cloned().unwrap_or_else(snapx_app::quick::integration::detect),
        launcher,
        omarchy_pending: Cell::new(false),
        state: RefCell::new(State::default()),
        settings_snapshot: RefCell::new(query_session::snapshot()),
        provider_context: RefCell::new(None),
        note_work: RefCell::new(None),
        previews: RefCell::new(receiver),
        preview_sender: reply_wake::Sender::new(sender, reply_wake.clone()),
        reply_wake,
    });
    let weak = Rc::downgrade(&ui);
    let refresh_theme = move || {
        if let Some(ui) = weak.upgrade() { apply_appearance(&ui); }
    };
    appearance::watch_system(&window, refresh_theme.clone());
    omarchy_colors::watch(&window, refresh_theme);
    apply_appearance(&ui);
    #[cfg(target_os = "macos")]
    {
        // Accessibility display changes arrive outside GTK's settings signals.
        // A weak, one-second check also covers hidden panels without keeping
        // a frame-clock callback (and the GPU) awake while the app is idle.
        let weak = Rc::downgrade(&ui);
        glib::timeout_add_seconds_local(1, move || {
            let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
            refresh_backdrop(&ui);
            glib::ControlFlow::Continue
        });
    }
    reply_wake::attach(&ui, reply_notifications);
    let filter_error=filter_controls::append_editor(&ui,&document_choices,&filter_footer,&document_popover,&filter_shortcuts);
    filter_controls::fit_sheet(&ui,&document_popover,&filter_scroll,&filter_footer,&filter_title,&filter_error);
    typography::apply_tree(&document_popover);
    {let weak=Rc::downgrade(&ui);document_popover.connect_visible_notify(move|popover|{if popover.is_visible(){if let Some(ui)=weak.upgrade(){extension_controls::request(&ui,true);}}});}
    let configuring = ui.clone();
    settings_button.connect_clicked(move |_| show_settings(&configuring));
    let help_parent = window.clone();
    let help_size = ui.layout_size.get();
    help_button.connect_clicked(move |_| help_ui::show(help_parent.upcast_ref(), help_size));
    ui.image_faces.connect(&ui);
    let choose_ui = Rc::downgrade(&ui);
    choose_image.connect_clicked(move |_| {
        if let Some(ui) = choose_ui.upgrade() { choose_query_image(&ui); }
    });
    let clearing_picture = ui.clone();
    clear_image.connect_clicked(move |_| {
        if clear_query_image(&clearing_picture) {
            refresh(&clearing_picture);
        }
    });
    let close_ui = Rc::downgrade(&ui);
    window.connect_close_request(move |_| {
        if let Some(ui) = close_ui.upgrade() { dismiss_panel(&ui); }
        glib::Propagation::Stop
    });
    let hide_ui = Rc::downgrade(&ui);
    window.connect_hide(move |_| {
        if let Some(ui) = hide_ui.upgrade() {
            if ui.history_counted.replace(false) { remember_query(&ui); }
            else { remember_history_visit(&ui); }
            clear_preview(&ui);
            clear_query_image(&ui);
            schedule_release(&ui);
        }
    });

    // The chips: one selected at a time, and every file answer narrowed to it.
    for (filter, chip) in ui.chips.borrow().iter() {
        let filter = *filter;
        let chip = chip.clone();
        let chosen = ui.clone();
        chip.connect_clicked(move |button| {
            button.set_active(true);
            apply_filter(&chosen, filter);
            chosen.entry.grab_focus();
        });
    }

    let clear_panel = Rc::downgrade(&ui);
    clear_extensions.connect_clicked(move |_| {
        let Some(panel) = clear_panel.upgrade() else { return };
        let checks: Vec<_> = panel.document_checks.borrow().iter().map(|(_, check)| check.clone()).collect();
        // Clear hidden selections as well as visible checkboxes, with one refresh.
        panel.state.borrow_mut().document_extensions.clear();
        for check in checks { check.set_active(false); }
        panel.document_menu_label.set_label("All extensions");
        refresh(&panel);
    });

    let typing = ui.clone();
    entry.connect_changed(move |_| { typing.history_counted.set(false); refresh(&typing); });

    let submitted = ui.clone();
    entry.connect_activate(move |_| {
        if image_faces::active(&submitted) {
            image_faces::focus_first(&submitted);
        } else {
            activate_selected(&submitted, false);
        }
    });

    // The keys the mouse shares: move, open, reveal, copy, dismiss.
    let keys = gtk::EventControllerKey::new();
    keys.set_name(Some("snapx-launcher-shortcuts"));
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let keyboard = ui.clone();
    keys.connect_key_pressed(move |controller, key, code, modifiers| {
        let key = shortcuts::accelerator_key(controller, key, code);
        handle_launcher_shortcut(&keyboard, &launcher_shortcuts, key, modifiers).into()
    });
    window.add_controller(keys);

    let replies = ui.clone();
    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
        poll(&replies);
        let stock_query = replies
            .launcher
            .stock_query(&replies.entry.text())
            .is_some_and(|parsed| {
                parsed.is_ok_and(|query| {
                    query.instrument.kind == snapx_app::quick::stocks::InstrumentKind::Commodity
                })
            });
        if replies.launcher.poll_apps() && replies.window.is_visible() { refresh(&replies); }
        if replies.window.is_visible() && replies.launcher.poll_catalog() { refresh(&replies); }
        if replies.launcher.poll_rates()
            && (snapx_app::quick::units::wants_rates(&replies.entry.text()) || stock_query)
        {
            // The preview key is the row text. A refresh that returns the same rate and provider timestamp leaves it
            // unchanged, so the cached preview would keep the disabled "Updating…" button and hide a failure note.
            replies.preview_key.borrow_mut().clear();
            refresh(&replies);
        }
        if replies.launcher.poll_history_backfill() && snapx_app::quick::units::wants_rates(&replies.entry.text()) {
            replies.preview_key.borrow_mut().clear();
            refresh(&replies);
        }
        if replies.launcher.poll_stocks() && snapx_app::quick::stocks::parse_query(&replies.entry.text()).is_some() {
            replies.preview_key.borrow_mut().clear();
            refresh(&replies);
        }
        glib::ControlFlow::Continue
    });
    // The desktop's own app catalog tells us when packages change; no polling timer.
    let installed = ui.clone();
    gtk4::gio::AppInfoMonitor::get().connect_changed(move |_| {
        if installed.window.is_visible() && installed.launcher.rescan_apps() {
            refresh(&installed);
        }
    });

    // Keep the displayed time current while the panel remains open.
    let clock = ui.clone();
    let mut minute = chrono::Utc::now().timestamp().div_euclid(60);
    glib::timeout_add_seconds_local(1, move || {
        let current = chrono::Utc::now().timestamp().div_euclid(60);
        if current != minute {
            minute = current;
            if clock.window.is_visible() && snapx_app::quick::city_time::mode_query(&clock.entry.text()).is_some() {
                refresh(&clock);
            }
        }
        glib::ControlFlow::Continue
    });

    *ui.language_bindings.borrow_mut() = ui_language::Bindings::capture(&ui);
    ui.language_bindings.borrow().apply();
    settings_ui::localize_toolkit_controls(ui.window.upcast_ref());
    ui
}

