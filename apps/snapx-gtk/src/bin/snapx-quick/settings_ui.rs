//! Settings windows and indexing controls.
use super::*;
use shortcuts::{Controls, DISMISS, SAVE};

pub(super) struct FolderIndexJob {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) lines: Receiver<String>,
    pub(super) warning: Option<String>,
    pub(super) stopping: bool,
    pub(super) saw_idle: bool,
    pub(super) saw_exit: bool,
    // Released only after Drop has killed/reaped the child, even if the UI is destroyed.
    manual: Option<index_supervisor::ManualPass>,
}
impl Drop for FolderIndexJob {
    fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }
}

pub(super) fn show_folder_settings(ui: &Rc<Ui>, parent: &gtk::Window, initial_tab: u32, start_now: bool) {
    let initial = folder_settings::read(&paths::settings_file());
    let dialog = gtk::Window::builder().title(crate::localization::text("Search folders and indexing")).transient_for(parent).modal(true)
        .default_width(540.min(ui.layout_size.get().0)).default_height(440.min(ui.layout_size.get().1)).build();
    let keys = Controls::attach(&dialog);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(12); content.set_margin_bottom(12); content.set_margin_start(12); content.set_margin_end(12);
    let note = gtk::Label::new(Some(crate::localization::text("One absolute or ~/ path per line; extensions without dots. Manual indexing ignores battery policy. Neither mode prunes removed roots.")));
    note.set_wrap(true); note.set_xalign(0.0); content.append(&note);
    let notebook = gtk::Notebook::new(); notebook.set_vexpand(true); notebook.set_scrollable(true);
    let mut buffers = Vec::new();
    for (key, title) in folder_settings::FIELDS.iter().zip(["Folders", "Skip folders", "Skip types", "Code folders", "Skip code"]) {
        let view = gtk::TextView::new(); view.set_wrap_mode(gtk::WrapMode::None);
        let buffer = view.buffer();
        if let Ok(settings) = &initial {
            let text = settings.get(*key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default();
            buffer.set_text(&text);
        }
        buffers.push(buffer);
        let scroll = gtk::ScrolledWindow::new(); scroll.set_vexpand(true); scroll.set_min_content_height(65); scroll.set_child(Some(&view));
        let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        page.append(&scroll);
        if *key != "excluded_types" {
            let add = gtk::Button::with_label(crate::localization::text("Add folders…"));
            add.set_halign(gtk::Align::Start);
            let parent = dialog.clone(); let target = view.clone();
            add.connect_clicked(move |_| folder_picker::show(&parent, &target));
            page.append(&add);
        }
        notebook.append_page(&page, Some(&gtk::Label::new(Some(crate::localization::text(title)))));
    }
    notebook.set_current_page(Some(initial_tab));
    content.append(&notebook);
    let auto = gtk::CheckButton::with_label(crate::localization::text("Watch folders and index automatically (save to apply)"));
    auto.set_active(initial.as_ref().ok().and_then(|v| v.get("launcher_auto_index")).and_then(Value::as_bool).unwrap_or(false));
    auto.set_tooltip_text(Some(crate::localization::text("Runs while Snapx is open and respects saved battery and power-saver settings")));
    auto.set_sensitive(initial.is_ok()); content.append(&auto);
    let battery = gtk::CheckButton::with_label(crate::localization::text("Allow automatic indexing on battery"));
    battery.set_active(initial.as_ref().ok().and_then(|v| v.get("index_on_battery")).and_then(Value::as_bool).unwrap_or(true));
    battery.set_sensitive(initial.is_ok());
    let saver = gtk::CheckButton::with_label(crate::localization::text("Allow automatic indexing in power saver"));
    saver.set_active(initial.as_ref().ok().and_then(|v| v.get("index_on_power_saver")).and_then(Value::as_bool).unwrap_or(false));
    saver.set_sensitive(initial.is_ok());
    let power_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    power_page.append(&battery); power_page.append(&saver);
    notebook.append_page(&power_page, Some(&gtk::Label::new(Some(crate::localization::text("Power")))));
    let auto_status = gtk::Label::new(None); auto_status.set_xalign(0.0); auto_status.set_wrap(true); content.append(&auto_status);
    {
        let state = ui.index_supervisor.status.clone(); let weak = dialog.downgrade();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) { return glib::ControlFlow::Break; }
            if let Ok(text) = state.lock() { auto_status.set_text(&text); }
            glib::ControlFlow::Continue
        });
    }
    let status = gtk::Label::new(None); status.set_wrap(true); status.set_xalign(0.0);
    status.set_text(initial.as_ref().err().map(String::as_str).unwrap_or(crate::localization::text("Ready — no automatic folder monitoring")));
    content.append(&status);
    let buttons = shortcuts::action_flow();
    let save = keys.button(SAVE, crate::localization::text("Save"));
    let index = gtk::Button::with_label(crate::localization::text("Save and index now"));
    let stop = gtk::Button::with_label(crate::localization::text("Stop"));
    let close = keys.button(DISMISS, crate::localization::text("Close"));
    stop.set_sensitive(false);
    save.set_sensitive(initial.is_ok()); index.set_sensitive(initial.is_ok());
    for button in [&save, &index, &stop, &close] { buttons.insert(button, -1); }
    content.append(&buttons);
    dialog.set_child(Some(&content));

    let save_settings: Rc<dyn Fn() -> Option<Value>> = {
        let status = status.clone(); let panel = ui.clone(); let auto = auto.clone(); let battery = battery.clone(); let saver = saver.clone();
        Rc::new(move || {
            let values: Vec<String> = buffers.iter().map(|b| b.text(&b.start_iter(), &b.end_iter(), false).to_string()).collect();
            let mut changes = match folder_settings::parse([&values[0], &values[1], &values[2], &values[3], &values[4]]) {
                Ok(changes) => changes, Err(error) => { status.set_text(&error); return None; }
            };
            changes.insert("launcher_auto_index".into(), Value::Bool(auto.is_active()));
            changes.insert("index_on_battery".into(), Value::Bool(battery.is_active()));
            changes.insert("index_on_power_saver".into(), Value::Bool(saver.is_active()));
            if let Err(error) = settings_store::update(&paths::settings_file(), changes) {
                status.set_text(&crate::localization::format!("Could not save folders: {error}", error = error)); return None;
            }
            let settings = match folder_settings::read(&paths::settings_file()) {
                Ok(settings) => settings, Err(error) => { status.set_text(&error); return None; }
            };
            refresh(&panel);
            status.set_text(crate::localization::text(if auto.is_active() { "Saved. Automatic monitoring will start when power policy permits." } else { "Saved. Automatic monitoring is off." }));
            Some(settings)
        })
    };
    { let save_settings = save_settings.clone(); save.connect_clicked(move |_| { save_settings(); }); }
    let job = Rc::new(RefCell::new(None::<FolderIndexJob>));
    {
        let job = job.clone(); let save_settings = save_settings.clone(); let status = status.clone();
        let save = save.clone(); let index_button = index.clone(); let stop = stop.clone(); let panel = ui.clone(); let auto = auto.clone();
        index.connect_clicked(move |_| {
            if job.borrow().is_some() { return; }
            if auto.is_active() { status.set_text(crate::localization::text("Turn off automatic indexing and save before starting a manual pass.")); return; }
            let Some(settings) = save_settings() else { return };
            let args = match folder_settings::args(&settings, &query_session::snapshot().index()) {
                Ok(args) => args, Err(error) => { status.set_text(&error); return; }
            };
            let mut command = Command::new(snapx_program());
            command.args(args)
                .env("SNAPX_EMBED_PARALLEL", settings.get("embedding_parallel_requests").and_then(Value::as_u64).unwrap_or(snapx::http_embed::DEFAULT_PARALLEL_REQUESTS as u64).clamp(1, snapx::http_embed::MAX_PARALLEL_REQUESTS as u64).to_string())
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(index_log());
            embedding_settings::Embedding::from_settings(&settings).apply(&mut command);
            snapx::spawn_guard::configure(&mut command, std::process::id(), false);
            let child = command.spawn();
            let mut child = match child { Ok(child) => child, Err(error) => { status.set_text(&crate::localization::format!("Could not start indexing: {error}", error = error)); return; } };
            let Some(stdin) = child.stdin.take() else { let _ = child.kill(); let _ = child.wait(); status.set_text(crate::localization::text("Indexing input unavailable")); return };
            let Some(stdout) = child.stdout.take() else { let _ = child.kill(); let _ = child.wait(); status.set_text(crate::localization::text("Indexing output unavailable")); return };
            let (sender, lines) = mpsc::channel();
            std::thread::spawn(move || { for line in BufReader::new(stdout).lines().map_while(Result::ok) { if sender.send(line).is_err() { break; } } });
            *job.borrow_mut() = Some(FolderIndexJob { child, stdin, lines, warning: None, stopping: false, saw_idle: false, saw_exit: false, manual: None });
            save.set_sensitive(false); index_button.set_sensitive(false); stop.set_sensitive(true);
            status.set_text(crate::localization::text("Indexing started…"));
            let job = job.clone(); let status = status.clone(); let save = save.clone(); let index = index_button.clone(); let stop = stop.clone(); let panel = panel.clone();
            glib::timeout_add_local(Duration::from_millis(100), move || {
                let mut slot = job.borrow_mut();
                let Some(running) = slot.as_mut() else { return glib::ControlFlow::Break };
                let mut output_done = false;
                for _ in 0..100 {
                    let line = match running.lines.try_recv() {
                        Ok(line) => line,
                        Err(TryRecvError::Disconnected) => { output_done = true; break; },
                        Err(TryRecvError::Empty) => break,
                    };
                    let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Ok(mut tracker) = panel.index_supervisor.activity.lock() { tracker.event(&event); }
                    match event.get("event").and_then(Value::as_str).unwrap_or("") {
                        "error" | "incomplete_scan" => { let message = event.get("message").and_then(Value::as_str).unwrap_or("Indexing failed").to_string(); running.warning = Some(message.clone()); status.set_text(&message); }
                        "notes" => { let message = event.get("message").and_then(Value::as_str).unwrap_or(crate::localization::text("Joplin notes could not be read")).to_string(); running.warning = Some(message.clone()); status.set_text(&message); }
                        "missing" | "waiting" => { let message = crate::localization::format!("Indexing needs attention: {}", event); running.warning = Some(message.clone()); status.set_text(&message); }
                        "file_progress" if running.warning.is_none() => { let path = event.get("path").and_then(Value::as_str).unwrap_or(""); if !path.is_empty() { status.set_text(&format!("Indexing: {path}", path = path)); } }
                        "sync" if running.warning.is_none() => status.set_text(crate::localization::text("Scanning folders…")),
                        "idle" => { running.saw_idle = true; if running.warning.is_none() { status.set_text(crate::localization::text("Finishing indexing…")); } }
                        "exit" => running.saw_exit = true,
                        _ => {}
                    }
                }
                match running.child.try_wait() {
                    Ok(Some(exit)) if output_done => {
                        let warning = running.warning.clone();
                        let stopping = running.stopping;
                        let complete = running.saw_idle && running.saw_exit;
                        *slot = None; drop(slot);
                        if let Ok(mut tracker) = panel.index_supervisor.activity.lock() { tracker.finish(); }
                        if stopping { status.set_text(crate::localization::text("Indexing stopped")); }
                        else if let Some(error) = warning { status.set_text(&error); }
                        else if exit.success() && complete { status.set_text(crate::localization::text("Indexing complete; no automatic monitoring")); }
                        else if exit.success() { status.set_text(crate::localization::text("Indexing stopped without a completion report")); }
                        else { status.set_text(&crate::localization::format!("Indexing process failed: {exit}", exit = exit)); }
                        save.set_sensitive(true); index.set_sensitive(true); stop.set_sensitive(false);
                        panel.workers.with_serve(|search| {
                            let _ = writeln!(search.stdin, "{{\"id\":0,\"op\":\"reload\"}}").and_then(|()| search.stdin.flush());
                        });
                        refresh(&panel);
                        glib::ControlFlow::Break
                    }
                    Err(error) => { if let Ok(mut tracker) = panel.index_supervisor.activity.lock() { tracker.finish(); } status.set_text(&crate::localization::format!("Indexing process error: {error}", error = error)); *slot = None; save.set_sensitive(true); index.set_sensitive(true); stop.set_sensitive(false); glib::ControlFlow::Break }
                    Ok(Some(_)) => glib::ControlFlow::Continue,
                    Ok(None) => glib::ControlFlow::Continue,
                }
            });
        });
    }
    {
        let job = job.clone(); let status = status.clone(); let stop_button = stop.clone();
        stop.connect_clicked(move |_| {
            let pid = if let Some(running) = job.borrow_mut().as_mut() {
                running.stopping = true;
                let _ = writeln!(running.stdin, "stop").and_then(|()| running.stdin.flush());
                Some(running.child.id())
            } else { None };
            stop_button.set_sensitive(false); status.set_text(crate::localization::text("Stopping indexing…"));
            let job = job.clone();
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                if let Some(running) = job.borrow_mut().as_mut() {
                    if Some(running.child.id()) == pid { let _ = running.child.kill(); }
                }
            });
        });
    }
    { let weak = dialog.downgrade(); close.connect_clicked(move |_| { if let Some(dialog) = weak.upgrade() { dialog.close(); } }); }
    { let job = job.clone(); let activity = ui.index_supervisor.activity.clone(); dialog.connect_close_request(move |_| {
        if job.borrow_mut().take().is_some() { if let Ok(mut tracker) = activity.lock() { tracker.finish(); } }
        glib::Propagation::Proceed
    }); }
    dialog.present();
    if start_now { index.emit_clicked(); }
}

