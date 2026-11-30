//! Activation, confirmation dialogs and desktop action presentation.
use super::*;
use super::gtk_ports::GtkPorts;
use gtk::gdk::Key;
use shortcuts::{Binding, Controls, DISMISS, SAVE};

#[cfg(test)]
thread_local! { static TEST_OPENED: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
pub(super) fn test_open_stub() { TEST_OPENED.with(|opened| *opened.borrow_mut()=Some(Vec::new())); }
#[cfg(test)]
pub(super) fn test_opened() -> Vec<String> { TEST_OPENED.with(|opened|opened.borrow().clone().unwrap_or_default()) }
#[cfg(test)]
pub(super) fn test_open_reset() { TEST_OPENED.with(|opened| *opened.borrow_mut()=None); }

pub(super) fn activate_selected(ui: &Rc<Ui>, reveal: bool) {
    let selected = ui.state.borrow().selected;
    activate_index(ui, selected, reveal);
}

pub(super) fn activate_index(ui: &Rc<Ui>, index: usize, reveal: bool) {
    let target = {
        let state = ui.state.borrow();
        state.rows.get(index).map(|row| row.target.clone())
    };
    let Some(target) = target else { return };
    let query = ui.entry.text().to_string();
    let filter = ui.state.borrow().filter;
    if ui.state.borrow().filter != Filter::History {
        let entering_folder = matches!(&target, Target::File(hit) if hit.kind == "folder" && hit.segment == "browse");
        if !entering_folder {
            remember_query(ui);
        }
    }
    match target {
        Target::Quick(action) => {
            if matches!(action, Action::None | Action::InspectProcesses { .. }) {
                return;
            }
            if execute_quick(ui, &action) {
                record_history_use(ui, &query, filter, &Target::Quick(action.clone()));
                dismiss_panel(ui);
            }
        }
        Target::File(hit) => {
            if !reveal && hit.kind == "folder" && hit.segment == "browse" {
                browse_into(ui, &hit.path);
                return;
            }
            let mut used = true;
            if reveal && note_source(&hit) == Some("joplin") {
                // There is no file to show: put the note's own link on the clipboard instead.
                if let Some(uri) = note_open_uri(&hit) {
                    ui.window.clipboard().set_text(&uri);
                }
            } else if reveal {
                reveal_path(ui, &hit.path);
                record_history_use(ui, &query, filter, &Target::File(hit));
                return;
            } else {
                if open_hit(ui, &hit) {
                    record_recent_file(ui, &hit);
                } else if media_preview::is_media(&hit) {
                    if let Some(preview) = ui.media_preview.borrow().as_ref() {
                        preview.set_status(launcher_text(
                            "Could not open the default application. Choose an application from Open With.",
                            "تعذّر فتح التطبيق الافتراضي. اختر تطبيقًا من قائمة فتح باستخدام.",
                        ));
                    }
                    return;
                } else {
                    used = false;
                }
            }
            if used { record_history_use(ui, &query, filter, &Target::File(hit)); }
            dismiss_panel(ui);
        }
    }
}

pub(super) fn browse_into(ui: &Rc<Ui>, path: &str) {
    ui.entry.set_text(&format!("{}/", path.trim_end_matches('/')));
    ui.entry.set_position(-1);
    ui.entry.grab_focus();
}

/// Open a matching location when the configured application supports it, otherwise open the file normally.
/// Where a note opens: its own app, never a text editor looking at a virtual path.
fn open_request(hit:&FileHit)->snapx_app::actions::OpenRequest {
    let note=match note_source(hit){
        Some("joplin")=>hit.info.get("note_id").and_then(Value::as_str).or_else(||snapx::notes::joplin::note_id(&hit.path)).map(|id|snapx_app::actions::NoteTarget::Joplin{id:id.into()}),
        Some("obsidian")=>Some(snapx_app::actions::NoteTarget::Obsidian),_=>None,
    };
    snapx_app::actions::OpenRequest{path:hit.path.clone(),kind:hit.kind.clone(),segment:hit.segment.clone(),location:hit.loc,focus:hit.focus,note}
}
pub(super) fn note_open_uri(hit:&FileHit)->Option<String>{snapx_app::actions::note_uri(&open_request(hit))}
pub(super) fn hit_in_scope(hit: &FileHit) -> bool {
    if hit.segment != "fuzzy_name" { return true; }
    // A scope can change after a row was displayed but before the next poll.
    let settings = query_session::snapshot();
    snapx_app::quick::name_search::live_path_in_scope(&hit.path, settings.scope(), hit.kind == "folder")
}

pub(super) fn open_hit(ui: &Rc<Ui>, hit: &FileHit) -> bool {
    if !hit_in_scope(hit) { return false; }
    #[cfg(test)]
    if TEST_OPENED.with(|opened| {
        if let Some(list)=opened.borrow_mut().as_mut() {list.push(hit.path.clone());true} else {false}
    }) {return true;}
    let request = open_request(hit);
    if media_preview::is_media(hit) {
        return open_default_media(ui, &request);
    }
    let viewer = file_open::default_viewer(&hit.path);
    let settings = read_settings();
    let editor = settings.get("code_editor").and_then(Value::as_str).unwrap_or("");
    let plan = snapx_app::actions::plan_open(&request, &viewer, editor);
    open_with_launch_context(ui, &plan)
}

/// The shared rule for file activation: a precise viewer is tried explicitly, and anything else (including a
/// failed viewer) goes through the panel window's GIO launch context. No process-wide opener is used.
fn open_with_launch_context(
    ui: &Rc<Ui>,
    plan: &snapx_app::actions::OpenPlan,
) -> bool {
    open_plan_with(plan, &mut ViewerPorts::default(), |target| {
        snapx_app::actions::ActionPorts::open(
            &mut GtkPorts::new(ui.window.clone()),
            Path::new(target),
            "opening file",
        )
    })
}

/// Pure plan execution seam. An ordinary plan (`primary == None`) never touches the explicit viewer port; a
/// precise plan tries that viewer first and falls back exactly once through the caller's launch-context opener.
pub(super) fn open_plan_with(
    plan: &snapx_app::actions::OpenPlan,
    direct: &mut impl snapx_app::actions::OpenPorts,
    fallback: impl FnOnce(&str) -> anyhow::Result<()>,
) -> bool {
    if let Some(command) = &plan.primary {
        if direct.spawn(&command.program, &command.arguments) {
            return true;
        }
    }
    fallback(&plan.fallback).is_ok()
}

/// The explicit precise-viewer half of a plan. Media launch passes the default application's executable so a
/// packaged or wrapped player that shares a desktop ID is not silently replaced by a PATH binary.
#[derive(Default)]
struct ViewerPorts {
    allowed: Option<PathBuf>,
}

impl snapx_app::actions::OpenPorts for ViewerPorts {
    fn spawn(&mut self, program: &str, arguments: &[String]) -> bool {
        let command = match &self.allowed {
            Some(executable) => {
                if executable.file_name() != Some(std::ffi::OsStr::new(program)) {
                    return false;
                }
                executable.clone()
            }
            None => PathBuf::from(program),
        };
        Command::new(command)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    fn open_uri(&mut self, _uri: &str) -> bool {
        false
    }
}

fn open_default_media(ui: &Rc<Ui>, request: &snapx_app::actions::OpenRequest) -> bool {
    if !Path::new(&request.path).is_file() { return false; }
    let Some(app) = file_open::default_app(&request.path) else { return false };
    let plan = match app.id() {
        Some(id) => snapx_app::actions::plan_open(request, id.trim_end_matches(".desktop"), ""),
        None => snapx_app::actions::plan_open(request, "", ""),
    };
    open_plan_with(
        &plan,
        &mut ViewerPorts { allowed: Some(app.executable()) },
        |target| {
            snapx_app::actions::ActionPorts::open(
                &mut GtkPorts::new(ui.window.clone()),
                Path::new(target),
                "opening media",
            )
        },
    )
}

pub(super) fn open_path(path: &str) {
    let _ = Command::new(snapx_app::actions::opener())
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn reveal_path(ui: &Rc<Ui>, path: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("/usr/bin/open")
            .args(["-R", path])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        dismiss_panel(ui);
        return;
    }
    #[cfg(not(target_os = "macos"))]
    {
    use gtk::gio;
    let file = gio::File::for_path(path);
    let folder = file.parent().unwrap_or_else(|| file.clone());
    let context = WidgetExt::display(&ui.window).app_launch_context();
    let manager = gio::AppInfo::default_for_type("inode/directory", false);
    let startup_id = context.startup_notify_id(manager.as_ref(), std::slice::from_ref(&file));
    let generation = ui.state.borrow().debounce_generation;
    let path = path.to_owned();
    let panel = Rc::downgrade(ui);
    ui.count.set_text(launcher_text("Opening containing folder…", "جارٍ فتح المجلد المحتوي…"));
    glib::MainContext::default().spawn_local(async move {
        let result = if show_file_in_manager(&file.uri(), startup_id.as_deref().unwrap_or("")).await {
            Ok(())
        } else {
            if let Some(startup_id) = startup_id { context.launch_failed(&startup_id); }
            gio::AppInfo::launch_default_for_uri_future(&folder.uri(), Some(&context)).await
        };
        let Some(ui) = panel.upgrade() else { return };
        let still_selected = {
            let state = ui.state.borrow();
            state.debounce_generation == generation && state.rows.get(state.selected)
                .is_some_and(|row| matches!(&row.target, Target::File(hit) if hit.path == path))
        };
        if !still_selected || !ui.window.is_visible() || ui.panel_motion.is_closing() { return; }
        match result {
            Ok(()) => dismiss_panel(&ui),
            Err(error) => {
                let message = launcher_text("Could not open containing folder", "تعذّر فتح المجلد المحتوي");
                action_failure(&ui, format!("{message} ({error})"));
            }
        }
    });
    }
}

#[cfg(test)]
pub(super) fn reveal_with(path: &str, show: impl FnOnce(&str) -> bool, open: impl FnOnce(&str)) {
    snapx_app::actions::reveal_with(path,show,open);
}

#[cfg(not(target_os = "macos"))]
async fn show_file_in_manager(uri: &str, startup_id: &str) -> bool {
    use gtk::gio;
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else { return false };
    bus.call_future(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowItems",
        Some(&(vec![uri], startup_id).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
    ).await.is_ok()
}

/// Recording stays in memory and starts only after the user presses Start.
pub(super) fn toggle_selected_buffer(ui: &Rc<Ui>) {
    let path = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::File(hit) => Some(hit.path.clone()),
            _ => None,
        })
    };
    if let Some(path) = path { toggle_buffer_path(ui, &path); }
}

