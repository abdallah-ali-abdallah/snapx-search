//! Display-dependent panel tests. Run under `dbus-run-session -- xvfb-run -a`.
use super::*;

#[cfg(test)]
mod liquid_ui_tests {
    use super::*;

    // GTK test binaries bypass main(), including its private-bus portal guard.
    // A private bus must also have a private runtime for its activated services:
    // at-spi-bus-launcher otherwise replaces the desktop's accessibility socket.
    fn isolate_private_bus(runtime: &Path) {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("run this test using dbus-run-session");
        assert!(address.starts_with("unix:path=/tmp/dbus-"), "run this test using dbus-run-session");
        std::fs::create_dir_all(runtime).expect("private runtime directory");
        std::env::set_var("GDK_DEBUG", gdk_debug_without_portals(&std::env::var("GDK_DEBUG").unwrap_or_default()));
        std::env::set_var("NO_AT_BRIDGE", "1");
        std::env::set_var("GTK_A11Y", "none");
        let status = Command::new("dbus-update-activation-environment")
            .arg("XDG_CURRENT_DESKTOP=gtk")
            .arg("GIO_USE_VFS=local")
            .arg("NO_AT_BRIDGE=1")
            .arg("GTK_A11Y=none")
            .arg(format!("XDG_RUNTIME_DIR={}", runtime.display()))
            .status().expect("dbus-update-activation-environment is required");
        assert!(status.success(), "could not isolate D-Bus activated services");
    }