thread_local! {
    // A strong reference: a window nobody owns is finalized (and destroyed) as soon as the compositor unmaps it,
    // for example when another workspace is shown.
    pub(super) static SETTINGS_WINDOW: RefCell<Option<gtk::Window>> = const { RefCell::new(None) };
}

fn embedding_parallel_control() -> gtk::SpinButton {
    let control = gtk::SpinButton::with_range(1.0, snapx::http_embed::MAX_PARALLEL_REQUESTS as f64, 1.0);
    control.set_numeric(true);
    control
}

pub(super) fn show_settings(ui: &Rc<Ui>) {
    // A closed window belongs to the application and is hidden rather than destroyed, so the visible flag stays set:
    // reuse it only while it is mapped, and drop a closed one so the next window starts from the current settings.
    let existing = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().filter(|window| window.is_mapped()).cloned());
    if let Some(window) = existing { window.present(); return; }
    SETTINGS_WINDOW.with(|slot| slot.borrow_mut().take());
    let settings = read_settings();
    let mut builder = gtk::Window::builder().title(localization::tr("settings"))
        .default_width(760.min(ui.layout_size.get().0)).default_height(680.min(ui.layout_size.get().1));
    if ui.window.is_visible() {
        builder = builder.transient_for(&ui.window).modal(true);
    } else if let Some(app) = ui.window.application() {
        // An unmapped Wayland parent must not prevent an independently opened settings window.
        builder = builder.application(&app);
    }
    let dialog = builder.build();
    dialog.add_css_class("snapx-settings-dialog");
    #[cfg(target_os = "macos")]
    macos_backdrop::install(&dialog, &dialog, 12.0);
    let keys = Controls::attach(&dialog);
    let titlebar = gtk::HeaderBar::new();
    titlebar.add_css_class("snapx-settings-header");
    titlebar.set_show_title_buttons(false);
    let title = gtk::Label::new(Some(localization::tr("settings")));
    title.add_css_class("title");
    titlebar.set_title_widget(Some(&title));
    let close_button = gtk::Button::from_icon_name("window-close-symbolic");
    close_button.add_css_class("snapx-settings-close");
    close_button.set_valign(gtk::Align::Center);
    close_button.set_tooltip_text(Some(localization::tr("close")));
    shortcuts::set_accessible_label(&close_button, localization::tr("close"));
    let close_window = dialog.downgrade();
    close_button.connect_clicked(move |_| { if let Some(window) = close_window.upgrade() { window.close(); } });
    titlebar.pack_end(&close_button);
    dialog.set_titlebar(Some(&titlebar));
    SETTINGS_WINDOW.with(|slot| *slot.borrow_mut() = Some(dialog.clone()));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("snapx-settings-window");
    content.set_direction(if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
    let pages = gtk::Stack::new();
    pages.set_hexpand(true); pages.set_vexpand(true);
    pages.set_hhomogeneous(false);
    pages.set_transition_type(gtk::StackTransitionType::Crossfade);
    let general = settings_page();
    let theme = settings_theme::build(
        appearance::Preferences::from_settings(&settings),
        typography::Typography::from_settings(&settings),
    );
    let theme_draft = Rc::downgrade(&theme.controls);
    let weak = Rc::downgrade(ui);
    theme.controls.connect_changed(move || {
        if let Some(ui) = weak.upgrade() { apply_appearance(&ui); }
    });
    let end_theme_preview = {
        let weak = Rc::downgrade(ui);
        let theme_draft = theme_draft.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let active = ui.theme_draft.borrow().as_ref().is_some_and(|draft| draft.ptr_eq(&theme_draft));
            if active {
                ui.theme_draft.borrow_mut().take();
                apply_appearance(&ui);
            }
        }
    };
    {
        let end_theme_preview = end_theme_preview.clone();
        dialog.connect_destroy(move |window| {
            end_theme_preview();
            SETTINGS_WINDOW.with(|slot| {
                if slot.borrow().as_ref() == Some(window) {
                    slot.borrow_mut().take();
                }
            });
        });
    }
    let containers = settings_page();
    let folders = settings_page();
    let faces = settings_faces::build(&dialog, ui);
    let face_draft = faces.draft.clone();
    let notes = settings_page();
    let remote_cloud = settings_microsoft::cloud(&settings);
    let indexing = settings_page();
    let code = settings_page();
    let database = settings_database::build(ui, &dialog);
    let backup = settings_backup::build(ui, &dialog);
    let ocr = settings_ocr::build(&settings);
    let launcher_settings = settings_launcher::build(&settings);
    let parallel = embedding_parallel_control();
    parallel.set_widget_name("embedding-parallel-requests");
    parallel.set_value(settings.get("embedding_parallel_requests").and_then(Value::as_u64).unwrap_or(snapx::http_embed::DEFAULT_PARALLEL_REQUESTS as u64).clamp(1, snapx::http_embed::MAX_PARALLEL_REQUESTS as u64) as f64);
    parallel.set_halign(gtk::Align::Start);
    parallel.set_tooltip_text(Some(crate::localization::text("Maximum simultaneous requests to an HTTP embedding server. Save to apply after the current indexing batch.")));
    let embedding = settings_embedding::build(&dialog, &settings, &parallel);
    let decision = settings_decision::build(&dialog, &settings);
    let search_engine = search_engine_page(&embedding.root, &decision.root);
    let clipboard = settings_page();
    let diagnostics = diagnostics_ui::build();
    let mcp = settings_mcp::build(&dialog, &pages);
    for (page, name) in [
        (&general,"general"), (&theme.root,"theme"), (&search_engine,"search_engine"),
        (&launcher_settings.root,"launcher"), (&mcp,"mcp"), (&folders,"folders"),
        (&ocr.root,"ocr"), (&faces.settings,"face-indexing"), (&faces.people,"people"),
        (&notes,"notes"), (&remote_cloud.root,"remote_cloud"),
        (&indexing,"indexing"), (&code,"code"), (&database.root,"database"),
        (&backup,"backup"), (&clipboard,"history"), (&containers,"containers"), (&diagnostics,"doctor"),
    ] { settings_navigation::mount(&pages, name, page); }
    let maps = settings_page();
    maps.append(&settings_maps::build(&dialog));
    settings_navigation::mount(&pages, "maps", &maps);
    {
        let refresh = faces.refresh_people.clone();
        pages.connect_visible_child_name_notify(move |pages| {
            if pages.visible_child_name().as_deref() == Some("people") { refresh(); }
        });
    }
    let sidebar = settings_navigation::sidebar(Some(&pages));
    sidebar.select_row(sidebar.row_at_index(0).as_ref());
    {
        let pages = pages.downgrade();
        sidebar.connect_row_selected(move |_, row| {
            if let (Some(pages), Some(row)) = (pages.upgrade(), row) { pages.set_visible_child_name(&row.widget_name()); }
        });
    }
    {
        let sidebar = sidebar.downgrade();
        pages.connect_visible_child_name_notify(move |pages| {
            if let (Some(sidebar), Some(name)) = (sidebar.upgrade(), pages.visible_child_name()) {
                let mut child = sidebar.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    if let Ok(row) = widget.downcast::<gtk::ListBoxRow>() {
                        if row.widget_name() == name { sidebar.select_row(Some(&row)); break; }
                    }
                }
            }
        });
    }
    let sidebar_scroll = gtk::ScrolledWindow::new();
    sidebar_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    sidebar_scroll.set_child(Some(&sidebar));
    sidebar_scroll.add_css_class("snapx-settings-navigation");
    let main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    main.set_vexpand(true);
    // Keep the toplevel LTR for X11 placement, but explicitly mirror navigation.
    main.append(&sidebar_scroll);
    let separator = gtk::Separator::new(gtk::Orientation::Vertical);
    main.append(&separator);
    main.append(&pages);
    if localization::rtl() {
        main.reorder_child_after(&pages, None::<&gtk::Widget>);
        main.reorder_child_after(&separator, Some(&pages));
    }
    content.append(&main);
    // The database page reads its numbers on show and stays current while it is the visible page.
    {
        let refresh_database = database.refresh.clone();
        let pages = pages.clone();
        pages.connect_visible_child_name_notify(move |pages| {
            if pages.visible_child_name().as_deref() == Some("database") { refresh_database(); }
        });
    }
    {
        let refresh_database = database.refresh.clone();
        let pages = pages.clone();
        let weak = dialog.downgrade();
        glib::timeout_add_local(Duration::from_secs(3), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) { return glib::ControlFlow::Break; }
            if pages.visible_child_name().as_deref() == Some("database") { refresh_database(); }
            glib::ControlFlow::Continue
        });
    }
    let css = gtk::CssProvider::new();
    css.load_from_data(".snapx-index-dashboard { background: @sx_field; border: 1px solid alpha(@sx_ink, 0.08); border-radius: 12px; padding: 16px; } .snapx-index-total { font-size: 1.5em; font-weight: bold; } .snapx-settings-sidebar { padding: 12px 8px; } .snapx-settings-sidebar row { border-radius: 8px; padding: 9px 12px; margin-bottom: 2px; } .snapx-sidebar-section { padding: 2px 8px 0; } .snapx-sidebar-section separator { background: alpha(@sx_ink, 0.12); margin: 9px 0 6px; min-height: 1px; } .snapx-sidebar-section-label { color: @sx_muted; font-size: 0.78em; font-weight: 700; padding: 7px 4px 5px; } .snapx-settings-footer { padding: 12px 20px; border-top: 1px solid alpha(@sx_ink, 0.10); }");
    let display = gtk::prelude::WidgetExt::display(&dialog);
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    dialog.connect_destroy(move |_| gtk::style_context_remove_provider_for_display(&display, &css));
    settings_heading(&containers, "Containers", "Enable container search and choose the shell used inside containers.");
    let container_group = settings_group(&containers);
    let docker_enabled = gtk::Switch::new();
    docker_enabled.set_active(settings.get("containers_docker_enabled").and_then(Value::as_bool).unwrap_or(false));
    settings_control(&container_group, "Docker integration", &docker_enabled);
    let podman_enabled = gtk::Switch::new();
    podman_enabled.set_active(settings.get("containers_podman_enabled").and_then(Value::as_bool).unwrap_or(false));
    settings_control(&container_group, "Podman integration", &podman_enabled);
    let saved_shell = settings.get("containers_shell").and_then(Value::as_str).unwrap_or("sh");
    let shell_choice = gtk::DropDown::from_strings(&["sh", "bash", "Custom…"].map(crate::localization::text));
    shell_choice.set_selected(match saved_shell { "sh" => 0, "bash" => 1, _ => 2 });
    settings_control(&container_group, "Container shell", &shell_choice);
    let container_shell = gtk::Entry::new();
    container_shell.set_placeholder_text(Some(crate::localization::text("Executable name or path")));
    container_shell.set_text(crate::localization::text(if shell_choice.selected() == 2 { saved_shell } else { "" }));
    container_shell.set_sensitive(shell_choice.selected() == 2);
    { let container_shell = container_shell.clone(); shell_choice.connect_selected_notify(move |choice| container_shell.set_sensitive(choice.selected() == 2)); }
    settings_control(&container_group, "Custom shell", &container_shell);
    let container_note = gtk::Label::new(Some(crate::localization::text("Search with docker: or dk: and podman: or pd:. The shell must exist inside the container.")));
    container_note.set_wrap(true); container_note.set_max_width_chars(55); container_note.set_xalign(0.0); container_note.add_css_class("dim-label");
    containers.append(&container_note);
    settings_heading(&general, localization::tr("welcome_setup"), localization::tr("welcome_setup_description"));
    let setup_button = gtk::Button::with_label(localization::tr("run_setup"));
    setup_button.set_widget_name("run-setup-wizard");
    setup_button.set_halign(gtk::Align::Start);
    general.append(&setup_button);
    let resume_setup_button = gtk::Button::with_label(localization::tr("resume_downloads"));
    resume_setup_button.set_widget_name("resume-setup-downloads");
    resume_setup_button.set_halign(gtk::Align::Start);
    general.append(&resume_setup_button);
    let setup_job_status = gtk::Label::new(None);
    setup_job_status.set_xalign(0.0);
    setup_job_status.set_wrap(true);
    setup_job_status.add_css_class("dim-label");
    general.append(&setup_job_status);
    {
        let status = setup_job_status.clone();
        let button = resume_setup_button.clone();
        let update = move || {
            let mut labels: Vec<String> = snapx::launcher_runtime::provisioning::Coordinator::global().snapshots().into_iter()
                .filter(|job| !job.state.is_terminal()).map(|job| job.display_name.into()).collect();
            for kind in [snapx::launcher_runtime::helper_setup::HelperKind::Ocr, snapx::launcher_runtime::helper_setup::HelperKind::Faces] {
                if snapx::launcher_runtime::helper_setup::snapshot(kind).is_some_and(|state| state.active) { labels.push(kind.label().into()); }
            }
            let active = !labels.is_empty();
            status.set_visible(active);
            button.set_visible(active);
            button.set_sensitive(active);
            if active { status.set_text(&crate::localization::format!("Running now: {}", labels.join(", "))); }
        };
        update();
        let dialog_weak = dialog.downgrade();
        glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(dialog) = dialog_weak.upgrade() else { return glib::ControlFlow::Break };
            if !dialog.is_visible() { return glib::ControlFlow::Break; }
            update();
            glib::ControlFlow::Continue
        });
    }
    let open_setup_after_close = Rc::new(Cell::new(false));
    for button in [&setup_button, &resume_setup_button] {
        let requested = open_setup_after_close.clone();
        let dialog = dialog.downgrade();
        button.connect_clicked(move |_| {
            requested.set(true);
            if let Some(dialog) = dialog.upgrade() { dialog.close(); }
        });
    }
    settings_heading(&general, localization::tr("tab_general"), localization::tr("general_description"));
    let general_group = settings_group(&general);
    let detected_environment = gtk::Label::new(Some(ui.integration.summary().as_str()));
    detected_environment.set_widget_name("detected-environment");
    detected_environment.set_xalign(0.0); detected_environment.set_wrap(true);
    settings_control(&general_group, localization::tr("detected_environment"), &detected_environment);
    let applications_integration = integration_status("applications-integration", true, ui.integration.applications_label());
    settings_control(&general_group, localization::tr("apps_integration"), &applications_integration);
    let settings_integration = integration_status("settings-integration", ui.integration.settings.is_some(), ui.integration.settings_label());
    settings_control(&general_group, localization::tr("system_settings_integration"), &settings_integration);
    let actions_integration = integration_status("actions-integration", ui.integration.actions.is_some(), ui.integration.actions_label());
    settings_control(&general_group, localization::tr("desktop_actions_integration"), &actions_integration);
    let integration_note = gtk::Label::new(Some(localization::tr("integration_note")));
    integration_note.set_xalign(0.0); integration_note.set_wrap(true); integration_note.set_max_width_chars(55);
    integration_note.add_css_class("dim-label");
    general.append(&integration_note);
    let startup = gtk::Switch::new();
    startup.set_widget_name("start-at-login");
    let startup_message = gtk::Label::new(None);
    startup_message.set_wrap(true); startup_message.set_xalign(0.0);
    let config_dir = login_settings::config_directory();
    let startup_executable = std::env::current_exe().ok();
    match startup_executable.as_ref().map(|executable| login_settings::status(&config_dir, executable)) {
        Some(Ok(login_settings::Status::Enabled)) => startup.set_active(true),
        Some(Ok(login_settings::Status::RequiresApproval)) => {
            startup.set_active(true);
            startup_message.set_text(crate::localization::text("Allow Snapx in macOS System Settings → General → Login Items to start it when you log in."));
        }
        Some(Ok(login_settings::Status::Disabled)) => startup.set_active(false),
        Some(Ok(login_settings::Status::Conflict)) => { startup.set_sensitive(false); startup_message.set_text(crate::localization::text("A customized Snapx startup entry exists; it has been left unchanged.")); }
        Some(Err(error)) => { startup.set_sensitive(false); startup_message.set_text(&crate::localization::format!("Could not read startup settings: {error}", error = error)); }
        None => { startup.set_sensitive(false); startup_message.set_text(crate::localization::text("Could not find Snapx executable.")); }
    }
    settings_control(&general_group, localization::tr("start_login"), &startup);
    startup_message.set_visible(!startup_message.text().is_empty());
    general.append(&startup_message);
    let language_names: Vec<&str> = std::iter::once(localization::tr("system")).chain(localization::LANGUAGES.iter().map(|(_, name)| *name)).collect();
    let language = gtk::DropDown::from_strings(&language_names);
    language.set_selected(localization::selection(settings.get("launcher_language").and_then(Value::as_str)));
    language.set_widget_name("settings-language");
    let language_factory = gtk::SignalListItemFactory::new();
    language_factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        typography::apply_tree(&label);
        item.set_child(Some(&label));
    });
    language_factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(value), Some(label)) = (item.item().and_downcast::<gtk::StringObject>(), item.child().and_downcast::<gtk::Label>()) {
            label.set_text(&value.string());
        }
    });
    language.set_factory(Some(&language_factory));
    language.set_list_factory(Some(&language_factory));
    let language_note = gtk::Label::new(Some(crate::localization::text("Save to apply the language immediately.")));
    language_note.set_widget_name("settings-language-apply");
    language_note.set_wrap(true);
    language_note.set_max_width_chars(30);
    language_note.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
    language_note.add_css_class("dim-label");
    let language_control = gtk::Box::new(gtk::Orientation::Vertical, 6);
    language_control.append(&language);
    language_control.append(&language_note);
    settings_control(&general_group, localization::tr("language"), &language_control);
    let shortcut_entry = gtk::Entry::new();
    shortcut_entry.set_widget_name("search-shortcut");
    shortcut_entry.set_text(&global_shortcut::configured(&settings));
    settings_control(&general_group, localization::tr("search_shortcut"), &shortcut_entry);
    #[cfg(not(target_os = "macos"))]
    let desktop_setup = {
        let button = gtk::Button::with_label(crate::localization::text("Set up for this desktop"));
        button.set_halign(gtk::Align::Start);
        general.append(&button);
        button
    };
    #[cfg(target_os = "macos")]
    let shortcut_note = gtk::Label::new(Some(localization::tr("shortcut_note_macos")));
    #[cfg(not(target_os = "macos"))]
    let shortcut_note = gtk::Label::new(Some(crate::localization::text("The desktop can ask you to confirm or change this shortcut. You can also assign snapx-quick --toggle in keyboard settings.")));
    shortcut_note.set_wrap(true); shortcut_note.set_xalign(0.0); shortcut_note.add_css_class("dim-label");
    general.append(&shortcut_note);
    #[cfg(not(target_os = "macos"))]
    { let note = shortcut_note.clone();
      desktop_setup.connect_clicked(move |_| {
        let executable = std::env::current_exe().unwrap_or_default();
        let settings = read_settings();
        let clipboard = global_shortcut::configured_clipboard(&settings);
        let panel = global_shortcut::configured(&settings);
        match shortcut_setup::apply(shortcut_setup::detect(), &executable, &panel, clipboard.as_deref()) {
            Ok(notes) => {
                let text = if notes.is_empty() { "Shortcut set up.".to_string() } else { notes.join("\n") };
                note.set_text(&text);
            }
            Err(error) => note.set_text(&crate::localization::format!("Could not set up the shortcut: {error}", error = error)),
        }
      }); }
    let clipboard_search = gtk::Switch::new();
    clipboard_search.set_widget_name("clipboard-search-shortcut");
    clipboard_search.set_active(global_shortcut::configured_clipboard(&settings).is_some());
    settings_control(&general_group, localization::tr("clipboard_shortcut"), &clipboard_search);
    let clipboard_note = gtk::Label::new(Some(localization::tr("clipboard_shortcut_note")));
    clipboard_note.set_wrap(true); clipboard_note.set_xalign(0.0); clipboard_note.add_css_class("dim-label");
    general.append(&clipboard_note);
    settings_heading(&indexing, "Indexing activity", "Follow indexing across folders, notes, and code. Queue counts include items already discovered in the index.");
    let eta_label = gtk::Label::new(Some(crate::localization::text("ETA: checking indexing activity…")));
    eta_label.set_wrap(true); eta_label.set_xalign(0.0);
    indexing.append(&eta_label);
    let index_status = gtk::Label::new(None);
    index_status.set_wrap(true); index_status.set_xalign(0.0);
    indexing.append(&index_status);
    let pause = gtk::Button::with_label(crate::localization::text("Pause automatic indexing"));
    pause.set_halign(gtk::Align::Start);
    let paused = ui.index_supervisor.paused.clone();
    pause.set_label(crate::localization::text(if paused.load(Ordering::Relaxed) { "Resume automatic indexing" } else { "Pause automatic indexing" }));
    pause.connect_clicked(move |button| {
        let was_paused = paused.fetch_xor(true, Ordering::Relaxed);
        button.set_label(crate::localization::text(if was_paused { "Pause automatic indexing" } else { "Resume automatic indexing" }));
    });
    indexing.append(&pause);
    {
        let status = ui.index_supervisor.status.clone();
        let paused = ui.index_supervisor.paused.clone();
        let weak = dialog.downgrade();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) { return glib::ControlFlow::Break; }
            if let Ok(text) = status.lock() { index_status.set_text(&text); }
            pause.set_label(crate::localization::text(if paused.load(Ordering::Relaxed) { "Resume automatic indexing" } else { "Pause automatic indexing" }));
            glib::ControlFlow::Continue
        });
    }
    let active_label = gtk::Label::new(None);
    active_label.set_wrap(true); active_label.set_xalign(0.0); active_label.set_selectable(true);
    settings_heading(&indexing, "Currently indexing", "Live activity for this Snapx session.");
    indexing.append(&active_label);
    let queue_label = gtk::Label::new(Some(crate::localization::text("Reading the queue…")));
    queue_label.set_wrap(true); queue_label.set_xalign(0.0); queue_label.set_selectable(true);
    settings_heading(&indexing, "Remaining", "Pending items and long files that still have content to read.");
    indexing.append(&queue_label);
    let recent_label = gtk::Label::new(None);
    recent_label.set_wrap(true); recent_label.set_xalign(0.0); recent_label.set_selectable(true);
    settings_heading(&indexing, "Recently completed", "The last 10 files completed during this Snapx session.");
    indexing.append(&recent_label);
    {
        let activity = ui.index_supervisor.activity.clone();
        let weak = dialog.downgrade();
        let visible_pages = pages.downgrade();
        let queue_cache = ui.index_supervisor.queue.clone();
        let mut receiver = None;
        let mut queue = None;
        let mut ticks = 0u32;
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) { return glib::ControlFlow::Break; }
            if visible_pages.upgrade().is_none_or(|pages| pages.visible_child_name().as_deref() != Some("indexing")) { return glib::ControlFlow::Continue; }
            if receiver.is_none() && ticks % 3 == 0 {
                let (tx, rx) = mpsc::channel();
                let (current, code) = activity.lock().map(|tracker| (tracker.current.clone(), tracker.current_code)).unwrap_or_default();
                let index = query_session::snapshot().index();
                if let Some(recent) = queue_cache.recent(&index, Duration::from_secs(4)) {
                    queue = Some(recent);
                } else {
                    std::thread::spawn(move || { let _ = tx.send(index_activity::read_queue_for(&index, &current, code)); });
                    receiver = Some(rx);
                }
            }
            ticks = ticks.wrapping_add(1);
            if let Some(rx) = &receiver {
                match rx.try_recv() {
                    Ok(Ok(value)) => {
                        queue = Some(value); receiver = None;
                    }
                    Ok(Err(error)) => { queue_label.set_text(&crate::localization::format!("Cannot read the indexing queue: {error}", error = error)); receiver = None; }
                    Err(TryRecvError::Disconnected) => { queue_label.set_text(crate::localization::text("Cannot read the indexing queue.")); receiver = None; }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if let Some(item) = &queue {
                let mut text = crate::localization::format!("{} remaining · {} waiting · {} still being read", item.remaining(), item.pending, item.partial);
                if item.failed > 0 { text.push_str(&crate::localization::format!(" · {} failed", item.failed)); }
                if item.skipped > 0 { text.push_str(&crate::localization::format!(" · {} skipped", item.skipped)); }
                if !item.paths.is_empty() { text.push_str("\n\n"); text.push_str(&item.paths.join("\n")); }
                if item.remaining() > item.paths.len() as u64 { text.push_str(&crate::localization::format!("\n…and {} more", item.remaining() - item.paths.len() as u64)); }
                queue_label.set_text(&text);
            }
            if let Ok(activity) = activity.lock() {
                let current = if !activity.running { crate::localization::text("No item is being indexed.").to_string() }
                    else if activity.current.is_empty() { activity.detail.clone() }
                    else { format!("{}\n{}", activity.current, activity.detail) };
                active_label.set_text(&current);
                eta_label.set_text(&activity.eta(queue.as_ref()));
                recent_label.set_text(crate::localization::text(if activity.recent.is_empty() { crate::localization::text("No completed files in this session.").into() } else { activity.recent.iter().cloned().collect::<Vec<_>>().join("\n") }.as_str()));
            }
            glib::ControlFlow::Continue
        });
    }
    settings_heading(&folders, "Folders to search", "Folder and indexing changes are saved in their own editor.");
    let folder_summary = gtk::Label::new(None);
    folder_summary.set_wrap(true); folder_summary.set_max_width_chars(55); folder_summary.set_xalign(0.0); folder_summary.set_selectable(true);
    folders.append(&folder_summary);
    let folder_button = gtk::Button::with_label(crate::localization::text("Edit folders and indexing…"));
    folder_button.set_halign(gtk::Align::Start);
    let panel = ui.clone(); let parent = dialog.clone();
    folder_button.connect_clicked(move |_| show_folder_settings(&panel, &parent, 0, false));
    folders.append(&folder_button);
    let faces_button = gtk::Button::with_label(crate::localization::text("Manage face indexing…"));
    faces_button.set_halign(gtk::Align::Start);
    let stack = pages.downgrade();
    faces_button.connect_clicked(move |_| { if let Some(stack)=stack.upgrade(){stack.set_visible_child_name("face-indexing");} });
    folders.append(&faces_button);
    folders.append(&settings_locations::build(&dialog));
    let people_button = gtk::Button::with_label(crate::localization::text("Faces and people…"));
    people_button.set_halign(gtk::Align::Start);
    let stack = pages.downgrade();
    people_button.connect_clicked(move |_| { if let Some(stack)=stack.upgrade(){stack.set_visible_child_name("people");} });
    indexing.append(&people_button);

    settings_heading(&notes, "Obsidian", "Search the Markdown notes in your vaults. A vault is read as notes, not as loose documents.");
    let vaults_view = gtk::TextView::new();
    vaults_view.set_wrap_mode(gtk::WrapMode::None);
    vaults_view.buffer().set_text(&note_settings::vaults(&settings).join("\n"));
    let vaults_scroll = gtk::ScrolledWindow::new();
    vaults_scroll.set_min_content_height(76);
    vaults_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    vaults_scroll.set_child(Some(&vaults_view));
    notes.append(&vaults_scroll);
    let vault_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let add_vaults = gtk::Button::with_label(crate::localization::text("Add vault folders…"));
    let chooser_dialog = dialog.clone();
    let chooser_view = vaults_view.clone();
    add_vaults.connect_clicked(move |_| folder_picker::show(&chooser_dialog, &chooser_view));
    let detect_vaults = gtk::Button::with_label(crate::localization::text("Detect installed vaults"));
    {
        let view = vaults_view.clone();
        detect_vaults.connect_clicked(move |_| {
            let detected = note_settings::detect_obsidian_vaults();
            if detected.is_empty() { return; }
            let buffer = view.buffer();
            let current = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let mut known: Vec<String> = current.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect();
            let mut add = Vec::new();
            for vault in detected {
                if !known.contains(&vault) { known.push(vault.clone()); add.push(vault); }
            }
            if add.is_empty() { return; }
            let mut text = current.trim_end().to_string();
            if !text.is_empty() { text.push('\n'); }
            text.push_str(&add.join("\n"));
            buffer.set_text(&text);
        });
    }
    vault_buttons.append(&add_vaults);
    vault_buttons.append(&detect_vaults);
    notes.append(&vault_buttons);
    let vault_note = gtk::Label::new(Some(crate::localization::text("One vault path per line. Hidden folders such as .obsidian are never read.")));
    vault_note.set_wrap(true); vault_note.set_max_width_chars(55); vault_note.set_xalign(0.0); vault_note.add_css_class("dim-label");
    notes.append(&vault_note);

    settings_heading(&notes, "Joplin", "Read notes from Joplin’s local database. The database is opened read-only; Snapx never writes to it.");
    let joplin_enabled = gtk::Switch::new();
    joplin_enabled.set_active(note_settings::joplin_enabled(&settings));
    let joplin_database = gtk::Entry::new();
    joplin_database.set_width_chars(26);
    joplin_database.set_text(
        note_settings::joplin_database(&settings)
            .or_else(note_settings::detect_joplin_database)
            .unwrap_or_default()
            .as_str(),
    );
    let choose_database = gtk::Button::with_label(crate::localization::text("Choose database…"));
    {
        let entry = joplin_database.clone();
        let parent = dialog.clone();
        choose_database.connect_clicked(move |_| {
            let chooser = gtk::FileChooserNative::new(
                Some(crate::localization::text("Choose Joplin database")), Some(&parent), gtk::FileChooserAction::Open,
                Some(crate::localization::text("Choose")), Some(crate::localization::text("Cancel")),
            );
            let entry = entry.clone();
            let parent = parent.clone();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept {
                    if let Some(path) = chooser.file().and_then(|file| file.path()) {
                        entry.set_text(&path.to_string_lossy());
                    }
                }
                chooser.destroy();
                let _ = parent;
            });
            chooser.show();
        });
    }
    let joplin_ocr = gtk::Switch::new();
    joplin_ocr.set_active(note_settings::joplin_ocr(&settings));
    joplin_ocr.set_tooltip_text(Some(crate::localization::text("Text Joplin already read from images attached to notes, where its OCR is available.")));
    let notes_status = gtk::Label::new(None);
    notes_status.set_wrap(true); notes_status.set_xalign(0.0); notes_status.set_selectable(true);
    let joplin_group = settings_group(&notes);
    settings_control(&joplin_group, "Search Joplin notes", &joplin_enabled);
    settings_control(&joplin_group, "Database", &joplin_database);
    settings_control(&joplin_group, "Database file", &choose_database);
    settings_control(&joplin_group, "Include attachment text (OCR)", &joplin_ocr);
    settings_heading(&indexing, "Note sources", "Counted from the search index; this tracker never reads Joplin’s database.");
    indexing.append(&notes_status);
    refresh_note_tracker(&notes_status, &settings);
    let note_pass_status = gtk::Label::new(None);
    note_pass_status.set_wrap(true); note_pass_status.set_xalign(0.0); note_pass_status.set_selectable(true);
    indexing.append(&note_pass_status);
    {
        // While Settings is open, indexing may be running: the index is read-only and cheap, so the tracker follows it.
        let label = notes_status.downgrade();
        let window = dialog.downgrade();
        glib::timeout_add_seconds_local(2, move || {
            let Some(window) = window.upgrade() else { return glib::ControlFlow::Break };
            if !window.is_visible() { return glib::ControlFlow::Break; }
            if let Some(label) = label.upgrade() { refresh_note_tracker(&label, &read_settings()); }
            glib::ControlFlow::Continue
        });
    }
    let notes_help = gtk::Label::new(Some(crate::localization::text("Index notes now saves the settings above and starts a pass. Follow its progress in Indexing.")));
    notes_help.set_wrap(true); notes_help.set_max_width_chars(55); notes_help.set_xalign(0.0); notes_help.add_css_class("dim-label");
    notes.append(&notes_help);
    let index_notes_now = gtk::Button::with_label(crate::localization::text("Index notes now"));
    index_notes_now.set_halign(gtk::Align::Start);
    notes.append(&index_notes_now);
    let note_actions = gtk::Grid::new();
    note_actions.set_column_spacing(6);
    note_actions.set_row_spacing(6);
    note_actions.set_halign(gtk::Align::Start);
    let rebuild_joplin = gtk::Button::with_label(crate::localization::text("Rebuild Joplin index"));
    rebuild_joplin.add_css_class("destructive-action");
    rebuild_joplin.set_tooltip_text(Some(crate::localization::text("Delete Snapx's indexed Joplin notes, then read and embed them again")));
    let rebuild_obsidian = gtk::Button::with_label(crate::localization::text("Rebuild Obsidian index"));
    rebuild_obsidian.add_css_class("destructive-action");
    rebuild_obsidian.set_tooltip_text(Some(crate::localization::text("Delete Snapx's indexed vault notes, then read and embed them again")));
    let clear_joplin = gtk::Button::with_label(crate::localization::text("Clear Joplin index"));
    clear_joplin.add_css_class("destructive-action");
    clear_joplin.set_tooltip_text(Some(crate::localization::text("Remove Snapx's indexed Joplin notes without reindexing; Joplin's database is unchanged")));
    let clear_obsidian = gtk::Button::with_label(crate::localization::text("Clear Obsidian index"));
    clear_obsidian.add_css_class("destructive-action");
    clear_obsidian.set_tooltip_text(Some(crate::localization::text("Remove Snapx's indexed vault notes without reindexing; your vault files are unchanged")));
    note_actions.attach(&rebuild_joplin, 0, 0, 1, 1);
    note_actions.attach(&rebuild_obsidian, 1, 0, 1, 1);
    note_actions.attach(&clear_joplin, 0, 1, 1, 1);
    note_actions.attach(&clear_obsidian, 1, 1, 1, 1);
    notes.append(&note_actions);

    settings_heading(&code, "Code folders", "Select code projects and folders to skip while indexing.");
    let code_summary = gtk::Label::new(None);
    code_summary.set_wrap(true); code_summary.set_max_width_chars(55); code_summary.set_xalign(0.0); code_summary.set_selectable(true);
    code.append(&code_summary);
    let code_button = gtk::Button::with_label(crate::localization::text("Edit code folders…"));
    code_button.set_halign(gtk::Align::Start);
    let panel = ui.clone(); let parent = dialog.clone();
    code_button.connect_clicked(move |_| show_folder_settings(&panel, &parent, 3, false));
    code.append(&code_button);
    settings_heading(&code, "Open code in", "Choose an installed editor or use the file’s default app.");
    let editors = settings_overview::installed_editors();
    let current_editor = settings.get("code_editor").and_then(Value::as_str).unwrap_or("").to_string();
    let mut editor_ids = vec![String::new()];
    let mut editor_names = vec![crate::localization::text("The file’s default app").to_string()];
    for editor in &editors { editor_ids.push(editor.id.to_string()); editor_names.push(editor.name.to_string()); }
    // Preserve a configured editor that has disappeared from PATH until explicitly changed.
    if !current_editor.is_empty() && !editor_ids.contains(&current_editor) {
        editor_ids.push(current_editor.clone()); editor_names.push(crate::localization::format!("{} (not found)", current_editor));
    }
    let editor_refs: Vec<&str> = editor_names.iter().map(String::as_str).collect();
    let editor = gtk::DropDown::from_strings(&editor_refs);
    editor.set_selected(editor_ids.iter().position(|id| id == &current_editor).unwrap_or(0) as u32);
    let editor_group = settings_group(&code);
    settings_control(&editor_group, "Editor", &editor);
    // Only the visible folder page starts a read. Focus changes coalesce while it is running.
    let folder_page = pages.downgrade();
    let busy = [Rc::new(Cell::new(false)), Rc::new(Cell::new(false))];
    let update_summaries = Rc::new(move || {
        let Some(pages) = folder_page.upgrade() else { return };
        let (key, database, target, empty, busy) = match pages.visible_child_name().as_deref() {
            Some("folders") => ("roots", "index.sqlite", &folder_summary, "No folders selected", &busy[0]),
            Some("code") => ("code_roots", "code.sqlite", &code_summary, "No code folders selected", &busy[1]),
            _ => return,
        };
        if busy.get() { return; }
        let settings = match folder_settings::read(&paths::settings_file()) {
            Ok(settings) => settings,
            Err(error) => { target.set_text(&error); return; }
        };
        target.set_text(&settings_list_summary(&settings, key, empty));
        let roots: Vec<PathBuf> = settings.get(key).and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_str).map(PathBuf::from).collect();
        if roots.is_empty() { return; }

        busy.set(true);
        let received = settings_stats::start(query_session::snapshot().index().join(database), roots);
        let target = target.downgrade();
        let busy = busy.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(target) = target.upgrade() else { return glib::ControlFlow::Break };
            match received.try_recv() {
                Ok(Ok(summaries)) => {
                    let text = summaries.iter().map(|summary| crate::localization::format!("{}\n{} indexed / {} files · {} waiting · {} unfinished{}", summary.path.display(), summary.indexed, summary.files, summary.pending, summary.unfinished, if summary.missing { crate::localization::text(" · folder unavailable") } else { "" })).collect::<Vec<_>>().join("\n\n");
                    target.set_text(&text);
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => {}
                Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
            }
            busy.set(false);
            glib::ControlFlow::Break
        });
    });
    {
        let update = update_summaries.clone();
        pages.connect_visible_child_name_notify(move |_| update());
    }
    dialog.connect_is_active_notify(move |window| { if window.is_active() { update_summaries(); } });

    settings_heading(&clipboard, "Clipboard history", "Search saved clipboard entries from the Clipboard chip.");
    let clipboard_status = gtk::Label::new(Some(&clipboard_history_status(ui)));
    clipboard_status.set_wrap(true); clipboard_status.set_max_width_chars(55); clipboard_status.set_xalign(0.0); clipboard_status.set_selectable(true);
    clipboard.append(&clipboard_status);
    let clipboard_group = settings_group(&clipboard);
    let clipboard_settings = gtk::Button::with_label(localization::tr("clipboard_settings"));
    let settings_parent = dialog.clone();
    clipboard_settings.connect_clicked(move |_| show_clipboard_settings(&settings_parent));
    settings_control(&clipboard_group, "Capture and retention", &clipboard_settings);
    let clear_clipboard = gtk::Button::with_label(crate::localization::text("Clear clipboard history…"));
    clear_clipboard.add_css_class("destructive-action");
    clear_clipboard.set_tooltip_text(Some(crate::localization::text("Remove saved clipboard entries; confirmation required")));
    let panel = ui.clone();
    let parent = dialog.clone();
    let clear_status = clipboard_status.clone();
    clear_clipboard.connect_clicked(move |_| confirm_clear_clipboard_history(&panel, &parent, &clear_status));
    settings_control(&clipboard_group, "Clear clipboard history", &clear_clipboard);
    let clipboard_note = gtk::Label::new(Some(crate::localization::text("Pinned entries are kept unless you choose Clear everything. Clipboard history is stored locally and unencrypted.")));
    clipboard_note.set_wrap(true); clipboard_note.set_max_width_chars(55); clipboard_note.set_xalign(0.0); clipboard_note.add_css_class("dim-label");
    clipboard.append(&clipboard_note);
    settings_heading(&clipboard, "Search history", "Queries listed under the History chip.");
    let history_status = gtk::Label::new(Some(&search_history_status(ui)));
    history_status.set_wrap(true); history_status.set_max_width_chars(55); history_status.set_xalign(0.0); history_status.set_selectable(true);
    clipboard.append(&history_status);
    let history_group = settings_group(&clipboard);
    let clear_history = gtk::Button::with_label(crate::localization::text("Clear search history…"));
    clear_history.add_css_class("destructive-action");
    clear_history.set_tooltip_text(Some(crate::localization::text("Remove saved queries; confirmation required")));
    let panel = ui.clone();
    let parent = dialog.clone();
    let clear_status = history_status.clone();
    clear_history.connect_clicked(move |_| confirm_clear_search_history(&panel, &parent, &clear_status));
    settings_control(&history_group, "Clear search history", &clear_history);
    let history_note = gtk::Label::new(Some(crate::localization::text("Clearing search history leaves clipboard entries untouched. History is stored locally and unencrypted.")));
    history_note.set_wrap(true); history_note.set_max_width_chars(55); history_note.set_xalign(0.0); history_note.add_css_class("dim-label");
    clipboard.append(&history_note);
    {
        let panel = ui.clone();
        let clipboard_status = clipboard_status.clone();
        let history_status = history_status.clone();
        dialog.connect_is_active_notify(move |window| {
            if window.is_active() {
                refresh_backdrop(&panel);
                clipboard_status.set_text(&clipboard_history_status(&panel));
                history_status.set_text(&search_history_status(&panel));
            }
        });
    }
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.add_css_class("snapx-settings-footer");
    actions.set_halign(gtk::Align::Fill);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    actions.append(&spacer);
    let cancel = keys.button(DISMISS, localization::tr("cancel"));
    let save = keys.button(SAVE, localization::tr("save"));
    save.set_widget_name("settings-save");
    save.add_css_class("suggested-action");
    {
        let system_language = localization::system_index();
        let update_language_note = move |language: &gtk::DropDown| {
            let selected = language.selected().checked_sub(1)
                .and_then(|index| localization::LANGUAGES.get(index as usize).map(|_| index as usize))
                .unwrap_or(system_language);
            language_note.set_visible(selected != localization::current());
        };
        update_language_note(&language);
        language.connect_selected_notify(update_language_note);
    }

    actions.append(&cancel); actions.append(&save); content.append(&actions);
    let error = gtk::Label::new(None);
    error.add_css_class("error");
    error.set_widget_name("settings-save-status");
    error.set_wrap(true); error.set_xalign(0.0);
    error.set_margin_start(20); error.set_margin_end(20);
    content.append(&error);
    // Compare live values with their initial snapshot, so reverting a change is clean.
    let snapshot: Rc<dyn Fn() -> Vec<String>> = {
        let language = language.clone(); let theme_controls = theme.controls.clone();
        let parallel = parallel.clone(); let editor = editor.clone(); let startup = startup.clone();
        let shortcut_entry = shortcut_entry.clone(); let clipboard_search = clipboard_search.clone();
        let vaults_view = vaults_view.clone(); let joplin_enabled = joplin_enabled.clone();
        let joplin_database = joplin_database.clone(); let joplin_ocr = joplin_ocr.clone();
        let docker_enabled = docker_enabled.clone(); let podman_enabled = podman_enabled.clone(); let container_shell = container_shell.clone(); let shell_choice = shell_choice.clone();
        let embedding_snapshot = embedding.snapshot.clone();
        let decision_snapshot = decision.snapshot.clone();
        let ocr_snapshot = ocr.snapshot.clone();
        let launcher_snapshot = launcher_settings.snapshot.clone();
        let face_draft = face_draft.clone();
        Rc::new(move || {
            let buffer = vaults_view.buffer();
            let vaults = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let mut values = vec![language.selected().to_string(),
                parallel.value_as_int().to_string(),
                editor.selected().to_string(), startup.is_active().to_string(),
                shortcut_entry.text().to_string(), clipboard_search.is_active().to_string(),
                vaults.to_string(), joplin_enabled.is_active().to_string(), joplin_database.text().to_string(), joplin_ocr.is_active().to_string(),
                docker_enabled.is_active().to_string(), podman_enabled.is_active().to_string(), shell_choice.selected().to_string(), container_shell.text().to_string()];
            values.push(serde_json::to_string(&(face_draft)()).unwrap_or_default());
            values.extend(theme_controls.snapshot());
            values.extend(embedding_snapshot());
            values.extend(decision_snapshot());
            values.extend(ocr_snapshot());
            values.extend(launcher_snapshot());
            values
        })
    };
    let original = Rc::new(RefCell::new(snapshot()));
    let allow_close = Rc::new(Cell::new(false));
    {
        let snapshot = snapshot.clone(); let original = original.clone(); let allow_close = allow_close.clone();
        let panel = Rc::downgrade(ui);
        dialog.connect_close_request(move |window| {
            if allow_close.get() || snapshot() == *original.borrow() {
                end_theme_preview();
                if open_setup_after_close.replace(false) {
                    let panel = panel.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(ui) = panel.upgrade() { crate::show_onboarding(&ui); }
                    });
                }
                return glib::Propagation::Proceed;
            }
            let confirm = gtk::MessageDialog::builder().transient_for(window).modal(true)
                .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                .text(crate::localization::text("Discard unsaved changes?")).secondary_text(crate::localization::text("Changes in this window have not been saved.")).build();
            super::shortcuts::response_button(&confirm, crate::localization::text("Keep Editing"), gtk::ResponseType::Cancel);
            confirm.add_button(crate::localization::text("Discard Changes"), gtk::ResponseType::Reject);
            let window = window.downgrade(); let allow_close = allow_close.clone();
            let requested = open_setup_after_close.clone();
            confirm.connect_response(move |dialog, response| {
                dialog.close();
                if response == gtk::ResponseType::Reject {
                    allow_close.set(true);
                    if let Some(window) = window.upgrade() { window.close(); }
                } else {
                    requested.set(false);
                }
            });
            confirm.present(); glib::Propagation::Stop
        });
    }
    { let dialog = dialog.downgrade(); cancel.connect_clicked(move |_| { if let Some(dialog) = dialog.upgrade() { dialog.close(); } }); }
    let close = dialog.clone();
    let panel_for_save = ui.clone();
    let save_status = error.clone();
    let saved_warning = Rc::new(RefCell::new(None::<String>));
    let warning_for_save = saved_warning.clone();
    let current_page = pages.downgrade();
    let save_values: Rc<dyn Fn() -> bool> = Rc::new(move || {
        theme.controls.commit_font_size();
        let theme_preferences = match theme.controls.preferences() {
            Ok(preferences) => preferences,
            Err(message) => { error.set_text(message); return false; }
        };
        let chosen_shell = match shell_choice.selected() { 0 => "sh".to_string(), 1 => "bash".to_string(), _ => container_shell.text().to_string() };
        if !snapx_app::quick::containers::valid_shell(&chosen_shell) { error.set_text(crate::localization::text("Container shell must be one executable name or path, without arguments.")); return false; }
        let embedding_config = match (embedding.config)() {
            Ok(config) => config,
            Err(message) => { error.set_text(&message); return false; }
        };
        let before = read_settings();
        let before_embedding = embedding_settings::Embedding::from_settings(&before);
        let shortcut = shortcut_entry.text();
        let clipboard_enabled = clipboard_search.is_active();
        let shortcuts_changed = shortcut.as_str() != global_shortcut::configured(&before)
            || clipboard_enabled != global_shortcut::configured_clipboard(&before).is_some();
        #[cfg(target_os = "macos")]
        let shortcuts_configured = macos_services::hotkeys_enabled(&before) && macos_services::search_hotkey_registered();
        #[cfg(not(target_os = "macos"))]
        let shortcuts_configured = before.get("hotkey").and_then(Value::as_str).is_some();
        let register_shortcuts = shortcuts_changed || (!shortcuts_configured
            && current_page.upgrade().is_some_and(|pages| pages.visible_child_name().as_deref() == Some("general")));
        if let Err(message) = global_shortcut::trigger(&shortcut) {
            error.set_text(&crate::localization::format!("Search shortcut: {message}", message = message));
            return false;
        }
        let decision_config = match (decision.config)() { Ok(config) => config, Err(message) => { error.set_text(&message); return false; } };
        let before_decision = snapx::launcher_runtime::decision_settings::DecisionSettings::from_settings(&before).unwrap_or_default();
        let ocr_config = match (ocr.config)() { Ok(config) => config, Err(message) => { error.set_text(&message); return false; } };
        let before_ocr = snapx::ocr::Config::from_settings(&before);
        let launcher_config = match (launcher_settings.config)() { Ok(config) => config, Err(message) => { error.set_text(&message); return false; } };
        let face_settings = (face_draft)();
        if let Err(err) = face_settings.validate() { error.set_text(&err.to_string()); return false; }
        let face_settings = match serde_json::to_value(face_settings) {
            Ok(value) => value,
            Err(err) => { error.set_text(&err.to_string()); return false; }
        };
        let mut changes = serde_json::json!({
            "embedding_parallel_requests": parallel.value_as_int(),
            "clipboard_hotkey_enabled": clipboard_enabled,
            "containers_docker_enabled": docker_enabled.is_active(), "containers_podman_enabled": podman_enabled.is_active(),
            "containers_shell": chosen_shell,
            "code_editor": editor_ids.get(editor.selected() as usize).map(String::as_str).unwrap_or(""),
            "launcher_language": language.selected().checked_sub(1).and_then(|i| localization::LANGUAGES.get(i as usize)).map(|(code, _)| *code).unwrap_or("system"),
        }).as_object().cloned().unwrap_or_default();
        if register_shortcuts {
            changes.insert("hotkey".into(), Value::String(shortcut.to_string()));
            #[cfg(target_os = "macos")]
            changes.insert("macos_hotkey_enabled".into(), Value::Bool(true));
        }
        changes.insert("faces".into(), face_settings);
        changes.extend(theme_preferences.changes());
        changes.extend(theme.controls.typography().changes());
        changes.extend(embedding_config.changes());
        changes.extend(decision_config.changes());
        changes.extend(ocr_config.changes());
        changes.extend(launcher_config.changes());
        let vaults_buffer = vaults_view.buffer();
        let vaults_text = vaults_buffer.text(&vaults_buffer.start_iter(), &vaults_buffer.end_iter(), false);
        let notes_changes = match note_settings::parse(
            &vaults_text, joplin_enabled.is_active(), joplin_database.text().trim(), joplin_ocr.is_active(),
        ) {
            Ok(changes) => changes,
            Err(message) => { error.set_text(&message); return false; }
        };
        // Show the file a profile folder resolved to, so the setting reads as what will be opened.
        if let Some(database) = notes_changes.get("notes").and_then(|notes| notes.get("joplin"))
            .and_then(|joplin| joplin.get("database")).and_then(Value::as_str)
        {
            joplin_database.set_text(database);
        }
        changes.extend(notes_changes);
        match (remote_cloud.changes)() {
            Ok(values) => changes.extend(values),
            Err(message) => { error.set_text(&message); return false; }
        }
        let mut previous_startup = None;
        if startup.is_sensitive() {
            if let Some(executable) = startup_executable.as_ref() {
                previous_startup = match login_settings::status(&config_dir, executable) {
                    Ok(login_settings::Status::Enabled | login_settings::Status::RequiresApproval) => Some(true),
                    Ok(login_settings::Status::Disabled) => Some(false),
                    Ok(login_settings::Status::Conflict) => { error.set_text(crate::localization::text("Startup entry was changed outside Snapx; it was left untouched.")); return false; },
                    Err(err) => { error.set_text(&crate::localization::format!("Could not read startup settings: {err}", err = err)); return false; },
                };
                if let Err(err) = login_settings::set_enabled(&config_dir, executable, startup.is_active()) {
                    error.set_text(&crate::localization::format!("Could not change startup: {err}", err = err)); return false;
                }
                let needs_approval = matches!(login_settings::status(&config_dir, executable), Ok(login_settings::Status::RequiresApproval));
                startup_message.set_text(crate::localization::text(if needs_approval { "Allow Snapx in macOS System Settings → General → Login Items to start it when you log in." } else { "" }));
                startup_message.set_visible(needs_approval);
            }
        }
        let write_settings = || {
            settings_store::update_nested_checked(&paths::settings_file(), changes, &["decision", "ocr", "launcher", "remote_cloud"], |_| Ok(()))
                .map_err(|err| crate::localization::format!("Could not save settings: {err}", err = err))
        };
        #[cfg(target_os = "macos")]
        let saved = if register_shortcuts {
            let clipboard = clipboard_enabled.then_some(global_shortcut::CLIPBOARD_DEFAULT);
            macos_services::save_hotkeys(&shortcut, clipboard, write_settings)
        } else {
            write_settings().map(|()| None)
        };
        #[cfg(not(target_os = "macos"))]
        let saved = write_settings().map(|()| None::<String>);
        let warning = match saved {
            Ok(warning) => warning,
            Err(message) => {
                let rollback_error = previous_startup.filter(|before| *before != startup.is_active()).and_then(|before| {
                    startup_executable.as_ref().and_then(|executable| login_settings::set_enabled(&config_dir, executable, before).err())
                });
                if let Some(rollback) = rollback_error { error.set_text(&crate::localization::format!("{message}. Startup could not be restored: {rollback}", message = message, rollback = rollback)); }
                else { error.set_text(&message); }
                return false;
            }
        };
        // A new embedding source restarts the search child; indexing restarts itself from the settings file.
        if before_embedding != embedding_config || before_decision.signature() != decision_config.signature() {
            panel_for_save.workers.close_serve();
            panel_for_save.state.borrow_mut().search = None;
        }
        if before_decision.signature() != decision_config.signature() { search_controller::decision_settings_changed(&decision_config); }
        if before_ocr != ocr_config { std::thread::spawn(snapx::ocr::reload); }
        #[cfg(not(target_os = "macos"))]
        if register_shortcuts {
            if let Some(app) = panel_for_save.window.application() { app.activate_action("register-shortcut", None); }
        }
        (decision.cancel)();
        apply_appearance(&panel_for_save);
        panel_for_save.preview_key.borrow_mut().clear();
        show_preview(&panel_for_save);
        *original.borrow_mut() = snapshot();
        *warning_for_save.borrow_mut() = warning.clone();
        match warning {
            Some(message) => error.set_text(&crate::localization::format!("Settings saved. {message}", message = message)),
            None => error.set_text(""),
        }
        true
    });
    *database.prepare.borrow_mut() = Some(save_values.clone());
    {
        let save_values = save_values.clone();
        let allow_close = allow_close.clone();
        let panel = ui.clone();
        let message = save_status.clone();
        let current_page = pages.downgrade();
        save.connect_clicked(move |_| {
            if save_values() {
                panel.face_scanner.start(query_session::snapshot().index(), snapx::faces::Settings::read());
                let settings = read_settings();
                let language = localization::resolve_index(settings.get("launcher_language").and_then(Value::as_str), localization::system_index());
                if language != localization::current() {
                    let page = current_page.upgrade().and_then(|pages| pages.visible_child_name()).map(|name| name.to_string()).unwrap_or_else(|| "general".into());
                    let warning = saved_warning.borrow().clone();
                    allow_close.set(true);
                    close.close();
                    let panel = panel.clone();
                    glib::idle_add_local_once(move || {
                        localization::set_current(language);
                        ui_language::apply(&panel);
                        show_page(&panel, &page);
                        if let Some(message) = warning {
                            SETTINGS_WINDOW.with(|slot| {
                                if let Some(window) = slot.borrow().as_ref() {
                                    if let Some(status) = find_settings_status(window.upcast_ref()) { status.set_text(&crate::localization::format!("Settings saved. {message}", message = message)); }
                                }
                            });
                        }
                    });
                    return;
                }
                if message.text().is_empty() {
                    allow_close.set(true);
                    close.close();
                }
                refresh(&panel);
            }
        });
    }
    {
        // Keep the window open: the tracker above fills in as the pass runs.
        let save_values = save_values.clone();
        let status = note_pass_status.clone();
        let tracker = notes_status.clone();
        let supervisor = ui.index_supervisor.clone();
        let pages = pages.clone();
        index_notes_now.connect_clicked(move |_| {
            if !save_values() { return; }
            pages.set_visible_child_name("indexing");
            let settings = read_settings();
            if let Err(message) = queue_note_index(&status, &tracker, settings, NoteIndexAction::Index, supervisor.clone()) {
                status.set_text(&message);
            }
        });
    }
    for (button, source, action) in [
        (rebuild_joplin, "Joplin", NoteIndexAction::Rebuild("joplin")),
        (rebuild_obsidian, "Obsidian", NoteIndexAction::Rebuild("obsidian")),
        (clear_joplin, "Joplin", NoteIndexAction::Clear("joplin")),
        (clear_obsidian, "Obsidian", NoteIndexAction::Clear("obsidian")),
    ] {
        let save_values = save_values.clone();
        let status = note_pass_status.clone();
        let tracker = notes_status.clone();
        let parent = dialog.clone();
        let supervisor = ui.index_supervisor.clone();
        let pages = pages.clone();
        button.connect_clicked(move |_| {
            // A clear remains available even when a source is disabled, missing or no longer configured.
            if !matches!(action, NoteIndexAction::Clear(_)) && !save_values() { return; }
            let status = status.clone();
            let tracker = tracker.clone();
            let supervisor = supervisor.clone();
            let pages = pages.clone();
            confirm_note_index_change(&parent, source, matches!(action, NoteIndexAction::Clear(_)), move || {
                pages.set_visible_child_name("indexing");
                if let Err(message) = queue_note_index(&status, &tracker, read_settings(), action, supervisor.clone()) {
                    status.set_text(&message);
                }
            });
        });
    }
    dialog.set_child(Some(&content));
    localize_toolkit_controls(dialog.upcast_ref());
    refresh_backdrop(ui);
    *ui.theme_draft.borrow_mut() = Some(theme_draft);
    apply_appearance(ui);
    dialog.present();
    show_maintenance_result(&dialog);
}

