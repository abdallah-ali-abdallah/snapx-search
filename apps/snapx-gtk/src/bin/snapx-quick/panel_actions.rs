//! Panel lifecycle: reveal, dismiss, release and the maintenance follow-ups.
use super::*;

pub(super) fn handle_launcher_shortcut(
    ui: &Rc<Ui>, launcher: &shortcuts::Controls, key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType,
) -> bool {
    use shortcuts::*;
    let menu = ui.file_menu.borrow().clone();
    if ui.document_menu.popover().is_some_and(|popover| popover.is_visible())
        || menu.as_ref().and_then(gtk::MenuButton::popover).is_some_and(|popover| popover.is_visible())
        || ui.media_preview.borrow().as_ref().and_then(|preview| preview.menu.popover())
            .is_some_and(|popover| popover.is_visible())
    {
        return false;
    }
    if DISMISS.matches(key, modifiers) {
        dismiss_panel(ui);
        return true;
    }
    if launcher.dispatch(key, modifiers) {
        return true;
    }
    if FILTERS.matches(key, modifiers) && ui.document_menu.is_mapped() {
        ui.document_menu.popup();
        return true;
    }
    if ui.preview_shortcuts.dispatch(key, modifiers) {
        return true;
    }
    if let Some(menu) = menu.as_ref().filter(|menu| menu.is_mapped()) {
        if ACTIONS.matches(key, modifiers) {
            menu.popup();
            return true;
        }
        if REVEAL.matches(key, modifiers) {
            activate_selected(ui, true);
            return true;
        }
        if BUFFER.matches(key, modifiers) {
            toggle_selected_buffer(ui);
            return true;
        }
    }
    if REVIEW_BUFFER.matches(key, modifiers) {
        show_file_buffer(ui);
        return true;
    }
    let focus = gtk::prelude::RootExt::focus(&ui.window);
    if !search_focus::is_search_focus(focus.as_ref(), &ui.entry) {
        return false;
    }
    // A clipboard image starts image search. GTK continues to handle ordinary text paste.
    if (IMAGE_PASTE.matches(key, modifiers) || IMAGE_PASTE_ALTERNATE.matches(key, modifiers))
        && paste_image_clipboard(ui)
    {
        return true;
    }
    if image_faces::active(ui) {
        if DOWN.matches(key, modifiers) {
            image_faces::focus_first(ui);
            return true;
        }
        return false;
    }
    if handle_category_or_completion(ui, key, modifiers) || ui.result_shortcuts.dispatch(key, modifiers) {
        return true;
    }
    if UP.matches(key, modifiers) {
        move_selection(ui, -1);
    } else if DOWN.matches(key, modifiers) {
        move_selection(ui, 1);
    } else if COPY.matches(key, modifiers) && ui.entry.selection_bounds().is_none() {
        copy_selected(ui);
    } else {
        return false;
    }
    true
}

/// Reopening cancels any closing frame callback before it can hide the panel.
pub(super) fn reveal_panel(ui: &Rc<Ui>) { reveal_panel_at(ui, 0); }

pub(super) fn reveal_panel_at(ui: &Rc<Ui>, timestamp: u32) {
    refresh_backdrop(ui);
    ui.panel_motion.open();
    let token = ACTIVATION_TOKEN.with(|slot| slot.borrow_mut().take());
    wayland_activation::apply(&ui.window, token.as_deref());
    if timestamp == 0 { ui.window.present(); } else { ui.window.present_with_time(timestamp); }
    #[cfg(target_os = "macos")]
    {
        // GTK can present an accessory app's hidden NSWindow at its offscreen parking origin.
        // Recenter and activate it after GTK maps the native window.
        let panel = Rc::downgrade(ui);
        glib::idle_add_local_once(move || {
            if let Some(ui) = panel.upgrade() {
                if ui.window.is_visible() && !ui.panel_motion.is_closing() {
                    macos_services::present_main_window();
                }
            }
        });
    }
    x11_window::present(&ui.window, timestamp);
    ui.entry.grab_focus();
    motion_trace::focus(&ui.window, &ui.entry);
    let settings = query_session::snapshot();
    ui.name_cache.borrow_mut().on_open(settings.scope(), ui.indexed_generation.get());
    show_maintenance_result(&ui.window);
    show_restore_followup(ui);
    // Load the vectors only when the panel is actually shown. A background Snapx keeps only the
    // keyword path warm; `schedule_release` returns the vectors once the panel stays hidden.
    let warm = ui.clone();
    glib::timeout_add_local_once(Duration::from_millis(0), move || {
        if warm.window.is_visible() && !warm.panel_motion.is_closing() { prewarm(&warm); }
    });
}