pub(super) fn toggle_buffer_path(ui: &Rc<Ui>, path: &str) {
    let result = ui.file_buffer.borrow_mut().toggle(path);
    let message = match result {
        Ok(true) => format!("Added to buffer · {} items", ui.file_buffer.borrow().paths().len()),
        Ok(false) => format!("Removed from buffer · {} items", ui.file_buffer.borrow().paths().len()),
        Err(error) => error.to_string(),
    };
    ui.preview_key.borrow_mut().clear();
    show_preview(ui);
    ui.count.set_text(&message);
}

pub(super) fn render_file_buffer(ui: &Rc<Ui>, list: &gtk::Box, count: &gtk::Label) {
    clear_box(list);
    let paths = ui.file_buffer.borrow().paths().to_vec();
    count.set_text(&format!("{} item{}", paths.len(), if paths.len() == 1 { "" } else { "s" }));
    for path in paths {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let label = gtk::Label::new(Some(&path));
        label.set_xalign(0.0); label.set_hexpand(true); label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_tooltip_text(Some(&path));
        let remove = shortcuts::focused_button("Remove");
        let panel = ui.clone(); let weak_list = list.downgrade(); let count = count.clone();
        remove.connect_clicked(move |_| {
            panel.file_buffer.borrow_mut().remove(&path);
            if let Some(list) = weak_list.upgrade() { render_file_buffer(&panel, &list, &count); }
        });
        row.append(&label); row.append(&remove); list.append(&row);
    }
}