/// Older GTK catalogs omit these toolkit-owned search hints. Translate only
/// those controls; font families, model IDs and other user data stay untouched.
pub(super) fn localize_toolkit_controls(widget: &gtk::Widget) {
    if let Some(search) = widget.downcast_ref::<gtk::SearchEntry>() {
        search.set_placeholder_text(Some(crate::localization::text("Search…")));
    }
    if widget.tooltip_text().as_deref() == Some("Clear Entry")
        || (widget.is::<gtk::Image>() && widget.parent().is_some_and(|parent| parent.is::<gtk::SearchEntry>()) && widget.tooltip_text().is_some()) {
        widget.set_tooltip_text(Some(crate::localization::text("Clear Entry")));
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        localize_toolkit_controls(&widget);
    }
}

fn find_settings_status(widget: &gtk::Widget) -> Option<gtk::Label> {
    if widget.widget_name() == "settings-save-status" { return widget.clone().downcast().ok(); }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(status) = find_settings_status(&widget) { return Some(status); }
    }
    None
}

#[cfg(test)]
fn settings_sidebar() -> gtk::ListBox { settings_navigation::sidebar(None) }

pub(super) fn settings_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    // Center the natural-width column without imposing a minimum on small screens.
    page.set_halign(gtk::Align::Center);
    page.set_margin_top(28); page.set_margin_bottom(28);
    page.set_margin_start(24); page.set_margin_end(24);
    page
}

