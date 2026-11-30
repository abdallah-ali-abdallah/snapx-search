//! Opt-in native GUI acceptance driver for debug-isolated first-run validation.
//! It uses the real controller/widgets and produces native GTK render captures.

use super::*;
use snapx::paths;
use std::{fs, time::Instant};

thread_local! {
    static DRIVER: RefCell<Option<Driver>> = const { RefCell::new(None) };
}

struct Driver {
    wizard: Rc<Wizard>,
    phase: usize,
    entered: Instant,
    captured: Vec<usize>,
}

// The offline scenario exercises the complete edit/install/save/reopen flow
// without starting the optional inference server on hosts that cannot listen.
fn managed_decision() -> bool {
    std::env::var_os("SNAPX_SETUP_DRIVER").as_deref() != Some(std::ffi::OsStr::new("offline"))
}

pub(crate) fn register() {
    // Driver assertions run inside GLib trampolines that cannot unwind. Turn
    // any panic into a clean non-zero exit so macOS does not file a crash
    // report for a failed acceptance run.
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        eprintln!("setup-acceptance: PANIC at {location}: {info}");
        eprintln!("{}", std::backtrace::Backtrace::force_capture());
        std::process::exit(1);
    }));
    glib::timeout_add_local(Duration::from_millis(400), tick);
}

pub(super) fn attach(wizard: &Rc<Wizard>) {
    if std::env::var_os("SNAPX_SETUP_DRIVER").is_none() { return; }
    DRIVER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(driver) = slot.as_mut() { driver.wizard = wizard.clone(); }
        else { *slot = Some(Driver { wizard: wizard.clone(), phase: 0, entered: Instant::now(), captured: Vec::new() }); }
    });
}

fn capture_window(window: &gtk::Window, name: &str) -> Result<(), String> {
    let Some(root) = std::env::var_os("SNAPX_SETUP_CAPTURE_DIR") else { return Ok(()) };
    let dir = paths::expand(&root.to_string_lossy());
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let width = window.width().max(1) as f64;
    let height = window.height().max(1) as f64;
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width, height);
    let node = snapshot.to_node().ok_or_else(|| "setup page produced no render node".to_string())?;
    let native = window.native().ok_or_else(|| "setup page has no native surface".to_string())?;
    let renderer = native.renderer().ok_or_else(|| "setup page has no native GTK renderer".to_string())?;
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let path = dir.join(format!("{name}.png"));
    renderer.render_texture(&node, Some(&bounds)).save_to_png(&path).map_err(|e| e.to_string())?;
    eprintln!("setup-acceptance: captured {}", path.display());
    Ok(())
}

fn capture(wizard: &Wizard, name: &str) -> Result<(), String> {
    capture_window(&wizard.window, name)
}

fn fail(wizard: &Wizard, message: impl std::fmt::Display) -> ! {
    let detail = format!("setup-acceptance: FAILED at {}: {message}", PAGES[wizard.index.get()]);
    eprintln!("{detail}");
    // This runs inside a GLib trampoline, which cannot unwind: a panic aborts
    // the process and makes macOS file a crash report. Exit with a clear
    // non-zero status instead so a failed acceptance is just a failed run.
    std::process::exit(1);
}

fn advance(driver: &mut Driver) {
    driver.phase += 1;
    driver.entered = Instant::now();
}

fn dump_state(wizard: &Wizard) {
    eprintln!("setup-acceptance: window visible={} mapped={} allow_close={} status={:?}",
        wizard.window.is_visible(), wizard.window.is_mapped(), wizard.allow_close.get(), wizard.status.text());
    let runtime = snapx::launcher_runtime::decision_runtime::ManagedDecision::global().snapshot();
    eprintln!("setup-acceptance: runtime state={} error={:?} endpoint={:?}", runtime.state, runtime.error, runtime.endpoint);
    for line in runtime.log_tail.iter().rev().take(25).rev() {
        eprintln!("setup-acceptance: llama | {line}");
    }
    for job in wizard.jobs.borrow().iter() {
        let snapshot = job.snapshot();
        eprintln!("setup-acceptance: job {} {:?} {}/{} artifacts error={:?}",
            snapshot.display_name, snapshot.state, snapshot.completed_artifacts, snapshot.total_artifacts, snapshot.error);
    }
    eprintln!("setup-acceptance: tests={} terminal={} tests_started={}",
        wizard.tests.borrow().len(), wizard.terminal.get(), wizard.tests_started.get());
    for failure in wizard.failures.borrow().iter() {
        eprintln!("setup-acceptance: failure {failure}");
    }
}