pub(super) fn show_file_buffer(ui: &Rc<Ui>) {
    let dialog = gtk::Window::builder().title("File buffer").transient_for(&ui.window).modal(true)
        .default_width(520.min(ui.layout_size.get().0)).default_height(420.min(ui.layout_size.get().1)).build();
    let keys = Controls::attach(&dialog);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(16); content.set_margin_bottom(16); content.set_margin_start(16); content.set_margin_end(16);
    let count = gtk::Label::new(None); count.set_xalign(0.0); content.append(&count);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let scroll = gtk::ScrolledWindow::new(); scroll.set_vexpand(true); scroll.set_min_content_height(80); scroll.set_child(Some(&list)); content.append(&scroll);
    render_file_buffer(ui, &list, &count);
    let buttons = shortcuts::action_flow();
    let copy_files_binding = Binding::alt(Key::c);
    let copy_files = keys.button(copy_files_binding, "Copy files");
    shortcuts::tooltip(&copy_files, "Copy files for pasting into a file manager", copy_files_binding);
    let panel = ui.clone(); let status = count.clone();
    copy_files.connect_clicked(move |_| {
        let paths = panel.file_buffer.borrow();
        if paths.paths().is_empty() { status.set_text("Buffer is empty"); return; }
        match copy_files_to_clipboard(paths.paths()) {
            Ok(()) => status.set_text("Files copied — paste into a file manager"),
            Err(error) => status.set_text(&format!("Could not copy files: {error}")),
        }
    });
    buttons.insert(&copy_files, -1);
    for (label, key, uri) in [("Copy paths", Key::p, false), ("Copy URIs", Key::u, true)] {
        let copy = keys.button(Binding::alt(key), label);
        let panel = ui.clone();
        copy.connect_clicked(move |_| {
            let paths = panel.file_buffer.borrow();
            if paths.paths().is_empty() { return; }
            let text = paths.paths().iter().map(|path| if uri {
                gtk::gio::File::for_path(path).uri().to_string()
            } else { path.clone() }).collect::<Vec<_>>().join("\n");
            if let Some(display) = gtk::gdk::Display::default() { display.clipboard().set_text(&text); }
        });
        buttons.insert(&copy, -1);
    }
    content.append(&buttons);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let clear = keys.button(Binding::alt(Key::r), "Clear");
    let panel = ui.clone(); let weak_list = list.downgrade(); let count = count.clone();
    clear.connect_clicked(move |_| {
        panel.file_buffer.borrow_mut().clear();
        if let Some(list) = weak_list.upgrade() { render_file_buffer(&panel, &list, &count); }
    });
    buttons.append(&clear);
    let close = keys.button(DISMISS, "Close"); let weak_dialog = dialog.downgrade();
    close.connect_clicked(move |_| { if let Some(dialog) = weak_dialog.upgrade() { dialog.close(); } });
    buttons.append(&close); content.append(&buttons);
    dialog.set_child(Some(&content));
    let panel = ui.clone();
    dialog.connect_close_request(move |_| { panel.preview_key.borrow_mut().clear(); show_preview(&panel); glib::Propagation::Proceed });
    dialog.present();
}

/// Run an action and leave the panel visible with an explanation if it fails.
fn action_context(ui:&Rc<Ui>)->snapx_app::actions::ClientContext {
    snapx_app::actions::ClientContext::gtk(ui.state.borrow().debounce_generation)
}

fn action_failure(ui:&Rc<Ui>,error:impl std::fmt::Display)->bool {
    let message=format!("Action failed: {error}");ui.status.set_text("Action failed");ui.count.set_text(&message);ui.count.set_tooltip_text(Some(&message));false
}

pub(super) fn execute_quick(ui: &Rc<Ui>, action: &Action) -> bool {
    let row_kind = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).map(|row| row.kind.clone()).unwrap_or_default()
    };
    execute_quick_for_row(ui, action, &row_kind)
}

pub(super) fn execute_quick_for_row(ui: &Rc<Ui>, action: &Action, row_kind: &str) -> bool {
    use snapx_app::actions::{ActionDecision,decide};
    if !ui.launcher.action_allowed(action, row_kind, query_session::snapshot().value()) {
        return action_failure(ui, "This launcher provider or action is disabled in Settings.");
    }
    let row_kind = row_kind.to_string();
    match decide(action,&action_context(ui)) {
        ActionDecision::Ready(prepared)=>{
            let mut ports=GtkPorts::new(ui.window.clone());
            let result=snapx_app::actions::dispatch(prepared,&ui.launcher,&mut ports);
            match result {Ok(_)=>{if let Action::Copy{text}=action{remember_picker_selection(ui,text);}true},Err(error)=>action_failure(ui,format!("{error:#}"))}
        }
        ActionDecision::UiRequired(request)=>execute_ui(ui,request,ui.previous_window.borrow().clone()),
        ActionDecision::ConfirmationRequired(request)=>{
            if matches!(request.action(),Action::System{id} if id=="close_window") && ui.previous_window.borrow().is_none(){return action_failure(ui,"No previously focused window was available when Snapx opened");}
            let message=if let Action::DeleteEvent{date,title,..}=request.action(){format!("Delete {title} ({date})? This deletes the whole series and completes its reminders.")}else{request.message.to_string()};
            let dialog=gtk::Dialog::builder().title(request.title).transient_for(&ui.window).modal(true).build();
            super::shortcuts::response_button(&dialog, "Cancel", gtk::ResponseType::Cancel);super::shortcuts::response_button(&dialog, request.accept, gtk::ResponseType::Accept);dialog.set_default_response(gtk::ResponseType::Cancel);
            let label=gtk::Label::new(Some(&message));label.set_wrap(true);label.set_margin_top(18);label.set_margin_bottom(18);label.set_margin_start(18);label.set_margin_end(18);dialog.content_area().append(&label);
            let pending=RefCell::new(Some(request));let weak=Rc::downgrade(ui);let target=ui.previous_window.borrow().clone();
            dialog.connect_response(move|dialog,response|{
                let request=pending.borrow_mut().take();dialog.close();let Some(request)=request else{return};
                if response!=gtk::ResponseType::Accept{return;}
                let Some(ui)=weak.upgrade()else{return};
                if !ui.launcher.action_allowed(request.action(), &row_kind, query_session::snapshot().value()) {
                    action_failure(&ui, "This launcher provider or action is disabled in Settings.");
                    return;
                }
                match request.approve(&action_context(&ui)){
                    Ok(request)=>{if execute_ui(&ui,request,target.clone()){dismiss_panel(&ui);}},
                    Err(error)=>{action_failure(&ui,error);}
                }
            });dialog.present();false
        }
        ActionDecision::Rejected(error)=>action_failure(ui,error),
    }
}