fn search_engine_page(embedding: &gtk::Box, decision: &gtk::Box) -> gtk::Box {
    let page = settings_page();
    for section in [embedding, decision] {
        section.set_halign(gtk::Align::Fill);
        section.set_margin_top(0); section.set_margin_bottom(0);
        section.set_margin_start(0); section.set_margin_end(0);
        page.append(section);
    }
    page
}

pub(super) fn integration_status(name: &str, available: bool, detail: &str) -> gtk::Label {
    let status = gtk::Label::new(None);
    status.set_widget_name(name);
    status.set_markup(if available {
        "<span foreground=\"#2ba45f\" size=\"large\" weight=\"bold\">✓</span>"
    } else {
        "<span foreground=\"#e05252\" size=\"large\" weight=\"bold\">✕</span>"
    });
    let description = format!("{}: {detail}", crate::localization::text(if available { "Available" } else { "Not available" }), detail = crate::localization::text(detail));
    status.set_tooltip_text(Some(&description));
    shortcuts::set_accessible_label(&status, &description);
    status
}

pub(super) fn settings_group(page: &gtk::Box) -> gtk::ListBox {
    let group = gtk::ListBox::new();
    group.set_selection_mode(gtk::SelectionMode::None);
    group.add_css_class("snapx-settings-group");
    page.append(&group);
    group
}

