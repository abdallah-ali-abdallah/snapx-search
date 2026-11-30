//! Run with scripts/testbed/test_macos_file_actions.sh on a logged-in Mac.
use super::*;
use gtk::gdk::{Key, ModifierType as M};

fn press(widget: &impl IsA<gtk::Widget>, key: Key, modifiers: M) -> bool {
    let controllers = widget.observe_controllers();
    (0..controllers.n_items())
        .filter_map(|i| controllers.item(i)?.downcast::<gtk::EventControllerKey>().ok())
        .filter(|keys| keys.name().is_some_and(|name| name.starts_with("snapx-")))
        .any(|keys| keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers]))
}

// Keep GTK servicing lazy pasteboard requests while another process consumes them.
fn native_clipboard() -> Value {
    let probe = std::env::var_os("SNAPX_PASTEBOARD_PROBE").expect("use the macOS test runner");
    let mut child = Command::new(probe).arg("read").env_remove("DYLD_LIBRARY_PATH")
        .stdout(Stdio::piped()).spawn().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            panic!("native pasteboard consumer timed out");
        }
        compact_pump(5);
    }
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "native pasteboard probe: {}", result.status);
    serde_json::from_slice(&result.stdout).unwrap()
}

fn assert_native_files(board: &Value, expected: &[String]) {
    use std::os::unix::fs::MetadataExt;
    let files = board["files"].as_array().expect("native file URLs");
    assert_eq!(files.len(), expected.len(), "Finder must receive every file: {board}");
    for (actual, expected) in files.iter().zip(expected) {
        // NSURL may return the filesystem's decomposed Unicode spelling on macOS.
        // Compare file identity so both spellings must resolve to the intended file.
        let actual = std::fs::metadata(actual.as_str().unwrap()).unwrap();
        let expected = std::fs::metadata(expected).unwrap();
        assert_eq!((actual.dev(), actual.ino()), (expected.dev(), expected.ino()));
    }
}

fn select_file(ui: &Rc<Ui>, path: &Path) {
    ui.entry.set_text(path.to_str().unwrap());
    pump_until(|| {
        let state = ui.state.borrow();
        state.rows.get(state.selected).is_some_and(|row| {
            matches!(&row.target, Target::File(hit) if Path::new(&hit.path) == path)
        }) && ui.file_menu.borrow().is_some()
    });
    ui.entry.grab_focus();
    ui.entry.set_position(-1);
}

fn menu(ui: &Rc<Ui>) -> gtk::Popover {
    assert!(press(&ui.window, Key::k, M::CONTROL_MASK));
    let popover = ui.file_menu.borrow().as_ref().unwrap().popover().unwrap();
    pump_until(|| popover.is_mapped());
    popover
}

fn menu_click(ui: &Rc<Ui>, title: &str) {
    let popover = menu(ui);
    compact_button(popover.upcast_ref(), title).emit_clicked();
    compact_wait_closed(&popover);
}

fn buffer_dialog() -> gtk::Window {
    gtk::Window::list_toplevels().into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.title().as_deref() == Some("File buffer"))
        .expect("buffer review opens a dialog")
}

