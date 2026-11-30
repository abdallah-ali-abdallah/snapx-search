use super::*;
use snapx::faces::{self, Index, Settings, Source};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct ScanState {
    generation: u64,
    status: String,
}

#[derive(Clone, Default)]
pub(super) struct Scanner {
    state: Arc<Mutex<ScanState>>,
    serial: Arc<Mutex<()>>,
}

impl Scanner {
    pub(super) fn status(&self) -> String {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).status.clone()
    }

    fn current(&self, generation: u64) -> bool {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).generation == generation
    }

    fn report(&self, generation: u64, status: String) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.generation == generation {
            state.status = status;
        }
    }

    pub(super) fn start(&self, index: PathBuf, settings: Settings) {
        let generation = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.generation += 1;
            state.status = if !settings.enabled {
                crate::localization::text("Face indexing is off.").into()
            } else if settings.sources.is_empty() {
                crate::localization::text("Choose a folder to scan for faces.").into()
            } else {
                "Starting face scan…".into()
            };
            state.generation
        };
        if !settings.enabled || settings.sources.is_empty() {
            return;
        }
        let scanner = self.clone();
        std::thread::spawn(move || {
            let _serial = scanner.serial.lock().unwrap_or_else(|error| error.into_inner());
            if !scanner.current(generation) {
                return;
            }
            if Settings::read() != settings {
                scanner.report(generation, crate::localization::text("Face scan stopped because settings changed.").into());
                return;
            }
            let started = std::time::Instant::now();
            let result = faces::scan(
                &index,
                settings.clone(),
                || scanner.current(generation) && Settings::read() == settings,
                |done, total, _| {
                    if done % 20 == 0 || done == total {
                        scanner.report(generation, crate::localization::format!("Scanned {done} of {total} files…", done = done, total = total));
                    }
                },
            );
            let status = match result {
                Ok(stats) => crate::localization::format!(
                    "{} files with faces · {} appearances · {} failed · {:.1}s",
                    stats.files_with_faces, stats.faces, stats.failed, started.elapsed().as_secs_f64()
                ),
                Err(error) => crate::localization::format!("Face scan failed: {error:#}", error = error),
            };
            scanner.report(generation, status);
        });
    }
}

type SourceRow = (
    gtk::Entry,
    gtk::CheckButton,
    gtk::CheckButton,
    gtk::CheckButton,
    gtk::CheckButton,
);
type PeopleReply = anyhow::Result<(faces::Stats, Vec<faces::Person>)>;
const PEOPLE_PAGE_SIZE: usize = 40;
const FACE_ICON_SIZE: i32 = 42;
const FACE_PREVIEW_SIZE: i32 = 280;

fn index_dir() -> PathBuf {
    query_session::snapshot().index()
}

fn value(entry: &gtk::Entry) -> PathBuf {
    paths::expand(entry.text().trim())
}

fn add_source(list: &gtk::Box, entries: &Rc<RefCell<Vec<SourceRow>>>, source: Source) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 5);
    let path = gtk::Entry::new();
    path.set_widget_name("face-source-path");
    path.set_hexpand(true);
    path.set_placeholder_text(Some(crate::localization::text("Folder path")));
    path.set_text(&source.path.to_string_lossy());
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    line.append(&path);
    let remove = gtk::Button::with_label(crate::localization::text("Remove"));
    line.append(&remove);
    card.append(&line);
    let flags = gtk::FlowBox::new();
    flags.set_selection_mode(gtk::SelectionMode::None);
    let photos = gtk::CheckButton::with_label(crate::localization::text("Photos"));
    photos.set_active(source.photos);
    let docs = gtk::CheckButton::with_label(crate::localization::text("Documents"));
    docs.set_active(source.documents);
    let videos = gtk::CheckButton::with_label(crate::localization::text("Videos"));
    videos.set_active(source.videos);
    let children = gtk::CheckButton::with_label(crate::localization::text("Subfolders"));
    children.set_active(source.recursive);
    for check in [&photos, &docs, &videos, &children] {
        flags.insert(check, -1);
    }
    card.append(&flags);
    list.append(&card);
    entries
        .borrow_mut()
        .push((path.clone(), photos, docs, videos, children));
    let list = list.downgrade();
    let card = card.downgrade();
    let entries = entries.clone();
    remove.connect_clicked(move |_| {
        entries.borrow_mut().retain(|row| row.0 != path);
        if let (Some(list), Some(card)) = (list.upgrade(), card.upgrade()) {
            list.remove(&card);
        }
    });
}

