//! The composition root: process arguments, capabilities, services, then the panel window.
//!
//! `run` reads top to bottom: the single-instance lock, the portal guard, the one worker supervisor,
//! the five GApplication callbacks, and the event loop. Every callback body lives in a focused
//! function below so this file stays one screen of decisions.
use super::*;

/// The `snapx` binary: the one next to this executable, else whatever the PATH has.
pub(super) fn snapx_program() -> PathBuf {
    if let Ok(executable) = std::env::current_exe() {
        if let Some(folder) = executable.parent() {
            let sibling = folder.join("snapx");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("snapx")
}

/// A bus other than the user's systemd session bus. GTK registers with the desktop portal and reads settings at
/// startup; in a private bus that starts a second portal, and xdg-desktop-portal-hyprland segfaults while exiting
/// with the bus. Snapx does not need portals, so it skips them there.
pub(super) fn private_session_bus(address: &str, uid: u32) -> bool {
    let user_bus = format!("unix:path=/run/user/{uid}/bus");
    !address.split(';').any(|candidate| candidate.starts_with(&user_bus))
}

/// `no-portals` is GDK's documented switch (same as `gtk_disable_portals()`), read before GTK initializes. Keep any
/// debug flags the caller already set.
pub(super) fn gdk_debug_without_portals(current: &str) -> String {
    if current.split(',').any(|flag| flag.trim() == "no-portals") {
        current.to_string()
    } else if current.trim().is_empty() {
        "no-portals".to_string()
    } else {
        format!("{current},no-portals")
    }
}

/// Write a command-line response to the process that started `--status`, not the primary instance's stdout.
fn print_command_line(command: &gtk4::gio::ApplicationCommandLine, text: &str) {
    use gtk4::glib::translate::ToGlibPtr;
    let text = std::ffi::CString::new(format!("{text}\n")).expect("status text has no NUL");
    unsafe {
        gtk4::gio::ffi::g_application_command_line_print(
            command.to_glib_none().0,
            b"%s\0".as_ptr().cast(),
            text.as_ptr(),
        );
    }
}

/// Point GTK/GLib at the resources inside Snapx.app. Without this, a Homebrew-built
/// GTK on a clean Mac looks in /opt/homebrew and starts without schemas or loaders.
#[cfg(target_os = "macos")]
fn configure_bundle_resources() {
    let Ok(executable) = std::env::current_exe() else { return };
    let Some(contents) = executable.parent().and_then(std::path::Path::parent) else { return };
    let resources = contents.join("Resources");
    if !resources.is_dir() { return; }
    let share = resources.join("share");
    if share.is_dir() {
        let mut data_dirs = vec![share.clone()];
        data_dirs.extend(std::env::split_paths(&std::env::var_os("XDG_DATA_DIRS").unwrap_or_default()));
        if let Ok(joined) = std::env::join_paths(data_dirs) {
            std::env::set_var("XDG_DATA_DIRS", joined);
        }
    }
    let schemas = share.join("glib-2.0/schemas");
    if schemas.is_dir() { std::env::set_var("GSETTINGS_SCHEMA_DIR", schemas); }
    let fonts = resources.join("etc/fonts");
    if fonts.is_dir() { std::env::set_var("FONTCONFIG_PATH", fonts); }
    let pixbuf_dir = resources.join("lib/gdk-pixbuf-2.0/2.10.0/loaders");
    let pixbuf = resources.join("lib/gdk-pixbuf-2.0/2.10.0/loaders.cache");
    if pixbuf_dir.is_dir() { std::env::set_var("GDK_PIXBUF_MODULEDIR", pixbuf_dir); }
    if pixbuf.is_file() { std::env::set_var("GDK_PIXBUF_MODULE_FILE", pixbuf); }
}

/// Register the symbolic icons that live in the codebase. Packaged builds read
/// `Resources/share/icons`; debug builds read `app/data/icons` from the checkout.
#[cfg(target_os = "macos")]
fn configure_icon_theme() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let theme = gtk::IconTheme::for_display(&display);
    if let Ok(executable) = std::env::current_exe() {
        if let Some(contents) = executable.parent().and_then(std::path::Path::parent) {
            let icons = contents.join("Resources/share/icons");
            if icons.is_dir() {
                theme.add_search_path(icons);
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/data/icons");
        if dev.is_dir() {
            theme.add_search_path(dev);
        }
    }
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_icon_theme_name(Some("Snapx"));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivationMode {
    Foreground,
    Hidden,
    Command,
}

fn initialize_desktop() {
    // GTK's own search fields and accessibility hints also follow the saved UI
    // language. Resolve the app choice before GTK starts, independently of
    // POSIX locale variables used to resolve the System language choice.
    let settings = read_settings();
    let language = localization::resolve_index(settings.get("launcher_language").and_then(Value::as_str), localization::system_index());
    localization::initialize(Some(localization::LANGUAGES[language].0));
    std::env::remove_var("LANGUAGE");
    motion_trace::initialize();
    // A crashed or killed session cannot remove its rendered frames; do it before the first preview.
    preview_cancel::sweep_stale_temp_files();
    avoid_private_portals();
    media_plugins::configure();
}

pub(super) fn run() -> glib::ExitCode {
    #[cfg(target_os = "macos")]
    if let Some(code) = macos_control::forward_cli() {
        return code;
    }
    #[cfg(target_os = "macos")]
    configure_bundle_resources();
    // Claim the single-instance control socket before GTK, services or the
    // panel exist. An unforwarded ordinary start while an owner is live exits
    // here without starting a second set of services or a second UI.
    #[cfg(target_os = "macos")]
    let mut control = match macos_control::ControlSocket::acquire() {
        Ok(control) => control,
        Err(error) => {
            eprintln!("Snapx: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let _index_access = match snapx::index_access::shared() {
        Ok(lock) => lock,
        Err(error) => { eprintln!("Cannot start Snapx: {error:#}"); return glib::ExitCode::FAILURE; }
    };
    initialize_desktop();

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let activation_mode = Rc::new(Cell::new(ActivationMode::Foreground));
    let activation_time = Rc::new(Cell::new(0));
    // One owner for the index service, the serve connection, the decision runtime and the small workers.
    let workers = WorkerSupervisor::new(snapx_program(), paths::settings_file(), query_session::snapshot().index(), index_log);
    let panel: Rc<RefCell<Option<Rc<Ui>>>> = Rc::new(RefCell::new(None));
    let hotkey: Rc<RefCell<Option<global_shortcut::Hotkey>>> = Rc::new(RefCell::new(None));
    let launcher: Rc<OnceCell<Rc<Launcher>>> = Rc::new(OnceCell::new());

    register_actions(&app, &panel, &activation_mode, &hotkey, &activation_time);
    connect_startup(&app, &launcher, workers.index());
    connect_shutdown(&app, &hotkey, workers.clone());
    connect_command_line(&app, &panel, &activation_mode, &hotkey);
    connect_activate(&app, &panel, &activation_mode, &launcher, &workers, &activation_time);

    // Control replies run on the GTK main loop so they read the same panel and
    // shortcut state as the in-process `--status` command.
    #[cfg(target_os = "macos")]
    {
        let status_panel = panel.clone();
        let status_hotkey = hotkey.clone();
        control.serve(app.clone(), move || {
            let panel = status_panel.borrow();
            let hotkey = status_hotkey.borrow();
            let status = status_json(panel.as_deref(), hotkey.as_ref(), true, None);
            status
        });
    }

    let result = app.run();
    // Drop after the GTK loop: stops the accept thread and removes only the
    // socket this process created.
    #[cfg(target_os = "macos")]
    drop(control);
    // Reap the owned runtime after the GTK event loop ends, never blocking a live UI.
    workers.join_decision();
    result
}

/// The flat status object shared by the in-process `--status` command and the
/// macOS control socket. Both running and stopped replies use the same keys so
/// scripts never need two schemas.
pub(super) fn status_json(
    panel: Option<&Ui>,
    hotkey: Option<&global_shortcut::Hotkey>,
    running: bool,
    error: Option<&str>,
) -> serde_json::Value {
    let mut status = status_without_native(panel, hotkey, running, error);
    #[cfg(target_os = "macos")]
    {
        if running {
            let native = macos_services::status_json();
            status["shortcut_bound"] = native["hotkey"].clone();
            status["clipboard_bound"] = native["clipboard_hotkey"].clone();
            status["macos"] = native;
        }
    }
    status
}

/// Status fields that do not query native services. Stopped replies and the
/// control socket's timeout fallback use this, so their key set stays identical
/// to a running reply without touching AppKit off the main thread.
pub(super) fn status_without_native(
    panel: Option<&Ui>,
    hotkey: Option<&global_shortcut::Hotkey>,
    running: bool,
    error: Option<&str>,
) -> serde_json::Value {
    let mut status = shortcut_setup::status_json();
    let integration = panel.map(|ui| &ui.integration).cloned()
        .unwrap_or_else(snapx_app::quick::integration::detect);
    status["environment"] = serde_json::to_value(&integration.environment).unwrap_or(serde_json::Value::Null);
    status["integrations"] = serde_json::json!({
        "apps": integration.apps.key(),
        "settings": integration.settings.map(|source| source.key()),
        "actions": integration.actions.map(|source| source.key()),
        "agent": integration.agent,
    });
    status["running"] = serde_json::json!(running);
    status["app_id"] = serde_json::json!(APP_ID);
    status["version"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
    if let Some(hotkey) = hotkey {
        let (bound, clipboard) = hotkey.status();
        status["shortcut"] = serde_json::json!({"binding": bound, "clipboard": clipboard});
        status["shortcut_bound"] = serde_json::json!(bound);
        status["clipboard_bound"] = serde_json::json!(clipboard);
    } else {
        let settings = read_settings();
        status["shortcut"] = serde_json::json!({
            "binding": global_shortcut::configured(&settings),
            "clipboard": global_shortcut::configured_clipboard(&settings).is_some(),
        });
        status["shortcut_bound"] = serde_json::json!(false);
        status["clipboard_bound"] = serde_json::json!(false);
    }
    status["panel_visible"] = serde_json::json!(panel.is_some_and(|ui| ui.window.is_visible()));
    status["panel_focused"] = serde_json::json!(panel.is_some_and(|ui| ui.window.is_active()));
    status["setup_visible"] = serde_json::json!(panel.is_some() && setup_wizard::visible());
    status["macos"] = serde_json::Value::Null;
    status["error"] = error.map_or(serde_json::Value::Null, |error| serde_json::json!(error));
    status
}

/// GTK must not start a second desktop portal on an isolated test bus.
fn avoid_private_portals() {
    if std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .ok()
        .is_some_and(|address| private_session_bus(&address, unsafe { libc::getuid() }))
    {
        let debug = std::env::var("GDK_DEBUG").unwrap_or_default();
        std::env::set_var("GDK_DEBUG", gdk_debug_without_portals(&debug));
    }
}

/// GApplication actions: the hotkey registration, search, clipboard search, settings, quit and restart.
fn register_actions(
    app: &gtk::Application,
    panel: &Rc<RefCell<Option<Rc<Ui>>>>,
    activation_mode: &Rc<Cell<ActivationMode>>,
    hotkey: &Rc<RefCell<Option<global_shortcut::Hotkey>>>,
    activation_time: &Rc<Cell<u32>>,
) {
    #[cfg(not(target_os = "macos"))]
    let shortcut_app = app.downgrade();
    #[cfg(not(target_os = "macos"))]
    let shortcut_time = activation_time.clone();
    let shortcut_owner = hotkey.clone();
    let register = gtk::gio::SimpleAction::new("register-shortcut", None);
    register.connect_activate(move |_, _| {
        shortcut_owner.borrow_mut().take();
        let settings = read_settings();
        let panel_accelerator = global_shortcut::configured(&settings);
        let clipboard_accelerator = global_shortcut::configured_clipboard(&settings);
        #[cfg(target_os = "macos")]
        if macos_services::hotkeys_enabled(&settings) {
            configure_saved_macos_shortcuts(&panel_accelerator, clipboard_accelerator.as_deref());
        }
        #[cfg(not(target_os = "macos"))]
        {
            let Some(app) = shortcut_app.upgrade() else { return };
            let weak = app.downgrade();
            let time = shortcut_time.clone();
            *shortcut_owner.borrow_mut() = Some(global_shortcut::Hotkey::start(
                &panel_accelerator,
                clipboard_accelerator,
                move |event| {
                    if let Some(app) = weak.upgrade() {
                        time.set(event.timestamp);
                        ACTIVATION_TOKEN.with(|slot| *slot.borrow_mut() = event.token);
                        match event.target {
                            global_shortcut::Activation::Panel => app.activate(),
                            global_shortcut::Activation::Clipboard => { app.activate_action("clipboard-search", None); }
                        }
                    }
                }));
        }
    });
    app.add_action(&register);

    let search_app = app.downgrade();
    let search_panel = panel.clone();
    let search_action = gtk::gio::SimpleAction::new("search", None);
    search_action.connect_activate(move |_, _| {
        let Some(app) = search_app.upgrade() else { return };
        let visible = search_panel.borrow().as_ref().is_some_and(|ui| ui.window.is_visible());
        if !visible { app.activate(); }
        else if let Some(ui) = search_panel.borrow().as_ref().cloned() { reveal_panel(&ui); }
    });
    app.add_action(&search_action);

    // The Super+M path: reveal the panel without toggling it away, then search what the clipboard holds.
    let clipboard_app = app.downgrade();
    let clipboard_panel = panel.clone();
    let clipboard_mode = activation_mode.clone();
    let clipboard_time = activation_time.clone();
    let clipboard_action = gtk::gio::SimpleAction::new("clipboard-search", None);
    clipboard_action.connect_activate(move |_, _| {
        if global_shortcut::configured_clipboard(&read_settings()).is_none() { return; }
        let Some(app) = clipboard_app.upgrade() else { return };
        let timestamp = clipboard_time.replace(0);
        if let Some(ui) = clipboard_panel.borrow().as_ref().cloned() {
            if !ui.window.is_visible() || ui.panel_motion.is_closing() {
                motion_trace::begin();
                *ui.previous_window.borrow_mut() = window_actions::capture();
                reveal_panel_at(&ui, timestamp);
                refresh_after_reveal(&ui);
            } else {
                reveal_panel_at(&ui, timestamp);
            }
            schedule_clipboard_query(&ui);
            return;
        }
        clipboard_mode.set(ActivationMode::Command);
        app.activate();
        if let Some(ui) = clipboard_panel.borrow().as_ref().cloned() { schedule_clipboard_query(&ui); }
    });
    app.add_action(&clipboard_action);

    let settings_app = app.downgrade();
    let settings_panel = panel.clone();
    let settings_mode = activation_mode.clone();
    let settings_action = gtk::gio::SimpleAction::new("settings", None);
    settings_action.connect_activate(move |_, _| {
        let Some(app) = settings_app.upgrade() else { return };
        if settings_panel.borrow().is_none() { settings_mode.set(ActivationMode::Hidden); app.activate(); }
        if let Some(ui) = settings_panel.borrow().as_ref().cloned() { show_settings(&ui); }
    });
    app.add_action(&settings_action);

    let setup_app = app.downgrade();
    let setup_panel = panel.clone();
    let setup_mode = activation_mode.clone();
    let setup_action = gtk::gio::SimpleAction::new("onboarding", None);
    setup_action.connect_activate(move |_, _| {
        let Some(app) = setup_app.upgrade() else { return };
        if setup_panel.borrow().is_none() { setup_mode.set(ActivationMode::Hidden); app.activate(); }
        if let Some(ui) = setup_panel.borrow().as_ref().cloned() { show_onboarding(&ui); }
    });
    app.add_action(&setup_action);

    let query_app = app.downgrade();
    let query_panel = panel.clone();
    let query_mode = activation_mode.clone();
    let query_action = gtk::gio::SimpleAction::new("query-panel", Some(glib::VariantTy::new("(bs)").unwrap()));
    query_action.connect_activate(move |_, parameter| {
        let Some((history, query)) = parameter.and_then(|value| value.get::<(bool, String)>()) else { return };
        let Some(app) = query_app.upgrade() else { return };
        let visible = query_panel.borrow().as_ref().is_some_and(|ui| ui.window.is_visible());
        if !visible { query_mode.set(ActivationMode::Command); app.activate(); }
        if let Some(ui) = query_panel.borrow().as_ref().cloned() {
            if history {
                ui.entry.set_text("");
                apply_filter(&ui, Filter::History);
            } else {
                apply_filter(&ui, Filter::All);
                ui.entry.set_text(&query);
            }
            if visible { reveal_panel(&ui); }
        }
    });
    app.add_action(&query_action);

    let quit_app = app.downgrade();
    let quit_action = gtk::gio::SimpleAction::new("quit", None);
    quit_action.connect_activate(move |_, _| { if let Some(app) = quit_app.upgrade() { app.quit(); } });
    app.add_action(&quit_action);

    // Wait for this process to finish its normal worker/socket shutdown before
    // starting the replacement, so there is only one desktop session owner.
    let restart_app = app.downgrade();
    let restart_action = gtk::gio::SimpleAction::new("restart", None);
    restart_action.connect_activate(move |_, _| {
        if let Err(error) = restart_detached() {
            eprintln!("Could not restart Snapx: {error}");
            return;
        }
        if let Some(app) = restart_app.upgrade() { app.quit(); }
    });
    app.add_action(&restart_action);
}

/// Startup: the launcher lanes, the clipboard watchers, the tray and the compositor window rules.
fn connect_startup(app: &gtk::Application, launcher: &Rc<OnceCell<Rc<Launcher>>>, index: Rc<index_supervisor::Supervisor>) {
    let startup_launcher = launcher.clone();
    let app = app.clone();
    app.connect_startup(move |app| {
        #[cfg(target_os = "linux")]
        gtk::Window::set_default_icon_name(APP_ID);
        #[cfg(not(target_os = "linux"))]
        let _ = &index;
        #[cfg(target_os = "macos")]
        configure_icon_theme();
        // Only the process that owns the control socket reaches startup, so
        // AppKit services are never installed by a secondary instance.
        #[cfg(target_os = "macos")]
        {
            let settings = read_settings();
            let panel_accelerator = global_shortcut::configured(&settings);
            let clipboard_accelerator = global_shortcut::configured_clipboard(&settings);
            macos_services::start(app.clone());
            if macos_services::hotkeys_enabled(&settings) {
                configure_saved_macos_shortcuts(&panel_accelerator, clipboard_accelerator.as_deref());
            }
        }
        if let Ok(decision) = snapx::launcher_runtime::decision_settings::DecisionSettings::from_settings(&read_settings()) {
            search_controller::decision_settings_changed(&decision);
        }
        startup_launcher.get_or_init(|| {
            let launcher = Launcher::from_environment_async();
            launcher.start_startup_rates();
            launcher.start_startup_stocks();
            Rc::new(launcher)
        });
        #[cfg(target_os = "linux")]
        snapx_app::quick::clipboard_watch::spawn();
        snapx_app::quick::network_history::spawn();
        #[cfg(target_os = "linux")]
        if let Err(error) = tray::start(app, index.status.clone(), index.paused.clone()) { eprintln!("Snapx tray: {error}"); }
        // Hyprland and sway tile a normal toplevel; float it once per compositor session.
        window_rules::apply_async();
        // Isolated test/session buses must not activate another desktop portal instance.
        #[cfg(not(target_os = "macos"))]
        {
            let private = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()
                .is_some_and(|address| private_session_bus(&address, unsafe { libc::getuid() }));
            let settings = read_settings();
            let shortcut_configured = settings.get("hotkey").and_then(serde_json::Value::as_str).is_some();
            let setup_complete = snapx::launcher_runtime::setup::SetupRecord::from_settings(&settings).can_register_shortcut();
            if shortcut_setup::should_register_on_startup(private, setup_complete || shortcut_configured) { app.activate_action("register-shortcut", None); }
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("SNAPX_SETUP_DRIVER").is_some() { crate::setup_wizard::diagnostics::register(); }
    });
}

#[cfg(target_os = "macos")]
fn configure_saved_macos_shortcuts(panel: &str, clipboard: Option<&str>) {
    match macos_services::configure_hotkeys(panel, clipboard) {
        Ok(Some(error)) | Err(error) => eprintln!("Snapx: {error}"),
        Ok(None) => {}
    }
}

#[cfg(target_os = "macos")]
pub(super) fn enable_configured_macos_shortcuts() -> Result<String, String> {
    let settings = read_settings();
    let panel = global_shortcut::configured(&settings);
    let clipboard = global_shortcut::configured_clipboard(&settings);
    macos_services::enable_hotkeys(&panel, clipboard.as_deref())
}

fn connect_shutdown(app: &gtk::Application, hotkey: &Rc<RefCell<Option<global_shortcut::Hotkey>>>, workers: Rc<WorkerSupervisor>) {
    let shutdown_hotkey = hotkey.clone();
    app.connect_shutdown(move |_| {
        #[cfg(target_os = "macos")]
        snapx_app::quick::network::shutdown();
        snapx::launcher_runtime::provisioning::Coordinator::global().cancel_all();
        snapx::launcher_runtime::helper_setup::cancel_all();
        workers.shutdown();
        shutdown_hotkey.borrow_mut().take();
        #[cfg(target_os = "macos")]
        macos_services::shutdown();
    });
}

/// Command-line dispatch: one-shot verbs answer without a window; the rest reveal or fill the panel.
fn connect_command_line(
    app: &gtk::Application,
    panel: &Rc<RefCell<Option<Rc<Ui>>>>,
    activation_mode: &Rc<Cell<ActivationMode>>,
    hotkey: &Rc<RefCell<Option<global_shortcut::Hotkey>>>,
) {
    let command_panel = panel.clone();
    let command_mode = activation_mode.clone();
    let command_hotkey = hotkey.clone();
    app.connect_command_line(move |app, command| {
        let arguments: Vec<String> = command.arguments().iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
        let requested = match legacy_cli::parse(&arguments) {
            Ok(requested) => requested,
            Err(error) => { eprintln!("Snapx: {error}"); return glib::ExitCode::FAILURE; }
        };
        match requested {
            legacy_cli::Command::Quit => app.quit(),
            legacy_cli::Command::Background => {
                if command_panel.borrow().is_none() { command_mode.set(ActivationMode::Hidden); app.activate(); }
            }
            legacy_cli::Command::Toggle => app.activate(),
            legacy_cli::Command::Settings => app.activate_action("settings", None),
            legacy_cli::Command::Clipboard => app.activate_action("clipboard-search", None),
            legacy_cli::Command::Onboarding => app.activate_action("onboarding", None),
            legacy_cli::Command::Status => {
                let panel = command_panel.borrow();
                let hotkey = command_hotkey.borrow();
                let status = status_json(panel.as_deref(), hotkey.as_ref(), true, None);
                print_command_line(command, &status.to_string());
                return glib::ExitCode::SUCCESS;
            }
            legacy_cli::Command::SetupShortcut => {
                #[cfg(not(target_os = "macos"))]
                let result = {
                    let executable = std::env::current_exe().unwrap_or_default();
                    let settings = read_settings();
                    let panel = global_shortcut::configured(&settings);
                    let clipboard = global_shortcut::configured_clipboard(&settings);
                    shortcut_setup::apply(shortcut_setup::detect(), &executable, &panel, clipboard.as_deref())
                };
                #[cfg(target_os = "macos")]
                let result = enable_configured_macos_shortcuts().map(|note| vec![note]);
                return match result {
                    Ok(notes) => {
                        for note in notes { println!("{note}"); }
                        glib::ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("Snapx shortcut setup: {error}");
                        glib::ExitCode::FAILURE
                    }
                };
            }
            legacy_cli::Command::History => app.activate_action("query-panel", Some(&(true, "").to_variant())),
            legacy_cli::Command::Search(query) => app.activate_action("query-panel", Some(&(false, query).to_variant())),
        }
        glib::ExitCode::SUCCESS
    });
}

/// Activation: build the panel once, then toggle it on later activations.
fn connect_activate(
    app: &gtk::Application,
    panel: &Rc<RefCell<Option<Rc<Ui>>>>,
    activation_mode: &Rc<Cell<ActivationMode>>,
    launcher: &Rc<OnceCell<Rc<Launcher>>>,
    workers: &Rc<WorkerSupervisor>,
    activation_time: &Rc<Cell<u32>>,
) {
    let on_activate = panel.clone();
    let activate_mode = activation_mode.clone();
    let active_workers = workers.clone();
    let activate_time = activation_time.clone();
    let activate_launcher = launcher.clone();
    let app = app.clone();
    app.connect_activate(move |app| {
        let timestamp = activate_time.replace(0);
        let mode = activate_mode.replace(ActivationMode::Foreground);
        if let Some(ui) = on_activate.borrow().as_ref().cloned() {
            if ui.window.is_visible() && !ui.panel_motion.is_closing() {
                dismiss_panel(&ui);
            } else {
                motion_trace::begin();
                *ui.previous_window.borrow_mut() = window_actions::capture();
                reveal_panel_at(&ui, timestamp);
                ui.entry.select_region(0, i32::from(ui.entry.text_length()));
                refresh_after_reveal(&ui);
                if mode == ActivationMode::Foreground && onboarding::needed(&read_settings()) { show_onboarding(&ui); }
                capture_panel_once(&ui);
            }
            return;
        }
        if mode != ActivationMode::Hidden { motion_trace::begin(); }
        let previous_window = window_actions::capture();
        let runtime = activate_launcher.get().expect("startup precedes activation");
        let ui = build_ui(app, runtime.clone(), active_workers.clone());
        *ui.previous_window.borrow_mut() = previous_window;
        *on_activate.borrow_mut() = Some(ui.clone());
        render(&ui);
        if mode != ActivationMode::Hidden {
            reveal_panel_at(&ui, timestamp);
            if mode == ActivationMode::Foreground && onboarding::needed(&read_settings()) { show_onboarding(&ui); }
            capture_panel_once(&ui);
        }
    });
}

#[cfg(all(test, feature = "macos-ui-tests"))]
pub(super) fn connect_status_menu_test_panel(ui: &Rc<Ui>) {
    let app = ui.window.application().unwrap();
    let panel = Rc::new(RefCell::new(Some(ui.clone())));
    let mode = Rc::new(Cell::new(ActivationMode::Foreground));
    let time = Rc::new(Cell::new(0));
    let launcher = Rc::new(OnceCell::new());
    launcher.get_or_init(|| ui.launcher.clone());
    register_actions(&app, &panel, &mode, &Rc::new(RefCell::new(None)), &time);
    connect_activate(&app, &panel, &mode, &launcher, &ui.workers, &time);
}

/// `SNAPX_SCREENSHOT=/path/panel.png` captures the visible panel after activation.
/// Used by the macOS packaging/docs lane where the terminal lacks Screen Recording.
fn capture_panel_once(ui: &Ui) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Ok(path) = std::env::var("SNAPX_SCREENSHOT") else { return };
    ONCE.call_once(move || {
        let path = std::path::PathBuf::from(path);
        let weak = ui.window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(800), move || {
            let Some(window) = weak.upgrade() else { return };
            use gtk::prelude::*;
            let Some(target) = window.child() else {
                eprintln!("Snapx screenshot: panel has no content widget");
                return;
            };
            let width = target.width().max(1) as f64;
            let height = target.height().max(1) as f64;
            let paintable = gtk::WidgetPaintable::new(Some(&target));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, width, height);
            let result = (|| -> Result<(), String> {
                let node = snapshot.to_node().ok_or_else(|| "panel rendered no node".to_string())?;
                let native = window.native().ok_or_else(|| "panel has no native surface".to_string())?;
                let renderer = native.renderer().ok_or_else(|| "panel has no renderer".to_string())?;
                let bounds = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
                let texture = renderer.render_texture(&node, Some(&bounds));
                texture.save_to_png(&path).map_err(|error| error.to_string())
            })();
            if let Err(error) = result {
                eprintln!("Snapx screenshot: {error}");
            }
            if let Some(app) = window.application() { app.quit(); } else { window.close(); }
        });
    });
}