fn execute_ui(ui:&Rc<Ui>,request:snapx_app::actions::UiRequest,previous_window:Option<String>)->bool {
    use snapx_app::actions::UiEffect;
    let action=request.action();
    let correct=match request.effect(){
        UiEffect::Agent=>matches!(action,Action::Agent{..}),UiEffect::Omarchy=>matches!(action,Action::OmarchyMenu{..}),
        UiEffect::ClipboardCapture=>matches!(action,Action::SetClipboardCapture{..}),UiEffect::System=>matches!(action,Action::System{..}),
        UiEffect::Snippets=>matches!(action,Action::EditSnippets),UiEffect::History=>matches!(action,Action::ReopenHistory{..}),
        UiEffect::Note=>matches!(action,Action::OpenNote{..}),UiEffect::FileBuffer=>matches!(action,Action::OpenFileBuffer|Action::AddBundleToBuffer),
        UiEffect::DeleteEvent=>matches!(action,Action::DeleteEvent{..}),UiEffect::Quicklinks=>matches!(action,Action::EditQuicklinks),UiEffect::BackupReview=>matches!(action,Action::RestoreBackup{..}),UiEffect::BackupExport=>matches!(action,Action::ExportBackup{..}),
        UiEffect::StartTimer=>matches!(action,Action::StartTimer{..}),UiEffect::CancelTimer=>matches!(action,Action::CancelTimer{..}),UiEffect::Search=>matches!(action,Action::SetSearch{..}),
        UiEffect::Container=>matches!(action,Action::Container{..}),UiEffect::TerminateProcesses=>matches!(action,Action::TerminateProcesses{..}),UiEffect::KillApp=>matches!(action,Action::KillApp{..}),
    };
    if !correct{return action_failure(ui,"Action adapter mismatch");}
    #[cfg(target_os = "macos")]
    if matches!(action, Action::Agent { .. } | Action::OmarchyMenu { .. }) {
        return action_failure(ui, "This action is unavailable on macOS");
    }
    let ticket=request.ticket();

    if let Action::Agent { prompt } = action {
        if ui.omarchy_pending.replace(true) { return false; }
        ui.status.set_text("Opening default agent…");
        let (sender, receiver) = mpsc::channel();
        let prompt = prompt.clone();
        let query = ui.entry.text().to_string();
        let filter = ui.state.borrow().filter;
        let target = Target::Quick(action.clone());
        let history_context=filter_controls::context(ui,filter,&query,ui.state.borrow().query_image.is_some());
        std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::agent::launch(&prompt).map_err(|e| format!("{e:#}"))); });
        let weak = Rc::downgrade(ui);
        glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
            let Some(panel) = weak.upgrade() else { return glib::ControlFlow::Break };
            match receiver.try_recv() {
                Ok(Ok(())) => { panel.omarchy_pending.set(false); if ticket.complete(&ticket.context()){record_history_use_in_context(&panel, &query, filter, &target,history_context.as_ref()); dismiss_panel(&panel);} glib::ControlFlow::Break }
                Ok(Err(error)) => { panel.omarchy_pending.set(false); panel.status.set_text("Action failed"); panel.count.set_text(&error); panel.count.set_tooltip_text(Some(&error)); glib::ControlFlow::Break }
                Err(TryRecvError::Disconnected) => { panel.omarchy_pending.set(false); panel.status.set_text("Action failed"); panel.count.set_text("Agent launch stopped unexpectedly"); glib::ControlFlow::Break }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            }
        });
        return false;
    }
    if let Action::OmarchyMenu { id, fingerprint } = action {
        if ui.omarchy_pending.get() { return false; }
        let start = {
            let weak = Rc::downgrade(ui); let id = id.clone(); let fingerprint = fingerprint.clone();
            let query = ui.entry.text().to_string();
            let filter = ui.state.borrow().filter;
            let history_context=filter_controls::context(ui,filter,&query,ui.state.borrow().query_image.is_some());
            move || {
                let Some(panel) = weak.upgrade() else { return };
                if panel.omarchy_pending.replace(true) { return; }
                panel.status.set_text("Opening Omarchy action…");
                let (sender, receiver) = mpsc::channel();
                let target = Target::Quick(Action::OmarchyMenu { id: id.clone(), fingerprint: fingerprint.clone() });
                let query = query.clone();
                let id = id.clone(); let fingerprint = fingerprint.clone();
                std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::omarchy::execute(&id, &fingerprint).map_err(|e| format!("{e:#}"))); });
                let weak = Rc::downgrade(&panel);
                glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                    let Some(panel) = weak.upgrade() else { return glib::ControlFlow::Break };
                    match receiver.try_recv() {
                        Ok(Ok(())) => { panel.omarchy_pending.set(false); if ticket.complete(&ticket.context()){record_history_use_in_context(&panel, &query, filter, &target,history_context.as_ref()); dismiss_panel(&panel);} glib::ControlFlow::Break }
                        Ok(Err(error)) => { panel.omarchy_pending.set(false); panel.status.set_text("Action failed"); panel.count.set_text(&error); glib::ControlFlow::Break }
                        Err(TryRecvError::Disconnected) => { panel.omarchy_pending.set(false); panel.status.set_text("Action failed"); panel.count.set_text("Omarchy action stopped unexpectedly"); glib::ControlFlow::Break }
                        Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    }
                });
            }
        };
        start();
        return false;
    }
    if let Action::SetClipboardCapture { enabled } = action {
        match ui.launcher.execute(action) {
            Ok(()) => {
                refresh(ui);
                let message = if *enabled { "Clipboard capture resumed" } else { "Clipboard capture paused" };
                ui.status.set_text(message); ui.count.set_text(message);
            }
            Err(error) => { ui.status.set_text("Action failed"); ui.count.set_text(&format!("Could not update clipboard capture: {error:#}")); }
        }
        return false;
    }
    if matches!(action, Action::EditSnippets) {
        snippet_manager_ui::show(&ui.window, snapx_app::quick::snippets::Snippets::default_path());
        return false;
    }
    match action {
        Action::ReopenHistory { query, mode, id } => {
            filter_controls::reopen(ui,query,mode,id.as_deref());
            return false;
        }
        Action::OpenNote { id } => {
            if snapx_app::quick::notes::read(&snapx_app::quick::notes::directory(), id).is_ok() {
                let mut history = ui.history.borrow_mut();
                history.record_recent("local_note", id, Value::Null);
                let _ = history.save_default();
            }
            let panel = ui.clone();
            note_editor::show(&ui.window, id.clone(), Rc::new(move || refresh(&panel)), ui.layout_size.get().0, ui.layout_size.get().1);
            return false;
        }
        Action::OpenFileBuffer => { show_file_buffer(ui); return false; }
        Action::AddBundleToBuffer => {
            if query_session::current(ui).is_none() || snapx::decision::bundle::company(&ui.entry.text()).is_none() {
                return action_failure(ui, "Run the bundle search again");
            }
            let paths: Vec<_> = ui.state.borrow().file_rows.iter().filter_map(|row| {
                match &row.target {
                    Target::File(hit) => Some(hit.path.clone()),
                    Target::Quick(_) => None,
                }
            }).collect();
            if paths.is_empty() || !ticket.complete(&ticket.context()) { return false; }
            let result = ui.file_buffer.borrow_mut().add_files(&paths);
            if let Err(error) = result { return action_failure(ui, error); }
            show_file_buffer(ui);
            return false;
        }
        Action::DeleteEvent { id, .. } => {
            if !ticket.complete(&ticket.context()){return false;}
            let reminder_dir=snapx_app::quick::reminders::directory();
            let deletion=snapx_app::quick::reminders::list(&reminder_dir).and_then(|items|{
                for reminder in items.into_iter().filter(|r|r.event_id==*id){snapx_app::quick::reminders::complete(&reminder_dir,&reminder.id)?;}
                snapx_app::quick::events::delete(&snapx_app::quick::events::directory(),id)
            });
            match deletion {Ok(())=>{refresh(ui);ui.status.set_text("Event deleted");},Err(error)=>{ui.status.set_text("Could not delete event");ui.count.set_text(&error.to_string());}}
            return false;
        }
        Action::EditQuicklinks => { show_quicklinks_manager(ui); return false; }
        Action::RestoreBackup { source } => {
            review_backup_restore(ui, source.clone());
            return false;
        }
        Action::ExportBackup { destination } => {
            let destination = destination.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result = snapx_app::quick::backup::export_default(Path::new(&destination)).map_err(|e| format!("{e:#}"));
                let _ = sender.send((destination, result));
            });
            ui.status.set_text("Exporting backup…");
            let panel = Rc::downgrade(ui);
            glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                let Some(panel) = panel.upgrade() else { return glib::ControlFlow::Break };
                match receiver.try_recv() {
                    Ok((destination, Ok(()))) => { panel.status.set_text("Backup exported"); panel.count.set_text(&format!("Saved to {destination}")); glib::ControlFlow::Break }
                    Ok((_, Err(error))) => { panel.status.set_text("Backup failed"); panel.count.set_text(&error); panel.count.set_tooltip_text(Some(&error)); glib::ControlFlow::Break }
                    Err(TryRecvError::Disconnected) => { panel.status.set_text("Backup failed"); glib::ControlFlow::Break }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                }
            });
            return false;
        }
        Action::StartTimer { seconds, name } => {
            let seconds = *seconds;
            let name = name.clone();
            let generation = ui.launcher.timer.borrow_mut().start(&name, seconds, std::time::Instant::now());
            let launcher = Rc::downgrade(&ui.launcher);
            glib::timeout_add_local_once(Duration::from_secs(seconds), move || {
                if let Some(launcher) = launcher.upgrade() {
                    finish_timer_and_notify(&mut launcher.timer.borrow_mut(), &name, generation, seconds, std::time::Instant::now());
                }
            });
            return true;
        }
        Action::CancelTimer { name } => { ui.launcher.timer.borrow_mut().cancel(name); return true; }
        Action::SetSearch { text } => {
            ui.entry.set_text(text);
            ui.entry.set_position(-1);
            ui.entry.grab_focus();
            return false;
        }
        Action::Container { engine, id, operation, .. } => {
            let settings = read_settings();
            if !engine.enabled(&settings) { ui.status.set_text("Container integration is disabled"); return false; }
            let engine = *engine; let id = id.clone(); let operation = *operation;
            let shell = settings.get("containers_shell").and_then(Value::as_str).unwrap_or("sh").to_string();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::containers::execute(engine, &id, operation, &shell)); });
            ui.status.set_text("Running container action…");
            let weak = Rc::downgrade(ui);
            glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
                match receiver.try_recv() {
                    Ok(Ok(())) => { refresh(&ui); ui.status.set_text("Container action completed"); glib::ControlFlow::Break }
                    Ok(Err(error)) => { ui.status.set_text("Container action failed"); ui.count.set_text(&error); ui.count.set_tooltip_text(Some(&error)); glib::ControlFlow::Break }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => { ui.status.set_text("Container action failed"); glib::ControlFlow::Break }
                }
            });
            return false;
        }
        Action::TerminateProcesses { processes, name, .. } => {
            match snapx_app::quick::resource::terminate(processes) {
                Ok(count) => { ui.status.set_text(&format!("Terminated {name} ({count} processes)")); return true; }
                Err(error) => { ui.status.set_text("Termination failed"); ui.count.set_text(&format!("Could not terminate {name}: {error}")); return false; }
            }
        }
        Action::KillApp { pids, name } => {
            match snapx_app::quick::kill::kill_pids(pids) {
                Ok(count) => {
                    let msg = format!("Killed {name} ({count} processes)");
                    ui.status.set_text(&msg);
                    ui.count.set_text(&msg);
                    return true;
                }
                Err(error) => {
                    ui.status.set_text("Kill failed");
                    ui.count.set_text(&format!("Could not kill {name}: {error}"));
                    return false;
                }
            }
        }
        _ => {}
    }
    let result = match action {
        Action::System { id } if window_actions::handles(id) => window_actions::execute(id, previous_window.as_deref()).map_err(anyhow::Error::msg),
        _ => ui.launcher.execute(action),
    };
    match result {
        Ok(()) => {
            if let Action::Copy { text } = action { remember_picker_selection(ui, text); }
            true
        },
        Err(error) => {
            let message = format!("Action failed: {error:#}");
            ui.status.set_text("Action failed");
            ui.count.set_text(&message);
            ui.count.set_tooltip_text(Some(&message));
            false
        }
    }
}

