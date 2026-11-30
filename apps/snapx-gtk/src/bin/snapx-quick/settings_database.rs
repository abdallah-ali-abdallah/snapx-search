//! The Database settings page: what the index holds, read from index.sqlite without changing it.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;

use crate::database_stats::{self, DatabaseStats, VECTOR_BYTES, VECTOR_DIMENSION};

pub struct Page {
    pub root: gtk::Box,
    /// Reads the database again; cheap enough for a visible page.
    pub refresh: Rc<dyn Fn()>,
    /// Central settings save callback, installed before maintenance can begin.
    pub prepare: Rc<RefCell<Option<Rc<dyn Fn() -> bool>>>>,
}

pub fn build(ui: &Rc<crate::Ui>, parent: &gtk::Window) -> Page {
    let root = crate::settings_page();
    crate::settings_heading(&root, "Index database",
                            "Index contents and offline maintenance. Original source files are retained.");
    let status = gtk::Label::new(Some(crate::localization::text("Reading the index…")));
    status.set_wrap(true); status.set_max_width_chars(55); status.set_xalign(0.0);
    root.append(&status);

    let connected_sources = crate::settings_source_stats::build();
    root.append(&connected_sources.root);

    let dashboard = Dashboard::new();
    root.append(&dashboard.root);

    let files_group = crate::settings_group(&root);
    let files = value_label();
    let pending = value_label();
    let unfinished = value_label();
    let failed = value_label();
    let skipped = value_label();
    crate::settings_control(&files_group, "Files indexed", &files);
    crate::settings_control(&files_group, "Waiting to index", &pending);
    crate::settings_control(&files_group, "Long files to finish", &unfinished);
    crate::settings_control(&files_group, "Couldn't be read", &failed);
    crate::settings_control(&files_group, "Skipped", &skipped);
    let kinds = full_width_label();
    root.append(&kinds);

    crate::settings_heading(&root, "Chunks and vectors", "Each chunk is a piece of a file: a page, a passage, a picture, or a stretch of sound.");
    let content_group = crate::settings_group(&root);
    let chunks = value_label();
    let vectors = value_label();
    let vector_size = value_label();
    let vector_data = value_label();
    crate::settings_control(&content_group, "Chunks", &chunks);
    crate::settings_control(&content_group, "Embedding vectors", &vectors);
    crate::settings_control(&content_group, "Vector size", &vector_size);
    crate::settings_control(&content_group, "Vector data", &vector_data);
    let modalities = full_width_label();
    root.append(&modalities);

    crate::settings_heading(&root, "Index on disk", "Database files, write-ahead logs and shared memory.");
    let disk_group = crate::settings_group(&root);
    let database_size = value_label();
    let code_size = value_label();
    let faces_size = value_label();
    let total_size = value_label();
    let available = value_label();
    let schema = value_label();
    let last = value_label();
    crate::settings_control(&disk_group, "Database size", &database_size);
    crate::settings_control(&disk_group, "Code index", &code_size);
    crate::settings_control(&disk_group, "Face index", &faces_size);
    crate::settings_control(&disk_group, "All index stores", &total_size);
    crate::settings_control(&disk_group, "Available space", &available);
    crate::settings_control(&disk_group, "Schema version", &schema);
    crate::settings_control(&disk_group, "Last indexed", &last);

    let directory = crate::query_session::snapshot().index();
    let location = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let location_text = gtk::Label::new(Some(&crate::localization::format!("Location: {}", snapx::paths::tilde(&directory))));
    location_text.set_wrap(true); location_text.set_hexpand(true); location_text.set_xalign(0.0); location_text.set_selectable(true);
    let open_folder = gtk::Button::with_label(crate::localization::text("Open Folder"));
    open_folder.set_valign(gtk::Align::Center);
    open_folder.connect_clicked(move |_| {
        let settings = crate::query_session::snapshot();
        if settings.status().is_none() { crate::open_path(&settings.index().display().to_string()); }
    });
    location.append(&location_text); location.append(&open_folder);
    root.append(&location);
    let source = full_width_label();
    root.append(&source);
    let prepare = Rc::new(RefCell::new(None));
    maintenance_controls(&root, parent, ui, &prepare);

    crate::settings_heading(&root, "Name search", "File and folder names available for typo-tolerant search. This in-memory catalog is separate from the content index.");
    let names = NameDashboard::new();
    root.append(&names.root);
    let name_note = full_width_label();
    name_note.set_text(crate::localization::text("The catalog may omit inaccessible folders and updates when search is used. Counts can include files not indexed for content."));
    root.append(&name_note);

    let refreshing = Rc::new(Cell::new(false));
    let refresh: Rc<dyn Fn()> = {
        let refreshing = refreshing.clone();
        let status = status.clone(); let kinds = kinds.clone(); let modalities = modalities.clone(); let source = source.clone(); let dashboard = dashboard.clone();
        let weak_ui = Rc::downgrade(ui);
        let labels = Labels { files, pending, unfinished, failed, skipped, chunks, vectors, vector_size, vector_data,
                              database_size, code_size, faces_size, total_size, available, schema, last };
        Rc::new(move || {
            (connected_sources.refresh)();
            if refreshing.get() { return; }
            if let Some(ui) = weak_ui.upgrade() {
                let settings = crate::query_session::snapshot();
                names.update(&ui.name_cache.borrow().status(settings.scope(), ui.indexed_generation.get()));
            }
            let settings = crate::query_session::snapshot();
            if let Some(error) = settings.status() {
                location_text.set_text(crate::localization::text("Location unavailable"));
                status.set_text(&crate::localization::format!("Cannot read index settings: {error}", error = error));
                dashboard.unavailable();
                return;
            }
            let directory = settings.index();
            location_text.set_text(&crate::localization::format!("Location: {}", snapx::paths::tilde(&directory)));
            refreshing.set(true);
            let received = database_stats::start(directory.clone());
            let refreshing = refreshing.clone();
            let labels = labels.clone(); let status = status.clone(); let kinds = kinds.clone();
            let modalities = modalities.clone(); let source = source.clone(); let dashboard = dashboard.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                let settings = crate::query_session::snapshot();
                match received.try_recv() {
                    Ok(result) => {
                        refreshing.set(false);
                        if settings.status().is_none() && settings.index() == directory {
                            match result {
                                Ok(stats) => { dashboard.update(&stats); apply(&labels, &status, &kinds, &modalities, &source, &stats); }
                                Err(error) => { status.set_text(&crate::localization::format!("Could not read the index: {error}", error = error)); dashboard.unavailable(); }
                            }
                        }
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => { refreshing.set(false); status.set_text(crate::localization::text("Could not read the index.")); dashboard.unavailable(); glib::ControlFlow::Break }
                }
            });
        })
    };
    Page { root, refresh, prepare }
}

