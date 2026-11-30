//! One reusable setup flow. Side effects live in the shared
//! provisioning/helper services; this file owns only draft widgets and state.

use std::{cell::{Cell, RefCell}, ffi::CString, io::Write, path::{Path, PathBuf}, rc::Rc, sync::{atomic::AtomicBool, mpsc::{Receiver, TryRecvError}, Arc}, time::{Duration, Instant}};

use gtk4 as gtk;
use gtk::{glib, prelude::*};
use serde_json::Value;
use snapx::{
    faces,
    launcher_runtime::{
        decision_settings::{CredentialRef, DecisionSettings, Protocol, Source as DecisionSource},
        embedding_settings::{self, Embedding, Source as EmbeddingSource},
        folder_settings, helper_setup, model_catalog::{
            self, DecisionModelId, Package,
        }, provisioning::{self, Job, JobState},
        setup_scope::{self, FileGroup, ScopeDraft, FILE_GROUPS},
    }, ocr,
};
use snapx::launcher_runtime::setup::{SetupRecord, SetupStatus};
use crate::appearance::Preferences;

#[path = "setup_wizard/appearance_step.rs"]
mod appearance_step;
#[path = "setup_wizard/extras_review.rs"]
mod extras_review;
#[path = "setup_wizard/connection_test.rs"]
mod connection_test;
use connection_test::{bind_decision_test, bind_embedding_test};

#[path = "setup_wizard/folders.rs"]
mod folders;
#[path = "setup_wizard/shell.rs"]
mod shell;
#[path = "setup_wizard/welcome.rs"]
mod welcome;

#[path = "setup_wizard/models.rs"]
mod models;

thread_local! {
    static WINDOW: RefCell<glib::WeakRef<gtk::Window>> = RefCell::new(glib::WeakRef::new());
}

const APPEARANCE: usize = 1;
const FILES: usize = 2;
const ENGINE: usize = 3;
const OPTIONAL: usize = 4;
const REVIEW: usize = 5;
const READY: usize = 6; // Installation result within the Review stage.
const PAGES: [&str; 7] = ["welcome", "appearance", "files", "engine", "optional", "review", "ready"];

fn tr(en: &'static str, ar: &'static str) -> &'static str {
    if crate::localization::current() == 4 { ar } else { en }
}

#[cfg(any(test, debug_assertions))]
#[path = "setup_wizard_driver.rs"]
pub(crate) mod diagnostics;

pub(super) fn needed(settings: &Value) -> bool {
    SetupRecord::from_settings(settings).should_show_first_run()
}

pub(super) fn visible() -> bool {
    WINDOW.with(|slot| slot.borrow().upgrade().is_some_and(|window| window.is_visible()))
}

fn visible_wizard() -> Option<Rc<Wizard>> {
    CURRENT.try_with(|slot| slot.borrow().clone()).ok().flatten()
        .filter(|wizard| wizard.window.is_visible() && !wizard.saved.get())
}

pub(super) fn preview_appearance() -> Option<Preferences> {
    visible_wizard().map(|wizard| wizard.appearance.draft())
}

pub(super) fn update_appearance(uses_omarchy: bool) {
    if let Some(wizard) = visible_wizard() {
        wizard.appearance.set_palette_status(uses_omarchy);
        crate::typography::apply_tree(&wizard.window);
    }
}

#[derive(Clone)]
struct Draft {
    scope: ScopeDraft,
    embedding: Embedding,
    ocr: ocr::Config,
    faces: faces::Settings,
    decision: DecisionSettings,
    selected_decision: Option<DecisionModelId>,
}

impl Draft {
    fn from_settings(settings: &Value) -> Self {
        // Preserve configured servers/overrides, but give a genuinely new
        // native installation the documented local model default.
        let mut embedding = Embedding::for_engine(settings);
        // The runtime ignores the server URL when local. Keep its saved value
        // in the editor so switching back to the server restores that address.
        if embedding.source == EmbeddingSource::Local {
            embedding.endpoint = Embedding::from_settings(settings).endpoint;
        }
        let unconfigured = SetupRecord::from_settings(settings).status != SetupStatus::Complete;
        if unconfigured && settings.get("embedding_search_backend").is_none() {
            embedding.search_backend = "auto".into();
        }
        let mut faces = faces::Settings::from_value(settings);
        if unconfigured && settings.pointer("/faces/enabled").is_none() {
            faces.enabled = true;
        }
        if unconfigured && settings.pointer("/faces/pdf_pages").is_none() {
            faces.pdf_pages = true;
        }
        let mut decision = DecisionSettings::from_settings(settings).unwrap_or_default();
        if settings.pointer("/decision/source").is_none() {
            decision.source = DecisionSource::Managed;
        }
        if unconfigured && settings.pointer("/decision/enabled").is_none() {
            decision.enabled = true;
        }
        let selected_decision = DecisionModelId::ALL.iter().copied()
            .find(|candidate| candidate.alias() == decision.api.model);
        let selected_decision = if decision.source == DecisionSource::Api || decision.managed.model_file.is_none() {
            selected_decision.or(Some(DecisionModelId::default()))
        } else {
            selected_decision.filter(|model| {
                decision.managed.model_file.as_ref() == Some(&decision_folder(*model).join(model.package().artifacts[0].destination_name))
            })
        };
        Self {
            scope: ScopeDraft::from_settings(settings), embedding,
            ocr: ocr::Config::from_settings(settings), faces,
            decision, selected_decision,
        }
    }
}

struct Controls {
    folder_advanced: gtk::Expander,
    roots: gtk::TextView,
    excluded_folders: gtk::TextView,
    excluded_types: gtk::TextView,
    code_roots: gtk::TextView,
    code_excluded: gtk::TextView,
    automatic: gtk::CheckButton,
    code_enabled: gtk::CheckButton,
    local_source: gtk::CheckButton,
    model_directory: gtk::Entry,
    endpoint: gtk::Entry,
    embedding_model: gtk::Entry,
    backend: gtk::DropDown,
    search_backend: gtk::DropDown,
    ocr_enabled: gtk::Switch,
    ocr_model: gtk::DropDown,
    face_enabled: gtk::Switch,
    face_sources: gtk::TextView,
    decision_enabled: gtk::Switch,
    decision_local: gtk::CheckButton,
    model_id: gtk::DropDown,
    device: gtk::Entry,
    decision_api: DecisionApiFields,
}

struct ReadinessJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    events: Receiver<Result<String, String>>,
}

thread_local! {
    /// The wizard handlers hold weak references; this keeps the model alive for
    /// exactly as long as its window exists.
    static CURRENT: RefCell<Option<Rc<Wizard>>> = const { RefCell::new(None) };
}

struct Wizard {
    window: gtk::Window,
    shell: Rc<shell::Shell>,
    appearance: appearance_step::Page,
    stack: gtk::Stack,
    model_tabs: gtk::Stack,
    editing_review: Cell<bool>,
    status: gtk::Label,
    back: gtk::Button,
    next: gtk::Button,
    download_progress: gtk::Box,
    download_rows: RefCell<Vec<(gtk::Label, gtk::ProgressBar)>>,
    download_status: gtk::Label,
    index_now: gtk::CheckButton,
    index: Cell<usize>,
    backend_status: gtk::Label,
    available: Rc<RefCell<Vec<String>>>,
    backend_detection_done: Cell<bool>,
    original: Value,
    settings_path: PathBuf,
    controls: Controls,
    draft: Rc<RefCell<Draft>>,
    jobs: Rc<RefCell<Vec<Job>>>,
    helpers: Rc<RefCell<Vec<(helper_setup::HelperKind, Option<helper_setup::HelperJob>)>>>,
    terminal: Cell<bool>,
    failures: RefCell<Vec<String>>,
    tests: Rc<RefCell<Vec<ReadinessJob>>>,
    test_generation: Cell<u64>,
    cancel_downloads: gtk::Button,
    allow_close: Cell<bool>,
    tests_started: Cell<bool>,
    saved: Cell<bool>,
    decision_key: RefCell<Option<tempfile::NamedTempFile>>,
}

fn text(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string()
}

fn page(title: &str, description: &str, step: usize) -> gtk::ScrolledWindow {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.add_css_class("setup-page");
    let heading = gtk::Label::builder().label(title).wrap(true).xalign(0.0)
        .accessible_role(gtk::AccessibleRole::Heading).build();
    heading.set_widget_name(&format!("setup-title-{}", PAGES[step]));
    heading.add_css_class("setup-title");
    body.append(&heading);
    if !description.is_empty() {
        let subtitle = note_label(description);
        subtitle.add_css_class("setup-intro");
        body.append(&subtitle);
    }
    let scroll = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).child(&body).build();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll
}

fn body(page: &gtk::ScrolledWindow) -> gtk::Box {
    fn find_box(widget: &gtk::Widget) -> Option<gtk::Box> {
        if let Some(layout) = widget.downcast_ref::<gtk::Box>() { return Some(layout.clone()); }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(layout) = find_box(&widget) { return Some(layout); }
            child = widget.next_sibling();
        }
        None
    }
    page.child().and_then(|widget| find_box(&widget)).expect("wizard page body")
}

