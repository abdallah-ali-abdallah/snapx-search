//! Main-thread macOS coverage for the language selector and its footer action.
use super::*;

fn named(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if widget.widget_name() == name { return Some(widget.clone()); }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(found) = named(&widget, name) { return Some(found); }
    }
    None
}

pub(crate) fn run() {
    feature_ui_tests::with_ui(|ui, root| {
        assert_eq!(localization::current(), 0, "run this suite with LC_ALL=en_US.UTF-8");
        install_css();
        for (_, name) in localization::LANGUAGES {
            let label = gtk::Label::new(Some(name));
            typography::apply_tree(&label);
            assert_eq!(label.layout().unknown_glyphs_count(), 0, "missing language-name glyphs: {name}");
        }
        settings_ui::show_page(ui, "general");
        let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
        let language = named(dialog.upcast_ref(), "settings-language").unwrap().downcast::<gtk::DropDown>().unwrap();
        let save = named(dialog.upcast_ref(), "settings-save").unwrap().downcast::<gtk::Button>().unwrap();
        let note = named(dialog.upcast_ref(), "settings-language-apply").unwrap();
        assert_eq!(language.selected(), 0);
        assert_eq!(shortcuts::button_text(&save).as_deref(), Some(localization::tr("save")));
        assert!(!note.is_visible());

        language.set_selected(localization::selection(Some("ar")));
        assert_eq!(shortcuts::button_text(&save).as_deref(), Some(localization::tr("save")));
        assert!(note.is_visible());
        assert_eq!(save.tooltip_text().as_deref(), Some("Save (Ctrl+S)"));
        eprintln!("PASS selecting Arabic retains Save and shows the immediate-apply notice");

        settings_ui::show_page(ui, "theme");
        assert_eq!(shortcuts::button_text(&save).as_deref(), Some(localization::tr("save")));
        language.set_selected(localization::selection(Some("en")));
        assert_eq!(shortcuts::button_text(&save).as_deref(), Some(localization::tr("save")));
        assert!(!note.is_visible());
        language.set_selected(0);
        let before = std::fs::read(root.join("settings.json")).unwrap();
        dialog.close();
        assert_eq!(std::fs::read(root.join("settings.json")).unwrap(), before);
        eprintln!("PASS other tabs retain the action; reverting and cancelling leave settings untouched");

        let mut settings: Value = serde_json::from_slice(&before).unwrap();
        settings["launcher_language"] = serde_json::json!("ar");
        std::fs::write(root.join("settings.json"), settings.to_string()).unwrap();
        query_session::invalidate();
        settings_ui::show_page(ui, "general");
        let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
        let save = named(dialog.upcast_ref(), "settings-save").unwrap().downcast::<gtk::Button>().unwrap();
        assert_eq!(shortcuts::button_text(&save).as_deref(), Some(localization::tr("save")));
        assert!(named(dialog.upcast_ref(), "settings-language-apply").unwrap().is_visible());
        dialog.close();
        eprintln!("PASS a previously saved, unapplied language shows the immediate-apply notice");
    });
}

pub(crate) fn run_arabic() { run_localized("ar"); }

pub(crate) fn run_locale() {
    let code = std::env::var("SNAPX_LANGUAGE_AUDIT_CODE").expect("language audit code");
    run_localized(&code);
}

fn run_localized(code: &str) {
    localization::initialize(Some(code));
    feature_ui_tests::with_ui(|ui, _| {
        install_css();
        for (_, name) in localization::LANGUAGES {
            let label = gtk::Label::new(Some(name));
            typography::apply_tree(&label);
            assert_eq!(label.layout().unknown_glyphs_count(), 0, "missing language-name glyphs: {name}");
        }
        settings_ui::show_page(ui, "general");
        let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
        let mut labels = std::collections::BTreeSet::new();
        fn collect(widget: &gtk::Widget, labels: &mut std::collections::BTreeSet<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                labels.insert(label.text().to_string());
            }
            if let Some(tooltip) = widget.tooltip_text() { labels.insert(tooltip.to_string()); }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                collect(&widget, labels);
            }
        }
        let context = glib::MainContext::default();
        for page in settings_navigation::pages() {
            settings_ui::show_page(ui, page.id);
            let until = std::time::Instant::now() + Duration::from_millis(25);
            while std::time::Instant::now() < until { context.iteration(false); }
            collect(dialog.upcast_ref(), &mut labels);
        }
        collect(ui.window.upcast_ref(), &mut labels);
        let fonts: std::collections::HashSet<_> = typography::families(&ui.window).into_iter().collect();
        let untranslated: Vec<_> = labels.iter().filter(|text| !fonts.contains(text.as_str()) && localization::text(text) != text.as_str()).collect();
        let english: Vec<_> = labels.iter().filter(|text| text.chars().any(|ch| ch.is_ascii_alphabetic())
            && !text.chars().any(|ch| ('\u{0600}'..='\u{06ff}').contains(&ch))).collect();
        if let Ok(directory) = std::env::var("SNAPX_LANGUAGE_AUDIT_DIR") {
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(Path::new(&directory).join(format!("{code}.json")), serde_json::to_string_pretty(&english).unwrap()).unwrap();
        } else if let Ok(path) = std::env::var("SNAPX_LANGUAGE_AUDIT") {
            std::fs::write(path, serde_json::to_string_pretty(&english).unwrap()).unwrap();
        }
        assert!(untranslated.is_empty(), "settings text bypassed translation: {untranslated:#?}");
        let err = "/tmp/a:b/ملف.json: original diagnostic";
        assert_eq!(crate::localization::format!("Could not save settings: {err}", err = err),
                   localization::text("Could not save settings: {err}").replace("{err}", err));
        let numeric = crate::localization::format!("{} of {}", 3, 8);
        assert!(numeric.contains('3') && numeric.contains('8'), "numeric format values: {numeric}");
        assert_eq!(dialog.title().as_deref(), Some(localization::tr("settings")));
        eprintln!("PASS {code} text routing across all {} settings pages; {} labels and hints audited", settings_navigation::pages().len(), labels.len());
        eprintln!("PASS translated format arguments retain paths, original diagnostics and numeric values");
        dialog.close();
    });
}


