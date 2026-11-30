//! Backup & Restore: one compressed zip of settings, index stores and offline maps, with a restore wizard that
//! previews and corrects paths. Map packs stage separately only when selected.
//!
//! Export and archive reading run off GTK's thread. Restore itself is a detached `snapx backup apply` helper after this
//! process quits, because publishing index stores requires the exclusive index lock. The helper keeps the previous
//! stores in a sibling directory and writes a marker; `show_restore_followup` checks the restored rows against the
//! disk on the next start and offers to remove what no longer exists.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use snapx::backup::{self, Manifest, OrphanReport, PathMapping};
use snapx::offline_maps;
use snapx::storage::{self, StorageSizes};

struct Loaded {
    stage: PathBuf,
    archive: PathBuf,
    manifest: Manifest,
    settings: Option<Value>,
    roots: Vec<String>,
    mappings: Vec<PathMapping>,
    preview: OrphanReport,
}

impl LoadedState for Loaded {
    fn roots(&self) -> &[String] { &self.roots }
    fn mappings(&self) -> &[PathMapping] { &self.mappings }
    fn preview(&self) -> &OrphanReport { &self.preview }
}

pub fn build(ui: &Rc<crate::Ui>, parent: &gtk::Window) -> gtk::Box {
    let root = crate::settings_page();
    crate::settings_heading(&root, "Backup & Restore",
        "Copy the settings and index databases to one file, then restore them on this machine or a new installation. Original source files are never included.");
    let status = full_label();
    status.set_text(crate::localization::text("Backups contain the index, not your documents, pictures or media. Backup and restore actions apply immediately; the Settings Save button is not needed."));
    root.append(&status);

    // MARK: Storage
    crate::settings_heading(&root, "Storage on this computer",
        "What a backup can include. Sizes include SQLite sidecars; the map area cache is regenerable and is never backed up.");
    let storage_group = crate::settings_group(&root);
    let settings_size = size_label();
    let main_size = size_label();
    let code_size = size_label();
    let faces_size = size_label();
    let index_total_size = size_label();
    let maps_size = size_label();
    let areas_size = size_label();
    crate::settings_control(&storage_group, "Settings", &settings_size);
    crate::settings_control(&storage_group, "Files and notes index", &main_size);
    crate::settings_control(&storage_group, "Code index", &code_size);
    crate::settings_control(&storage_group, "Face index", &faces_size);
    crate::settings_control(&storage_group, "All index stores", &index_total_size);
    crate::settings_control(&storage_group, "Offline maps", &maps_size);
    crate::settings_control(&storage_group, "Map area cache", &areas_size);
    let refresh_sizes = gtk::Button::with_label(crate::localization::text("Refresh sizes"));
    refresh_sizes.set_halign(gtk::Align::Start);
    root.append(&refresh_sizes);
    let storage_status = full_label();
    storage_status.set_text(crate::localization::text("Checking storage…"));
    root.append(&storage_status);

    // MARK: Export
    crate::settings_heading(&root, "Create a backup",
        "A consistent snapshot of the index (write-ahead log included), plus optional settings. The file can be stored anywhere outside the index folder.");
    let destination_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let destination = gtk::Entry::new();
    destination.set_hexpand(true);
    destination.set_placeholder_text(Some(crate::localization::text("Backup file path")));
    let default_destination = snapx::paths::home()
        .join(format!("snapx-backup-{}.snapxbackup", chrono::Local::now().format("%Y-%m-%d")));
    destination.set_text(&default_destination.to_string_lossy());
    let choose_file = gtk::Button::with_label(crate::localization::text("Choose file…"));
    destination_row.append(&destination);
    destination_row.append(&choose_file);
    root.append(&destination_row);
    {
        let parent = parent.clone();
        let destination = destination.clone();
        choose_file.connect_clicked(move |_| {
            let chooser = gtk::FileChooserNative::new(
                Some(crate::localization::text("Save Snapx backup")), Some(&parent), gtk::FileChooserAction::Save,
                Some(crate::localization::text("Save")), Some(crate::localization::text("Cancel")),
            );
            chooser.set_current_name("snapx-backup.snapxbackup");
            let destination = destination.clone();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept {
                    if let Some(mut path) = chooser.file().and_then(|file| file.path()) {
                        if path.extension().is_none() {
                            path.set_extension("snapxbackup");
                        }
                        destination.set_text(&path.to_string_lossy());
                    }
                }
                chooser.destroy();
            });
            chooser.show();
        });
    }
    let include_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let index_directory = crate::query_session::snapshot().index();
    let mut export_checks = Vec::new();
    for (key, label, file) in [
        ("settings", "Settings", ""),
        ("main", "Files and notes index", snapx::store::MAIN_FILE),
        ("code", "Code index", snapx::store::CODE_FILE),
        ("faces", "Face index", "faces.sqlite"),
        ("maps", "Offline maps", ""),
    ] {
        let check = gtk::CheckButton::with_label(crate::localization::text(label));
        let active = if key == "maps" {
            false
        } else if key == "settings" {
            snapx::paths::settings_file().is_file()
        } else {
            index_directory.join(file).is_file()
        };
        check.set_active(active);
        if key == "maps" {
            check.set_sensitive(false);
        }
        include_box.append(&check);
        export_checks.push((key.to_owned(), check));
    }
    root.append(&include_box);
    let selected_status = full_label();
    selected_status.set_text(crate::localization::text("Checking selected size…"));
    root.append(&selected_status);
    let export_button = gtk::Button::with_label(crate::localization::text("Create backup…"));
    export_button.set_halign(gtk::Align::Start);
    root.append(&export_button);
    let export_status = full_label();
    root.append(&export_status);
    let export_busy = Rc::new(Cell::new(false));
    let sizes_state: Rc<RefCell<Option<StorageSizes>>> = Rc::new(RefCell::new(None));
    let update_selected: Rc<dyn Fn()> = {
        let checks = export_checks.clone();
        let sizes = sizes_state.clone();
        let destination = destination.clone();
        let selected_status = selected_status.clone();
        Rc::new(move || {
            let Some(storage_sizes) = *sizes.borrow() else {
                selected_status.set_text(crate::localization::text("Checking selected size…"));
                return;
            };
            let mut bytes = 0_u64;
            for (key, check) in checks.iter() {
                if !check.is_active() {
                    continue;
                }
                bytes = bytes.saturating_add(match key.as_str() {
                    "settings" => storage_sizes.settings_bytes,
                    "main" => storage_sizes.main_bytes,
                    "code" => storage_sizes.code_bytes,
                    "faces" => storage_sizes.faces_bytes,
                    "maps" => storage_sizes.maps.pack_bytes,
                    _ => 0,
                });
            }
            let raw = destination.text().trim().to_owned();
            let free = (!raw.is_empty())
                .then(|| storage::available_bytes(&snapx::paths::expand(&raw)))
                .flatten();
            let mut text = crate::localization::format!("Selected: up to {}", storage::format_bytes(bytes));
            if let Some(free) = free {
                text.push_str(&crate::localization::format!(" · free at destination: {}", storage::format_bytes(free)));
                if free < bytes {
                    text.push_str(crate::localization::text(" · not enough free space without compression"));
                }
            }
            selected_status.set_text(&text);
        })
    };
    for (_, check) in &export_checks {
        let update = update_selected.clone();
        check.connect_toggled(move |_| update());
    }
    {
        let update = update_selected.clone();
        destination.connect_changed(move |_| update());
    }
    let run_refresh: Rc<dyn Fn()> = {
        let refresh_sizes = refresh_sizes.clone();
        let storage_status = storage_status.clone();
        let settings_size = settings_size.clone();
        let main_size = main_size.clone();
        let code_size = code_size.clone();
        let faces_size = faces_size.clone();
        let index_total_size = index_total_size.clone();
        let maps_size = maps_size.clone();
        let areas_size = areas_size.clone();
        let checks = export_checks.clone();
        let sizes_state = sizes_state.clone();
        let update_selected = update_selected.clone();
        let index_directory = index_directory.clone();
        Rc::new(move || {
            refresh_sizes.set_sensitive(false);
            storage_status.set_text(crate::localization::text("Checking storage sizes…"));
            let index = index_directory.clone();
            let settings = snapx::paths::settings_file();
            let maps = offline_maps::maps_dir();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result = storage::sizes(&index, &settings, &maps).map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(result);
            });
            let refresh_sizes = refresh_sizes.clone();
            let storage_status = storage_status.clone();
            let settings_size = settings_size.clone();
            let main_size = main_size.clone();
            let code_size = code_size.clone();
            let faces_size = faces_size.clone();
            let index_total_size = index_total_size.clone();
            let maps_size = maps_size.clone();
            let areas_size = areas_size.clone();
            let checks = checks.clone();
            let sizes_state = sizes_state.clone();
            let update_selected = update_selected.clone();
            let index_directory = index_directory.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || match receiver.try_recv() {
                Ok(Ok(sizes)) => {
                    settings_size.set_text(&size_text(sizes.settings_bytes));
                    main_size.set_text(&size_text(sizes.main_bytes));
                    code_size.set_text(&size_text(sizes.code_bytes));
                    faces_size.set_text(&size_text(sizes.faces_bytes));
                    index_total_size.set_text(&storage::format_bytes(sizes.index_bytes()));
                    maps_size.set_text(&if sizes.maps.pack_count == 0 {
                        crate::localization::text("No country packs installed").to_owned()
                    } else {
                        crate::localization::format!("{} · {} country packs", storage::format_bytes(sizes.maps.pack_bytes), sizes.maps.pack_count)
                    });
                    areas_size.set_text(&if sizes.maps.area_count == 0 {
                        crate::localization::text("None · not backed up").to_owned()
                    } else {
                        crate::localization::format!("{} · {} areas · not backed up", storage::format_bytes(sizes.maps.area_bytes), sizes.maps.area_count)
                    });
                    for (key, check) in checks.iter() {
                        check.set_label(Some(&export_check_label(key, &sizes)));
                        if key == "maps" {
                            check.set_sensitive(sizes.maps.pack_count > 0);
                            if sizes.maps.pack_count == 0 {
                                check.set_active(false);
                            }
                        }
                    }
                    *sizes_state.borrow_mut() = Some(sizes);
                    update_selected();
                    let free = storage::available_bytes(&index_directory);
                    storage_status.set_text(&match free {
                        Some(free) => crate::localization::format!("Sizes checked. {} available beside the index.", storage::format_bytes(free)),
                        None => crate::localization::text("Sizes checked. Free space is unavailable.").to_owned(),
                    });
                    refresh_sizes.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    storage_status.set_text(&crate::localization::format!("Could not measure storage: {error}", error = error));
                    refresh_sizes.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    storage_status.set_text(crate::localization::text("The storage check stopped unexpectedly."));
                    refresh_sizes.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            });
        })
    };
    refresh_sizes.connect_clicked({
        let run_refresh = run_refresh.clone();
        move |_| run_refresh()
    });
    run_refresh();
    {
        let destination = destination.clone();
        let export_status = export_status.clone();
        let export_button = export_button.clone();
        let busy = export_busy.clone();
        let checks = export_checks.clone();
        export_button.connect_clicked(move |button| {
            if busy.replace(true) {
                return;
            }
            let raw = destination.text().trim().to_owned();
            if raw.is_empty() {
                export_status.set_text(crate::localization::text("Choose a backup file first."));
                busy.set(false);
                return;
            }
            let path = snapx::paths::expand(&raw);
            let mut stores = Vec::new();
            let mut settings = false;
            let mut maps = false;
            for (key, check) in &checks {
                if !check.is_active() {
                    continue;
                }
                match key.as_str() {
                    "settings" => settings = true,
                    "maps" => maps = true,
                    _ => stores.push(key.clone()),
                }
            }
            if stores.is_empty() && !settings && !maps {
                export_status.set_text(crate::localization::text("Choose at least one index store, the settings, or offline maps."));
                busy.set(false);
                return;
            }
            let destination_text = path.display().to_string();
            let request = backup::ExportRequest {
                destination: path,
                index_directory: crate::query_session::snapshot().index(),
                settings_file: snapx::paths::settings_file(),
                stores,
                include_settings: settings,
                include_maps: maps,
                maps_directory: Some(offline_maps::maps_dir()),
            };
            button.set_sensitive(false);
            export_status.set_text(crate::localization::text("Creating the compressed backup… large maps can take several minutes."));
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result = backup::export_with(&request, &mut |_| {})
                    .map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(result);
            });
            let button = button.clone();
            let busy = busy.clone();
            let export_status = export_status.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || match receiver.try_recv() {
                Ok(Ok(outcome)) => {
                    export_status.set_text(&crate::localization::format!(
                        "Backup created: {destination_text}\n{} · {} index store(s) · {} map pack(s) · settings {}",
                        storage::format_bytes(outcome.bytes),
                        outcome.manifest.stores.len(),
                        outcome.manifest.maps.len(),
                        if outcome.manifest.settings_included { "included" } else { "not included" }, destination_text = destination_text));
                    button.set_sensitive(true);
                    busy.set(false);
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    export_status.set_text(&crate::localization::format!("Could not create the backup: {error}", error = error));
                    button.set_sensitive(true);
                    busy.set(false);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    export_status.set_text(crate::localization::text("The backup process stopped unexpectedly."));
                    button.set_sensitive(true);
                    busy.set(false);
                    glib::ControlFlow::Break
                }
            });
        });
    }

    // MARK: Restore
    crate::settings_heading(&root, "Restore from a backup",
        "Select a backup, review its contents, correct paths from another home folder or machine, then restore. Snapx stops, publishes the restored stores, keeps the previous ones, and restarts.");
    let choose_backup = gtk::Button::with_label(crate::localization::text("Choose backup…"));
    choose_backup.set_halign(gtk::Align::Start);
    root.append(&choose_backup);
    let restore_status = full_label();
    restore_status.set_text(crate::localization::text("No backup selected."));
    root.append(&restore_status);
    let summary = full_label();
    root.append(&summary);

    let settings_check = gtk::CheckButton::with_label(crate::localization::text("Restore settings from the backup"));
    settings_check.set_active(false);
    settings_check.set_sensitive(false);
    root.append(&settings_check);
    let merge_check = gtk::CheckButton::with_label(crate::localization::text("Keep current settings the backup does not contain"));
    merge_check.set_active(true);
    merge_check.set_sensitive(false);
    root.append(&merge_check);
    let stores_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    root.append(&stores_box);
    let map_check = gtk::CheckButton::with_label(crate::localization::text("Restore offline maps"));
    map_check.set_active(false);
    map_check.set_sensitive(false);
    map_check.set_visible(false);
    root.append(&map_check);
    let map_note = full_label();
    map_note.set_visible(false);
    root.append(&map_note);
    let prepare = gtk::Button::with_label(crate::localization::text("Prepare restore"));
    prepare.set_sensitive(false);
    prepare.set_halign(gtk::Align::Start);
    root.append(&prepare);

    let home_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let home_check = gtk::CheckButton::with_label(crate::localization::text("This backup came from another home folder"));
    let home_entry = gtk::Entry::new();
    home_entry.set_hexpand(true);
    home_entry.set_placeholder_text(Some(crate::localization::text("New home folder, for example /home/user2")));
    home_box.append(&home_check);
    home_box.append(&home_entry);
    home_box.set_visible(false);
    root.append(&home_box);

    let paths_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.append(&paths_box);
    let rows: Rc<RefCell<Vec<(String, gtk::Entry)>>> = Rc::new(RefCell::new(Vec::new()));
    let check_paths = gtk::Button::with_label(crate::localization::text("Check paths on disk"));
    check_paths.set_sensitive(false);
    root.append(&check_paths);
    let preview_status = full_label();
    root.append(&preview_status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let restore_button = gtk::Button::with_label(crate::localization::text("Restore and restart…"));
    restore_button.add_css_class("destructive-action");
    restore_button.set_sensitive(false);
    let discard = gtk::Button::with_label(crate::localization::text("Discard staged restore"));
    discard.set_sensitive(false);
    let clear_corrections = gtk::Button::with_label(crate::localization::text("Clear corrections"));
    clear_corrections.set_sensitive(false);
    actions.append(&restore_button);
    actions.append(&discard);
    actions.append(&clear_corrections);
    root.append(&actions);

    let loaded: Rc<RefCell<Option<Loaded>>> = Rc::new(RefCell::new(None));
    let pending_stage: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let store_checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));
    let handed_off = Rc::new(Cell::new(false));
    let maps_staged = Rc::new(Cell::new(false));
    let maps_staging = Rc::new(Cell::new(false));
    let map_generation = Rc::new(Cell::new(0_u64));

    {
        let loaded = loaded.clone();
        let map_widget = map_check.clone();
        let map_note = map_note.clone();
        let restore_button = restore_button.clone();
        let maps_staged = maps_staged.clone();
        let maps_staging = maps_staging.clone();
        let map_generation = map_generation.clone();
        map_widget.connect_toggled(move |check| {
            if !check.is_active() {
                map_note.set_text(crate::localization::text("Offline maps will not be restored."));
                restore_button.set_sensitive(true);
                return;
            }
            let (archive, stage) = {
                let guard = loaded.borrow();
                let Some(state) = guard.as_ref() else { return };
                (state.archive.clone(), state.stage.clone())
            };
            if maps_staged.get() {
                map_note.set_text(crate::localization::text("Offline maps are staged and ready to restore."));
                restore_button.set_sensitive(true);
                return;
            }
            if maps_staging.replace(true) {
                map_note.set_text(crate::localization::text("Staging the selected offline maps…"));
                return;
            }
            map_note.set_text(crate::localization::text("Staging offline maps…"));
            restore_button.set_sensitive(false);
            let generation = map_generation.get();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result = backup::extract_maps(&archive, &stage).map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(result);
            });
            let map_check = check.clone();
            let map_note = map_note.clone();
            let restore_button = restore_button.clone();
            let maps_staged = maps_staged.clone();
            let maps_staging = maps_staging.clone();
            let map_generation = map_generation.clone();
            glib::timeout_add_local(Duration::from_millis(150), move || {
                if generation != map_generation.get() {
                    return glib::ControlFlow::Break;
                }
                match receiver.try_recv() {
                Ok(Ok(())) => {
                    maps_staged.set(true);
                    maps_staging.set(false);
                    if map_check.is_active() {
                        map_note.set_text(crate::localization::text("Offline maps are staged and ready to restore."));
                        restore_button.set_sensitive(true);
                    } else {
                        map_note.set_text(crate::localization::text("Offline maps were staged but are not selected."));
                    }
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    maps_staged.set(false);
                    maps_staging.set(false);
                    map_check.set_active(false);
                    map_note.set_text(&crate::localization::format!("Could not stage offline maps: {error}. The index can still be restored.", error = error));
                    restore_button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    maps_staged.set(false);
                    maps_staging.set(false);
                    map_check.set_active(false);
                    map_note.set_text(crate::localization::text("The map staging process stopped unexpectedly. The index can still be restored."));
                    restore_button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                }
            });
        });
    }

    {
        let parent = parent.clone();
        let loaded = loaded.clone();
        let pending_stage = pending_stage.clone();
        let store_checks = store_checks.clone();
        let rows = rows.clone();
        let restore_status = restore_status.clone();
        let summary = summary.clone();
        let settings_check = settings_check.clone();
        let merge_check = merge_check.clone();
        let stores_box = stores_box.clone();
        let home_box = home_box.clone();
        let home_check = home_check.clone();
        let home_entry = home_entry.clone();
        let paths_box = paths_box.clone();
        let check_paths = check_paths.clone();
        let restore_button = restore_button.clone();
        let discard = discard.clone();
        let clear_corrections = clear_corrections.clone();
        let map_check = map_check.clone();
        let map_note = map_note.clone();
        let maps_staged = maps_staged.clone();
        let maps_staging = maps_staging.clone();
        let map_generation = map_generation.clone();
        choose_backup.connect_clicked(move |button| {
            let chooser = gtk::FileChooserNative::new(
                Some(crate::localization::text("Choose a Snapx backup")), Some(&parent), gtk::FileChooserAction::Open,
                Some(crate::localization::text("Open")), Some(crate::localization::text("Cancel")),
            );
            let loaded = loaded.clone();
            let pending_stage = pending_stage.clone();
            let store_checks = store_checks.clone();
            let rows = rows.clone();
            let restore_status = restore_status.clone();
            let summary = summary.clone();
            let settings_check = settings_check.clone();
            let merge_check = merge_check.clone();
            let stores_box = stores_box.clone();
            let home_box = home_box.clone();
            let home_check = home_check.clone();
            let home_entry = home_entry.clone();
            let paths_box = paths_box.clone();
            let check_paths = check_paths.clone();
            let restore_button = restore_button.clone();
            let discard = discard.clone();
            let clear_corrections = clear_corrections.clone();
            let map_check = map_check.clone();
            let map_note = map_note.clone();
            let maps_staged = maps_staged.clone();
            let maps_staging = maps_staging.clone();
            let map_generation = map_generation.clone();
            let button = button.clone();
            let response_parent = parent.clone();
            chooser.connect_response(move |chooser, response| {
                let archive = (response == gtk::ResponseType::Accept)
                    .then(|| chooser.file().and_then(|file| file.path()))
                    .flatten();
                chooser.destroy();
                let Some(archive) = archive else { return };
                if let Some(previous) = loaded.borrow_mut().take() {
                    let _ = std::fs::remove_dir_all(previous.stage);
                }
                map_generation.set(map_generation.get().wrapping_add(1));
                maps_staged.set(false);
                maps_staging.set(false);
                map_check.set_visible(false);
                map_check.set_active(false);
                map_note.set_visible(false);
                while let Some(child) = paths_box.first_child() { paths_box.remove(&child); }
                while let Some(child) = stores_box.first_child() { stores_box.remove(&child); }
                rows.borrow_mut().clear();
                store_checks.borrow_mut().clear();
                restore_button.set_sensitive(false);
                discard.set_sensitive(false);
                clear_corrections.set_sensitive(false);
                check_paths.set_sensitive(false);
                let index = crate::query_session::snapshot().index();
                let stage_parent = index.parent().map(|parent| parent.to_path_buf()).unwrap_or_else(snapx::paths::support);
                let stage = stage_parent.join(format!(".snapx-restore-{}", uuid::Uuid::new_v4()));
                let stage_for_worker = stage.clone();
                let archive_for_state = archive.clone();
                *pending_stage.borrow_mut() = Some(stage.clone());
                restore_status.set_text(crate::localization::text("Reading and verifying the backup…"));
                summary.set_text("");
                button.set_sensitive(false);
                let (sender, receiver) = mpsc::channel();
                std::thread::spawn(move || {
                    let cleanup = stage_for_worker.clone();
                    let result = backup::extract_with(&archive, &stage_for_worker, false).and_then(|manifest| {
                        let settings = std::fs::read(stage_for_worker.join(backup::SETTINGS_MEMBER)).ok()
                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                        let roots = settings.as_ref().map(backup::settings_roots).unwrap_or_default();
                        let home = snapx::paths::home().to_string_lossy().into_owned();
                        let mappings = if !manifest.source_home.is_empty() && manifest.source_home != home {
                            vec![PathMapping { from: manifest.source_home.clone(), to: home.clone() }]
                        } else {
                            Vec::new()
                        };
                        let preview = backup::preview_restore_all(&stage_for_worker, &roots, &mappings)?;
                        Ok((manifest, settings, roots, mappings, preview))
                    }).map_err(|error| format!("{error:#}", error = error));
                    if result.is_err() {
                        let _ = std::fs::remove_dir_all(&cleanup);
                    }
                    let _ = sender.send(result);
                });
                let button = button.clone();
                let loaded = loaded.clone();
                let store_checks = store_checks.clone();
                let rows = rows.clone();
                let restore_status = restore_status.clone();
                let summary = summary.clone();
                let settings_check = settings_check.clone();
                let merge_check = merge_check.clone();
                let stores_box = stores_box.clone();
                let home_box = home_box.clone();
                let home_check = home_check.clone();
                let home_entry = home_entry.clone();
                let paths_box = paths_box.clone();
                let check_paths = check_paths.clone();
                let restore_button = restore_button.clone();
                let discard = discard.clone();
                let clear_corrections = clear_corrections.clone();
                let map_check = map_check.clone();
                let map_note = map_note.clone();
                let parent = response_parent.clone();
                let pending_stage = pending_stage.clone();
                glib::timeout_add_local(Duration::from_millis(150), move || match receiver.try_recv() {
                    Ok(Ok((manifest, settings, roots, mappings, preview))) => {
                        summary.set_text(&summary_text(&manifest, &preview));
                        settings_check.set_sensitive(manifest.settings_included);
                        settings_check.set_active(manifest.settings_included);
                        merge_check.set_sensitive(manifest.settings_included);
                        while let Some(child) = stores_box.first_child() {
                            stores_box.remove(&child);
                        }
                        let mut checks = Vec::new();
                        let mut restorable = manifest.settings_included;
                        for store in &manifest.stores {
                            let compatible = store.key == "faces" || store.schema == snapx::store::SCHEMA_VERSION;
                            restorable |= compatible;
                            let label = if compatible {
                                crate::localization::format!(
                                    "Restore the {} ({}, {} files)",
                                    store_label(&store.key),
                                    storage::format_bytes(store.bytes),
                                    store.rows
                                )
                            } else {
                                crate::localization::format!(
                                    "Cannot restore the {} (backup schema {}, this Snapx uses {})",
                                    store_label(&store.key),
                                    store.schema,
                                    snapx::store::SCHEMA_VERSION
                                )
                            };
                            let check = gtk::CheckButton::with_label(&label);
                            check.set_active(compatible);
                            check.set_sensitive(compatible);
                            stores_box.append(&check);
                            checks.push((store.key.clone(), check));
                        }
                        *store_checks.borrow_mut() = checks;
                        restorable |= !manifest.maps.is_empty();
                        let map_bytes: u64 = manifest.maps.iter().map(|map| map.bytes).sum();
                        let has_maps = !manifest.maps.is_empty();
                        let other_home = !manifest.source_home.is_empty()
                            && manifest.source_home != snapx::paths::home().to_string_lossy();
                        home_box.set_visible(other_home);
                        home_check.set_active(other_home);
                        if other_home {
                            home_check.set_label(Some(&crate::localization::format!("Backup was made under {} — replace it with:", manifest.source_home)));
                            home_entry.set_text(&snapx::paths::home().to_string_lossy());
                        } else {
                            home_entry.set_text("");
                        }
                        *pending_stage.borrow_mut() = None;
                        let map_count = manifest.maps.len();
                        let state = Loaded { stage: stage.clone(), archive: archive_for_state.clone(), manifest, settings, roots, mappings, preview };
                        render_paths(&paths_box, &rows, &state, &parent);
                        *loaded.borrow_mut() = Some(state);
                        if has_maps {
                            map_check.set_label(Some(&crate::localization::format!(
                                "Restore offline maps ({} packs, {})",
                                map_count,
                                storage::format_bytes(map_bytes)
                            )));
                            map_check.set_visible(true);
                            map_check.set_sensitive(true);
                            map_note.set_text(&crate::localization::format!(
                                "Target: {}. Selected maps stage in the background. Packs with the same country are replaced; previous packs are kept in snapx-maps-backup-*.",
                                snapx::paths::tilde(&offline_maps::maps_dir())
                            ));
                            map_note.set_visible(true);
                            map_check.set_active(true);
                        } else {
                            map_check.set_visible(false);
                            map_check.set_active(false);
                            map_note.set_visible(false);
                        }
                        check_paths.set_sensitive(true);
                        restore_button.set_sensitive(if has_maps { false } else { restorable });
                        discard.set_sensitive(true);
                        clear_corrections.set_sensitive(true);
                        restore_status.set_text(crate::localization::text(if !restorable {
                            "This backup's index schema does not match this Snapx and it contains no restorable content."
                        } else if has_maps {
                            "Backup verified. Staging offline maps; review the paths meanwhile."
                        } else {
                            "Backup verified. Review the paths, then restore."
                        }));
                        button.set_sensitive(true);
                        glib::ControlFlow::Break
                    }
                    Ok(Err(error)) => {
                        *pending_stage.borrow_mut() = None;
                        restore_status.set_text(&crate::localization::format!("Could not open the backup: {error}", error = error));
                        button.set_sensitive(true);
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => {
                        restore_status.set_text(crate::localization::text("The backup reader stopped unexpectedly."));
                        button.set_sensitive(true);
                        glib::ControlFlow::Break
                    }
                });
            });
            chooser.show();
        });
    }

    {
        let loaded = loaded.clone();
        let rows = rows.clone();
        let home_check = home_check.clone();
        let home_entry = home_entry.clone();
        let paths_box = paths_box.clone();
        let preview_status = preview_status.clone();
        let check_paths = check_paths.clone();
        let parent = parent.clone();
        check_paths.connect_clicked(move |button| {
            let (stage, roots, mappings) = {
                let guard = loaded.borrow();
                let Some(state) = guard.as_ref() else { return };
                let mappings = match collect_mappings(state, &state.manifest.source_home, &home_check, &home_entry, &rows.borrow()) {
                    Ok(mappings) => mappings,
                    Err(error) => {
                        preview_status.set_text(&error);
                        return;
                    }
                };
                (state.stage.clone(), state.roots.clone(), mappings)
            };
            button.set_sensitive(false);
            preview_status.set_text(crate::localization::text("Checking the restored index against the disk…"));
            let (sender, receiver) = mpsc::channel();
            let mappings_for_worker = mappings.clone();
            std::thread::spawn(move || {
                let result = backup::preview_restore_all(&stage, &roots, &mappings_for_worker)
                    .map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(result);
            });
            let loaded = loaded.clone();
            let rows = rows.clone();
            let paths_box = paths_box.clone();
            let preview_status = preview_status.clone();
            let button = button.clone();
            let parent = parent.clone();
            glib::timeout_add_local(Duration::from_millis(150), move || match receiver.try_recv() {
                Ok(Ok(preview)) => {
                    {
                        let mut guard = loaded.borrow_mut();
                        if let Some(state) = guard.as_mut() {
                            state.preview = preview;
                            state.mappings = mappings.clone();
                        }
                    }
                    let text = loaded.borrow().as_ref().map(|state| preview_text(&state.preview)).unwrap_or_default();
                    preview_status.set_text(&text);
                    {
                        let guard = loaded.borrow();
                        if let Some(state) = guard.as_ref() {
                            render_paths(&paths_box, &rows, state, &parent);
                        }
                    }
                    button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    preview_status.set_text(&crate::localization::format!("Could not check the paths: {error}", error = error));
                    button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    preview_status.set_text(crate::localization::text("The path check stopped unexpectedly."));
                    button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            });
        });
    }

    {
        let loaded = loaded.clone();
        let store_checks = store_checks.clone();
        let settings_check = settings_check.clone();
        let merge_check = merge_check.clone();
        let home_check = home_check.clone();
        let home_entry = home_entry.clone();
        let rows = rows.clone();
        let restore_status = restore_status.clone();
        let parent = parent.clone();
        let ui = ui.clone();
        let handed_off = handed_off.clone();
        let map_check = map_check.clone();
        let maps_staged = maps_staged.clone();
        restore_button.connect_clicked(move |_| {
            let (stage, settings_present, missing_files, has_maps, mappings) = {
                let guard = loaded.borrow();
                let Some(state) = guard.as_ref() else { return };
                let mappings = match collect_mappings(state, &state.manifest.source_home, &home_check, &home_entry, &rows.borrow()) {
                    Ok(mappings) => mappings,
                    Err(error) => {
                        restore_status.set_text(&error);
                        return;
                    }
                };
                let maps = (!state.manifest.maps.is_empty()).then(|| {
                    (state.manifest.maps.len(), state.manifest.maps.iter().map(|map| map.bytes).sum::<u64>())
                });
                (state.stage.clone(), state.settings.is_some(), state.preview.missing, maps, mappings)
            };
            let stores: Vec<String> = store_checks.borrow().iter()
                .filter(|(_, check)| check.is_active()).map(|(key, _)| key.clone()).collect();
            let restore_settings = settings_check.is_active() && settings_present;
            let restore_maps = map_check.is_active() && has_maps.is_some();
            if restore_maps && !maps_staged.get() {
                restore_status.set_text(crate::localization::text("Offline maps are still staging. Wait for the map note to say they are ready, or clear the map option."));
                return;
            }
            if stores.is_empty() && !restore_settings && !restore_maps {
                restore_status.set_text(crate::localization::text("Choose at least one index store, restore settings, or restore offline maps."));
                return;
            }
            let map_detail = if restore_maps {
                has_maps.map(|(count, bytes)| crate::localization::format!(
                    "\n{} offline map pack(s) ({}) will replace packs with the same country; previous packs are kept in snapx-maps-backup-*.",
                    count,
                    storage::format_bytes(bytes)
                )).unwrap_or_default()
            } else {
                String::new()
            };
            let detail = crate::localization::format!(
                "Snapx will stop and restart. The restored stores replace the selected current stores; the previous ones are kept in a dated snapx-index-backup-* folder beside them.{map_detail}\n{} indexed files are currently missing on disk{}\nSource files are never changed.",
                missing_files,
                if missing_files == 0 { "." } else { "; you can correct paths first." }, map_detail = map_detail);
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&parent).modal(true)
                .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                .text(crate::localization::text("Restore this backup?")).secondary_text(detail).build();
            dialog.add_button(crate::localization::text("Cancel"), gtk::ResponseType::Cancel);
            dialog.add_button(crate::localization::text("Restore and restart"), gtk::ResponseType::Accept);
            let restore_status = restore_status.clone();
            let ui = ui.clone();
            let handed_off = handed_off.clone();
            let settings_check = settings_check.clone();
            let merge_check = merge_check.clone();
            let stage = stage.clone();
            dialog.connect_response(move |dialog, response| {
                dialog.close();
                if response != gtk::ResponseType::Accept {
                    return;
                }
                let mapping_path = stage.join("mappings.json");
                if let Err(error) = std::fs::write(&mapping_path, serde_json::to_vec(&mappings).unwrap_or_default()) {
                    restore_status.set_text(&crate::localization::format!("Could not write the path corrections: {error}", error = error));
                    return;
                }
                let mut args = vec![
                    "apply".to_owned(),
                    "--stage".to_owned(), stage.to_string_lossy().into_owned(),
                    "--mapping".to_owned(), mapping_path.to_string_lossy().into_owned(),
                    "--index".to_owned(), crate::query_session::snapshot().index().to_string_lossy().into_owned(),
                    "--settings".to_owned(), snapx::paths::settings_file().to_string_lossy().into_owned(),
                ];
                if stores.is_empty() {
                    args.push("--no-index".into());
                } else {
                    args.push("--stores".into());
                    args.push(stores.join(","));
                }
                if !settings_check.is_active() || !settings_present {
                    args.push("--no-settings".into());
                } else if !merge_check.is_active() {
                    args.push("--replace-settings".into());
                }
                if restore_maps {
                    args.push("--maps-dir".into());
                    args.push(offline_maps::maps_dir().to_string_lossy().into_owned());
                } else {
                    args.push("--no-maps".into());
                }
                match crate::settings_database::start_detached(&ui, "backup", &args, "Restore started") {
                    Ok(()) => handed_off.set(true),
                    Err(error) => restore_status.set_text(&crate::localization::format!("Could not start the restore: {error:#}", error = error)),
                }
            });
            dialog.present();
        });
    }

    {
        let loaded = loaded.clone();
        let home_check = home_check.clone();
        let rows = rows.clone();
        let check_paths = check_paths.clone();
        clear_corrections.connect_clicked(move |_| {
            if let Some(state) = loaded.borrow_mut().as_mut() {
                state.mappings.clear();
            }
            home_check.set_active(false);
            for (_, entry) in rows.borrow().iter() {
                entry.set_text("");
            }
            check_paths.emit_clicked();
        });
    }

    {
        let loaded = loaded.clone();
        let restore_status = restore_status.clone();
        let summary = summary.clone();
        let paths_box = paths_box.clone();
        let rows = rows.clone();
        let store_checks = store_checks.clone();
        let restore_button = restore_button.clone();
        let discard = discard.clone();
        let discard_widget = discard.clone();
        let clear_corrections = clear_corrections.clone();
        let check_paths = check_paths.clone();
        let map_check = map_check.clone();
        let map_note = map_note.clone();
        let maps_staged = maps_staged.clone();
        let maps_staging = maps_staging.clone();
        let map_generation = map_generation.clone();
        discard.connect_clicked(move |_| {
            if let Some(state) = loaded.borrow_mut().take() {
                let _ = std::fs::remove_dir_all(state.stage);
            }
            while let Some(child) = paths_box.first_child() {
                paths_box.remove(&child);
            }
            rows.borrow_mut().clear();
            store_checks.borrow_mut().clear();
            map_generation.set(map_generation.get().wrapping_add(1));
            maps_staged.set(false);
            maps_staging.set(false);
            map_check.set_active(false);
            map_check.set_visible(false);
            map_note.set_visible(false);
            summary.set_text("");
            restore_status.set_text(crate::localization::text("Staged restore discarded. The current index and settings were not changed."));
            restore_button.set_sensitive(false);
            discard_widget.set_sensitive(false);
            clear_corrections.set_sensitive(false);
            check_paths.set_sensitive(false);
        });
    }

    {
        // A staged restore is private and expensive; remove it if the settings window goes away without a restore.
        let loaded = loaded.clone();
        let pending_stage = pending_stage.clone();
        let handed_off = handed_off.clone();
        parent.connect_destroy(move |_| {
            if handed_off.get() {
                return;
            }
            if let Some(stage) = pending_stage.borrow_mut().take() {
                let _ = std::fs::remove_dir_all(stage);
            }
            if let Some(state) = loaded.borrow_mut().take() {
                let _ = std::fs::remove_dir_all(state.stage);
            }
        });
    }

    root
}