fn choice(strings: &[&str], selected: usize, name: &str) -> gtk::DropDown {
    let drop = gtk::DropDown::from_strings(strings);
    drop.set_widget_name(name);
    drop.set_selected(selected as u32);
    drop
}

fn setting_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label
}

fn note_label(text: &str) -> gtk::Label {
    let label = setting_label(text);
    label.set_wrap(true);
    label
}

fn switch_row(title: &str, name: &str, active: bool) -> (gtk::Box, gtk::Switch) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let label = note_label(title);
    label.set_hexpand(true);
    let toggle = gtk::Switch::new();
    toggle.set_widget_name(name);
    toggle.set_active(active);
    toggle.set_valign(gtk::Align::Center);
    super::shortcuts::set_accessible_label(&toggle, title);
    row.append(&label);
    row.append(&toggle);
    (row, toggle)
}

fn decision_model(drop: &gtk::DropDown) -> Option<DecisionModelId> {
    DecisionModelId::ALL.get(drop.selected() as usize).copied()
}

fn form_entry(parent: &gtk::Box, title: &str, name: &str, value: &str, placeholder: &str) -> gtk::Entry {
    let field = gtk::Entry::new();
    field.set_widget_name(name);
    field.set_text(value);
    field.set_placeholder_text(Some(placeholder));
    super::shortcuts::set_accessible_label(&field, title);
    parent.append(&setting_label(title));
    parent.append(&field);
    field
}


#[derive(Clone)]
struct DecisionApiFields {
    endpoint: gtk::Entry,
    model: gtk::Entry,
    key: gtk::PasswordEntry,
    chat: gtk::CheckButton,
}

impl DecisionApiFields {
    fn settings(&self, original: &DecisionSettings) -> Result<DecisionSettings, String> {
        let mut config = original.clone();
        let endpoint = self.endpoint.text();
        let same_endpoint = original.source == DecisionSource::Api
            && endpoint.trim().trim_end_matches('/') == original.api.base_url.trim().trim_end_matches('/');
        config.source = DecisionSource::Api;
        config.enabled = true;
        config.api.base_url = endpoint.trim().into();
        config.api.model = self.model.text().trim().into();
        if !same_endpoint {
            config.api.provider = "custom".into();
            config.api.protocol = Protocol::Auto;
            config.api.credential_ref = None;
        }
        config.api.allow_chat_fallback = self.chat.is_active();
        if !config.api.allow_chat_fallback && config.api.protocol == Protocol::ChatStructuredFallback {
            config.api.protocol = Protocol::Auto;
        }
        config.validate()?;
        Ok(config)
    }

    fn config(&self, original: &DecisionSettings) -> Result<(DecisionSettings, Option<tempfile::NamedTempFile>), String> {
        let mut config = self.settings(original)?;
        let key = self.key.text();
        let key = key.trim();
        if key.is_empty() { return Ok((config, None)); }
        let file = stage_decision_key(&snapx::paths::support().join("Decision/credentials"), key)?;
        config.api.credential_ref = Some(CredentialRef::KeyFile { path: file.path().to_owned() });
        config.validate()?;
        Ok((config, Some(file)))
    }
}

fn stage_decision_key(directory: &Path, key: &str) -> Result<tempfile::NamedTempFile, String> {
    if key.len() > 8192 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("Enter an API key without spaces or line breaks.".into());
    }
    std::fs::create_dir_all(directory).map_err(|error| format!("Could not create the API key directory: {error}"))?;
    let mut file = tempfile::Builder::new().prefix("api-key-").tempfile_in(directory)
        .map_err(|error| format!("Could not create a private API key file: {error}"))?;
    file.write_all(key.as_bytes()).and_then(|_| file.as_file().sync_all())
        .map_err(|error| format!("Could not save the API key: {error}"))?;
    Ok(file)
}