    fn find_widget<T: IsA<gtk::Widget> + Clone>(widget: &gtk::Widget) -> Option<T> {
        if let Some(found) = widget.downcast_ref::<T>() { return Some(found.clone()); }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_widget::<T>(&current) { return Some(found); }
            child = current.next_sibling();
        }
        None
    }

    fn find_class(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
        find_in(widget, &|widget| widget.has_css_class(class))
    }

    fn find_in(widget: &gtk::Widget, matches: &impl Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
        if matches(widget) { return Some(widget.clone()); }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_in(&current, matches) { return Some(found); }
            child = current.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    fn history_completion_updates_with_query_and_filter() {
        let directory = tempfile::tempdir().unwrap();
        isolate_private_bus(&directory.path().join("runtime"));
        for (key, leaf) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")] {
            std::env::set_var(key, directory.path().join(leaf));
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder().application_id("com.example.SnapxHistoryTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let launcher = Launcher::new(Vec::new(), None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(), Default::default(), None);
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        ui.state.borrow_mut().search_off = true;
        ui.history.borrow_mut().record_use("stocks: gold", "all", None);
        ui.entry.set_text("sto");
        pump(50);
        assert_eq!(history_completion(&ui).as_deref(), Some("stocks: gold"));
        assert!(ui.completion.get_visible());
        assert_eq!(ui.completion.text().as_str(), "↹  stocks: gold");
        apply_filter(&ui, Filter::Apps);
        assert!(!ui.completion.get_visible());
        apply_filter(&ui, Filter::All);
        ui.entry.set_text("stocks: gold");
        pump(50);
        assert!(!ui.completion.get_visible());
        for (saved, prefix) in [("ag: what is cairo", "ag: what"), ("agent: explain cairo", "ag: explain"), ("sh: echo hello", "sh: echo")] {
            ui.history.borrow_mut().record_use(saved, "all", None);
            ui.entry.set_text(prefix);
            pump(20);
            assert!(ui.completion.get_visible(), "missing suggestion for {prefix}");
            assert!(complete_history(&ui), "Tab should accept {prefix}");
            assert_eq!(ui.entry.text().as_str(), saved);
            assert_eq!(ui.entry.position(), saved.chars().count() as i32);
        }
        ui.window.destroy();
    }

    fn pump(milliseconds: u64) {
        let deadline = std::time::Instant::now() + Duration::from_millis(milliseconds);
        let context = glib::MainContext::default();
        while std::time::Instant::now() < deadline {
            while context.pending() { context.iteration(false); }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn capture(window: &impl IsA<gtk::Window>, name: &str) {
        let window = window.as_ref();
        capture_widget(window, &window.child().expect("launcher content"), name);
    }

    fn capture_widget(window: &gtk::Window, widget: &gtk::Widget, name: &str) {
        let Ok(directory) = std::env::var("SNAPX_UI_CAPTURE_DIR") else { return };
        std::fs::create_dir_all(&directory).unwrap();
        render_widget(window, widget).save_to_png(Path::new(&directory).join(name)).unwrap();
    }

    fn render_widget(window: &gtk::Window, widget: &gtk::Widget) -> gtk::gdk::Texture {
        let paintable = gtk::WidgetPaintable::new(Some(widget));
        pump(60);
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
        let node = snapshot.to_node().expect("window render node");
        window.renderer().unwrap().render_texture(&node, None)
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    fn backup_settings_page_builds_export_and_restore_controls() {
        feature_ui_tests::with_ui(|ui, _| {
            ui.window.settings().set_gtk_enable_animations(false);
            reveal_panel(ui);
            settings_ui::show_page(ui, "backup");
            pump(120);
            let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().expect("settings window"));
            let content = dialog.child().expect("settings content");
            let has_button = |label: &str| find_in(&content, &|widget| {
                widget.downcast_ref::<gtk::Button>()
                    .is_some_and(|button| button.label().as_deref() == Some(label))
            }).is_some();
            for label in ["Create backup…", "Choose backup…", "Check paths on disk", "Restore and restart…", "Discard staged restore"] {
                assert!(has_button(label), "missing {label}");
            }
            let pages = find_widget::<gtk::Stack>(&content).expect("settings stack");
            assert_eq!(pages.visible_child_name().as_deref(), Some("backup"));
            capture_widget(&dialog, dialog.upcast_ref(), "settings-backup.png");
            dialog.destroy();
        });
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    fn settings_fonts_and_privacy_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        isolate_private_bus(&directory.path().join("runtime"));
        for (key, leaf) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")] {
            std::env::set_var(key, directory.path().join(leaf));
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder().application_id("com.example.SnapxSettingsFontTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let launcher = Launcher::new(Vec::new(), None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(), Default::default(), None);
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        ui.state.borrow_mut().search_off = true;
        ui.window.present();
        show_settings(&ui);
        pump(250);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().expect("settings window"));
        let content = window.child().unwrap();
        let pages = find_widget::<gtk::Stack>(&content).unwrap();
        pages.set_visible_child_name("theme");
        let page = pages.visible_child().unwrap();
        let arabic = find_in(&page, &|widget| widget.widget_name() == "theme-font-arabic")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        let families = typography::families(&window);
        let family = families.iter().find(|name| name.as_str() == "Noto Sans Arabic")
            .or_else(|| families.first()).expect("GTK has at least one font family").clone();
        let family_index = families.iter().position(|name| name == &family).unwrap() as u32 + 1;
        arabic.set_selected(family_index);
        let size = find_in(&page, &|widget| widget.widget_name() == "theme-font-size")
            .unwrap().downcast::<gtk::SpinButton>().unwrap();
        assert_eq!(size.adjustment().step_increment(), 1.0);
        size.set_value(14.0);
        assert_eq!(ui.theme_draft.borrow().as_ref().unwrap().upgrade().unwrap().typography().size, typography::FontSize::Points(14));
        let sample = find_in(&page, &|widget| widget.widget_name() == "theme-language-preview")
            .unwrap().downcast::<gtk::Label>().unwrap();
        let attrs = sample.attributes().expect("mixed-script preview has font attributes");
        let mut iterator = attrs.iterator();
        assert!(iterator.get(gtk::pango::AttrType::Family).is_none(), "Latin uses the main font");
        assert!(iterator.next_style_change());
        let family_attr = iterator.get(gtk::pango::AttrType::Family).expect("Arabic has a font")
            .downcast::<gtk::pango::AttrString>().unwrap();
        assert_eq!(family_attr.value().as_str(), family);
        let editor = gtk::TextView::new();
        editor.buffer().set_text("hello سَلام");
        typography::apply_tree(&editor);
        let buffer = editor.buffer();
        let arabic_tag = buffer.tag_table().lookup("snapx-arabic-font").unwrap();
        assert!(!buffer.iter_at_offset(0).has_tag(&arabic_tag));
        assert!(buffer.iter_at_offset(6).has_tag(&arabic_tag));
        buffer.set_text("x عربية");
        assert!(buffer.iter_at_offset(2).has_tag(&arabic_tag));

        pages.set_visible_child_name("ocr");
        let ocr_page = pages.visible_child().unwrap();
        let enabled = find_in(&ocr_page, &|widget| widget.widget_name() == "ocr-enabled")
            .unwrap().downcast::<gtk::Switch>().unwrap();
        enabled.set_active(false);
        pages.set_visible_child_name("launcher");
        let launcher_page = pages.visible_child().unwrap();
        let offline = find_in(&launcher_page, &|widget| widget.widget_name() == "launcher-currency-cache-only")
            .unwrap().downcast::<gtk::Switch>().unwrap();
        offline.set_active(true);
        pages.set_visible_child_name("database");
        assert!(find_button_by_label(&pages.visible_child().unwrap(), "Move index…").is_some());
        // Saving from the keyboard must commit typed text even before the spin button loses focus.
        size.set_text("15");
        let save = find_button_by_label(&content, localization::tr("save")).unwrap();
        save.emit_clicked();
        assert!(!window.is_visible(), "saving closes Settings");
        let saved = read_settings();
        assert_eq!(typography::Typography::from_settings(&saved).arabic, family);
        assert_eq!(typography::Typography::from_settings(&saved).size, typography::FontSize::Points(15));
        assert!(!snapx::ocr::Config::from_settings(&saved).enabled);
        assert!(snapx_app::quick::launcher::settings::Config::from_settings(&saved).currency.cache_only);

        show_settings(&ui);
        pump(150);
        let window = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
        let content = window.child().unwrap();
        let pages = find_widget::<gtk::Stack>(&content).unwrap();
        pages.set_visible_child_name("theme");
        let page = pages.visible_child().unwrap();
        let size = find_in(&page, &|widget| widget.widget_name() == "theme-font-size")
            .unwrap().downcast::<gtk::SpinButton>().unwrap();
        assert_eq!(size.value_as_int(), 15);
        let system = find_in(&page, &|widget| widget.widget_name() == "theme-font-size-system")
            .unwrap().downcast::<gtk::Button>().unwrap();
        assert!(system.is_sensitive());
        system.emit_clicked();
        assert!(!system.is_sensitive());
        assert_eq!(ui.theme_draft.borrow().as_ref().unwrap().upgrade().unwrap().typography().size, typography::FontSize::System);
        let arabic = find_in(&page, &|widget| widget.widget_name() == "theme-font-arabic")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        arabic.set_selected(0);
        window.close();
        let confirm = gtk::Window::list_toplevels().into_iter()
            .filter_map(|window| window.downcast::<gtk::MessageDialog>().ok())
            .find(|dialog| dialog.text().as_deref() == Some("Discard unsaved changes?"))
            .expect("discard confirmation");
        confirm.response(gtk::ResponseType::Reject);
        pump(100);
        assert!(!window.is_visible());
        assert_eq!(typography::Typography::from_settings(&read_settings()).arabic, family);
        ui.window.destroy();
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    fn themes_preserve_tabs_and_reversible_motion() {
        let directory = tempfile::tempdir().unwrap();
        isolate_private_bus(&directory.path().join("runtime"));
        for (key, leaf) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")] {
            std::env::set_var(key, directory.path().join(leaf));
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder().application_id("com.example.SnapxLiquidTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let launcher = Launcher::new(Vec::new(), None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(), Default::default(), None);
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        ui.state.borrow_mut().search_off = true;
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(true);
        let parsing_errors = Rc::new(RefCell::new(Vec::new()));
        let errors = parsing_errors.clone();
        THEME_PROVIDER.with(|provider| { provider.connect_parsing_error(move |_, _, error| errors.borrow_mut().push(error.to_string())); });
        ui.window.present();
        reveal_panel(&ui);
        assert!(search_focus::is_search_focus(gtk::prelude::RootExt::focus(&ui.window).as_ref(), &ui.entry), "search is ready to type before the reveal finishes");
        pump(400);
        let allocated = (ui.window.width(), ui.window.height());
        assert_eq!(ui.chips.borrow().len(), Filter::ALL.len());
        let scroller = ui.chips_row.ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>().expect("tabs scroller");
        assert_eq!(scroller.hscrollbar_policy(), gtk::PolicyType::External);
        assert!(!scroller.hscrollbar().is_mapped(), "the tab scrollbar must not cover or displace the tabs");
        apply_filter(&ui, Filter::Docs);
        pump(100);
        assert!(scroller.height() >= 24 && ui.chips_row.height() >= 24, "tab row is vertically clipped");
        for (filter, chip) in ui.chips.borrow().iter().filter(|(filter, _)| matches!(filter, Filter::All | Filter::Apps | Filter::Images | Filter::Docs)) {
            assert!(chip.height() >= 16, "{filter:?} tab label is vertically clipped");
            let point = chip.compute_point(&ui.window, &gtk::graphene::Point::new(chip.width() as f32 / 2.0, chip.height() as f32 / 2.0)).expect("tab location");
            let picked = ui.window.pick(point.x() as f64, point.y() as f64, gtk::PickFlags::DEFAULT).expect("click target");
            assert!(picked == *chip.upcast_ref::<gtk::Widget>() || picked.is_ancestor(chip), "{filter:?} tab is covered");
        }
        // Make the test overflow regardless of which other controls share the row.
        ui.chips_row.set_spacing(100);
        pump(100);
        let adjustment = scroller.hadjustment();
        assert!(adjustment.upper() > adjustment.page_size(), "fixture needs horizontally overflowing tabs");
        adjustment.set_value(adjustment.lower());
        let controllers = scroller.observe_controllers();
        let wheel = (0..controllers.n_items()).filter_map(|i| controllers.item(i)?.downcast::<gtk::EventControllerScroll>().ok())
            .find(|controller| controller.propagation_phase() == gtk::PropagationPhase::Capture).expect("tab wheel controller");
        assert!(wheel.emit_by_name::<bool>("scroll", &[&0.0_f64, &100.0_f64]), "scroll should be handled");
        pump(100);
        assert!(adjustment.value() > adjustment.lower(), "wheel must scroll tabs horizontally");
        let history = ui.chips.borrow().iter().find(|(filter, _)| *filter == Filter::History).unwrap().1.clone();
        let point = history.compute_point(&ui.window, &gtk::graphene::Point::new(history.width() as f32 / 2.0, history.height() as f32 / 2.0)).expect("history tab location");
        let picked = ui.window.pick(point.x() as f64, point.y() as f64, gtk::PickFlags::DEFAULT).expect("history click target");
        assert!(picked == *history.upcast_ref::<gtk::Widget>() || picked.is_ancestor(&history), "scrolled history tab is covered");
        adjustment.set_value(adjustment.lower());
        ui.chips_row.set_spacing(6);
        apply_filter(&ui, Filter::All);
        let icon_theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&ui.window));
        for (filter, chip) in ui.chips.borrow().iter() {
            assert!(chip.is_visible());
            let contents = chip.child().expect("filter contents");
            let image = contents.first_child().and_downcast::<gtk::Image>().expect("filter icon");
            assert_eq!(image.icon_name().as_deref(), Some(filter.icon()));
            assert!(icon_theme.has_icon(filter.icon()), "missing themed icon {}", filter.icon());
        }
        assert!(ui.window.is_visible());
        capture(&ui.window, "snapx-dark-empty.png");
        // Exercise both variants, every built-in accent, custom extremes, and the settings surface.
        for light in [false, true] {
            for accent in appearance::Accent::ALL {
                let preferences = appearance::Preferences { accent, custom: appearance::Color([255; 3]), ..Default::default() };
                let backdrop = theme::supports_backdrop(&WidgetExt::display(&ui.window));
                let palette = theme::Palette::new(light, preferences, backdrop, None);
                THEME_PROVIDER.with(|provider| provider.load_from_data(&theme::stylesheet(&palette, backdrop)));
            }
            settings_store::update(&paths::settings_file(), serde_json::json!({"launcher_appearance": if light { "light" } else { "dark" }}).as_object().unwrap().clone()).unwrap();
            apply_appearance(&ui);
            assert_eq!(ui.window.has_css_class("appearance-light"), light);
            ui.entry.set_text("3+3");
            pump(220);
            assert!(!ui.state.borrow().rows.is_empty(), "no results for {:?}, filter {:?}", ui.entry.text(), ui.state.borrow().filter);
            assert_eq!(ui.chips.borrow().len(), Filter::ALL.len());
            capture(&ui.window, if light { "snapx-light-search.png" } else { "snapx-dark-search.png" });
            assert_eq!((ui.window.width(), ui.window.height()), allocated);
            show_settings(&ui);
            pump(100);
            SETTINGS_WINDOW.with(|slot| {
                let window = slot.borrow().clone().expect("settings window");
                capture(&window, if light { "snapx-light-settings.png" } else { "snapx-dark-settings.png" });
                capture_widget(&window, &window.titlebar().expect("settings header"),
                    if light { "snapx-light-header.png" } else { "snapx-dark-header.png" });
                let content = window.child().expect("settings content");
                let language = find_in(&content, &|widget| widget.widget_name() == "settings-language")
                    .and_downcast::<gtk::DropDown>().expect("language selector");
                let language_note = find_in(&content, &|widget| widget.widget_name() == "settings-language-apply")
                    .expect("language apply notice");
                let original_language = language.selected();
                assert!(!language_note.is_visible());
                language.set_selected(if localization::current() == 0 { 2 } else { 1 });
                assert!(language_note.is_visible(), "language changes explain how to apply the new language");
                language.set_selected(original_language);
                assert!(!language_note.is_visible());
                let close = find_class(&window.titlebar().unwrap(), "snapx-settings-close")
                    .and_downcast::<gtk::Button>().expect("settings close button");
                close.emit_clicked();
                assert!(!window.is_visible(), "the header close button closes unchanged settings");
            });
        }
        show_settings(&ui);
        pump(100);
        SETTINGS_WINDOW.with(|slot| {
            let window = slot.borrow().clone().expect("settings dialog");
            let content = window.child().unwrap();
            let sidebar = find_class(&content, "snapx-settings-sidebar").and_downcast::<gtk::ListBox>().unwrap();
            let tab = sidebar.row_at_index(1).unwrap();
            assert_eq!(tab.widget_name(), "theme");
            sidebar.select_row(Some(&tab));
            let pages = find_widget::<gtk::Stack>(&content).unwrap();
            assert_eq!(pages.visible_child_name().as_deref(), Some("theme"));
            let page = pages.visible_child().unwrap();
            let mode = find_widget::<gtk::DropDown>(&page).unwrap();
            let accent = find_in(&page, &|widget| widget.widget_name() == "theme-accent")
                .unwrap().downcast::<gtk::DropDown>().unwrap();
            let custom = find_in(&page, &|widget| widget.widget_name() == "theme-custom-accent")
                .unwrap().downcast::<gtk::Entry>().unwrap();
            let transparency = find_widget::<gtk::Scale>(&page).unwrap();
            let saved = appearance::Preferences::from_settings(&read_settings());
            assert_eq!(transparency.value(), f64::from(saved.transparency));
            let preview = find_class(&page, "theme-preview-panel").unwrap();
            pump(200);
            capture_widget(&window, window.upcast_ref(), "snapx-light-theme-and-look.png");
            #[allow(deprecated)]
            let before = preview.style_context().color();
            mode.set_selected(appearance::Appearance::Dark.index());
            transparency.set_value(22.0);
            accent.set_selected(appearance::Accent::Custom.index());
            custom.set_text("#8fbcbb");
            custom.set_text("#8fb");
            pump(100);
            #[allow(deprecated)]
            let after = preview.style_context().color();
            assert_ne!(before, after, "draft mode updates the preview immediately");
            assert_eq!(appearance::Preferences::from_settings(&read_settings()), saved);
            assert!(!ui.window.has_css_class("appearance-light"), "the launcher uses the draft too");
            assert!(window.has_css_class("snapx-settings-dialog"));
            #[allow(deprecated)]
            {
                assert_eq!(window.style_context().color(), after);
                assert_eq!(ui.entry.style_context().color(), after);
                let tint = Some(gtk::gdk::RGBA::parse("#8fbcbb").unwrap());
                assert_eq!(ui.entry.style_context().lookup_color("sx_accent"), tint);
                assert_eq!(window.style_context().lookup_color("sx_accent"), tint);
            }
            capture_widget(&window, window.upcast_ref(), "snapx-dark-theme-and-look.png");
            let save = find_button_by_label(&content, localization::tr("save")).unwrap();
            save.emit_clicked();
            assert!(window.is_visible(), "invalid custom color stays open for correction");
            custom.set_text("#8fbcbb");
            save.emit_clicked();
            assert!(!window.is_visible(), "saving appearance closes Settings");
            let saved = appearance::Preferences::from_settings(&read_settings());
            assert_eq!(saved.mode, appearance::Appearance::Dark);
            assert_eq!(saved.custom.hex(), "#8fbcbb");
            assert_eq!(saved.transparency, 22);
            assert!(!ui.window.has_css_class("appearance-light"));
        });
        // Broadway without a connected browser does not deliver the native
        // frame-clock events needed to exercise the reveal animation.
        if std::env::var("GDK_BACKEND").as_deref() == Ok("broadway") {
            ui.window.destroy();
            assert!(parsing_errors.borrow().is_empty(), "GTK CSS errors: {:?}", parsing_errors.borrow());
            return;
        }
        dismiss_panel(&ui);
        assert!(ui.window.is_visible(), "closing must render before hiding");
        assert!(ui.panel_motion.is_closing());
        reveal_panel(&ui);
        assert!(search_focus::is_search_focus(gtk::prelude::RootExt::focus(&ui.window).as_ref(), &ui.entry), "reversing a dismissal restores typing focus immediately");
        pump(350);
        assert!(ui.window.is_visible(), "cancelled exit must not hide a reopened panel");
        assert!(!ui.panel_motion.is_closing());
        assert_eq!((ui.window.width(), ui.window.height()), allocated);
        dismiss_panel(&ui);
        // Frame-clock callbacks can be delayed by the compositor or a busy build.
        for _ in 0..20 {
            if !ui.window.is_visible() { break; }
            pump(100);
        }
        assert!(!ui.window.is_visible());
        ui.window.present();
        reveal_panel(&ui);
        assert!(search_focus::is_search_focus(gtk::prelude::RootExt::focus(&ui.window).as_ref(), &ui.entry), "a hidden panel opens with the search field focused");
        pump(200);
        settings.set_gtk_enable_animations(false);
        ui.window.present();
        reveal_panel(&ui);
        dismiss_panel(&ui);
        assert!(!ui.window.is_visible(), "reduced motion hides immediately");
        assert!(parsing_errors.borrow().is_empty(), "GTK CSS errors: {:?}", parsing_errors.borrow());
        ui.window.destroy();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    #[allow(deprecated)]
    fn omarchy_coloring_updates_the_launcher_and_open_settings() {
        use appearance::{Accent, Appearance, Preferences};

        let directory = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", directory.path());
        feature_ui_tests::omarchy_fixture(&directory.path().join("omarchy"));
        isolate_private_bus(&directory.path().join("runtime"));
        for (key, leaf) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")] {
            std::env::set_var(key, directory.path().join(leaf));
        }
        gtk::init().expect("GTK display");
        let app = gtk::Application::builder().application_id("com.example.SnapxThemeTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();

        let current = directory.path().join(".local/state/omarchy/current");
        let active = current.join("theme");
        let stage = current.join("next-theme");
        let publish = |contents: &str| {
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::write(stage.join("colors.toml"), contents).unwrap();
            if active.exists() { std::fs::remove_dir_all(&active).unwrap(); }
            std::fs::rename(&stage, &active).unwrap();
        };
        let matte = r##"mode = "dark"
background = "#121212"
foreground = "#bebebe"
accent = "#e68e0d"
selection = "#2a2a2a"
"##;
        let tokyo = r##"mode = "dark"
background = "#1a1b26"
foreground = "#a9b1d6"
accent = "#7aa2f7"
selection = "#292e42"
"##;
        let flexoki = r##"mode = "light"
background = "#fffcf0"
foreground = "#100f0f"
accent = "#205ea6"
selection = "#cecdc3"
"##;
        publish(matte);

        let preferences = Preferences { accent: Accent::Black, ..Preferences::default() };
        settings_store::update(&paths::settings_file(), preferences.changes()).unwrap();
        let launcher = Launcher::new(Vec::new(), None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(), Default::default(), None);
        let supervisor = Rc::new(index_supervisor::Supervisor::new(
            snapx_program(), paths::settings_file(), paths::default_index(), index_log,
        ));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        ui.state.borrow_mut().search_off = true;
        let launcher_text = || ui.entry.style_context().color();

        let open_theme_settings = || {
            settings_ui::show_page(&ui, "theme");
            pump(150);
            SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap())
        };
        let dialog = open_theme_settings();
        let content = dialog.child().unwrap();
        let mode = find_in(&content, &|widget| widget.widget_name() == "theme-mode")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        let preview = find_class(&content, "theme-preview-panel").unwrap();
        let accent = find_in(&content, &|widget| widget.widget_name() == "theme-accent")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        let accent_option = accent.selected_item().unwrap().downcast::<gtk::StringObject>().unwrap();
        assert_eq!(accent_option.string(), localization::tr("black"));
        let fixed = launcher_text();
        mode.set_selected(Appearance::Omarchy.index());
        let mode_option = mode.selected_item().unwrap().downcast::<gtk::StringObject>().unwrap();
        assert_eq!(mode_option.string(), localization::tr("theme_omarchy"));
        pump(150);
        assert_eq!(preview.style_context().color(), gtk::gdk::RGBA::parse("#bebebe").unwrap());
        assert_ne!(launcher_text(), fixed);
        assert_eq!(launcher_text(), preview.style_context().color());
        assert_eq!(dialog.style_context().color(), launcher_text());
        assert_eq!(Preferences::from_settings(&read_settings()), preferences);
        publish(tokyo);
        for _ in 0..20 {
            pump(50);
            if launcher_text() == gtk::gdk::RGBA::parse("#a9b1d6").unwrap() { break; }
        }
        assert_eq!(launcher_text(), gtk::gdk::RGBA::parse("#a9b1d6").unwrap());
        assert_eq!(dialog.style_context().color(), launcher_text());
        assert_eq!(Preferences::from_settings(&read_settings()), preferences);
        publish(matte);
        mode.set_selected(Appearance::Dark.index());
        assert_eq!(accent.selected(), Accent::Black.index());
        mode.set_selected(Appearance::Omarchy.index());
        find_button_by_label(&content, localization::tr("save")).unwrap().emit_clicked();
        pump(150);
        assert_eq!(launcher_text(), gtk::gdk::RGBA::parse("#bebebe").unwrap());
        assert_eq!(Preferences::from_settings(&read_settings()).accent, Accent::Black);

        let dialog = open_theme_settings();
        let content = dialog.child().unwrap();
        let preview = find_class(&content, "theme-preview-panel").unwrap();
        let status = find_in(&content, &|widget| widget.widget_name() == "theme-omarchy-status").unwrap();
        for (palette, text, light) in [(tokyo, "#a9b1d6", false), (flexoki, "#100f0f", true)] {
            publish(palette);
            for _ in 0..20 {
                pump(50);
                if launcher_text() == gtk::gdk::RGBA::parse(text).unwrap()
                    && preview.style_context().color() == gtk::gdk::RGBA::parse(text).unwrap()
                {
                    break;
                }
            }
            assert_eq!(launcher_text(), gtk::gdk::RGBA::parse(text).unwrap());
            assert_eq!(preview.style_context().color(), launcher_text());
            assert_eq!(ui.window.has_css_class("appearance-light"), light);
            assert!(!status.is_visible());
        }
        std::fs::write(active.join("colors.toml"), "background = false").unwrap();
        for _ in 0..20 {
            pump(50);
            if status.is_visible() { break; }
        }
        assert!(status.is_visible());
        assert!(ui.window.has_css_class("accent-black"));
        assert_eq!(Preferences::from_settings(&read_settings()).mode, Appearance::Omarchy);
        publish(flexoki);
        for _ in 0..20 {
            pump(50);
            if !status.is_visible() { break; }
        }
        assert!(ui.window.has_css_class("appearance-light"));
        let saved_color = launcher_text();
        let mode = find_in(&content, &|widget| widget.widget_name() == "theme-mode")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        mode.set_selected(Appearance::Dark.index());
        pump(100);
        let draft_color = launcher_text();
        assert_ne!(draft_color, saved_color);
        assert_eq!(dialog.style_context().color(), draft_color);
        let respond_to_cancel = |response| {
            dialog.close();
            pump(50);
            let confirm = gtk::Window::list_toplevels().into_iter()
                .filter_map(|window| window.downcast::<gtk::MessageDialog>().ok())
                .find(|window| window.is_visible() && window.transient_for().as_ref() == Some(&dialog))
                .expect("discard confirmation");
            confirm.response(response);
            pump(100);
        };
        respond_to_cancel(gtk::ResponseType::Cancel);
        assert!(dialog.is_visible());
        assert_eq!(launcher_text(), draft_color);
        respond_to_cancel(gtk::ResponseType::Reject);
        assert!(!dialog.is_visible());
        assert_eq!(Preferences::from_settings(&read_settings()).mode, Appearance::Omarchy);
        assert_eq!(launcher_text(), saved_color);
        assert!(ui.window.has_css_class("appearance-light"));

        let reopened = open_theme_settings();
        assert_eq!(reopened.style_context().color(), launcher_text());
        let content = reopened.child().unwrap();
        let mode = find_in(&content, &|widget| widget.widget_name() == "theme-mode")
            .unwrap().downcast::<gtk::DropDown>().unwrap();
        assert_eq!(mode.selected(), Appearance::Omarchy.index());
        ui.window.destroy();
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    #[allow(deprecated)]
    fn every_settings_page_and_search_panel_use_opaque_tint_without_blur() {
        use appearance::{Accent, Appearance, MAX_TRANSPARENCY};

        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        let active = home.path().join(".local/state/omarchy/current/theme");
        std::fs::create_dir_all(&active).unwrap();
        std::fs::write(active.join("colors.toml"),
            "mode = \"dark\"\nbackground = \"#181825\"\nforeground = \"#cdd6f4\"\naccent = \"#cba6f7\"\n",
        ).unwrap();
        feature_ui_tests::with_ui(|ui, _| {
            assert!(!ui.backdrop_blur.get(), "this test exercises the no-blur fallback");
            ui.window.settings().set_gtk_enable_animations(false);
            reveal_panel(ui);
            settings_ui::show_page(ui, "theme");
            pump(150);
            let dialog = SETTINGS_WINDOW.with(|slot| slot.borrow().clone().unwrap());
            let content = dialog.child().unwrap();
            let pages = find_widget::<gtk::Stack>(&content).unwrap();
            let sidebar = find_class(&content, "snapx-settings-sidebar").and_downcast::<gtk::ListBox>().unwrap();
            let theme_page = pages.visible_child().unwrap();
            let mode = find_in(&theme_page, &|widget| widget.widget_name() == "theme-mode")
                .and_downcast::<gtk::DropDown>().unwrap();
            let accent = find_in(&theme_page, &|widget| widget.widget_name() == "theme-accent")
                .and_downcast::<gtk::DropDown>().unwrap();
            let transparency = find_widget::<gtk::Scale>(&theme_page).unwrap();
            let glass = find_in(&theme_page, &|widget| widget.widget_name() == "theme-glass-strength")
                .and_downcast::<gtk::Scale>().unwrap();
            let hint = find_in(&theme_page, &|widget| widget.widget_name() == "theme-blur-hint").unwrap();
            assert!(hint.is_visible());
            assert!(!transparency.is_sensitive());
            glass.set_value(0.0);
            assert_eq!(ui.theme_draft.borrow().as_ref().unwrap().upgrade().unwrap().draft().glass_strength, 0);
            glass.set_value(100.0);

            let falls_back_to_opaque = |window: &gtk::Window| {
                let texture = render_widget(window, window.upcast_ref());
                let pixels = image::load_from_memory(texture.save_to_png_bytes().as_ref()).unwrap().into_rgba8();
                let (width, height) = pixels.dimensions();
                for (x, y) in [(width / 2, height / 6), (width / 3, height / 2), (width * 3 / 4, height * 4 / 5)] {
                    assert_eq!(pixels.get_pixel(x, y)[3], 255, "background can bleed through at {x},{y}");
                }
            };

            for (appearance, name) in [
                (Appearance::Dark, "dark"), (Appearance::Light, "light"),
                (Appearance::System, "system"), (Appearance::Omarchy, "omarchy"),
            ] {
                mode.set_selected(appearance.index());
                transparency.set_value(f64::from(MAX_TRANSPARENCY));
                for index in 0..pages.pages().n_items() {
                    let row = sidebar.row_at_index(index as i32).unwrap();
                    let page_name = row.widget_name();
                    sidebar.select_row(Some(&row));
                    pump(40);
                    assert_eq!(pages.visible_child_name().as_ref(), Some(&page_name));
                    assert!(pages.visible_child().unwrap().is_mapped());
                    assert_eq!(dialog.style_context().color(), ui.entry.style_context().color());
                    falls_back_to_opaque(&dialog);
                    capture_widget(&dialog, dialog.upcast_ref(), &format!("settings-{name}-{page_name}.png"));
                }
                assert!(sidebar.row_at_index(pages.pages().n_items() as i32).is_none());
                for filter in Filter::ALL {
                    apply_filter(ui, filter);
                    pump(30);
                    assert_eq!(ui.state.borrow().filter, filter);
                    falls_back_to_opaque(ui.window.upcast_ref());
                }
            }

            mode.set_selected(Appearance::Dark.index());
            for option in Accent::ALL {
                accent.set_selected(option.index());
                assert!(ui.window.has_css_class(option.class()));
            }
            for value in 0..=MAX_TRANSPARENCY {
                transparency.set_value(f64::from(value));
                let draft = ui.theme_draft.borrow().as_ref().unwrap().upgrade().unwrap();
                assert_eq!(draft.draft().transparency, value);
            }
            assert_eq!(appearance::Preferences::from_settings(&read_settings()), appearance::Preferences::default());
            dialog.destroy();
        });
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    #[allow(deprecated)]
    fn accent_preview_renders_each_selected_color() {
        use appearance::{Accent, Preferences};
        let directory = tempfile::tempdir().unwrap();
        isolate_private_bus(&directory.path().join("runtime"));
        gtk::init().expect("GTK display");
        install_css();
        let window = gtk::Window::new();
        window.set_default_size(480, 360);
        let page = settings_theme::build(Preferences::default(), typography::Typography::from_settings(&Value::Null));
        let widget = page.root.upcast::<gtk::Widget>();
        window.set_child(Some(&widget));
        window.present();
        let preview = find_class(&widget, "theme-preview-panel").unwrap();
        let icon = find_class(&preview, "preview-example-icon").unwrap();
        let mut colors = std::collections::HashSet::new();
        for (accent, name) in [
            (Accent::Amber, "amber"), (Accent::Blue, "blue"),
            (Accent::Green, "green"), (Accent::Purple, "purple"),
            (Accent::Black, "black"), (Accent::Custom, "custom"),
        ] {
            let preferences = Preferences { accent, custom: appearance::Color([255, 90, 130]), transparency: 25, glass_strength: 100, ..Preferences::default() };
            let palette = theme::Palette::new(false, preferences, true, None);
            THEME_PROVIDER.with(|provider| provider.load_from_data(&theme::stylesheet(&palette, true)));
            pump(100);
            let expected = icon.style_context().lookup_color("sx_field_accent").unwrap();
            assert_eq!(icon.style_context().color(), expected, "{name}");
            let button = icon.style_context().lookup_color("sx_button").unwrap().to_string();
            assert!(colors.insert(button), "preview button repeats color for {name}");
            capture_widget(&window, &preview, &format!("accent-preview-{name}.png"));
        }
        window.destroy();
    }

    #[test]
    #[ignore = "requires GTK display; run alone on a private D-Bus session"]
    #[allow(deprecated)]
    fn range_controls_and_dropdowns_render_the_snapx_palette() {
        use appearance::{Accent, Appearance, Preferences};

        let directory = tempfile::tempdir().unwrap();
        isolate_private_bus(&directory.path().join("runtime"));
        gtk::init().expect("GTK display");
        install_css();
        let window = gtk::Window::new();
        window.set_default_size(480, 360);
        let page = settings_theme::build(Preferences::default(), typography::Typography::from_settings(&Value::Null));
        let widget = page.root.upcast::<gtk::Widget>();
        window.set_child(Some(&widget));
        window.present();
        let scale = find_widget::<gtk::Scale>(&widget).unwrap();
        let dropdown = find_widget::<gtk::DropDown>(&widget).unwrap();
        let popup = find_widget::<gtk::Popover>(dropdown.upcast_ref()).unwrap();
        let errors = Rc::new(RefCell::new(Vec::new()));
        THEME_PROVIDER.with(|provider| {
            let errors = errors.clone();
            provider.connect_parsing_error(move |_, _, error| errors.borrow_mut().push(error.to_string()));
        });
        let omarchy = omarchy_colors::Colors {
            light: false,
            background: appearance::Color([18; 3]),
            foreground: appearance::Color([190; 3]),
            accent: appearance::Color::parse("#e68e0d"),
            muted: appearance::Color::parse("#333333"),
            selection: appearance::Color::parse("#2a2a2a"),
            dark_background: None,
            darker_background: None,
            lighter_background: appearance::Color::parse("#1e1e1e"),
            success: None,
            error: None,
        };
        let assert_colors = |widget: &gtk::Widget, roles: &[&str]| {
            let texture = render_widget(&window, widget);
            let pixels = image::load_from_memory(texture.save_to_png_bytes().as_ref()).unwrap().to_rgb8();
            for &role in roles {
                let color = widget.style_context().lookup_color(role).unwrap();
                let rgb = [color.red(), color.green(), color.blue()].map(|c| (c * 255.0).round() as u8);
                let matching = pixels.pixels().filter(|pixel| {
                    pixel.0.iter().zip(rgb).all(|(actual, expected)| actual.abs_diff(expected) <= 2)
                }).count();
                assert!(matching > 8, "{role} {rgb:?} appears in only {matching} pixels on {}", widget.widget_name());
            }
        };
        for (mode, accent, colors, filename) in [
            (Appearance::Dark, Accent::Amber, None, "snapx-controls-dark.png"),
            (Appearance::Light, Accent::Black, None, "snapx-controls-light.png"),
            (Appearance::Omarchy, Accent::Amber, Some(omarchy), "snapx-controls-omarchy.png"),
        ] {
            let preferences = Preferences { mode, accent, ..Preferences::default() };
            let palette = theme::Palette::new(mode == Appearance::Light, preferences, false, colors);
            THEME_PROVIDER.with(|provider| provider.load_from_data(&theme::stylesheet(&palette, false)));
            pump(150);
            capture(&window, filename);
            assert_colors(scale.upcast_ref(), &["sx_control_track", "sx_control_fill", "sx_control_thumb"]);
            popup.popup();
            pump(180);
            capture_widget(&window, popup.upcast_ref(), &filename.replace(".png", "-dropdown.png"));
            assert_colors(popup.upcast_ref(), &["sx_field", "sx_control_selection"]);
            popup.popdown();
            pump(160);
        }
        assert!(errors.borrow().is_empty(), "GTK CSS errors: {:?}", errors.borrow());
        window.destroy();
    }

    fn find_button_by_label(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            if shortcuts::button_text(button).as_deref() == Some(label) { return Some(button.clone()); }
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_button_by_label(&current, label) { return Some(found); }
            child = current.next_sibling();
        }
        None
    }
}

#[cfg(test)]
mod preview_cache_tests {
    use super::*;

    #[test]
    fn cache_key_tracks_source_and_render_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pdf");
        std::fs::write(&source, b"first").unwrap();
        let path = source.to_str().unwrap();
        let first = preview_key_for(path, 1, "Hello");
        assert_eq!(first, preview_key_for(path, 1, "hello"));
        assert_ne!(first, preview_key_for(path, 2, "hello"));
        assert_ne!(first, preview_key_for(path, 1, "other"));
        std::fs::write(&source, b"changed content").unwrap();
        assert_ne!(first, preview_key_for(path, 1, "hello"));
    }

    #[test]
    fn publishing_keeps_a_complete_cached_file() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output.png");
        let cached = dir.path().join("cache.png");
        std::fs::write(&output, b"rendered").unwrap();
        assert_eq!(publish_preview(&output, &cached), cached);
        assert_eq!(std::fs::read(&cached).unwrap(), b"rendered");
        assert!(!output.exists());
    }
}

#[cfg(test)]
mod result_order_tests {
    use super::*;

    #[test]
    fn name_history_survives_reload_and_never_completes_removed_or_excluded_targets() {
        let dir=tempfile::tempdir().unwrap(); let root=dir.path();
        let folder=root.join("Finance Records"); let file=root.join("Financial Report.pdf");
        std::fs::create_dir(&folder).unwrap(); std::fs::write(&file, "hello").unwrap();
        let scope=snapx::protocol::SearchScope{roots:vec![root.to_str().unwrap().into()],..Default::default()};
        let idx=snapx_app::quick::name_search::Index::build(&scope);
        let rows:Vec<_>=idx.search("fin",8).into_iter().filter_map(|hit|search_controller::browse_row(browse::Entry{path:hit.path,directory:hit.directory})).collect();
        let mut history=snapx_app::quick::history::History::default();
        history.record_recent("folder",folder.to_str().unwrap(),Value::Null);
        let history_file=root.join("history.json"); history.save(&history_file).unwrap();
        let history=snapx_app::quick::history::History::load(&history_file);
        assert_eq!(name_history_completion(&history,"fin",&rows,&scope).as_deref(),Some("Finance Records"));
        let excluded=snapx::protocol::SearchScope{skipped:vec![folder.to_str().unwrap().into()],..scope.clone()};
        assert!(name_history_completion(&history,"fin",&rows,&excluded).is_none());
        assert!(name_history_completion(&history,"fin",&rows,&Default::default()).is_none());
        std::fs::remove_dir(&folder).unwrap();
        assert!(name_history_completion(&history,"fin",&rows,&scope).is_none());
    }

    #[test]
    fn folder_recents_are_actionable_only_in_current_scope() {
        let dir=tempfile::tempdir().unwrap(); let root=dir.path();
        let folder=root.join("Reports"); std::fs::create_dir(&folder).unwrap();
        let launcher=Launcher::new(Vec::new(),None,snapx_app::quick::snippets::Snippets::load(&root.join("none")),Default::default(),Default::default(),None);
        let mut history=snapx_app::quick::history::History::default(); history.record_recent("folder",folder.to_str().unwrap(),Value::Null);
        let settings=serde_json::json!({"roots":[root],"excluded_folders":[],"excluded_types":[]});
        let rows=recent_rows_in_settings(&history,&launcher,Filter::All,None,&settings);
        assert_eq!(rows.len(),1); assert!(matches!(&rows[0].target,Target::File(hit) if hit.kind=="folder" && hit.segment=="fuzzy_name"));
        let settings=serde_json::json!({"roots":[root],"excluded_folders":[folder]});
        assert!(recent_rows_in_settings(&history,&launcher,Filter::All,None,&settings).is_empty());
        assert!(recent_rows_in_settings(&history,&launcher,Filter::Docs,None,&settings).is_empty());
    }

    #[test]
    fn name_file_recents_respect_scope_and_symlink_replacement() {
        use std::os::unix::fs::symlink;
        let dir=tempfile::tempdir().unwrap(); let root=dir.path(); let outside=tempfile::tempdir().unwrap();
        std::fs::create_dir(root.join("docs")).unwrap(); std::fs::write(root.join("docs/report.pdf"),b"x").unwrap();
        std::fs::write(outside.path().join("report.pdf"),b"outside").unwrap();
        let path=root.join("docs/report.pdf");
        let launcher=Launcher::new(Vec::new(),None,snapx_app::quick::snippets::Snippets::load(&root.join("none")),Default::default(),Default::default(),None);
        let mut history=snapx_app::quick::history::History::default();
        history.record_recent("pdf",path.to_str().unwrap(),serde_json::json!({"name_lane":true}));
        let settings=serde_json::json!({"roots":[root]});
        assert_eq!(recent_rows_in_settings(&history,&launcher,Filter::All,None,&settings).len(),1);
        let excluded=serde_json::json!({"roots":[root],"excluded_folders":[root.join("docs")]});
        assert!(recent_rows_in_settings(&history,&launcher,Filter::All,None,&excluded).is_empty());
        let excluded_type=serde_json::json!({"roots":[root],"excluded_types":["pdf"]});
        assert!(recent_rows_in_settings(&history,&launcher,Filter::All,None,&excluded_type).is_empty());
        std::fs::rename(root.join("docs"),root.join("moved")).unwrap(); symlink(outside.path(),root.join("docs")).unwrap();
        assert!(recent_rows_in_settings(&history,&launcher,Filter::All,None,&settings).is_empty());
    }

    #[test]
    fn name_lane_ranking_learns_the_activated_target_and_keeps_mode_isolation() {
        let folder=search_controller::browse_row(browse::Entry{path:"/tmp/finance".into(),directory:true}).unwrap();
        let file=search_controller::browse_row(browse::Entry{path:"/tmp/finance.pdf".into(),directory:false}).unwrap();
        let mut rows=vec![file.clone(),folder.clone()]; for row in &mut rows {row.group=Group::Name;}
        let mut history=snapx_app::quick::history::History::default();
        history.record_use("fin", "all", history_target(&folder.target).as_deref());
        rank_history_rows(&history,"fin",Filter::All,&mut rows);
        assert_eq!(rows[0].title,"finance");
        rows.reverse(); rank_history_rows(&history,"fin",Filter::Docs,&mut rows);
        assert_eq!(rows[0].title,"finance.pdf");
    }

    #[test]
    fn recent_rows_filter_types_keep_open_order_and_skip_deleted_files() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("movie.mp4");
        let image = dir.path().join("picture.png");
        let screenshot = dir.path().join("screen.png");
        for path in [&video, &image, &screenshot] { std::fs::write(path, b"fixture").unwrap(); }
        let launcher = Launcher::new(Vec::new(), None, snapx_app::quick::snippets::Snippets::load(&dir.path().join("none")), Default::default(), Default::default(), None);
        let mut history = snapx_app::quick::history::History::default();
        history.record_recent("video", video.to_str().unwrap(), Value::Null);
        history.recents[0].at = 100;
        history.record_recent("image", image.to_str().unwrap(), Value::Null);
        history.recents[0].at = 200;
        history.record_recent("screenshot", screenshot.to_str().unwrap(), Value::Null);
        history.recents[0].at = 300;
        let images = recent_rows(&history, &launcher, Filter::Images);
        assert_eq!(images.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["screen.png", "picture.png"]);
        assert!(images.iter().all(|row| row.group == Group::Recent));
        assert_eq!(recent_rows(&history, &launcher, Filter::Video)[0].title, "movie.mp4");
        assert!(recent_rows(&history, &launcher, Filter::Audio).is_empty());
        std::fs::remove_file(&image).unwrap();
        assert_eq!(recent_rows(&history, &launcher, Filter::All).len(), 2);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn empty_category_shows_recent_files_and_typing_clears_them() {
        gtk::init().expect("GTK display");
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("movie.mp4");
        let image = dir.path().join("picture.png");
        std::fs::write(&video, b"fixture").unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([32, 64, 96, 255])).save(&image).unwrap();
        let launcher = Launcher::new(Vec::new(), None, snapx_app::quick::snippets::Snippets::load(&dir.path().join("none")), Default::default(), Default::default(), None);
        let app = gtk::Application::builder().application_id("com.example.SnapxRecentsTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        {
            let mut history = ui.history.borrow_mut();
            *history = snapx_app::quick::history::History::default();
            history.record_recent("video", video.to_str().unwrap(), Value::Null);
            history.record_recent("image", image.to_str().unwrap(), Value::Null);
        }
        apply_filter(&ui, Filter::Video);
        assert_eq!(ui.state.borrow().rows.len(), 1);
        assert_eq!(ui.state.borrow().rows[0].title, "movie.mp4");
        assert_eq!(ui.body.visible_child_name().as_deref(), Some("results"));
        apply_filter(&ui, Filter::Images);
        assert_eq!(ui.state.borrow().rows[0].title, "picture.png");
        ui.entry.set_text("unmatched-typed-query");
        assert!(!ui.state.borrow().rows.iter().any(|row| row.group == Group::Recent));
        ui.entry.set_text("");
        assert_eq!(ui.state.borrow().rows[0].title, "picture.png");
        ui.window.close();
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn document_extension_menu_updates_results_and_survives_tab_switches() {
        gtk::init().expect("GTK display");
        let dir = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(Vec::new(), None, snapx_app::quick::snippets::Snippets::load(&dir.path().join("none")), Default::default(), Default::default(), None);
        let app = gtk::Application::builder().application_id("com.example.SnapxDocumentFilterTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        *ui.history.borrow_mut() = snapx_app::quick::history::History::default();
        for (name, kind) in [("report.pdf", "pdf"), ("report.docx", "doc")] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"fixture").unwrap();
            ui.history.borrow_mut().record_recent(kind, path.to_str().unwrap(), Value::Null);
        }
        fn find_check(widget: &gtk::Widget, label: &str) -> Option<gtk::CheckButton> {
            if let Ok(check) = widget.clone().downcast::<gtk::CheckButton>() {
                if check.label().as_deref() == Some(label) { return Some(check); }
            }
            let mut child = widget.first_child();
            while let Some(item) = child {
                if let Some(check) = find_check(&item, label) { return Some(check); }
                child = item.next_sibling();
            }
            None
        }
        apply_filter(&ui, Filter::Docs);
        assert!(ui.document_menu.property::<bool>("visible"));
        let search_row = ui.entry.parent().and_then(|parent| parent.parent()).unwrap();
        assert_eq!(ui.document_menu.parent().as_ref(), Some(&search_row));
        let menu_contents = ui.document_menu.child().unwrap();
        let icon = menu_contents.first_child().unwrap().downcast::<gtk::DrawingArea>().unwrap();
        assert_eq!((icon.content_width(), icon.content_height()), (16, 16));
        assert_eq!(ui.document_menu_label.text(), "All indexed extensions");
        set_document_facets(&ui,vec!["pdf".into(),"docx".into()]);
        assert_eq!(ui.state.borrow().rows.len(), 2);
        let popover = ui.document_menu.popover().unwrap();
        let pdf = find_check(popover.upcast_ref(), ".pdf").unwrap();
        let docx = find_check(popover.upcast_ref(), ".docx").unwrap();
        assert!(find_check(popover.upcast_ref(), ".xlsx").is_none());
        assert!(pdf.property::<bool>("visible") && docx.property::<bool>("visible"));
        pdf.set_active(true);
        assert_eq!(ui.document_menu_label.text(), "1 file type selected");
        assert_eq!(ui.document_menu_label.tooltip_text().as_deref(), Some(".pdf"));
        assert!(docx.property::<bool>("visible"), "other matching types remain selectable");
        assert_eq!(ui.state.borrow().rows.len(), 1);
        assert_eq!(ui.state.borrow().rows[0].title, "report.pdf");
        docx.set_active(true);
        assert_eq!(ui.document_menu_label.text(), "2 file types selected");
        assert_eq!(ui.document_menu_label.tooltip_text().as_deref(), Some(".docx, .pdf"));
        assert_eq!(ui.state.borrow().rows.len(), 2);
        apply_filter(&ui, Filter::Images);
        assert!(ui.document_menu.property::<bool>("visible"));
        assert!(ui.document_menu.is_sensitive());
        apply_filter(&ui, Filter::Docs);
        assert_eq!(ui.state.borrow().rows.len(), 2);
        pdf.set_active(false);
        assert_eq!(ui.state.borrow().rows[0].title, "report.docx");
        docx.set_active(false);
        assert_eq!(ui.state.borrow().rows.len(), 2);
        set_document_facets(&ui, vec!["docx".into()]);
        assert!(!pdf.property::<bool>("visible"));
        assert!(docx.property::<bool>("visible"));
        set_document_facets(&ui, vec![]);
        assert!(ui.document_empty_extensions.property::<bool>("visible"));
        ui.entry.set_text("3+3");
        assert!(!ui.state.borrow().exclusive);
        assert!(ui.state.borrow().quick_rows.is_empty());
        ui.entry.set_text("docker ps");
        assert!(ui.state.borrow().quick_rows.is_empty());
        ui.window.close();
    }

    #[test]
    fn document_recents_combine_kinds_and_filter_extensions_before_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(Vec::new(), None, snapx_app::quick::snippets::Snippets::load(&dir.path().join("none")), Default::default(), Default::default(), None);
        let mut history = snapx_app::quick::history::History::default();
        for (name, kind) in [("report.PDF", "pdf"), ("slides.pptx", "doc"), ("budget.xlsx", "doc")] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"fixture").unwrap();
            history.record_recent(kind, path.to_str().unwrap(), Value::Null);
        }
        assert_eq!(recent_rows(&history, &launcher, Filter::Docs).len(), 3);
        let extensions = std::collections::HashSet::from(["pdf".to_string(), "xlsx".to_string()]);
        let rows = recent_rows_with_extensions(&history, &launcher, Filter::Docs, Some(&extensions));
        let names: std::collections::HashSet<_> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(names, std::collections::HashSet::from(["report.PDF", "budget.xlsx"]));
        assert_eq!(Filter::from_mode("pdf"), Some(Filter::Docs));
    }

    #[test]
    fn currency_preview_lists_provider_date_and_time_and_failure() {
        let details = currency_rate_details("Enter to copy the result", Some("2026-11-10 00:02:31 UTC"), Some(true));
        assert!(details.contains("• Date: 2026-11-10"));
        assert!(details.contains("• Time: 00:02:31 UTC"));
        assert!(details.contains("• Source: ExchangeRate-API"));
        assert!(!details.contains("Enter to copy"), "the copy hint stays in the row, not the preview");
        assert!(currency_rate_details("Enter to copy the result", Some("2026-11-10 00:02:31 UTC"), Some(false)).contains("Refresh failed"));
        assert!(currency_rate_details("Currency rates unavailable", None, None).contains("Currency rates unavailable"));
    }

    #[test]
    fn inferred_file_type_does_not_filter_other_results() {
        let hint = (Filter::All, vec!["image".to_string()]);
        assert!(search_kinds(Filter::All, &hint).is_none());
        assert_eq!(search_kinds(Filter::Docs, &hint), Some(vec!["doc".to_string(), "pdf".to_string()]));
    }

    #[test]
    fn reveal_selects_first_and_falls_back_to_parent_on_failure() {
        let opened = RefCell::new(Vec::new());
        reveal_with("/tmp/a b/report.pdf", |path| { assert_eq!(path, "/tmp/a b/report.pdf"); true }, |path| opened.borrow_mut().push(path.to_string()));
        assert!(opened.borrow().is_empty());
        reveal_with("/tmp/a b/report.pdf", |_| false, |path| opened.borrow_mut().push(path.to_string()));
        assert_eq!(&*opened.borrow(), &["/tmp/a b"]);
        reveal_with("report.pdf", |_| false, |path| opened.borrow_mut().push(path.to_string()));
        assert_eq!(opened.borrow().last().unwrap(), "report.pdf");
    }

    fn hit(path: &str, kind: &str, loc: f64) -> RowData {
        file_row(&serde_json::json!({"path": path, "kind": kind, "loc": loc})).unwrap()
    }



    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn clipboard_chip_lists_and_searches_saved_history() {
        gtk::init().expect("GTK display");
        let directory = tempfile::tempdir().unwrap();
        let mut store = snapx_app::quick::clipboard::ClipboardStore::open(&directory.path().join("clipboard.sqlite"), 50).unwrap();
        store.record("a copied line").unwrap();
        let launcher = Launcher::new(
            Vec::new(),
            Some(store),
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let app = gtk::Application::builder().application_id("com.example.SnapxClipboardTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        let chip = ui.chips.borrow().iter().find(|(filter, _)| *filter == Filter::Clipboard).unwrap().1.clone();
        chip.emit_clicked();
        assert_eq!(ui.state.borrow().filter, Filter::Clipboard);
        assert_eq!(ui.entry.placeholder_text().as_deref(), Some("Search clipboard history…"));
        assert_eq!(ui.state.borrow().rows.len(), 1, "the empty query lists saved history");
        assert_eq!(ui.state.borrow().rows[0].title, "a copied line");
        ui.entry.set_text("copied");
        assert_eq!(ui.state.borrow().rows.len(), 1);
        ui.entry.set_text("missing");
        assert!(ui.state.borrow().rows.is_empty());
        ui.window.close();
    }


    fn find_widget<T: IsA<gtk::Widget> + Clone>(widget: &gtk::Widget) -> Option<T> {
        if let Some(found) = widget.downcast_ref::<T>() {
            return Some(found.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_widget::<T>(&current) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    fn find_settings_sidebar(widget: &gtk::Widget) -> Option<gtk::ListBox> {
        if widget.has_css_class("snapx-settings-sidebar") {
            return widget.downcast_ref::<gtk::ListBox>().cloned();
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_settings_sidebar(&current) { return Some(found); }
            child = current.next_sibling();
        }
        None
    }

    fn has_button_label(widget: &gtk::Widget, needle: &str) -> bool {
        if widget.downcast_ref::<gtk::Button>().and_then(shortcuts::button_text).is_some_and(|label| label.contains(needle)) {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if has_button_label(&current, needle) {
                return true;
            }
            child = current.next_sibling();
        }
        false
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn history_settings_tab_exists_and_offers_separate_clearing() {
        gtk::init().expect("GTK display");
        let directory = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(
            Vec::new(),
            Some(snapx_app::quick::clipboard::ClipboardStore::open(&directory.path().join("clipboard.sqlite"), 50).unwrap()),
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let app = gtk::Application::builder().application_id("com.example.SnapxClipboardSettingsTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        show_settings(&ui);
        let settings = SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().cloned()).expect("settings window");
        let stack = find_widget::<gtk::Stack>(settings.child().as_ref().expect("settings content")).expect("settings pages");
        let sidebar = find_settings_sidebar(settings.child().as_ref().unwrap()).expect("settings navigation");
        for name in ["general", "folders", "notes", "indexing", "code", "database", "search_engine", "history", "containers"] {
            let row = (0..).map_while(|index| sidebar.row_at_index(index))
                .find(|row| row.widget_name() == name)
                .unwrap_or_else(|| panic!("missing navigation row: {name}"));
            sidebar.select_row(Some(&row));
            assert_eq!(stack.visible_child_name().as_deref(), Some(name));
        }
        stack.set_visible_child_name("general");
        assert_eq!(sidebar.selected_row().unwrap().widget_name(), "general");
        let pages = stack.pages();
        let names: Vec<String> = (0..pages.n_items())
            .filter_map(|index| pages.item(index))
            .filter_map(|object| object.downcast::<gtk::StackPage>().ok())
            .map(|page| page.name().map(|name| name.to_string()).unwrap_or_default())
            .collect();
        assert!(names.iter().any(|name| name == "indexing"), "indexing tab: {names:?}");
        assert!(names.iter().any(|name| name == "history"), "history tab: {names:?}");
        assert!(names.iter().any(|name| name == "containers"), "containers tab: {names:?}");
        assert!(!names.iter().any(|name| name == "search"), "retired agent provider settings: {names:?}");
        assert!(!names.iter().any(|name| name == "models"), "retired dictation settings: {names:?}");
        assert!(has_button_label(settings.child().as_ref().expect("settings content"), "Clear clipboard history"),
            "the tab offers clipboard clearing without opening the launcher");
        assert!(has_button_label(settings.child().as_ref().expect("settings content"), "Clear search history"),
            "clipboard and search history need separate clear buttons");
        settings.close();
        ui.window.close();
    }


    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn container_preview_shows_metrics_and_metadata_without_a_placeholder_icon() {
        fn has_text(widget: &gtk::Widget, expected: &str) -> bool {
            if widget.downcast_ref::<gtk::Label>().is_some_and(|label| label.text().as_str() == expected) { return true; }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if has_text(&current, expected) { return true; }
                child = current.next_sibling();
            }
            false
        }
        gtk::init().expect("GTK display");
        let details = snapx_app::quick::containers::ContainerDetails {
            image: "nginx:latest".into(), status: "Up 2 hours".into(), ports: "8080->80/tcp".into(),
            cpu: "2.5%".into(), memory: "20MiB / 1GiB".into(), memory_percent: "2%".into(),
        };
        let preview = container_preview(&details, "abcdef0123456789");
        let widget = preview.upcast_ref::<gtk::Widget>();
        for value in ["CPU", "2.5%", "Memory", "20MiB / 1GiB", "Uptime", "Up 2 hours", "2%", "nginx:latest", "8080->80/tcp", "abcdef0123456789"] {
            assert!(has_text(widget, value), "missing {value}");
        }
        assert!(find_widget::<gtk::Image>(widget).is_none(), "no generic gear icon");
        let unavailable = container_preview(&Default::default(), "abcdef012345");
        assert!(has_text(unavailable.upcast_ref(), "Unavailable"));
        assert!(has_text(unavailable.upcast_ref(), "None published"));
    }

    #[test]
    fn code_filter_describes_its_search_kind() {
        assert_eq!(Filter::Code.label(), "Code");
        assert_eq!(Filter::Code.kinds(), Some(&["code"][..]));
    }

    #[test]
    fn clipboard_filter_is_a_history_mode_not_a_file_kind() {
        assert_eq!(Filter::Clipboard.label(), "Clipboard");
        assert_eq!(Filter::Clipboard.kinds(), None);
        assert!(Filter::ALL.contains(&Filter::Clipboard));
    }

    #[test]
    fn clearing_search_history_empties_memory_and_disk() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        let mut history = snapx_app::quick::history::History::default();
        history.record_use("invoice March", "all", Some("file"));
        history.record("where is the contract", "all");
        history.record_recent("pdf", "/tmp/invoice.pdf", Value::Null);
        history.save(&path).unwrap();
        assert_eq!(clear_search_history(&mut history, &path).unwrap(), 2);
        assert!(history.entries.is_empty(), "clearing must empty the live history");
        assert!(history.recents.is_empty(), "clearing must remove recent files");
        assert_eq!(history.preference("invoice March", "all", "file"), 0);
        assert!(snapx_app::quick::history::History::load(&path).entries.is_empty(), "clearing must empty the saved history");
        assert!(snapx_app::quick::history::History::load(&path).recents.is_empty());
        assert_eq!(snapx_app::quick::history::History::load(&path).preference("invoice March", "all", "file"), 0);
    }

    #[test]
    fn history_ranking_promotes_only_matching_targets_within_their_section() {
        let make_row = |group, id: &str| RowData {
            group, other_match: false, kind: "omarchy".into(), icon: String::new(),
            title: id.into(), subtitle: String::new(), badge: String::new(),
            target: Target::Quick(Action::OmarchyMenu { id: id.into(), fingerprint: "old".into() }),
        };
        let mut rows = vec![make_row(Group::Quick, "firmware"), make_row(Group::Quick, "os"), make_row(Group::Apps, "other")];
        let mut history = snapx_app::quick::history::History::default();
        history.record_use("update", "all", history_target(&rows[1].target).as_deref());
        history.record_use("update", "all", history_target(&rows[2].target).as_deref());
        rank_history_rows(&history, "updte", Filter::All, &mut rows);
        assert_eq!(rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["os", "firmware", "other"]);
    }

    #[test]
    fn history_completion_only_accepts_tab_at_end_without_selection_or_shortcut_modifiers() {
        use gtk::gdk::{Key, ModifierType as M};
        assert!(accepts_history_completion(Key::Tab, M::empty(), 3, 3, false));
        assert!(accepts_history_completion(Key::Tab, M::LOCK_MASK, 3, 3, false));
        assert!(!accepts_history_completion(Key::Tab, M::SHIFT_MASK, 3, 3, false));
        assert!(!accepts_history_completion(Key::Tab, M::CONTROL_MASK, 3, 3, false));
        assert!(!accepts_history_completion(Key::Tab, M::empty(), 2, 3, false));
        assert!(!accepts_history_completion(Key::Tab, M::empty(), 3, 3, true));
        assert!(!accepts_history_completion(Key::Return, M::empty(), 3, 3, false));
        assert!(!accepts_history_completion(Key::Tab, M::empty(), -1, 3, false));
        assert!(!accepts_history_completion(Key::Right, M::empty(), 3, 3, false));
    }

    #[test]
    fn modified_tab_cycles_categories_and_wraps_without_hijacking_arrows() {
        use gtk::gdk::{Key, ModifierType as M};
        assert_eq!(filter_navigation(Key::Tab,M::SHIFT_MASK),Some(1));
        assert_eq!(filter_navigation(Key::ISO_Left_Tab,M::SHIFT_MASK),Some(1));
        assert_eq!(filter_navigation(Key::ISO_Left_Tab,M::empty()),Some(1));
        assert_eq!(filter_navigation(Key::Tab,M::CONTROL_MASK),Some(-1));
        assert_eq!(filter_navigation(Key::Tab,M::SHIFT_MASK|M::LOCK_MASK),Some(1));
        assert_eq!(filter_navigation(Key::Tab,M::SHIFT_MASK|M::CONTROL_MASK),None);
        assert_eq!(filter_navigation(Key::Right,M::empty()),None);
        assert_eq!(filter_navigation(Key::Left,M::empty()),None);
        assert_eq!(filter_navigation(Key::Right,M::CONTROL_MASK),None);
        assert_eq!(filter_navigation(Key::Right,M::SHIFT_MASK),None);
        assert_eq!(filter_navigation(Key::Tab,M::empty()),None);
        assert_eq!(cycle_filter(Filter::All,1),Filter::Folders);
        assert_eq!(cycle_filter(Filter::Folders,1),Filter::Apps);
        assert_eq!(cycle_filter(Filter::All,-1),Filter::History);
        assert_eq!(cycle_filter(Filter::History,1),Filter::All);
        assert_eq!(kind_title("folder","/tmp/project.pdf"),"Folder");
    }

    #[test]
    fn history_recovers_a_live_omarchy_action_for_a_typo() {
        let entries = snapx_app::quick::omarchy::catalog(r#"{"system":{"label":"System"},"system.update":{"label":"Omarchy","aliases":["update"],"action":"echo update"},"firmware":{"label":"Firmware","aliases":["update"],"action":"echo firmware"}}"#, None).unwrap();
        let os = entries.iter().find(|entry| entry.id == "system.update").unwrap();
        let target = Target::Quick(Action::OmarchyMenu { id: os.id.clone(), fingerprint: os.fingerprint.clone() });
        let mut history = snapx_app::quick::history::History::default();
        history.record_use("update", "all", history_target(&target).as_deref());
        let matches = omarchy_matches_with_history(&entries, "updte", Filter::All, &history);
        assert_eq!(matches.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["system.update"]);
        assert!(omarchy_matches_with_history(&[], "updte", Filter::All, &history).is_empty());
        assert!(omarchy_matches_with_history(&entries, "updte", Filter::Apps, &history).is_empty());
    }

    #[test]
    fn omarchy_history_cannot_pollute_file_queries_or_unrelated_subjects() {
        let entries = snapx_app::quick::omarchy::catalog(r#"{"nightlight":{"label":"Nightlight"},"nightlight.off":{"label":"Nightlight Off","action":"unused"},"microsoft":{"label":"Microsoft","action":"unused"}}"#, None).unwrap();
        let mut history = snapx_app::quick::history::History::default();
        for query in ["photo of rice invoice", "صورة فاتورة رز", "rice invoice", "nightlight invoice"] {
            for entry in &entries {
                let target = Target::Quick(Action::OmarchyMenu { id: entry.id.clone(), fingerprint: entry.fingerprint.clone() });
                history.record_use(query, "all", history_target(&target).as_deref());
            }
            assert!(omarchy_matches_with_history(&entries, query, Filter::All, &history).is_empty(), "{query}");
        }
        let matches = omarchy_matches_with_history(&entries, "how do I turn off nightlight", Filter::All, &history);
        assert_eq!(matches.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["nightlight.off"]);
        assert!(omarchy_matches_with_history(&entries, "nightlight off", Filter::Images, &history).is_empty());
    }

    #[test]
    fn apps_filter_is_a_dedicated_tab() {
        assert_eq!(Filter::Apps.label(), "Apps");
        assert_eq!(Filter::Apps.mode(), "apps");
        assert_eq!(Filter::from_mode("apps"), Some(Filter::Apps));
        assert!(Filter::ALL.contains(&Filter::Apps));
        assert_eq!(Filter::Apps.kinds(), None);
        assert_eq!(Group::Apps.title(), "APPS");
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn apps_chip_lists_installed_apps_and_searches_them() {
        gtk::init().expect("GTK display");
        let entry = |id: &str, name: &str| snapx_app::quick::apps::AppEntry {
            id: id.into(), name: name.into(), generic: String::new(), comment: String::new(),
            keywords: Vec::new(), exec: format!("{id} %U"), icon: String::new(), path: String::new(), settings_topics: Vec::new(), terminal: false,
        };
        let launcher = Launcher::new(
            vec![entry("firefox", "Firefox"), entry("gimp", "GIMP")],
            None,
            snapx_app::quick::snippets::Snippets::load(&PathBuf::from("/nonexistent/snapx-test/snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let app = gtk::Application::builder().application_id("com.example.SnapxAppsTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        let chip = ui.chips.borrow().iter().find(|(filter, _)| *filter == Filter::Apps).unwrap().1.clone();
        chip.emit_clicked();
        assert_eq!(ui.state.borrow().filter, Filter::Apps);
        assert_eq!(ui.entry.placeholder_text().as_deref(), Some("Search apps…"));
        assert_eq!(ui.state.borrow().rows.len(), 2, "the empty query lists every installed app");
        assert_eq!(ui.state.borrow().rows[0].group, Group::Apps);
        ui.entry.set_text("gimp");
        assert_eq!(ui.state.borrow().rows.len(), 1);
        assert_eq!(ui.state.borrow().rows[0].title, "GIMP");
        ui.window.close();
    }


    #[test]
    fn history_filter_is_a_query_history_mode() {
        assert_eq!(Filter::History.label(), "History");
        assert_eq!(Filter::History.kinds(), None);
        assert!(Filter::ALL.contains(&Filter::History));
        assert_eq!(Filter::from_mode("agent"), None);
        assert_eq!(Filter::from_mode("history"), None);
    }

    #[test]
    fn sections_preserve_interleaved_search_order() {
        let rows = vec![hit("a.pdf", "pdf", 1.0), hit("b.png", "image", 2.0), hit("c.pdf", "pdf", 3.0)];
        let runs = section_runs(&rows);
        assert_eq!(runs.iter().map(|(start, end, _)| (*start, *end)).collect::<Vec<_>>(), vec![(0, 1), (1, 2), (2, 3)]);
        assert!(runs[0].2 == Group::Document && runs[1].2 == Group::Image && runs[2].2 == Group::Document);
    }

    #[test]
    fn other_matches_keep_server_boundary_when_invalid_hits_are_skipped() {
        let rows = file_rows(&serde_json::json!({"strong": 2, "hits": [
            {"path": "a.pdf"}, {}, {"path": "b.png", "kind": "image"}
        ]}));
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].other_match);
        assert!(rows[1].other_match);
        let legacy = file_rows(&serde_json::json!({"hits": [{"path": "a.pdf"}]}));
        assert!(!legacy[0].other_match);
    }

    #[test]
    fn selection_identity_distinguishes_passages() {
        let Target::File(first) = hit("a.pdf", "pdf", 1.0).target else { unreachable!() };
        let Target::File(same) = hit("a.pdf", "pdf", 1.0).target else { unreachable!() };
        let Target::File(other) = hit("a.pdf", "pdf", 2.0).target else { unreachable!() };
        assert!(same_file_hit(&first, &same));
        assert!(!same_file_hit(&first, &other));
    }
}

#[cfg(test)]
mod similarity_display_tests {
    use super::*;

    #[test]
    fn shows_only_valid_raw_cosine() {
        assert_eq!(semantic_similarity(Some(0.9)).as_deref(), Some("Best semantic similarity: 90%"));
        assert_eq!(semantic_similarity(Some(-0.2)), None);
        assert_eq!(semantic_similarity(Some(1.001)).as_deref(), Some("Best semantic similarity: 100%"));
        assert_eq!(semantic_similarity(None), None);
        assert_eq!(semantic_similarity(Some(f64::NAN)), None);
        assert_eq!(semantic_similarity(Some(2.0)), None);
    }
}

#[cfg(test)]
mod image_metadata_tests {
    use super::*;
    #[test]
    fn image_details_include_dimensions() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/photo.jpg");
        let details = snapx::file_metadata::read(&path, "image").unwrap();
        assert_eq!(details.values.get("dimensions").map(String::as_str), Some("1024 × 768"));
    }
    #[test]
    fn exif_capture_and_cairo_gps_are_read_without_external_tools() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/image-exif-gps.jpg");
        let details = snapx::file_metadata::read(&path, "image").unwrap();
        assert_eq!(details.values.get("captured").map(String::as_str), Some("2020:01:02 03:04:05"));
        assert!((details.latitude.unwrap() - 30.0866667).abs() < 0.00001);
        assert!((details.longitude.unwrap() - 31.25).abs() < 0.00001);
    }
    #[test]
    fn missing_file_returns_error() {
        assert!(snapx::file_metadata::read(Path::new("/nonexistent/snapx-image.jpg"), "image").is_err());
    }
    #[test]
    fn stored_numeric_metadata_accepts_strings_and_numbers() {
        let info = serde_json::json!({"width":"1024","height":768,"invalid":"unknown"});
        assert_eq!(info_number(&info, "width"), Some(1024.0));
        assert_eq!(info_number(&info, "height"), Some(768.0));
        assert_eq!(info_number(&info, "invalid"), None);
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod timer_notification_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn timer_notification_uses_private_session_bus() {
        const CHILD: &str = "SNAPX_PRIVATE_TIMER_DBUS_TEST";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new("dbus-run-session")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "ui_tests::timer_notification_tests::timer_notification_uses_private_session_bus", "--nocapture"])
                .env(CHILD, "1").status().expect("dbus-run-session is required for this isolated test");
            assert!(status.success());
            return;
        }
        let xml = "<node><interface name='org.freedesktop.Notifications'><method name='Notify'><arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='as' direction='in'/><arg type='a{sv}' direction='in'/><arg type='i' direction='in'/><arg type='u' direction='out'/></method></interface></node>";
        let connection = gtk::gio::bus_get_sync(gtk::gio::BusType::Session, None::<&gtk::gio::Cancellable>).unwrap();
        let acquired = connection.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
            Some(&("org.freedesktop.Notifications", 0u32).to_variant()), None, gtk::gio::DBusCallFlags::NONE, 2000,
            None::<&gtk::gio::Cancellable>).unwrap();
        assert_eq!(acquired.child_get::<u32>(0), 1);
        let interface = gtk::gio::DBusNodeInfo::for_xml(xml).unwrap().lookup_interface("org.freedesktop.Notifications").unwrap();
        let received = Arc::new(Mutex::new(None));
        let captured = received.clone();
        let _registration = connection.register_object("/org/freedesktop/Notifications", &interface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                assert_eq!(method, "Notify");
                *captured.lock().unwrap() = Some((params.child_get::<String>(3), params.child_get::<String>(4)));
                invocation.return_value(Some(&(42u32,).to_variant()));
            }).build().unwrap();
        let now = std::time::Instant::now();
        let mut timer = snapx_app::quick::timer::Timer::default();
        let cancelled = timer.start("cancelled", 1, now - Duration::from_secs(2));
        timer.cancel("cancelled");
        assert!(!finish_timer_and_notify(&mut timer, "cancelled", cancelled, 1, now));
        let generation = timer.start("tea", 1, now - Duration::from_secs(2));
        assert!(finish_timer_and_notify(&mut timer, "tea", generation, 1, now));
        assert!(!finish_timer_and_notify(&mut timer, "tea", generation, 1, now));
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while received.lock().unwrap().is_none() && std::time::Instant::now() < deadline {
            while context.pending() { context.iteration(false); }
            std::thread::yield_now();
        }
        assert_eq!(*received.lock().unwrap(), Some(("Timer finished".into(), "Timer tea (1 seconds) has finished.".into())));
    }
}

#[cfg(test)]
mod clipboard_providers_tests {
    use super::*;

    fn provider(path: &str, texture: Option<&gtk::gdk::Texture>) -> gtk::gdk::ContentProvider {
        gtk::gdk::ContentProvider::new_union(&file_clipboard_providers(std::slice::from_ref(&path.to_string()), texture))
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn image_clipboard_carries_pixels_and_file_formats() {
        gtk::init().expect("GTK display");
        let photo = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/reference/photo.jpg");
        assert!(is_image_path(photo));
        let texture = image_texture(photo).expect("fixture photo decodes");
        let formats = provider(photo, Some(&texture)).formats();
        assert!(formats.contains_type(gtk::gdk::Texture::static_type()), "{formats}");
        for mime in ["text/uri-list", "x-special/gnome-copied-files", "text/plain;charset=utf-8"] {
            assert!(formats.contain_mime_type(mime), "{mime} missing from {formats}");
        }
    }

    #[test]
    fn non_image_files_do_not_offer_pixels() {
        for path in ["/tmp/report.pdf", "/tmp/report"] {
            assert!(!is_image_path(path));
        }
        let formats = provider(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"), None).formats();
        assert!(!formats.contains_type(gtk::gdk::Texture::static_type()), "{formats}");
        assert!(formats.contain_mime_type("text/uri-list"), "{formats}");
    }

    #[test]
    fn oversized_images_are_not_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.png");
        std::fs::File::create(&path).unwrap().set_len(65 * 1024 * 1024).unwrap();
        assert!(image_texture(path.to_str().unwrap()).is_none());
    }
}

#[cfg(test)]
mod chip_row_tests {
    use super::*;

    fn row(kind: &str) -> RowData {
        RowData {
            group: Group::Quick, other_match: false, kind: kind.into(), icon: String::new(), title: String::new(),
            subtitle: String::new(), badge: String::new(), target: Target::Quick(Action::None),
        }
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn file_chips_keep_command_queries_scoped_to_files() {
        gtk::init().expect("GTK display");
        let dir = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(Vec::new(), None, snapx_app::quick::snippets::Snippets::load(&dir.path().join("none")), Default::default(), Default::default(), None);
        let app = gtk::Application::builder().application_id("com.example.SnapxFileChipTest").build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(index_supervisor::Supervisor::new(snapx_program(), paths::settings_file(), paths::default_index(), index_log));
        let ui = build_ui(&app, Rc::new(launcher), WorkerSupervisor::from_index(supervisor.clone()));
        for filter in [Filter::Images, Filter::Docs, Filter::Notes, Filter::Audio, Filter::Video, Filter::Code] {
            apply_filter(&ui, filter);
            for query in ["photo of sea", "3+3", "docker ps", "cpu:", ":feeling joyful", "emoji recent", "/tmp/"] {
                ui.entry.set_text(query);
                let state = ui.state.borrow();
                assert!(state.quick_rows.is_empty(), "{filter:?}: {query}");
                assert!(!state.exclusive, "{filter:?}: {query}");
                assert!(!state.emoji_pending, "{filter:?}: {query}");
            }
        }
        apply_filter(&ui, Filter::All);
        ui.entry.set_text("3+3");
        assert!(ui.state.borrow().quick_rows.iter().any(|row| row.kind == "calc"));
        ui.window.close();
    }

    #[test]
    fn explicit_file_chips_exclude_all_quick_actions() {
        let rows = || vec![row("app"), row("install_app"), row("calc"), row("omarchy")];
        assert_eq!(quick_rows_under(rows(), Filter::All, false, false).len(), 4);
        for filter in [Filter::Images, Filter::Docs, Filter::Notes, Filter::Audio, Filter::Video, Filter::Code] {
            assert!(quick_rows_under(rows(), filter, false, false).is_empty(), "{filter:?}");
        }
        assert!(quick_rows_under(rows(), Filter::All, true, false).is_empty());
        assert!(quick_rows_under(rows(), Filter::Apps, false, false).iter().any(|row| row.kind == "app"));
        assert!(quick_rows_under(rows(), Filter::All, false, true).is_empty());
        let mut note = row("note");
        note.target = Target::Quick(Action::OpenNote { id: "test".into() });
        assert_eq!(quick_rows_under(vec![note], Filter::Notes, false, false).len(), 1);
    }
}

#[cfg(test)]
mod picture_paste_tests {
    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|mime| (*mime).to_string()).collect()
    }

    #[test]
    fn clipboard_text_becomes_one_bounded_query_line() {
        assert_eq!(clipboard_query("  hello\tworld\nsecond  line ").as_deref(), Some("hello world second line"));
        assert_eq!(clipboard_query(" \n\t "), None);
        let long = "ا".repeat(CLIPBOARD_QUERY_CHARS + 50);
        assert_eq!(clipboard_query(&long).unwrap().chars().count(), CLIPBOARD_QUERY_CHARS);
    }

    #[test]
    fn pictures_are_read_only_when_the_clipboard_offers_no_text() {
        // Copying an image from a browser: image and HTML, no plain text.
        assert!(picture_preferred(&types(&["image/png", "text/html"])));
        assert!(picture_preferred(&types(&["image/jpeg"])));
        // Copying text (or a file) must paste as it always did, even when an image rides along.
        assert!(!picture_preferred(&types(&["image/png", "text/plain"])));
        assert!(!picture_preferred(&types(&["image/png", "text/uri-list"])));
        assert!(!picture_preferred(&types(&["text/plain;charset=utf-8"])));
        // Formats the model can't read aren't worth a paste.
        assert!(!picture_preferred(&types(&["image/svg+xml"])));
        // A password manager's offer is never read, even with an image beside it.
        assert!(!picture_preferred(&types(&["image/png", "x-kde-passwordManagerHint"])));
        assert!(!picture_preferred(&types(&[])));
    }
}

#[cfg(test)]
mod note_link_tests {
    use super::*;

    fn hit(source: &str, path: &str) -> FileHit {
        FileHit {
            path: path.into(), kind: "note".into(), segment: "chunk".into(), segment_id: Some(1),
            loc: None, loc_end: None, excerpt: String::new(), phrase_match: None,
            info: serde_json::json!({"source": source, "title": "Kickoff",
                "note_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
            modified: None, size: None, focus: None, cosine: None, index_state: None, index_detail: None, content_searchable: None,
        }
    }

    #[test]
    fn notes_open_in_their_own_apps() {
        assert_eq!(note_open_uri(&hit("joplin", "joplin://notes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")).as_deref(),
                   Some("joplin://x-callback-url/openNote?id=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        assert_eq!(note_open_uri(&hit("obsidian", "/home/me/My Notes/Plan.md")).as_deref(),
                   Some("obsidian://open?path=%2Fhome%2Fme%2FMy%20Notes%2FPlan.md"));
        assert_eq!(note_open_uri(&hit("doc", "/tmp/a.md")), None);
    }
}


#[cfg(all(test, target_os = "linux"))]
mod preview_lifecycle_tests {
    use super::*;

    fn thread_count() -> usize {
        std::fs::read_dir("/proc/self/task").map(|entries| entries.count()).unwrap_or(0)
    }

    fn children() -> Vec<String> {
        let own = std::process::id().to_string();
        let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
        entries.flatten().filter_map(|entry| {
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let (_, rest) = stat.rsplit_once(") ")?;
            (rest.split_whitespace().nth(1) == Some(own.as_str())).then(|| {
                let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
                format!("{} {}", entry.file_name().to_string_lossy(), comm.trim())
            })
        }).collect()
    }

    fn pump(duration: Duration) {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + duration;
        while std::time::Instant::now() < deadline {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn fifty_rapid_selections_do_not_grow_processes_threads_or_temp_files() {
        feature_ui_tests::with_ui(|ui, root| {
            let video = root.join("clip.mp4");
            std::fs::write(&video, b"not a video").unwrap();
            let photo = root.join("photo.png");
            std::fs::write(&photo, b"not a png").unwrap();
            let rows: Vec<RowData> = (0..6).map(|index| {
                let (path, kind) = if index % 2 == 0 { (&video, "video") } else { (&photo, "image") };
                file_row(&serde_json::json!({"path": path, "kind": kind, "loc": index as f64})).unwrap()
            }).collect();
            {
                let mut state = ui.state.borrow_mut();
                state.rows = rows;
                state.selected = 0;
            }
            // First pass warms GTK, GLib and the fixed preview pool so their threads are not counted as growth.
            for index in 0..6 { select_index(&ui, index, false); }
            pump(Duration::from_millis(400));
            let threads = thread_count();
            let baseline = children();
            for round in 0..50 {
                select_index(&ui, round % 6, false);
                std::thread::sleep(Duration::from_millis(2));
            }
            // Settle: cancelled helpers are killed and reaped, and their temp outputs removed.
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                let settled = preview_cancel::own_temp_files().is_empty()
                    && !ui.state.borrow().preview_pending
                    && children().len() <= baseline.len();
                if settled { break; }
                assert!(std::time::Instant::now() < deadline, "previews did not settle: {:?}", children());
                pump(Duration::from_millis(25));
            }
            let after = children();
            assert!(thread_count() <= threads + 2, "selection changes must not grow the thread population");
            assert!(after.len() <= baseline.len(), "selection changes must not leave helper processes: {after:?}");
            assert!(preview_cancel::own_temp_files().is_empty(), "no stale preview temp files remain");
        });
    }
}

#[cfg(test)]
mod composition_root_tests {
    /// The binary entry is a module list plus `main`; the composition root holds the decisions.
    #[test]
    fn the_entry_stays_thin_and_owns_no_child_processes() {
        let entry = include_str!("../snapx-quick.rs");
        assert!(entry.lines().count() < 800, "snapx-quick.rs must stay under 800 lines");
        assert!(!entry.contains("Command::new"), "the binary entry must not spawn processes");
        assert!(!entry.contains(".spawn()"), "the binary entry must not spawn processes");
    }

    #[test]
    fn the_composition_root_is_readable_in_one_screen() {
        let app = include_str!("app.rs");
        let start = app.find("pub(super) fn run()").expect("composition root");
        let body = &app[start..];
        let end = body.find("\n}\n").expect("run body");
        assert!(body[..end].lines().count() < 70, "run() must stay one screen of decisions");
        assert!(app.contains("WorkerSupervisor::new"), "one owner for child processes");
    }
}