pub(super) fn settings_control(group: &gtk::ListBox, title: &str, control: &impl IsA<gtk::Widget>) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    if !title.is_empty() {
        let label = gtk::Label::new(Some(crate::localization::text(title)));
        label.set_mnemonic_widget(Some(control));
        label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 }); label.set_wrap(true); label.set_hexpand(true);
        row.append(&label);
    }
    let widget = control.as_ref();
    widget.set_valign(gtk::Align::Center);
    widget.set_halign(if title.is_empty() { gtk::Align::Start } else { gtk::Align::End });
    if localization::rtl() { row.prepend(widget); } else { row.append(widget); }
    group.append(&row);
}

pub(super) fn settings_heading(page: &gtk::Box, title: &str, description: &str) {
    let heading = gtk::Label::new(Some(crate::localization::text(title)));
    heading.set_xalign(if localization::rtl() { 1.0 } else { 0.0 }); heading.set_wrap(true); heading.set_max_width_chars(55);
    heading.set_margin_top(12); heading.add_css_class("heading");
    let description = gtk::Label::new(Some(crate::localization::text(description)));
    description.set_xalign(if localization::rtl() { 1.0 } else { 0.0 }); description.set_wrap(true); description.set_max_width_chars(55); description.add_css_class("dim-label");
    page.append(&heading); page.append(&description);
}