/// The helper waits until this process and all cooperating children have released their locks.
fn maintenance_controls(root: &gtk::Box, parent: &gtk::Window, ui: &Rc<crate::Ui>, prepare: &Rc<RefCell<Option<Rc<dyn Fn() -> bool>>>>) {
    crate::settings_heading(root, "Index location and maintenance",
        "Snapx will stop, perform the operation, and restart. Quit MCP servers and other SQLite tools first. Old index files remain as a backup.");
    let destination = gtk::Entry::new();
    destination.set_placeholder_text(Some(crate::localization::text("New index folder (absolute path or ~/…)")));
    destination.set_hexpand(true);
    root.append(&destination);
    let move_button = gtk::Button::with_label(crate::localization::text("Move index…"));
    root.append(&move_button);
    let choice = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let main = gtk::CheckButton::with_label(crate::localization::text("Files and notes"));
    let code = gtk::CheckButton::with_label(crate::localization::text("Code"));
    let faces = gtk::CheckButton::with_label(crate::localization::text("Faces"));
    for check in [&main, &code, &faces] { choice.append(check); }
    root.append(&choice);
    let pause = gtk::CheckButton::with_label(crate::localization::text("Turn off automatic indexing after clearing"));
    root.append(&pause);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let clear = gtk::Button::with_label(crate::localization::text("Clear selected…"));
    let rebuild = gtk::Button::with_label(crate::localization::text("Rebuild all…"));
    clear.add_css_class("destructive-action"); rebuild.add_css_class("destructive-action");
    buttons.append(&clear); buttons.append(&rebuild); root.append(&buttons);
    let instructions = full_width_label();
    instructions.set_text(crate::localization::text("A move requires a new directory with an existing parent. Automatic indexing may recreate cleared data."));
    root.append(&instructions);

    {
        let parent = parent.clone(); let destination = destination.clone(); let instructions = instructions.clone();
        let panel = Rc::downgrade(ui); let prepare = prepare.clone();
        move_button.connect_clicked(move |_| {
            let text = destination.text();
            let path = snapx::paths::expand(text.trim());
            if text.trim().is_empty() || !path.is_absolute() || path.file_name().is_none() {
                instructions.set_text(crate::localization::text("Choose an absolute path or ~/ path for the new index directory."));
                return;
            }
            if !path.parent().is_some_and(|parent| parent.is_dir()) {
                instructions.set_text(crate::localization::text("The new directory's parent must already exist."));
                return;
            }
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Ok(_) => { instructions.set_text(crate::localization::text("The destination already exists. Choose a new directory.")); return; }
                Err(error) => { instructions.set_text(&crate::localization::format!("Cannot inspect destination: {error}", error = error)); return; }
            }
            confirm_action(&parent, "Move the index?", "Snapx will restart. The original index remains untouched. Close external SQLite tools and MCP servers first.",
                vec!["move".into(), text.trim().into()], &instructions, &panel, &prepare);
        });
    }
    {
        let parent = parent.clone(); let instructions = instructions.clone();
        let panel = Rc::downgrade(ui); let prepare = prepare.clone();
        clear.connect_clicked(move |_| {
            let mut args = vec!["clear".to_string()];
            if main.is_active() { args.push("main".into()); }
            if code.is_active() { args.push("code".into()); }
            if faces.is_active() { args.push("faces".into()); }
            if args.len() == 1 { instructions.set_text(crate::localization::text("Choose at least one index to clear.")); return; }
            if pause.is_active() { args.push("--pause-indexing".into()); }
            let detail = if faces.is_active() {
                "Snapx will restart. Source files and folder settings are kept, and the old index remains as a backup. Face names are removed from the new index. Automatic indexing may recreate cleared data unless paused."
            } else {
                "Snapx will restart. Source files and folder settings are kept, and the old index remains as a backup. Automatic indexing may recreate cleared data unless paused."
            };
            confirm_action(&parent, "Clear selected indexes?", detail, args, &instructions, &panel, &prepare);
        });
    }
    {
        let parent = parent.clone(); let instructions = instructions.clone();
        let panel = Rc::downgrade(ui); let prepare = prepare.clone();
        rebuild.connect_clicked(move |_| {
            confirm_action(&parent, "Rebuild all indexes?", "Snapx will restart. The old index remains as a backup. Face names are removed from the new index. Automatic indexing will be enabled for configured folders and notes; face scans must be started separately.",
                vec!["rebuild".into()], &instructions, &panel, &prepare);
        });
    }
}