fn render_paths(paths_box: &gtk::Box, rows: &Rc<RefCell<Vec<(String, gtk::Entry)>>>, state: &impl LoadedState, parent: &gtk::Window) {
    while let Some(child) = paths_box.first_child() {
        paths_box.remove(&child);
    }
    rows.borrow_mut().clear();
    let mut paths = state.roots().to_vec();
    for folder in state.preview().missing_folders.iter().take(12) {
        if !paths.iter().any(|path| path == &folder.path) {
            paths.push(folder.path.clone());
        }
    }
    if paths.is_empty() {
        let label = full_label();
        label.set_text(crate::localization::text(if state.preview().checked == 0 {
            "No indexed files to check."
        } else {
            "All indexed files are already under paths that exist."
        }));
        paths_box.append(&label);
        return;
    }
    for path in paths {
        let mapped = backup::map_path(&path, state.mappings()).unwrap_or_else(|| path.clone());
        let root = state.preview().roots.iter().find(|root| root.path == mapped);
        let folder = state.preview().missing_folders.iter().find(|folder| folder.path == path);
        let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
        row.add_css_class("snapx-backup-path-row");
        let label = full_label();
        label.set_text(&format!("{path}\n→ {mapped}", mapped = mapped, path = path));
        row.append(&label);
        let state_text = if let Some(root) = root {
            if root.present {
                crate::localization::format!("Folder exists · {} indexed file(s) · {} missing", root.files, root.missing)
            } else {
                crate::localization::format!("Folder missing · {} indexed file(s)", root.files)
            }
        } else if let Some(folder) = folder {
            crate::localization::format!("Folder missing · {} file(s), {}", folder.files, storage::format_bytes(folder.bytes))
        } else {
            crate::localization::text("Not linked to configured folders").into()
        };
        let state_label = full_label();
        state_label.set_text(&state_text);
        state_label.add_css_class(if root.is_some_and(|root| root.present) { "dim-label" } else { "warning" });
        row.append(&state_label);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_placeholder_text(Some(crate::localization::text("New folder for this path (leave empty to keep it)")));
        if let Some(mapping) = state.mappings().iter().find(|mapping| mapping.from == path) {
            entry.set_text(&mapping.to);
        }
        let choose = gtk::Button::with_label(crate::localization::text("Choose folder…"));
        {
            let parent = parent.clone();
            let entry = entry.clone();
            choose.connect_clicked(move |_| {
                let chooser = gtk::FileChooserNative::new(
                    Some(crate::localization::text("Choose the folder's new location")), Some(&parent), gtk::FileChooserAction::SelectFolder,
                    Some(crate::localization::text("Use folder")), Some(crate::localization::text("Cancel")),
                );
                let entry = entry.clone();
                chooser.connect_response(move |chooser, response| {
                    if response == gtk::ResponseType::Accept {
                        if let Some(path) = chooser.file().and_then(|file| file.path()) {
                            entry.set_text(&path.to_string_lossy());
                        }
                    }
                    chooser.destroy();
                });
                chooser.show();
            });
        }
        line.append(&entry);
        line.append(&choose);
        row.append(&line);
        paths_box.append(&row);
        rows.borrow_mut().push((path, entry));
    }
}