fn free_disk_space(path: &Path) -> Result<u64, String> {
    let mut existing = path;
    while !existing.exists() {
        existing = existing.parent().ok_or_else(|| format!("Cannot find an existing parent for {}.", path.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = CString::new(existing.as_os_str().as_bytes()).map_err(|_| "Model path contains NUL.".to_string())?;
        let mut info = unsafe { std::mem::zeroed::<libc::statvfs>() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut info) } != 0 {
            return Err(format!("Cannot read free disk space for {}: {}", existing.display(), std::io::Error::last_os_error()));
        }
        Ok((info.f_bavail as u64).saturating_mul(info.f_frsize as u64))
    }
    #[cfg(not(unix))]
    Err("Disk-space detection is unavailable on this platform.".into())
}

fn require_space(directory: &Path, required: u64, estimated: bool) -> Result<(), String> {
    let available = free_disk_space(directory)?;
    if available < required {
        return Err(format!("Not enough free space at {}: {} available; {} required{}.",
            directory.display(), setup_scope::format_bytes(available), setup_scope::format_bytes(required), if estimated { " estimated for Python runtimes/models" } else { "" }));
    }
    Ok(())
}

fn validate_selected_sources(scope: &serde_json::Map<String, Value>, faces: &faces::Settings) -> Result<(), String> {
    for key in ["roots", "code_roots"] { folders::check_readable(scope, key)?; }
    if faces.enabled {
        for source in &faces.sources {
            if !source.path.is_dir() { return Err(format!("Face source is not an existing directory: {}.", source.path.display())); }
            std::fs::read_dir(&source.path).map_err(|e| format!("Face source {} is not readable: {e}", source.path.display()))?;
        }
    }
    Ok(())
}

fn remaining_artifact_bytes(package: &Package, folder: &Path) -> u64 {
    package.artifacts.iter().filter(|artifact| {
        !folder.join(artifact.destination_name).metadata().is_ok_and(|metadata| metadata.is_file() && metadata.len() == artifact.bytes)
    }).map(|artifact| artifact.bytes).sum()
}

fn show_window(window: &gtk::Window) {
    window.present();
    #[cfg(target_os = "macos")]
    {
        // GTK parks a standalone window of an accessory app offscreen until it
        // is activated natively; center and key it after GTK maps the window.
        let weak = window.downgrade();
        glib::idle_add_local_once(move || {
            if weak.upgrade().is_some_and(|window| window.is_visible()) {
                super::macos_services::present_window("Welcome to Snapx");
            }
        });
    }
}

pub(super) fn show(settings_path: PathBuf,
    on_saved: impl Fn(DecisionSettings) + 'static,
    on_finish: impl Fn(bool) + 'static,
    on_shortcut: impl Fn(&str) -> Result<String, String> + 'static,
    on_appearance: impl Fn() + 'static) -> gtk::Window {
    if let Some(window) = WINDOW.with(|slot| slot.borrow().upgrade()).filter(|window| window.is_visible()) {
        show_window(&window);
        return window;
    }
    let original = match folder_settings::read(&settings_path) {
        Ok(value) => value,
        Err(error) => {
            let window = gtk::Window::builder().title("Welcome to Snapx").default_width(600).default_height(240).build();
            let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
            content.set_margin_top(24); content.set_margin_start(24); content.set_margin_end(24);
            let label = gtk::Label::new(Some(&format!("Setup could not read existing settings; nothing was changed.\n{error}")));
            label.set_wrap(true); label.set_xalign(0.0); content.append(&label);
            let close = gtk::Button::with_label("Close");
            let weak = window.downgrade();
            close.connect_clicked(move |_| { if let Some(window) = weak.upgrade() { window.close(); } });
            content.append(&close); window.set_child(Some(&content));
            show_window(&window);
            return window;
        }
    };
    let initial = Draft::from_settings(&original);
    // A first-run/setup wizard owns its own window. Making it a modal child of
    // the launcher panel breaks input on macOS when that panel is hidden: the
    // modal grab stays on the hidden parent and every click is dropped.
    let window = gtk::Window::builder().title("Welcome to Snapx")
        .default_width(960).default_height(700).build();
    window.set_widget_name("snapx-setup-wizard");
    if crate::localization::current() == 4 { window.set_direction(gtk::TextDirection::Rtl); }
    let shell = Rc::new(shell::Shell::new(&window));
    let stack = gtk::Stack::builder().hexpand(true).vexpand(true)
        .hhomogeneous(false).vhomogeneous(false)
        .transition_type(gtk::StackTransitionType::SlideLeftRight).transition_duration(150).build();
    shell.content.append(&stack);

    // Step 1: Welcome.
    let welcome = welcome::page();
    stack.add_named(&welcome, Some(PAGES[0]));

    let appearance = appearance_step::build(Preferences::from_settings(&original));
    stack.add_named(&appearance.page, Some(PAGES[APPEARANCE]));

    let folders::Folders {
        page: files, advanced: folder_advanced, roots, excluded_folders, excluded_types, code_roots, code_excluded,
        automatic, code_enabled,
    } = folders::build(&window, &initial.scope);
    stack.add_named(&files, Some(PAGES[FILES]));

    let engine = page(tr("Set up search models", "إعداد نماذج البحث"), "", ENGINE);
    let model_tabs = models::tabs(&body(&engine));
    let models::EmbeddingFields {
        local_source, model_directory, endpoint, embedding_model, backend, search_backend, backend_status,
    } = models::embedding(&model_tabs, &initial.embedding);
    let models::DecisionFields {
        decision_enabled, decision_local, model_id, device,
        decision_api,
    } = models::decision(&model_tabs, &window, &initial);

    let (probe_tx, probe_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(feature = "native")]
        let values: Vec<String> = snapx::llama::available_backends().into_iter().map(str::to_string).collect();
        #[cfg(not(feature = "native"))]
        let values = Vec::new();
        let _ = probe_tx.send(values);
    });
    stack.add_named(&engine, Some(PAGES[ENGINE]));

    let optional = page(tr("Make Snapx work your way", "خصّص تجربة Snapx"),
        tr("You can change these later in Settings.", "يمكنك تغيير هذه الاختيارات لاحقًا في الإعدادات."), OPTIONAL);
    let extras_review::Extras { ocr_enabled, ocr_model, face_enabled, face_sources, shortcut_entry, shortcut_button } =
        extras_review::build_extras(&window, &body(&optional), &initial, &original);
    stack.add_named(&optional, Some(PAGES[OPTIONAL]));

    let review = page(tr("Review your setup", "راجع إعداداتك"), "", REVIEW);
    let review_body = body(&review);
    let review_intro = note_label("");
    review_intro.add_css_class("setup-intro");
    review_body.append(&review_intro);
    let download_progress = gtk::Box::new(gtk::Orientation::Vertical, 8);
    download_progress.set_widget_name("setup-download-models");
    download_progress.set_visible(false);
    review_body.append(&download_progress);
    let download_status = note_label("");
    download_status.set_widget_name("setup-download-progress");
    download_status.set_selectable(true);
    download_status.set_visible(false);
    review_body.append(&download_status);
    let (review_cards, edit_buttons) = extras_review::Review::new(&review_body);
    let shortcut_request = review_cards.shortcut_request.clone();
    stack.add_named(&review, Some(PAGES[REVIEW]));

    let ready = page(tr("Finish setup", "إنهاء الإعداد"), "", READY);
    let ready_summary = note_label("");
    ready_summary.set_widget_name("setup-ready-summary");
    ready_summary.set_selectable(true);
    ready_summary.add_css_class("setup-card");
    body(&ready).append(&ready_summary);
    let index_now = gtk::CheckButton::with_label(tr("Index my folders after setup", "فهرسة مجلداتي بعد الإعداد"));
    index_now.set_widget_name("setup-start-indexing");
    index_now.set_active(false);
    body(&ready).append(&index_now);
    stack.add_named(&ready, Some(PAGES[READY]));

    let status = gtk::Label::new(None);
    status.set_widget_name("setup-status");
    status.set_wrap(true); status.set_xalign(0.0);
    status.add_css_class("setup-status");
    status.set_visible(false);
    status.connect_label_notify(|label| label.set_visible(!label.text().is_empty()));
    shell.content.append(&status);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    footer.add_css_class("setup-footer");
    shell.content.append(&footer);
    let cancel_downloads = gtk::Button::with_label(tr("Cancel downloads", "إلغاء التنزيلات"));
    cancel_downloads.set_widget_name("setup-cancel-downloads");
    cancel_downloads.set_sensitive(false);
    cancel_downloads.set_visible(false);
    footer.append(&cancel_downloads);
    let later = gtk::Button::with_label(if SetupRecord::from_settings(&original).status == SetupStatus::Complete {
        tr("Cancel", "إلغاء")
    } else { tr("Set up later", "الإعداد لاحقًا") });
    later.set_widget_name("setup-later");
    footer.append(&later);
    let back = gtk::Button::with_label(tr("Back", "السابق"));
    back.set_widget_name("setup-back");
    footer.append(&back);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true); footer.append(&spacer);
    let next = gtk::Button::with_label(tr("Continue", "متابعة"));
    next.set_widget_name("setup-next");
    next.add_css_class("suggested-action");
    footer.append(&next);

    let wizard = Rc::new(Wizard {
        window: window.clone(), shell: shell.clone(), appearance, stack, model_tabs, editing_review: Cell::new(false), status, back, next, download_progress, download_rows: RefCell::new(Vec::new()),
        download_status, index_now, index: Cell::new(0),
        backend_status, available: Rc::new(RefCell::new(Vec::new())), backend_detection_done: Cell::new(false), original: original.clone(), settings_path: settings_path.clone(),
        controls: Controls { folder_advanced, roots, excluded_folders, excluded_types, code_roots, code_excluded, automatic, code_enabled, local_source,
            model_directory, endpoint, embedding_model, backend, search_backend, ocr_enabled, ocr_model, face_enabled, face_sources,
            decision_enabled, decision_local, model_id, device,
            decision_api },
        draft: Rc::new(RefCell::new(initial)), jobs: Rc::new(RefCell::new(Vec::new())), helpers: Rc::new(RefCell::new(Vec::new())),
        terminal: Cell::new(false), failures: RefCell::new(Vec::new()),
        tests: Rc::new(RefCell::new(Vec::new())), test_generation: Cell::new(0),
        cancel_downloads, allow_close: Cell::new(true), tests_started: Cell::new(false), saved: Cell::new(false),
        decision_key: RefCell::new(None),
    });
    CURRENT.with(|slot| *slot.borrow_mut() = Some(wizard.clone()));
    let on_appearance = Rc::new(on_appearance);
    let preview = on_appearance.clone();
    let weak = Rc::downgrade(&wizard);
    wizard.appearance.connect_changed(move || {
        if let Some(wizard) = weak.upgrade() {
            if wizard.index.get() == APPEARANCE { wizard.status.set_text(""); }
        }
        preview();
    });
    // Opening, hiding and closing setup all switch the display's active preview.
    let preview = on_appearance.clone();
    window.connect_visible_notify(move |_| preview());
    let owner = Rc::downgrade(&wizard);
    wizard.window.connect_destroy(move |_| {
        // A window can be finalized during process shutdown, after Rust has
        // destroyed its thread locals. There is nothing to clear then.
        let removed = CURRENT.try_with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|current| std::ptr::eq(Rc::as_ptr(current), owner.as_ptr())) {
                slot.take();
                return true;
            }
            false
        });
        if matches!(removed, Ok(true)) { on_appearance(); }
    });
    let on_saved = Rc::new(on_saved);
    let on_finish = Rc::new(on_finish);
    #[cfg(debug_assertions)]
    diagnostics::attach(&wizard);
    {
        let weak = Rc::downgrade(&wizard);
        wizard.cancel_downloads.connect_clicked(move |_| {
            if let Some(wizard) = weak.upgrade() { cancel_operations(&wizard); }
        });
    }
    {
        let weak = wizard.window.downgrade();
        let weak_wizard = Rc::downgrade(&wizard);
        wizard.window.connect_close_request(move |window| {
            let Some(wizard) = weak_wizard.upgrade() else { return glib::Propagation::Proceed };
            if wizard.allow_close.get() || !has_active_operations(&wizard) {
                // Drop the appearance preview before GTK destroys the window.
                window.set_visible(false);
                return glib::Propagation::Proceed;
            }
            let Some(window) = weak.upgrade() else { return glib::Propagation::Proceed };
            let confirm = gtk::MessageDialog::builder().transient_for(&window).modal(true)
                .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                .text("Installation is running").secondary_text("Keep the selected downloads running in the background, or cancel them. Completed packages are kept.").build();
            confirm.add_button("Keep downloads running", gtk::ResponseType::Cancel);
            confirm.add_button("Cancel downloads", gtk::ResponseType::Reject);
            let weak = Rc::downgrade(&wizard);
            confirm.connect_response(move |dialog, response| {
                dialog.close();
                let Some(wizard) = weak.upgrade() else { return };
                if response == gtk::ResponseType::Reject {
                    cancel_operations(&wizard);
                } else if let Err(error) = defer_and_close(&wizard) {
                    wizard.status.set_text(&error);
                }
            });
            confirm.present();
            glib::Propagation::Stop
        });
    }

    let render: Rc<dyn Fn()> = {
        let wizard = Rc::downgrade(&wizard);
        let later = later.clone();
        let showing_review = Cell::new(false);
        let needs_downloads = Cell::new(true);
        Rc::new(move || {
            let Some(wizard) = wizard.upgrade() else { return };
            let index = wizard.index.get();
            wizard.stack.set_visible_child_name(PAGES[index]);
            let active = has_active_operations(&wizard);
            let pending = installation_pending(&wizard);
            wizard.shell.show_stage(index, pending || wizard.saved.get());
            later.set_visible(index == 0);
            wizard.back.set_visible(index > 0 && !pending);
            wizard.back.set_sensitive(index > 0 && !pending && !wizard.saved.get());
            wizard.cancel_downloads.set_visible(active);
            wizard.cancel_downloads.set_sensitive(active);
            wizard.next.set_sensitive(!pending && !wizard.saved.get());
            let overview = index == REVIEW && !pending;
            review_cards.sections.set_visible(overview);
            if overview && !showing_review.get() {
                needs_downloads.set(review_cards.refresh(&wizard));
            }
            showing_review.set(overview);
            if index == REVIEW {
                let message = if pending {
                    tr("Preparing your selections. Completed downloads are kept if you cancel.", "جارٍ تجهيز اختياراتك. تُحفظ التنزيلات المكتملة إذا ألغيت العملية.")
                } else {
                    tr("Check your choices before continuing.", "راجع اختياراتك قبل المتابعة.")
                };
                if review_intro.text() != message { review_intro.set_text(message); }
            }
            wizard.next.set_label(match index {
                0 => tr("Get started", "ابدأ الإعداد"),
                REVIEW if pending && !needs_downloads.get() => tr("Checking…", "جارٍ التحقق…"),
                REVIEW if pending => tr("Installing…", "جارٍ التجهيز…"),
                REVIEW if !needs_downloads.get() => tr("Check setup", "تحقق من الإعداد"),
                REVIEW => tr("Download and install", "تنزيل وتثبيت"),
                READY => tr("Finish", "إنهاء"),
                OPTIONAL => tr("Review setup", "مراجعة الإعداد"),
                _ if wizard.editing_review.get() => tr("Return to review", "الرجوع للمراجعة"),
                _ => tr("Continue", "متابعة"),
            });
            wizard.index_now.set_sensitive(index == READY && !active && !wizard.draft.borrow().scope.automatic);
            if index == READY {
                let failures = wizard.failures.borrow();
                let notice = if failures.is_empty() {
                    tr("Your choices are ready. Select Finish to save them.", "اختياراتك جاهزة. اضغط على «إنهاء» لحفظها.").to_owned()
                } else {
                    format!("{}\n{}", tr("Needs attention", "تحتاج إلى مراجعة"), failures.join("\n"))
                };
                if ready_summary.text() != notice { ready_summary.set_text(&notice); }
            }
        })
    };
    {
        let wizard = Rc::downgrade(&wizard);
        let render = Rc::downgrade(&render);
        shell.connect_stage(move |stage| {
            let (Some(wizard), Some(render)) = (wizard.upgrade(), render.upgrade()) else { return };
            if stage >= wizard.index.get().min(REVIEW) || installation_pending(&wizard) || wizard.saved.get() { return; }
            wizard.editing_review.set(wizard.index.get() == REVIEW && stage != 0);
            wizard.index.set(stage);
            wizard.status.set_text("");
            render();
        });
    }
    for (edit, target) in edit_buttons {
        let wizard = Rc::downgrade(&wizard);
        let render = Rc::downgrade(&render);
        edit.connect_clicked(move |_| {
            let (Some(wizard), Some(render)) = (wizard.upgrade(), render.upgrade()) else { return; };
            if wizard.index.get() != REVIEW || installation_pending(&wizard) || wizard.saved.get() { return; }
            wizard.editing_review.set(true);
            wizard.index.set(target);
            wizard.status.set_text("");
            render();
        });
    }

    {
        let weak = Rc::downgrade(&wizard);
        back_action(&wizard, render.clone());
        next_action(&wizard, render.clone(), on_saved, on_finish);
        let weak_window = wizard.window.downgrade();
        let weak = weak.clone();
        later.connect_clicked(move |_| {
            let Some(wizard) = weak.upgrade() else { return };
            if !wizard.saved.get() {
                let previous = SetupRecord::from_settings(&wizard.original).status;
                if previous == SetupStatus::NotStarted {
                    if let Err(error) = SetupRecord::save(&wizard.settings_path, SetupStatus::Deferred) {
                        wizard.status.set_text(&error);
                        return;
                    }
                }
            }
            if let Some(window) = weak_window.upgrade() { window.close(); }
        });
        let status = wizard.status.clone();
        shortcut_button.connect_clicked(move |_| {
            let accelerator = shortcut_entry.text();
            match super::global_shortcut::trigger(&accelerator).and_then(|_| on_shortcut(accelerator.trim())) {
                Ok(message) => {
                    *shortcut_request.borrow_mut() = Some(accelerator.trim().into());
                    status.set_text(&message);
                }
                Err(message) => status.set_text(&message),
            }
        });
    }

    // Device probing updates only the offering, never the saved configuration.
    {
        let weak = Rc::downgrade(&wizard);
        glib::timeout_add_local(Duration::from_millis(120), move || {
            let Some(wizard) = weak.upgrade() else { return glib::ControlFlow::Break };
            if !wizard.window.is_visible() { return glib::ControlFlow::Break }
            match probe_rx.try_recv() {
                Ok(values) => {
                    wizard.backend_detection_done.set(true);
                    *wizard.available.borrow_mut() = values.clone();
                    update_backend_choice(&wizard, &values);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    wizard.backend_detection_done.set(true);
                    update_backend_choice(&wizard, &[]);
                    wizard.backend_status.set_text(tr("Couldn’t detect acceleration. Choose an existing server to continue.",
                        "تعذّر اكتشاف التسريع. اختر خادمًا متاحًا للمتابعة."));
                    glib::ControlFlow::Break
                }
            }
        });
    }
    {
        let weak = Rc::downgrade(&wizard);
        let poll_render = render.clone();
        glib::timeout_add_local(Duration::from_millis(200), move || poll_jobs(&weak, &poll_render));
    }
    if resume_active_jobs(&wizard) {
        wizard.index.set(REVIEW);
        wizard.allow_close.set(false);
    }
    render();
    WINDOW.with(|slot| *slot.borrow_mut() = window.downgrade());
    show_window(&window);
    window
}

