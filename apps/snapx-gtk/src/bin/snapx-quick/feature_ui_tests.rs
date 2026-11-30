//! Isolated desktop contracts for capability negotiation, filter generations and history replay.
use super::*;

#[cfg(target_os = "macos")]
#[path = "file_actions_ui_tests.rs"]
pub(super) mod macos_file_actions;

fn private_xdg_path(path: &Path, home: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    path != home
        && ![".config", ".local/share", ".local/state", ".cache"]
            .iter()
            .any(|leaf| {
                path.starts_with(
                    home.join(leaf)
                        .canonicalize()
                        .unwrap_or_else(|_| home.join(leaf)),
                )
            })
        && !path.starts_with(Path::new("/run/user").join(unsafe { libc::geteuid() }.to_string()))
}

#[test]
fn isolation_guard_accepts_private_workspace_paths_and_rejects_desktop_profiles() {
    let home = Path::new("/home/example");
    assert!(private_xdg_path(
        Path::new("/home/example/apps/Snapx/target/coverage/gtk-sandbox/1/config"),
        home
    ));
    assert!(private_xdg_path(
        Path::new("/tmp/snapx-private/config"),
        home
    ));
    for path in [
        "/home/example/.config",
        "/home/example/.config/snapx",
        "/home/example/.local/share/snapx",
        "/home/example/.cache/snapx",
        "/home/example",
        "relative/config",
        "/tmp/../home/example/.config",
    ] {
        assert!(!private_xdg_path(Path::new(path), home), "{path}");
    }
}