fn confirm_action(parent: &gtk::Window, title: &str, detail: &str, args: Vec<String>, status: &gtk::Label,
                  panel: &std::rc::Weak<crate::Ui>, prepare: &Rc<RefCell<Option<Rc<dyn Fn() -> bool>>>>) {
    let dialog = gtk::MessageDialog::builder().transient_for(parent).modal(true).message_type(gtk::MessageType::Question)
        .buttons(gtk::ButtonsType::None).text(title).secondary_text(detail).build();
    dialog.add_button(crate::localization::text("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(crate::localization::text("Confirm and Restart"), gtk::ResponseType::Accept);
    let panel = panel.clone(); let prepare = prepare.clone(); let status = status.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response != gtk::ResponseType::Accept { return; }
        let Some(panel) = panel.upgrade() else { return };
        let Some(save) = prepare.borrow().clone() else { status.set_text(crate::localization::text("Settings are not ready to save.")); return };
        if !save() { status.set_text(crate::localization::text("Could not save settings; maintenance was not started.")); return; }
        if let Err(error) = start_maintenance(&panel, &args) {
            status.set_text(&crate::localization::format!("Could not start database maintenance: {error:#}", error = error));
        }
    });
    dialog.present();
}

fn start_maintenance(panel: &Rc<crate::Ui>, args: &[String]) -> anyhow::Result<()> {
    start_detached(panel, "database", args, "Database maintenance started")
}