pub(super) fn reload_quicklinks(list: &gtk::ListBox, path: &Path, links: &RefCell<Vec<snapx_app::quick::quicklinks::Link>>, error: &gtk::Label) {
    while let Some(child) = list.first_child() { list.remove(&child); }
    match snapx_app::quick::quicklinks::read_for_edit(path) {
        Ok(items) => {
            for item in &items {
                let row = gtk::Label::new(Some(&format!("{}  ·  {}", item.name, item.target)));
                row.set_xalign(0.0); row.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                row.set_margin_top(6); row.set_margin_bottom(6); list.append(&row);
            }
            *links.borrow_mut() = items; error.set_text("");
        }
        Err(e) => { links.borrow_mut().clear(); error.set_text(&format!("Cannot read quicklinks: {e:#}")); }
    }
}

pub(super) fn show_quicklinks_manager(ui: &Rc<Ui>) {
    use snapx_app::quick::quicklinks::{self, Change, Kind, Link};
    let path = ui.launcher.snippets.path().with_file_name("quicklinks.json");
    let dialog = gtk::Window::builder().title("Quicklinks").transient_for(&ui.window).modal(true)
        .default_width(520.min(ui.layout_size.get().0)).default_height(540.min(ui.layout_size.get().1)).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(16); content.set_margin_bottom(16); content.set_margin_start(16); content.set_margin_end(16);
    let list = gtk::ListBox::new(); list.set_selection_mode(gtk::SelectionMode::Single);
    let scroll = gtk::ScrolledWindow::new(); scroll.set_vexpand(true); scroll.set_min_content_height(100); scroll.set_child(Some(&list)); content.append(&scroll);
    let links = Rc::new(RefCell::new(Vec::<Link>::new()));
    let original = Rc::new(RefCell::new(None::<Link>));
    let name = gtk::Entry::new(); name.set_placeholder_text(Some("Name"));
    let kind = gtk::DropDown::from_strings(&["File", "Folder", "App", "URL"]);
    let target = gtk::Entry::new(); target.set_placeholder_text(Some("Absolute path, app ID, or https:// URL"));
    content.append(&gtk::Label::new(Some("Name"))); content.append(&name);
    content.append(&gtk::Label::new(Some("Type"))); content.append(&kind);
    content.append(&gtk::Label::new(Some("Target"))); content.append(&target);
    let error = gtk::Label::new(None); error.set_wrap(true); error.set_xalign(0.0); content.append(&error);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let keys = Controls::attach(&dialog);
    let new_button = keys.button(Binding::alt(Key::n), "New");
    let save = keys.button(SAVE, "Save");
    let delete = keys.button(Binding::alt(Key::d), "Delete…");
    let close = keys.button(DISMISS, "Close");
    let weak_dialog = dialog.downgrade();
    close.connect_clicked(move |_| { if let Some(dialog) = weak_dialog.upgrade() { dialog.close(); } });
    buttons.append(&new_button); buttons.append(&save); buttons.append(&delete); buttons.append(&close); content.append(&buttons);
    {
        let links = links.clone(); let original = original.clone(); let name = name.clone(); let kind = kind.clone(); let target = target.clone();
        list.connect_row_selected(move |_, selected| {
            let Some(row) = selected else { return };
            let Some(item) = links.borrow().get(row.index() as usize).cloned() else { return };
            name.set_text(&item.name); target.set_text(&item.target);
            kind.set_selected(match item.kind { Kind::File => 0, Kind::Folder => 1, Kind::App => 2, Kind::Url => 3 });
            *original.borrow_mut() = Some(item);
        });
    }
    {
        let list = list.clone(); let original = original.clone(); let name = name.clone(); let target = target.clone(); let kind = kind.clone(); let error = error.clone();
        new_button.connect_clicked(move |_| { list.unselect_all(); *original.borrow_mut() = None; name.set_text(""); target.set_text(""); kind.set_selected(0); error.set_text(""); });
    }
    {
        let path = path.clone(); let original = original.clone(); let name = name.clone(); let target = target.clone(); let kind = kind.clone(); let list = list.clone(); let links = links.clone(); let error = error.clone();
        save.connect_clicked(move |_| {
            let item = Link { name: name.text().trim().to_string(), target: target.text().trim().to_string(), kind: match kind.selected() { 1 => Kind::Folder, 2 => Kind::App, 3 => Kind::Url, _ => Kind::File } };
            let change = match original.borrow().clone() { Some(original) => Change::Update { original, replacement: item }, None => Change::Create(item) };
            match quicklinks::change(&path, change) {
                Ok(()) => { *original.borrow_mut() = None; name.set_text(""); target.set_text(""); reload_quicklinks(&list, &path, &links, &error); }
                Err(e) => error.set_text(&format!("Could not save: {e:#}")),
            }
        });
    }
    {
        let parent = dialog.downgrade(); let original = original.clone(); let path = path.clone(); let list = list.clone(); let links = links.clone(); let error = error.clone(); let name = name.clone(); let target = target.clone();
        delete.connect_clicked(move |_| {
            let Some(item) = original.borrow().clone() else { error.set_text("Select a quicklink to delete."); return };
            let Some(parent) = parent.upgrade() else { return };
            let confirm = gtk::Dialog::builder().title("Delete quicklink?").transient_for(&parent).modal(true).build();
            super::shortcuts::response_button(&confirm, "Cancel", gtk::ResponseType::Cancel); super::shortcuts::response_button(&confirm, "Delete", gtk::ResponseType::Accept); confirm.set_default_response(gtk::ResponseType::Cancel);
            let label = gtk::Label::new(Some(&format!("Delete quicklink {}?", item.name))); label.set_margin_top(16); label.set_margin_bottom(16); label.set_margin_start(16); label.set_margin_end(16); confirm.content_area().append(&label);
            let path = path.clone(); let original = original.clone(); let list = list.clone(); let links = links.clone(); let error = error.clone(); let name = name.clone(); let target = target.clone();
            confirm.connect_response(move |dialog, response| {
                dialog.close(); if response != gtk::ResponseType::Accept { return; }
                match quicklinks::change(&path, Change::Delete(item.clone())) {
                    Ok(()) => { *original.borrow_mut() = None; name.set_text(""); target.set_text(""); reload_quicklinks(&list, &path, &links, &error); }
                    Err(e) => error.set_text(&format!("Could not delete: {e:#}")),
                }
            });
            confirm.present();
        });
    }
    reload_quicklinks(&list, &path, &links, &error);
    dialog.set_child(Some(&content)); dialog.present();
}