fn number(min: f64, max: f64, step: f64, current: f64, digits: u32) -> gtk::SpinButton {
    let control = gtk::SpinButton::with_range(min, max, step);
    control.set_value(current);
    control.set_digits(digits);
    control
}

fn text(current: &str) -> gtk::Entry {
    let input = gtk::Entry::new();
    input.set_text(current);
    input
}

fn label(title: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text(title)));
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.add_css_class("dim-label");
    label
}

fn face_texture(bytes: Vec<u8>) -> Option<gtk::gdk::Texture> {
    gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
}

fn face_button(person: &faces::Person) -> (gtk::MenuButton, gtk::Image) {
    let icon = gtk::Image::from_icon_name("avatar-default-symbolic");
    icon.set_pixel_size(24);
    icon.set_size_request(FACE_ICON_SIZE, FACE_ICON_SIZE);
    let button = gtk::MenuButton::new();
    button.set_widget_name(&format!("person-face-{}", person.id));
    button.add_css_class("flat");
    button.set_child(Some(&icon));
    button.set_sensitive(false);
    if let Some(sample) = person.sample.clone() {
        let name = person
            .name
            .clone()
            .unwrap_or_else(|| format!("group #{}", person.id));
        let hint = crate::localization::format!("Preview face for {name}", name = name);
        button.set_tooltip_text(Some(&hint));
        shortcuts::set_accessible_label(&button, &hint);
        button.set_create_popup_func(move |button| {
            let popover = gtk::Popover::new();
            let loading = gtk::Label::new(Some(crate::localization::text("Loading face preview…")));
            loading.set_size_request(FACE_PREVIEW_SIZE, FACE_PREVIEW_SIZE);
            popover.set_child(Some(&loading));
            button.set_popover(Some(&popover));
            let popover = popover.downgrade();
            let sample = sample.clone();
            glib::MainContext::default().spawn_local(async move {
                let texture = gtk::gio::spawn_blocking(move || sample.preview(FACE_PREVIEW_SIZE as u32))
                    .await
                    .ok()
                    .flatten()
                    .and_then(face_texture);
                let Some(popover) = popover.upgrade() else {
                    return;
                };
                if let Some(texture) = texture {
                    let portrait = gtk::Picture::for_paintable(&texture);
                    portrait.set_size_request(FACE_PREVIEW_SIZE, FACE_PREVIEW_SIZE);
                    popover.set_child(Some(&portrait));
                } else {
                    loading.set_text(crate::localization::text("Face preview unavailable"));
                }
            });
        });
    }
    (button, icon)
}

pub(super) struct Pages {
    pub settings: gtk::Box,
    pub people: gtk::Box,
    pub refresh_people: Rc<dyn Fn()>,
    pub draft: Rc<dyn Fn() -> Settings>,
}

