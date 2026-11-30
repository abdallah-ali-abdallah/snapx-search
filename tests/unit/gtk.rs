//! Widget contracts run one at a time by scripts/coverage.py on an isolated display and bus.
use super::*;

struct Fixture {
    _directory: tempfile::TempDir,
    ui: Rc<Ui>,
}

impl Fixture {
    fn new() -> Self {
        let address =
            std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("use scripts/coverage.py --xvfb");
        assert!(
            address.starts_with("unix:path=/tmp/dbus-"),
            "requires a private D-Bus session"
        );
        let directory = tempfile::tempdir().unwrap();
        for (variable, leaf) in [
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"),
        ] {
            std::env::set_var(variable, directory.path().join(leaf));
        }
        gtk::init().expect("isolated GTK display");
        let app = gtk::Application::builder()
            .application_id("com.example.SnapxWidgetContracts")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let launcher = Launcher::new(
            Vec::new(),
            None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let supervisor = Rc::new(index_supervisor::Supervisor::new(
            snapx_program(),
            paths::settings_file(),
            paths::default_index(),
            Stdio::null,
        ));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor));
        ui.state.borrow_mut().search_off = true;
        Self {
            _directory: directory,
            ui,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.ui.index_supervisor.shutdown();
        for widget in gtk::Window::list_toplevels() {
            if let Ok(window) = widget.downcast::<gtk::Window>() {
                window.destroy();
            }
        }
    }
}

fn widgets<T: IsA<gtk::Widget> + Clone>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
    fn visit<T: IsA<gtk::Widget> + Clone>(widget: &gtk::Widget, found: &mut Vec<T>) {
        if let Some(item) = widget.downcast_ref::<T>() {
            found.push(item.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            visit(&current, found);
            child = current.next_sibling();
        }
    }
    let mut found = Vec::new();
    visit(root.as_ref(), &mut found);
    found
}

fn window(title: &str) -> gtk::Window {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.is_visible() && window.title().as_deref() == Some(title))
        .unwrap_or_else(|| panic!("missing window {title}"))
}

fn button(root: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
    widgets::<gtk::Button>(root)
        .into_iter()
        .find(|button| shortcuts::button_text(button).as_deref() == Some(label))
        .unwrap_or_else(|| panic!("missing button {label}"))
}

fn label_contains(root: &impl IsA<gtk::Widget>, text: &str) -> bool {
    widgets::<gtk::Label>(root)
        .iter()
        .any(|label| label.text().contains(text))
}

#[test]
#[ignore = "requires GTK display"]
fn phrase_evidence_shows_its_page_and_keeps_the_open_location() {
    gtk::init().unwrap();
    let row = file_row(&serde_json::json!({
        "path":"/fixture.pdf", "kind":"pdf", "segment":"page", "segment_id":9, "loc":9,
        "phrase_match":{"segment_id":2,"loc":2,"excerpt":"شرح «رسم شجرة» هجوم"}
    })).unwrap();
    let Target::File(mut hit) = row.target else { panic!("expected file") };
    let (frame, media) = previews::preview_surface(true, false);
    previews::show_phrase_evidence(&frame, &hit, "رسم شجرة");
    assert!(frame.has_css_class("preview-media"));
    assert!(label_contains(&frame, "Text match · page 2"));
    assert!(label_contains(&frame, "رسم شجرة"));
    assert!(widgets::<gtk::Label>(&frame).iter().any(|label| label.label().contains("<span background=")));
    media.append(&gtk::Label::new(Some("old page")));
    clear_box(&media);
    media.append(&gtk::Label::new(Some("new page")));
    assert!(label_contains(&frame, "رسم شجرة"), "async media updates must preserve phrase evidence");
    assert!(label_contains(&frame, "new page"));
    assert_eq!(hit.loc, Some(9.0));
    hit.phrase_match = None;
    let same = gtk::Box::new(gtk::Orientation::Vertical, 0);
    previews::show_phrase_evidence(&same, &hit, "رسم شجرة");
    assert!(same.first_child().is_none());
}