fn back_action(wizard: &Rc<Wizard>, render: Rc<dyn Fn()>) {
    // Share the wizard's index instead of cloning the Cell: a cloned Cell is a
    // detached copy, so mutating it would leave the rendered page unchanged.
    let weak = Rc::downgrade(wizard);
    wizard.back.connect_clicked(move |_| {
        let Some(wizard) = weak.upgrade() else { return };
        if installation_pending(&wizard) || wizard.saved.get() { return; }
        wizard.editing_review.set(false);
        wizard.index.set(wizard.index.get().saturating_sub(1));
        wizard.status.set_text("");
        render();
    });
}

fn update_backend_choice(wizard: &Rc<Wizard>, available: &[String]) {
    let Some(recommended) = setup_scope::recommended_backend(available) else {
        let unavailable = gtk::StringList::new(&[tr("Unavailable", "غير متاح")]);
        wizard.controls.backend.set_model(Some(&unavailable));
        wizard.controls.search_backend.set_model(Some(&unavailable));
        wizard.backend_status.set_text(tr("Local embedding is not available in this build. Choose Existing server.",
            "البحث المحلي غير متاح في هذا الإصدار. اختر خادمًا موجودًا."));
        wizard.controls.backend.set_sensitive(false);
        wizard.controls.search_backend.set_sensitive(false);
        return;
    };
    fn backend_name(id: &str) -> &str {
        match id { "cpu" => "CPU", "cuda" => "CUDA", "vulkan" => "Vulkan", "metal" => "Metal", other => other }
    }
    let automatic = tr("Automatic", "تلقائي");
    let mut labels = vec![format!("{automatic} · {}", backend_name(recommended))];
    let ids = std::iter::once("auto".to_string()).chain(available.iter().cloned()).collect::<Vec<_>>();
    labels.extend(available.iter().map(|id| backend_name(id).to_string()));
    let labels = labels.iter().map(String::as_str).collect::<Vec<_>>();
    // Both roles share one detected list, so interactive search follows the
    // same recommendation instead of quietly falling back to CPU.
    wizard.controls.backend.set_model(Some(&gtk::StringList::new(&labels)));
    wizard.controls.search_backend.set_model(Some(&gtk::StringList::new(&labels)));
    let saved = wizard.draft.borrow().embedding.indexing_backend.clone();
    wizard.controls.backend.set_selected(ids.iter().position(|id| id == &saved).map_or(gtk::INVALID_LIST_POSITION, |index| index as u32));
    let saved = wizard.draft.borrow().embedding.search_backend.clone();
    wizard.controls.search_backend.set_selected(ids.iter().position(|id| id == &saved).map_or(gtk::INVALID_LIST_POSITION, |index| index as u32));
    let detected = available.iter().map(|id| backend_name(id)).collect::<Vec<_>>().join(", ");
    wizard.backend_status.set_text(&format!("{}: {detected}", tr("Detected hardware", "الأجهزة المتاحة")));
}