pub(super) fn settings_list_summary(settings: &Value, key: &str, empty: &str) -> String {
    let paths = settings.get(key).and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default();
    if paths.is_empty() { crate::localization::text(empty).to_string() } else { paths.join("\n") }
}

/// The indexing helper's stderr: a panic or a worker failure is visible after the fact instead of disappearing.
pub(super) fn index_log() -> Stdio {
    let path = query_session::snapshot().index().join("indexer.log");
    std::fs::OpenOptions::new().create(true).append(true).open(path)
        .map(Stdio::from).unwrap_or_else(|_| Stdio::null())
}

/// Changes to indexed copies ask first; source files and databases remain untouched.
pub(super) fn confirm_note_index_change(parent: &gtk::Window, source: &str, clear: bool, action: impl Fn() + 'static) {
    let verb = if clear { "Clear" } else { "Rebuild" };
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent).modal(true)
        .message_type(gtk::MessageType::Warning).buttons(gtk::ButtonsType::None)
        .text(&crate::localization::format!("{verb} the {source} note index?", source = source, verb = verb))
        .secondary_text(if clear {
            "Snapx removes only its indexed copies of these notes. Your original notes are unchanged. Automatic indexing stays paused for this session so the index remains clear. Use Index notes now to index again."
        } else {
            "Snapx deletes its indexed copies of these notes and reads them again, embedding every note. Joplin's database is never modified. This can take a while."
        })
        .build();
    super::shortcuts::response_button(&dialog, crate::localization::text("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(verb, gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response == gtk::ResponseType::Accept {
            action();
        }
    });
    dialog.present();
}

