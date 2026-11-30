use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use crate::embedding_settings::{self, Embedding, Source, PROVIDERS};
use crate::model_download;
use crate::settings_overview;

/// The Embedding page's widgets: the source choice, the server's address, and the model download for local use.
pub struct Page {
    pub root: gtk::Box,
    /// What the user sees now, compared with the window's opening snapshot.
    pub snapshot: Rc<dyn Fn() -> Vec<String>>,
    /// The validated choice to save; the error is shown in the window's footer.
    pub config: Rc<dyn Fn() -> Result<Embedding, String>>,
    /// Stops a model download, for a restart that must not race it.
    pub cancel_download: Rc<dyn Fn()>,
    /// Whether a model download is running.
    pub downloading: Rc<dyn Fn() -> bool>,
}

pub fn build(window: &gtk::Window, settings: &Value, parallel: &gtk::SpinButton) -> Page {

    let current = Embedding::from_settings(settings);
    let root = crate::settings_page();
    crate::settings_heading(&root, "Embedding model",
                            "Choose what turns text, pictures and sound into the vectors search compares.");
    let labels: Vec<&str> = PROVIDERS.iter().map(|provider| crate::localization::text(provider.label)).collect();
    let source = gtk::DropDown::from_strings(&labels);
    source.set_widget_name("embedding-source");
    source.set_selected(current.provider_index() as u32);
    let choice = crate::settings_group(&root);
    crate::settings_control(&choice, "Embedding service", &source);
    crate::settings_control(&choice, "Parallel embedding requests", parallel);

    // MARK: The model inside Snapx

    let local = gtk::Box::new(gtk::Orientation::Vertical, 8);
    crate::settings_heading(&local, "Model files",
                            "EmbeddingGemma 2 runs inside Snapx with llama.cpp: the files are read here and nothing is sent.");
    let directory = gtk::Entry::new();
    directory.set_widget_name("embedding-model-directory");
    directory.set_text(&current.model_directory);
    directory.set_placeholder_text(Some(&snapx::paths::tilde(&snapx::model_files::installed())));
    directory.set_hexpand(true);
    let choose_folder = gtk::Button::with_label(crate::localization::text("Choose…"));
    let open_folder = gtk::Button::with_label(crate::localization::text("Open Folder"));
    let location = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    location.append(&directory); location.append(&choose_folder); location.append(&open_folder);
    let group = crate::settings_group(&local);
    crate::settings_control(&group, "Model directory", &location);
    if let Some(override_path) = std::env::var_os("SNAPX_MODELS").filter(|value| !value.is_empty()) {
        let note = gtk::Label::new(Some(&crate::localization::format!("SNAPX_MODELS overrides this setting: {}", std::path::PathBuf::from(override_path).display())));
        note.set_xalign(0.0); note.set_wrap(true); note.add_css_class("dim-label");
        local.append(&note);
    }
    {
        let parent = window.downgrade(); let directory = directory.clone();
        choose_folder.connect_clicked(move |_| {
            let Some(parent) = parent.upgrade() else { return };
            let chooser = gtk::FileChooserNative::new(Some(crate::localization::text("Choose model directory")), Some(&parent),
                gtk::FileChooserAction::SelectFolder, Some(crate::localization::text("Choose")), Some(crate::localization::text("Cancel")));
            let directory = directory.downgrade();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept {
                    if let (Some(directory), Some(path)) = (directory.upgrade(), chooser.file().and_then(|file| file.path())) {
                        if let Some(path) = path.to_str() { directory.set_text(path); }
                    }
                }
                chooser.destroy();
            });
            chooser.show();
        });
    }
    {
        let directory = directory.clone();
        open_folder.connect_clicked(move |_| crate::open_path(&model_folder(&directory.text()).display().to_string()));
    }
    let model_status = gtk::Label::new(Some(&model_line(&model_folder(&directory.text()))));
    model_status.set_wrap(true); model_status.set_max_width_chars(55); model_status.set_xalign(0.0); model_status.set_selectable(true);
    local.append(&model_status);
    {
        let status = model_status.clone();
        directory.connect_changed(move |entry| status.set_text(&model_line(&model_folder(&entry.text()))));
    }
    let backend_group = crate::settings_group(&local);
    let (index_backend, index_choices) = backend_dropdown(&current.indexing_backend);
    let (search_backend, search_choices) = backend_dropdown(&current.search_backend);
    index_backend.set_widget_name("embedding-indexing-backend");
    search_backend.set_widget_name("embedding-search-backend");
    crate::settings_control(&backend_group, "Indexing backend", &index_backend);
    crate::settings_control(&backend_group, "Search backend", &search_backend);
    let backend_status = gtk::Label::new(Some(crate::localization::text("Detecting available embedding hardware…")));
    backend_status.set_xalign(0.0); backend_status.set_wrap(true); backend_status.add_css_class("dim-label");
    local.append(&backend_status);
    let available = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let detected = Rc::new(Cell::new(false));
    {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            #[cfg(feature = "native")]
            let choices: Vec<String> = snapx::llama::available_backends().into_iter().map(str::to_string).collect();
            #[cfg(not(feature = "native"))]
            let choices: Vec<String> = Vec::new();
            let _ = sender.send(choices);
        });
        let weak = window.downgrade(); let available = available.clone(); let detected = detected.clone();
        let status = backend_status.clone();
        let index = index_backend.clone(); let index_choices = index_choices.clone();
        let search = search_backend.clone(); let search_choices = search_choices.clone();
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) { return glib::ControlFlow::Break; }
            match receiver.try_recv() {
                Ok(choices) => {
                    update_backends(&index, &index_choices, &choices);
                    update_backends(&search, &search_choices, &choices);
                    status.set_text(crate::localization::text(if choices.is_empty() { "Local embedding is not available in this build." }
                        else { "Auto chooses a detected GPU when available, otherwise CPU. SNAPX_DEVICE overrides these choices." }));
                    *available.borrow_mut() = choices;
                    detected.set(true);
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => {
                    status.set_text(crate::localization::text("Could not detect embedding hardware."));
                    detected.set(true);
                    glib::ControlFlow::Break
                }
            }
        });
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let download = gtk::Button::with_label(crate::localization::text("Download missing model files"));
    download.set_tooltip_text(Some(crate::localization::text("Downloads up to 865 MB from Hugging Face and verifies each file before installation.")));
    let cancel_download = gtk::Button::with_label(crate::localization::text("Cancel download"));
    cancel_download.set_sensitive(false);
    buttons.append(&download); buttons.append(&cancel_download);
    local.append(&buttons);
    let download_message = gtk::Label::new(None);
    download_message.set_wrap(true); download_message.set_max_width_chars(55); download_message.set_xalign(0.0);
    local.append(&download_message);
    let credits = gtk::Label::new(Some(crate::localization::text("EmbeddingGemma 2 by Google (Apache 2.0), run by llama.cpp (MIT).")));
    credits.set_wrap(true); credits.set_max_width_chars(55); credits.set_xalign(0.0); credits.add_css_class("dim-label");
    local.append(&credits);

    let job = Rc::new(std::cell::RefCell::new(None::<model_download::Download>));
    {
        let job = job.clone(); let cancel = cancel_download.clone(); let message = download_message.clone();
        let directory = directory.clone();
        download.connect_clicked(move |button| {
            if job.borrow().is_some() { return; }
            let mut config = Embedding::from_fields("local", "", "");
            config.model_directory = directory.text().trim().to_string();
            if let Err(error) = config.validate() { message.set_text(&error); return; }
            let folder = model_folder(&directory.text());
            *job.borrow_mut() = Some(model_download::start(folder.clone()));
            message.set_text(&crate::localization::format!("Starting model download to {}…", folder.display())); button.set_sensitive(false); cancel.set_sensitive(true);
        });
    }
    {
        let job = job.clone();
        cancel_download.connect_clicked(move |button| { if let Some(job) = job.borrow().as_ref() { job.cancel(); button.set_sensitive(false); } });
    }
    {
        let weak = window.downgrade(); let job = job.clone(); let message = download_message.clone();
        let download = download.clone(); let cancel = cancel_download.clone(); let details = model_status.clone(); let directory = directory.clone();
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) {
                if let Some(job) = job.borrow().as_ref() { job.cancel(); }
                return glib::ControlFlow::Break;
            }
            let mut finished = false;
            if let Some(active) = job.borrow().as_ref() {
                loop {
                    let event = match active.events.try_recv() {
                        Ok(event) => event,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            if !finished { message.set_text(crate::localization::text("Model download stopped unexpectedly.")); }
                            finished = true;
                            break;
                        }
                    };
                    use model_download::Event;
                    match event {
                        Event::Started { total_bytes } => message.set_text(&crate::localization::format!("Preparing up to {:.0} MB…", total_bytes as f64 / 1_000_000.0)),
                        Event::FileStarted { name, bytes, cached } => message.set_text(&format!("{} {name} ({:.0} MB)…", if cached { "Checking cached" } else { "Downloading" }, bytes as f64 / 1_000_000.0, name = name)),
                        Event::Progress { name, bytes, total } => message.set_text(&format!("{name}: {:.0}%", (bytes as f64 / total.max(1) as f64) * 100.0, name = name)),
                        Event::FileReady { name } => message.set_text(&crate::localization::format!("Verified {name}", name = name)),
                        Event::Existing { name } => message.set_text(&crate::localization::format!("Existing file left unchanged: {name}", name = name)),
                        Event::Finished => { message.set_text(crate::localization::text("Download finished; existing files were left unchanged.")); finished = true; },
                        Event::Cancelled => { message.set_text(crate::localization::text("Download cancelled.")); finished = true; },
                        Event::Failed(error) => { message.set_text(&crate::localization::format!("Download failed: {error}", error = error)); finished = true; },
                    }
                }
            }
            if finished {
                job.borrow_mut().take(); download.set_sensitive(true); cancel.set_sensitive(false);
                details.set_text(&model_line(&model_folder(&directory.text())));
            }
            glib::ControlFlow::Continue
        });
    }

    // MARK: A server on this machine or the local network

    let server = gtk::Box::new(gtk::Orientation::Vertical, 8);
    crate::settings_heading(&server, "Embedding server",
                            "Any OpenAI-compatible /v1/embeddings server: llama-swap, llama.cpp, LM Studio, Ollama, or another on this computer or the local network.");
    let endpoint = gtk::Entry::new();
    endpoint.set_text(&current.url());
    endpoint.set_placeholder_text(Some(embedding_settings::DEFAULT_ENDPOINT));
    endpoint.set_width_chars(38);
    let model = gtk::Entry::new();
    model.set_text(&current.model);
    model.set_placeholder_text(Some(embedding_settings::DEFAULT_MODEL));
    model.set_width_chars(22);
    let server_group = crate::settings_group(&server);
    crate::settings_control(&server_group, "Endpoint", &endpoint);
    crate::settings_control(&server_group, "Model", &model);
    let test = gtk::Button::with_label(crate::localization::text("Test connection"));
    test.set_halign(gtk::Align::Start);
    let test_status = gtk::Label::new(Some(crate::localization::text("The test sends one short sentence to the server.")));
    test_status.set_wrap(true); test_status.set_max_width_chars(55); test_status.set_xalign(0.0); test_status.add_css_class("dim-label");
    server.append(&test); server.append(&test_status);
    let server_note = gtk::Label::new(Some(crate::localization::text("A base URL is enough: /v1/embeddings is added when the path is missing. Only localhost and private network addresses are accepted. The index holds 768-dimension vectors, so the model must return 768 numbers per input.")));
    server_note.set_wrap(true); server_note.set_max_width_chars(55); server_note.set_xalign(0.0); server_note.add_css_class("dim-label");
    server.append(&server_note);

    let checking = Rc::new(Cell::new(false));
    {
        let checking = checking.clone();
        let endpoint = endpoint.clone(); let model = model.clone(); let status = test_status.clone(); let button = test.clone();
        let weak = window.downgrade();
        test.connect_clicked(move |_| {
            if checking.replace(true) { return; }
            status.set_text(crate::localization::text("Checking the server…"));
            button.set_sensitive(false);
            let (sender, receiver) = mpsc::channel();
            let (url, name) = (endpoint.text().to_string(), model.text().to_string());
            std::thread::spawn(move || { let _ = sender.send(embedding_settings::probe(&url, &name)); });
            let checking = checking.clone(); let button = button.clone(); let status = status.clone();
            let weak = weak.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if weak.upgrade().is_none_or(|window| !window.is_visible()) { checking.set(false); return glib::ControlFlow::Break; }
                match receiver.try_recv() {
                    Ok(Ok(probe)) => { status.set_text(&crate::localization::format!("Answered: {} dimensions in {} ms.", probe.dimensions, probe.millis)); checking.set(false); button.set_sensitive(true); glib::ControlFlow::Break }
                    Ok(Err(error)) => { status.set_text(&error); checking.set(false); button.set_sensitive(true); glib::ControlFlow::Break }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => { status.set_text(crate::localization::text("The connection test stopped unexpectedly.")); checking.set(false); button.set_sensitive(true); glib::ControlFlow::Break }
                }
            });
        });
    }

    let note = gtk::Label::new(Some(crate::localization::text("Changing the embedding source or model empties the index and reads every file again: vectors made by different models cannot be compared. Indexing is local by default; a configured server receives the text and pictures of the files being indexed.")));
    note.set_wrap(true); note.set_max_width_chars(55); note.set_xalign(0.0); note.add_css_class("dim-label");

    // Only the chosen source's section shows; the dropdown's presets fill the endpoint in.
    {
        let local = local.clone(); let server = server.clone(); let endpoint = endpoint.clone();
        source.connect_selected_notify(move |source| {
            let provider = &PROVIDERS[source.selected() as usize];
            local.set_visible(provider.id == "local");
            server.set_visible(provider.id != "local");
            if let Some(base) = provider.base {
                if let Ok(url) = embedding_settings::endpoint_url(base) { endpoint.set_text(&url); }
            }
        });
    }
    local.set_visible(current.source == Source::Local);
    server.set_visible(current.source != Source::Local);
    root.append(&local); root.append(&server); root.append(&note);

    let snapshot = {
        let source = source.clone(); let endpoint = endpoint.clone(); let model = model.clone();
        let directory = directory.clone(); let index = index_backend.clone(); let search = search_backend.clone();
        let index_choices = index_choices.clone(); let search_choices = search_choices.clone();
        Rc::new(move || vec![source.selected().to_string(), endpoint.text().to_string(), model.text().to_string(),
            directory.text().to_string(), selected_backend(&index, &index_choices), selected_backend(&search, &search_choices)])
    };
    let config = {
        let source = source.clone(); let endpoint = endpoint.clone(); let model = model.clone();
        let directory = directory.clone(); let index = index_backend.clone(); let search = search_backend.clone();
        let index_choices = index_choices.clone(); let search_choices = search_choices.clone();
        let available = available.clone(); let detected = detected.clone();
        Rc::new(move || {
            let provider = &PROVIDERS[source.selected() as usize];
            let mut config = Embedding::from_fields(if provider.id == "local" { "local" } else { "server" },
                                                &endpoint.text(), &model.text());
            config.model_directory = directory.text().trim().to_string();
            config.indexing_backend = selected_backend(&index, &index_choices);
            config.search_backend = selected_backend(&search, &search_choices);
            config.validate()?;
            if config.source == Source::Local {
                if !detected.get() { return Err(crate::localization::text("Still detecting embedding hardware; try again shortly.").into()); }
                let choices = available.borrow();
                for backend in [&config.indexing_backend, &config.search_backend] {
                    if choices.is_empty() || (backend != "auto" && !choices.contains(backend)) {
                        return Err(crate::localization::format!("Embedding backend '{backend}' is unavailable on this machine.", backend = backend));
                    }
                }
            }
            Ok(config)
        })
    };
    let cancel_download_job = { let job = job.clone(); Rc::new(move || { if let Some(job) = job.borrow().as_ref() { job.cancel(); } }) };
    let downloading = { let job = job.clone(); Rc::new(move || job.borrow().is_some()) };
    Page { root, snapshot, config, cancel_download: cancel_download_job, downloading }
}