fn next_action(wizard: &Rc<Wizard>, render: Rc<dyn Fn()>, on_saved: Rc<dyn Fn(DecisionSettings)>, on_finish: Rc<dyn Fn(bool)>) {
    let weak = Rc::downgrade(wizard);
    wizard.next.connect_clicked(move |_| {
        let Some(wizard) = weak.upgrade() else { return };
        let current = wizard.index.get();
        if current == APPEARANCE {
            if let Err(message) = wizard.appearance.validate() {
                wizard.status.set_text(message);
                return;
            }
        }
        if current == FILES && !folders::validate(&wizard) { return; }
        if current == ENGINE && !wizard.controls.local_source.is_active() {
            if let Err(error) = server_config(&wizard).validate() {
                wizard.model_tabs.set_visible_child_name("embedding");
                wizard.controls.endpoint.grab_focus();
                wizard.status.set_text(&error);
                return;
            }
        }
        if current == ENGINE && wizard.controls.decision_enabled.is_active() && !wizard.controls.decision_local.is_active() {
            if let Err(error) = wizard.controls.decision_api.settings(&wizard.draft.borrow().decision) {
                wizard.model_tabs.set_visible_child_name("decision");
                wizard.controls.decision_api.endpoint.grab_focus();
                wizard.status.set_text(&error);
                return;
            }
        }
        if current == REVIEW {
            if wizard.saved.get() { wizard.index.set(READY); render(); return; }
            if installation_pending(&wizard) { return; }
            wizard.jobs.borrow_mut().clear();
            wizard.helpers.borrow_mut().clear();
            wizard.download_rows.borrow_mut().clear();
            while let Some(row) = wizard.download_progress.first_child() { wizard.download_progress.remove(&row); }
            wizard.download_progress.set_visible(false);
            wizard.download_status.set_visible(false);
            if let Err(error) = start_selected_jobs(&wizard) {
                wizard.status.set_text(&error);
                return;
            }
            wizard.status.set_text("");
            render();
            return;
        }
        if current == READY {
            if has_active_operations(&wizard) {
                wizard.status.set_text("Wait for selected model/helper jobs, or cancel them before finishing.");
                return;
            }
            if !wizard.saved.get() {
                if let Err(error) = save_configuration(&wizard, &on_saved) {
                    wizard.status.set_text(&error);
                    return;
                }
            }
            let start = wizard.index_now.is_active() && !wizard.draft.borrow().scope.automatic;
            wizard.window.close();
            on_finish(start);
            return;
        }
        wizard.status.set_text("");
        let next = if wizard.editing_review.replace(false) { REVIEW } else { current + 1 };
        wizard.index.set(next);
        render();
    });
}

fn server_config(wizard: &Wizard) -> Embedding {
    let mut config = wizard.draft.borrow().embedding.clone();
    config.source = EmbeddingSource::Server;
    config.endpoint = wizard.controls.endpoint.text().trim().into();
    config.model = wizard.controls.embedding_model.text().trim().into();
    config.model_directory = String::new();
    config
}

fn start_selected_jobs(wizard: &Rc<Wizard>) -> Result<(), String> {
    wizard.allow_close.set(false);
    let c = &wizard.controls;
    // Hold the draft mutable borrow only while normalizing the draft. Every
    // side effect below (job start, helper start, readiness) re-enters Wizard
    // state, so the guard must be dropped first or the RefCell panics.
    let (embedding_folder, ocr_needed, faces_needed, decision_start, decision_key, decision_failure) = {
        let mut draft = wizard.draft.borrow_mut();
        draft.scope = folders::draft(c, draft.scope.has_notes);
        draft.embedding.source = if c.local_source.is_active() { EmbeddingSource::Local } else { EmbeddingSource::Server };
        draft.embedding.model = if c.local_source.is_active() { "embeddinggemma-2".into() } else { c.embedding_model.text().trim().into() };
        draft.embedding.endpoint = c.endpoint.text().trim().into();
        draft.embedding.model_directory = c.model_directory.text().trim().into();
        let backends = std::iter::once("auto".to_string()).chain(wizard.available.borrow().iter().cloned()).collect::<Vec<_>>();
        if draft.embedding.source == EmbeddingSource::Local {
            if !cfg!(feature = "native") {
                return Err("This build has no local embedding runtime. Choose an embedding server.".into());
            }
            if !wizard.backend_detection_done.get() || wizard.available.borrow().is_empty() {
                return Err("Local embedding needs a detected CPU/GPU backend. Wait for detection to finish, choose an available backend, or use an embedding server if this build has none.".into());
            }
            draft.embedding.indexing_backend = backends.get(c.backend.selected() as usize).cloned()
                .ok_or("Choose an available indexing backend or Auto.")?;
            draft.embedding.search_backend = backends.get(c.search_backend.selected() as usize).cloned()
                .ok_or("Choose an available search backend or Auto.")?;
        }
        draft.embedding.validate()?;
        draft.ocr.enabled = c.ocr_enabled.is_active();
        draft.ocr.model = match c.ocr_model.selected() { 1 => "v5", 2 => "v6", _ => "auto" }.into();
        draft.ocr.validate()?;
        draft.faces.enabled = c.face_enabled.is_active();
        let saved_faces = faces::Settings::from_value(&wizard.original);
        let first_setup = SetupRecord::from_settings(&wizard.original).status != SetupStatus::Complete;
        draft.faces.sources = face_sources(&face_folder_input(wizard), &saved_faces.sources, first_setup)?;
        draft.faces.validate().map_err(|e| e.to_string())?;

        let mut decision = Draft::from_settings(&wizard.original).decision;
        decision.enabled = c.decision_enabled.is_active();
        let mut key = None;
        let failure: Option<String> = None;
        draft.selected_decision = decision_model(&c.model_id);
        if decision.enabled {
            if c.decision_local.is_active() {
                decision.source = DecisionSource::Managed;
                configure_local_decision(&mut decision, c, draft.selected_decision);
                decision.validate()?;
            } else {
                (decision, key) = c.decision_api.config(&decision)?;
            }
        }
        draft.decision = decision;
        let scope_values = draft.scope.changes()?;
        validate_selected_sources(&scope_values, &draft.faces)?;
        if draft.embedding.source == EmbeddingSource::Local {
            require_space(&model_folder(&draft.embedding), remaining_artifact_bytes(model_catalog::embedding(), &model_folder(&draft.embedding)), false)?;
        }
        let mut helper_bytes = 0_u64;
        if draft.ocr.enabled && !ocr_ready() { helper_bytes += 1_500_000_000; }
        if draft.faces.enabled && !face_ready() { helper_bytes += 500_000_000; }
        let decision_start = draft.selected_decision
            .filter(|_| draft.decision.enabled && draft.decision.source == DecisionSource::Managed)
            .map(|model| (DecisionSettings::model_package(model), decision_folder(model)));
        if let Some((package, folder)) = &decision_start {
            helper_bytes += remaining_artifact_bytes(package, folder);
        }
        require_space(&snapx::paths::support(), helper_bytes, draft.ocr.enabled || draft.faces.enabled)?;
        let embedding_folder = (draft.embedding.source == EmbeddingSource::Local).then(|| model_folder(&draft.embedding));
        (embedding_folder, draft.ocr.enabled && !ocr_ready(), draft.faces.enabled && !face_ready(), decision_start, key, failure)
    };
    wizard.terminal.set(false);
    wizard.failures.borrow_mut().clear();
    *wizard.decision_key.borrow_mut() = decision_key;
    if let Some(failure) = decision_failure { record_failure(wizard, failure); }
    // A retry must run readiness again; otherwise a previous attempt leaves
    // tests_started set and the state machine advances without probing.
    wizard.tests_started.set(false);
    wizard.tests.borrow_mut().clear();
    if let Some(folder) = embedding_folder { start_model(wizard, model_catalog::embedding(), folder)?; }
    if ocr_needed {
        if let Err(error) = start_helper(wizard, helper_setup::HelperKind::Ocr) {
            wizard.draft.borrow_mut().ocr.enabled = false;
            record_failure(wizard, format!("OCR could not start setup: {error}"));
        }
    }
    if faces_needed {
        if let Err(error) = start_helper(wizard, helper_setup::HelperKind::Faces) {
            wizard.draft.borrow_mut().faces.enabled = false;
            record_failure(wizard, format!("Face search could not start setup: {error}"));
        }
    }
    if let Some((package, folder)) = decision_start {
        if let Err(error) = start_model(wizard, &package, folder) {
            wizard.draft.borrow_mut().decision.enabled = false;
            record_failure(wizard, format!("{} could not start setup: {error}", package.display_name));
        }
    }
    let no_jobs = wizard.jobs.borrow().is_empty() && wizard.helpers.borrow().is_empty();
    if no_jobs {
        wizard.tests_started.set(true);
        begin_readiness_checks(wizard);
    }
    Ok(())
}

fn face_folder_input(wizard: &Wizard) -> String {
    let folders = text(&wizard.controls.face_sources);
    if wizard.controls.face_enabled.is_active() && folders.trim().is_empty()
        && wizard.original.pointer("/faces/sources").is_none()
    {
        return text(&wizard.controls.roots);
    }
    folders
}

fn face_sources(text: &str, saved: &[faces::Source], first_setup: bool) -> Result<Vec<faces::Source>, String> {
    let parsed = folder_settings::parse([text, "", "", "", ""])?;
    Ok(parsed["roots"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|path| {
        let path = PathBuf::from(path);
        saved.iter().find(|source| snapx::paths::standardize(&source.path) == path).cloned()
            .unwrap_or_else(|| faces::Source { path, documents: first_setup, videos: first_setup, ..Default::default() })
    }).collect())
}

