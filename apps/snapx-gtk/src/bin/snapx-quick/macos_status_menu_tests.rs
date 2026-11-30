//! Run with SNAPX_MACOS_UI_SUITE=status-menu and the macos-ui-tests runner.
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

extern "C" {
    fn snapx_test_status_menu_count() -> i32;
    fn snapx_test_status_menu_title(index: i32) -> *const std::os::raw::c_char;
    fn snapx_test_status_menu_activate(index: i32);
    fn snapx_test_login_item_override(status: i32);
}

pub(crate) fn run() {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("com.example.SnapxStatusMenuTests")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gtk::gio::Cancellable::NONE).unwrap();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let toggles = calls.clone();
    app.connect_activate(move |_| toggles.borrow_mut().push(EVENT_TOGGLE));
    for (name, event) in [("search", EVENT_SEARCH), ("settings", EVENT_SETTINGS),
                           ("clipboard-search", EVENT_CLIPBOARD), ("restart", EVENT_RESTART)] {
        let calls = calls.clone();
        let action = gtk::gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| calls.borrow_mut().push(event));
        app.add_action(&action);
    }
    start(app.clone());
    assert_eq!(unsafe { snapx_test_status_menu_count() }, 5);
    for (index, expected) in ["Search", "Settings…", "", "Restart Snapx", "Quit Snapx"].into_iter().enumerate() {
        let title = unsafe { std::ffi::CStr::from_ptr(snapx_test_status_menu_title(index as i32)) };
        assert_eq!(title.to_str().unwrap(), expected);
    }
    eprintln!("PASS native menu labels, order, restart and removal of login item");

    let started = std::time::Instant::now();
    unsafe {
        snapx_test_status_menu_activate(0);
        snapx_test_status_menu_activate(0);
    }
    snapx_status_event(EVENT_TOGGLE);
    snapx_status_event(EVENT_CLIPBOARD);
    unsafe {
        snapx_test_status_menu_activate(1);
        snapx_test_status_menu_activate(3);
    }
    assert!(calls.borrow().is_empty(), "GTK actions must wait until the native callback returns");
    let context = glib::MainContext::default();
    while calls.borrow().len() < 6 && started.elapsed() < std::time::Duration::from_secs(1) {
        context.iteration(false);
    }
    assert_eq!(*calls.borrow(), [EVENT_SEARCH, EVENT_SEARCH, EVENT_TOGGLE,
                               EVENT_CLIPBOARD, EVENT_SETTINGS, EVENT_RESTART]);
    eprintln!("PASS burst delivery without lost events or Search toggling; elapsed={:?}", started.elapsed());

    use crate::login_settings::Status;
    for (raw, expected) in [(0, Status::Disabled), (1, Status::Enabled), (2, Status::RequiresApproval), (3, Status::Disabled)] {
        assert_eq!(login_status_from_native(raw).unwrap(), expected);
    }
    assert!(login_status_from_native(4).is_err());
    let config = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    assert_eq!(crate::login_settings::status(config.path(), &executable).ok(), login_item_status().ok());
    assert!(!config.path().join("autostart").exists());
    eprintln!("PASS native login state, approval state and side-effect-free read");
    shutdown();

    crate::feature_ui_tests::with_ui(|ui, root| {
        // Saving General can register shortcuts. Use a private test binding
        // and disable clipboard registration so the running app is untouched.
        let mut settings = crate::read_settings();
        settings["hotkey"] = serde_json::json!("<Control><Alt><Shift>F12");
        settings["clipboard_hotkey_enabled"] = serde_json::json!(false);
        std::fs::write(root.join("settings.json"), settings.to_string()).unwrap();
        crate::install_css();
        crate::app::connect_status_menu_test_panel(ui);
        start(ui.window.application().unwrap());
        for trial in 0..6 {
            if trial % 2 == 0 { ui.window.set_visible(false); }
            let started = std::time::Instant::now();
            unsafe { snapx_test_status_menu_activate(0); }
            // A source queued after Search proves its callback has run even
            // when the panel was already visible before the menu click.
            let dispatched = Rc::new(std::cell::Cell::new(false));
            let after_search = dispatched.clone();
            glib::idle_add_local_full(glib::Priority::DEFAULT, move || {
                after_search.set(true);
                glib::ControlFlow::Break
            });
            while (!dispatched.get() || !ui.window.is_visible() || !ui.window.is_active())
                && started.elapsed() < std::time::Duration::from_secs(3)
            {
                context.iteration(false);
            }
            assert!(ui.window.is_visible() && ui.window.is_active(), "Search must reveal and focus the panel, trial {trial}");
            eprintln!("PASS real panel Search trial={trial} focused after {:?}", started.elapsed());
        }
        // Reproduce the user's exact state: a valid app whose native login
        // registration is NotFound must let the user switch on and save.
        unsafe { snapx_test_login_item_override(3); }
        for enabled in [true, false] {
            ui.window.application().unwrap().activate_action("settings", None);
            let startup = gtk::Window::list_toplevels().into_iter()
                .find_map(|window| startup_switch(&window)).expect("General startup switch");
            assert!(startup.is_sensitive());
            assert_eq!(startup.is_active(), !enabled);
            assert!(startup.activate(), "the actual switch activation must be available");
            let activated = std::time::Instant::now();
            while startup.is_active() != enabled && activated.elapsed() < std::time::Duration::from_secs(1) {
                context.iteration(false);
            }
            assert_eq!(startup.is_active(), enabled);
            let window = startup.root().unwrap().downcast::<gtk::Window>().unwrap();
            let save = named_widget(window.upcast_ref(), "settings-save").unwrap().downcast::<gtk::Button>().unwrap();
            save.emit_clicked();
            assert_eq!(login_item_status().unwrap(), if enabled { Status::Enabled } else { Status::Disabled },
                       "Save must apply the changed native login preference");
            assert!(!window.is_visible(), "successful Save must close Settings");
        }
        unsafe { snapx_test_login_item_override(-1); }
        for window in gtk::Window::list_toplevels() {
            if let Ok(window) = window.downcast::<gtk::Window>() {
                if window != ui.window { window.close(); }
            }
        }
        eprintln!("PASS real General switch toggles and saves on/off from native NotFound state");
        shutdown();
    });
}

fn startup_switch(widget: &gtk::Widget) -> Option<gtk::Switch> {
    named_widget(widget, "start-at-login")?.downcast::<gtk::Switch>().ok()
}

fn named_widget(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if widget.widget_name() == name {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = named_widget(&widget, name) { return Some(found); }
        child = widget.next_sibling();
    }
    None
}