#[derive(Clone, Copy)]
pub(super) enum NoteIndexAction {
    Index,
    Rebuild(&'static str),
    Clear(&'static str),
}

/// Wait for an acknowledged handoff, keeping automatic and duplicate manual helpers out.
pub(super) fn queue_note_index(status: &gtk::Label, tracker: &gtk::Label, settings: Value, action: NoteIndexAction,
                    supervisor: Rc<index_supervisor::Supervisor>) -> Result<(), String> {
    let mut manual = Some(supervisor.manual_pass()?);
    let status = status.clone();
    let tracker = tracker.downgrade();
    status.set_text(crate::localization::text("Waiting for automatic indexing to stop…"));
    glib::timeout_add_local(Duration::from_millis(100), move || {
        if supervisor.shutdown_complete() {
            status.set_text(crate::localization::text("Index supervision stopped before the manual pass could start."));
            return glib::ControlFlow::Break;
        }
        if !manual.as_ref().unwrap().is_ready() { return glib::ControlFlow::Continue; }
        let Some(tracker) = tracker.upgrade() else { return glib::ControlFlow::Break };
        if let Err(message) = start_note_index(&status, &tracker, &settings, action,
                                              manual.take().unwrap(), supervisor.activity.clone()) {
            status.set_text(&message);
        }
        glib::ControlFlow::Break
    });
    Ok(())
}

/// Run a note index action; hold the reservation until the helper is reaped.
pub(super) fn start_note_index(status: &gtk::Label, tracker: &gtk::Label, settings: &Value, action: NoteIndexAction,
                    manual: index_supervisor::ManualPass, activity: index_activity::Shared) -> Result<(), String> {
    let status = status.clone();
    let tracker = tracker.downgrade();
    let mut args = if let NoteIndexAction::Clear(source) = action {
        vec!["index-service".into(), "--index".into(), query_session::snapshot().index().to_string_lossy().into_owned(),
             "--clear-notes".into(), source.into()]
    } else {
        folder_settings::args(settings, &query_session::snapshot().index())?
    };
    if let NoteIndexAction::Rebuild(source) = action {
        args.push("--rebuild-notes".into());
        args.push(source.into());
    }
    let mut command = Command::new(snapx_program());
    command.args(args)
        .env("SNAPX_EMBED_PARALLEL", settings.get("embedding_parallel_requests").and_then(Value::as_u64).unwrap_or(snapx::http_embed::DEFAULT_PARALLEL_REQUESTS as u64).clamp(1, snapx::http_embed::MAX_PARALLEL_REQUESTS as u64).to_string())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(index_log());
    embedding_settings::Embedding::from_settings(settings).apply(&mut command);
    snapx::spawn_guard::configure(&mut command, std::process::id(), false);
    let mut child = command.spawn().map_err(|error| crate::localization::format!("Could not start indexing: {error}", error = error))?;
    let Some(stdin) = child.stdin.take() else { let _ = child.kill(); let _ = child.wait(); return Err(crate::localization::text("Indexing input unavailable").into()) };
    let Some(stdout) = child.stdout.take() else { let _ = child.kill(); let _ = child.wait(); return Err(crate::localization::text("Indexing output unavailable").into()) };
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || { for line in BufReader::new(stdout).lines().map_while(Result::ok) { if sender.send(line).is_err() { break; } } });
    let mut running = FolderIndexJob { child, stdin, lines, warning: None, stopping: false, saw_idle: false, saw_exit: false, manual: Some(manual) };
    status.set_text(crate::localization::text(if matches!(action, NoteIndexAction::Clear(_)) { "Clearing note index…" } else { "Indexing notes…" }));
    let mut completion = "Indexing pass finished.".to_string();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let mut finished_output = false;
        for _ in 0..100 {
            match running.lines.try_recv() {
                Ok(line) => {
                    let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Ok(mut tracker) = activity.lock() { tracker.event(&event); }
                    match event.get("event").and_then(Value::as_str).unwrap_or("") {
                        "sync" if running.warning.is_none() => {
                            let files = event.get("files").and_then(Value::as_u64).unwrap_or(0);
                            let pending = event.get("pending").and_then(Value::as_u64).unwrap_or(0);
                            status.set_text(&crate::localization::format!("Scanning notes: {files} indexed note files, {pending} waiting", files = files, pending = pending));
                        }
                        "file" if running.warning.is_none() => {
                            let done = event.get("done").and_then(Value::as_u64).unwrap_or(0);
                            let total = event.get("total").and_then(Value::as_u64).unwrap_or(0);
                            status.set_text(&crate::localization::format!("Indexing notes: {done}/{total}", done = done, total = total));
                        }
                        "notes" | "error" => {
                            let mut message = event.get("message").and_then(Value::as_str).unwrap_or("Indexing failed").to_string();
                            if message.contains("another Snapx index-service") {
                                message.push_str(crate::localization::text(". Pause automatic indexing and try again."));
                            }
                            running.warning = Some(message.clone());
                            status.set_text(&message);
                        }
                        "waiting" => {
                            let message = crate::localization::text("Indexing needs the embedding model; the notes will be searchable once it is available.").to_string();
                            running.warning = Some(message.clone());
                            status.set_text(&message);
                        }
                        "rebuild" => {
                            let source = event.get("source").and_then(Value::as_str).unwrap_or(crate::localization::text("note"));
                            let notes = event.get("notes").and_then(Value::as_u64).unwrap_or(0);
                            status.set_text(&crate::localization::format!("Rebuilding {source} notes: removed {notes} indexed notes, reading them again…", notes = notes, source = source));
                        }
                        "cleared" => {
                            let source = event.get("source").and_then(Value::as_str).unwrap_or(crate::localization::text("note"));
                            let notes = event.get("notes").and_then(Value::as_u64).unwrap_or(0);
                            completion = crate::localization::format!("Cleared {source} index: removed {notes} indexed notes. Automatic indexing is paused for this session.", notes = notes, source = source);
                            status.set_text(&completion);
                        }
                        "idle" => running.saw_idle = true,
                        "exit" => running.saw_exit = true,
                        _ => {}
                    }
                }
                Err(TryRecvError::Disconnected) => { finished_output = true; break; }
                Err(TryRecvError::Empty) => break,
            }
        }
        match running.child.try_wait() {
            Ok(Some(exit)) if finished_output => {
                if let Ok(mut tracker) = activity.lock() { tracker.finish(); }
                if let Some(message) = &running.warning { status.set_text(message); }
                else if exit.success() { status.set_text(&completion); }
                else { status.set_text(&crate::localization::format!("Indexing failed: {exit} (see index/indexer.log)", exit = exit)); }
                if let Some(tracker) = tracker.upgrade() { refresh_note_tracker(&tracker, &read_settings()); }
                // A successful clear stays empty until the user indexes again or resumes automatic indexing.
                if matches!(action, NoteIndexAction::Clear(_)) && exit.success() && running.warning.is_none() {
                    if let Some(manual) = &running.manual { manual.keep_paused(); }
                }
                glib::ControlFlow::Break
            }
            Ok(Some(_)) => glib::ControlFlow::Continue,
            Ok(None) => glib::ControlFlow::Continue,
            Err(error) => {
                if let Ok(mut tracker) = activity.lock() { tracker.finish(); }
                status.set_text(&crate::localization::format!("Indexing process error: {error}", error = error));
                let _ = running.child.kill();
                let _ = running.child.wait();
                glib::ControlFlow::Break
            }
        }
    });
    Ok(())
}

/// Show each note source's indexed and waiting notes from the index itself; nothing reads Joplin's database.
pub(super) fn refresh_note_tracker(label: &gtk::Label, settings: &Value) {
    let sources = note_settings::tracker_sources(settings);
    if sources.is_empty() {
        label.set_text(crate::localization::text("No note sources configured."));
        return;
    }
    let received = note_tracker::start(query_session::snapshot().index().join("index.sqlite"), sources);
    let weak = label.downgrade();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(label) = weak.upgrade() else { return glib::ControlFlow::Break };
        match received.try_recv() {
            Ok(Ok(progress)) => { label.set_text(&note_tracker::summary(&progress)); glib::ControlFlow::Break }
            Ok(Err(error)) => { label.set_text(&error); glib::ControlFlow::Break }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
        }
    });
}

#[cfg(test)]
mod settings_page_tests {
    use super::{gdk_debug_without_portals, private_session_bus, settings_list_summary};
    use gtk4 as gtk;
    use gtk::prelude::*;

    #[test]
    #[ignore = "requires a GTK display and private D-Bus session"]
    fn sidebar_groups_preserve_selectable_navigation() {
        if let Ok(language) = std::env::var("SNAPX_SIDEBAR_TEST_LANGUAGE") { crate::localization::initialize(Some(&language)); }
        gtk::init().unwrap();
        let sidebar = super::settings_sidebar();
        let mut found_maps = false;
        let mut index = 0;
        while let Some(row) = sidebar.row_at_index(index) {
            found_maps |= row.widget_name() == "maps";
            sidebar.select_row(Some(&row));
            assert_eq!(sidebar.selected_row().unwrap(), row);
            index += 1;
        }
        assert!(found_maps, "offline maps must be available in Settings");
    }

    #[test]
    #[ignore = "requires a GTK display and private D-Bus session"]
    fn search_engine_page_keeps_both_models_editable_and_savable() {
        gtk::init().unwrap();
        let window = gtk::Window::new();
        let settings = serde_json::json!({"embedding_source": "local", "embedding_model": "embeddinggemma-2"});
        let parallel = super::embedding_parallel_control();
        parallel.set_widget_name("embedding-parallel-requests");
        let embedding = crate::settings_embedding::build(&window, &settings, &parallel);
        let decision = crate::settings_decision::build(&window, &settings);
        let page = super::search_engine_page(&embedding.root, &decision.root);
        assert_eq!(page.first_child().unwrap(), embedding.root.clone().upcast::<gtk::Widget>());
        assert_eq!(page.last_child().unwrap(), decision.root.clone().upcast::<gtk::Widget>());
        let before_embedding = (embedding.snapshot)();
        let before_decision = (decision.snapshot)();

        fn find(root: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Widget> {
            let root = root.as_ref();
            if root.widget_name() == name { return Some(root.clone()); }
            let mut child = root.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget, name) { return Some(found); }
                child = widget.next_sibling();
            }
            None
        }
        find(&page, "embedding-source").unwrap().downcast::<gtk::DropDown>().unwrap().set_selected(1);
        let requests = find(&embedding.root, "embedding-parallel-requests").unwrap().downcast::<gtk::SpinButton>().unwrap();
        requests.set_text("1000");
        requests.update();
        assert_eq!(parallel.value_as_int(), 1000);
        requests.set_text("1001");
        requests.update();
        assert_eq!(parallel.value_as_int(), 1000);
        requests.set_text("0");
        requests.update();
        assert_eq!(parallel.value_as_int(), 1);
        find(&page, "decision-semantic-filters").unwrap().downcast::<gtk::Switch>().unwrap().set_active(true);
        assert_ne!((embedding.snapshot)(), before_embedding);
        assert_ne!((decision.snapshot)(), before_decision);
        let mut changes = (embedding.config)().unwrap().changes();
        changes.extend((decision.config)().unwrap().changes());
        let saved = serde_json::Value::Object(changes);
        assert_eq!(saved["embedding_source"], "server");
        assert_eq!(crate::embedding_settings::Embedding::from_settings(&saved).model, "embeddinggemma-2");
        assert_eq!(snapx::launcher_runtime::decision_settings::DecisionSettings::from_settings(&saved).unwrap().search_profile,
            snapx::launcher_runtime::decision_settings::SearchProfile::FirstHit);
        (decision.cancel)();
        window.close();
    }
    #[test]
    fn summaries_show_configured_paths_or_empty_message() {
        let settings = serde_json::json!({"roots": ["/one", "/two"]});
        assert_eq!(settings_list_summary(&settings, "roots", "None"), "/one\n/two");
        assert_eq!(settings_list_summary(&settings, "code_roots", "None"), "None");
    }
    #[test]
    fn standard_user_bus_keeps_portals() {
        assert!(!private_session_bus("unix:path=/run/user/1000/bus", 1000));
        assert!(!private_session_bus("unix:path=/run/user/1000/bus,guid=abc", 1000));
        assert!(!private_session_bus("unix:path=/run/user/1000/bus;unix:path=/tmp/other", 1000));
    }
    #[test]
    fn private_or_foreign_bus_disables_portals() {
        assert!(private_session_bus("unix:path=/tmp/dbus-abc", 1000));
        assert!(private_session_bus("unix:abstract=/tmp/dbus-abc", 1000));
        assert!(private_session_bus("unix:path=/run/user/1001/bus", 1000));
    }
    #[test]
    fn no_portals_is_added_once_and_keeps_other_debug_flags() {
        assert_eq!(gdk_debug_without_portals(""), "no-portals");
        assert_eq!(gdk_debug_without_portals("gl-debug"), "gl-debug,no-portals");
        assert_eq!(gdk_debug_without_portals("gl-debug,no-portals"), "gl-debug,no-portals");
        assert_eq!(gdk_debug_without_portals("no-portals,gl-debug"), "no-portals,gl-debug");
    }
}