fn configure_local_decision(config: &mut DecisionSettings, c: &Controls, model: Option<DecisionModelId>) {
    config.managed.device = (!c.device.text().trim().is_empty()).then(|| c.device.text().trim().into());
    config.select_managed_model(model.unwrap_or_default());
}

fn start_model(wizard: &Rc<Wizard>, package: &Package, destination: PathBuf) -> Result<(), String> {
    let coordinator = provisioning::Coordinator::global();
    match coordinator.start(package, destination.clone()) {
        Ok(job) => wizard.jobs.borrow_mut().push(job),
        Err(provisioning::StartError::AlreadyRunning(_)) => {
            wizard.jobs.borrow_mut().push(coordinator.subscribe(package.id, &destination).ok_or("The installation stopped before setup could subscribe.")?);
        }
        Err(error) => return Err(error.to_string()),
    }
    Ok(())
}

fn start_helper(wizard: &Rc<Wizard>, kind: helper_setup::HelperKind) -> Result<(), String> {
    let job = match kind {
        helper_setup::HelperKind::Ocr => helper_setup::start_ocr(&wizard.draft.borrow().ocr.model)?,
        helper_setup::HelperKind::Faces => helper_setup::start_faces()?,
    };
    wizard.helpers.borrow_mut().push((kind, Some(job)));
    Ok(())
}

fn open_download_folder(destination: &Path, opener: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let metadata = std::fs::metadata(destination).map_err(|error| format!("{}\n{} ({error})",
        tr("Cannot access the download folder. Check the location and try again.",
            "تعذر الوصول إلى مجلد التنزيل. تحقق من المسار وحاول مجددًا."), destination.display()))?;
    if !metadata.is_dir() {
        return Err(format!("{}\n{}", tr("The download location must be a folder.",
            "يجب أن يكون موقع التنزيل مجلدًا."), destination.display()));
    }
    // The platform opener receives the original OS path as one argument, even for
    // custom model locations containing spaces or non-UTF-8 filenames.
    let result = Command::new(opener).arg(destination).stdin(Stdio::null()).stdout(Stdio::null())
        .stderr(Stdio::piped()).output().map_err(|error| format!("{}\n{} ({error})",
            tr("Could not start the file manager. Open this folder manually:",
                "تعذر تشغيل مدير الملفات. افتح هذا المجلد يدويًا:"), destination.display()))?;
    if result.status.success() { return Ok(()); }
    let detail = String::from_utf8_lossy(&result.stderr);
    let reason = detail.lines().find(|line| !line.trim().is_empty())
        .map(str::to_owned).unwrap_or_else(|| result.status.to_string());
    Err(format!("{}\n{} ({reason})", tr("The file manager could not open this folder. Check its permissions and try again.",
        "تعذّر على مدير الملفات فتح هذا المجلد. تحقق من صلاحياته وحاول مجددًا."), destination.display()))
}