thread_local! {
    /// The startup check runs once per process; the marker itself stays until the user chooses Keep or Remove.
    static RESTORE_FOLLOWUP: Cell<bool> = const { Cell::new(false) };
}

/// After a restore, compare the restored rows with the disk and offer to remove the ones that no longer exist.
pub(super) fn show_restore_followup(ui: &Rc<Ui>) {
    if RESTORE_FOLLOWUP.get() {
        return;
    }
    let marker = match snapx::backup::pending_restore() {
        Ok(Some(marker)) => marker,
        Ok(None) => return,
        Err(error) => {
            eprintln!("Could not read the restore marker: {error:#}");
            return;
        }
    };
    RESTORE_FOLLOWUP.set(true);
    if marker.stores.is_empty() {
        show_restore_report(ui, &marker, snapx::backup::OrphanReport::default());
        return;
    }
    let settings = query_session::snapshot();
    if settings.status().is_some() {
        return;
    }
    let index = settings.index();
    let roots = settings.value().get("roots").and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<String>>())
        .unwrap_or_default();
    let stores = marker.stores.clone();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(snapx::backup::check_stores(&index, &roots, &stores));
    });
    let panel = ui.clone();
    glib::timeout_add_local(Duration::from_millis(150), move || match receiver.try_recv() {
        Ok(Ok(report)) => {
            show_restore_report(&panel, &marker, report);
            glib::ControlFlow::Break
        }
        Ok(Err(error)) => {
            eprintln!("Could not check the restored index against the disk: {error:#}");
            glib::ControlFlow::Break
        }
        Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(TryRecvError::Disconnected) => {
            eprintln!("The restored-index check stopped unexpectedly.");
            glib::ControlFlow::Break
        }
    });
}