/// Capture state, retention and entry count for the Clipboard settings tab.
pub(super) fn clipboard_history_status(ui: &Rc<Ui>) -> String {
    use snapx_app::quick::clipboard::ClipboardConfig;
    let config = ClipboardConfig::load(&ClipboardConfig::path());
    let capture = match (snapx_app::quick::clipboard::capture_supported(), config.enabled) {
        (Some(false), _) => "Automatic clipboard capture is unavailable on this desktop",
        (_, true) => "Capture is enabled in settings",
        (_, false) => "Capture is paused",
    };
    match ui.launcher.clipboard.as_ref().and_then(|store| store.count().ok()) {
        Some(count) => {
            let noun = if count == 1 { "entry" } else { "entries" };
            let age = config.max_age_days.map(|days| crate::localization::format!(" · {days}-day age limit", days = days)).unwrap_or_default();
            crate::localization::format!("{capture} · {count} saved {noun}\nUp to {} unpinned entries{age}.\nStored in {}", config.max_entries, ClipboardConfig::path().display(), age = age, capture = capture, count = count, noun = noun)
        }
        None => crate::localization::format!("{capture} · clipboard history is unavailable", capture = capture),
    }
}

/// Clear history from Settings, where the user can choose whether pins go too.
pub(super) fn confirm_clear_clipboard_history(ui: &Rc<Ui>, parent: &gtk::Window, status: &gtk::Label) {
    let dialog = gtk::Dialog::builder().title(crate::localization::text("Clear clipboard history?")).transient_for(parent).modal(true).build();
    super::shortcuts::response_button(&dialog, crate::localization::text("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(crate::localization::text("Clear unpinned"), gtk::ResponseType::Accept);
    dialog.add_button(crate::localization::text("Clear everything"), gtk::ResponseType::Yes);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let label = gtk::Label::new(Some(crate::localization::text("Clear unpinned entries and keep pins, or clear every saved entry. This cannot be undone.")));
    label.set_wrap(true);
    label.set_margin_top(18); label.set_margin_bottom(18);
    label.set_margin_start(18); label.set_margin_end(18);
    dialog.content_area().append(&label);
    let panel = ui.clone();
    let status = status.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        let include_pinned = match response {
            gtk::ResponseType::Accept => false,
            gtk::ResponseType::Yes => true,
            _ => return,
        };
        let Some(store) = panel.launcher.clipboard.as_ref() else {
            status.set_text(crate::localization::text("Clipboard history is unavailable."));
            return;
        };
        match if include_pinned { store.clear_all() } else { store.clear_unpinned() } {
            Ok(cleared) => {
                let noun = if cleared == 1 { "entry" } else { "entries" };
                status.set_text(&crate::localization::format!("Cleared {cleared} clipboard {noun}. {}\n{}",
                    if include_pinned { "All history was removed." } else { "Pinned entries were kept." },
                    clipboard_history_status(&panel), cleared = cleared, noun = noun));
                refresh(&panel);
            }
            Err(error) => status.set_text(&crate::localization::format!("Could not clear clipboard history: {error:#}", error = error)),
        }
    });
    dialog.present();
}

/// Saved launcher queries and where they live, for the Search history section.
pub(super) fn search_history_status(ui: &Rc<Ui>) -> String {
    let count = ui.history.borrow().entries.len();
    let noun = if count == 1 { "query" } else { "queries" };
    crate::localization::format!("{count} saved {noun}\nStored in {}", snapx_app::quick::history::History::path().display(), count = count, noun = noun)
}

/// Empty the launcher's query history on disk first, then in memory, so a failed write keeps the entries visible.
pub(super) fn clear_search_history(history: &mut snapx_app::quick::history::History, path: &Path) -> std::io::Result<usize> {
    let cleared = history.entries.len();
    snapx_app::quick::history::History::default().save(path)?;
    *history = snapx_app::quick::history::History::default();
    Ok(cleared)
}

/// Clear query history from Settings, with its own confirmation and without touching clipboard entries.
pub(super) fn confirm_clear_search_history(ui: &Rc<Ui>, parent: &gtk::Window, status: &gtk::Label) {
    let dialog = gtk::Dialog::builder().title(crate::localization::text("Clear search history?")).transient_for(parent).modal(true).build();
    super::shortcuts::response_button(&dialog, crate::localization::text("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(crate::localization::text("Clear search history"), gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let label = gtk::Label::new(Some(crate::localization::text("Remove saved queries, learned result preferences, and recent files and notes. Clipboard entries and app launch history are kept. This cannot be undone.")));
    label.set_wrap(true);
    label.set_margin_top(18); label.set_margin_bottom(18);
    label.set_margin_start(18); label.set_margin_end(18);
    dialog.content_area().append(&label);
    let panel = ui.clone();
    let status = status.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response != gtk::ResponseType::Accept { return; }
        let cleared = clear_search_history(&mut panel.history.borrow_mut(), &snapx_app::quick::history::History::path());
        match cleared {
            Ok(cleared) => {
                let noun = if cleared == 1 { "query" } else { "queries" };
                status.set_text(&crate::localization::format!("Cleared {cleared} saved {noun}.\n{}", search_history_status(&panel), cleared = cleared, noun = noun));
                refresh(&panel);
            }
            Err(error) => status.set_text(&crate::localization::format!("Could not clear search history: {error}", error = error)),
        }
    });
    dialog.present();
}

/// Edit capture settings only when explicitly saved; malformed files are never overwritten.
pub(super) fn show_clipboard_settings(parent: &gtk::Window) {
    use snapx_app::quick::clipboard::ClipboardConfig;
    let path = ClipboardConfig::path();
    let loaded: Result<ClipboardConfig, String> = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ClipboardConfig::default()),
        Err(error) => Err(error.to_string()),
    };
    let dialog = gtk::Window::builder().title(crate::localization::text("Clipboard settings")).transient_for(parent).modal(true).default_width(460).default_height(620).build();
    let keys = Controls::attach(&dialog);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_margin_top(20); content.set_margin_bottom(20); content.set_margin_start(20); content.set_margin_end(20);
    let enabled = gtk::CheckButton::with_label(crate::localization::text("Capture clipboard history"));
    let images = gtk::CheckButton::with_label(crate::localization::text("Capture images (Wayland, opt-in)"));
    let files = gtk::CheckButton::with_label(crate::localization::text("Capture file lists (Wayland, opt-in)"));
    let max_entries = gtk::Entry::new();
    let max_age = gtk::Entry::new();
    max_age.set_placeholder_text(Some(crate::localization::text("No age limit")));
    if let Ok(config) = &loaded {
        enabled.set_active(config.enabled); images.set_active(config.capture_images); files.set_active(config.capture_files);
        max_entries.set_text(&config.max_entries.to_string());
        max_age.set_text(&config.max_age_days.map(|days| days.to_string()).unwrap_or_default());
    }
    // JSON arrays preserve literal whitespace, embedded newlines and empty entries exactly.
    let exclusion_text = loaded.as_ref().ok().and_then(|config| serde_json::to_string_pretty(&config.exclude_text).ok()).unwrap_or_else(|| "[]".into());
    let exclusions = gtk::TextView::new();
    exclusions.set_monospace(true);
    exclusions.set_wrap_mode(gtk::WrapMode::WordChar);
    exclusions.buffer().set_text(&exclusion_text);
    let exclusion_scroll = gtk::ScrolledWindow::new();
    exclusion_scroll.set_min_content_height(100);
    exclusion_scroll.set_max_content_height(140);
    exclusion_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    exclusion_scroll.set_child(Some(&exclusions));
    let explain = gtk::Label::new(Some(crate::localization::text("Saving a lower limit or age can delete unpinned history. Pinned entries are kept. Image and file-list history is local and unencrypted.")));
    explain.set_wrap(true); explain.set_xalign(0.0);
    content.append(&enabled); content.append(&images); content.append(&files);
    content.append(&gtk::Label::new(Some(crate::localization::text("Maximum unpinned entries (0 for none)")))); content.append(&max_entries);
    content.append(&gtk::Label::new(Some(crate::localization::text("Maximum age in days (blank for no limit)")))); content.append(&max_age);
    let exclusion_label = gtk::Label::new(Some(crate::localization::text("Excluded text literals (JSON array; case-sensitive)")));
    exclusion_label.set_xalign(0.0); exclusion_label.set_wrap(true);
    content.append(&exclusion_label); content.append(&exclusion_scroll);
    let exclusion_note = gtk::Label::new(Some(crate::localization::text("Example: [\"private:\", \"secret\"] · Applies to new text only; empty strings are ignored.")));
    exclusion_note.set_xalign(0.0); exclusion_note.set_wrap(true); content.append(&exclusion_note);
    content.append(&explain);
    let error = gtk::Label::new(None); error.set_wrap(true); error.set_xalign(0.0);
    if let Err(message) = &loaded { error.set_text(&crate::localization::format!("Cannot read clipboard settings: {message}. Fix the file before saving.", message = message)); }
    content.append(&error);
    let save = keys.button(SAVE, crate::localization::text("Save clipboard settings"));
    save.set_sensitive(loaded.is_ok());
    content.append(&save);
    let close = dialog.clone();
    save.connect_clicked(move |_| {
        let count = max_entries.text().trim().parse::<usize>();
        let age_text = max_age.text().trim().to_string();
        let age = if age_text.is_empty() { Ok(None) } else { age_text.parse::<u64>().map(Some) };
        let (Ok(count), Ok(age)) = (count, age) else { error.set_text(crate::localization::text("Enter non-negative whole numbers for the limits.")); return; };
        if count > 1_000_000 || age.is_some_and(|days| days > 36_500) { error.set_text(crate::localization::text("Use at most 1,000,000 entries and 36,500 days.")); return; }
        let buffer = exclusions.buffer();
        let edited = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
        let mut changes = serde_json::json!({"enabled": enabled.is_active(), "capture_images": images.is_active(), "capture_files": files.is_active(),
            "max_entries": count, "max_age_days": age}).as_object().cloned().unwrap_or_default();
        // If untouched, preserve a list modified by another writer while the dialog was open.
        if edited != exclusion_text {
            match parse_clipboard_exclusions(&edited) {
                Ok(patterns) => { changes.insert("exclude_text".into(), serde_json::json!(patterns)); }
                Err(message) => { error.set_text(&message); return; }
            }
        }
        let result = settings_store::update_checked(&path, changes, |value| {
            serde_json::from_value::<ClipboardConfig>(value.clone())?;
            Ok(())
        });
        match result { Ok(()) => close.close(), Err(err) => error.set_text(&crate::localization::format!("Could not save clipboard settings: {err}", err = err)) }
    });
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(&content));
    dialog.set_child(Some(&scroll));
    dialog.present();
}

pub(super) fn parse_clipboard_exclusions(text: &str) -> Result<Vec<String>, String> {
    if text.len() > 256 * 1024 { return Err(crate::localization::text("Exclusions must be at most 256 KiB.").into()); }
    let patterns: Vec<String> = serde_json::from_str(text).map_err(|error| crate::localization::format!("Exclusions must be a JSON array of strings: {error}", error = error))?;
    if patterns.len() > 1_000 { return Err(crate::localization::text("Use at most 1,000 exclusion strings.").into()); }
    Ok(patterns)
}

#[cfg(test)]
mod clipboard_exclusion_tests {
    use super::parse_clipboard_exclusions;
    #[test]
    fn preserves_literal_values_and_rejects_invalid_data() {
        let entries = parse_clipboard_exclusions(r#"[" spaced ","line\nbreak","", "سري"]"#).unwrap();
        assert_eq!(entries, [" spaced ", "line\nbreak", "", "سري"]);
        assert!(parse_clipboard_exclusions(r#"[1]"#).is_err());
        assert!(parse_clipboard_exclusions("not json").is_err());
        assert!(parse_clipboard_exclusions(&"x".repeat(256 * 1024 + 1)).is_err());
    }
}

/// Open an existing settings page for setup flows without duplicating its controls.
/// Language changes reopen the same page after its saved controls are rebuilt.
pub(super) fn show_page(ui: &Rc<Ui>, name: &str) {
    fn stack_in(widget: &gtk::Widget) -> Option<gtk::Stack> {
        if let Some(stack) = widget.downcast_ref::<gtk::Stack>() { return Some(stack.clone()); }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(stack) = stack_in(&widget) { return Some(stack); }
            child = widget.next_sibling();
        }
        None
    }
    let name = match name { "embedding" | "decision" => "search_engine", other => other };
    show_settings(ui);
    SETTINGS_WINDOW.with(|slot| {
        if let Some(window) = slot.borrow().as_ref() {
            if let Some(stack) = window.child().and_then(|child| stack_in(&child)) {
                if stack.child_by_name(name).is_some() { stack.set_visible_child_name(name); }
            }
        }
    });
}