pub(super) fn show_reminder_dialog(ui: &Rc<Ui>, event: snapx_app::quick::events::Event) {
    let dialog = gtk::Dialog::builder().title("Add reminder").transient_for(&ui.window).modal(true).build();
    super::shortcuts::response_button(&dialog, "Cancel", gtk::ResponseType::Cancel);
    super::shortcuts::response_button(&dialog, "Add reminder", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(16); content.set_margin_bottom(16); content.set_margin_start(16); content.set_margin_end(16);
    let label = gtk::Label::new(Some(&format!("{} · {}\nEnter local time (HH:MM). Notifications only while Snapx is running.", event.title, event.date)));
    label.set_wrap(true); content.append(&label);
    let time = gtk::Entry::new(); time.set_placeholder_text(Some("HH:MM")); content.append(&time);
    let error = gtk::Label::new(None); error.set_wrap(true); content.append(&error);
    dialog.content_area().append(&content);
    let weak = Rc::downgrade(ui);
    dialog.connect_response(move |dialog, response| {
        if response != gtk::ResponseType::Accept { dialog.close(); return; }
        let exists = snapx_app::quick::events::list(&snapx_app::quick::events::directory(), Some(&event.date))
            .is_ok_and(|items| items.iter().any(|e| e.id == event.id));
        if !exists { error.set_text("Event no longer exists or is outside the event list limit."); return; }
        match snapx_app::quick::reminders::create(&snapx_app::quick::reminders::directory(), &event, time.text().trim(), chrono::Utc::now()) {
            Ok(_) => { dialog.close(); if let Some(panel) = weak.upgrade() { panel.status.set_text("Reminder scheduled"); } }
            Err(e) => error.set_text(&e.to_string()),
        }
    });
    dialog.present();
}

pub(super) fn review_backup_restore(ui: &Rc<Ui>, source: String) {
    let (sender, receiver) = mpsc::channel();
    let path = source.clone();
    std::thread::spawn(move || {
        let result = snapx_app::quick::backup::preview_restore_default(Path::new(&path)).map_err(|e| format!("{e:#}"));
        let _ = sender.send(result);
    });
    ui.status.set_text("Inspecting backup…");
    let panel = Rc::downgrade(ui);
    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
        let Some(panel) = panel.upgrade() else { return glib::ControlFlow::Break };
        match receiver.try_recv() {
            Ok(Ok(preview)) => {
                panel.status.set_text("Review backup restore");
                let dialog = gtk::Dialog::builder().title("Review backup restore").transient_for(&panel.window).modal(true).default_width(550).default_height(420).build();
                super::shortcuts::response_button(&dialog, "Cancel", gtk::ResponseType::Cancel);
                super::shortcuts::response_button(&dialog, "Restore missing files", gtk::ResponseType::Accept);
                dialog.set_default_response(gtk::ResponseType::Cancel);
                let text = format!("Backup: {source}\n\nFiles to restore ({}):\n{}\n\nExisting files kept ({}):\n{}\n\nExisting files will never be overwritten. If interrupted, some files may already have been restored. The index is excluded. Past-due reminders will not notify after restore.",
                    preview.missing.len(), preview.missing.join("\n"), preview.conflicts.len(), preview.conflicts.join("\n"));
                let label = gtk::Label::new(Some(&text)); label.set_wrap(true); label.set_selectable(true); label.set_xalign(0.0);
                label.set_margin_top(16); label.set_margin_bottom(16); label.set_margin_start(16); label.set_margin_end(16);
                let scroll = gtk::ScrolledWindow::new(); scroll.set_vexpand(true); scroll.set_child(Some(&label));
                dialog.content_area().append(&scroll);
                let weak = Rc::downgrade(&panel);
                let source = source.clone();
                let review = RefCell::new(Some(preview));
                dialog.connect_response(move |dialog, response| {
                    dialog.close();
                    if response != gtk::ResponseType::Accept { return; }
                    let Some(panel) = weak.upgrade() else { return };
                    let (sender, receiver) = mpsc::channel();
                    let source = source.clone();
                    let preview = std::mem::replace(&mut *review.borrow_mut(), None);
                    let Some(preview) = preview else { return };
                    std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::backup::restore_default(Path::new(&source), &preview).map_err(|e| format!("{e:#}"))); });
                    panel.status.set_text("Restoring missing files…");
                    let weak = Rc::downgrade(&panel);
                    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                        let Some(panel) = weak.upgrade() else { return glib::ControlFlow::Break };
                        match receiver.try_recv() {
                            Ok(Ok(result)) => { panel.status.set_text("Restore finished"); panel.count.set_text(&format!("{} restored · {} existing files kept", result.restored, result.conflicts)); glib::ControlFlow::Break }
                            Ok(Err(error)) => { panel.status.set_text("Restore stopped"); panel.count.set_text(&error); panel.count.set_tooltip_text(Some(&error)); glib::ControlFlow::Break }
                            Err(TryRecvError::Disconnected) => { panel.status.set_text("Restore stopped unexpectedly; some files may have been restored"); glib::ControlFlow::Break }
                            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                        }
                    });
                });
                dialog.present();
                glib::ControlFlow::Break
            }
            Ok(Err(error)) => { panel.status.set_text("Cannot inspect backup"); panel.count.set_text(&error); panel.count.set_tooltip_text(Some(&error)); glib::ControlFlow::Break }
            Err(TryRecvError::Disconnected) => { panel.status.set_text("Cannot inspect backup"); glib::ControlFlow::Break }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
        }
    });
}