/// Stop this process and hand one confirmed maintenance command to a detached `snapx` helper.
/// The helper waits for every cooperating process to release the index, performs the command, and restarts Snapx.
pub(super) fn start_detached(panel: &Rc<crate::Ui>, program: &str, args: &[String], pending: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::{Command, Stdio};
    let app = panel.window.application().ok_or_else(|| anyhow::anyhow!("Snapx application is unavailable"))?;
    let executable = std::env::current_exe()?;
    let log_path = snapx::index_access::log_path();
    std::fs::create_dir_all(log_path.parent().ok_or_else(|| anyhow::anyhow!("Maintenance log has no parent"))?)?;
    let log = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&log_path)?;
    let pending = crate::localization::format!("{pending}. If Snapx does not restart, reopen it and check {}.", log_path.display(), pending = pending);
    snapx::index_access::write_result(&pending)?;
    let started = Command::new(crate::snapx_program()).arg(program).args(args)
        .arg("--confirm").arg("--wait").arg("--restart").arg(&executable)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(log)).spawn();
    if let Err(error) = started {
        let _ = snapx::index_access::take_result();
        return Err(error.into());
    }
    crate::stop_media(panel);
    panel.workers.close_serve();
    panel.state.borrow_mut().search.take();
    panel.index_supervisor.shutdown();
    app.quit();
    Ok(())
}

#[derive(Clone)]
struct NameDashboard {
    root: gtk::Box,
    state: gtk::Label,
    files: gtk::Label,
    folders: gtk::Label,
    age: gtk::Label,
    bar: gtk::ProgressBar,
}
impl NameDashboard {
    fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("snapx-index-dashboard"); root.set_hexpand(true);
        let state = gtk::Label::new(Some(crate::localization::text("Not built yet"))); state.set_xalign(0.0); state.add_css_class("heading"); root.append(&state);
        let bar = gtk::ProgressBar::new(); bar.set_hexpand(true); root.append(&bar);
        let group = crate::settings_group(&root);
        let files = value_label(); let folders = value_label(); let age = value_label();
        crate::settings_control(&group, "Files in catalog", &files);
        crate::settings_control(&group, "Folders in catalog", &folders);
        crate::settings_control(&group, "Last refreshed", &age);
        Self { root, state, files, folders, age, bar }
    }
    fn update(&self, status: &snapx_app::quick::name_search::CatalogStatus) {
        use snapx_app::quick::name_search::CatalogState;
        self.state.set_text(crate::localization::text(match status.state {
            CatalogState::NotBuilt => "Not built yet", CatalogState::Building => "Building catalog…",
            CatalogState::Ready => "Catalog ready", CatalogState::Refreshing => "Refreshing catalog…",
            CatalogState::NeedsRefresh => "Catalog needs refresh", CatalogState::Failed => "Catalog refresh failed",
        }));
        self.files.set_text(&status.files.map(|n| database_stats::number(n as u64)).unwrap_or_else(|| "—".into()));
        self.folders.set_text(&status.folders.map(|n| database_stats::number(n as u64)).unwrap_or_else(|| "—".into()));
        self.age.set_text(&status.age.map(|age| {
            let seconds = age.as_secs();
            if seconds < 60 { crate::localization::format!("{seconds}s ago", seconds = seconds) } else if seconds < 3600 { crate::localization::format!("{}m ago", seconds / 60) } else { crate::localization::format!("{}h ago", seconds / 3600) }
        }).unwrap_or_else(|| "—".into()));
        let files = status.files.unwrap_or(0); let folders = status.folders.unwrap_or(0);
        let total = files.saturating_add(folders);
        self.bar.set_fraction(if total == 0 { 0.0 } else { files as f64 / total as f64 });
        self.bar.set_tooltip_text(Some(crate::localization::text("The filled portion represents files; the remainder represents folders.")));
    }
}