/// Presence of the model files, not a checksum: the engine verifies them when it loads them.
fn model_line(folder: &std::path::Path) -> String {
    let overview = settings_overview::StorageOverview::read(&snapx::paths::default_index(), folder);
    let status = crate::localization::text(match overview.model_status {
        settings_overview::ModelStatus::Missing => "Model files not found",
        settings_overview::ModelStatus::Partial => "Some model files found",
        settings_overview::ModelStatus::Present => "Model files present (not verified)",
    });
    crate::localization::format!("{status}. Downloading is only needed for the model inside Snapx.", status = status)
}

fn model_folder(text: &str) -> std::path::PathBuf {
    let text = text.trim();
    if let Some(value) = std::env::var_os("SNAPX_MODELS").filter(|value| !value.is_empty()) {
        return value.into();
    }
    if text.is_empty() { snapx::model_files::installed() } else { snapx::paths::expand(text) }
}

type BackendChoices = Rc<std::cell::RefCell<Vec<String>>>;

fn backend_label(id: &str) -> String {
    match id {
        "auto" => crate::localization::text("Auto").into(), "cpu" => "CPU".into(),
        "cuda" => "CUDA".into(), "vulkan" => "Vulkan".into(),
        other => other.into(),
    }
}

fn backend_dropdown(saved: &str) -> (gtk::DropDown, BackendChoices) {
    let dropdown = gtk::DropDown::from_strings(&[]);
    let choices = Rc::new(std::cell::RefCell::new(vec![saved.to_string()]));
    update_backends(&dropdown, &choices, &["cpu".into()]);
    (dropdown, choices)
}

fn selected_backend(dropdown: &gtk::DropDown, choices: &BackendChoices) -> String {
    choices.borrow().get(dropdown.selected() as usize).cloned().unwrap_or_default()
}

fn update_backends(dropdown: &gtk::DropDown, choices: &BackendChoices, available: &[String]) {
    let selected = selected_backend(dropdown, choices);
    let selected = if selected.is_empty() { choices.borrow().first().cloned().unwrap_or_else(|| "auto".into()) } else { selected };
    let mut ids = vec!["auto".to_string()];
    ids.extend(available.iter().cloned());
    let unavailable = !ids.contains(&selected);
    if unavailable { ids.push(selected.clone()); }
    let labels: Vec<String> = ids.iter().map(|id| {
        if unavailable && id == &selected { format!("{} (unavailable)", backend_label(id)) } else { backend_label(id) }
    }).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let model = gtk::StringList::new(&refs);
    let index = ids.iter().position(|id| id == &selected).unwrap_or(0);
    *choices.borrow_mut() = ids;
    dropdown.set_model(Some(&model));
    dropdown.set_selected(index as u32);
}