/// Show a confirmation before deleting clipboard history.
pub(super) fn confirm_clipboard_action(ui: &Rc<Ui>, action: Action) {
    let (title, description, button) = match &action {
        Action::DeleteClipboard { .. } => ("Delete clipboard entry?", "This removes the selected entry, including if it is pinned.", "Delete"),
        Action::ClearClipboard => ("Clear clipboard history?", "This removes all unpinned entries. Pinned entries are kept.", "Clear history"),
        _ => return,
    };
    let dialog = gtk::Dialog::builder().title(title).transient_for(&ui.window).modal(true).build();
    super::shortcuts::response_button(&dialog, "Cancel", gtk::ResponseType::Cancel);
    super::shortcuts::response_button(&dialog, button, gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let label = gtk::Label::new(Some(description));
    label.set_wrap(true);
    label.set_margin_top(18); label.set_margin_bottom(18);
    label.set_margin_start(18); label.set_margin_end(18);
    dialog.content_area().append(&label);
    let panel = ui.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response == gtk::ResponseType::Accept && execute_quick_for_row(&panel, &action, "clipboard") { refresh(&panel); }
    });
    dialog.present();
}

pub(super) fn confirm_selected_clipboard(ui: &Rc<Ui>, clear: bool) -> bool {
    let action = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::Quick(Action::CopyClipboard { id, text, .. } | Action::RestoreClipboardImage { id, text, .. } | Action::RestoreClipboardFiles { id, text, .. }) => Some(if clear {
                Action::ClearClipboard
            } else { Action::DeleteClipboard { id: *id, text: text.clone() } }),
            _ => None,
        })
    };
    if let Some(action) = action { confirm_clipboard_action(ui, action); true } else { false }
}