const CUSTOM_ACCENT: &str = "#12ab90";

/// Exercise the displayed controls and the live GTK palette, including a
/// temporary invalid hex entry. The caller is responsible for Finish/Cancel.
pub(crate) fn exercise_appearance(window: &gtk::Window) {
    use crate::appearance::{Accent, Appearance};

    let widget = window.upcast_ref();
    let mode = descendant_by_name::<gtk::DropDown>(widget, "setup-theme-mode").unwrap();
    let accent = descendant_by_name::<gtk::DropDown>(widget, "setup-theme-accent").unwrap();
    let custom = descendant_by_name::<gtk::Entry>(widget, "setup-theme-custom").unwrap();
    let next = descendant_by_name::<gtk::Button>(widget, "setup-next").unwrap();
    let controller = CURRENT.with(|slot| slot.borrow().as_ref().unwrap().clone());
    mode.set_selected(Appearance::Light.index());
    let light = window.style_context().lookup_color("sx_surface").unwrap();
    mode.set_selected(Appearance::Dark.index());
    assert_ne!(light, window.style_context().lookup_color("sx_surface").unwrap(), "theme changes must repaint the wizard");
    accent.set_selected(Accent::Custom.index());
    custom.set_text("#ff5722");
    let orange = window.style_context().lookup_color("sx_button").unwrap();
    custom.set_text("not a color");
    if next.is_sensitive() { next.emit_clicked(); }
    assert_eq!(controller.index.get(), APPEARANCE, "a malformed custom accent cannot advance setup");
    custom.set_text("#12AB90");
    assert_ne!(orange, window.style_context().lookup_color("sx_button").unwrap(), "custom accent must recolor the live buttons");
    mode.set_selected(Appearance::Light.index());
    assert!(next.is_sensitive());
}

pub(crate) fn assert_saved_appearance(settings: &Value) {
    assert_eq!(settings["launcher_appearance"], "light");
    assert_eq!(settings["launcher_accent"], "custom");
    assert_eq!(settings["launcher_custom_accent"], CUSTOM_ACCENT);
}