pub(super) fn build(dialog: &gtk::Window, ui: &Rc<Ui>) -> Pages {
    use settings_ui::{settings_control, settings_group, settings_heading, settings_page};
    let initial = Settings::from_value(&read_settings());
    let settings = settings_page();
    settings_heading(
        &settings,
        "Face indexing",
        "Choose which folders Snapx scans for people. Saving starts a local face scan.",
    );
    let top = settings_group(&settings);
    let master = gtk::Switch::new();
    master.set_widget_name("face-search-enabled");
    master.set_active(initial.enabled);
    settings_control(&top, "Enable face search and indexing", &master);
    let boxes = gtk::Switch::new();
    boxes.set_widget_name("face-show-boxes");
    boxes.set_active(initial.show_boxes);
    boxes.set_sensitive(initial.enabled);
    boxes.set_tooltip_text(Some(
        crate::localization::text("Draw the stored face locations over pictures in the preview pane."),
    ));
    settings_control(&top, "Show face boxes in image previews", &boxes);
    let scanner = ui.face_scanner.clone();
    let initial_status = scanner.status();
    let status = label(if !initial_status.is_empty() {
        &initial_status
    } else if faces::available() {
        "Save settings to scan chosen folders."
    } else {
        crate::localization::text("Face runtime unavailable. Run scripts/setup-faces.sh.")
    });
    status.set_widget_name("face-scan-status");
    let controls = gtk::Box::new(gtk::Orientation::Vertical, 8);
    settings.append(&controls);
    controls.set_sensitive(initial.enabled);
    settings_heading(
        &controls,
        "Folders",
        "Set the media types and subfolder access independently for each folder.",
    );
    let list = gtk::Box::new(gtk::Orientation::Vertical, 9);
    let entries = Rc::new(RefCell::new(Vec::new()));
    for source in initial.sources.iter().cloned() {
        add_source(&list, &entries, source);
    }
    controls.append(&list);
    let add = gtk::Button::with_label(crate::localization::text("Add folder…"));
    add.set_halign(gtk::Align::Start);
    controls.append(&add);
    {
        let dialog = dialog.downgrade();
        let entries = entries.clone();
        let list = list.clone();
        add.connect_clicked(move |_| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let chooser = gtk::FileChooserNative::new(
                Some(crate::localization::text("Choose a face indexing folder")),
                Some(&dialog),
                gtk::FileChooserAction::SelectFolder,
                Some(crate::localization::text("Add folder")),
                Some(crate::localization::text("Cancel")),
            );
            let entries = entries.clone();
            let list = list.clone();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept {
                    if let Some(path) = chooser.file().and_then(|file| file.path()) {
                        if !entries.borrow().iter().any(|row| value(&row.0) == path) {
                            add_source(
                                &list,
                                &entries,
                                Source {
                                    path,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                chooser.destroy();
            });
            chooser.show();
        });
    }
    settings_heading(
        &controls,
        "Media and limits",
        "Use comma-separated extensions and absolute exclusion paths.",
    );
    let group = settings_group(&controls);
    let excluded = text(
        &initial
            .excluded
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join(", "),
    );
    let photos = text(&initial.photo_extensions.join(", "));
    let docs = text(&initial.document_extensions.join(", "));
    let video = text(&initial.video_extensions.join(", "));
    let embedded = gtk::Switch::new();
    embedded.set_active(initial.embedded_images);
    let rendered = gtk::Switch::new();
    rendered.set_active(initial.pdf_pages);
    let extra = gtk::Switch::new();
    extra.set_active(initial.extra_video_frames);
    let min = number(12., 500., 1., initial.min_face as f64, 0);
    let confidence = number(0.05, 1., 0.05, initial.confidence as f64, 2);
    let pages = number(1., 2000., 1., initial.page_limit as f64, 0);
    let minutes = number(1., 1440., 1., initial.video_minutes as f64, 0);
    let frames = number(1., 1200., 1., initial.video_frame_limit as f64, 0);
    let interval = number(0.5, 3., 0.5, initial.extra_video_interval, 1);
    settings_control(&group, "Excluded folders", &excluded);
    settings_control(&group, "Photo extensions", &photos);
    settings_control(&group, "Document extensions", &docs);
    settings_control(&group, "Video extensions", &video);
    settings_control(&group, "Extract embedded document images", &embedded);
    settings_control(&group, "Render PDF pages", &rendered);
    settings_control(&group, "Maximum pages or images per document", &pages);
    settings_control(&group, "Minimum face size (pixels)", &min);
    settings_control(&group, "Face detection cutoff", &confidence);
    settings_control(&group, "Skip videos longer than (minutes)", &minutes);
    settings_control(&group, "Sample additional video frames", &extra);
    settings_control(&group, "Additional sampling interval (seconds)", &interval);
    settings_control(&group, "Limit for denser video sampling", &frames);
    interval.set_sensitive(extra.is_active());
    frames.set_sensitive(extra.is_active());
    {
        let interval = interval.clone();
        let frames = frames.clone();
        extra.connect_active_notify(move |switch| {
            interval.set_sensitive(switch.is_active());
            frames.set_sensitive(switch.is_active());
        });
    }
    controls.append(&label("New videos share their semantic search frames by default. A face-only scan reads frames from videos already indexed."));
    {
        let status = status.downgrade();
        let dialog = dialog.downgrade();
        glib::timeout_add_local(Duration::from_millis(150), move || {
            let (Some(status), Some(dialog)) = (status.upgrade(), dialog.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            if !dialog.is_visible() {
                return glib::ControlFlow::Break;
            }
            let message = scanner.status();
            if !message.is_empty() {
                status.set_text(&message);
            }
            glib::ControlFlow::Continue
        });
    }
    settings.append(&status);
    let draft: Rc<dyn Fn() -> Settings> = {
        let master = master.clone();
        let boxes = boxes.clone();
        Rc::new(move || {
            let mut sources = Vec::new();
            for row in entries.borrow().iter() {
                let path = value(&row.0);
                if path.as_os_str().is_empty() {
                    continue;
                }
                let path = path.canonicalize().unwrap_or(path);
                if sources.iter().any(|s: &Source| s.path == path) {
                    continue;
                }
                sources.push(Source {
                    path,
                    photos: row.1.is_active(),
                    documents: row.2.is_active(),
                    videos: row.3.is_active(),
                    recursive: row.4.is_active(),
                });
            }
            let split = |entry: &gtk::Entry| {
                entry
                    .text()
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            };
            let types = |entry: &gtk::Entry| {
                split(entry)
                    .into_iter()
                    .map(|s| s.trim_start_matches('.').to_lowercase())
                    .collect()
            };
            Settings {
                enabled: master.is_active(),
                show_boxes: boxes.is_active(),
                sources,
                excluded: split(&excluded).iter().map(|p| paths::expand(p)).collect(),
                photo_extensions: types(&photos),
                document_extensions: types(&docs),
                video_extensions: types(&video),
                embedded_images: embedded.is_active(),
                pdf_pages: rendered.is_active(),
                page_limit: pages.value_as_int() as usize,
                video_minutes: minutes.value_as_int() as usize,
                video_frame_limit: frames.value_as_int() as usize,
                extra_video_frames: extra.is_active(),
                extra_video_interval: interval.value(),
                min_face: min.value_as_int() as u32,
                confidence: confidence.value() as f32,
            }
        })
    };
    {
        let controls = controls.clone();
        let boxes = boxes.clone();
        master.connect_active_notify(move |switch| {
            controls.set_sensitive(switch.is_active());
            boxes.set_sensitive(switch.is_active());
        });
    }

    let people = settings_page();
    settings_heading(
        &people,
        "People",
        "Name face groups and find the files where they appear.",
    );
    let summary = label("");
    people.append(&summary);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 5);
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let filter = gtk::SearchEntry::new();
    filter.set_placeholder_text(Some(crate::localization::text("Filter people or group ID")));
    let reload = gtk::Button::with_label(crate::localization::text("Refresh"));
    let more = gtk::Button::with_label(crate::localization::text("Show more"));
    let merge_name = text("");
    merge_name.set_placeholder_text(Some(crate::localization::text("Merged name (optional; keeps an existing name)")));
    merge_name.set_hexpand(true);
    let merge_button = gtk::Button::with_label(crate::localization::text("Merge selected"));
    merge_button.set_widget_name("people-merge");
    merge_button.set_tooltip_text(Some(crate::localization::text("Merge the checked face groups into the first checked group")));
    merge_button.set_sensitive(false);
    tools.append(&filter);
    tools.append(&merge_name);
    tools.append(&merge_button);
    tools.append(&reload);
    people.append(&tools);
    let notice = label("");
    notice.set_widget_name("people-merge-status");
    people.append(&notice);
    people.append(&list);
    people.append(&more);
    let selections = Rc::new(RefCell::new(Vec::<i64>::new()));
    let cache = Rc::new(RefCell::new(Vec::<faces::Person>::new()));
    let thumbnails = Rc::new(RefCell::new(HashMap::<i64, Option<gtk::gdk::Texture>>::new()));
    let limit = Rc::new(Cell::new(PEOPLE_PAGE_SIZE));
    let draw: Rc<dyn Fn()> = {
        let cache = cache.clone();
        let thumbnails = thumbnails.clone();
        let limit = limit.clone();
        let filter = filter.downgrade();
        let list = list.downgrade();
        let more = more.downgrade();
        let summary = summary.downgrade();
        let selections = selections.clone();
        let merge_button = merge_button.downgrade();
        let ui = Rc::downgrade(ui);
        let dialog = dialog.downgrade();
        Rc::new(move || {
            let (Some(list), Some(filter), Some(more), Some(summary)) = (
                list.upgrade(),
                filter.upgrade(),
                more.upgrade(),
                summary.upgrade(),
            ) else {
                return;
            };
            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            let query = filter.text().to_lowercase();
            let cache = cache.borrow();
            let rows = cache
                .iter()
                .filter(|p| {
                    query.is_empty()
                        || p.name
                            .as_ref()
                            .is_some_and(|name| name.to_lowercase().contains(&query))
                        || p.id.to_string().contains(query.trim_start_matches('#'))
                })
                .collect::<Vec<_>>();
            more.set_visible(rows.len() > limit.get());
            let mut requests = Vec::new();
            for person in rows.into_iter().take(limit.get()) {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
                let id = person.id;
                let choose = gtk::CheckButton::new();
                choose.set_widget_name(&format!("person-select-{id}", id = id));
                choose.set_active(selections.borrow().contains(&id));
                choose.set_tooltip_text(Some(crate::localization::text("Check to include this face group in a merge")));
                row.append(&choose);
                {
                    let selections = selections.clone();
                    let merge_button = merge_button.clone();
                    choose.connect_toggled(move |choose| {
                        let count = {
                            let mut selections = selections.borrow_mut();
                            if choose.is_active() {
                                if !selections.contains(&id) {
                                    selections.push(id);
                                }
                            } else {
                                selections.retain(|selected| *selected != id);
                            }
                            selections.len()
                        };
                        if let Some(merge_button) = merge_button.upgrade() {
                            merge_button.set_sensitive(count >= 2);
                        }
                    });
                }
                let (preview, icon) = face_button(person);
                match thumbnails.borrow().get(&person.id) {
                    Some(Some(texture)) => {
                        icon.set_paintable(Some(texture));
                        preview.set_sensitive(true);
                    }
                    None => {
                        if let Some(sample) = person.sample.clone() {
                            requests.push((person.id, sample, preview.downgrade(), icon.downgrade()));
                        }
                    }
                    Some(None) => {}
                }
                row.append(&preview);
                row.append(&label(&format!("{} files", person.files)));
                let input = text(person.name.as_deref().unwrap_or(""));
                input.set_hexpand(true);
                input.set_placeholder_text(Some(&format!("Unnamed #{}", person.id)));
                row.append(&input);
                let name = gtk::Button::with_label(crate::localization::text("Save name"));
                let search = gtk::Button::with_label(crate::localization::text("Find files"));
                row.append(&name);
                row.append(&search);
                list.append(&row);
                let summary = summary.clone();
                name.connect_clicked(move |_| {
                    let result = (|| {
                        if !Settings::read().enabled {
                            anyhow::bail!("Face indexing is off");
                        }
                        Index::existing(&index_dir())?
                            .ok_or_else(|| anyhow::anyhow!("Face index is unavailable"))?
                            .rename(id, &input.text())
                    })();
                    match result {
                        Ok(()) => summary.set_text(crate::localization::text("Name saved. Refresh to update the list.")),
                        Err(e) => summary.set_text(&e.to_string()),
                    }
                });
                let dialog = dialog.clone();
                let ui = ui.clone();
                search.connect_clicked(move |_| {
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                    if let Some(ui) = ui.upgrade() {
                        ui.window.present();
                        apply_filter(&ui, Filter::All);
                        ui.entry.set_text(&format!("person: #{id}", id = id));
                        ui.entry.grab_focus();
                    }
                });
            }
            let thumbnails = thumbnails.clone();
            glib::MainContext::default().spawn_local(async move {
                for (id, sample, preview, icon) in requests {
                    // Redrawing the filtered/paged list drops its old widgets and pending work.
                    if preview.upgrade().is_none() {
                        break;
                    }
                    let texture = gtk::gio::spawn_blocking(move || sample.preview(FACE_ICON_SIZE as u32))
                        .await
                        .ok()
                        .flatten()
                        .and_then(face_texture);
                    let (Some(preview), Some(icon)) = (preview.upgrade(), icon.upgrade()) else {
                        break;
                    };
                    if let Some(texture) = texture.as_ref() {
                        icon.set_paintable(Some(texture));
                        preview.set_sensitive(true);
                    }
                    thumbnails.borrow_mut().insert(id, texture);
                }
            });
        })
    };
    let refresh_people: Rc<dyn Fn()> = {
        let summary = summary.downgrade();
        let cache = cache.clone();
        let thumbnails = thumbnails.clone();
        let draw = draw.clone();
        let selections = selections.clone();
        let merge_button = merge_button.downgrade();
        Rc::new(move || {
            let Some(summary) = summary.upgrade() else {
                return;
            };
            let path = index_dir();
            let (tx, rx) = std::sync::mpsc::sync_channel::<PeopleReply>(1);
            std::thread::spawn(move || {
                let settings = Settings::read();
                let result = (|| match Index::existing(&path)? {
                    Some(index) => Ok((index.stats(&settings)?, index.people(&settings)?)),
                    None => Ok((faces::Stats::default(), Vec::new())),
                })();
                let _ = tx.send(result);
            });
            let summary = summary.downgrade();
            let cache = cache.clone();
            let thumbnails = thumbnails.clone();
            let draw = draw.clone();
            let selections = selections.clone();
            let merge_button = merge_button.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || {
                let Some(summary) = summary.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                match rx.try_recv() {
                    Ok(Ok((stats, people))) => {
                        let message = if Settings::read().enabled {
                            crate::localization::format!("{} files with faces · {} appearances · {} named · {} unnamed\n{} photos · {} documents · {} videos",
                                stats.files_with_faces,stats.faces,stats.named,stats.unnamed,stats.photos,stats.documents,stats.videos)
                        } else {
                            crate::localization::text("Face search is off. Enable it in Face indexing.").into()
                        };
                        summary.set_text(&message);
                        *cache.borrow_mut() = people;
                        selections.borrow_mut().clear();
                        if let Some(merge_button) = merge_button.upgrade() {
                            merge_button.set_sensitive(false);
                        }
                        thumbnails.borrow_mut().clear();
                        draw();
                        glib::ControlFlow::Break
                    }
                    Ok(Err(error)) => {
                        summary.set_text(&error.to_string());
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
                }
            });
        })
    };
    {
        let draw = draw.clone();
        let limit = limit.clone();
        filter.connect_search_changed(move |_| {
            limit.set(PEOPLE_PAGE_SIZE);
            draw();
        });
    }
    {
        let draw = draw.clone();
        more.connect_clicked(move |_| {
            limit.set(limit.get() + PEOPLE_PAGE_SIZE);
            draw();
        });
    }
    {
        let refresh = refresh_people.clone();
        reload.connect_clicked(move |_| refresh());
    }
    {
        let selections = selections.clone();
        let merge_name = merge_name.clone();
        let notice = notice.clone();
        let refresh = refresh_people.clone();
        merge_button.connect_clicked(move |button| {
            let ids = selections.borrow().clone();
            if ids.len() < 2 {
                notice.set_text(crate::localization::text("Select at least two face groups to merge."));
                return;
            }
            if !Settings::read().enabled {
                notice.set_text(crate::localization::text("Face indexing is off."));
                return;
            }
            let name = merge_name.text();
            let name = name.trim();
            let name = (!name.is_empty()).then_some(name);
            let result = (|| {
                let index = Index::existing(&index_dir())?
                    .ok_or_else(|| anyhow::anyhow!("Face index is unavailable"))?;
                index.merge(&ids, name)
            })();
            match result {
                Ok(person) => {
                    notice.set_text(&crate::localization::format!("Merged {} face groups into #{person}.", ids.len(), person = person));
                    selections.borrow_mut().clear();
                    merge_name.set_text("");
                    button.set_sensitive(false);
                    refresh();
                }
                Err(error) => notice.set_text(&error.to_string()),
            }
        });
    }
    Pages {
        settings,
        people,
        refresh_people,
        draft,
    }
}