pub(super) fn show_restore_report(ui: &Rc<Ui>, marker: &snapx::backup::RestoreMarker, report: snapx::backup::OrphanReport) {
    let restored = if marker.stores.is_empty() {
        if marker.settings_restored { "Settings were restored." } else { "Restore completed." }.to_owned()
    } else {
        format!(
            "Restored {} index store(s){}.",
            marker.stores.len(),
            if marker.settings_restored { " and settings" } else { "" }
        )
    };
    let backup = marker.backup_directory.as_deref()
        .map(|path| format!(" Previous index stores: {path}."))
        .unwrap_or_default();
    let missing_roots = report.roots.iter().filter(|root| !root.present).collect::<Vec<_>>();
    if report.checked == 0 && missing_roots.is_empty() {
        let detail = format!("{restored}{backup}");
        let dialog = gtk::MessageDialog::builder().transient_for(&ui.window).modal(true)
            .message_type(gtk::MessageType::Info).buttons(gtk::ButtonsType::None)
            .text(if marker.settings_restored { "Settings restored" } else { "Restore complete" }).secondary_text(detail).build();
        dialog.add_button("Close", gtk::ResponseType::Close);
        dialog.connect_response(|dialog, _| {
            let _ = snapx::backup::clear_restore_marker();
            dialog.close();
        });
        dialog.present();
        return;
    }
    if report.missing == 0 && missing_roots.is_empty() {
        let detail = format!(
            "{restored} All {} indexed files were found on disk.{backup}{}",
            report.checked,
            if report.inaccessible > 0 { format!(" {} file(s) could not be checked because of permissions.", report.inaccessible) } else { String::new() },
        );
        let dialog = gtk::MessageDialog::builder().transient_for(&ui.window).modal(true)
            .message_type(gtk::MessageType::Info).buttons(gtk::ButtonsType::None)
            .text("Restore complete").secondary_text(detail).build();
        dialog.add_button("Close", gtk::ResponseType::Close);
        dialog.connect_response(|dialog, _| {
            let _ = snapx::backup::clear_restore_marker();
            dialog.close();
        });
        dialog.present();
        return;
    }
    let mut folders = missing_roots.iter().take(4)
        .map(|root| format!("Search folder missing · {} · {} indexed file(s)", root.path, root.files))
        .collect::<Vec<_>>()
        .join("\n");
    if !folders.is_empty() { folders.push('\n'); }
    folders.push_str(&report.missing_folders.iter().take(6)
        .map(|folder| format!("{} · {} file(s), {}", folder.path, folder.files, readable_size(folder.bytes)))
        .collect::<Vec<_>>().join("\n"));
    if folders.trim().is_empty() {
        folders = report.samples.iter().take(6).cloned().collect::<Vec<_>>().join("\n");
    }
    let detail = format!(
        "{restored} This restored data references paths that no longer exist. {} of {} indexed file(s) are missing ({}).\n{folders}\n\nSource files were not changed. Removing missing entries edits only the restored index; your search folders stay configured unless you fix them.{}{}",
        report.missing,
        report.checked,
        readable_size(report.missing_bytes),
        if report.inaccessible > 0 { format!("
{} file(s) could not be checked because of permissions.", report.inaccessible) } else { String::new() },
        backup,
    );
    let dialog = gtk::MessageDialog::builder().transient_for(&ui.window).modal(true)
        .message_type(gtk::MessageType::Warning).buttons(gtk::ButtonsType::None)
        .text(if report.missing > 0 { "The restored index has missing files" } else { "The restored settings reference missing folders" })
        .secondary_text(detail).build();
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.add_button("Keep restored data", gtk::ResponseType::Other(1));
    if report.missing > 0 {
        dialog.add_button("Remove missing entries…", gtk::ResponseType::Other(2));
    }
    if !missing_roots.is_empty() {
        dialog.add_button("Fix search folders…", gtk::ResponseType::Other(3));
    }
    let panel = ui.clone();
    let marker_stores = marker.stores.clone();
    let missing = report.missing;
    let checked = report.checked;
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        match response {
            gtk::ResponseType::Other(1) => {
                let _ = snapx::backup::clear_restore_marker();
            }
            gtk::ResponseType::Other(3) => {
                let _ = snapx::backup::clear_restore_marker();
                crate::settings_ui::show_folder_settings(&panel, panel.window.upcast_ref(), 0, false);
            }
            gtk::ResponseType::Other(2) => {
                let confirm = gtk::MessageDialog::builder().transient_for(&panel.window).modal(true)
                    .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                    .text("Remove missing entries?")
                    .secondary_text(format!(
                        "Remove {missing} of {checked} indexed file(s) that no longer exist on disk. Only index rows are deleted; source files and configured folders are never changed. Snapx will restart."
                    )).build();
                confirm.add_button("Cancel", gtk::ResponseType::Cancel);
                confirm.add_button("Remove and restart", gtk::ResponseType::Accept);
                let panel = panel.clone();
                let marker_stores = marker_stores.clone();
                confirm.connect_response(move |confirm, response| {
                    confirm.close();
                    if response != gtk::ResponseType::Accept {
                        return;
                    }
                    let mut args = vec!["clean-missing".to_owned()];
                    args.extend(marker_stores.iter().cloned());
                    match crate::settings_database::start_detached(&panel, "database", &args, "Cleaning missing index entries") {
                        Ok(()) => {
                            let _ = snapx::backup::clear_restore_marker();
                        }
                        Err(error) => {
                            let failed = gtk::MessageDialog::builder().transient_for(&panel.window).modal(true)
                                .message_type(gtk::MessageType::Error).buttons(gtk::ButtonsType::Close)
                                .text("Could not start cleaning").secondary_text(format!("{error:#}")).build();
                            failed.connect_response(|dialog, _| dialog.close());
                            failed.present();
                        }
                    }
                });
                confirm.present();
            }
            _ => {}
        }
    });
    dialog.present();
}

pub(super) fn readable_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