fn render_downloads(wizard: &Wizard, snapshots: &[provisioning::JobSnapshot]) {
    let mut rows = wizard.download_rows.borrow_mut();
    while rows.len() < snapshots.len() {
        let snapshot = &snapshots[rows.len()];
        let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let label = note_label("");
        label.set_hexpand(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        header.append(&label);
        let title = tr("Open download folder", "فتح مجلد التنزيل");
        let open = gtk::Button::with_label(title);
        open.set_widget_name("setup-open-download-folder");
        open.set_valign(gtk::Align::Center);
        open.set_tooltip_text(Some(&snapshot.destination.to_string_lossy()));
        super::shortcuts::set_accessible_label(&open, &format!("{title} · {}", snapshot.display_name));
        let destination = snapshot.destination.clone();
        let status = wizard.status.downgrade();
        open.connect_clicked(move |button| {
            let destination = destination.clone();
            let status = status.clone();
            if let Some(status) = status.upgrade() { status.set_text(""); }
            button.set_sensitive(false);
            let button = button.downgrade();
            glib::MainContext::default().spawn_local(async move {
                let result = gtk::gio::spawn_blocking(move || {
                    open_download_folder(&destination, Path::new(snapx_app::actions::opener()))
                }).await.unwrap_or_else(|_| Err(tr("Could not open the folder. Please try again.",
                    "تعذر فتح المجلد. حاول مجددًا.").into()));
                if let Some(button) = button.upgrade() { button.set_sensitive(true); }
                if let (Err(error), Some(status)) = (result, status.upgrade()) { status.set_text(&error); }
            });
        });
        header.append(&open);
        row.append(&header);
        let bar = gtk::ProgressBar::new();
        bar.set_widget_name("setup-model-progress");
        super::shortcuts::set_accessible_label(&bar, snapshot.display_name);
        row.append(&bar);
        wizard.download_progress.append(&row);
        rows.push((label, bar));
    }
    let now = Instant::now();
    for ((label, bar), snapshot) in rows.iter().zip(snapshots) {
        let fraction = snapshot.received_bytes.min(snapshot.total_bytes) as f64 / snapshot.total_bytes.max(1) as f64;
        let state = match snapshot.state {
            JobState::Waiting => "Waiting",
            JobState::Downloading if fraction == 1.0 => "Verifying",
            JobState::Downloading => "Downloading",
            JobState::Verifying => "Verifying",
            JobState::Installing => "Installing",
            JobState::Testing => "Testing",
            JobState::Ready => "Ready",
            JobState::Cancelled => "Cancelled",
            JobState::Failed => "Failed",
        };
        let mut detail = format!("{} · {state} · {:.0}% · {} / {}", snapshot.display_name, fraction * 100.0,
            setup_scope::format_bytes(snapshot.received_bytes), setup_scope::format_bytes(snapshot.total_bytes));
        if state == "Downloading" {
            if let Some(eta) = snapshot.download_eta(now) {
                let seconds = eta.as_secs().max(1);
                let time = if seconds < 60 { format!("{seconds} s") }
                    else if seconds < 3600 { format!("{} min", seconds.div_ceil(60)) }
                    else { format!("{} h {} min", seconds / 3600, seconds % 3600 / 60) };
                detail.push_str(&format!(" · ETA ~{time}"));
            } else {
                detail.push_str(" · Estimating time remaining…");
            }
        }
        if let Some(message) = snapshot.error.as_ref().or(snapshot.restart_explanation.as_ref()) {
            detail.push('\n');
            detail.push_str(message);
        }
        if label.text() != detail { label.set_text(&detail); }
        bar.set_fraction(fraction);
    }
    wizard.download_progress.set_visible(!snapshots.is_empty());
}

fn poll_jobs(wizard: &std::rc::Weak<Wizard>, render: &Rc<dyn Fn()>) -> glib::ControlFlow {
    let Some(wizard) = wizard.upgrade() else { return glib::ControlFlow::Break };
    if !wizard.window.is_visible() { return glib::ControlFlow::Break }
    if !installation_pending(&wizard) { return glib::ControlFlow::Continue; }
    let mut messages = Vec::new();
    let snapshots: Vec<_> = wizard.jobs.borrow().iter().map(Job::snapshot).collect();
    let model_pending = snapshots.iter().any(|snapshot| !snapshot.state.is_terminal());
    render_downloads(&wizard, &snapshots);
    let mut helper_pending = false;
    for (kind, _) in wizard.helpers.borrow().iter() {
        if let Some(snapshot) = helper_setup::snapshot(*kind) {
            messages.push(format!("{}: {}", snapshot.label, snapshot.stage));
            if snapshot.active { helper_pending = true; }
            if let Some(error) = snapshot.error { messages.push(error); }
        }
    }
    let has_jobs = !snapshots.is_empty() || !wizard.helpers.borrow().is_empty();
    if (has_jobs || wizard.tests_started.get()) && !model_pending && !helper_pending {
        if !wizard.tests_started.replace(true) { begin_readiness_checks(&wizard); }
        poll_readiness_tests(&wizard);
        if wizard.tests.borrow().is_empty() && !wizard.terminal.replace(true) {
            for snapshot in snapshots {
                if snapshot.state == JobState::Failed || snapshot.state == JobState::Cancelled {
                    let error = snapshot.error.unwrap_or_else(|| "Cancelled before package verification completed.".into());
                    record_failure(&wizard, format!("{}: {error}", snapshot.display_name));
                }
            }
            for (kind, _) in wizard.helpers.borrow().iter() {
                if let Some(snapshot) = helper_setup::snapshot(*kind) {
                    if !snapshot.finished && !snapshot.active {
                        record_failure(&wizard, helper_failure(*kind, &snapshot));
                    }
                }
            }
            wizard.index.set(READY);
        }
    }
    if !wizard.tests.borrow().is_empty() { messages.push("Checking the decision model…".into()); }
    wizard.download_status.set_visible(!messages.is_empty());
    wizard.download_status.set_text(&messages.join("\n"));
    render();
    glib::ControlFlow::Continue
}

fn resume_active_jobs(wizard: &Rc<Wizard>) -> bool {
    let coordinator = provisioning::Coordinator::global();
    let mut active = coordinator.snapshots();
    active.sort_by(|a, b| a.display_name.cmp(b.display_name));
    let mut resumed = false;
    for snapshot in active {
        if snapshot.state.is_terminal() { continue; }
        let Some(job) = coordinator.subscribe(snapshot.package_id, &snapshot.destination) else { continue };
        wizard.jobs.borrow_mut().push(job);
        if snapshot.package_id == model_catalog::embedding().id {
            wizard.draft.borrow_mut().embedding.source = EmbeddingSource::Local;
        } else if let Some(model) = DecisionModelId::ALL.iter().copied().find(|model| model.alias() == snapshot.package_id) {
            let mut draft = wizard.draft.borrow_mut();
            draft.selected_decision = Some(model);
            draft.decision.enabled = true;
            draft.decision.source = DecisionSource::Managed;
            configure_local_decision(&mut draft.decision, &wizard.controls, Some(model));
            wizard.controls.decision_enabled.set_active(true);
            wizard.controls.decision_local.set_active(true);
            if let Some(index) = DecisionModelId::ALL.iter().position(|id| *id == model) {
                wizard.controls.model_id.set_selected(index as u32);
            }
        }
        resumed = true;
    }
    for kind in [helper_setup::HelperKind::Ocr, helper_setup::HelperKind::Faces] {
        if helper_setup::snapshot(kind).is_some_and(|job| job.active) {
            if matches!(kind, helper_setup::HelperKind::Ocr) { wizard.draft.borrow_mut().ocr.enabled = true; }
            else { wizard.draft.borrow_mut().faces.enabled = true; }
            wizard.helpers.borrow_mut().push((kind, None));
            resumed = true;
        }
    }
    resumed
}

fn has_active_operations(wizard: &Wizard) -> bool {
    wizard.jobs.borrow().iter().any(|job| !job.snapshot().state.is_terminal())
        || wizard.helpers.borrow().iter().any(|(kind, _)| helper_setup::snapshot(*kind).is_some_and(|snapshot| snapshot.active))
        || !wizard.tests.borrow().is_empty()
}

fn installation_pending(wizard: &Wizard) -> bool {
    !wizard.terminal.get() && (wizard.tests_started.get()
        || !wizard.jobs.borrow().is_empty() || !wizard.helpers.borrow().is_empty())
}

fn cancel_operations(wizard: &Rc<Wizard>) {
    for job in wizard.jobs.borrow().iter() { job.cancel(); }
    for (_, job) in wizard.helpers.borrow().iter() {
        if let Some(job) = job { job.cancel(); }
    }
    helper_setup::cancel_all();
    for job in wizard.tests.borrow().iter() { job.cancel.store(true, std::sync::atomic::Ordering::Release); }
    wizard.tests.borrow_mut().clear();
    wizard.test_generation.set(wizard.test_generation.get().wrapping_add(1));
    wizard.draft.borrow_mut().decision.enabled = false;
    let _ = snapx::launcher_runtime::decision_runtime::ManagedDecision::global().stop();
    wizard.status.set_text("Cancelling installation. Completed, verified files are kept.");
}

fn defer_and_close(wizard: &Rc<Wizard>) -> Result<(), String> {
    if !wizard.saved.get() && SetupRecord::from_settings(&wizard.original).status == SetupStatus::NotStarted {
        SetupRecord::save(&wizard.settings_path, SetupStatus::Deferred)?;
    }
    wizard.allow_close.set(true);
    wizard.window.close();
    Ok(())
}

fn begin_readiness_checks(wizard: &Rc<Wizard>) {
    let draft = wizard.draft.borrow().clone();
    if !draft.decision.enabled { return; }
    if draft.decision.source == DecisionSource::Managed && draft.selected_decision.is_some_and(|model|
        wizard.jobs.borrow().iter().any(|job| {
            let snapshot = job.snapshot();
            snapshot.package_id == model.alias() && snapshot.state != JobState::Ready
        }))
    {
        wizard.draft.borrow_mut().decision.enabled = false;
        record_failure(wizard, "Decision model artifacts failed verification or were cancelled. Decision assistance stays Off.".into());
        return;
    }
    let config = draft.decision.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let generation = wizard.test_generation.get().wrapping_add(1);
    wizard.test_generation.set(generation);
    let cancel = Arc::new(AtomicBool::new(false));
    wizard.tests.borrow_mut().push(ReadinessJob { generation, cancel: cancel.clone(), events: receiver });
    std::thread::spawn(move || {
        let manager = (config.source == DecisionSource::Managed)
            .then(snapx::launcher_runtime::decision_runtime::ManagedDecision::global);
        let result = (|| {
            let mut config = config;
            config.enabled = true;
            let ready = if let Some(manager) = manager {
                Some(config.start_runtime(&manager, &cancel)?.1)
            } else { None };
            let mut transport = config.transport(ready.as_ref().map(|r| r.endpoint.as_str()), ready.as_ref().map(|r| r.model.as_str()))?;
            transport.timeout_ms = transport.timeout_ms.max(10_000);
            let result = snapx::decision::backend::probe(&transport, &cancel).map_err(|e| e.to_string())?;
            if !result.ready { return Err("The selected decision model did not pass its native typed protocol test.".into()); }
            Ok(format!("{} passed {} protocol readiness ({}).", config.api.model, result.protocol, if result.capabilities.native_probabilities { "native probabilities" } else { "structured decision output" }))
        })();
        // Surface the owned runtime's state and last log lines so a failed
        // readiness check is actionable instead of a bare timeout.
        let result = result.map_err(|error: String| {
            let Some(manager) = manager else { return error };
            let snapshot = manager.snapshot();
            let tail = snapshot.log_tail.iter().rev().take(4).rev().cloned().collect::<Vec<_>>().join(" | ");
            if tail.is_empty() { format!("{error} (runtime {})", snapshot.state) }
            else { format!("{error} (runtime {}; {tail})", snapshot.state) }
        });
        let _ = sender.send(result);
    });
}

fn helper_failure(kind: helper_setup::HelperKind, snapshot: &helper_setup::HelperSnapshot) -> String {
    let feature = match kind {
        helper_setup::HelperKind::Ocr => tr("Text in images", "النص داخل الصور"),
        helper_setup::HelperKind::Faces => tr("Face search", "البحث عن الوجوه"),
    };
    let reason = snapshot.error.as_deref().unwrap_or(&snapshot.stage);
    format!("{feature} · {reason}. {}", tr("This feature will stay off.", "ستظل هذه الميزة متوقفة."))
}

fn record_failure(wizard: &Rc<Wizard>, failure: String) {
    let mut failures = wizard.failures.borrow_mut();
    if !failures.contains(&failure) { failures.push(failure); }
}

fn poll_readiness_tests(wizard: &Rc<Wizard>) {
    loop {
        let result = {
            let tests = wizard.tests.borrow();
            match tests.first() {
                Some(job) if job.generation != wizard.test_generation.get() => Some(Ok(String::new())),
                Some(job) => match job.events.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Err("Decision readiness worker stopped unexpectedly.".into())),
                },
                None => return,
            }
        };
        let Some(result) = result else { return; };
        wizard.tests.borrow_mut().remove(0);
        match result {
            Ok(_) => {},
            Err(error) => {
                wizard.draft.borrow_mut().decision.enabled = false;
                record_failure(wizard, format!("Decision assistance is unavailable: {error}. It will stay Off."));
            }
        }
    }
}

fn save_configuration(wizard: &Rc<Wizard>, on_saved: &Rc<dyn Fn(DecisionSettings)>) -> Result<(), String> {
    let mut draft = wizard.draft.borrow_mut();
    let mut failed = wizard.failures.borrow_mut();
    for job in wizard.jobs.borrow().iter() {
        let snapshot = job.snapshot();
        if snapshot.state == JobState::Failed || snapshot.state == JobState::Cancelled {
            let message = snapshot.error.unwrap_or_else(|| "Cancelled before package verification completed.".into());
            if snapshot.package_id == model_catalog::embedding().id {
                if draft.embedding.source == EmbeddingSource::Local {
                    return Err(format!("EmbeddingGemma 2 is not ready: {message}. Nothing was saved; retry the download or choose an embedding server."));
                }
            } else {
                draft.decision.enabled = false;
                failed.push(format!("{} is not ready: {message}. Decision assistance stays Off.", snapshot.display_name));
            }
        }
    }
    for kind in [helper_setup::HelperKind::Ocr, helper_setup::HelperKind::Faces] {
        // Only jobs started by this run matter; the helper registry is
        // process-global and retains snapshots from earlier sessions.
        if !wizard.helpers.borrow().iter().any(|(started, _)| *started == kind) { continue; }
        if let Some(snapshot) = helper_setup::snapshot(kind) {
            if !snapshot.finished {
                if snapshot.active { return Err(format!("{} is still installing. Wait or cancel it before saving.", snapshot.label)); }
                let message = helper_failure(kind, &snapshot);
                if !failed.contains(&message) { failed.push(message); }
                match kind {
                    helper_setup::HelperKind::Ocr => draft.ocr.enabled = false,
                    helper_setup::HelperKind::Faces => draft.faces.enabled = false,
                }
            }
        }
    }
    if draft.embedding.source == EmbeddingSource::Local && !model_ready(model_catalog::embedding(), &model_folder(&draft.embedding)) {
        return Err("EmbeddingGemma 2 is not ready. Nothing was saved; retry the download or choose an embedding server.".into());
    }
    draft.decision.validate()?;
    draft.ocr.validate()?;
    draft.faces.validate().map_err(|e| e.to_string())?;
    let mut changes = draft.scope.changes()?;
    let original_appearance = Preferences::from_settings(&wizard.original).changes();
    changes.extend(wizard.appearance.validate()?.changes().into_iter()
        .filter(|(key, value)| original_appearance.get(key) != Some(value)));
    changes.extend(draft.embedding.changes());
    changes.extend(draft.ocr.changes());
    changes.extend(draft.decision.changes());
    changes.insert("faces".into(), serde_json::to_value(&draft.faces).map_err(|e| e.to_string())?);
    let actual = SetupRecord::complete(&wizard.settings_path, &wizard.original, changes, DecisionSettings::from_settings)?;
    if let Some(key) = wizard.decision_key.borrow_mut().take() {
        let mut path = key.into_temp_path();
        path.disable_cleanup(true);
    }
    // The refresh callback below re-enters launcher state; release these
    // guards first so a callback that reads the draft cannot panic.
    drop(draft);
    drop(failed);
    wizard.saved.set(true);
    on_saved(actual);
    Ok(())
}