fn tick() -> glib::ControlFlow {
    let done = DRIVER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(driver) = slot.as_mut() else {
            return glib::ControlFlow::Continue;
        };
        if driver.entered.elapsed() > Duration::from_secs(180) {
            dump_state(&driver.wizard);
            fail(&driver.wizard, format!("timed out in {:?}", driver.wizard.index.get()));
        }
        let wizard = driver.wizard.clone();
        let step = driver.phase;
        if step == READY && wizard.index.get() == REVIEW && wizard.download_progress.get_visible() {
            let mut row = wizard.download_progress.first_child();
            for job in wizard.jobs.borrow().iter() {
                let row_widget = row.expect("a visible row for each download");
                let open = descendant_by_name::<gtk::Button>(&row_widget, "setup-open-download-folder")
                    .expect("a folder action for each download");
                assert!(open.is_visible());
                assert_eq!(open.tooltip_text().as_deref(), job.snapshot().destination.to_str());
                row = row_widget.next_sibling();
            }
        }
        if step > 0 && step < PAGES.len() && wizard.index.get() != step { return glib::ControlFlow::Continue; }
        if !driver.captured.contains(&step) && step < PAGES.len() {
            // The first timeout can fire before GTK has mapped and laid out the
            // standalone window. Retry instead of turning a premature frame into
            // a hard failure; the 90-second phase timeout still bounds this.
            match capture(&wizard, &format!("0{step}-setup")) {
                Ok(()) => driver.captured.push(step),
                Err(error) => {
                    eprintln!("setup-acceptance: waiting for {} render: {error}", PAGES[step]);
                    return glib::ControlFlow::Continue;
                }
            }
        }
        match driver.phase {
            0 => {
                assert!(wizard.controls.code_enabled.is_active());
                assert!(wizard.controls.decision_enabled.is_active());
                assert!(wizard.controls.ocr_enabled.is_active());
                assert!(wizard.controls.face_enabled.is_active());
                assert!(wizard.controls.local_source.is_active());
                wizard.next.emit_clicked();
                advance(driver);
            }
            APPEARANCE => {
                let before = fs::read(&wizard.settings_path).expect("isolated settings file");
                exercise_appearance(&wizard.window);
                assert_eq!(fs::read(&wizard.settings_path).unwrap(), before, "theme edits are pending until Finish");
                wizard.back.emit_clicked();
                assert_eq!(wizard.index.get(), 0);
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), APPEARANCE);
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), FILES);
                advance(driver);
            }
            FILES => {
                let root = std::env::var_os("SNAPX_ROOT").expect("isolated SNAPX_ROOT required");
                let root = PathBuf::from(root).join("input");
                wizard.controls.roots.buffer().set_text(&root.display().to_string());
                for name in ["setup-documents", "setup-pictures", "setup-audio-video"] {
                    assert!(find_named_toggle(wizard.window.upcast_ref(), name).unwrap().is_active());
                }
                assert!(folders::validate(&wizard), "default code search follows the selected search folders");
                let scope = folders::draft(&wizard.controls, false).changes().unwrap();
                assert_eq!(scope["code_roots"], scope["roots"]);
                find_named_toggle(wizard.window.upcast_ref(), "setup-documents").unwrap().set_active(false);
                wizard.controls.code_enabled.set_active(false);
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), ENGINE, "Continue advances from the files page");
                wizard.back.emit_clicked();
                assert_eq!(wizard.index.get(), FILES, "Back returns to the files page");
                assert_eq!(wizard.stack.visible_child_name().as_deref(), Some("files"), "Back renders the files page");
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), ENGINE, "Continue advances again after Back");
                advance(driver);
            }
            ENGINE if wizard.model_tabs.visible_child_name().as_deref() == Some("embedding") => {
                if !wizard.backend_detection_done.get() { return glib::ControlFlow::Continue; }
                if managed_decision() && cfg!(target_os = "macos") {
                    let text = wizard.backend_status.text().to_lowercase();
                    assert!(text.contains("metal"), "actual backend was not detected: {text}");
                }
                assert_eq!(wizard.controls.backend.selected(), 0, "fresh local setup keeps Auto for indexing");
                assert_eq!(wizard.controls.search_backend.selected(), 0, "fresh local setup uses the same Auto default for search");
                if wizard.controls.backend.model().unwrap().n_items() > 1 {
                    let separate = descendant_by_name::<gtk::CheckButton>(wizard.window.upcast_ref(), "setup-separate-search-backend").unwrap();
                    wizard.controls.backend.set_selected(1);
                    assert_eq!(wizard.controls.search_backend.selected(), 1);
                    separate.set_active(true);
                    wizard.controls.backend.set_selected(0);
                    assert_eq!(wizard.controls.search_backend.selected(), 1);
                    separate.set_active(false);
                    assert_eq!(wizard.controls.search_backend.selected(), 0);
                }
                let server = find_named_toggle(wizard.window.upcast_ref(), "setup-embedding-server").unwrap();
                server.set_active(true);
                wizard.controls.endpoint.set_text("invalid");
                let test = descendant_by_name::<gtk::Button>(wizard.window.upcast_ref(), "setup-test-embedding-server").unwrap();
                let result = find_named_label(wizard.window.upcast_ref(), "setup-embedding-test-result").unwrap();
                test.emit_clicked();
                wizard.controls.endpoint.set_text("http://127.0.0.1:17999/v1/embeddings");
                wizard.controls.local_source.set_active(true);
                server.set_active(true);
                assert!(test.is_sensitive() && result.text().is_empty(), "changing a server must clear its previous probe");
                wizard.model_tabs.set_visible_child_name("decision");
                assert!(wizard.controls.decision_local.is_active(), "switching embedding source must leave the decision source alone");
            }
            ENGINE => {
                let result = find_named_label(wizard.window.upcast_ref(), "setup-embedding-test-result").unwrap();
                assert!(result.text().is_empty(), "a late result must not describe the new server");
                capture(&wizard, &format!("{ENGINE:02}b-decision")).expect("capture the decision tab after GTK layout");
                let server = find_named_toggle(wizard.window.upcast_ref(), "setup-decision-server").unwrap();
                server.set_active(true);
                assert!(!wizard.controls.local_source.is_active());
                wizard.controls.decision_local.set_active(true);
                assert!(!wizard.controls.local_source.is_active(), "a managed decision model can use an independent embedding server");
                for (index, alias) in [(0, "d3-lite-q8"), (1, "d1-omni-600m-q8"), (2, "d1-omni-2b-q8"), (0, "d3-lite-q8")] {
                    wizard.controls.model_id.set_selected(index);
                    let details = descendant_by_name::<gtk::Label>(wizard.window.upcast_ref(), "setup-decision-model-details").unwrap().text();
                    assert!(details.contains(alias), "unexpected model identity: {details}");
                }
                if managed_decision() {

                    if cfg!(target_os = "macos") { wizard.controls.device.set_text("MTL0"); }
                }
                wizard.controls.decision_enabled.set_active(managed_decision());
                wizard.next.emit_clicked();
                advance(driver);
            }
            OPTIONAL => {
                wizard.controls.ocr_enabled.set_active(false);
                wizard.controls.face_enabled.set_active(false);
                assert!(descendant_by_name::<gtk::Entry>(wizard.window.upcast_ref(), "setup-search-shortcut").is_some());
                wizard.next.emit_clicked();
                advance(driver);
            }
            REVIEW => {
                let review = find_named_label(wizard.window.upcast_ref(), "setup-review-summary").unwrap().text();
                assert!(review.contains("17999"), "current private endpoint was not reviewed: {review}");
                if managed_decision() {
                    assert!(review.contains("d3-lite-q8"), "D3 Lite was not reviewed: {review}");
                }
                let appearance = descendant_by_name::<gtk::Label>(wizard.window.upcast_ref(), "setup-review-appearance").unwrap();
                assert!(appearance.text().to_lowercase().contains(CUSTOM_ACCENT));
                descendant_by_name::<gtk::Button>(wizard.window.upcast_ref(), "setup-review-edit-appearance").unwrap().emit_clicked();
                assert_eq!(wizard.index.get(), APPEARANCE);
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), REVIEW);
                let edit = descendant_by_name::<gtk::Button>(wizard.window.upcast_ref(), "setup-review-edit-models").unwrap();
                edit.emit_clicked();
                assert_eq!(wizard.index.get(), ENGINE);
                assert!(wizard.controls.decision_local.is_active() && !wizard.controls.local_source.is_active());
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), REVIEW, "editing models must return directly to the review");
                assert!(wizard.next.is_sensitive());
                wizard.next.emit_clicked();
                assert_eq!(wizard.index.get(), REVIEW, "setup must stay on Downloads while installation starts");
                advance(driver);
            }
            READY => {
                if !wizard.terminal.get() || !wizard.tests.borrow().is_empty() { return glib::ControlFlow::Continue; }
                let failures = wizard.failures.borrow().clone();
                if !failures.is_empty() { dump_state(&wizard); }
                assert!(failures.is_empty(), "installation or decision readiness failed: {failures:?}");
                wizard.index_now.set_active(false);
                wizard.next.emit_clicked();
                advance(driver);
            }
            phase if phase == READY + 1 => {
                if !wizard.saved.get() { return glib::ControlFlow::Continue; }
                let saved = folder_settings::read(&paths::settings_file()).unwrap_or_else(|error| fail(&wizard, error));
                assert_eq!(saved["setup"]["status"], "complete");
                assert_saved_appearance(&saved);
                assert_eq!(saved["embedding_source"], "server");
                assert_eq!(saved["embedding_model"], "embeddinggemma-2");
                assert_eq!(saved["code_roots"], serde_json::json!([]));
                assert_eq!(saved["future"], serde_json::json!({"keep":true}));
                assert_eq!(saved["faces"]["future_keep"], serde_json::json!("kept-by-settings-merge"));
                let excluded = saved["excluded_types"].as_array().unwrap();
                assert!(excluded.contains(&serde_json::json!("pdf")) && excluded.contains(&serde_json::json!("tmp")));
                assert_eq!(saved["decision"]["source"], "managed");
                assert_eq!(saved["decision"]["enabled"], managed_decision());
                assert_eq!(saved["decision"]["api"]["model"], "d3-lite-q8");
                if managed_decision() {
                    assert_eq!(snapx::launcher_runtime::decision_runtime::ManagedDecision::global().snapshot().state.as_str(), "ready");
                }
                let Some(app) = gtk::gio::Application::default() else { fail(&wizard, "missing application") };
                advance(driver);
                app.activate_action("settings", None);
                tick_general();
            }
            _ => unreachable!(),
        }
        if driver.phase > READY + 1 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
    done
}