trait LoadedState {
    fn roots(&self) -> &[String];
    fn mappings(&self) -> &[PathMapping];
    fn preview(&self) -> &OrphanReport;
}

fn collect_mappings(state: &impl LoadedState, source_home: &str, home_check: &gtk::CheckButton, home_entry: &gtk::Entry, rows: &[(String, gtk::Entry)]) -> Result<Vec<PathMapping>, String> {
    // Corrections for folders that became present disappear from the row list; keep them instead of silently
    // dropping what the user chose. Rows and the home control replace their own source path.
    let mut mappings = state.mappings().to_vec();
    if !source_home.is_empty() {
        mappings.retain(|mapping| mapping.from != source_home);
        let target = home_entry.text().trim().to_owned();
        if home_check.is_active() && !target.is_empty() && target != source_home {
            mappings.push(PathMapping { from: source_home.to_owned(), to: target });
        }
    }
    for (from, entry) in rows {
        mappings.retain(|mapping| mapping.from != *from);
        let to = entry.text().trim().to_owned();
        if !to.is_empty() && to != *from {
            mappings.push(PathMapping { from: from.clone(), to });
        }
    }
    backup::normalize_mappings(&mappings).map_err(|error| format!("{error:#}", error = error))
}

fn summary_text(manifest: &Manifest, preview: &OrphanReport) -> String {
    let mut text = crate::localization::format!(
        "Made {} by Snapx {}\nBackup home: {}\nIndex folder then: {}\nSettings: {}",
        manifest.created_at,
        manifest.app_version,
        if manifest.source_home.is_empty() { "unknown" } else { &manifest.source_home },
        manifest.index_directory,
        if manifest.settings_included { "included" } else { "not included" },
    );
    for store in &manifest.stores {
        text.push_str(&crate::localization::format!(
            "\n{}: {} · {} indexed file(s) · schema {}",
            store_label(&store.key), storage::format_bytes(store.bytes), store.rows, store.schema
        ));
    }
    if !manifest.maps.is_empty() {
        let bytes: u64 = manifest.maps.iter().map(|map| map.bytes).sum();
        let codes = manifest.maps.iter().map(|map| map.code.as_str()).collect::<Vec<_>>().join(", ");
        text.push_str(&crate::localization::format!("\nOffline maps: {} pack(s) · {} · {codes}", manifest.maps.len(), storage::format_bytes(bytes), codes = codes));
    }
    if preview.checked > 0 {
        text.push_str(&format!("\n{}", preview_text(preview)));
    }
    text
}