#[derive(Clone)]
struct Dashboard {
    root: gtk::Box,
    total: gtk::Label,
    values: Vec<gtk::Label>,
    chart: gtk::DrawingArea,
    counts: Rc<RefCell<[u64; 7]>>,
}

impl Dashboard {
    fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("snapx-index-dashboard");
        root.set_hexpand(true);
        let total = gtk::Label::new(Some(crate::localization::text("Reading indexed files…")));
        total.set_xalign(0.0); total.add_css_class("snapx-index-total");
        root.append(&total);
        let description = gtk::Label::new(Some(crate::localization::text("File index · Includes partially indexed files. The code index is separate.")));
        description.set_wrap(true); description.set_max_width_chars(55); description.set_xalign(0.0); description.add_css_class("dim-label");
        root.append(&description);
        let counts = Rc::new(RefCell::new([0; 7]));
        let chart = gtk::DrawingArea::new();
        chart.set_hexpand(true); chart.set_content_height(14);
        {
            let counts = counts.clone();
            chart.set_draw_func(move |_, cr, width, height| {
                let width = f64::from(width); let height = f64::from(height);
                if width <= 0.0 || height <= 0.0 { return; }
                let radius = (height / 2.0).min(width / 2.0);
                cr.new_sub_path();
                cr.arc(width - radius, radius, radius, -std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2);
                cr.arc(radius, radius, radius, std::f64::consts::FRAC_PI_2, 3.0 * std::f64::consts::FRAC_PI_2);
                cr.close_path(); cr.clip();
                cr.set_source_rgba(0.5, 0.5, 0.5, 0.2); let _ = cr.paint();
                let counts = counts.borrow();
                let total: u64 = counts.iter().sum();
                if total == 0 { return; }
                let mut x = 0.0;
                for (count, (_, (r, g, b))) in counts.iter().zip(database_stats::FILE_TYPES) {
                    let segment = width * (*count as f64 / total as f64);
                    cr.set_source_rgb(r, g, b); cr.rectangle(x, 0.0, segment, height); let _ = cr.fill();
                    x += segment;
                }
            });
        }
        root.append(&chart);
        let grid = gtk::Grid::new();
        grid.set_column_spacing(20); grid.set_row_spacing(6); grid.set_column_homogeneous(true);
        let mut values = Vec::new();
        for (index, (name, (r, g, b))) in database_stats::FILE_TYPES.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let dot = gtk::DrawingArea::new(); dot.set_content_width(9); dot.set_content_height(9); dot.set_valign(gtk::Align::Center);
            let (r, g, b) = (*r, *g, *b);
            dot.set_draw_func(move |_, cr, width, height| {
                cr.set_source_rgb(r, g, b);
                cr.arc(f64::from(width) / 2.0, f64::from(height) / 2.0, f64::from(width.min(height)) / 2.0, 0.0, 2.0 * std::f64::consts::PI);
                let _ = cr.fill();
            });
            let label = gtk::Label::new(Some(crate::localization::text(name))); label.set_xalign(0.0); label.set_hexpand(true);
            let value = gtk::Label::new(Some("—")); value.set_xalign(1.0); value.add_css_class("dim-label");
            row.append(&dot); row.append(&label); row.append(&value);
            grid.attach(&row, (index % 2) as i32, (index / 2) as i32, 1, 1);
            values.push(value);
        }
        root.append(&grid);
        Self { root, total, values, chart, counts }
    }

    fn update(&self, stats: &DatabaseStats) {
        let counts = database_stats::type_counts(&stats.indexed_kinds);
        let total: u64 = counts.iter().sum();
        self.total.set_text(&if total == 0 { crate::localization::text("No indexed files yet").into() } else { crate::localization::format!("{} indexed files", database_stats::number(total)) });
        for (label, count) in self.values.iter().zip(counts) {
            label.set_text(&format!("{} · {}", database_stats::number(count), database_stats::percentage(count, total)));
        }
        *self.counts.borrow_mut() = counts;
        self.chart.queue_draw();
    }

    fn unavailable(&self) {
        self.total.set_text(crate::localization::text("Indexed files unavailable"));
        for label in &self.values { label.set_text("—"); }
        *self.counts.borrow_mut() = [0; 7];
        self.chart.queue_draw();
    }
}