pub(super) fn show_maintenance_result(parent: &impl IsA<gtk::Window>) {
    // A restore has its own follow-up with the missing-file report; do not stack a second modal on it.
    let restoring = snapx::backup::pending_restore().ok().flatten().is_some();
    if restoring {
        let _ = snapx::index_access::take_result();
        return;
    }
    match snapx::index_access::take_result() {
        Ok(Some(message)) => {
            let dialog = gtk::MessageDialog::builder().transient_for(parent.as_ref()).modal(true)
                .message_type(gtk::MessageType::Info).buttons(gtk::ButtonsType::Close)
                .text("Index maintenance").secondary_text(&message).build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
        Ok(None) => {}
        Err(error) => eprintln!("Could not read index maintenance result: {error:#}"),
    }
}

pub(super) fn refresh_after_reveal(ui: &Rc<Ui>) {
    let generation = ui.state.borrow().debounce_generation;
    let panel = Rc::downgrade(ui);
    ui.window.add_tick_callback(move |_, _| {
        let panel = panel.clone();
        glib::idle_add_local_once(move || {
            let Some(ui) = panel.upgrade() else { return; };
            if ui.window.is_visible() && !ui.panel_motion.is_closing() && ui.state.borrow().debounce_generation == generation {
                refresh(&ui);
            }
        });
        glib::ControlFlow::Break
    });
}

pub(super) fn dismiss_panel(ui: &Rc<Ui>) {
    stop_media(ui);
    ui.panel_motion.close(&ui.window);
    schedule_release(ui);
}

/// Keep a warm engine while the panel is in use, but return its vectors after a minute hidden.
/// The next reveal prewarms them again, off the first keystroke's path.
const RELEASE_AFTER_HIDE: Duration = Duration::from_secs(60);

pub(super) fn schedule_release(ui: &Rc<Ui>) {
    let panel = Rc::downgrade(ui);
    glib::timeout_add_local_once(RELEASE_AFTER_HIDE, move || {
        let Some(ui) = panel.upgrade() else { return; };
        if ui.window.is_visible() { return; }
        ui.workers.with_serve(|search| search.release());
    });
}

/// Start `snapx serve` and ask it to load the vectors before anyone types.
pub(super) fn prewarm(ui: &Rc<Ui>) {
    let (offline, has_search) = {
        let state = ui.state.borrow();
        (state.search_off, state.search.is_some())
    };
    if offline {
        return;
    }
    let settings = query_session::snapshot();
    if !has_search {
        let started = ui.workers.ensure_serve(&settings, Some(ui.reply_wake.clone()));
        ui.state.borrow_mut().search = started.then_some(());
    }
    let sent = ui.workers.with_serve(|search| search.prewarm(&settings)).unwrap_or(false);
    if !sent {
        ui.workers.close_serve();
        ui.state.borrow_mut().disconnect_search();
        render(ui);
    }
}

/// The invitation shown while the field is empty: brand, promise, and a few examples that fill it.
pub(super) fn build_empty_view(entry: &gtk::Entry, compact: bool) -> (gtk::Box, gtk::Label, gtk::Box) {
    let view = gtk::Box::new(gtk::Orientation::Vertical, 0);
    view.set_halign(gtk::Align::Center);
    view.set_valign(gtk::Align::Center);
    view.set_hexpand(true);
    view.set_vexpand(true);
    view.add_css_class("empty");

    let mark = gtk::Box::new(gtk::Orientation::Vertical, 0);
    mark.add_css_class("empty-mark");
    mark.set_size_request(76, 76);
    mark.set_halign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name("system-search-symbolic");
    icon.set_pixel_size(34);
    icon.set_hexpand(true);
    icon.set_vexpand(true);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    icon.add_css_class("empty-icon");
    mark.append(&icon);
    view.append(&mark);

    let title = gtk::Label::new(Some("Snapx"));
    title.set_use_markup(false);
    title.set_xalign(0.5);
    title.set_margin_top(16);
    title.add_css_class("empty-title");
    view.append(&title);

    let subtitle = gtk::Label::new(Some(localization::tr("search")));
    subtitle.set_use_markup(false);
    subtitle.set_xalign(0.5);
    subtitle.set_margin_top(4);
    subtitle.add_css_class("empty-subtitle");
    view.append(&subtitle);

    let examples = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    examples.set_halign(gtk::Align::Center);
    examples.set_margin_top(22);
    for example in ["3+3", "chrome", "cb", ":smile", "rust book"] {
        let chip = shortcuts::focused_button(example);
        chip.add_css_class("example-chip");
        chip.set_cursor_from_name(Some("pointer"));
        let field = entry.clone();
        chip.connect_clicked(move |_| {
            field.set_text(example);
            field.set_position(-1);
            field.grab_focus();
        });
        examples.append(&chip);
    }
    examples.set_visible(!compact);
    view.append(&examples);
    (view, subtitle, examples)
}