fn preview_text(preview: &OrphanReport) -> String {
    crate::localization::format!(
        "{} indexed file(s) checked · {} found · {} missing ({}) · {} inaccessible",
        preview.checked,
        preview.found,
        preview.missing,
        storage::format_bytes(preview.missing_bytes),
        preview.inaccessible
    )
}

fn store_label(key: &str) -> &'static str {
    crate::localization::text(match key {
        "main" => "Files and notes index",
        "code" => "Code index",
        "faces" => "Face index",
        _ => "Index",
    })
}

fn full_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_wrap(true);
    label.set_max_width_chars(55);
    label.set_xalign(if crate::localization::rtl() { 1.0 } else { 0.0 });
    label.set_selectable(true);
    label
}

fn size_label() -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text("Checking…")));
    label.set_xalign(0.0);
    label.set_selectable(true);
    label
}

fn size_text(bytes: u64) -> String {
    if bytes == 0 {
        "not created".to_owned()
    } else {
        storage::format_bytes(bytes)
    }
}

fn export_check_label(key: &str, sizes: &StorageSizes) -> String {
    match key {
        "settings" => format!("Settings — {}", size_text(sizes.settings_bytes)),
        "main" => crate::localization::format!("Files and notes index — {}", size_text(sizes.main_bytes)),
        "code" => crate::localization::format!("Code index — {}", size_text(sizes.code_bytes)),
        "faces" => crate::localization::format!("Face index — {}", size_text(sizes.faces_bytes)),
        "maps" if sizes.maps.pack_count == 0 => crate::localization::text("Offline maps — no country packs installed").to_owned(),
        "maps" => crate::localization::format!(
            "Offline maps — {} · {} country packs",
            storage::format_bytes(sizes.maps.pack_bytes),
            sizes.maps.pack_count
        ),
        _ => key.to_owned(),
    }
}