#[derive(Clone)]
struct Labels {
    files: gtk::Label, pending: gtk::Label, unfinished: gtk::Label, failed: gtk::Label, skipped: gtk::Label,
    chunks: gtk::Label, vectors: gtk::Label, vector_size: gtk::Label, vector_data: gtk::Label,
    database_size: gtk::Label, code_size: gtk::Label, faces_size: gtk::Label, total_size: gtk::Label, available: gtk::Label, schema: gtk::Label, last: gtk::Label,
}

fn value_label() -> gtk::Label {
    let label = gtk::Label::new(Some("—"));
    label.set_xalign(1.0);
    label.set_selectable(true);
    label
}

fn full_width_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_wrap(true); label.set_max_width_chars(55); label.set_xalign(0.0); label.set_selectable(true);
    label.add_css_class("dim-label");
    label
}

fn apply(labels: &Labels, status: &gtk::Label, kinds: &gtk::Label, modalities: &gtk::Label, source: &gtk::Label, stats: &DatabaseStats) {
    labels.database_size.set_text(&database_stats::bytes(stats.index_bytes));
    labels.code_size.set_text(&database_stats::bytes(stats.code_bytes));
    labels.faces_size.set_text(&database_stats::bytes(stats.faces_bytes));
    labels.total_size.set_text(&database_stats::bytes(stats.index_bytes.saturating_add(stats.code_bytes).saturating_add(stats.faces_bytes)));
    labels.available.set_text(&stats.free_bytes.map(database_stats::bytes).unwrap_or_else(|| crate::localization::text("unavailable").into()));
    if !stats.present {
        status.set_text(crate::localization::text("No index yet. Choose folders on the Folders page and let indexing run."));
        labels.files.set_text(crate::localization::text("0 of 0"));
        labels.pending.set_text("0"); labels.unfinished.set_text("0"); labels.failed.set_text("0"); labels.skipped.set_text("0");
        labels.chunks.set_text("0"); labels.vectors.set_text("0");
        labels.vector_size.set_text(&crate::localization::format!("{VECTOR_DIMENSION} × float16 · {} each", database_stats::bytes(VECTOR_BYTES), VECTOR_DIMENSION = VECTOR_DIMENSION));
        labels.vector_data.set_text(crate::localization::text("0 bytes"));
        labels.schema.set_text("—"); labels.last.set_text(crate::localization::text("never"));
        kinds.set_text(""); modalities.set_text(""); source.set_text("");
        return;
    }
    status.set_text("");
    labels.files.set_text(&crate::localization::format!("{} of {}", database_stats::number(stats.indexed), database_stats::number(stats.files)));
    labels.pending.set_text(&database_stats::number(stats.pending));
    labels.unfinished.set_text(&database_stats::number(stats.unfinished));
    labels.failed.set_text(&database_stats::number(stats.failed));
    labels.skipped.set_text(&database_stats::number(stats.skipped));
    labels.chunks.set_text(&database_stats::number(stats.chunks));
    labels.vectors.set_text(&database_stats::number(stats.vectors));
    labels.vector_size.set_text(&crate::localization::format!("{VECTOR_DIMENSION} × float16 · {} each", database_stats::bytes(VECTOR_BYTES), VECTOR_DIMENSION = VECTOR_DIMENSION));
    labels.vector_data.set_text(&database_stats::bytes(stats.vector_bytes));
    labels.schema.set_text(&stats.schema.to_string());
    labels.last.set_text(&database_stats::indexed_at(stats.last_indexed));
    kinds.set_text(&crate::localization::format!("All discovered types: {}", database_stats::kinds_summary(&stats.kinds)));
    modalities.set_text(&database_stats::modalities_summary(&stats.modalities));
    source.set_text(&match stats.vector_source.as_deref() {
        Some(text) if !text.is_empty() => crate::localization::format!("Vectors made by: {text}", text = text),
        _ => crate::localization::text("Vectors made by: not recorded yet").to_string(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    #[ignore = "requires a GTK display and private D-Bus session"]
    fn name_dashboard_displays_live_and_unavailable_counts() {
        use snapx_app::quick::name_search::{CatalogState, CatalogStatus};
        gtk::init().unwrap();
        let dashboard = NameDashboard::new();
        dashboard.update(&CatalogStatus { state: CatalogState::Refreshing, files: Some(75), folders: Some(25), age: Some(Duration::from_secs(70)) });
        assert_eq!(dashboard.state.text(), "Refreshing catalog…");
        assert_eq!(dashboard.files.text(), "75");
        assert_eq!(dashboard.folders.text(), "25");
        assert_eq!(dashboard.age.text(), "1m ago");
        assert_eq!(dashboard.bar.fraction(), 0.75);
        dashboard.update(&CatalogStatus { state: CatalogState::NotBuilt, files: None, folders: None, age: None });
        assert_eq!(dashboard.files.text(), "—");
        assert_eq!(dashboard.bar.fraction(), 0.0);
    }

    #[test]
    #[ignore = "requires a GTK display and private D-Bus session"]
    fn dashboard_updates_counts_empty_and_error_states() {
        gtk::init().unwrap();
        let dashboard = Dashboard::new();
        let stats = DatabaseStats {
            indexed: 10,
            indexed_kinds: [("pdf".into(), 2), ("screenshot".into(), 3), ("note".into(), 5)].into_iter().collect(),
            ..Default::default()
        };
        dashboard.update(&stats);
        assert_eq!(dashboard.total.text(), "10 indexed files");
        assert_eq!(dashboard.values[0].text(), "2 · 20.0%");
        assert_eq!(dashboard.values[1].text(), "3 · 30.0%");
        assert_eq!(dashboard.values[5].text(), "5 · 50.0%");
        if let Ok(path) = std::env::var("SNAPX_DASHBOARD_CAPTURE") {
            let provider = gtk::CssProvider::new();
            provider.load_from_data("@define-color sx_field #383838; @define-color sx_ink #f6f5f4; window { background: #242424; color: #f6f5f4; } .snapx-index-dashboard { background: @sx_field; border: 1px solid alpha(@sx_ink, 0.08); border-radius: 12px; padding: 16px; } .snapx-index-total { font-size: 1.5em; font-weight: bold; }");
            let window = gtk::Window::new(); window.set_default_size(530, 260);
            gtk::style_context_add_provider_for_display(&gtk::prelude::WidgetExt::display(&window), &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            window.set_child(Some(&dashboard.root)); window.present();
            let context = glib::MainContext::default();
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let paintable = gtk::WidgetPaintable::new(Some(&dashboard.root));
            let node = loop {
                while context.pending() { context.iteration(false); }
                if dashboard.root.is_mapped() && dashboard.root.width() > 0 && dashboard.root.height() > 0 {
                    let snapshot = gtk::Snapshot::new();
                    paintable.snapshot(&snapshot, f64::from(dashboard.root.width()), f64::from(dashboard.root.height()));
                    if let Some(node) = snapshot.to_node() { break node; }
                }
                assert!(std::time::Instant::now() < deadline, "dashboard did not render");
                std::thread::sleep(Duration::from_millis(10));
            };
            let renderer = gtk::gsk::CairoRenderer::new(); renderer.realize(None::<&gtk::gdk::Surface>).unwrap();
            renderer.render_texture(&node, None).save_to_png(path).unwrap(); renderer.unrealize();
            window.close();
        }
        dashboard.update(&DatabaseStats::default());
        assert_eq!(dashboard.total.text(), "No indexed files yet");
        assert_eq!(dashboard.values[0].text(), "0 · 0%");
        dashboard.unavailable();
        assert_eq!(dashboard.total.text(), "Indexed files unavailable");
        assert_eq!(dashboard.values[0].text(), "—");
    }
}