/// Exercise the actual Save path against its actual private settings file.
/// The launcher, query and worker objects must survive every language switch.
pub(crate) fn run_live() {
    let profile = PathBuf::from(std::env::var_os("SNAPX_ROOT").unwrap());
    let _marker = std::fs::OpenOptions::new().write(true).create_new(true)
        .open(profile.with_extension("live-started")).expect("live switching must never restart the test process");
    localization::set_current(0);
    feature_ui_tests::with_ui(|ui, _| {
        let path = paths::settings_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::json!({
            "launcher_language":"en", "onboarded":true, "launcher_auto_index":false,
            "hotkey":"<Control><Alt><Shift>F12", "clipboard_hotkey_enabled":false,
            "macos_hotkey_enabled":false, "roots":[], "notes":{"enabled":false}
        }).to_string()).unwrap();
        query_session::with_file(path.clone(), || {
            install_css();
            ui.entry.set_text("unchanged query العربية");
            ui.file_filter_draft.borrow_mut().folders = "/allowed/Original العربية".into();
            let spec = ui.file_filter_draft.borrow().parse().unwrap();
            ui.file_filters.borrow_mut().spec = spec.clone();
            ui.state.borrow_mut().document_extensions.insert("pdf".into());
            let window = ui.window.clone();
            let workers = ui.workers.clone();
            let index = ui.index_supervisor.clone();
            for (trial, (code, _)) in localization::LANGUAGES.iter().enumerate().skip(1)
                .chain(std::iter::once((0, &localization::LANGUAGES[0]))) {
                settings_ui::show_page(ui, "general");
                let old = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
                let language = named(old.upcast_ref(), "settings-language").unwrap().downcast::<gtk::DropDown>().unwrap();
                language.set_selected(localization::selection(Some(code)));
                assert!(named(old.upcast_ref(), "settings-language-apply").unwrap().is_visible());
                // Do not register desktop shortcuts in the test process.
                settings_ui::show_page(ui, "theme");
                if trial % 2 == 0 {
                    let controllers = old.observe_controllers();
                    let handled = (0..controllers.n_items()).filter_map(|i| controllers.item(i))
                        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
                        .any(|keys| keys.emit_by_name::<bool>("key-pressed", &[&gtk::gdk::Key::s, &0u32, &gtk::gdk::ModifierType::CONTROL_MASK]));
                    assert!(handled, "Ctrl+S must invoke Save");
                } else {
                    named(old.upcast_ref(), "settings-save").unwrap().downcast::<gtk::Button>().unwrap().emit_clicked();
                }
                let context = glib::MainContext::default();
                let started = std::time::Instant::now();
                while localization::current() != trial && started.elapsed() < Duration::from_secs(3) {
                    context.iteration(false);
                }
                let status = named(old.upcast_ref(), "settings-save-status").unwrap().downcast::<gtk::Label>().unwrap();
                assert_eq!(localization::current(), trial, "Save failed for {code}: {}", status.text());
                let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
                assert_ne!(dialog, old, "Settings rebuilds in the new language");
                assert_eq!(dialog.title().as_deref(), Some(localization::tr("settings")));
                assert_eq!(ui.entry.placeholder_text().as_deref(), Some(localization::tr("search")));
                assert_eq!(shortcuts::button_text(&named(dialog.upcast_ref(), "settings-save").unwrap().downcast::<gtk::Button>().unwrap()).as_deref(), Some(localization::tr("save")));
                for (filter, chip) in ui.chips.borrow().iter() {
                    let contents = chip.child().unwrap();
                    let label = std::iter::successors(contents.first_child(), |w| w.next_sibling()).find_map(|w| w.downcast::<gtk::Label>().ok()).unwrap();
                    assert_eq!(label.text(), filter.label(), "translated chip {filter:?}");
                    assert_eq!(chip.tooltip_text().as_deref(), Some(filter.label()));
                }
                assert_eq!(ui.window, window);
                assert!(Rc::ptr_eq(&ui.workers, &workers) && Rc::ptr_eq(&ui.index_supervisor, &index));
                assert_eq!(ui.entry.text(), "unchanged query العربية");
                assert_eq!(ui.file_filters.borrow().spec, spec);
                assert_eq!(ui.file_filter_draft.borrow().folders, "/allowed/Original العربية");
                assert!(ui.state.borrow().document_extensions.contains("pdf"));
                assert_eq!(ui.window.child().unwrap().direction(), if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
                let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(saved["launcher_language"], *code);
                assert!(!named(dialog.upcast_ref(), "settings-language-apply").unwrap().is_visible());
                eprintln!("PASS live Save {code}: search and Settings switched in {:?}; query, filters, window and workers preserved", started.elapsed());
            }
            SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().close());
        });
    });
}