pub(crate) fn run() {
    with_ui(|ui, root| {
        install_css();
        compact_present(ui);
        let first = root.join("Budget #1 50% & café سَلام.txt");
        let second = root.join("Second\nfile.txt");
        for path in [&first, &second] { std::fs::write(path, "unchanged fixture").unwrap(); }
        let path = first.to_str().unwrap();
        select_file(ui, &first);

        for (title, expected) in [
            ("copy_path", path.to_string()),
            ("copy_name", first.file_name().unwrap().to_str().unwrap().to_string()),
            ("copy_uri", gtk::gio::File::for_path(&first).uri().to_string()),
        ] {
            menu_click(ui, localization::tr(title));
            let board = native_clipboard();
            assert_eq!(board["text"], expected, "{title}");
            assert_eq!(board["files"], serde_json::json!([]), "text copy must replace file contents");
            eprintln!("PASS native {title}");
        }
        // Query text selection retains GTK's ordinary copy shortcut.
        ui.window.clipboard().set_text("sentinel");
        ui.entry.select_region(0, 3);
        assert!(!press(&ui.window, Key::c, M::CONTROL_MASK));
        assert_eq!(native_clipboard()["text"], "sentinel");
        ui.entry.set_position(-1);
        assert!(press(&ui.window, Key::c, M::CONTROL_MASK));
        assert_eq!(native_clipboard()["text"], path);
        let popover = menu(ui);
        assert!(press(&popover, Key::c, M::CONTROL_MASK));
        compact_wait_closed(&popover);
        assert_eq!(native_clipboard()["text"], path);
        for (key, expected) in [
            (Key::n, first.file_name().unwrap().to_str().unwrap().to_string()),
            (Key::u, gtk::gio::File::for_path(&first).uri().to_string()),
        ] {
            let popover = menu(ui);
            assert!(press(&popover, key, M::empty()));
            compact_wait_closed(&popover);
            assert_eq!(native_clipboard()["text"], expected);
            assert!(!press(&popover, key, M::empty()), "closed menus cannot consume typing");
        }
        compact_button(ui.preview_actions.upcast_ref(), localization::tr("copy")).emit_clicked();
        let board = native_clipboard();
        assert_native_files(&board, &[path.into()]);
        assert_eq!(board["text"], path);
        assert!(press(&ui.window, Key::c, M::ALT_MASK));
        assert_native_files(&native_clipboard(), &[path.into()]);
        eprintln!("PASS native Copy button and Alt+C");
        let restored = [first.clone(), second.clone()].iter()
            .map(|path| gtk::gio::File::for_path(path).uri().to_string()).collect();
        snapx_app::actions::ActionPorts::restore_files(
            &mut gtk_ports::GtkPorts::new(ui.window.clone()), restored,
        ).unwrap();
        assert_native_files(&native_clipboard(), &[path.into(), second.to_str().unwrap().into()]);
        ui.window.clipboard().set_text("invalid sentinel");
        assert!(copy_files_to_clipboard(&[]).is_err());
        assert!(copy_files_to_clipboard(&[path.to_string(), root.join("missing").to_str().unwrap().into()]).is_err());
        assert!(copy_preview_file("relative.txt", false).is_err());
        assert_eq!(native_clipboard()["text"], "invalid sentinel", "invalid file lists preserve clipboard contents");
        copy_files_to_clipboard(&[root.to_str().unwrap().into()]).unwrap();
        assert_native_files(&native_clipboard(), &[root.to_str().unwrap().into()]);
        eprintln!("PASS clipboard file restore, folders and invalid/missing file guards");

        menu_click(ui, localization::tr("add_buffer"));
        assert_eq!(ui.file_buffer.borrow().paths(), &[path]);
        menu_click(ui, localization::tr("remove_buffer"));
        assert!(ui.file_buffer.borrow().paths().is_empty());
        let popover = menu(ui);
        assert!(press(&popover, Key::b, M::CONTROL_MASK));
        compact_wait_closed(&popover);
        assert!(ui.file_buffer.borrow().contains(path));
        assert!(press(&ui.window, Key::b, M::CONTROL_MASK));
        assert!(ui.file_buffer.borrow().paths().is_empty());
        assert!(press(&ui.window, Key::b, M::CONTROL_MASK));
        select_file(ui, &second);
        menu_click(ui, localization::tr("add_buffer"));
        let paths = vec![path.to_string(), second.to_str().unwrap().to_string()];
        assert_eq!(ui.file_buffer.borrow().paths(), paths);
        menu_click(ui, localization::tr("review_buffer"));
        let dialog = buffer_dialog();
        pump_until(|| dialog.is_mapped());
        assert!(descendant::<gtk::Label>(dialog.upcast_ref(), &|label| label.text() == "2 items").is_some());
        for (title, expected) in [
            ("Copy paths", paths.join("\n")),
            ("Copy URIs", paths.iter().map(|path| gtk::gio::File::for_path(path).uri().to_string()).collect::<Vec<_>>().join("\n")),
        ] {
            compact_button(dialog.upcast_ref(), title).emit_clicked();
            assert_eq!(native_clipboard()["text"], expected, "{title}");
        }
        compact_button(dialog.upcast_ref(), "Copy files").emit_clicked();
        assert_native_files(&native_clipboard(), &paths);
        assert_eq!(ui.file_buffer.borrow().paths(), paths, "copying preserves the buffer");
        assert!(press(&dialog, Key::p, M::ALT_MASK));
        assert_eq!(native_clipboard()["text"], paths.join("\n"));
        assert!(press(&dialog, Key::u, M::ALT_MASK));
        assert_eq!(native_clipboard()["text"], paths.iter().map(|path| gtk::gio::File::for_path(path).uri().to_string()).collect::<Vec<_>>().join("\n"));
        assert!(press(&dialog, Key::c, M::ALT_MASK));
        assert_native_files(&native_clipboard(), &paths);
        eprintln!("PASS multi-file native pasteboard and buffer copy shortcuts");
        compact_button(dialog.upcast_ref(), "Remove").emit_clicked();
        assert_eq!(ui.file_buffer.borrow().paths(), &paths[1..]);
        compact_button(dialog.upcast_ref(), "Close").emit_clicked();
        assert!(press(&ui.window, Key::b, M::CONTROL_MASK | M::SHIFT_MASK));
        let dialog = buffer_dialog();
        pump_until(|| dialog.is_mapped());
        compact_button(dialog.upcast_ref(), "Clear").emit_clicked();
        assert!(ui.file_buffer.borrow().paths().is_empty());
        assert!(press(&dialog, Key::r, M::ALT_MASK));
        assert!(ui.file_buffer.borrow().paths().is_empty());
        ui.window.clipboard().set_text("empty sentinel");
        compact_button(dialog.upcast_ref(), "Copy files").emit_clicked();
        compact_button(dialog.upcast_ref(), "Copy paths").emit_clicked();
        compact_button(dialog.upcast_ref(), "Copy URIs").emit_clicked();
        assert_eq!(native_clipboard()["text"], "empty sentinel");
        assert!(descendant::<gtk::Label>(dialog.upcast_ref(), &|label| label.text() == "Buffer is empty").is_some());
        assert!(press(&dialog, Key::Escape, M::empty()));
        eprintln!("PASS buffer remove, clear, reopen, empty copy, close and Escape");

        let picture = root.join("Photo #1.png");
        ::image::RgbaImage::from_pixel(3, 2, ::image::Rgba([255, 60, 20, 255])).save(&picture).unwrap();
        select_file(ui, &picture);
        compact_button(ui.preview_actions.upcast_ref(), localization::tr("copy")).emit_clicked();
        let board = native_clipboard();
        assert_native_files(&board, &[picture.to_str().unwrap().into()]);
        assert_eq!(board["image"], true, "image-aware macOS apps must receive pixels");
        assert_eq!(board["image_size"], serde_json::json!([3, 2]));
        eprintln!("PASS native image and file representations");
        for path in [&first, &second] { assert_eq!(std::fs::read_to_string(path).unwrap(), "unchanged fixture"); }

        select_file(ui, &first);
        menu_click(ui, localization::tr("show_folder"));
        pump_until(|| !ui.window.is_visible());
        eprintln!("PASS Show in Folder dispatched and panel dismissed: {}", first.display());
        // Optional bounded pause for inspecting Finder's selected file during manual QA.
        if let Ok(seconds) = std::env::var("SNAPX_MACOS_FINDER_HOLD_SECONDS") {
            let seconds: u64 = seconds.parse().expect("integer Finder inspection duration");
            assert!(seconds <= 60);
            compact_pump(seconds * 1000);
        }
    });
    eprintln!("PASS macOS file actions and buffer end-to-end");
}