fn isolated() {
    #[cfg(target_os = "macos")]
    {
        let root = PathBuf::from(std::env::var_os("SNAPX_ROOT").expect("run with a private SNAPX_ROOT"));
        let home = PathBuf::from(std::env::var_os("HOME").expect("actual home directory"));
        assert!(private_xdg_path(&root, &home) && !root.starts_with(home.join("Library")),
            "run with a private SNAPX_ROOT outside the desktop profile");
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(
            std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .unwrap_or_default()
                .contains("/tmp/"),
            "run under a private session bus"
        );
        let home = PathBuf::from(std::env::var_os("HOME").expect("actual home directory"));
        for variable in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            let path = PathBuf::from(std::env::var_os(variable).unwrap_or_default());
            assert!(
                private_xdg_path(&path, &home),
                "run with private {variable}: {}",
                path.display()
            );
        }
    }
    gtk::init().unwrap();
}
pub(super) fn with_ui(run: impl FnOnce(&Rc<Ui>, &Path)) {
    with_apps(Vec::new(), run);
}
#[cfg(target_os = "linux")]
pub(super) fn omarchy_fixture(root: &Path) {
    let menu = root.join("default/omarchy/omarchy-menu.jsonc");
    std::fs::create_dir_all(menu.parent().unwrap()).unwrap();
    std::fs::write(menu, "[]").unwrap();
    std::env::set_var("OMARCHY_PATH", root);
    std::env::set_var("XDG_CURRENT_DESKTOP", "Omarchy");
}
fn with_apps(apps: Vec<snapx_app::quick::apps::AppEntry>, run: impl FnOnce(&Rc<Ui>, &Path)) {
    isolated();
    let root = tempfile::tempdir().unwrap();
    let settings = root.path().join("settings.json");
    std::fs::write(&settings, r#"{"roots":["/allowed"],"onboarded":true}"#).unwrap();
    query_session::with_file(settings, || {
        let launcher = Launcher::new(
            apps,
            None,
            snapx_app::quick::snippets::Snippets::load(&root.path().join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        )
        .with_app_usage_path(root.path().join("usage.json"));
        let app = gtk::Application::builder()
            .application_id("com.example.SnapxFilterContracts")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(
            snapx_program(),
            root.path().join("absent.json"),
            root.path().join("index"),
            Stdio::null,
        ));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        ui.state.borrow_mut().search_off = true;
        run(&ui, root.path());
        ui.window.close();
        ui.index_supervisor.shutdown();
    });
}
fn filters(folder: &str) -> filter_controls::Applied {
    filter_controls::Applied {
        spec: filter_controls::Draft {
            folders: folder.into(),
            ..Default::default()
        }
        .parse()
        .unwrap(),
        error: None,
    }
}
fn attach(ui: &Rc<Ui>, wire: &Path) -> Sender<String> {
    let mut child = Command::new("tee")
        .arg(wire)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let (sender, lines) = mpsc::channel();
    ui.workers.install_fixture(Search::fixture(child, stdin, lines));
    let mut state = ui.state.borrow_mut();
    state.search = Some(());
    state.search_off = false;
    sender
}
fn wire(path: &Path, minimum: usize) -> Vec<Value> {
    wait_for_wire(path, |messages| messages.len() >= minimum)
}
fn wait_for_wire(path: &Path, ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..200 {
        let messages: Vec<Value> = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if ready(&messages) {
            return messages;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("transport did not receive expected messages");
}
fn acknowledge(sender: &Sender<String>, id: u64, features: &[&str]) {
    sender
        .send(serde_json::json!({"id":id,"schema_version":1,"features":features}).to_string())
        .unwrap();
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn file_search_status_distinguishes_pending_empty_and_disconnected() {
    with_ui(|ui, root| {
        let capture = root.join("status-wire");
        let sender = attach(ui, &capture);
        ui.entry.set_text("zqvxqzqvxq");
        assert!(is_searching(&ui.state.borrow()));
        issue_search(ui);
        let words_id = ui.state.borrow().pending.expect("word search request");
        wait_for_wire(&capture, |requests| requests.iter().any(|request| request["id"] == words_id));
        sender.send(serde_json::json!({"id":words_id,"hits":[],"meaning":false}).to_string()).unwrap();
        if let Some((location_id, _, _)) = ui.state.borrow().pending_location {
            wait_for_wire(&capture, |requests| requests.iter().any(|request| request["id"] == location_id));
            sender.send(serde_json::json!({"id":location_id,"hits":[],"places":[]}).to_string()).unwrap();
        }
        drain_search(ui);
        assert!(is_searching(&ui.state.borrow()), "the meaning pass is still scheduled");

        issue_meaning(ui);
        let meaning_id = ui.state.borrow().pending_meaning.expect("meaning search request");
        wait_for_wire(&capture, |requests| requests.iter().any(|request| request["id"] == meaning_id));
        sender.send(serde_json::json!({"id":meaning_id,"hits":[],"meaning":true}).to_string()).unwrap();
        drain_search(ui);
        assert!(!is_searching(&ui.state.borrow()));
        assert_eq!(ui.count.text(), localization::tr("no_results"));
        assert!(descendant::<gtk::Label>(ui.list.upcast_ref(), &|label| {
            label.text() == localization::tr("no_matches")
        }).is_some());

        drop(sender);
        drain_search(ui);
        let retry = descendant::<gtk::Button>(ui.list.upcast_ref(), &|button| {
            button.widget_name() == "retry-file-search"
        }).unwrap();
        assert!(retry.is_sensitive());
        assert_eq!(ui.count.text(), launcher_text("File search is unavailable", "البحث في الملفات غير متاح"));
        retry.emit_clicked();
        assert!(!ui.state.borrow().search_off);
        assert!(is_searching(&ui.state.borrow()));
        assert_eq!(ui.entry.text(), "zqvxqzqvxq");
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn metadata_show_more_preserves_selection_scroll_and_request_scope() {
    with_ui(|ui, root| {
        ui.window.present();
        compact_pump(30);
        *ui.file_filters.borrow_mut() = filters("/allowed/Work");
        refresh(ui);
        let capture = root.join("metadata-wire");
        let sender = attach(ui, &capture);
        issue_search(ui);
        let messages = wire(&capture, 1);
        acknowledge(&sender, messages[0]["id"].as_u64().unwrap(), &["metadata_filters_v1", "metadata_browse_v1"]);
        drain_search(ui);

        let first = wire(&capture, 3).pop().unwrap();
        assert_eq!(first["mode"], "metadata");
        assert_eq!(first["limit"], 30);
        let send_page = |id: &Value, count: usize, more: bool| {
            let hits: Vec<_> = (0..count).map(|index| serde_json::json!({
                "path":format!("/allowed/Work/file-{index:02}.txt"), "kind":"doc", "segment":"name"
            })).collect();
            sender.send(serde_json::json!({
                "id":id, "mode":"metadata", "meaning":false, "more_available":more, "hits":hits
            }).to_string()).unwrap();
        };
        send_page(&first["id"], 30, true);
        drain_search(ui);
        select_index(ui, 12, false);
        compact_pump(30);
        let adjustment = ui.scroller.vadjustment();
        adjustment.set_value(420.0);
        let scroll_before = adjustment.value();
        assert!(scroll_before > 0.0);
        let more_button = || descendant::<gtk::Button>(ui.list.upcast_ref(), &|button| {
            button.widget_name() == "load-more-files"
        });
        more_button().unwrap().emit_clicked();
        assert!(!more_button().unwrap().is_sensitive());
        assert_eq!(ui.state.borrow().rows.len(), 30);
        let more = wire(&capture, 4).pop().unwrap();
        assert_eq!(more["limit"], 60);
        for field in ["mode", "query", "meaning", "filters", "kinds", "extensions"] {
            assert_eq!(more[field], first[field], "{field}");
        }

        send_page(&more["id"], 56, false);
        drain_search(ui);
        compact_pump(30);
        assert_eq!(ui.state.borrow().rows.len(), 56);
        assert_eq!(ui.state.borrow().selected, 12);
        assert_eq!(adjustment.value(), scroll_before);
        assert!(more_button().is_none());

        ui.entry.set_text("contract");
        assert_eq!(ui.state.borrow().metadata_limit, SEARCH_LIMIT);
        assert!(!ui.state.borrow().file_more_available);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn filters_are_negotiated_asynchronously_and_shared_by_both_passes_with_stale_preview_rejection() {
    with_ui(|ui, root| {
        *ui.file_filters.borrow_mut() = filters("/allowed/A");
        ui.entry.set_text("invoice");
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        issue_search(ui);
        let initial = wire(&capture, 1);
        assert_eq!(initial[0]["op"], "capabilities");
        assert!(ui.state.borrow().filter_support_pending);
        assert!(ui.state.borrow().pending.is_none());
        *ui.file_filters.borrow_mut() = filters("/allowed/B");
        refresh(ui);
        issue_search(ui);
        acknowledge(
            &sender,
            initial[0]["id"].as_u64().unwrap(),
            &["metadata_filters_v1", "metadata_browse_v1"],
        );
        drain_search(ui);
        let messages = wire(&capture, 3);
        let words = messages
            .iter()
            .find(|value| value["op"] == "search")
            .unwrap();
        assert_eq!(
            words["filters"]["folders"],
            serde_json::json!(["/allowed/B"])
        );
        let word_id = words["id"].as_u64().unwrap();
        issue_meaning(ui);
        let messages = wire(&capture, 4);
        let meaning = messages
            .iter()
            .rev()
            .find(|value| value["op"] == "search")
            .unwrap();
        assert_eq!(meaning["meaning"], true);
        assert_eq!(words["filters"], meaning["filters"]);
        let meaning_id = meaning["id"].as_u64().unwrap();
        sender.send(serde_json::json!({"id":word_id,"hits":[{"path":"/allowed/B/invoice.txt","kind":"doc","segment":"name"}]}).to_string()).unwrap();
        drain_search(ui);
        assert_eq!(ui.state.borrow().rows.len(), 1);
        let preview = ui.preview_generation.get();
        *ui.file_filters.borrow_mut() = filters("/allowed/C");
        refresh(ui);
        assert!(ui.state.borrow().rows.is_empty());
        assert!(ui.preview_key.borrow().is_empty());
        assert!(ui.preview_generation.get() > preview);
        sender.send(serde_json::json!({"id":meaning_id,"meaning":true,"hits":[{"path":"/allowed/B/stale.txt","kind":"doc","segment":"name"}]}).to_string()).unwrap();
        drain_search(ui);
        assert!(ui.state.borrow().rows.is_empty());
        issue_search(ui);
        let messages = wire(&capture, 5);
        let latest = messages
            .iter()
            .rev()
            .find(|value| value["op"] == "search")
            .unwrap();
        assert_eq!(
            latest["filters"]["folders"],
            serde_json::json!(["/allowed/C"])
        );
        assert_eq!(
            messages
                .iter()
                .filter(|value| value["op"] == "capabilities")
                .count(),
            1
        );
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn unsupported_engines_and_unknown_saved_contexts_never_fall_back_to_unfiltered_search() {
    with_ui(|ui, root| {
        *ui.file_filters.borrow_mut() = filters("/allowed/A");
        ui.entry.set_text("invoice");
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        issue_search(ui);
        let messages = wire(&capture, 1);
        acknowledge(&sender, messages[0]["id"].as_u64().unwrap(), &[]);
        drain_search(ui);
        assert!(ui
            .state
            .borrow()
            .filter_error
            .as_ref()
            .unwrap()
            .contains("does not support"));
        assert!(ui.state.borrow().pending.is_none());
        assert_eq!(wire(&capture, 1).len(), 1);
        let context = serde_json::json!({"version":99,"filters":{"unknown":true}});
        ui.history
            .borrow_mut()
            .record_context("invoice", "all", Some(&context));
        let id = ui.history.borrow().entries[0].id.clone().unwrap();
        filter_controls::reopen(ui, "invoice", "all", Some(&id));
        assert!(ui
            .state
            .borrow()
            .filter_error
            .as_ref()
            .unwrap()
            .contains("unsupported"));
        assert!(ui.state.borrow().rows.is_empty());
        issue_search(ui);
        assert_eq!(wire(&capture, 1).len(), 1);
        // Invalid searches must not acquire a second unfiltered history entry on dismissal.
        remember_query(ui);
        assert_eq!(ui.history.borrow().entries.len(), 1);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn metadata_only_browse_is_explicit_history_replays_exactly_and_app_tabs_keep_the_draft_inactive() {
    with_ui(|ui, root| {
        *ui.file_filters.borrow_mut() = filters("/allowed/Work%_ العربية");
        refresh(ui);
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        issue_search(ui);
        let messages = wire(&capture, 1);
        acknowledge(
            &sender,
            messages[0]["id"].as_u64().unwrap(),
            &["metadata_filters_v1", "metadata_browse_v1"],
        );
        drain_search(ui);
        let messages = wire(&capture, 3);
        let request = messages.last().unwrap();
        assert_eq!(request["query"], "");
        assert_eq!(request["mode"], "metadata");
        assert_eq!(request["meaning"], false);
        issue_meaning(ui);
        assert_eq!(wire(&capture, 3).len(), 3);
        sender.send(serde_json::json!({"id":request["id"],"mode":"metadata","meaning":false,"more_available":true,"hits":[{"path":"/allowed/Work%_ العربية/a.txt","kind":"doc","segment":"name","segment_id":null}]}).to_string()).unwrap();
        drain_search(ui);
        assert!(ui.count.text().contains("More files match"));
        remember_query(ui);
        let entry = ui.history.borrow().entries[0].clone();
        assert_eq!(entry.context.as_ref().unwrap()["mode"], "metadata");
        apply_filter(ui, Filter::Apps);
        assert!(ui.state.borrow().file_query.is_none());
        assert!(!ui.document_menu.is_sensitive());
        *ui.file_filters.borrow_mut() = Default::default();
        filter_controls::reopen(ui, "", "all", entry.id.as_deref());
        assert_eq!(
            ui.file_filters
                .borrow()
                .spec
                .as_ref()
                .unwrap()
                .folders
                .as_ref()
                .unwrap(),
            &vec!["/allowed/Work%_ العربية".to_string()]
        );
        assert!(ui.state.borrow().file_query.as_ref().unwrap().metadata);
        drop(sender);
        drain_search(ui);
        assert!(ui.state.borrow().file_query.is_some());
        assert!(ui
            .state
            .borrow()
            .filter_error
            .as_ref()
            .unwrap()
            .contains("engine stopped"));
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn desktop_action_dispatch_keeps_search_and_manager_ui_and_rejects_stale_confirmation() {
    with_ui(|ui, _| {
        assert!(!execute_quick(
            ui,
            &Action::SetSearch {
                text: "a safe query".into()
            }
        ));
        assert_eq!(ui.entry.text(), "a safe query");
        assert!(!execute_quick(ui, &Action::EditSnippets));
        assert!(gtk::Window::list_toplevels()
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Window>().ok())
            .any(|window| window
                .title()
                .is_some_and(|title| title.to_lowercase().contains("snippet"))));
        assert!(!execute_quick(
            ui,
            &Action::DeleteEvent {
                id: "not-an-event".into(),
                date: "2026-11-16".into(),
                title: "Test series".into()
            }
        ));
        let dialog = gtk::Window::list_toplevels()
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Dialog>().ok())
            .find(|dialog| dialog.title().as_deref() == Some("Delete event?"))
            .unwrap();
        ui.entry.set_text("new context");
        dialog.response(gtk::ResponseType::Accept);
        dialog.response(gtk::ResponseType::Accept);
        assert!(ui.count.text().contains("Action context changed"));
        for widget in gtk::Window::list_toplevels() {
            if let Ok(window) = widget.downcast::<gtk::Window>() {
                window.close();
            }
        }
    });
}

fn pump_until(done: impl Fn() -> bool) {
    let until = std::time::Instant::now() + Duration::from_secs(4);
    while !done() && std::time::Instant::now() < until {
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(done(), "desktop callback did not finish");
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn fuzzy_names_history_completion_and_scope_are_connected_end_to_end() {
    with_ui(|ui, root| {
        let files=root.join("searched"); std::fs::create_dir(&files).unwrap();
        let folder=files.join("Finance Records"); std::fs::create_dir(&folder).unwrap();
        let file=files.join("Finance.txt"); std::fs::write(&file,"test").unwrap();
        let settings=root.join("settings.json");
        std::fs::write(&settings,serde_json::json!({"roots":[files],"onboarded":true}).to_string()).unwrap();
        test_open_stub();
        compact_present(ui);
        ui.entry.set_text("fnance");
        pump_until(||ui.state.borrow().name_rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())));
        let index=ui.state.borrow().rows.iter().position(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())).unwrap();
        activate_index(ui,index,false);
        assert_eq!(test_opened(),[folder.to_string_lossy().as_ref()]);
        assert!(ui.history.borrow().recents.iter().any(|recent|recent.id==folder.to_string_lossy() && recent.category=="folder"));
        assert!(snapx_app::quick::history::History::load_default().recents.iter().any(|recent|recent.id==folder.to_string_lossy()));

        compact_present(ui); ui.entry.set_text("fi");
        pump_until(||history_completion(ui).as_deref()==Some("Finance Records"));
        let uses=ui.history.borrow().entries.iter().find(|entry|entry.query=="fnance").unwrap().uses;
        ui.entry.set_position(-1);
        assert!(handle_category_or_completion(ui,gtk::gdk::Key::Tab,gtk::gdk::ModifierType::empty()));
        assert_eq!(ui.entry.text().as_str(),"Finance Records");
        assert_eq!(ui.history.borrow().entries.iter().find(|entry|entry.query=="fnance").unwrap().uses,uses);

        ui.entry.set_text("fnance");
        pump_until(||ui.state.borrow().rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==file.to_string_lossy())));
        let index=ui.state.borrow().rows.iter().position(|row|matches!(&row.target,Target::File(hit) if hit.path==file.to_string_lossy())).unwrap();
        activate_index(ui,index,false);
        assert_eq!(test_opened().len(),2);
        assert!(ui.history.borrow().recents.iter().any(|recent|recent.id==file.to_string_lossy() && recent.info["name_lane"]==true));

        compact_present(ui); ui.entry.set_text("fnance");
        pump_until(||ui.state.borrow().rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())));
        let stale_index=ui.state.borrow().rows.iter().position(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())).unwrap();
        std::fs::write(&settings,serde_json::json!({"roots":[files],"excluded_folders":[folder],"excluded_types":["txt"],"onboarded":true}).to_string()).unwrap();
        // The settings change lands before the UI has polled and removed this row.
        activate_index(ui,stale_index,false);
        assert_eq!(test_opened().len(),2,"a now-excluded stale row must not open");
        compact_present(ui); ui.entry.set_text("fi"); refresh(ui); compact_pump(500);
        assert!(ui.state.borrow().name_rows.is_empty());
        assert!(history_completion(ui).is_none());
        assert!(recent_rows_in_settings(&ui.history.borrow(),&ui.launcher,Filter::All,None,&read_settings()).is_empty());
        test_open_reset();
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn folders_chip_modified_tab_navigation_and_tab_completion_work_in_the_live_panel() {
    use gtk::gdk::{Key, ModifierType as M};
    with_ui(|ui, root| {
        let files=root.join("folder_scope"); std::fs::create_dir(&files).unwrap();
        let folder=files.join("Finance Records"); std::fs::create_dir(&folder).unwrap();
        let exact=files.join("Finance"); std::fs::create_dir(&exact).unwrap();
        let blocked=files.join("Finance Hidden"); std::fs::create_dir(&blocked).unwrap();
        for i in 0..20 { std::fs::write(files.join(format!("Finance{i}.txt")),"x").unwrap(); }
        let settings=root.join("settings.json");
        std::fs::write(&settings,serde_json::json!({"roots":[files],"excluded_folders":[blocked],"onboarded":true}).to_string()).unwrap();
        compact_present(ui);
        ui.entry.grab_focus(); compact_pump(50);
        let controllers=ui.window.observe_controllers();
        let keys=(0..controllers.n_items()).filter_map(|i|controllers.item(i)?.downcast::<gtk::EventControllerKey>().ok())
            .next().expect("launcher key controller");
        let press=|key:Key,mods:M|keys.emit_by_name::<bool>("key-pressed",&[&key,&0u32,&mods]);
        assert_eq!(Filter::ALL[..3],[Filter::All,Filter::Folders,Filter::Apps]);
        assert!(!handle_category_or_completion(ui,Key::Tab,M::empty()));
        assert!(press(Key::ISO_Left_Tab,M::SHIFT_MASK));
        assert_eq!(ui.state.borrow().filter,Filter::Folders);
        assert_eq!(ui.entry.placeholder_text().as_deref(),Some("Search folders…"));
        pump_until(||ui.state.borrow().rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())));
        assert!(ui.state.borrow().rows.iter().all(|row|row.kind=="folder"));
        assert!(descendant::<gtk::Label>(ui.list.upcast_ref(),&|label|label.text().as_str()=="FOLDERS · 3").is_some());
        assert!(!ui.state.borrow().rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==blocked.to_string_lossy())));
        let chip=ui.chips.borrow().iter().find(|(filter,_)|*filter==Filter::Folders).unwrap().1.clone();
        let scroller=ui.chips_row.ancestor(gtk::ScrolledWindow::static_type()).unwrap().downcast::<gtk::ScrolledWindow>().unwrap();
        let point=chip.compute_point(&scroller,&gtk::graphene::Point::new(0.0,0.0)).unwrap();
        assert!(point.x()>=-1.0 && point.x()+chip.width() as f32<=scroller.width() as f32+1.0,"active Folders chip must be visible");
        if let Ok(directory)=std::env::var("SNAPX_UI_CAPTURE_DIR") {
            compact_pump(200); // Allow the X server to present the result rows.
            std::fs::create_dir_all(&directory).unwrap();
            let path=Path::new(&directory).join("folders-chip.png");
            let status=Command::new("import").args(["-window","root"]).arg(path).status().unwrap();
            assert!(status.success());
        }
        ui.entry.set_text("fnance");
        pump_until(||ui.state.borrow().rows.iter().any(|row|matches!(&row.target,Target::File(hit) if hit.path==folder.to_string_lossy())));
        assert!(ui.state.borrow().rows.iter().all(|row|row.kind=="folder"));
        ui.entry.set_position(2);
        assert!(!press(Key::Left,M::empty()));
        assert!(!press(Key::Right,M::empty()));
        assert!(!handle_category_or_completion(ui,Key::Right,M::CONTROL_MASK));
        assert!(press(Key::Tab,M::SHIFT_MASK));
        assert_eq!(ui.entry.text().as_str(),"fnance");
        assert_eq!(ui.state.borrow().filter,Filter::Apps);
        assert!(ui.state.borrow().name_rows.is_empty());
        assert!(press(Key::Tab,M::CONTROL_MASK));
        assert_eq!(ui.state.borrow().filter,Filter::Folders);
        ui.history.borrow_mut().record_use("finance records","folders",None);
        ui.entry.set_text("fin"); ui.entry.set_position(-1);
        assert!(press(Key::Tab,M::empty()));
        assert_eq!(ui.entry.text().as_str(),"finance records");
        ui.entry.select_region(0,3);
        assert!(!handle_category_or_completion(ui,Key::Tab,M::empty()));
        assert!(!handle_category_or_completion(ui,Key::Left,M::SHIFT_MASK));
        assert!(press(Key::Tab,M::CONTROL_MASK));
        assert_eq!(ui.state.borrow().filter,Filter::All);
        ui.entry.set_text("Finance");
        pump_until(||ui.state.borrow().rows.len()>1 && matches!(&ui.state.borrow().rows[0].target,Target::File(hit) if hit.path==exact.to_string_lossy()));
        assert_eq!(ui.state.borrow().selected,0,"exact folder is selected on arrival");
        assert!(descendant::<gtk::Label>(ui.list.upcast_ref(),&|label|label.text().starts_with("FOLDERS AND FILES · ")).is_some());
        move_selection(ui,1);
        let chosen=ui.state.borrow().rows[ui.state.borrow().selected].title.clone();
        ui.state.borrow_mut().rebuild();
        assert_eq!(ui.state.borrow().rows[ui.state.borrow().selected].title,chosen,"an asynchronous refresh must preserve explicit keyboard selection");
    });
}
#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn deferred_note_provider_keeps_paginated_cursor_and_discards_completion_after_filter_change() {
    with_ui(|ui, _| {
        let directory = snapx_app::quick::notes::directory();
        for index in 0..45 {
            snapx_app::quick::notes::create(&directory, &format!("contract {index:02}")).unwrap();
        }
        ui.entry.set_text("notes contract");
        pump_until(|| !ui.state.borrow().note_pending);
        assert_eq!(ui.state.borrow().quick_rows.len(), 20);
        assert!(ui.state.borrow().note_cursor.is_some());
        load_more_notes(ui);
        pump_until(|| !ui.state.borrow().note_pending);
        assert_eq!(ui.state.borrow().quick_rows.len(), 40);
        load_more_notes(ui);
        pump_until(|| !ui.state.borrow().note_pending);
        assert_eq!(ui.state.borrow().quick_rows.len(), 45);
        assert!(ui.state.borrow().note_cursor.is_none());
        ui.entry.set_text("notes contract ");
        let old = ui.state.borrow().debounce_generation;
        start_note_page(ui, old, Some("contract".into()), None);
        *ui.file_filters.borrow_mut() = filters("/allowed");
        refresh(ui);
        let new = ui.state.borrow().debounce_generation;
        assert_ne!(old, new);
        let until = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < until {
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(ui.state.borrow().quick_rows.is_empty());
        assert!(ui.note_work.borrow().is_none());
        assert!(ui.state.borrow().file_query.is_some());
    });
}

fn descendant<T: glib::object::IsA<gtk::Widget> + glib::types::StaticType>(
    widget: &gtk::Widget,
    accept: &impl Fn(&T) -> bool,
) -> Option<T> {
    if let Ok(value) = widget.clone().downcast::<T>() {
        if accept(&value) {
            return Some(value);
        }
    }
    let mut next = widget.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        if let Some(found) = descendant(&child, accept) {
            return Some(found);
        }
    }
    None
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn face_settings_master_switch_controls_the_native_pane() {
    with_ui(|ui, _| {
        snapx::faces::set_enabled(&paths::settings_file(), false).unwrap();
        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let stack = descendant::<gtk::Stack>(window.upcast_ref(), &|stack| {
            stack.child_by_name("face-indexing").is_some()
        }).unwrap();
        assert!(stack.child_by_name("people").is_some());
        stack.set_visible_child_name("face-indexing");
        let toggle = descendant::<gtk::Switch>(window.upcast_ref(), &|switch| {
            switch.widget_name() == "face-search-enabled"
        }).unwrap();
        assert!(!toggle.is_active());
        toggle.set_active(true);
        assert!(!snapx::faces::Settings::read().enabled);
        toggle.set_active(false);
        assert!(!snapx::faces::Settings::read().enabled);
        window.close();
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn general_tab_saves_both_shortcuts_with_the_main_save() {
    with_ui(|ui, _| {
        #[cfg(not(target_os = "macos"))]
        let registrations = Rc::new(Cell::new(0));
        #[cfg(not(target_os = "macos"))]
        {
            let calls = registrations.clone();
            let register = gtk::gio::SimpleAction::new("register-shortcut", None);
            register.connect_activate(move |_, _| {
                let saved: Value = serde_json::from_slice(&std::fs::read(paths::settings_file()).unwrap()).unwrap();
                assert_eq!(saved["hotkey"], "<Shift><Control>F7");
                assert_eq!(saved["clipboard_hotkey_enabled"], false);
                calls.set(calls.get() + 1);
            });
            ui.window.application().unwrap().add_action(&register);
        }
        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let shortcut = descendant::<gtk::Entry>(window.upcast_ref(), &|entry| {
            entry.widget_name() == "search-shortcut"
        }).unwrap();
        let toggle = descendant::<gtk::Switch>(window.upcast_ref(), &|switch| {
            switch.widget_name() == "clipboard-search-shortcut"
        }).unwrap();
        assert!(toggle.is_active(), "Super+M is on until the user turns it off");
        assert!(descendant::<gtk::Label>(window.upcast_ref(), &|label| {
            label.text() == "Super+M searches the clipboard"
        }).is_some(), "the General tab names the clipboard shortcut");
        assert!(descendant::<gtk::Button>(window.upcast_ref(), &|button| {
            button.label().as_deref() == Some("Save shortcut and register")
        }).is_none());
        let save = descendant::<gtk::Button>(window.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some(localization::tr("save"))
        }).unwrap();
        let before = std::fs::read(paths::settings_file()).ok();
        shortcut.set_text("space");
        toggle.set_active(false);
        save.emit_clicked();
        assert!(window.is_visible(), "an invalid shortcut keeps Settings open");
        assert_eq!(std::fs::read(paths::settings_file()).ok(), before);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(registrations.get(), 0);

        shortcut.set_text("<Shift><Control>F7");
        save.emit_clicked();
        assert!(!window.is_visible());
        let saved: Value = serde_json::from_slice(&std::fs::read(paths::settings_file()).unwrap()).unwrap();
        assert_eq!(saved["hotkey"], "<Shift><Control>F7");
        assert_eq!(saved["clipboard_hotkey_enabled"], false);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(registrations.get(), 1);
        #[cfg(target_os = "macos")]
        assert_eq!(saved["macos_hotkey_enabled"], true);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn attached_photo_searches_both_and_tabs_filter_one_lane() {
    with_ui(|ui, root| {
        std::fs::write(root.join("settings.json"), serde_json::json!({
            "roots": ["/allowed"], "onboarded": true, "faces": {"enabled": true}
        }).to_string()).unwrap();
        assert!(snapx::faces::Settings::from_value(query_session::snapshot().value()).enabled);
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 { pixels.extend_from_slice(&[30, 120, 200, 255]); }
        let bytes = glib::Bytes::from_owned(pixels);
        let texture = gtk::gdk::MemoryTexture::new(16, 16, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, 16 * 4);
        attach_query_image(ui, texture.upcast_ref());

        let tab = |name: &str| descendant::<gtk::ToggleButton>(ui.window.upcast_ref(), &|button| {
            button.widget_name() == name
        }).unwrap();
        let both = tab("image-query-both");
        let people = tab("image-query-people");
        let similar = tab("image-query-similar");
        assert!(both.is_active(), "a new photo starts in Both");
        assert!(image_faces::visual_path(ui).is_some(), "the similar-image lane runs");
        assert!(!image_faces::show(ui), "Both keeps the ordinary image results");
        assert!(ui.image_faces.strip_visible(), "people bar sits above the results");

        people.emit_clicked();
        assert!(people.is_active());
        assert!(image_faces::visual_path(ui).is_none(), "People alone does not run similar images");
        assert!(image_faces::show(ui), "People filters to the people page");
        assert!(!ui.image_faces.strip_visible());

        similar.emit_clicked();
        assert!(similar.is_active());
        assert!(image_faces::visual_path(ui).is_some());
        assert!(!image_faces::show(ui));
        assert!(!ui.image_faces.strip_visible());

        both.emit_clicked();
        assert!(both.is_active());
        assert!(image_faces::visual_path(ui).is_some());
        assert!(!image_faces::show(ui));
        assert!(ui.image_faces.strip_visible());
        clear_query_image(ui);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn clipboard_search_fills_text_then_attaches_a_picture() {
    with_ui(|ui, _| {
        let clipboard = gtk::gdk::Display::default().expect("display").clipboard();
        clipboard.set_text("  two\nlines  ");
        apply_clipboard_query(ui);
        pump_until(|| ui.entry.text() == "two lines");

        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 { pixels.extend_from_slice(&[200, 40, 60, 255]); }
        let bytes = glib::Bytes::from_owned(pixels);
        let texture = gtk::gdk::MemoryTexture::new(16, 16, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, 16 * 4);
        clipboard.set_texture(&texture);
        apply_clipboard_query(ui);
        pump_until(|| ui.state.borrow().query_image.is_some());
        assert_eq!(ui.entry.text(), "", "a clipboard picture replaces the typed query");
        assert!(ui.image_query_bar.get_visible(), "the attached picture bar is shown");
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn explicit_picture_paste_replaces_the_typed_query_and_keeps_the_bar_compact() {
    with_ui(|ui, _| {
        let clipboard = gtk::gdk::Display::default().expect("display").clipboard();
        let (width, height) = (1920, 1080);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height { pixels.extend_from_slice(&[30, 120, 200, 255]); }
        let bytes = glib::Bytes::from_owned(pixels);
        let texture = gtk::gdk::MemoryTexture::new(
            width, height, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, width as usize * 4,
        );

        ui.entry.set_text("Cairo, Egypt");
        clipboard.set_texture(&texture);
        assert!(paste_image_clipboard(ui), "an image-only clipboard belongs to the search");
        pump_until(|| ui.state.borrow().query_image.is_some());
        assert_eq!(ui.entry.text(), "", "a pasted picture replaces the typed query");

        let (_, natural, ..) = ui.image_query_bar.measure(gtk::Orientation::Vertical, 1200);
        assert!(natural <= 64, "the attached-picture bar stays one compact row; measured {natural}px");
        clear_query_image(ui);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn face_scope_main_save_persists_and_starts_scan() {
    with_ui(|ui, root| {
        let old = root.join("old");
        let photos = root.join("photos");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&photos).unwrap();
        let photo = photos.join("portrait.png");
        ::image::RgbImage::from_pixel(120, 120, ::image::Rgb([90, 120, 150]))
            .save(&photo).unwrap();
        let initial = serde_json::json!({
            "onboarded": true,
            "index_directory": root.join("index"),
            "faces": {"enabled": true, "sources": [{"path": old}]}
        }).to_string();
        let settings = paths::settings_file();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, &initial).unwrap();
        std::fs::write(root.join("settings.json"), &initial).unwrap();

        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let page = descendant::<gtk::Stack>(window.upcast_ref(), &|stack| {
            stack.child_by_name("face-indexing").is_some()
        }).unwrap();
        page.set_visible_child_name("face-indexing");
        let path = descendant::<gtk::Entry>(window.upcast_ref(), &|entry| {
            entry.widget_name() == "face-source-path"
        }).unwrap();
        path.set_text(photos.to_str().unwrap());
        let save = descendant::<gtk::Button>(window.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some(localization::tr("save"))
        }).unwrap();
        save.emit_clicked();
        assert!(!window.is_visible());
        let saved = snapx::faces::Settings::read();
        assert_eq!(saved.sources.len(), 1);
        assert_eq!(saved.sources[0].path, photos);

        pump_until(|| {
            let status = ui.face_scanner.status();
            status.starts_with("Face scan failed:") || status.contains("files with faces")
        });
        if snapx::faces::available() {
            assert!(ui.face_scanner.status().contains("0 failed"));
            let db = rusqlite::Connection::open(root.join("index/faces.sqlite")).unwrap();
            let count: i64 = db.query_row(
                "SELECT count(*) FROM face_files WHERE path=?1",
                [photo.to_str().unwrap()], |row| row.get(0)
            ).unwrap();
            assert_eq!(count, 1);
        } else {
            assert!(ui.face_scanner.status().contains("Face inference runtime is missing"));
        }
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn people_load_faces_after_show_more_and_open_a_larger_preview() {
    with_ui(|ui, root| {
        let photo = root.join("portrait.png");
        ::image::RgbImage::from_pixel(320, 256, ::image::Rgb([255, 168, 90]))
            .save(&photo)
            .unwrap();
        let settings = paths::settings_file();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, serde_json::json!({
            "faces": {"enabled": true, "sources": [{"path": root}]}
        }).to_string()).unwrap();
        let index_dir = paths::default_index();
        snapx::faces::Index::open(&index_dir).unwrap();
        let db = rusqlite::Connection::open(index_dir.join("faces.sqlite")).unwrap();
        let path = photo.to_str().unwrap();
        db.execute("INSERT INTO face_files VALUES (?1,'image',1,'fixture',0,'fixture')", [path]).unwrap();
        let crop: Vec<u8> = [0.1f32, 0.1, 0.8, 0.8].into_iter().flat_map(f32::to_le_bytes).collect();
        for id in 1..=42i64 {
            db.execute("INSERT INTO face_people (id,prototype) VALUES (?1,x'00')", [id]).unwrap();
            db.execute("INSERT INTO face_appearances VALUES (?1,?2,NULL,?3,0.9,x'00')",
                rusqlite::params![path, id, &crop]).unwrap();
        }
        drop(db);

        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let pages = descendant::<gtk::Stack>(window.upcast_ref(), &|stack| {
            stack.child_by_name("people").is_some()
        }).unwrap();
        pages.set_visible_child_name("people");
        let page = pages.child_by_name("people").unwrap();
        let face = |id| descendant::<gtk::MenuButton>(&page, &|button| {
            button.widget_name() == format!("person-face-{id}")
        });
        let loaded = |id| face(id).is_some_and(|button| button.is_sensitive());
        pump_until(|| loaded(1));
        assert!(face(42).is_none());
        let more = descendant::<gtk::Button>(&page, &|button| {
            button.label().as_deref() == Some("Show more")
        }).unwrap();
        more.emit_clicked();
        pump_until(|| loaded(42));
        let filter = descendant::<gtk::SearchEntry>(&page, &|_| true).unwrap();
        filter.set_text("#42");
        pump_until(|| face(1).is_none() && loaded(42));
        let button = face(42).unwrap();
        let icon = button.child().unwrap().downcast::<gtk::Image>().unwrap();
        assert!(icon.paintable().unwrap().intrinsic_width() <= 42);
        button.popup();
        let popup = button.popover().unwrap();
        pump_until(|| popup.is_mapped()
            && popup.child().is_some_and(|child| child.is::<gtk::Picture>()));
        let portrait = popup.child().unwrap().downcast::<gtk::Picture>().unwrap();
        assert_eq!(portrait.paintable().unwrap().intrinsic_width(), 280);
        button.popdown();
        pump_until(|| !popup.is_mapped());
        window.close();
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn people_merge_combines_checked_groups_and_sets_the_name() {
    with_ui(|ui, root| {
        let photos = root.join("merge-photos");
        std::fs::create_dir(&photos).unwrap();
        for name in ["a.jpg", "b.jpg"] {
            ::image::RgbImage::from_pixel(320, 256, ::image::Rgb([255, 168, 90]))
                .save(photos.join(name))
                .unwrap();
        }
        let settings = paths::settings_file();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, serde_json::json!({
            "faces": {"enabled": true, "sources": [{"path": photos}]}
        }).to_string()).unwrap();
        let index_dir = paths::default_index();
        snapx::faces::Index::open(&index_dir).unwrap();
        let db = rusqlite::Connection::open(index_dir.join("faces.sqlite")).unwrap();
        let crop: Vec<u8> = [0.1f32, 0.1, 0.8, 0.8].into_iter().flat_map(f32::to_le_bytes).collect();
        let vector = |position: usize| -> Vec<u8> {
            (0..128)
                .flat_map(|index| (if index == position { 1f32 } else { 0f32 }).to_le_bytes())
                .collect()
        };
        for (id, file) in [(1, "a.jpg"), (2, "b.jpg")] {
            let path = photos.join(file);
            let path = path.to_str().unwrap();
            db.execute(
                "INSERT INTO face_people (id,prototype) VALUES (?1,?2)",
                rusqlite::params![id, vector(id as usize - 1)],
            ).unwrap();
            db.execute(
                "INSERT INTO face_files VALUES (?1,'image',1,'fixture',0,'fixture')",
                [path],
            ).unwrap();
            db.execute(
                "INSERT INTO face_appearances VALUES (?1,?2,NULL,?3,0.9,?4)",
                rusqlite::params![path, id, &crop, vector(id as usize - 1)],
            ).unwrap();
        }
        drop(db);

        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let pages = descendant::<gtk::Stack>(window.upcast_ref(), &|stack| {
            stack.child_by_name("people").is_some()
        }).unwrap();
        pages.set_visible_child_name("people");
        let page = pages.child_by_name("people").unwrap();
        let check = |id| descendant::<gtk::CheckButton>(&page, &|button| {
            button.widget_name() == format!("person-select-{id}")
        });
        pump_until(|| check(1).is_some() && check(2).is_some());
        check(1).unwrap().set_active(true);
        check(2).unwrap().set_active(true);
        let merge = descendant::<gtk::Button>(&page, &|button| {
            button.widget_name() == "people-merge"
        }).unwrap();
        assert!(merge.is_sensitive());
        let name = descendant::<gtk::Entry>(&page, &|entry| {
            entry.placeholder_text().as_deref()
                == Some("Merged name (optional; keeps an existing name)")
        }).unwrap();
        name.set_text("Ada");
        merge.emit_clicked();

        let db = rusqlite::Connection::open(index_dir.join("faces.sqlite")).unwrap();
        let merged: (i64, Option<String>, i64) = db.query_row(
            "SELECT p.id,p.name,(SELECT count(*) FROM face_appearances a WHERE a.person=p.id)
            FROM face_people p",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(merged, (1, Some("Ada".into()), 2));
        pump_until(|| check(1).is_some() && check(2).is_none());
        let notice = descendant::<gtk::Label>(&page, &|label| {
            label.widget_name() == "people-merge-status"
        }).unwrap();
        assert!(notice.text().contains("Merged 2 face groups into #1"), "{}", notice.text());
        window.close();
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn settings_tabs_render_with_omarchy_palette() {
    with_ui(|ui, root| {
        omarchy_fixture(&root.join("omarchy"));
        let home = root.join("home");
        let theme = home.join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("colors.toml"), "background = \"#121212\"\nforeground = \"#bebebe\"\n").unwrap();
        std::env::set_var("HOME", home);
        compact_present(ui);
        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        pump_until(|| window.is_mapped());
        let sidebar = descendant::<gtk::ListBox>(window.upcast_ref(), &|list| {
            list.has_css_class("snapx-settings-sidebar")
        }).unwrap();
        let pages = descendant::<gtk::Stack>(window.upcast_ref(), &|stack| {
            stack.child_by_name("general").is_some()
        }).unwrap();
        let mode = descendant::<gtk::DropDown>(window.upcast_ref(), &|dropdown| {
            dropdown.widget_name() == "theme-mode"
        }).unwrap();
        mode.set_selected(appearance::Appearance::Omarchy.index());
        compact_pump(100);
        let colors = omarchy_colors::load().expect("active Omarchy palette");
        #[allow(deprecated)]
        let surface = window.style_context().lookup_color("sx_surface").unwrap();
        for (actual, expected) in [surface.red(), surface.green(), surface.blue()].into_iter().zip(colors.background.0) {
            assert!((f64::from(actual) * 255.0 - f64::from(expected)).abs() < 1.0);
        }
        for name in ["general", "theme", "search_engine", "history", "folders", "face-indexing", "people", "notes", "remote_cloud", "code", "containers", "indexing", "database", "doctor"] {
            let row = (0..).map_while(|index| sidebar.row_at_index(index)).find(|row| row.widget_name() == name).unwrap();
            sidebar.select_row(Some(&row));
            pump_until(|| pages.visible_child_name().as_deref() == Some(name));
            compact_pump(100);
            assert!(pages.visible_child().unwrap().is_mapped(), "{name}");
            if let Ok(directory) = std::env::var("SNAPX_UI_CAPTURE_DIR") {
                std::fs::create_dir_all(&directory).unwrap();
                let paintable = gtk::WidgetPaintable::new(Some(&window));
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(&snapshot, window.width() as f64, window.height() as f64);
                let node = snapshot.to_node().expect("settings render node");
                let renderer = gtk::gsk::CairoRenderer::new();
                renderer.realize(None::<&gtk::gdk::Surface>).unwrap();
                renderer.render_texture(&node, None).save_to_png(Path::new(&directory).join(format!("settings-{name}.png"))).unwrap();
                renderer.unrealize();
            }
        }
        window.close();
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn settings_only_offer_save_and_cancel_shortcuts() {
    use gtk::gdk::{Key, ModifierType as M};

    fn collect_keycaps(widget: &gtk::Widget, result: &mut Vec<String>) {
        if let Some(label) = widget.downcast_ref::<gtk::Label>()
            .filter(|label| label.has_css_class("shortcut-key"))
        {
            result.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            collect_keycaps(&widget, result);
        }
    }

    with_ui(|ui, _| {
        compact_present(ui);
        let open_settings = || {
            show_settings(ui);
            let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
            pump_until(|| window.is_mapped());
            window
        };
        let press = |window: &gtk::Window, key: Key, modifiers: M| {
            let controllers = window.observe_controllers();
            let scoped: Vec<_> = (0..controllers.n_items())
                .filter_map(|index| controllers.item(index)?.downcast::<gtk::EventControllerKey>().ok())
                .filter(|keys| keys.name().as_deref() == Some("snapx-action-shortcuts"))
                .collect();
            assert_eq!(scoped.len(), 1);
            scoped[0].emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers])
        };

        let window = open_settings();
        let mut caps = Vec::new();
        collect_keycaps(window.titlebar().unwrap().upcast_ref(), &mut caps);
        assert!(caps.is_empty(), "the title-bar close button should be icon-only");
        collect_keycaps(window.child().unwrap().upcast_ref(), &mut caps);
        caps.sort();
        assert_eq!(caps, ["Ctrl", "Esc", "S"]);
        assert!(!press(&window, Key::k, M::ALT_MASK));
        assert!(press(&window, Key::Escape, M::empty()));
        pump_until(|| !window.is_mapped());

        let window = open_settings();
        assert!(press(&window, Key::s, M::CONTROL_MASK));
        pump_until(|| !window.is_mapped());
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn long_file_preview_title_keeps_the_launcher_width() {
    with_ui(|ui, root| {
        let long_name = format!("concert AQMA{}.mp3", "W".repeat(220));
        let short_path = root.join("voice memo.mp3");
        let long_path = root.join(&long_name);
        for path in [&short_path, &long_path] {
            std::fs::write(path, []).unwrap();
        }
        std::fs::write(
            root.join("settings.json"),
            serde_json::json!({"roots": [root], "onboarded": true}).to_string(),
        )
        .unwrap();
        compact_present(ui);

        let select_file = |query: &str, path: &Path| {
            ui.entry.set_text(query);
            let row_index = || {
                ui.state.borrow().rows.iter().position(|row| {
                    matches!(&row.target, Target::File(hit) if Path::new(&hit.path) == path && hit.kind == "audio")
                })
            };
            pump_until(|| row_index().is_some());
            select_index(ui, row_index().unwrap(), true);
            compact_pump(150);
        };
        select_file("voice memo", &short_path);
        let width = ui.window.width();
        select_file("concert", &long_path);
        let title = descendant::<gtk::Label>(ui.preview.upcast_ref(), &|label| {
            label.has_css_class("preview-title")
        })
        .expect("file preview title");
        assert!(title.text().contains(&long_name));
        assert_eq!(
            ui.window.width(),
            width,
            "selecting the long name resized the launcher"
        );
        assert!(title.layout().line_count() <= 2);
        assert!(
            title.layout().is_ellipsized(),
            "the long name should be truncated in the preview"
        );
        assert_eq!(title.tooltip_text().as_deref(), Some(long_name.as_str()));
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn image_preview_wheel_zooms_around_the_pointer_and_fits_back() {
    isolated();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("wide.png");
    ::image::RgbImage::from_pixel(400, 200, ::image::Rgb([32, 96, 160]))
        .save(&path)
        .unwrap();

    let picture = gtk::Picture::for_filename(&path);
    let scroller = image_zoom::view(picture.clone());
    let window = gtk::Window::new();
    window.set_default_size(360, 260);
    window.set_child(Some(&scroller));
    window.present();
    pump_until(|| scroller.width() > 100 && picture.width() > 100);

    let controllers = picture.observe_controllers();
    let motion = (0..controllers.n_items())
        .filter_map(|index| controllers.item(index)?.downcast::<gtk::EventControllerMotion>().ok())
        .next()
        .expect("preview motion controller");
    let wheel = (0..controllers.n_items())
        .filter_map(|index| controllers.item(index)?.downcast::<gtk::EventControllerScroll>().ok())
        .next()
        .expect("preview wheel controller");
    motion.emit_by_name::<()>("motion", &[&250.0_f64, &100.0_f64]);
    assert!(
        wheel.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]),
        "wheel up is consumed by the picture"
    );
    pump_until(|| picture.height_request() > scroller.height());
    let horizontal = scroller.hadjustment();
    assert!(horizontal.value() > 0.0, "zoom is anchored at the pointer, not the centre");
    assert!(horizontal.upper() > horizontal.page_size(), "the zoomed image scrolls");

    assert!(wheel.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]));
    pump_until(|| picture.height_request() == 0 && horizontal.value() == 0.0);
    assert!(
        horizontal.upper() <= horizontal.page_size() + 1.0,
        "a fitted picture has no scroll range"
    );
    window.close();
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn search_toolbar_buttons_keep_their_shortcuts_without_keycaps() {
    use gtk::gdk::{Key, ModifierType};
    with_ui(|ui, _| {
        compact_present(ui);
        let has_keycap = |widget: &gtk::Widget| {
            descendant::<gtk::Label>(widget, &|label| label.has_css_class("shortcut-key")).is_some()
        };
        assert!(!has_keycap(&ui.document_menu.child().unwrap()));
        for (title, shortcut) in [
            (localization::tr("settings"), shortcuts::SETTINGS),
            (localization::tr("help"), shortcuts::HELP),
        ] {
            let tooltip = format!("{title} ({})", shortcut.text());
            let button = descendant::<gtk::Button>(ui.window.upcast_ref(), &|button| {
                button.has_css_class("search-settings-btn")
                    && button.tooltip_text().as_deref() == Some(tooltip.as_str())
            })
            .expect(title);
            assert!(!has_keycap(button.upcast_ref()));
        }
        let controllers = ui.window.observe_controllers();
        let keys = (0..controllers.n_items())
            .filter_map(|index| controllers.item(index)?.downcast::<gtk::EventControllerKey>().ok())
            .find(|keys| keys.name().as_deref() == Some("snapx-launcher-shortcuts"))
            .unwrap();
        assert!(keys.emit_by_name::<bool>("key-pressed", &[&Key::f, &0u32, &ModifierType::ALT_MASK]));
        let filter_popover = ui.document_menu.popover().unwrap();
        pump_until(|| filter_popover.is_mapped());
        compact_close(&filter_popover);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn shortcut_keycaps_match_the_active_actions_and_preserve_text_editing() {
    use gtk::gdk::{Key, ModifierType as M};
    fn press(widget: &impl IsA<gtk::Widget>, key: Key, modifiers: M) -> bool {
        let controllers = widget.observe_controllers();
        (0..controllers.n_items())
            .filter_map(|index| controllers.item(index)?.downcast::<gtk::EventControllerKey>().ok())
            .filter(|keys| keys.name().is_some_and(|name| name.starts_with("snapx-")))
            .any(|keys| keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers]))
    }
    fn cap(widget: &gtk::Widget, text: &str) -> gtk::Label {
        descendant::<gtk::Label>(widget, &|label| {
            label.has_css_class("shortcut-key") && label.text() == text
        }).expect(text)
    }
    with_ui(|ui, root| {
        install_css();
        compact_present(ui);
        let path = root.join("Budget notes.txt");
        std::fs::write(&path, "fixture").unwrap();
        ui.entry.set_text(&path.to_string_lossy());
        pump_until(|| {
            let state = ui.state.borrow();
            state.rows.get(state.selected).is_some_and(|row| {
                matches!(&row.target, Target::File(hit) if Path::new(&hit.path) == path)
            })
        });
        ui.entry.grab_focus();
        let menu = ui.file_menu.borrow().clone().unwrap();
        pump_until(|| menu.is_mapped());
        let ctrl = M::CONTROL_MASK;
        assert_eq!(cap(menu.upcast_ref(), "K").direction(), gtk::TextDirection::Ltr);
        assert!(!press(&ui.window, Key::n, M::empty()));

        let clipboard = ui.window.clipboard();
        let read = || glib::MainContext::default().block_on(clipboard.read_text_future()).unwrap().unwrap();
        let controls = ui.preview_actions.upcast_ref();
        assert_eq!(cap(compact_button(controls, "Copy").upcast_ref(), "Alt").text(), "Alt");
        clipboard.set_text("sentinel");
        ui.entry.select_region(0, 3);
        assert!(!press(&ui.window, Key::c, ctrl), "GTK still handles copying query selections");
        assert_eq!(read(), "sentinel");
        ui.entry.set_position(-1);
        assert!(press(&ui.window, Key::c, ctrl));
        assert_eq!(read(), path.to_str().unwrap());
        assert!(!clipboard.formats().contain_mime_type("text/uri-list"));
        assert!(press(&ui.window, Key::c, M::ALT_MASK));
        assert!(clipboard.formats().contain_mime_type("text/uri-list"));
        assert!(descendant::<gtk::Label>(controls, &|label| label.has_css_class("shortcut-key") && label.text() == "Alt").is_some());

        assert!(press(&ui.window, Key::k, ctrl));
        let popover = menu.popover().unwrap();
        pump_until(|| popover.is_mapped());
        let copy_name = compact_button(popover.upcast_ref(), localization::tr("copy_name"));
        let badge = cap(copy_name.upcast_ref(), "N");
        pump_until(|| badge.width() > 0);
        assert!(badge.compute_bounds(&copy_name).unwrap().x() > 0.0);
        assert!(press(&popover, Key::n, M::empty()));
        assert_eq!(read(), "Budget notes.txt");
        compact_wait_closed(&popover);
        assert!(!press(&popover, Key::n, M::empty()));

        let play = ui.preview_shortcuts.button(shortcuts::PLAY, "Play preview");
        let played = Rc::new(Cell::new(false));
        let played_on_click = played.clone();
        play.connect_clicked(move |_| played_on_click.set(true));
        ui.preview_actions.append(&play);
        pump_until(|| play.is_mapped());
        ui.list.set_focusable(true);
        assert!(ui.list.grab_focus());
        assert!(press(&ui.window, Key::p, M::ALT_MASK));
        assert!(played.replace(false));

        assert!(press(&ui.window, Key::k, ctrl));
        pump_until(|| popover.is_mapped());
        assert!(press(&popover, Key::p, M::ALT_MASK));
        assert!(played.get());
        compact_wait_closed(&popover);

        ui.state.borrow_mut().rows = vec![RowData {
            group: Group::Quick, other_match: false, kind: "clipboard".into(),
            icon: "edit-paste-symbolic".into(), title: "Example".into(), subtitle: String::new(),
            badge: String::new(), target: Target::Quick(Action::CopyClipboard {
                id: 1, text: "Example".into(), pinned: false,
            }),
        }];
        render(ui);
        assert!(!press(&ui.window, Key::k, ctrl), "file Actions belongs to file results");
        let delete = compact_button(controls, "Delete…");
        assert_eq!(cap(delete.upcast_ref(), "Delete").text(), "Delete");
        pump_until(|| delete.is_mapped());
        assert!(press(&ui.window, Key::Delete, ctrl));
        let confirmation = gtk::Window::list_toplevels().into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Dialog>().ok())
            .find(|dialog| dialog.title().as_deref() == Some("Delete clipboard entry?")).unwrap();
        assert_eq!(cap(compact_button(confirmation.upcast_ref(), "Cancel").upcast_ref(), "Esc").text(), "Esc");
        confirmation.response(gtk::ResponseType::Cancel);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn file_filter_editor_keeps_validation_errors_visible_and_clear_applies_immediately() {
    with_ui(|ui, _| {
        ui.window.present();
        ui.document_menu.popup();
        let editor = ui.document_menu.popover().unwrap();
        let minimum = descendant::<gtk::Entry>(editor.upcast_ref(), &|entry| {
            entry.placeholder_text().as_deref() == Some("10MiB")
        })
        .unwrap();
        let apply = descendant::<gtk::Button>(editor.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some("Apply filters")
        })
        .unwrap();
        minimum.set_text("not bytes");
        apply.emit_clicked();
        assert!(editor.is_visible());
        assert!(ui.file_filters.borrow().error.is_some());
        assert!(ui.state.borrow().filter_error.is_some());
        assert!(ui.state.borrow().rows.is_empty());
        minimum.set_text("10MiB");
        apply.emit_clicked();
        assert_eq!(
            ui.state
                .borrow()
                .file_query
                .as_ref()
                .unwrap()
                .spec
                .as_ref()
                .unwrap()
                .size
                .as_ref()
                .unwrap()
                .min_bytes,
            Some(10 * 1024 * 1024)
        );
        ui.document_menu.popup();
        let editor = ui.document_menu.popover().unwrap();
        descendant::<gtk::Button>(editor.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some("Clear filters")
        })
        .unwrap()
        .emit_clicked();
        assert!(ui.file_filters.borrow().spec.is_none());
        assert!(ui.state.borrow().file_query.is_none());
        assert!(ui.state.borrow().filter_error.is_none());
    });
}

fn indexed_features() -> &'static [&'static str] {
    &[
        "metadata_filters_v1",
        "metadata_browse_v1",
        "indexed_extension_facets_v1",
    ]
}
fn visible_extensions(ui: &Rc<Ui>) -> Vec<String> {
    ui.document_checks
        .borrow()
        .iter()
        .filter(|(_, check)| check.property::<bool>("visible"))
        .map(|(extension, _)| extension.clone())
        .collect()
}
#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn unified_icon_scans_indexed_extensions_for_every_file_category_and_rejects_stale_scans() {
    with_ui(|ui, root| {
        ui.window.present();
        let recent = root.join("recent-only.docx");
        std::fs::write(&recent, b"recent").unwrap();
        ui.history
            .borrow_mut()
            .record_recent("doc", recent.to_str().unwrap(), Value::Null);
        refresh(ui);
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        extension_controls::request(ui, true);
        let first = wire(&capture, 1);
        assert_eq!(first[0]["op"], "capabilities");
        assert!(visible_extensions(ui).is_empty());
        acknowledge(
            &sender,
            first[0]["id"].as_u64().unwrap(),
            indexed_features(),
        );
        drain_search(ui);
        let mut messages = wire(&capture, 3);
        let request = messages.last().unwrap();
        assert_eq!(request["op"], "extensions");
        assert!(request.get("extensions").is_none());
        sender.send(serde_json::json!({"id":request["id"],"available_extensions":["pdf","unusual-format"]}).to_string()).unwrap();
        drain_search(ui);
        assert_eq!(visible_extensions(ui), ["pdf", "unusual-format"]);
        assert!(!visible_extensions(ui).contains(&"docx".into()));
        ui.state
            .borrow_mut()
            .document_extensions
            .insert("pdf".into());
        for (filter, extension) in [
            (Filter::All, "allx"),
            (Filter::Images, "screenshotx"),
            (Filter::Docs, "epub"),
            (Filter::Audio, "ogg"),
            (Filter::Video, "mkv"),
            (Filter::Notes, "md"),
            (Filter::Code, "rs"),
        ] {
            apply_filter(ui, filter);
            assert!(ui.document_menu.is_visible() && ui.document_menu.is_sensitive());
            let count = messages.len();
            extension_controls::request(ui, true);
            messages = wire(&capture, count + 1);
            let request = messages.last().unwrap();
            assert_eq!(request["op"], "extensions");
            if let Some(kinds) = filter.kinds() {
                assert_eq!(request["kinds"], serde_json::json!(kinds));
            } else {
                assert!(request.get("kinds").is_none());
            }
            assert!(
                request.get("extensions").is_none(),
                "facets must ignore selectedextension constraint"
            );
            sender
                .send(
                    serde_json::json!({"id":request["id"],"available_extensions":[extension]})
                        .to_string(),
                )
                .unwrap();
            drain_search(ui);
            assert_eq!(visible_extensions(ui), [extension]);
        }
        extension_controls::request(ui, true);
        messages = wire(&capture, messages.len() + 1);
        let old = messages.last().unwrap()["id"].clone();
        apply_filter(ui, Filter::Audio);
        extension_controls::request(ui, true);
        messages = wire(&capture, messages.len() + 1);
        let current = messages.last().unwrap()["id"].clone();
        sender
            .send(serde_json::json!({"id":old,"available_extensions":["stale-type"]}).to_string())
            .unwrap();
        sender
            .send(serde_json::json!({"id":current,"available_extensions":["opus"]}).to_string())
            .unwrap();
        drain_search(ui);
        assert_eq!(visible_extensions(ui), ["opus"]);
        assert!(!ui
            .document_checks
            .borrow()
            .iter()
            .any(|(extension, _)| extension == "stale-type"));
        for filter in [Filter::Apps, Filter::Clipboard, Filter::History] {
            apply_filter(ui, filter);
            assert!(ui.document_menu.is_visible());
            assert!(!ui.document_menu.is_sensitive());
            assert!(ui.state.borrow().file_query.is_none());
        }
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn extensions_and_metadata_share_both_passes_and_reopen_exact_history_context() {
    with_ui(|ui, root| {
        *ui.file_filters.borrow_mut() = filters("/allowed");
        ui.state
            .borrow_mut()
            .document_extensions
            .extend(["png".into(), "webp".into()]);
        ui.entry.set_text("a picture");
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        issue_search(ui);
        let messages = wire(&capture, 1);
        acknowledge(
            &sender,
            messages[0]["id"].as_u64().unwrap(),
            indexed_features(),
        );
        drain_search(ui);
        let words = wire(&capture, 3);
        issue_meaning(ui);
        let meaning = wire(&capture, 4);
        let old_meaning_id = meaning.last().unwrap()["id"].clone();
        assert_eq!(
            words.last().unwrap()["filters"],
            meaning.last().unwrap()["filters"]
        );
        assert_eq!(
            words.last().unwrap()["extensions"],
            meaning.last().unwrap()["extensions"]
        );
        let extensions: std::collections::HashSet<_> = meaning.last().unwrap()["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(extensions, std::collections::HashSet::from(["png", "webp"]));
        remember_query(ui);
        let entry = ui.history.borrow().entries[0].clone();
        assert_eq!(entry.context.as_ref().unwrap()["version"], 2);
        ui.state.borrow_mut().document_extensions.clear();
        *ui.file_filters.borrow_mut() = Default::default();
        filter_controls::reopen(ui, "a picture", "all", entry.id.as_deref());
        assert_eq!(
            ui.state.borrow().document_extensions,
            std::collections::HashSet::from(["png".into(), "webp".into()])
        );
        assert!(ui
            .state
            .borrow()
            .file_query
            .as_ref()
            .unwrap()
            .spec
            .is_some());
        assert!(ui.state.borrow().quick_rows.is_empty());
        // A newer image-category selection invalidates both oldpass identities and the preview.
        ui.state.borrow_mut().document_extensions =
            std::collections::HashSet::from(["avif".into()]);
        refresh(ui);
        assert!(ui.state.borrow().pending_meaning.is_none());
        assert!(ui.preview_key.borrow().is_empty());
        sender.send(serde_json::json!({"id":old_meaning_id,"hits":[{"path":"/allowed/stale.png","kind":"image"}]}).to_string()).unwrap();
        drain_search(ui);
        assert!(ui.state.borrow().rows.is_empty());
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn inactive_metadata_draft_preserves_app_recents_and_section_order() {
    let app = |id: &str, name: &str| snapx_app::quick::apps::AppEntry {
        id: id.into(),
        name: name.into(),
        generic: String::new(),
        comment: String::new(),
        keywords: Vec::new(),
        exec: id.into(),
        icon: String::new(),
        path: String::new(),
        settings_topics: Vec::new(),
        terminal: false,
    };
    with_apps(
        vec![app("alpha", "Alpha"), app("zulu", "Zulu")],
        |ui, root| {
            snapx_app::quick::apps::record_launch_at(&root.join("usage.json"), "zulu").unwrap();
            apply_filter(ui, Filter::Apps);
            let before: Vec<_> = ui
                .state
                .borrow()
                .rows
                .iter()
                .map(|row| (row.group, row.title.clone()))
                .collect();
            assert_eq!(
                before,
                [
                    (Group::Recent, "Zulu".into()),
                    (Group::Apps, "Alpha".into())
                ]
            );
            apply_filter(ui, Filter::All);
            *ui.file_filters.borrow_mut() = filters("/allowed");
            refresh(ui);
            apply_filter(ui, Filter::Apps);
            let after: Vec<_> = ui
                .state
                .borrow()
                .rows
                .iter()
                .map(|row| (row.group, row.title.clone()))
                .collect();
            assert_eq!(after, before);
            assert!(ui.state.borrow().file_query.is_none());
            assert!(ui.file_filters.borrow().spec.is_some());
        },
    );
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn facets_only_engines_cannot_receive_metadata_filtered_extension_scans() {
    with_ui(|ui, root| {
        *ui.file_filters.borrow_mut() = filters("/allowed/Private");
        refresh(ui);
        let capture = root.join("wire");
        let sender = attach(ui, &capture);
        extension_controls::request(ui, true);
        let request = wire(&capture, 1);
        assert_eq!(request[0]["op"], "capabilities");
        acknowledge(
            &sender,
            request[0]["id"].as_u64().unwrap(),
            &["indexed_extension_facets_v1"],
        );
        drain_search(ui);
        assert_eq!(
            wire(&capture, 1).len(),
            1,
            "neither configuration nor extensions may be sent before all required support is confirmed"
        );
        assert!(ui
            .document_empty_extensions
            .text()
            .contains("does not support file metadata filters"));
        assert!(ui.document_empty_extensions.property::<bool>("visible"));
        assert!(visible_extensions(ui).is_empty());
        assert!(ui.file_filters.borrow().spec.is_some());
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn unapplied_metadata_drafts_survive_closing_and_tabs_without_changing_active_filters() {
    with_ui(|ui, _| {
        ui.window.present();
        ui.document_menu.popup();
        let editor = ui.document_menu.popover().unwrap();
        compact_expander(&editor, "Folders").set_expanded(true);
        let minimum = descendant::<gtk::Entry>(editor.upcast_ref(), &|entry| {
            entry.placeholder_text().as_deref() == Some("10MiB")
        })
        .unwrap();
        let folders = descendant::<gtk::TextView>(editor.upcast_ref(), &|_| true).unwrap();
        let apply = descendant::<gtk::Button>(editor.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some("Apply filters")
        })
        .unwrap();
        minimum.set_text("1MiB");
        apply.emit_clicked();
        let active = ui.file_filters.borrow().spec.clone();
        assert!(active.is_some());
        ui.document_menu.popup();
        minimum.set_text("not yet valid");
        folders.buffer().set_text("/unapplied/مسودة");
        assert_eq!(ui.file_filter_draft.borrow().min, "not yet valid");
        assert_eq!(ui.file_filters.borrow().spec, active);
        editor.popdown();
        apply_filter(ui, Filter::Apps);
        apply_filter(ui, Filter::Docs);
        ui.document_menu.popup();
        assert_eq!(minimum.text(), "not yet valid");
        let buffer = folders.buffer();
        assert_eq!(
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
            "/unapplied/مسودة"
        );
        assert_eq!(ui.file_filters.borrow().spec, active);
        assert!(ui.file_filters.borrow().error.is_none());
        descendant::<gtk::Button>(editor.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some("Clear filters")
        })
        .unwrap()
        .emit_clicked();
        assert!(ui.file_filters.borrow().spec.is_none());
        assert!(ui.file_filter_draft.borrow().min.is_empty());
        assert!(ui.file_filter_draft.borrow().folders.is_empty());
        ui.document_menu.popup();
        assert!(minimum.text().is_empty());
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .is_empty());
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn setup_wizard_preserves_scope_and_completes_all_steps() {
    with_ui(|ui, root| {
        fn named<T: glib::object::IsA<gtk::Widget> + glib::types::StaticType>(window: &gtk::Window, name: &str) -> T {
            setup_wizard::diagnostics::descendant_by_name(window.upcast_ref(), name)
                .unwrap_or_else(|| panic!("missing {name}"))
        }
        fn next(window: &gtk::Window) { named::<gtk::Button>(window, "setup-next").emit_clicked(); compact_pump(40); }
        fn visible_stack(window: &gtk::Window) -> gtk::Stack { descendant::<gtk::Stack>(window.upcast_ref(), &|stack| stack.child_by_name("welcome").is_some()).unwrap() }

        let settings_file = root.join("settings.json");
        std::fs::write(&settings_file, r#"{"roots":["/allowed"],"onboarded":true,"future":{"keep":true},"excluded_types":["tmp"],"launcher_glass_strength":27,"launcher_transparency":7}"#).unwrap();
        let saved_count = Rc::new(Cell::new(0));
        let finished = Rc::new(Cell::new(false));
        let shortcut_clicked = Rc::new(Cell::new(false));
        let saved_callback = saved_count.clone();
        let finish_callback = finished.clone();
        let shortcut_callback = shortcut_clicked.clone();
        let preview_ui = ui.clone();
        let wizard = onboarding::show(settings_file.clone(),
            move |_decision| saved_callback.set(saved_callback.get() + 1),
            move |start| finish_callback.set(start), move |accelerator| {
                assert_eq!(accelerator, "<Shift><Control>F7");
                shortcut_callback.set(true);
                Ok("Registered for test".into())
            }, move || apply_appearance(&preview_ui));
        pump_until(|| wizard.is_mapped() && wizard.width() > 0 && wizard.height() > 0);
        assert!(wizard.transient_for().is_none(), "setup must not depend on the launcher panel staying visible");
        assert!(!wizard.is_modal(), "a hidden parent must not own the setup wizard's input grab");
        assert!(descendant::<gtk::Label>(wizard.upcast_ref(), &|label| label.has_css_class("shortcut-key")).is_none(),
            "the setup wizard does not render keyboard shortcut keycaps");
        assert!(!setup_wizard::needed(&serde_json::json!({"setup":{"status":"complete"}})));
        assert_eq!(named::<gtk::CheckButton>(&wizard, "setup-local-embedding").is_active(), cfg!(feature = "native"));
        assert!(!named::<gtk::CheckButton>(&wizard, "setup-code-enabled").is_active());
        assert!(!named::<gtk::Switch>(&wizard, "setup-decision-enabled").is_active());
        let stack = visible_stack(&wizard);
        let back = named::<gtk::Button>(&wizard, "setup-back");
        assert_eq!(stack.visible_child_name().as_deref(), Some("welcome"));
        assert!(!back.is_visible() || !back.is_sensitive());
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("appearance"));
        let before = std::fs::read(&settings_file).unwrap();
        setup_wizard::diagnostics::exercise_appearance(&wizard);
        assert_eq!(std::fs::read(&settings_file).unwrap(), before);
        assert_eq!(wizard.style_context().lookup_color("sx_button"), ui.entry.style_context().lookup_color("sx_button"));
        assert!(back.is_sensitive(), "Back is available after leaving the first page");
        back.emit_clicked();
        compact_pump(40);
        assert_eq!(stack.visible_child_name().as_deref(), Some("welcome"), "Back returns to the previous page");
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("appearance"), "Continue moves forward again after Back");
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("files"));

        let roots = named::<gtk::TextView>(&wizard, "setup-roots");
        let input = root.join("input");
        std::fs::create_dir(&input).unwrap();
        roots.buffer().set_text(&format!("{}\n{}", input.display(), root.display()));
        named::<gtk::Button>(&wizard, "setup-remove-folder").emit_clicked();
        let buffer = roots.buffer();
        assert_eq!(buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).as_str(), root.to_str().unwrap(),
            "removing a displayed folder updates the configured scope");
        let advanced = named::<gtk::Expander>(&wizard, "setup-folder-advanced");
        let extensions = named::<gtk::TextView>(&wizard, "setup-excluded-types");
        extensions.buffer().set_text("bad/extension");
        advanced.set_expanded(false);
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("files"));
        assert!(advanced.is_expanded(), "a hidden invalid extension opens its settings");
        assert!(named::<gtk::Label>(&wizard, "setup-excluded-types-error").is_visible());
        let documents = named::<gtk::CheckButton>(&wizard, "setup-documents");
        extensions.buffer().set_text("tmp\npdf");
        assert!(documents.is_inconsistent(), "one excluded document extension partially selects the file group");
        documents.set_active(true);
        documents.set_active(false);
        next(&wizard);
        let local_section = named::<gtk::Box>(&wizard, "setup-local-embedding-section");
        let server_section = named::<gtk::Box>(&wizard, "setup-embedding-server-section");
        if cfg!(feature = "native") {
            assert!(local_section.is_visible() && !server_section.is_visible(),
                "local embedding shows only local options");
        }
        named::<gtk::CheckButton>(&wizard, "setup-embedding-server").set_active(true);
        assert!(!local_section.is_visible() && server_section.is_visible(),
            "an embedding server hides the local model options");
        named::<gtk::Entry>(&wizard, "setup-embedding-endpoint").set_text("http://127.0.0.1:17999/v1/embeddings");
        let backend_status = named::<gtk::Label>(&wizard, "setup-indexing-backend-status");
        pump_until(|| backend_status.text().contains("Detected") || backend_status.text().contains("Local embedding is not available"));
        let available = named::<gtk::DropDown>(&wizard, "setup-indexing-backend");
        if backend_status.text().contains("Detected") {
            assert!(available.model().unwrap().n_items() > 1, "Auto must have at least one available backend");
        } else {
            assert!(!available.is_sensitive(), "unavailable local acceleration cannot be selected");
        }
        assert_eq!(stack.visible_child_name().as_deref(), Some("engine"));
        let tabs = named::<gtk::Stack>(&wizard, "setup-model-tabs");
        assert_eq!(tabs.visible_child_name().as_deref(), Some("embedding"));
        tabs.set_visible_child_name("decision");

        let decision_details = named::<gtk::Box>(&wizard, "setup-decision-details");
        let managed_section = named::<gtk::Box>(&wizard, "setup-decision-managed");
        let api_section = named::<gtk::Box>(&wizard, "setup-decision-api");
        assert!(!decision_details.is_visible(), "decision options stay hidden while assistance is off");
        named::<gtk::Switch>(&wizard, "setup-decision-enabled").set_active(true);
        assert!(decision_details.is_visible() && managed_section.is_visible() && !api_section.is_visible(),
            "managed decisions show only managed options");
        named::<gtk::CheckButton>(&wizard, "setup-decision-server").set_active(true);
        assert!(decision_details.is_visible() && !managed_section.is_visible() && api_section.is_visible(),
            "an API server hides the managed model options");
        named::<gtk::Entry>(&wizard, "setup-decision-url").set_text("https://example.invalid/v1");
        named::<gtk::Entry>(&wizard, "setup-decision-api-model").set_text("custom/decision-model");
        named::<gtk::PasswordEntry>(&wizard, "setup-decision-key").set_text("test-key-placeholder");
        named::<gtk::CheckButton>(&wizard, "setup-decision-local").set_active(true);
        assert!(named::<gtk::CheckButton>(&wizard, "setup-embedding-server").is_active(),
            "running the decision model locally leaves the file search server selected");
        let model = named::<gtk::DropDown>(&wizard, "setup-decision-model");
        let details = named::<gtk::Label>(&wizard, "setup-decision-model-details");
        assert!(model.selected() == 0 && details.text().contains("d3-lite-q8"), "D3 Lite is the default model: {}", details.text());
        for (index, expected) in [(1, "d1-omni-600m-q8"), (2, "d1-omni-2b-q8"), (0, "d3-lite-q8")] {
            model.set_selected(index);
            assert!(details.text().contains(expected), "selected model {expected}: {}", details.text());
        }
        assert_eq!(model.model().unwrap().n_items(), 3, "setup offers the bundled decision model catalog");

        model.set_selected(1);
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("optional"));
        let ocr_model = named::<gtk::DropDown>(&wizard, "setup-ocr-model");
        assert_eq!(ocr_model.selected(), 0);
        let options = ocr_model.model().unwrap().downcast::<gtk::StringList>().unwrap();
        assert_eq!(options.string(0).as_deref(), Some("Automatic"));
        assert!(named::<gtk::Switch>(&wizard, "setup-ocr-enabled").is_active());
        assert!(!named::<gtk::Switch>(&wizard, "setup-face-enabled").is_active());
        named::<gtk::Switch>(&wizard, "setup-ocr-enabled").set_active(false);

        named::<gtk::ToggleButton>(&wizard, "setup-shortcut-options").set_active(true);
        let shortcut = named::<gtk::Button>(&wizard, "setup-shortcut");
        let accelerator = named::<gtk::Entry>(&wizard, "setup-search-shortcut");
        accelerator.set_text("space");
        shortcut.emit_clicked();
        assert!(!shortcut_clicked.get());
        accelerator.set_text("<Shift><Control>F7");
        shortcut.emit_clicked();
        assert!(shortcut_clicked.get());
        assert!(named::<gtk::Label>(&wizard, "setup-status").text().contains("Registered for test"));
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("review"));
        let summary = named::<gtk::Label>(&wizard, "setup-review-summary").text();
        assert!(summary.contains("d1-omni-600m-q8") && !summary.contains("license"));
        assert!(descendant::<gtk::Widget>(wizard.upcast_ref(), &|widget| {
            widget.widget_name().starts_with("setup-license-")
        }).is_none());
        let download = named::<gtk::Button>(&wizard, "setup-next");
        assert!(matches!(download.label().as_deref(), Some("Download and install" | "Check setup")));
        assert!(download.is_sensitive());
        named::<gtk::Button>(&wizard, "setup-review-edit-models").emit_clicked();
        compact_pump(40);
        assert_eq!(stack.visible_child_name().as_deref(), Some("engine"));
        tabs.set_visible_child_name("decision");
        model.set_selected(0);
        named::<gtk::Switch>(&wizard, "setup-decision-enabled").set_active(false);
        assert!(!decision_details.is_visible(), "decision options hide again when assistance is off");
        next(&wizard);
        assert_eq!(stack.visible_child_name().as_deref(), Some("review"),
            "Continue after editing a reviewed choice returns directly to Review");
        assert!(named::<gtk::Label>(&wizard, "setup-review-summary").text().contains("17999"));
        assert_eq!(download.label().as_deref(), Some("Check setup"), "server-only setup needs no downloads");
        download.emit_clicked();
        assert_eq!(stack.visible_child_name().as_deref(), Some("review"), "setup stays on Downloads until the next status update");
        let stack = visible_stack(&wizard);
        pump_until(|| stack.visible_child_name().as_deref() == Some("ready"));
        assert!(!shortcut.is_mapped(), "shortcut registration belongs in Extras");
        let index = named::<gtk::CheckButton>(&wizard, "setup-start-indexing");
        assert!(index.is_sensitive());
        assert!(!index.is_active());
        index.set_active(true);
        next(&wizard);
        pump_until(|| saved_count.get() == 1 && finished.get());
        let saved: Value = serde_json::from_slice(&std::fs::read(&settings_file).unwrap()).unwrap();
        assert_eq!(saved["setup"]["status"], "complete");
        setup_wizard::diagnostics::assert_saved_appearance(&saved);
        assert_eq!(saved["launcher_transparency"],7);
        assert_eq!(saved["launcher_glass_strength"],27);
        assert_eq!(saved["embedding_source"], "server");
        assert_eq!(saved["embedding_model"], "embeddinggemma-2");
        assert_eq!(saved["code_roots"], serde_json::json!([]));
        assert_eq!(saved["future"], serde_json::json!({"keep":true}));
        assert_eq!(saved["decision"]["enabled"], false);
        assert_eq!(saved["decision"]["api"]["model"], "d3-lite-q8");
        assert!(saved["decision"]["api"]["credential_ref"].is_null());
        assert!(!saved.to_string().contains("test-key-placeholder"));
        assert!(saved["excluded_types"].as_array().unwrap().iter().any(|ext| ext == "pdf"));
        assert!(saved["excluded_types"].as_array().unwrap().iter().any(|ext| ext == "tmp"));

        // Reopen the exact fixture edited above. The native acceptance driver
        // covers the General settings entry point against its isolated SNAPX_ROOT.
        let preview_ui = ui.clone();
        let reopened = onboarding::show(settings_file.clone(), |_| {}, |_| {}, |_| Ok(String::new()),
            move || apply_appearance(&preview_ui));
        pump_until(|| reopened.is_mapped());
        assert!(!setup_wizard::needed(&saved));
        let saved_palette = ui.entry.style_context().lookup_color("sx_surface").unwrap();
        next(&reopened);
        let mode = named::<gtk::DropDown>(&reopened, "setup-theme-mode");
        assert_eq!(mode.selected(), appearance::Appearance::Light.index());
        mode.set_selected(appearance::Appearance::Dark.index());
        compact_pump(40);
        assert_ne!(ui.entry.style_context().lookup_color("sx_surface").unwrap(), saved_palette);
        named::<gtk::Button>(&reopened, "setup-back").emit_clicked();
        named::<gtk::Button>(&reopened, "setup-later").emit_clicked();
        pump_until(|| !reopened.is_mapped()
            && ui.entry.style_context().lookup_color("sx_surface") == Some(saved_palette));
        let after_cancel: Value = serde_json::from_slice(&std::fs::read(&settings_file).unwrap()).unwrap();
        assert_eq!(after_cancel, saved, "Cancel discards the second appearance draft");
        wizard.close();
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn general_tab_reports_detected_desktop_integration_without_a_switch() {
    with_ui(|ui, _| {
        show_settings(ui);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
        assert!(descendant::<gtk::Widget>(window.upcast_ref(), &|widget| widget.widget_name() == "omarchy-integration").is_none(),
            "desktop integration is not a manual toggle");
        assert!(descendant::<gtk::Label>(window.upcast_ref(), &|label| label.text() == "Omarchy integration").is_none(),
            "the General tab no longer offers an Omarchy switch");
        for (name, available) in [
            ("applications-integration", true),
            ("settings-integration", ui.integration.settings.is_some()),
            ("actions-integration", ui.integration.actions.is_some()),
        ] {
            let label = descendant::<gtk::Label>(window.upcast_ref(), &|label| label.widget_name() == name)
                .unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(label.text(), if available { "✓" } else { "✕" }, "{name} reflects availability");
            assert!(label.tooltip_text().is_some(), "{name} explains its status");
        }
        for title in ["Applications integration", "System settings integration", "Desktop actions integration"] {
            assert!(descendant::<gtk::Label>(window.upcast_ref(), &|label| label.text() == title).is_some(), "missing {title}");
        }
        let environment = descendant::<gtk::Label>(window.upcast_ref(), &|label| label.widget_name() == "detected-environment").unwrap();
        assert_eq!(environment.text(), ui.integration.summary());
        for (available, symbol, color) in [(true, "✓", "#2ba45f"), (false, "✕", "#e05252")] {
            let status = settings_ui::integration_status("test-integration", available, "test provider");
            assert_eq!(status.text(), symbol);
            assert!(status.label().contains(color));
            assert!(status.tooltip_text().unwrap().contains("test provider"));
        }
        let save = descendant::<gtk::Button>(window.upcast_ref(), &|button| {
            shortcuts::button_text(button).as_deref() == Some(localization::tr("save"))
        }).unwrap();
        save.emit_clicked();
        let saved: Value = serde_json::from_slice(&std::fs::read(paths::settings_file()).unwrap()).unwrap();
        assert!(saved.get("omarchy_integration").is_none(), "the obsolete key is never written");
    });
}

fn compact_pump(milliseconds: u64) {
    let deadline = std::time::Instant::now() + Duration::from_millis(milliseconds);
    let context = glib::MainContext::default();
    while std::time::Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn compact_present(ui: &Rc<Ui>) {
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    ui.window.present();
    compact_pump(120);
    reveal_panel(ui);
    compact_pump(180);
}

fn compact_wait_closed(popover: &gtk::Popover) {
    pump_until(|| !popover.is_visible() && !popover.is_mapped());
    compact_pump(80);
}

fn compact_close(popover: &gtk::Popover) {
    popover.popdown();
    compact_wait_closed(popover);
}

fn compact_entry(popover: &gtk::Popover, name: &str) -> gtk::Entry {
    if name == "filter-timezone" {
        compact_expander(popover, "Advanced").set_expanded(true);
    }
    descendant::<gtk::Entry>(popover.upcast_ref(), &|entry| entry.widget_name() == name)
        .expect(name)
}
fn compact_button(widget: &gtk::Widget, label: &str) -> gtk::Button {
    descendant::<gtk::Button>(widget, &|button| shortcuts::button_text(button).as_deref() == Some(label))
        .expect(label)
}
fn compact_expander(popover: &gtk::Popover, label: &str) -> gtk::Expander {
    descendant::<gtk::Expander>(popover.upcast_ref(), &|section| {
        section.label().as_deref() == Some(label)
    })
    .expect(label)
}
fn compact_geometry(ui: &Rc<Ui>, popover: &gtk::Popover) -> Value {
    let display = gtk::prelude::WidgetExt::display(&ui.window);
    let monitor = ui
        .window
        .surface()
        .and_then(|surface| display.monitor_at_surface(&surface))
        .or_else(|| {
            display
                .monitors()
                .item(0)
                .and_then(|monitor| monitor.downcast::<gtk::gdk::Monitor>().ok())
        })
        .expect("test monitor");
    let area = monitor.geometry();
    let width = popover.measure(gtk::Orientation::Horizontal, -1);
    let height = popover.measure(gtk::Orientation::Vertical, popover.width());
    serde_json::json!({"monitor_width":area.width(),"monitor_height":area.height(),
        "scale_factor":popover.scale_factor(),"width":popover.width(),"height":popover.height(),
        "minimum_width":width.0,"natural_width":width.1,"minimum_height":height.0,"natural_height":height.1,
        "surface_width":popover.surface().map(|surface|surface.width()),"surface_height":popover.surface().map(|surface|surface.height())})
}
fn compact_capture(ui: &Rc<Ui>, popover: &gtk::Popover, name: &str) {
    let Ok(directory) = std::env::var("SNAPX_UI_CAPTURE_DIR") else {
        return;
    };
    std::fs::create_dir_all(&directory).unwrap();
    let path = Path::new(&directory).join(name);
    std::fs::write(
        path.with_extension("json"),
        serde_json::to_vec_pretty(&compact_geometry(ui, popover)).unwrap(),
    )
    .unwrap();
    let paintable = gtk::WidgetPaintable::new(Some(popover));
    compact_pump(60);
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, popover.width() as f64, popover.height() as f64);
    let node = snapshot.to_node().expect("mapped filter popup render node");
    // An offscreen renderer must not submit a second frame on the live window.
    let renderer = gtk::gsk::CairoRenderer::new();
    renderer
        .realize(None::<&gtk::gdk::Surface>)
        .expect("offscreen Cairo renderer");
    let texture = renderer.render_texture(&node, None);
    let saved = texture.save_to_png(&path);
    renderer.unrealize();
    saved.unwrap();
}
fn compact_assert_layout(ui: &Rc<Ui>, popover: &gtk::Popover) {
    let geometry = compact_geometry(ui, popover);
    let max_width = 450.min(geometry["monitor_width"].as_i64().unwrap() as i32 - 20);
    let max_height = geometry["monitor_height"].as_i64().unwrap() as i32 - 20;
    assert!(
        popover.width() > 0 && popover.height() > 0,
        "popup must be allocated: {geometry}"
    );
    for key in ["width", "minimum_width", "natural_width", "surface_width"] {
        assert!(
            geometry[key].as_i64().unwrap() <= i64::from(max_width),
            "full popup width exceeds compact monitor budget: {geometry}"
        );
    }
    for key in [
        "height",
        "minimum_height",
        "natural_height",
        "surface_height",
    ] {
        assert!(
            geometry[key].as_i64().unwrap() <= i64::from(max_height),
            "full popup height exceeds monitor budget: {geometry}"
        );
    }
    let scroll = descendant::<gtk::ScrolledWindow>(popover.upcast_ref(), &|scroll| {
        scroll.widget_name() == "filter-body-scroll"
    })
    .expect("bounded root body scroll");
    assert_eq!(scroll.hscrollbar_policy(), gtk::PolicyType::Never);
    assert_eq!(scroll.vscrollbar_policy(), gtk::PolicyType::Automatic);
    let horizontal = scroll.hadjustment();
    assert!(
        horizontal.upper() <= horizontal.page_size() + 1.,
        "body clips/overflows horizontally: upper={} page={}",
        horizontal.upper(),
        horizontal.page_size()
    );
    for label in ["Apply filters", "Clear filters"] {
        let button = compact_button(popover.upcast_ref(), label);
        let bounds = button
            .compute_bounds(popover)
            .expect("footer bounds in popup");
        assert!(
            button.is_mapped(),
            "{label} must remain visible outside the scrolling body"
        );
        assert!(
            bounds.x() >= -0.5
                && bounds.y() >= -0.5
                && bounds.x() + bounds.width() <= popover.width() as f32 + 0.5
                && bounds.y() + bounds.height() <= popover.height() as f32 + 0.5,
            "{label} is clipped outside the popup: {bounds:?}, {geometry}"
        );
    }
    for (_, check) in ui
        .document_checks
        .borrow()
        .iter()
        .filter(|(_, check)| check.is_mapped())
    {
        let bounds = check
            .compute_bounds(popover)
            .expect("extension check bounds");
        assert!(
            bounds.x() >= -0.5 && bounds.x() + bounds.width() <= popover.width() as f32 + 0.5,
            "extension choice overflows horizontally: {bounds:?}, {geometry}"
        );
    }
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn compact_filter_popup_keeps_default_and_expanded_rtl_layout_inside_the_monitor() {
    with_ui(|ui, _| {
        compact_present(ui);
        ui.document_menu.popup();
        let popover = ui.document_menu.popover().unwrap();
        pump_until(|| popover.is_mapped() && popover.width() > 0);
        // Seed after the offline fixture's visible callback clears unavailable facets.
        set_document_facets(
            ui,
            [
                "pdf", "epub", "docx", "odt", "txt", "md", "png", "jpg", "webp", "mp3", "flac",
                "mp4",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        assert!(!compact_expander(&popover, "Folders").is_expanded());
        assert!(!compact_expander(&popover, "Advanced").is_expanded());
        assert_eq!(
            ui.document_extension_list.selection_mode(),
            gtk::SelectionMode::None
        );
        compact_pump(100);
        compact_capture(ui, &popover, "compact-default.png");
        compact_assert_layout(ui, &popover);
        compact_expander(&popover, "Folders").set_expanded(true);
        compact_expander(&popover, "Advanced").set_expanded(true);
        let folders = descendant::<gtk::TextView>(popover.upcast_ref(), &|view| {
            view.widget_name() == "filter-folders"
        })
        .unwrap();
        folders.buffer().set_text(&format!(
            "/{}\n/{}",
            "unbroken-folder".repeat(35),
            "مجلد".repeat(80)
        ));
        compact_entry(&popover, "filter-timezone").set_text("Africa/Cairo");
        let error = format!(
            "The indexed extension backend returned an unavailable response: {}",
            "E".repeat(384)
        );
        ui.file_filters.borrow_mut().error = Some(error.clone());
        compact_close(&popover);
        ui.document_menu.popup();
        compact_pump(40);
        let mut extensions: Vec<_> = (0..80).map(|index| format!("format{index:03}")).collect();
        extensions.push("x".repeat(128));
        ui.state.borrow_mut().document_extensions = extensions.iter().cloned().collect();
        set_document_facets(ui, extensions);
        filter_controls::sync(ui);
        ui.document_empty_extensions.set_text(&error);
        ui.document_empty_extensions.set_visible(true);
        compact_expander(&popover, "Folders").set_expanded(true);
        compact_expander(&popover, "Advanced").set_expanded(true);
        compact_pump(120);
        compact_capture(ui, &popover, "compact-expanded.png");
        compact_assert_layout(ui, &popover);
        let scroll = descendant::<gtk::ScrolledWindow>(popover.upcast_ref(), &|scroll| {
            scroll.widget_name() == "filter-body-scroll"
        })
        .unwrap();
        let vertical = scroll.vadjustment();
        assert!(
            vertical.upper() > vertical.page_size() + 1.,
            "expanded stress body must scroll while footer remains pinned"
        );
        assert_eq!(ui.state.borrow().document_extensions.len(), 81);
        ui.window.set_direction(gtk::TextDirection::Rtl);
        popover.set_direction(gtk::TextDirection::Rtl);
        compact_pump(120);
        compact_capture(ui, &popover, "compact-rtl.png");
        compact_assert_layout(ui, &popover);
        compact_close(&popover);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn compact_quick_ranges_and_any_time_edit_only_the_draft_until_apply() {
    with_ui(|ui, root| {
        compact_present(ui);
        ui.document_menu.popup();
        let editor = ui.document_menu.popover().unwrap();
        pump_until(|| editor.is_mapped());
        let folder = root.join("Draft folder");
        std::fs::create_dir(&folder).unwrap();
        compact_expander(&editor, "Folders").set_expanded(true);
        compact_expander(&editor, "Advanced").set_expanded(true);
        let folders = descendant::<gtk::TextView>(editor.upcast_ref(), &|view| {
            view.widget_name() == "filter-folders"
        })
        .unwrap();
        folders.buffer().set_text(folder.to_str().unwrap());
        compact_entry(&editor, "filter-min-size").set_text("10MiB");
        compact_entry(&editor, "filter-max-size").set_text("50MB");
        compact_entry(&editor, "filter-timezone").set_text("Africa/Cairo");
        ui.state.borrow_mut().document_extensions =
            std::collections::HashSet::from(["pdf".into(), "epub".into()]);
        set_document_facets(ui, vec!["pdf".into(), "epub".into()]);
        filter_controls::sync(ui);
        let selection = ui.state.borrow().document_extensions.clone();
        let active = ui.file_filters.borrow().spec.clone();
        let generation = ui.state.borrow().debounce_generation;
        let from = compact_entry(&editor, "filter-from");
        let before = compact_entry(&editor, "filter-before");
        for (label, days) in [("Last 24h", 1), ("Last 7 days", 7), ("Last 30 days", 30)] {
            let lower = chrono::Utc::now();
            compact_button(editor.upcast_ref(), label).emit_clicked();
            let upper = chrono::Utc::now();
            let start = chrono::DateTime::parse_from_rfc3339(&from.text())
                .unwrap()
                .with_timezone(&chrono::Utc);
            let end = chrono::DateTime::parse_from_rfc3339(&before.text())
                .unwrap()
                .with_timezone(&chrono::Utc);
            assert_eq!(end - start, chrono::TimeDelta::days(days));
            assert!(end >= lower && end <= upper);
            assert_eq!(ui.file_filter_draft.borrow().from, from.text().to_string());
            assert_eq!(
                ui.file_filter_draft.borrow().before,
                before.text().to_string()
            );
            assert_eq!(
                ui.file_filter_draft.borrow().folders,
                folder.to_str().unwrap()
            );
            assert_eq!(ui.file_filter_draft.borrow().min, "10MiB");
            assert_eq!(ui.file_filter_draft.borrow().max, "50MB");
            assert_eq!(ui.file_filter_draft.borrow().timezone, "Africa/Cairo");
            assert_eq!(ui.state.borrow().document_extensions, selection);
            assert_eq!(ui.file_filters.borrow().spec, active);
            assert_eq!(
                ui.state.borrow().debounce_generation,
                generation,
                "presets must not issue a search before Apply"
            );
        }
        compact_button(editor.upcast_ref(), "Any time").emit_clicked();
        assert!(from.text().is_empty() && before.text().is_empty());
        assert!(
            ui.file_filter_draft.borrow().from.is_empty()
                && ui.file_filter_draft.borrow().before.is_empty()
        );
        assert_eq!(ui.file_filters.borrow().spec, active);
        assert_eq!(ui.state.borrow().document_extensions, selection);
        assert_eq!(
            ui.file_filter_draft.borrow().folders,
            folder.to_str().unwrap()
        );
        assert_eq!(ui.file_filter_draft.borrow().min, "10MiB");
        compact_button(editor.upcast_ref(), "Last 7 days").emit_clicked();
        let requested = ui.file_filter_draft.borrow().parse().unwrap();
        compact_button(editor.upcast_ref(), "Apply filters").emit_clicked();
        compact_wait_closed(&editor);
        assert_eq!(ui.file_filters.borrow().spec, requested);
        assert!(ui.file_filters.borrow().error.is_none());
        let spec = ui.file_filters.borrow().spec.clone().unwrap();
        assert_eq!(spec.folders, Some(vec![folder.to_str().unwrap().into()]));
        assert_eq!(
            spec.size.as_ref().unwrap().min_bytes,
            Some(10 * 1024 * 1024)
        );
        assert_eq!(spec.size.as_ref().unwrap().max_bytes, Some(50_000_000));
        assert!(spec.modified.is_some());
        assert_eq!(ui.state.borrow().document_extensions, selection);
        assert!(ui.state.borrow().debounce_generation > generation);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn compact_calendars_are_lazy_draft_only_and_keep_exclusive_before_clear_and_reopen_coherent() {
    with_ui(|ui, _| {
        compact_present(ui);
        ui.document_menu.popup();
        let editor = ui.document_menu.popover().unwrap();
        pump_until(|| editor.is_mapped());
        let from = compact_entry(&editor, "filter-from");
        let before = compact_entry(&editor, "filter-before");
        compact_entry(&editor, "filter-timezone").set_text(" Africa/Cairo ");
        from.set_text("not yet a date");
        let active = ui.file_filters.borrow().spec.clone();
        let start = descendant::<gtk::MenuButton>(editor.upcast_ref(), &|button| {
            button.widget_name() == "filter-from-calendar"
        })
        .unwrap();
        let end = descendant::<gtk::MenuButton>(editor.upcast_ref(), &|button| {
            button.widget_name() == "filter-before-calendar"
        })
        .unwrap();
        assert!(
            start.popover().is_none() && end.popover().is_none(),
            "calendar widgets must not be constructed with the parent editor"
        );
        assert!(descendant::<gtk::Calendar>(editor.upcast_ref(), &|_| true).is_none());
        start.popup();
        compact_pump(40);
        let start_popup = start.popover().expect("lazy start picker");
        let start_calendar =
            descendant::<gtk::Calendar>(start_popup.upcast_ref(), &|_| true).unwrap();
        assert_eq!(from.text(), "not yet a date");
        assert_eq!(ui.file_filter_draft.borrow().from, "not yet a date");
        assert_eq!(ui.file_filters.borrow().spec, active);
        start_calendar.select_day(&glib::DateTime::from_utc(2026, 1, 10, 12, 0, 0.).unwrap());
        assert_eq!(
            from.text(),
            "not yet a date",
            "calendar navigation alone must not change the draft"
        );
        compact_button(start_popup.upcast_ref(), "Use date").emit_clicked();
        compact_wait_closed(&start_popup);
        assert_eq!(from.text(), "2026-01-10");
        assert_eq!(ui.file_filter_draft.borrow().from, "2026-01-10");
        assert_eq!(ui.file_filters.borrow().spec, active);
        from.set_text(" 2026-01-01T23:30:00-05:00 ");
        start.popup();
        compact_pump(40);
        let start_popup = start.popover().unwrap();
        let start_calendar =
            descendant::<gtk::Calendar>(start_popup.upcast_ref(), &|_| true).unwrap();
        let selected = start_calendar.date();
        assert_eq!(
            (selected.year(), selected.month(), selected.day_of_month()),
            (2026, 1, 2)
        );
        assert_eq!(
            from.text(),
            " 2026-01-01T23:30:00-05:00 ",
            "opening a picker must preserve an exact timestamp draft"
        );
        start_calendar.select_day(&glib::DateTime::from_utc(2026, 1, 10, 12, 0, 0.).unwrap());
        compact_button(start_popup.upcast_ref(), "Use date").emit_clicked();
        compact_wait_closed(&start_popup);
        assert!(
            end.popover().is_none(),
            "opening the start picker must not construct the end picker"
        );
        end.popup();
        compact_pump(40);
        let end_popup = end.popover().expect("lazy end picker");
        let end_calendar = descendant::<gtk::Calendar>(end_popup.upcast_ref(), &|_| true).unwrap();
        assert!(before.text().is_empty());
        end_calendar.select_day(&glib::DateTime::from_utc(2026, 1, 12, 12, 0, 0.).unwrap());
        assert!(before.text().is_empty());
        compact_button(end_popup.upcast_ref(), "Use date").emit_clicked();
        compact_wait_closed(&end_popup);
        assert_eq!(before.text(), "2026-01-12");
        assert_eq!(ui.file_filter_draft.borrow().before, "2026-01-12");
        assert_eq!(ui.file_filters.borrow().spec, active);
        compact_button(editor.upcast_ref(), "Apply filters").emit_clicked();
        compact_wait_closed(&editor);
        let applied = ui.file_filters.borrow().spec.clone().unwrap();
        let validated = applied.validate().unwrap();
        let low = validated.modified_from.unwrap();
        let high = validated.modified_before.unwrap();
        assert!(validated.matches("/indexed/file", 0, low));
        assert!(validated.matches("/indexed/file", 0, high - 1.));
        assert!(
            !validated.matches("/indexed/file", 0, high),
            "Before is exclusive at the selected day's midnight"
        );
        assert_eq!(
            applied.modified.as_ref().unwrap().before.as_deref(),
            Some("2026-01-11T22:00:00Z")
        );
        ui.document_menu.popup();
        compact_pump(40);
        end.popup();
        compact_pump(40);
        let end_popup = end.popover().unwrap();
        compact_button(end_popup.upcast_ref(), "Clear date").emit_clicked();
        compact_wait_closed(&end_popup);
        assert!(before.text().is_empty() && ui.file_filter_draft.borrow().before.is_empty());
        assert_eq!(ui.file_filters.borrow().spec, Some(applied));
        compact_button(editor.upcast_ref(), "Clear filters").emit_clicked();
        compact_wait_closed(&editor);
        assert!(ui.file_filters.borrow().spec.is_none());
        assert!(
            ui.file_filter_draft.borrow().from.is_empty()
                && ui.file_filter_draft.borrow().before.is_empty()
        );
        ui.document_menu.popup();
        compact_pump(40);
        assert!(from.text().is_empty() && before.text().is_empty());
        start.popup();
        compact_pump(40);
        let start_popup = start.popover().unwrap();
        assert!(from.text().is_empty() && ui.file_filter_draft.borrow().from.is_empty());
        compact_button(start_popup.upcast_ref(), "Clear date").emit_clicked();
        compact_wait_closed(&start_popup);
        compact_close(&editor);
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn gps_map_exports_from_the_actions_menu() {
    with_ui(|ui, root| {
        install_css();
        compact_present(ui);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/image-exif-gps.jpg");
        let path = root.join("gps.jpg");
        std::fs::copy(&fixture, &path).unwrap();
        ui.entry.set_text(&path.to_string_lossy());
        pump_until(|| {
            let Some(popover) = ui.file_menu.borrow().as_ref().and_then(|menu| menu.popover()) else {
                return false;
            };
            [launcher_text("Save map image (Full HD)…", "حفظ صورة الخريطة (دقة كاملة)…"),
             launcher_text("Copy map image", "نسخ صورة الخريطة")]
                .iter()
                .all(|title| {
                    descendant::<gtk::Button>(popover.upcast_ref(), &|button| {
                        shortcuts::button_text(button).as_deref() == Some(*title)
                    }).is_some()
                })
        });
    });
}

#[test]
#[ignore = "requires isolated GTK display and private D-Bus session"]
fn typed_format_chip_shows_the_applied_request_and_removes_only_the_format() {
    with_ui(|ui, root| {
        let capture = root.join("natural-wire");
        let sender = attach(ui, &capture);
        ui.entry.set_text("PDF of orchard");
        issue_search(ui);
        let request = wire(&capture, 2).last().unwrap().clone();
        assert_eq!(request["query"], "PDF of orchard");
        let trace = serde_json::json!({"natural_query":{
            "evidence":[{"field":"type","span":{"start":0,"end":3}}],
            "target":{"removal_spans":[{"start":0,"end":7}]}}});
        sender.send(serde_json::json!({"id":request["id"],"hits":[],"decision_trace":trace}).to_string()).unwrap();
        drain_search(ui);
        assert_eq!(ui.state.borrow().typed_filters.len(), 1, "host filter evidence is applied");
        assert!(ui.active_file_filters.widget().get_visible());
        let strip: gtk::Widget = ui.active_file_filters.widget().clone().upcast();
        let mut widgets = vec![strip];
        let mut chip = None;
        while let Some(widget) = widgets.pop() {
            if widget.has_css_class("active-file-filter") { chip = widget.downcast::<gtk::Button>().ok(); break; }
            let mut child = widget.first_child();
            while let Some(node) = child {
                child = node.next_sibling();
                widgets.push(node);
            }
        }
        chip.unwrap().emit_clicked();
        assert_eq!(ui.entry.text().as_str(), "orchard");
        assert!(ui.state.borrow().typed_filters.is_empty());
    });
}