pub(super) fn toggle_clipboard_pin(ui: &Rc<Ui>) -> bool {
    let action = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::Quick(Action::CopyClipboard { id, pinned, .. } | Action::RestoreClipboardImage { id, pinned, .. } | Action::RestoreClipboardFiles { id, pinned, .. }) => Some(Action::PinClipboard { id: *id, pinned: !pinned }),
            _ => None,
        })
    };
    if let Some(action) = action {
        if execute_quick(ui, &action) { refresh(ui); }
        true
    } else { false }
}

pub(super) fn finish_timer_and_notify(timer: &mut snapx_app::quick::timer::Timer, name: &str, generation: u64, seconds: u64, now: std::time::Instant) -> bool {
    if !timer.finish(name, generation, now) { return false; }
    let name = name.to_string();
    std::thread::spawn(move || {
        if let Err(error) = notify_timer(&name, seconds) { eprintln!("Timer notification failed: {error}"); }
    });
    true
}

pub(super) fn notify_reminder(title: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        return macos_services::notify("Event reminder", title);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let hints = std::collections::HashMap::<String, glib::Variant>::new();
        let args = ("Snapx", 0u32, "x-office-calendar-symbolic", "Event reminder", title, Vec::<String>::new(), hints, -1i32).to_variant();
        gtk::gio::bus_get_sync(gtk::gio::BusType::Session, None::<&gtk::gio::Cancellable>)
            .and_then(|bus| bus.call_sync(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Notify", Some(&args), None,
                gtk::gio::DBusCallFlags::NONE, 2000, None::<&gtk::gio::Cancellable>).map(|_| ()))
            .map_err(|error| error.to_string())
    }
}

/// Send via the desktop notification service; the caller runs this off the GTK thread.
pub(super) fn notify_timer(name: &str, seconds: u64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        return macos_services::notify("Timer finished", &format!("Timer {name} ({seconds} seconds) has finished."));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let hints = std::collections::HashMap::<String, glib::Variant>::new();
        let args = ("Snapx", 0u32, "preferences-system-time-symbolic", "Timer finished",
            format!("Timer {name} ({seconds} seconds) has finished."), Vec::<String>::new(), hints, -1i32).to_variant();
        gtk::gio::bus_get_sync(gtk::gio::BusType::Session, None::<&gtk::gio::Cancellable>)
            .and_then(|bus| bus.call_sync(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications", "Notify", Some(&args), None,
                gtk::gio::DBusCallFlags::NONE, 2000, None::<&gtk::gio::Cancellable>).map(|_| ()))
            .map_err(|error| error.to_string())
    }
}

/// Ctrl+C: the selected file's path, or the text the quick row would copy.
pub(super) fn copy_selected(ui: &Rc<Ui>) {
    {
        let state = ui.state.borrow();
        if let Some(row) = state.rows.get(state.selected) {
            if let Target::Quick(action) = &row.target {
                if !ui.launcher.action_allowed(action, &row.kind, query_session::snapshot().value()) {
                    drop(state);
                    action_failure(ui, "This launcher provider or action is disabled in Settings.");
                    return;
                }
            }
        }
    }
    let snippet = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::Quick(action @ (Action::CopySnippet { .. } | Action::RestoreClipboardImage { .. } | Action::RestoreClipboardFiles { .. })) => Some(action.clone()),
            _ => None,
        })
    };
    if let Some(action) = snippet {
        execute_quick(ui, &action);
        return;
    }
    let text = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::File(hit) => Some(file_actions::text(&hit.path, file_actions::CopyFileAs::Path)),
            Target::Quick(action) => match action {
                Action::Copy { text } | Action::CopyClipboard { text, .. } => Some(text.clone()),
                Action::OpenUrl { url } => Some(url.clone()),
                _ => Some(row.title.clone()),
            },
        })
    };
    if let Some(text) = text {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&text);
            remember_picker_selection(ui, &text);
        }
    }
}

#[cfg(test)]
mod open_plan_tests {
    use super::*;

    #[derive(Default)]
    struct RecordingViewer {
        calls: Vec<(String, Vec<String>)>,
        succeeds: bool,
    }

    impl snapx_app::actions::OpenPorts for RecordingViewer {
        fn spawn(&mut self, program: &str, arguments: &[String]) -> bool {
            self.calls.push((program.to_string(), arguments.to_vec()));
            self.succeeds
        }
        fn open_uri(&mut self, _uri: &str) -> bool {
            false
        }
    }

    #[test]
    fn an_ordinary_plan_never_touches_the_explicit_viewer_port() {
        let plan = snapx_app::actions::OpenPlan {
            primary: None,
            fallback: "/tmp/النيل $HOME; report.txt".into(),
        };
        let mut direct = RecordingViewer::default();
        let mut opened = Vec::new();
        let ok = open_plan_with(&plan, &mut direct, |target| {
            opened.push(target.to_string());
            Ok::<(), anyhow::Error>(())
        });
        assert!(ok);
        assert!(direct.calls.is_empty(), "an ordinary open must use only the GIO launch-context opener");
        assert_eq!(opened, ["/tmp/النيل $HOME; report.txt"]);
    }

    #[test]
    fn a_precise_plan_tries_the_viewer_then_falls_back_to_the_launch_context_path() {
        let plan = snapx_app::actions::OpenPlan {
            primary: Some(snapx_app::actions::OpenCommand {
                program: "evince".into(),
                arguments: vec!["-i".into(), "9".into(), "/tmp/report.pdf".into()],
            }),
            fallback: "/tmp/report.pdf".into(),
        };
        let mut direct = RecordingViewer {
            succeeds: true,
            ..Default::default()
        };
        let mut opened = Vec::new();
        assert!(open_plan_with(&plan, &mut direct, |target| {
            opened.push(target.to_string());
            Ok::<(), anyhow::Error>(())
        }));
        assert_eq!(direct.calls.len(), 1);
        assert!(opened.is_empty(), "a successful precise viewer needs no fallback");

        direct.succeeds = false;
        assert!(open_plan_with(&plan, &mut direct, |target| {
            opened.push(target.to_string());
            Ok::<(), anyhow::Error>(())
        }));
        assert_eq!(direct.calls.len(), 2);
        assert_eq!(opened, ["/tmp/report.pdf"]);
    }

    #[test]
    fn a_failing_launch_context_opener_is_reported_instead_of_reported_as_opened() {
        let plan = snapx_app::actions::OpenPlan {
            primary: None,
            fallback: "/tmp/missing.txt".into(),
        };
        let mut direct = RecordingViewer::default();
        assert!(!open_plan_with(&plan, &mut direct, |_| {
            Err(anyhow::anyhow!("no application is registered"))
        }));
    }
}