fn tick_general() {
    glib::timeout_add_local(Duration::from_millis(250), move || {
        let Some(window) = crate::settings_ui::SETTINGS_WINDOW.with(|slot| slot.borrow().as_ref().cloned()) else {
            return glib::ControlFlow::Continue;
        };
        let Some(button) = descendant_by_name::<gtk::Button>(window.upcast_ref(), "run-setup-wizard") else {
            return glib::ControlFlow::Continue;
        };
        capture_window(&window, &format!("{:02}-general", PAGES.len())).expect("capture General settings");
        button.emit_clicked();
        let started = Instant::now();
        glib::timeout_add_local(Duration::from_millis(250), move || {
            if started.elapsed() > Duration::from_secs(30) {
                let toplevels: Vec<String> = gtk::Window::list_toplevels().into_iter()
                    .filter_map(|w| w.downcast::<gtk::Window>().ok())
                    .map(|w| format!("{}|{:?}|mapped={}", w.widget_name(), w.title(), w.is_mapped()))
                    .collect();
                eprintln!("setup-acceptance: reopen timed out; toplevels={toplevels:?}");
                std::process::exit(1);
            }
            reopen_ready()
        });
        glib::ControlFlow::Break
    });
}

pub(crate) fn descendant_by_name<T: IsA<gtk::Widget> + glib::types::StaticType>(widget: &gtk::Widget, name: &str) -> Option<T> {
    if let Ok(found) = widget.clone().downcast::<T>() {
        if found.widget_name() == name { return Some(found); }
    }
    if let Some(expander) = widget.downcast_ref::<gtk::Expander>() {
        if !expander.is_expanded() {
            if let Some(found) = expander.child().and_then(|child| descendant_by_name(&child, name)) {
                return Some(found);
            }
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = descendant_by_name(&widget, name) { return Some(found); }
        child = widget.next_sibling();
    }
    None
}

fn reopen_ready() -> glib::ControlFlow {
    let Some(window) = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.widget_name() == "snapx-setup-wizard" && w.is_mapped())
        .find(|w| descendant_by_name::<gtk::CheckButton>(w.upcast_ref(), "setup-local-embedding").is_some()) else {
        return glib::ControlFlow::Continue;
    };
    let settings = folder_settings::read(&paths::settings_file()).expect("reopened saved settings");
    assert!(!needed(&settings), "completed setup must not automatically prompt again");
    assert!(window.is_mapped());
    assert!(!descendant_by_name::<gtk::CheckButton>(window.upcast_ref(), "setup-local-embedding").unwrap().is_active());
    assert_eq!(descendant_by_name::<gtk::Switch>(window.upcast_ref(), "setup-decision-enabled").unwrap().is_active(), managed_decision());
    assert!(!descendant_by_name::<gtk::CheckButton>(window.upcast_ref(), "setup-code-enabled").unwrap().is_active());
    assert_eq!(descendant_by_name::<gtk::DropDown>(window.upcast_ref(), "setup-decision-model").expect("D3 Lite must remain selected").selected(), 0);
    write_summary(&settings).expect("write GUI acceptance evidence");
    capture_window(&window, &format!("{:02}-reopened-setup", PAGES.len() + 1)).expect("capture reopened setup");
    let before = fs::read(paths::settings_file()).unwrap();
    descendant_by_name::<gtk::Button>(window.upcast_ref(), "setup-next").unwrap().emit_clicked();
    let mode = descendant_by_name::<gtk::DropDown>(window.upcast_ref(), "setup-theme-mode").unwrap();
    assert_eq!(mode.selected(), crate::appearance::Appearance::Light.index());
    mode.set_selected(crate::appearance::Appearance::Dark.index());
    descendant_by_name::<gtk::Button>(window.upcast_ref(), "setup-back").unwrap().emit_clicked();
    descendant_by_name::<gtk::Button>(window.upcast_ref(), "setup-later").unwrap().emit_clicked();
    assert_eq!(fs::read(paths::settings_file()).unwrap(), before, "Cancel leaves the saved theme intact");
    if let Some(app) = gtk::gio::Application::default() { app.quit(); }
    glib::ControlFlow::Break
}

fn write_summary(settings: &Value) -> Result<(), String> {
    let root = std::env::var_os("SNAPX_SETUP_CAPTURE_DIR").map(PathBuf::from)
        .unwrap_or_else(|| snapx::paths::support().join("setup-validation"));
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let backend = snapx::launcher_runtime::decision_runtime::ManagedDecision::global().snapshot();
    let summary = serde_json::json!({
        "wizard": "six-stage-complete",
        "native_drawing": true,
        "managed_decision_requested": managed_decision(),
        "decision_readiness": backend.state.as_str(),
        "device": settings["decision"]["managed"]["device"],
        "saved_settings": settings,
    });
    let bytes = serde_json::to_vec_pretty(&summary).map_err(|e| e.to_string())?;
    let path = root.join("summary.json");
    fs::write(&path, bytes).map_err(|e| e.to_string())?;
    eprintln!("setup-acceptance: saved {}", path.display());
    Ok(())
}