fn until(mut condition: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "widget did not reach the expected state"
        );
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn snippets_require_save_and_confirmed_delete_and_preserve_external_changes() {
    let fixture = Fixture::new();
    let path = fixture._directory.path().join("editable-snippets.json");
    snippet_manager_ui::show(&fixture.ui.window, path.clone());
    let dialog = window("Manage snippets");
    assert!(!path.exists(), "opening an editor must not write");
    button(&dialog, "Save").emit_clicked();
    assert!(label_contains(&dialog, "Could not save snippet"));
    let entries = widgets::<gtk::Entry>(&dialog);
    entries[0].set_text("sig");
    entries[1].set_text("Signature");
    widgets::<gtk::TextView>(&dialog)[0]
        .buffer()
        .set_text("مرحبا {date}");
    button(&dialog, "Save").emit_clicked();
    assert_eq!(
        snippet_manager::Document::load(&path).unwrap().items()[0],
        ("sig".into(), "Signature".into(), "مرحبا {date}".into())
    );
    button(&dialog, "New").emit_clicked();
    button(&dialog, "Delete…").emit_clicked();
    assert!(label_contains(&dialog, "Select a saved snippet"));
    let dropdown = widgets::<gtk::DropDown>(&dialog)[0].clone();
    assert_eq!(dropdown.selected(), 0, "New must have a distinct selection");
    dropdown.set_selected(1);
    until(|| entries[0].text().as_str() == "sig");
    button(&dialog, "Delete…").emit_clicked();
    window("Delete this snippet?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Cancel);
    assert_eq!(
        snippet_manager::Document::load(&path)
            .unwrap()
            .items()
            .len(),
        1
    );
    std::fs::write(
        &path,
        r#"{"snippets":[{"trigger":"external","text":"kept"}]}"#,
    )
    .unwrap();
    button(&dialog, "Save").emit_clicked();
    assert!(label_contains(&dialog, "changed outside this window"));
    assert_eq!(
        snippet_manager::Document::load(&path).unwrap().items()[0].0,
        "external"
    );
    dialog.destroy();
    snippet_manager_ui::show(&fixture.ui.window, path.clone());
    let dialog = window("Manage snippets");
    button(&dialog, "Delete…").emit_clicked();
    window("Delete this snippet?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Accept);
    assert!(snippet_manager::Document::load(&path)
        .unwrap()
        .items()
        .is_empty());
    dialog.destroy();
    std::fs::write(&path, "malformed").unwrap();
    snippet_manager_ui::show(&fixture.ui.window, path);
    assert!(label_contains(
        &window("Manage snippets"),
        "Cannot edit snippets"
    ));
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn note_editor_loads_saves_and_deletes_only_after_confirmation() {
    let fixture = Fixture::new();
    let path =
        snapx_app::quick::notes::create(&snapx_app::quick::notes::directory(), "Original note").unwrap();
    let id = path.file_stem().unwrap().to_str().unwrap().to_string();
    let changed = Rc::new(Cell::new(0));
    let count = changed.clone();
    let callback: Rc<dyn Fn()> = Rc::new(move || count.set(count.get() + 1));
    note_editor::show(&fixture.ui.window, id.clone(), callback.clone(), 800, 600);
    let editor = window("Edit note");
    let save = button(&editor, "Save");
    until(|| save.is_sensitive());
    let text = widgets::<gtk::TextView>(&editor)[0].clone();
    assert!(text.is_editable());
    text.buffer().set_text("Updated مرحبا");
    save.emit_clicked();
    until(|| changed.get() == 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Updated مرحبا");
    note_editor::show(&fixture.ui.window, id, callback, 800, 600);
    let editor = window("Edit note");
    until(|| button(&editor, "Delete…").is_sensitive());
    button(&editor, "Delete…").emit_clicked();
    window("Delete note?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Cancel);
    assert!(path.exists());
    assert_eq!(changed.get(), 1);
    button(&editor, "Delete…").emit_clicked();
    window("Delete note?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Accept);
    until(|| changed.get() == 2);
    assert!(!path.exists());
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn note_editor_reports_missing_notes_and_preserves_concurrent_edits() {
    let fixture = Fixture::new();
    note_editor::show(
        &fixture.ui.window,
        "invalid-id".into(),
        Rc::new(|| panic!("no changes")),
        800,
        600,
    );
    let editor = window("Edit note");
    until(|| label_contains(&editor, "Could not load note"));
    assert!(!button(&editor, "Save").is_sensitive());
    button(&editor, "Close").emit_clicked();
    let path = snapx_app::quick::notes::create(&snapx_app::quick::notes::directory(), "Original").unwrap();
    let id = path.file_stem().unwrap().to_str().unwrap().to_string();
    note_editor::show(
        &fixture.ui.window,
        id,
        Rc::new(|| panic!("conflict must not save")),
        800,
        600,
    );
    let editor = window("Edit note");
    until(|| button(&editor, "Save").is_sensitive());
    std::fs::write(&path, "External edit").unwrap();
    widgets::<gtk::TextView>(&editor)[0]
        .buffer()
        .set_text("Unsaved edit");
    button(&editor, "Save").emit_clicked();
    until(|| label_contains(&editor, "Could not save note"));
    assert!(button(&editor, "Save").is_sensitive());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "External edit");
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn quicklink_editor_requires_valid_save_and_confirmed_delete() {
    let fixture = Fixture::new();
    actions_ui::show_quicklinks_manager(&fixture.ui);
    let dialog = window("Quicklinks");
    button(&dialog, "Delete…").emit_clicked();
    assert!(label_contains(&dialog, "Select a quicklink"));
    button(&dialog, "Save").emit_clicked();
    assert!(label_contains(&dialog, "Could not save"));
    let entries = widgets::<gtk::Entry>(&dialog);
    entries[0].set_text("Documentation");
    entries[1].set_text("https://example.com/docs");
    widgets::<gtk::DropDown>(&dialog)[0].set_selected(3);
    button(&dialog, "Save").emit_clicked();
    let path = fixture
        .ui
        .launcher
        .snippets
        .path()
        .with_file_name("quicklinks.json");
    assert_eq!(
        snapx_app::quick::quicklinks::read_for_edit(&path).unwrap()[0].name,
        "Documentation"
    );
    let list = widgets::<gtk::ListBox>(&dialog)[0].clone();
    list.select_row(list.row_at_index(0).as_ref());
    assert_eq!(entries[0].text().as_str(), "Documentation");
    button(&dialog, "Delete…").emit_clicked();
    window("Delete quicklink?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Cancel);
    assert_eq!(
        snapx_app::quick::quicklinks::read_for_edit(&path)
            .unwrap()
            .len(),
        1
    );
    button(&dialog, "Delete…").emit_clicked();
    window("Delete quicklink?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Accept);
    assert!(snapx_app::quick::quicklinks::read_for_edit(&path)
        .unwrap()
        .is_empty());
    button(&dialog, "New").emit_clicked();
    assert!(entries[0].text().is_empty());
    button(&dialog, "Close").emit_clicked();
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn file_buffer_updates_item_counts_and_removes_only_selected_paths() {
    let fixture = Fixture::new();
    let path = fixture._directory.path().join("a.txt");
    std::fs::write(&path, "fixture").unwrap();
    actions_ui::toggle_buffer_path(&fixture.ui, path.to_str().unwrap());
    assert_eq!(fixture.ui.file_buffer.borrow().paths().len(), 1);
    actions_ui::show_file_buffer(&fixture.ui);
    let dialog = window("File buffer");
    assert!(label_contains(&dialog, "1 item"));
    button(&dialog, "Remove").emit_clicked();
    assert!(fixture.ui.file_buffer.borrow().paths().is_empty());
    assert!(label_contains(&dialog, "0 items"));
    actions_ui::toggle_buffer_path(&fixture.ui, path.to_str().unwrap());
    button(&dialog, "Clear").emit_clicked();
    assert!(fixture.ui.file_buffer.borrow().paths().is_empty());
    assert!(path.exists(), "buffer edits must keep the file");
    button(&dialog, "Close").emit_clicked();
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus; use scripts/coverage.py --xvfb"]
fn quick_actions_change_search_state_and_cancel_system_confirmations() {
    let fixture = Fixture::new();
    let ui = &fixture.ui;
    assert!(!actions_ui::execute_quick(
        ui,
        &Action::SetSearch {
            text: "مرحبا".into()
        }
    ));
    assert_eq!(ui.entry.text().as_str(), "مرحبا");
    assert!(!actions_ui::execute_quick(
        ui,
        &Action::ReopenHistory {
            query: "saved".into(),
            mode: "apps".into(),
            id: None
        }
    ));
    assert_eq!(ui.entry.text().as_str(), "saved");
    assert_eq!(ui.state.borrow().filter, Filter::Apps);
    assert!(!actions_ui::execute_quick(ui,&Action::System{id:"close_window".into()}));
    assert!(ui.count.text().contains("No previously focused window"));
    assert!(!actions_ui::execute_quick(ui,&Action::System{id:"shutdown".into()}));
    window("Shut down?")
        .downcast::<gtk::Dialog>()
        .unwrap()
        .response(gtk::ResponseType::Cancel);
}