fn model_ready(package: &Package, folder: &Path) -> bool {
    package.artifacts.iter().all(|artifact| {
        let path = folder.join(artifact.destination_name);
        path.is_file() && path.metadata().is_ok_and(|m| m.len() == artifact.bytes)
            && snapx::model_files::sha256(&path).is_ok_and(|digest| digest == artifact.sha256)
    })
}

fn model_folder(embedding: &Embedding) -> PathBuf {
    if embedding.model_directory.trim().is_empty() { snapx::model_files::installed() } else { snapx::paths::expand(&embedding.model_directory) }
}

fn decision_folder(model: DecisionModelId) -> PathBuf {
    DecisionSettings::model_folder(model)
}

fn ocr_ready() -> bool { snapx::paths::support().join("ocr/bin/snapx-ocr").is_file() }
fn face_ready() -> bool { faces::available() }

fn render_model_details(drop: &gtk::DropDown, label: &gtk::Label) {
    let Some(selected) = decision_model(drop) else { label.set_text(""); return; };
    let package = selected.package();
    label.set_text(&format!("{} · {} · {}", selected.alias(), setup_scope::format_bytes(package.total_bytes()),
        tr("Engine and model files managed automatically", "يُدار المحرك وملفات النموذج تلقائيًا")));
}

fn find_named_label(widget: &gtk::Widget, name: &str) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() { if label.widget_name() == name { return Some(label.clone()); } }
    let mut child = widget.first_child();
    while let Some(widget) = child { if let Some(found) = find_named_label(&widget, name) { return Some(found); } child = widget.next_sibling(); }
    None
}

fn find_named_toggle(widget: &gtk::Widget, name: &str) -> Option<gtk::CheckButton> {
    if let Some(check) = widget.downcast_ref::<gtk::CheckButton>() { if check.widget_name() == name { return Some(check.clone()); } }
    let mut child = widget.first_child();
    while let Some(widget) = child { if let Some(found) = find_named_toggle(&widget, name) { return Some(found); } child = widget.next_sibling(); }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setup_download_folder_opens_each_exact_destination_during_transfer() {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let recorder = root.path().join("file manager");
        std::fs::write(&recorder, b"#!/bin/sh\n[ \"$#\" = 1 ] || exit 23\nprintf '%s' \"$1\" > \"$1/opened-path\"\n").unwrap();
        std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let embedding = root.path().join("custom $(example) 'search'");
        #[cfg(target_os = "linux")]
        let decision = root.path().join(std::ffi::OsStr::from_bytes(b"resumed decision \xff"));
        #[cfg(not(target_os = "linux"))]
        let decision = root.path().join("نموذج القرار المستأنف");
        for destination in [&embedding, &decision] {
            std::fs::create_dir(destination).unwrap();
            let partial = destination.join(".still-downloading.part");
            std::fs::write(&partial, b"partial data").unwrap();
            open_download_folder(destination, &recorder).unwrap();
            assert_eq!(std::fs::read(destination.join("opened-path")).unwrap(), destination.as_os_str().as_bytes());
            assert_eq!(std::fs::read(&partial).unwrap(), b"partial data");
        }
        // Missing directories, regular files, and rejected desktop launches are surfaced.
        for destination in [root.path().join("missing"), recorder.clone()] {
            let error = open_download_folder(&destination, &recorder).unwrap_err();
            assert!(error.contains(&*destination.to_string_lossy()));
        }
        let error = open_download_folder(&embedding, Path::new("/usr/bin/false")).unwrap_err();
        assert!(error.contains(&*embedding.to_string_lossy()));
    }

    #[test]
    fn setup_feature_defaults_apply_to_new_and_deferred_configurations() {
        for settings in [json!({}), json!({"setup": {"status": "deferred"}})] {
            let draft = Draft::from_settings(&settings);
            assert!(draft.ocr.enabled);
            assert_eq!(draft.ocr.model, "auto");
            assert!(draft.faces.enabled);
            assert!(draft.faces.pdf_pages);
            assert!(draft.faces.embedded_images);
            assert!(draft.scope.code_enabled);
            assert!(draft.scope.excluded_types.is_empty());
            assert!(draft.decision.enabled);
            assert_eq!(draft.decision.source, DecisionSource::Managed);
            assert_eq!(draft.selected_decision, Some(DecisionModelId::D3LiteQ8));
            assert_eq!(draft.embedding.search_backend, "auto");
        }
        let draft = Draft::from_settings(&json!({
            "setup": {"status": "deferred"},
            "ocr": {"enabled": false, "model": "v6"},
            "faces": {"enabled": false, "pdf_pages": false},
            "code_roots": [],
            "decision": {"enabled": false, "source": "api"},
            "embedding_search_backend": "cpu",
        }));
        assert!(!draft.ocr.enabled);
        assert_eq!(draft.ocr.model, "v6");
        assert!(!draft.faces.enabled);
        assert!(!draft.faces.pdf_pages);
        assert!(!draft.scope.code_enabled);
        assert!(!draft.decision.enabled);
        assert_eq!(draft.decision.source, DecisionSource::Api);
        assert_eq!(draft.embedding.search_backend, "cpu");

        let existing = Draft::from_settings(&json!({"onboarded": true}));
        assert!(!existing.faces.enabled);
        assert!(!existing.decision.enabled);
        assert!(!existing.faces.pdf_pages);
        assert!(!existing.scope.code_enabled);
    }

    #[test]
    fn setup_face_defaults_persist_all_searchable_source_kinds() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_str().unwrap();
        let mut draft = Draft::from_settings(&json!({}));
        draft.scope.roots = root.into();
        draft.faces.sources = face_sources(root, &[], true).unwrap();
        let mut changes = draft.scope.changes().unwrap();
        changes.insert("faces".into(), serde_json::to_value(&draft.faces).unwrap());
        changes.extend(draft.ocr.changes());
        changes.extend(draft.decision.changes());
        changes.extend(draft.embedding.changes());
        let path = directory.path().join("settings.json");
        let saved = SetupRecord::complete(&path, &json!({}), changes, |saved| Ok(saved.clone())).unwrap();
        assert_eq!(saved["setup"]["status"], "complete");
        assert_eq!(saved["roots"], saved["code_roots"]);
        assert_eq!(saved["decision"]["enabled"], true);
        assert!(ocr::Config::from_settings(&saved).enabled);
        let faces = faces::Settings::effective(&saved);
        assert!(faces.enabled && faces.pdf_pages && faces.embedded_images);
        for name in ["photo.jpg", "scan.pdf", "document.docx", "video.mp4"] {
            assert!(faces.kind(&directory.path().join(name)).is_some(), "{name}");
        }
    }

    #[test]
    fn setup_face_defaults_preserve_existing_source_choices() {
        let directory = tempfile::tempdir().unwrap();
        let source = faces::Source { path: directory.path().into(), ..Default::default() };
        let root = directory.path().to_str().unwrap();
        assert_eq!(face_sources(root, &[source.clone()], true).unwrap(), vec![source.clone()]);
        assert_eq!(face_sources(root, &[], false).unwrap(), vec![source]);
    }

    #[test]
    fn setup_api_key_is_private_and_cleaned_up_until_committed() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let key = stage_decision_key(directory.path(), "fixture-key").unwrap();
        let path = key.path().to_owned();
        assert_eq!(key.as_file().metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fixture-key");
        drop(key);
        assert!(!path.exists());
        assert!(stage_decision_key(directory.path(), "invalid\nkey").is_err());
    }
}
