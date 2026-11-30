//! Preview presentation, asynchronous rendering and clipboard media helpers.
use super::*;

/// A preview job's answer, tagged with the selection it was started for.
pub(super) enum PreviewMsg {
    Ready { generation: u64, path: PathBuf },
    DocumentThumbnail { generation: u64, path: Option<PathBuf> },
    HighlightPrepared { generation: u64, job: preview_highlight::Job },
    LiteralHighlightReady { generation: u64, path: Option<PathBuf>, job: preview_highlight::Job },
    ClipboardImage { generation: u64, width: u32, height: u32, rgba: Vec<u8> },
    ClipboardFiles { generation: u64, files: Vec<String> },
    BookText { generation: u64, text: Option<String> },
    Failed { generation: u64 },
    ImageDetails { generation: u64, text: String, location: Option<LocationResult> },
    Location { generation: u64, location: LocationResult },
    FaceBoxes { generation: u64, faces: Vec<snapx::faces::FileFace> },
}

pub(super) struct LocationResult {
    coordinates: snapx::geo_location::Coordinates,
    description: snapx::geo_location::LocationDescription,
    name: Option<String>,
}

struct LocationMap {
    root: gtk::Box,
    #[cfg(feature = "maps")]
    export: Option<map_view::Export>,
}

/// The map card's caption. Only the `maps` preview reads it; without libshumate the
/// location text is rendered by the panel and these fields have no consumer.
#[derive(Clone, Default)]
#[cfg_attr(not(feature = "maps"), allow(dead_code))]
struct MapCaption {
    city: Option<String>,
    country: Option<String>,
    name: Option<String>,
}

fn map_caption(location: &LocationResult) -> MapCaption {
    let language = localization::LANGUAGES[localization::current()].0;
    MapCaption {
        city: location.description.city.clone(),
        country: location.description.country.map(|country| {
            snapx::geo_location::country_name(&country.code, language).unwrap_or(&country.name).to_string()
        }),
        name: location.name.clone(),
    }
}

#[cfg(feature = "maps")]
fn location_map(coordinates: snapx::geo_location::Coordinates, country: Option<String>,
    caption: &MapCaption, large: bool) -> LocationMap {
    let view = map_view::widget(coordinates, country, map_view::Caption {
        city: caption.city.clone(),
        country: caption.country.clone(),
        name: caption.name.clone(),
    }, large);
    LocationMap { root: view.root, export: view.export }
}

#[cfg(not(feature = "maps"))]
fn location_map(_coordinates: snapx::geo_location::Coordinates, _country: Option<String>,
    _caption: &MapCaption, _large: bool) -> LocationMap {
    let fallback = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fallback.append(&label("Map preview is not available in this build.", "preview-meta"));
    LocationMap { root: fallback }
}



impl PreviewMsg {
    /// A renderer may finish after selection changes; only its owning generation may reach the view.
    pub(super) fn is_current(&self, current: u64) -> bool {
        let generation = match self {
            Self::Ready { generation, .. } | Self::DocumentThumbnail { generation, .. } | Self::HighlightPrepared { generation, .. }
            | Self::LiteralHighlightReady { generation, .. } | Self::ClipboardImage { generation, .. }
            | Self::ClipboardFiles { generation, .. } | Self::BookText { generation, .. }
            | Self::Failed { generation } | Self::ImageDetails { generation, .. }
            | Self::Location { generation, .. } | Self::FaceBoxes { generation, .. } => *generation,
        };
        generation == current
    }
}

/// Show a rendered page or frame the selection still wants.
pub(super) fn drain_previews(ui: &Rc<Ui>) {
    let mut messages = Vec::new();
    {
        let receiver = ui.previews.borrow();
        loop {
            match receiver.try_recv() {
                Ok(message) => messages.push(message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }
    for message in messages {
        if !message.is_current(ui.preview_generation.get()) { continue; }
        match message {
            PreviewMsg::DocumentThumbnail { path, .. } => {
                if let Some(slot) = ui.media_slot.borrow().as_ref().and_then(|media| media.first_child())
                    .and_then(|child| child.downcast::<gtk::Box>().ok())
                    .filter(|slot| slot.widget_name() == "native-document-preview") {
                    clear_box(&slot);
                    match path {
                        Some(path) => {
                            let picture = gtk::Picture::for_filename(path);
                            picture.set_can_shrink(true);
                            slot.append(&image_zoom::view(picture));
                        }
                        None => slot.append(&label(launcher_text("Document thumbnail unavailable. Use Quick Look to view the file.", "صورة المستند غير متاحة. استخدم Quick Look لعرض الملف."), "preview-meta")),
                    }
                }
            }
            PreviewMsg::HighlightPrepared { generation, job } => preview_highlight::queue(ui, generation, job),
            PreviewMsg::LiteralHighlightReady { generation, path, job } => {
                if let Some(path) = path { show_picture(ui, &path); }
                preview_highlight::queue_image_rank(ui, generation, job);
            }
            PreviewMsg::FaceBoxes { faces, .. } => {
                let settings = snapx::faces::Settings::effective(query_session::snapshot().value());
                if settings.show_boxes {
                    if let Some(view) = ui.face_boxes.borrow().as_ref() {
                        view.set_faces(faces);
                    }
                }
            }
            PreviewMsg::Ready { path, .. } => {
                ui.state.borrow_mut().preview_pending = false;
                show_picture(ui, &path);
            }
            PreviewMsg::ClipboardImage { width, height, rgba, .. } => {
                ui.state.borrow_mut().preview_pending = false;
                show_clipboard_thumbnail(ui, width, height, rgba);
            }
            PreviewMsg::ClipboardFiles { files, .. } => {
                ui.state.borrow_mut().preview_pending = false;
                show_clipboard_files(ui, &files);
            }
            PreviewMsg::BookText { text, .. } => {
                ui.state.borrow_mut().preview_pending = false;
                if let Some(text) = text.filter(|text| !text.trim().is_empty()) { show_book_text(ui, &text); }
            }
            PreviewMsg::ImageDetails { text, location, .. } => {
                if let Some(details) = ui.image_details.borrow().clone() {
                    let text = match location.as_ref() {
                        Some(location) => format!("{text}\n{}", location_description(location)),
                        None => text,
                    };
                    details.set_text(&text);
                    details.set_visible(!text.is_empty());
                    if let (Some(location), Some(parent)) = (location, details.parent().and_then(|p| p.downcast::<gtk::Box>().ok())) {
                        if let Some(media) = ui.media_slot.borrow().clone() {
                            let frame = if media.has_css_class("preview-media") { Some(media) }
                                else { media.parent().and_then(|parent| parent.downcast::<gtk::Box>().ok()) };
                            if let Some(frame) = frame {
                                frame.set_vexpand(false);
                                frame.set_height_request(if ui.compact.get() { 100 } else { 140 });
                            }
                        }
                        let caption = map_caption(&location);
                        let map = location_map(location.coordinates, country_code(&location), &caption, false);
                        parent.append(&map.root);
                        append_map_actions(ui, &map);
                        let actions = shortcuts::action_flow();
                        append_location_actions(ui, &actions, location.coordinates, true);
                        ui.preview_actions.append(&actions);
                    }
                }
            }
            PreviewMsg::Location { location, .. } => {
                if let Some(media) = ui.media_slot.borrow().clone() {
                    clear_box(&media);
                    let summary = label(&location_description(&location), "preview-meta");
                    summary.set_margin_start(8);
                    summary.set_margin_top(6);
                    media.append(&summary);
                    let caption = map_caption(&location);
                    let map = location_map(location.coordinates, country_code(&location), &caption, true);
                    media.append(&map.root);
                    append_quick_map_menu(ui, &map);
                }
            }
            PreviewMsg::Failed { .. } => {
                ui.state.borrow_mut().preview_pending = false;
                show_preview_failure(ui);
            }
        }
    }
}


pub(super) fn preview_key(row: &RowData) -> String {
    match &row.target {
        Target::File(hit) => format!("file\u{1f}{}\u{1f}{}\u{1f}{:?}\u{1f}{}\u{1f}{:?}\u{1f}{:?}\u{1f}{}\u{1f}{:?}", hit.path, hit.kind, hit.loc, hit.excerpt, hit.cosine, hit.segment_id, hit.info, hit.phrase_match),
        Target::Quick(Action::RestoreClipboardImage { id, pinned, .. }) => format!("clipboard-image\u{1f}{id}\u{1f}{pinned}"),
        Target::Quick(Action::RestoreClipboardFiles { id, pinned, .. }) => format!("clipboard-files\u{1f}{id}\u{1f}{pinned}"),
        Target::Quick(Action::InspectProcesses { network: Some(data), .. }) => format!("network\u{1f}{}", data.key),
        Target::Quick(Action::TerminateProcesses { processes, executable_paths, .. } | Action::InspectProcesses { processes, executable_paths, .. }) => format!("resource\u{1f}{}\u{1f}{}\u{1f}{processes:?}\u{1f}{executable_paths:?}", row.title, row.subtitle),
        Target::Quick(Action::KillApp { pids, .. }) => format!("kill\u{1f}{}\u{1f}{}\u{1f}{pids:?}", row.title, row.subtitle),
        Target::Quick(Action::Container { engine, id, details, .. }) => format!("container\u{1f}{engine:?}\u{1f}{id}\u{1f}{details:?}"),
        Target::Quick(_) => format!("quick\u{1f}{}\u{1f}{}\u{1f}{}", row.kind, row.title, row.subtitle),
    }
}

pub(super) fn preview_key_with_phase(row:&RowData,meaning_ready:bool)->String {
    let mut key=preview_key(row);
    if matches!(row.target,Target::File(_)){key.push_str(if meaning_ready {"\u{1f}meaning"}else{"\u{1f}words"});}
    key
}

fn advance_preview_generation(ui: &Rc<Ui>) -> u64 {
    let generation = ui.preview_generation.get().wrapping_add(1);
    ui.preview_generation.set(generation);
    // The previous selection's renders are now unwanted: stop them before they finish.
    ui.preview_cancel.borrow().cancel();
    *ui.preview_cancel.borrow_mut() = preview_cancel::Cancel::default();
    let mut pending = ui.highlight_pending.borrow_mut();
    if !pending.is_empty() {
        pending.clear();
        ui.workers.with_serve(|search| search.invalidate_preview(generation));
    }
    generation
}

pub(super) fn stop_media(ui: &Ui) {
    if let Some(preview) = ui.media_preview.borrow().as_ref() { preview.stop(); }
}

/// Empty the preview pane and invalidate work for the previous selection.
pub(super) fn clear_preview(ui: &Rc<Ui>) {
    close_native_preview();
    advance_preview_generation(ui);
    if let Some(preview) = ui.media_preview.borrow_mut().take() { preview.stop(); }
    ui.file_menu.borrow_mut().take();
    ui.file_actions.borrow_mut().take();
    ui.preview_shortcuts.clear();
    clear_box(&ui.preview);
    clear_box(&ui.preview_actions);
    *ui.media_slot.borrow_mut() = None;
    *ui.image_details.borrow_mut() = None;
    ui.face_boxes.borrow_mut().take();
    ui.preview_key.borrow_mut().clear();
    ui.state.borrow_mut().preview_pending = false;
}

/// Build the preview for the current selection.
pub(super) fn show_preview(ui: &Rc<Ui>) {
    let row = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).cloned()
    };
    let Some(row) = row else {
        clear_preview(ui);
        return;
    };
    let mut key = preview_key_with_phase(&row,ui.state.borrow().meaning_ready);
    if row.kind == "resource" && !matches!(&row.target, Target::Quick(Action::InspectProcesses { network: Some(_), .. })) {
        if snapx_app::quick::resource::parse_query(&ui.entry.text()) == Some(snapx_app::quick::resource::Resource::Net) {
            key.push_str(&format!("\u{1f}{:?}", snapx_app::quick::network_history::today()));
        }
        if let Target::Quick(action) = &row.target {
            if let Some((processes, _)) = action.process_details() {
                key.push_str(&format!("\u{1f}{:?}", snapx_app::quick::resource::oldest_uptime(processes)));
            }
        }
    }
    if row.kind == "equation" {
        key.push_str("\u{1f}");
        key.push_str(ui.entry.text().as_str());
    }
    if *ui.preview_key.borrow() == key {
        return;
    }
    close_native_preview();
    if let Some(preview) = ui.media_preview.borrow_mut().take() { preview.stop(); }
    advance_preview_generation(ui);
    *ui.preview_key.borrow_mut() = key;
    ui.state.borrow_mut().preview_pending = false;

    ui.file_menu.borrow_mut().take();
    ui.file_actions.borrow_mut().take();
    ui.preview_shortcuts.clear();
    clear_box(&ui.preview);
    clear_box(&ui.preview_actions);
    *ui.media_slot.borrow_mut() = None;
    *ui.image_details.borrow_mut() = None;
    ui.face_boxes.borrow_mut().take();

    let pane = gtk::Box::new(gtk::Orientation::Vertical, 6);
    pane.set_hexpand(true);
    let evidence = match &row.target { Target::File(hit) => hit.phrase_match.is_some(), _ => false };
    let (frame, media) = preview_surface(evidence, ui.compact.get());
    *ui.media_slot.borrow_mut() = Some(media.clone());
    pane.append(&frame);

    match &row.target {
        Target::File(hit) => {
            show_phrase_evidence(&frame, hit, ui.entry.text().trim());
            preview_file(ui, &pane, &media, hit, ui.entry.text().trim());
        }
        Target::Quick(action) => preview_quick(ui, &pane, &media, &row, action),
    }

    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(ANIMATION_MILLIS);
    revealer.set_reveal_child(false);
    revealer.set_child(Some(&pane));
    ui.preview.append(&revealer);
    typography::apply_tree(&revealer);
    glib::timeout_add_local_once(Duration::from_millis(0), move || revealer.set_reveal_child(true));
}

/// The formats a file goes on the clipboard as: the file for file managers, its path for text fields,
/// and, when it is a readable picture, the pixels themselves for image-aware apps.
#[cfg(any(test, not(target_os = "macos")))]
pub(super) fn file_clipboard_providers(paths: &[String], image: Option<&gtk::gdk::Texture>) -> Vec<gtk::gdk::ContentProvider> {
    let (uri_list, gnome_files) = file_buffer::clipboard_formats(paths);
    let mut providers = vec![
        gtk::gdk::ContentProvider::for_bytes("text/uri-list", &glib::Bytes::from_owned(uri_list)),
        gtk::gdk::ContentProvider::for_bytes("x-special/gnome-copied-files", &glib::Bytes::from_owned(gnome_files)),
        gtk::gdk::ContentProvider::for_bytes("application/x-kde-cutselection", &glib::Bytes::from_owned(b"0".to_vec())),
        gtk::gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &glib::Bytes::from_owned(paths.join("\n").into_bytes())),
    ];
    if let Some(image) = image {
        providers.push(gtk::gdk::ContentProvider::for_value(&image.to_value()));
    }
    providers
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_clipboard_providers(providers: &[gtk::gdk::ContentProvider]) -> Result<(), String> {
    let Some(display) = gtk::gdk::Display::default() else { return Err("Clipboard unavailable".into()) };
    display.clipboard().set_content(Some(&gtk::gdk::ContentProvider::new_union(providers))).map_err(|error| error.to_string())
}

/// Files for a file manager, and their paths for a text field. A copy, never a cut.
pub(super) fn copy_files_to_clipboard(paths: &[String]) -> Result<(), String> {
    copy_file_content(paths, None)
}

fn copy_file_content(paths: &[String], image: Option<&gtk::gdk::Texture>) -> Result<(), String> {
    if paths.is_empty() { return Err("No files to copy".into()); }
    if paths.iter().any(|path| !Path::new(path).is_absolute() || !Path::new(path).exists()) {
        return Err("A file or folder is no longer available".into());
    }
    #[cfg(target_os = "macos")]
    { super::macos_clipboard::copy_files(paths, image) }
    #[cfg(not(target_os = "macos"))]
    { set_clipboard_providers(&file_clipboard_providers(paths, image)) }
}

pub(super) fn is_image_path(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|value| value.to_str()).unwrap_or("");
    matches!(extension.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg")
}

/// One previewed file. A picture also carries its pixels, so an image paste target does not receive a path.
pub(super) fn copy_preview_file(path: &str, image: bool) -> Result<(), String> {
    let texture = if image { image_texture(path) } else { None };
    copy_file_content(std::slice::from_ref(&path.to_string()), texture.as_ref())
}

/// Decode a bounded picture for the clipboard. Unsupported or oversized files still copy as files.
pub(super) fn image_texture(path: &str) -> Option<gtk::gdk::Texture> {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_PIXELS: u64 = 50_000_000;
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES { return None; }
    let svg = Path::new(path).extension().and_then(|value| value.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    if !svg {
        let (width, height) = image::image_dimensions(path).ok()?;
        if u64::from(width).saturating_mul(u64::from(height)) > MAX_PIXELS { return None; }
    }
    gtk::gdk::Texture::from_filename(path).ok()
}

/// Keep phrase evidence inside the frame while asynchronous previews replace only the media content.
pub(super) fn preview_surface(has_evidence: bool, compact: bool) -> (gtk::Box, gtk::Box) {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("preview-media");
    frame.set_height_request(if compact { 100 } else { PREVIEW_MEDIA_HEIGHT });
    frame.set_hexpand(true);
    frame.set_overflow(gtk::Overflow::Hidden);
    if !has_evidence { return (frame.clone(), frame); }
    let media = gtk::Box::new(gtk::Orientation::Vertical, 0);
    media.set_hexpand(true);
    media.set_vexpand(true);
    frame.append(&media);
    (frame, media)
}

/// Show phrase evidence separately when the usual passage does not contain it.
pub(super) fn show_phrase_evidence(frame: &gtk::Box, hit: &FileHit, query: &str) {
    if let Some(phrase) = hit.phrase_match.as_ref() {
        let evidence = gtk::Box::new(gtk::Orientation::Vertical, 2);
        evidence.add_css_class("preview-match");
        evidence.set_margin_start(12);
        evidence.set_margin_end(12);
        evidence.set_margin_top(10);
        evidence.set_margin_bottom(10);
        let heading = if hit.kind == "pdf" {
            phrase.loc.filter(|page| page.is_finite() && *page >= 1.0)
                .map(|page| format!("Text match · page {:.0}", page))
                .unwrap_or_else(|| "Text match".to_string())
        } else { "Text match".to_string() };
        let title = label(&heading, "preview-meta");
        title.set_xalign(0.0);
        evidence.append(&title);
        let passage = clean_excerpt(&phrase.excerpt);
        let text = label("", "preview-text");
        text.set_markup(&preview_highlight::marked_words(&passage, query));
        text.set_wrap(true);
        text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        text.set_lines(3);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.set_selectable(true);
        text.set_xalign(0.0);
        evidence.append(&text);
        frame.prepend(&evidence);
    }
}

/// A file: the picture or rendered page, its name, folder, details, the passage, and the actions.
pub(super) fn preview_file(ui: &Rc<Ui>, pane: &gtk::Box, media: &gtk::Box, hit: &FileHit, query: &str) {
    let playback = media_preview::is_media(hit).then(|| {
        let preview = media_preview::MediaPreview::new(ui, pane, media, hit);
        *ui.media_preview.borrow_mut() = Some(preview.clone());
        preview
    });
    let media = playback.as_ref().map_or(media, |preview| &preview.poster);
    let document_visual = cfg!(target_os = "macos") && visual_document(Path::new(&hit.path));
    if document_visual { start_document_thumbnail(ui, media, hit); }
    match hit.kind.as_str() {
        "folder" => media.append(&centered_icon("folder-symbolic")),
        "image" | "screenshot" => {
            let path = Path::new(&hit.path);
            if path.is_file() {
                let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
                if matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg") {
                    let (picture, boxes) = picture_widget(path);
                    media.append(&picture);
                    *ui.face_boxes.borrow_mut() = Some(boxes);
                    start_face_boxes(ui);
                    if !query.trim().is_empty() && (hit.kind == "screenshot" || hit.segment == "ocr") {
                        prepare_image_highlight(ui, path.to_path_buf(), hit.path.clone(), query.to_string(), preview_highlight::literal_query(query,&hit.excerpt));
                    }
                } else {
                    start_image_preview(ui, media, hit, query);
                }
            } else {
                media.append(&centered_icon("image-x-generic-symbolic"));
            }
        }
        "pdf" => start_pdf_preview(ui, media, hit, query),
        "video" => start_video_preview(ui, media, hit),
        "audio" => {
            media.append(&centered_icon("audio-x-generic-symbolic"));
        }
        "doc" | "code" | "note" if !hit.excerpt.trim().is_empty() => {
            // The search response already includes a bounded excerpt from the matching
            // indexed chunk, so a book preview needs no archive read or conversion.
            let text = label(&clean_excerpt(&hit.excerpt), "preview-text");
            text.set_wrap(true);
            text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.set_selectable(true);
            text.set_xalign(0.0);
            text.set_yalign(0.0);
            let passage = clean_excerpt(&hit.excerpt);
            if hit.kind == "code" {
                text.add_css_class("code");
                text.set_markup(&preview_highlight::code_markup(&passage,&preview_highlight::literal_query(query,&hit.excerpt),hit.loc.unwrap_or(1.0).max(1.0) as u64,hit.focus.filter(|n|n.is_finite()&&*n>=1.0).map(|n|n as u64)));
            } else { preview_highlight::queue_text(ui,&text,&passage,query); }
            let scroll = gtk::ScrolledWindow::new();
            scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            scroll.set_vexpand(true);
            scroll.set_child(Some(&text));
            media.append(&scroll);
        }
        "code" => {
            media.append(&centered_icon("text-x-script-symbolic"));
        }
        _ if document_visual => {}
        _ => {
            media.append(&centered_icon("x-office-document-symbolic"));
        }
    }


    let is_epub = Path::new(&hit.path).extension().and_then(|s| s.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("epub") || ext.eq_ignore_ascii_case("kepub"));
    if is_epub && hit.segment == "chunk" && hit.info.get("source_modality").and_then(Value::as_str) != Some("image") {
        if let Some(segment) = hit.segment_id { start_book_text(ui, &hit.path, segment); }
    }
    let display_name = note_title(hit).unwrap_or_else(|| book_display_title(hit, is_epub));
    let title = label(&filename_display(&display_name), "preview-title");
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title.set_lines(2);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_tooltip_text(Some(&display_name));
    pane.append(&title);

    let place = hit.info.get("notebook").and_then(Value::as_str).map(str::trim).filter(|place| !place.is_empty())
        .map(str::to_string).unwrap_or_else(|| folder_of(&hit.path));
    let folder = label(&place, "preview-folder");
    folder.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    pane.append(&folder);

    let meta_text = if matches!(hit.kind.as_str(), "image" | "screenshot") {
        kind_title(&hit.kind, &hit.path)
    } else { details_line(hit) };
    let meta = label(&meta_text, "preview-meta");
    meta.set_ellipsize(gtk::pango::EllipsizeMode::End);
    pane.append(&meta);
    if hit.segment != "browse" && hit.segment != "fuzzy_name" {
        let status = label(&result_status::label(hit.index_state.as_deref(),hit.index_detail.as_deref(),hit.content_searchable), "preview-meta");
        status.set_wrap(true); status.set_xalign(0.0); pane.append(&status);
    }

    if let Some(similarity) = semantic_similarity(hit.cosine) {
        let similarity = label(&similarity, "preview-meta");
        similarity.set_tooltip_text(Some("Cosine similarity of the query and this file’s best semantic segment. Search order also uses other signals."));
        pane.prepend(&similarity);
    }

    if hit.kind != "folder" {
        let details = label("", "preview-meta");
        details.set_wrap(true);
        details.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        details.set_xalign(0.0);
        details.set_selectable(true);
        details.set_valign(gtk::Align::Start);
        details.set_visible(false);
        let details_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        details_row.set_hexpand(true);
        details.set_hexpand(true);
        details_row.append(&details);
        pane.append(&details_row);
        *ui.image_details.borrow_mut() = Some(details);
        let generation = ui.preview_generation.get();
        let path = PathBuf::from(&hit.path);
        let kind = hit.kind.clone();
        let sender = ui.preview_sender.clone();
        preview_workers::submit("metadata", move || {
            let (text, location) = preview_file_metadata(&path, &kind);
            let _ = sender.send(PreviewMsg::ImageDetails { generation, text, location });
        });
    }
    if !matches!(hit.kind.as_str(), "image" | "screenshot" | "doc" | "code") {
        let excerpt = clean_excerpt(&hit.excerpt);
        if !excerpt.is_empty() {
            let text = label(&excerpt, "preview-excerpt");
            if hit.kind == "code" {
                text.add_css_class("code");
            }
            text.set_wrap(true);
            text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.set_selectable(true);
            text.set_xalign(0.0);
            text.set_yalign(0.0);
            preview_highlight::queue_text(ui,&text,&excerpt,query);
            pane.append(&text);
        }
    }

    use shortcuts::*;
    let actions = action_flow();
    if let Some(preview) = playback {
        actions.insert(&preview.actions(ui), -1);
    } else {
        let open = preview_button(ui, &open_label(hit), true, OPEN);
        let panel = ui.clone();
        open.connect_clicked(move |_| activate_selected(&panel, false));
        actions.insert(&open, -1);
    }
    let copy = preview_button(ui, localization::tr("copy"), false, FILE_COPY);
    let image = is_image_path(&hit.path);
    tooltip(&copy, if image {
        "Copy the image and the file, or its path for a text field"
    } else {
        "Copy the file for a file manager, or its path for a text field"
    }, FILE_COPY);
    let path = hit.path.clone();
    let panel = ui.clone();
    copy.connect_clicked(move |button| match copy_preview_file(&path, image) {
        Ok(()) => flash_button(button, localization::tr("copied"), localization::tr("copy")),
        Err(error) => panel.count.set_text(&format!("Could not copy: {error}")),
    });
    actions.insert(&copy, -1);

    #[cfg(target_os = "macos")]
    if hit.kind != "folder" {
        let quicklook = gtk::Button::with_label("Quick Look");
        quicklook.add_css_class("preview-action");
        let hit = hit.clone();
        let panel = Rc::downgrade(ui);
        quicklook.connect_clicked(move |_| {
            if !hit_in_scope(&hit) || !Path::new(&hit.path).is_file() { return; }
            let Ok(path) = std::ffi::CString::new(hit.path.as_bytes()) else { return; };
            if unsafe { snapx_macos_quicklook_open(path.as_ptr()) } == 0 {
                if let Some(ui) = panel.upgrade() { ui.count.set_text("Could not open Quick Look for this file."); }
            }
        });
        actions.insert(&quicklook, -1);
    }

    let menu = gtk::MenuButton::new();
    menu.set_direction(gtk::ArrowType::Up);
    menu.set_child(Some(&content(Some(localization::tr("actions")), None, ACTIONS, false)));
    menu.set_always_show_arrow(true);
    describe(&menu, localization::tr("actions"), ACTIONS, None);
    menu.add_css_class("preview-action");
    let popover = gtk::Popover::new();
    popover.set_position(gtk::PositionType::Top);
    populate_file_actions(ui, hit, &popover);
    menu.set_popover(Some(&popover));
    actions.insert(&menu, -1);
    *ui.file_menu.borrow_mut() = Some(menu);
    ui.preview_actions.append(&actions);
}

fn populate_file_actions(ui: &Rc<Ui>, hit: &FileHit, popover: &gtk::Popover) {
    use file_actions::CopyFileAs;
    use shortcuts::*;
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 2);
    choices.add_css_class("file-actions-menu");
    let bindings = attach_preview_menu_shortcuts(ui, popover);
    let add = |title, icon, binding, action: fn(&Rc<Ui>)| {
        file_action_row(ui, popover, &choices, &bindings, title, icon, binding, action);
    };
    let in_buffer = ui.file_buffer.borrow().contains(&hit.path);
    add(
        localization::tr(if in_buffer { "remove_buffer" } else { "add_buffer" }),
        if in_buffer { "list-remove-symbolic" } else { "list-add-symbolic" },
        BUFFER,
        toggle_selected_buffer,
    );
    add(localization::tr("review_buffer"), "document-open-recent-symbolic", REVIEW_BUFFER, show_file_buffer);
    let face_settings = snapx::faces::Settings::effective(query_session::snapshot().value());
    if face_settings.enabled && matches!(hit.kind.as_str(), "image" | "screenshot") {
        let (title, icon) = if face_settings.show_boxes {
            ("Hide face boxes", "view-conceal-symbolic")
        } else {
            ("Show face boxes", "view-reveal-symbolic")
        };
        file_toggle_row(ui, popover, &choices, title, icon, toggle_face_boxes);
    }
    add(localization::tr("copy_path"), "edit-copy-symbolic", COPY, copy_selected);
    for (title, icon, binding, format) in [
        (localization::tr("copy_name"), "text-x-generic-symbolic", COPY_NAME, CopyFileAs::Name),
        (localization::tr("copy_uri"), "insert-link-symbolic", COPY_URI, CopyFileAs::Uri),
    ] {
        let text = file_actions::text(&hit.path, format);
        file_action_row(ui, popover, &choices, &bindings, title, icon, binding, move |ui| {
            ui.window.clipboard().set_text(&text);
        });
    }
    let reveal = if note_source(hit) == Some("joplin") {
        launcher_text("Copy note link", "نسخ رابط الملاحظة")
    } else {
        localization::tr("show_folder")
    };
    add(reveal, "folder-open-symbolic", REVEAL, |ui| activate_selected(ui, true));
    *ui.file_actions.borrow_mut() = Some((choices.clone(), bindings.clone()));
    popover.set_child(Some(&choices));
}

pub(super) fn attach_preview_menu_shortcuts(
    ui: &Rc<Ui>, popover: &gtk::Popover,
) -> Rc<shortcuts::Controls> {
    let panel = Rc::downgrade(ui);
    let popup = popover.downgrade();
    shortcuts::Controls::attach_with(popover, move |key, modifiers| {
        let (Some(ui), Some(popup)) = (panel.upgrade(), popup.upgrade()) else { return false };
        if !popup.is_mapped() { return false; }
        ui.preview_shortcuts.dispatch_after(key, modifiers, || {
            popup.popdown();
            ui.entry.grab_focus_without_selecting();
        })
    })
}

fn file_action_row(
    ui: &Rc<Ui>, popover: &gtk::Popover, choices: &gtk::Box, bindings: &shortcuts::Controls,
    title: &str, icon: &str, binding: shortcuts::Binding, action: impl Fn(&Rc<Ui>) + 'static,
) {
    let button = gtk::Button::new();
    button.add_css_class("shortcut-menu-row");
    shortcuts::decorate(&button, title, Some(icon), binding, None, true);
    bindings.add(&button, binding);
    let panel = Rc::downgrade(ui);
    let popup = popover.downgrade();
    button.connect_clicked(move |_| {
        if let Some(popup) = popup.upgrade() { popup.popdown(); }
        if let Some(ui) = panel.upgrade() {
            ui.entry.grab_focus_without_selecting();
            action(&ui);
        }
    });
    choices.append(&button);
}

/// A menu row with no shortcut: the click itself is the quick toggle.
fn file_toggle_row(
    ui: &Rc<Ui>,
    popover: &gtk::Popover,
    choices: &gtk::Box,
    title: &str,
    icon: &str,
    action: impl Fn(&Rc<Ui>) + 'static,
) {
    let button = gtk::Button::new();
    button.add_css_class("shortcut-menu-row");
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.add_css_class("shortcut-content");
    content.set_direction(if localization::rtl() {
        gtk::TextDirection::Rtl
    } else {
        gtk::TextDirection::Ltr
    });
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    content.append(&image);
    let label = gtk::Label::new(Some(title));
    label.add_css_class("shortcut-title");
    label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_hexpand(true);
    content.append(&label);
    button.set_child(Some(&content));
    shortcuts::set_accessible_label(&button, title);
    button.set_tooltip_text(Some(title));
    let panel = Rc::downgrade(ui);
    let popup = popover.downgrade();
    button.connect_clicked(move |_| {
        if let Some(popup) = popup.upgrade() {
            popup.popdown();
        }
        if let Some(ui) = panel.upgrade() {
            ui.entry.grab_focus_without_selecting();
            action(&ui);
        }
    });
    choices.append(&button);
}

/// Flip the preview preference and apply it to the picture already on screen.
fn toggle_face_boxes(ui: &Rc<Ui>) {
    let snapshot = query_session::snapshot();
    let show = !snapx::faces::Settings::effective(snapshot.value()).show_boxes;
    if let Err(error) = snapx::faces::set_show_boxes(snapshot.path(), show) {
        ui.count.set_text(&format!("Could not update face boxes: {error}"));
        return;
    }
    query_session::invalidate();
    if show {
        start_face_boxes(ui);
    } else if let Some(view) = ui.face_boxes.borrow().as_ref() {
        view.set_faces(Vec::new());
    }
}

#[cfg(feature = "maps")]
fn map_action_row(
    choices: &gtk::Box,
    bindings: &shortcuts::Controls,
    popover: Option<&gtk::Popover>,
    title: &str,
    icon: &str,
    binding: shortcuts::Binding,
    action: impl Fn() + 'static,
) {
    let button = gtk::Button::new();
    button.add_css_class("shortcut-menu-row");
    shortcuts::decorate(&button, title, Some(icon), binding, None, true);
    bindings.add(&button, binding);
    let popup = popover.map(|popover| popover.downgrade());
    button.connect_clicked(move |_| {
        if let Some(popup) = popup.as_ref().and_then(|popup| popup.upgrade()) { popup.popdown(); }
        action();
    });
    choices.append(&button);
}

#[cfg(feature = "maps")]
fn map_rows(choices: &gtk::Box, bindings: &shortcuts::Controls, popover: Option<&gtk::Popover>,
    export: &map_view::Export) {
    let save = export.clone();
    map_action_row(choices, bindings, popover,
        launcher_text("Save map image (Full HD)…", "حفظ صورة الخريطة (دقة كاملة)…"),
        "document-save-symbolic", shortcuts::Binding::alt(gtk::gdk::Key::s), move || save.save());
    let copy = export.clone();
    map_action_row(choices, bindings, popover,
        launcher_text("Copy map image", "نسخ صورة الخريطة"),
        "edit-copy-symbolic", shortcuts::Binding::alt(gtk::gdk::Key::m), move || copy.copy());
}

/// Add Full HD save/copy rows to the existing Actions menu of a file preview.
#[cfg(feature = "maps")]
fn append_map_actions(ui: &Rc<Ui>, map: &LocationMap) {
    let Some(export) = map.export.as_ref() else { return };
    let Some((choices, bindings)) = ui.file_actions.borrow().clone() else { return };
    let popover = choices.parent().and_then(|parent| parent.downcast::<gtk::Popover>().ok());
    choices.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    map_rows(&choices, &bindings, popover.as_ref(), export);
}

#[cfg(not(feature = "maps"))]
fn append_map_actions(_ui: &Rc<Ui>, _map: &LocationMap) {}

/// Location searches have no file Actions menu, so give their map its own.
#[cfg(feature = "maps")]
fn append_quick_map_menu(ui: &Rc<Ui>, map: &LocationMap) {
    let Some(export) = map.export.as_ref() else { return };
    let menu = gtk::MenuButton::new();
    menu.set_direction(gtk::ArrowType::Up);
    menu.set_child(Some(&shortcuts::content(Some(localization::tr("actions")), None, shortcuts::ACTIONS, false)));
    menu.set_always_show_arrow(true);
    shortcuts::describe(&menu, localization::tr("actions"), shortcuts::ACTIONS, None);
    menu.add_css_class("preview-action");
    let popover = gtk::Popover::new();
    popover.set_position(gtk::PositionType::Top);
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 2);
    choices.add_css_class("file-actions-menu");
    let bindings = attach_preview_menu_shortcuts(ui, &popover);
    map_rows(&choices, &bindings, Some(&popover), export);
    popover.set_child(Some(&choices));
    menu.set_popover(Some(&popover));
    ui.preview_actions.append(&menu);
}

#[cfg(not(feature = "maps"))]
fn append_quick_map_menu(_ui: &Rc<Ui>, _map: &LocationMap) {}

pub(super) fn book_display_title(hit: &FileHit, is_epub: bool) -> String {
    if is_epub {
        if let Some(title) = hit.info.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return title.to_string();
        }
    }
    basename(&hit.path)
}

#[cfg(test)]
mod book_metadata_tests {
    use super::*;
    #[test]
    fn indexed_title_and_section_are_used_with_filename_fallback() {
        let row = file_row(&serde_json::json!({"path":"/books/filename.epub", "kind":"doc", "segment":"chunk", "segment_id":17, "loc":3, "info":{"title":" Book title ","chapter":"Chapter two"}})).unwrap();
        let Target::File(hit) = row.target else { panic!("file row") };
        assert_eq!(book_display_title(&hit, true), "Book title");
        assert_eq!(segment_line(&hit).as_deref(), Some("Chapter two"));
        assert_eq!(hit.segment_id, Some(17));
        assert_eq!(book_display_title(&hit, false), "filename.epub");
    }
}

/// Fetch the indexed text in a worker; the short indexed excerpt remains visible meanwhile.
pub(super) fn start_book_text(ui: &Rc<Ui>, path: &str, segment: i64) {
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let path = path.to_string();
    let index = query_session::snapshot().index().join(snapx::store::MAIN_FILE);
    ui.state.borrow_mut().preview_pending = true;
    preview_workers::submit("book", move || {
        let text = book_preview::passage(&index, &path, segment).ok().flatten();
        let _ = sender.send(PreviewMsg::BookText { generation, text });
    });
}

pub(super) fn show_book_text(ui: &Rc<Ui>, text: &str) {
    let Some(media) = ui.media_slot.borrow().clone() else { return };
    let label = label(text.trim(), "preview-text");
    label.set_wrap(true); label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true); label.set_xalign(0.0); label.set_yalign(0.0);
    preview_highlight::queue_text(ui,&label,text.trim(),ui.entry.text().as_str());
    let scroll = gtk::ScrolledWindow::new(); scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true); scroll.set_child(Some(&label)); scroll.add_css_class("preview-text-scroll");
    clear_box(&media); media.append(&scroll);
}

/// A quick row: the equation, the glyph, the copied text or the app icon, then the action that runs it.
pub(super) fn currency_rate_details(subtitle: &str, updated: Option<&str>, refreshed: Option<bool>) -> String {
    let mut lines = Vec::new();
    if let Some(value) = updated {
        let mut parts = value.split_whitespace();
        if let (Some(date), Some(time)) = (parts.next(), parts.next()) {
            lines.push(format!("• Date: {date}"));
            lines.push(format!("• Time: {time} UTC"));
            lines.push("• Source: ExchangeRate-API".to_string());
        }
    }
    if lines.is_empty() { lines.push(format!("• {subtitle}")); }
    if refreshed == Some(false) { lines.push("• Refresh failed; showing saved rate if available".into()); }
    lines.join("\n")
}

/// The pair's saved daily rates under the converted amount, when any have been recorded.
pub(super) fn rate_history_card(ui: &Rc<Ui>, dark: bool) -> Option<gtk::Box> {
    let query = ui.entry.text();
    let (from, to) = snapx_app::quick::units::currency_pair(&query)?;
    ui.launcher.ensure_pair_history(&from, &to);
    let points = snapx_app::quick::rates::recent_pair(
        &snapx_app::quick::rates::default_history_path(),
        &from,
        &to,
        rate_history::SHOWN_POINTS,
    );
    (!points.is_empty()).then(|| rate_history::widget(&points, &from, &to, dark))
}

/// A compact live summary for the selected container, replacing the generic icon.
pub(super) fn container_preview(details: &snapx_app::quick::containers::ContainerDetails, id: &str) -> gtk::ScrolledWindow {
    fn value(text: &str, fallback: &str) -> String {
        if text.trim().is_empty() { fallback.to_string() } else { text.to_string() }
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(20); content.set_margin_bottom(20);
    content.set_margin_start(20); content.set_margin_end(20);
    let heading = label("RESOURCE USAGE", "preview-meta");
    heading.set_xalign(0.0);
    content.append(&heading);
    let metrics = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    for (caption, reading) in [("CPU", value(&details.cpu, "Unavailable")),
        ("Memory", value(&details.memory, "Unavailable"))] {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        column.set_hexpand(true);
        let caption = label(caption, "preview-meta"); caption.set_xalign(0.0);
        let reading = label(&reading, "preview-title"); reading.set_xalign(0.0);
        reading.set_wrap(true); reading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        column.append(&caption); column.append(&reading); metrics.append(&column);
    }
    content.append(&metrics);
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let rows = gtk::Grid::new(); rows.set_column_spacing(18); rows.set_row_spacing(13); rows.set_hexpand(true);
    for (index, (caption, reading)) in [
        ("Uptime", value(&details.status, "Unavailable")),
        ("Memory %", value(&details.memory_percent, "Unavailable")),
        ("Image", value(&details.image, "Unavailable")),
        ("Ports", value(&details.ports, "None published")),
        ("Container ID", id.to_string()),
    ].into_iter().enumerate() {
        let caption = label(caption, "preview-meta");
        caption.set_xalign(0.0); caption.set_yalign(0.0);
        let reading = label(&reading, "preview-text");
        reading.set_xalign(0.0); reading.set_yalign(0.0); reading.set_hexpand(true);
        reading.set_selectable(true); reading.set_wrap(true); reading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        reading.set_max_width_chars(36);
        rows.attach(&caption, 0, index as i32, 1, 1);
        rows.attach(&reading, 1, index as i32, 1, 1);
    }
    content.append(&rows);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true); scroll.set_hexpand(true);
    scroll.set_child(Some(&content));
    scroll
}

fn resource_metric_row(title: &str, values: &[(&str, String)]) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let heading = label(title, "preview-meta");
    heading.set_xalign(0.0);
    section.append(&heading);
    let metrics = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    for (caption, value) in values {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 1);
        column.set_hexpand(true);
        let caption = label(caption, "preview-meta"); caption.set_xalign(0.0);
        let reading = label(value, "resource-reading"); reading.set_xalign(0.0);
        reading.set_wrap(true); reading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        column.append(&caption); column.append(&reading); metrics.append(&column);
    }
    section.append(&metrics);
    section
}

fn resource_summary(resource: snapx_app::quick::resource::Resource, subtitle: &str, processes: Option<&[(u32, u64)]>) -> gtk::Box {
    use snapx_app::quick::resource::{oldest_uptime, preview_metrics, Resource};
    let summary = gtk::Box::new(gtk::Orientation::Vertical, 8);
    summary.add_css_class("network-summary");
    let uptime = processes.and_then(oldest_uptime).unwrap_or_else(|| "Unavailable".into());
    let mut metrics = preview_metrics(resource, subtitle);
    if resource != Resource::Net { metrics.push(("Oldest process uptime", uptime.clone())); }
    let title = match resource {
        Resource::Cpu => "SELECTED APP · LIVE CPU",
        Resource::Ram => "SELECTED APP · MEMORY",
        Resource::Disk => "SELECTED APP · LIVE DISK SPEED",
        Resource::Net => "SELECTED APP · LIVE SPEED",
    };
    summary.append(&resource_metric_row(title, &metrics));
    if resource == Resource::Net {
        let today = snapx_app::quick::network_history::today();
        let down = today.map(|t| snapx_app::quick::kill::format_ram(t.download)).unwrap_or_else(|| "Unavailable".into());
        let up = today.map(|t| snapx_app::quick::kill::format_ram(t.upload)).unwrap_or_else(|| "Unavailable".into());
        summary.append(&resource_metric_row("DEVICE · RECORDED TODAY", &[("↓ Download", down), ("↑ Upload", up)]));
        let note = label("Since tracking began; may be incomplete", "preview-meta");
        note.set_xalign(0.0); note.set_wrap(true);
        summary.append(&note);
        if processes.is_some() {
            let uptime = label(&format!("Oldest process uptime: {uptime}"), "resource-uptime");
            uptime.set_xalign(0.0); uptime.set_wrap(true);
            summary.append(&uptime);
        }
    }
    summary
}

fn executable_location(media: &gtk::Box, executable_paths: &[String]) {
    let heading = label("Executable location", "preview-title");
    heading.set_margin_top(16); heading.set_margin_start(16); heading.set_margin_end(16);
    media.append(&heading);
    let bundles = snapx_app::quick::resource::application_bundles(executable_paths);
    let text = if executable_paths.is_empty() {
        "Location unavailable".to_string()
    } else if bundles.is_empty() {
        executable_paths.join("\n\n")
    } else {
        format!("Application bundle\n{}\n\nExecutable\n{}", bundles.join("\n"), executable_paths.join("\n\n"))
    };
    let location = label(&text, "preview-text");
    location.set_selectable(true); location.set_wrap(true);
    location.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    location.set_xalign(0.0); location.set_yalign(0.0);
    location.set_margin_top(10); location.set_margin_bottom(16);
    location.set_margin_start(16); location.set_margin_end(16);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true); scroll.set_child(Some(&location));
    media.append(&scroll);
}

fn kill_summary(ui: &Rc<Ui>, subtitle: &str, identities: &[(u32, u64)]) -> gtk::Box {
    let summary = gtk::Box::new(gtk::Orientation::Vertical, 8);
    summary.add_css_class("network-summary");
    summary.append(&resource_metric_row("SELECTED APP · SEARCH SNAPSHOT", &snapx_app::quick::resource::kill_preview_metrics(subtitle)));
    let text = |identities: &[(u32, u64)]| format!("Oldest process uptime: {}", snapx_app::quick::resource::oldest_uptime(identities).unwrap_or_else(|| "Unavailable".into()));
    let uptime = label(&text(identities), "resource-uptime");
    uptime.set_xalign(0.0); uptime.set_wrap(true);
    summary.append(&uptime);
    let weak_ui = Rc::downgrade(ui);
    let generation = ui.preview_generation.get();
    let identities = identities.to_vec();
    let pids: Vec<_> = identities.iter().map(|(pid, _)| *pid).collect();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        let Some(ui) = weak_ui.upgrade() else { return glib::ControlFlow::Break };
        if !ui.window.is_visible() || ui.preview_generation.get() != generation { return glib::ControlFlow::Break; }
        let (current, _) = snapx_app::quick::resource::process_preview_details(&pids);
        let live: Vec<_> = current.into_iter().filter(|identity| identities.contains(identity)).collect();
        uptime.set_text(&text(&live));
        glib::ControlFlow::Continue
    });
    summary
}

pub(super) fn preview_quick(ui: &Rc<Ui>, pane: &gtk::Box, media: &gtk::Box, row: &RowData, action: &Action) {
    if let Action::InspectProcesses { network: Some(data), .. } = action {
        super::network_preview::show(ui, pane, media, data);
        return;
    }
    let is_currency = row.kind == "convert" && snapx_app::quick::units::wants_rates(&ui.entry.text());
    let is_stock = row.kind == "stock";
    let coordinates = if row.kind == "coordinates" {
        quick_text(action).and_then(|text| snapx::geo_location::parse_coordinates(&text))
    } else { None };
    let kill_details = match action {
        Action::KillApp { pids, .. } => Some(snapx_app::quick::resource::process_preview_details(pids)),
        _ => None,
    };
    let process_details = action.process_details();
    let graph_text = (row.kind == "equation").then(|| {
        let query = ui.entry.text();
        let text = query.trim();
        text.strip_prefix('=').or_else(|| text.strip_prefix("calc ")).unwrap_or(text).trim().to_string()
    });
    let surface = graph_text.as_deref().and_then(snapx_app::quick::calc::surface);
    let plot = if surface.is_some() { None } else { graph_text.as_deref().and_then(snapx_app::quick::calc::graph) };
    match row.kind.as_str() {
        "coordinates" => {
            let loading = label(launcher_text("Finding location…", "جارٍ تحديد الموقع…"), "preview-meta");
            loading.set_halign(gtk::Align::Center);
            loading.set_valign(gtk::Align::Center);
            loading.set_vexpand(true);
            media.append(&loading);
            if let Some(coordinates) = coordinates {
                let generation = ui.preview_generation.get();
                let sender = ui.preview_sender.clone();
                preview_workers::submit("location", move || {
                    let location = resolve_location(coordinates, None);
                    let _ = sender.send(PreviewMsg::Location { generation, location });
                });
            }
        }
        "container" => {
            if let Action::Container { id, details, .. } = action { media.append(&container_preview(details, id)); }
        }
        "calendar" => {
            if let Some(text) = quick_text(action) {
                let grid = label(&text, "calendar-grid");
                grid.set_halign(gtk::Align::Center);
                grid.set_valign(gtk::Align::Center);
                grid.set_hexpand(true);
                grid.set_vexpand(true);
                media.append(&grid);
            }
        }
        "equation" => {
            if let Some(surface) = surface.as_ref() {
                let expression = label(&math_display::format(&format!("z = {}", surface.expression)), "graph-expression");
                expression.set_xalign(0.5);
                expression.set_margin_top(10);
                expression.set_ellipsize(gtk::pango::EllipsizeMode::End);
                media.append(&expression);
                media.append(&graph3d::widget(surface, !ui.window.has_css_class("appearance-light")));
            } else if let (Some(text), Some(plot)) = (graph_text.as_deref(), plot.as_ref()) {
                let expression = label(&math_display::format(snapx_app::quick::calc::graph_expression(text)), "graph-expression");
                expression.set_xalign(0.5);
                expression.set_margin_top(10);
                expression.set_ellipsize(gtk::pango::EllipsizeMode::End);
                media.append(&expression);
                media.append(&graph::widget(plot, !ui.window.has_css_class("appearance-light")));
            }
        }
        "calc" | "convert" => {
            let equation = row.subtitle.split(" · ").next().unwrap_or(row.title.as_str());
            let big = if row.kind == "calc" { equation } else { row.title.as_str() };
            if row.kind == "calc" {
                if let Some(equation) = math_layout::widget(big) {
                    media.append(&equation);
                } else {
                    let equation = label(big, "preview-equation");
                    equation.set_wrap(true);
                    equation.set_justify(gtk::Justification::Center);
                    equation.set_halign(gtk::Align::Center);
                    equation.set_valign(gtk::Align::Center);
                    equation.set_hexpand(true);
                    equation.set_vexpand(true);
                    media.append(&equation);
                }
            } else {
            let equation = label(big, "preview-equation");
            equation.set_wrap(true);
            equation.set_justify(gtk::Justification::Center);
            equation.set_xalign(0.5);
            equation.set_halign(gtk::Align::Center);
            equation.set_valign(gtk::Align::Center);
            equation.set_hexpand(true);
            equation.set_vexpand(true);
            media.append(&equation);
            let details = if is_currency {
                let details = currency_rate_details(&row.subtitle, ui.launcher.rates_updated().as_deref(), ui.launcher.last_rate_refresh_succeeded());
                if ui.launcher.rates_stale() { format!("{details} · cached / stale") } else { details }
            } else {
                row.subtitle.clone()
            };
            let detail = label(&details, "preview-meta");
            detail.set_wrap(true);
            detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            detail.set_justify(gtk::Justification::Center);
            detail.set_xalign(0.5);
            detail.set_margin_start(12);
            detail.set_margin_end(12);
            detail.set_margin_bottom(16);
            media.append(&detail);
            if is_currency {
                let dark = !ui.window.has_css_class("appearance-light");
                if let Some(card) = rate_history_card(ui, dark) { media.append(&card); }
            }
            }
        }
        "stock" => match ui.launcher.stock_query(&ui.entry.text()) {
            Some(Ok(query)) => {
                let dark = !ui.window.has_css_class("appearance-light");
                media.append(&stock_chart::card(ui, &query, dark));
            }
            None => {
                let heading = label("Resolving symbol…", "preview-title");
                heading.set_halign(gtk::Align::Center);
                media.append(&heading);
                let hint = label(
                    "Searching the home market and US exchanges",
                    "preview-meta",
                );
                hint.set_halign(gtk::Align::Center);
                media.append(&hint);
            }
            Some(Err(error)) => {
                let (heading, hint) = snapx_app::quick::stock_view::error_text(&error);
                let heading = label(&heading, "preview-title");
                heading.set_halign(gtk::Align::Center);
                heading.set_justify(gtk::Justification::Center);
                media.append(&heading);
                let hint = label(&hint, "preview-meta");
                hint.set_halign(gtk::Align::Center);
                hint.set_justify(gtk::Justification::Center);
                media.append(&hint);
            }
        },
        "emoji" | "symbol" | "emoticon" => {
            let glyph = label(&row.title, if row.kind == "emoticon" { "preview-equation" } else { "preview-glyph" });
            glyph.set_wrap(true);
            glyph.set_justify(gtk::Justification::Center);
            glyph.set_xalign(0.5);
            glyph.set_halign(gtk::Align::Center);
            glyph.set_valign(gtk::Align::Center);
            glyph.set_hexpand(true);
            glyph.set_vexpand(true);
            media.append(&glyph);
        }
        "kill" if matches!(action, Action::KillApp { .. }) => {
            if let Some((identities, executable_paths)) = &kill_details {
                pane.prepend(&kill_summary(ui, &row.subtitle, identities));
                media.set_height_request(if ui.compact.get() { 100 } else { 190 });
                executable_location(media, executable_paths);
            }
        }
        "resource" if process_details.is_none()
            && snapx_app::quick::resource::parse_query(&ui.entry.text()) == Some(snapx_app::quick::resource::Resource::Net) => {
            pane.prepend(&resource_summary(snapx_app::quick::resource::Resource::Net, &row.subtitle, None));
            media.set_visible(false);
        }
        "resource" if process_details.is_some() => {
            if let Some((processes, executable_paths)) = process_details {
                if let Some(resource) = snapx_app::quick::resource::parse_query(&ui.entry.text()) {
                    pane.prepend(&resource_summary(resource, &row.subtitle, Some(processes)));
                    media.set_height_request(if ui.compact.get() { 100 } else { 190 });
                }
                executable_location(media, executable_paths);
            }
        }
        "clipboard" if matches!(action, Action::RestoreClipboardFiles { .. }) => {
            if let Action::RestoreClipboardFiles { id, .. } = action { start_clipboard_files(ui, media, *id); }
        }
        "clipboard" if matches!(action, Action::RestoreClipboardImage { .. }) => {
            if let Action::RestoreClipboardImage { id, .. } = action { start_clipboard_thumbnail(ui, media, *id); }
        }
        "clipboard" | "snippet" => {
            let text = quick_text(action).unwrap_or_else(|| row.title.clone());
            let snippet = label(&clean_excerpt(&text), "preview-text");
            snippet.set_wrap(true);
            snippet.set_selectable(true);
            snippet.set_xalign(0.0);
            snippet.set_yalign(0.0);
            snippet.set_margin_top(14);
            snippet.set_margin_bottom(14);
            snippet.set_margin_start(16);
            snippet.set_margin_end(16);
            let scroll = gtk::ScrolledWindow::new();
            scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            scroll.set_vexpand(true);
            scroll.set_child(Some(&snippet));
            scroll.add_css_class("preview-text-scroll");
            media.append(&scroll);
        }
        _ => {
            media.append(&media_icon_widget(&row.icon, 96));
        }
    }

    if coordinates.is_none() && !is_currency && !is_stock {
        let title_text = match row.kind.as_str() {
            "calc" | "convert" => row.title.clone(),
            "emoji" | "symbol" | "emoticon" => row.subtitle.clone(),
            "clipboard" if matches!(action, Action::RestoreClipboardImage { .. }) => "Clipboard image".to_string(),
            "clipboard" if matches!(action, Action::RestoreClipboardFiles { .. }) => row.title.clone(),
            "clipboard" => "Clipboard text".to_string(),
            _ => row.title.clone(),
        };
        let title = label(&title_text, "preview-title");
        title.set_wrap(true);
        title.set_lines(2);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        pane.append(&title);

        let meta_text = match row.kind.as_str() {
            "calc" => "Calculator · Enter copies".to_string(),
            "equation" => row.subtitle.clone(),
            "convert" => row.subtitle.clone(),
            "emoji" => "Emoji · Enter copies".to_string(),
            "symbol" => "Symbol · Enter copies".to_string(),
            "emoticon" => "Emoticon · Enter copies".to_string(),
            "clipboard" => row.subtitle.clone(),
            "snippet" => row.subtitle.clone(),
            "app" => "Application".to_string(),
            "install_app" => "Install".to_string(),
            "web" => "Web shortcut".to_string(),
            "system" => "System command".to_string(),
            "shell" => "Shell command".to_string(),
            "alias" => "Alias".to_string(),
            _ => row.subtitle.clone(),
        };
        let meta = label(&meta_text, "preview-meta");
        meta.set_wrap(true);
        meta.set_lines(3);
        meta.set_ellipsize(gtk::pango::EllipsizeMode::End);
        pane.append(&meta);
    }

    let has_location = process_details.is_some_and(|(_, paths)| !paths.is_empty());
    if quick_action_label(action).is_empty() && !has_location && !is_currency && !is_stock && plot.is_none() {
        return;
    }
    use gtk::gdk::Key;
    use shortcuts::*;
    let actions = action_flow();
    if !quick_action_label(action).is_empty() {
        let run = preview_button(ui, if plot.is_some() { "Copy result" } else { quick_action_label(action) }, true, OPEN);
        if matches!(action, Action::KillApp { .. } | Action::TerminateProcesses { .. }) {
            run.add_css_class("destructive-action");
        }
        let panel = ui.clone();
        run.connect_clicked(move |_| activate_selected(&panel, false));
        actions.insert(&run, -1);
        if let Action::Container { engine, id, details, .. } = action {
            use snapx_app::quick::containers::Operation;
            for (title, operation, key) in [
                ("Open shell", Operation::Shell, Key::s),
                ("Restart", Operation::Restart, Key::r),
                ("Stop", Operation::Stop, Key::t),
            ] {
                let button = preview_button(ui, title, false, Binding::alt(key));
                if operation == Operation::Stop { button.add_css_class("destructive-action"); }
                let chosen = Action::Container { engine: *engine, id: id.clone(), operation, details: details.clone() };
                let panel = ui.clone();
                let kind = row.kind.clone();
                let generation = ui.preview_generation.get();
                button.connect_clicked(move |_| {
                    if panel.preview_generation.get() == generation { execute_quick_for_row(&panel, &chosen, &kind); }
                });
                actions.insert(&button, -1);
            }
        }
    }
    if let Some((_, executable_paths)) = process_details.filter(|(_, paths)| !paths.is_empty()) {
        let paths = executable_paths.join("\n");
        let copy = preview_button(ui, "Copy location", false, Binding::alt(Key::c));
        let panel = ui.clone();
        let kind = row.kind.clone();
        let selected_action = action.clone();
        let generation = ui.preview_generation.get();
        copy.connect_clicked(move |_| {
            if panel.preview_generation.get() == generation
                && panel.launcher.action_allowed(&selected_action, &kind, query_session::snapshot().value())
            {
                if let Some(display) = gtk::gdk::Display::default() { display.clipboard().set_text(&paths); }
            }
        });
        actions.insert(&copy, -1);
    }

    if matches!(action, Action::KillApp { .. }) {
        if let Some((_, paths)) = &kill_details {
            if !paths.is_empty() {
                let paths = paths.join("\n");
                let copy = preview_button(ui, "Copy location", false, Binding::alt(Key::c));
                copy.connect_clicked(move |_| {
                    if let Some(display) = gtk::gdk::Display::default() { display.clipboard().set_text(&paths); }
                });
                actions.insert(&copy, -1);
            }
        }
        let query = ui.entry.text().to_lowercase();
        let is_cpu = query.contains("cpu");
        let toggle_label = if is_cpu { "Sort by RAM" } else { "Sort by CPU" };
        let toggle_query = if is_cpu { "kill".to_string() } else { "kill cpu".to_string() };
        let toggle_btn = preview_button(ui, toggle_label, false, Binding::alt(Key::o));
        let ui_clone = ui.clone();
        toggle_btn.connect_clicked(move |_| {
            ui_clone.entry.set_text(&toggle_query);
            ui_clone.entry.set_position(-1);
            ui_clone.entry.grab_focus();
        });
        actions.insert(&toggle_btn, -1);
    }
    if let Some(coordinates) = coordinates {
        append_location_actions(ui, &actions, coordinates, false);
    }
    if plot.is_some() || surface.is_some() {
        let dark = !ui.window.has_css_class("appearance-light");
        let copy_graph = Binding::alt(Key::c);
        let copy = preview_button(ui, "Copy graph", false, copy_graph);
        tooltip(&copy, "Copy the graph as a PNG image", copy_graph);
        let copy_plot = plot.clone();
        let copy_surface = surface.clone();
        copy.connect_clicked(move |button| {
            let copied = match (copy_plot.as_ref(), copy_surface.as_ref()) {
                (Some(plot), _) => copy_graph_png(plot, dark),
                (_, Some(surface)) => copy_surface_png(surface, dark),
                _ => false,
            };
            flash_button(button, if copied { "Graph copied" } else { "Could not copy" }, "Copy graph");
        });
        actions.insert(&copy, -1);

        let save_graph = Binding::alt(Key::s);
        let save = preview_button(ui, "Save graph", false, save_graph);
        tooltip(&save, &format!("Save the graph as a PNG image in {GRAPH_SAVE_FOLDER}"), save_graph);
        let save_plot = plot.clone();
        let save_surface = surface.clone();
        let expression = if let Some(surface) = surface.as_ref() {
            format!("z = {}", surface.expression)
        } else {
            snapx_app::quick::calc::graph_expression(graph_text.as_deref().unwrap_or_default()).to_string()
        };
        let saved_path = Rc::new(RefCell::new(None::<PathBuf>));
        let save_window = ui.window.downgrade();
        save.connect_clicked(move |button| {
            if let Some(path) = saved_path.borrow().as_ref() {
                if let Some(window) = save_window.upgrade() {
                    let directory = path.parent().unwrap_or(path);
                    if let Err(error) = snapx_app::actions::ActionPorts::open(
                        &mut gtk_ports::GtkPorts::new(window), directory, "opening the saved graph folder",
                    ) {
                        tooltip(button, &format!("Could not open {}: {error}", directory.display()), save_graph);
                    }
                }
                return;
            }
            let result = match (save_plot.as_ref(), save_surface.as_ref()) {
                (Some(plot), _) => save_graph_png(plot, dark, &expression),
                (_, Some(surface)) => save_surface_png(surface, dark, &expression),
                _ => Err("Could not render the graph".to_string()),
            };
            match result {
                Ok(path) => {
                    set_label(button, "Open saved location");
                    tooltip(button, &format!("Open the folder containing {}", path.display()), save_graph);
                    *saved_path.borrow_mut() = Some(path);
                }
                Err(error) => {
                    set_label(button, "Could not save");
                    tooltip(button, &error, save_graph);
                    let button = button.downgrade();
                    let saved_path = saved_path.clone();
                    glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        if saved_path.borrow().is_none() {
                            if let Some(button) = button.upgrade() { set_label(&button, "Save graph"); }
                        }
                    });
                }
            }
        });
        actions.insert(&save, -1);
    }
    if is_currency {
        let update = preview_button(ui, "Update prices", false, Binding::alt(Key::u));
        update.set_sensitive(ui.launcher.market_policy(false).allows(snapx_app::quick::launcher::settings::Request::Manual));
        let panel = ui.clone();
        update.connect_clicked(move |button| {
            if panel.launcher.force_refresh_rates() || panel.launcher.rate_refresh_pending() {
                set_label(button, "Updating…");
                button.set_sensitive(false);
            } else {
                set_label(button, "Update disabled");
            }
        });
        actions.insert(&update, -1);
    }
    if let Action::DeleteEvent { id, date, title } = action {
        let reminder = preview_button(ui, "Add reminder…", false, Binding::alt(Key::r));
        let event = snapx_app::quick::events::Event { id: id.clone(), date: date.clone(), title: title.clone(), recurrence: None };
        let panel = ui.clone();
        reminder.connect_clicked(move |_| show_reminder_dialog(&panel, event.clone()));
        actions.insert(&reminder, -1);
    }
    if let Action::CopyClipboard { pinned, .. } | Action::RestoreClipboardImage { pinned, .. } | Action::RestoreClipboardFiles { pinned, .. } = action {
        let pin = preview_button(ui, if *pinned { "Unpin" } else { "Pin" }, false, CLIP_PIN);
        let panel = ui.clone();
        pin.connect_clicked(move |_| { toggle_clipboard_pin(&panel); });
        actions.insert(&pin, -1);
        let delete = preview_button(ui, "Delete…", false, CLIP_DELETE);
        tooltip(&delete, "Delete the selected clipboard entry; confirmation required", CLIP_DELETE);
        let panel = ui.clone();
        delete.connect_clicked(move |_| { confirm_selected_clipboard(&panel, false); });
        actions.insert(&delete, -1);
        let clear = preview_button(ui, "Clear history…", false, CLIP_CLEAR);
        tooltip(&clear, "Clear unpinned history; confirmation required", CLIP_CLEAR);
        let panel = ui.clone();
        clear.connect_clicked(move |_| { confirm_selected_clipboard(&panel, true); });
        actions.insert(&clear, -1);
    }
    if actions.first_child().is_some() { ui.preview_actions.append(&actions); }
}

pub(super) fn copy_png(bytes: Vec<u8>) -> bool {
    let Ok(texture) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) else { return false; };
    let Some(display) = gtk::gdk::Display::default() else { return false; };
    display.clipboard().set_texture(&texture);
    true
}

pub(super) fn copy_graph_png(plot: &snapx_app::quick::calc::GraphResult, dark: bool) -> bool {
    graph::png(plot, dark).is_some_and(copy_png)
}

pub(super) fn copy_surface_png(surface: &snapx_app::quick::calc::Surface3D, dark: bool) -> bool {
    graph3d::png(surface, dark).is_some_and(copy_png)
}

const GRAPH_SAVE_FOLDER: &str = if cfg!(target_os = "macos") { "Documents" } else { "Pictures" };

pub(super) fn save_png(bytes: Vec<u8>, expression: &str) -> Result<PathBuf, String> {
    let kind = if cfg!(target_os = "macos") { glib::UserDirectory::Documents } else { glib::UserDirectory::Pictures };
    let directory = glib::user_special_dir(kind)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(GRAPH_SAVE_FOLDER)))
        .ok_or_else(|| format!("{GRAPH_SAVE_FOLDER} folder is unavailable"))?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Could not create {}: {error}", directory.display()))?;
    let path = unique_graph_path(&directory, &graph_file_stem(expression));
    std::fs::write(&path, bytes).map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    Ok(path)
}

pub(super) fn save_graph_png(plot: &snapx_app::quick::calc::GraphResult, dark: bool, expression: &str) -> Result<PathBuf, String> {
    let bytes = graph::png(plot, dark).ok_or_else(|| "Could not render the graph".to_string())?;
    save_png(bytes, expression)
}

pub(super) fn save_surface_png(surface: &snapx_app::quick::calc::Surface3D, dark: bool, expression: &str) -> Result<PathBuf, String> {
    let bytes = graph3d::png(surface, dark).ok_or_else(|| "Could not render the graph".to_string())?;
    save_png(bytes, expression)
}

pub(super) fn graph_file_stem(expression: &str) -> String {
    let cleaned: String = expression.chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':') { ' ' } else { c })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.chars().take(60).collect();
    let name = if cleaned.is_empty() { "graph".to_string() } else { cleaned };
    format!("Snapx graph {name} {}", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"))
}

pub(super) fn unique_graph_path(directory: &Path, stem: &str) -> PathBuf {
    let mut path = directory.join(format!("{stem}.png"));
    let mut index = 2;
    while path.exists() {
        path = directory.join(format!("{stem} {index}.png"));
        index += 1;
    }
    path
}

pub(super) fn quick_text(action: &Action) -> Option<String> {
    match action {
        Action::Copy { text } | Action::CopySnippet { text } | Action::CopyClipboard { text, .. } => Some(text.clone()),
        Action::OpenUrl { url } => Some(url.clone()),
        _ => None,
    }
}

pub(super) fn quick_action_label(action: &Action) -> &'static str {
    match action {
        Action::Copy { .. } | Action::CopySnippet { .. } | Action::CopyClipboard { .. } => localization::tr("copy"),
        Action::RestoreClipboardImage { .. } => "Copy image",
        Action::RestoreClipboardFiles { .. } => "Copy files",
        Action::PinClipboard { .. } => "Pin",
        Action::SetClipboardCapture { enabled: true } => "Resume capture",
        Action::SetClipboardCapture { enabled: false } => "Pause capture",
        Action::DeleteClipboard { .. } => "Delete",
        Action::ClearClipboard => "Clear history",
        Action::OpenFileBuffer => "Review buffer",
        Action::AddBundleToBuffer => "Add to file buffer",
        Action::ExportBackup { .. } => "Export backup",
        Action::RestoreBackup { .. } => "Review restore",
        Action::EditSnippets => "Edit snippets",
        Action::EditQuicklinks => "Edit quicklinks",
        Action::StartTimer { .. } => "Start timer",
        Action::CancelTimer { .. } => "Cancel timer",
        Action::CompleteReminder { .. } => "Mark complete",
        Action::CreateEvent { .. } => "Add event",
        Action::DeleteEvent { .. } => "Delete event…",
        Action::CreateNote { .. } => "Create note",
        Action::OpenNote { .. } => "Open / edit",
        Action::ReopenHistory { .. } => "Reopen",
        Action::OpenPath { .. } => localization::tr("open"),
        Action::OpenUrl { .. } => localization::tr("open"),
        Action::LaunchApp { .. } => "Launch",
        Action::OpenSetting { .. } => "Open Settings",
        Action::InstallApp { .. } => "Install",
        Action::OmarchyMenu { .. } => "Run",
        Action::System { .. } | Action::Shell { .. } | Action::Agent { .. } => "Run",
        Action::Container { operation, .. } => match operation { snapx_app::quick::containers::Operation::Logs => "View logs", snapx_app::quick::containers::Operation::Shell => "Open shell", snapx_app::quick::containers::Operation::Stop => "Stop", snapx_app::quick::containers::Operation::Restart => "Restart" },
        Action::KillApp { .. } => "Kill",
        Action::TerminateProcesses { .. } => "Terminate",
        Action::SetSearch { .. } => "Select",
        Action::InspectProcesses { .. } | Action::None => "",
    }
}

fn valid_coordinates(latitude: f64, longitude: f64) -> Option<snapx::geo_location::Coordinates> {
    (latitude.is_finite() && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude))
        .then_some(snapx::geo_location::Coordinates { latitude, longitude })
}

// Called only by preview workers: loading the bundled polygons and cities can be expensive.
fn resolve_location(coordinates: snapx::geo_location::Coordinates, name: Option<String>) -> LocationResult {
    LocationResult { coordinates, description: snapx::geo_location::describe_coordinates(coordinates), name }
}

fn country_code(location: &LocationResult) -> Option<String> {
    location.description.country.map(|country| country.code.clone())
}

fn location_description(location: &LocationResult) -> String {
    let mut lines = Vec::new();
    if let Some(country) = location.description.country {
        let language = localization::LANGUAGES[localization::current()].0;
        let name = snapx::geo_location::country_name(&country.code, language).unwrap_or(&country.name);
        lines.push(format!("{}: {}", launcher_text("Country", "الدولة"), name));
    } else {
        lines.push(launcher_text("Country not identified", "تعذّر تحديد الدولة").to_string());
    }
    if let Some(city) = location.description.city.as_deref() {
        let distance = location.description.city_distance_km
            .map(|km| format!(" ({km:.1} km)")).unwrap_or_default();
        lines.push(format!("{}: {city}{distance}", launcher_text("Nearest city", "أقرب مدينة")));
    }
    lines.join("\n")
}

/// External services are opened only in response to an explicit menu choice.
fn append_location_actions(ui: &Rc<Ui>, actions: &gtk::FlowBox,
    coordinates: snapx::geo_location::Coordinates, include_copy: bool) {
    let generation = ui.preview_generation.get();
    if include_copy {
        let caption = launcher_text("Copy coordinates", "نسخ الإحداثيات");
        let copy = gtk::Button::with_label(caption);
        copy.add_css_class("preview-action");
        let weak = Rc::downgrade(ui);
        let text = format!("{}, {}", coordinates.latitude, coordinates.longitude);
        copy.connect_clicked(move |button| {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.preview_generation.get() == generation) {
                ui.window.clipboard().set_text(&text);
                flash_button(button, localization::tr("copied"), caption);
            }
        });
        actions.insert(&copy, -1);
    }
    let menu = gtk::MenuButton::new();
    menu.set_direction(gtk::ArrowType::Up);
    menu.set_label(launcher_text("Open in", "فتح باستخدام"));
    menu.set_always_show_arrow(true);
    menu.add_css_class("preview-action");
    menu.set_tooltip_text(Some(launcher_text("Open this location in a map service", "فتح الموقع في خدمة خرائط")));
    let popover = gtk::Popover::new();
    popover.set_position(gtk::PositionType::Top);
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 2);
    choices.add_css_class("file-actions-menu");
    for (name, url) in snapx::geo_location::map_links(coordinates) {
        let button = gtk::Button::with_label(name);
        button.add_css_class("shortcut-menu-row");
        let weak = Rc::downgrade(ui);
        let popup = popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(popup) = popup.upgrade() { popup.popdown(); }
            if let Some(ui) = weak.upgrade().filter(|ui| ui.preview_generation.get() == generation) {
                execute_quick(&ui, &Action::OpenUrl { url: url.clone() });
            }
        });
        choices.append(&button);
    }
    popover.set_child(Some(&choices));
    menu.set_popover(Some(&popover));
    actions.insert(&menu, -1);
}

/// The indexer's shared reader never invokes an image helper. Only a selected
/// preview falls back to vips for dimensions of unsupported image formats.
fn preview_file_metadata(path: &Path, kind: &str) -> (String, Option<LocationResult>) {
    let Ok(mut metadata) = snapx::file_metadata::read(path, kind) else { return (String::new(), None) };
    if matches!(kind, "image" | "screenshot") && !metadata.values.contains_key("dimensions") {
        if let Some(path) = path.to_str() {
            if let Ok(output) = snapx::comic::bounded_command("vipsheader", &["-a", path], 1024 * 1024) {
                let text = String::from_utf8_lossy(&output);
                let number = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.trim().parse::<u32>().ok()).filter(|n| *n > 0);
                if let Some((width, height)) = number("width:").zip(number("height:")) {
                    metadata.values.insert("dimensions".into(), format!("{width} × {height}"));
                }
            }
        }
    }
    let name = path.file_stem().and_then(|stem| stem.to_str()).map(|stem| format!("{stem}-map.png"));
    let location = metadata.latitude.zip(metadata.longitude)
        .and_then(|(latitude, longitude)| valid_coordinates(latitude, longitude))
        .map(|coordinates| resolve_location(coordinates, name));
    (format_file_metadata(&metadata), location)
}

/// Render only fields actually present on the original file.
pub(super) fn format_file_metadata(metadata: &snapx::file_metadata::FileMetadata) -> String {
    let mut lines = Vec::new();
    for (key, label) in [
        ("title", "metadata_title"), ("author", "metadata_author"), ("subject", "metadata_subject"),
        ("publisher", "metadata_publisher"), ("language", "metadata_language"), ("pages", "metadata_pages"),
        ("dimensions", "metadata_dimensions"), ("duration", "metadata_duration"),
        ("frame_rate", "metadata_frame_rate"), ("video_codec", "metadata_video_codec"),
        ("audio_codec", "metadata_audio_codec"), ("captured", "metadata_captured"),
        ("camera_make", "metadata_camera_make"), ("camera_model", "metadata_camera_model"),
        ("lens", "metadata_lens"), ("exposure", "metadata_exposure"), ("aperture", "metadata_aperture"),
        ("iso", "metadata_iso"), ("focal_length", "metadata_focal_length"),
        ("date", "metadata_date"), ("created", "metadata_created"), ("document_modified", "metadata_document_modified"),
        ("last_editor", "metadata_last_editor"), ("creator", "metadata_creator"), ("producer", "metadata_producer"),
        ("size", "metadata_size"), ("modified", "metadata_modified"),
    ] {
        if let Some(value) = metadata.values.get(key) {
            let value = match key {
                "size" => value.parse::<u64>().map(rough_size).unwrap_or_else(|_| value.clone()),
                "duration" => format!("{value} {}", localization::tr("metadata_seconds")),
                "frame_rate" => format!("{value} fps"),
                "captured" => match metadata.values.get("capture_offset") {
                    Some(offset) => format!("{value} {offset}"),
                    None => value.clone(),
                },
                _ => value.clone(),
            };
            lines.push(format!("{}: {value}", localization::tr(label)));
        }
    }
    if let (Some(lat), Some(lon)) = (metadata.latitude, metadata.longitude) {
        lines.push(format!("{}: {lat:.5}, {lon:.5}", localization::tr("metadata_location")));
    }
    lines.join("\n")
}

#[cfg(test)]
mod file_detail_tests {
    use super::*;

    #[test]
    fn detail_text_uses_real_present_fields_and_localized_labels() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/image-exif-gps.jpg");
        let metadata = snapx::file_metadata::read(&path, "image").unwrap();
        let text = format_file_metadata(&metadata);
        assert!(text.contains(&format!("{}: 2020:01:02 03:04:05", localization::tr("metadata_captured"))));
        assert!(text.contains(&format!("{}: 30.08667, 31.25000", localization::tr("metadata_location"))));
        assert!(text.contains(localization::tr("metadata_size")));
        assert!(!text.contains(localization::tr("metadata_author")));
        assert!(!text.contains(localization::tr("metadata_pages")));
    }
}

/// A stable cache key for one path, page/frame and query.
pub(super) fn preview_key_for(path: &str, at: u64, query: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    // A replaced or edited source must never reuse an old rendered preview.
    if let Ok(metadata) = std::fs::metadata(path) {
        metadata.len().hash(&mut hasher);
        metadata.modified().ok().hash(&mut hasher);
    }
    at.hash(&mut hasher);
    query.to_lowercase().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub(super) fn preview_cache_path(kind: &str, key: &str) -> PathBuf {
    let folder = paths::cache().join("previews");
    let _ = std::fs::create_dir_all(&folder);
    folder.join(format!("{kind}-{key}.png"))
}

/// Publish only complete files: workers can render the same selection concurrently.
pub(super) fn publish_preview(output: &Path, cached: &Path) -> PathBuf {
    let count = PREVIEW_FILES.fetch_add(1, Ordering::Relaxed);
    let staging = cached.with_extension(format!("{}.{}.tmp", std::process::id(), count));
    if std::fs::copy(output, &staging).is_ok() && std::fs::rename(&staging, cached).is_ok() {
        let _ = std::fs::remove_file(output);
        cached.to_path_buf()
    } else {
        let _ = std::fs::remove_file(staging);
        output.to_path_buf()
    }
}

/// A photo, screenshot or unsupported image (HEIC/AVIF/TIFF): convert off the main thread, then show it.
pub(super) fn start_image_preview(ui: &Rc<Ui>, media: &gtk::Box, hit: &FileHit, query: &str) {
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let path = PathBuf::from(&hit.path);
    let literal=preview_highlight::literal_query(query,&hit.excerpt);
    let query = query.to_string();
    let highlight = !query.trim().is_empty() && (hit.kind == "screenshot" || hit.segment == "ocr");
    ui.state.borrow_mut().preview_pending = true;
    pending_media(media, "Loading preview…");
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("image", move || {
        if cancel.cancelled() { return; }
        let output = readable_image(&path, &cancel);
        // A cancelled render's temporary output was already removed (or published to the cache) above.
        if cancel.cancelled() { return; }
        let message = match output {
            Some(base) => {
                let _ = sender.send(PreviewMsg::Ready { generation, path: base.clone() });
                if highlight {
                    let job = preview_highlight::prepare_image(&base, &path.to_string_lossy(), &query, &literal);
                    let _ = sender.send(PreviewMsg::HighlightPrepared { generation, job });
                }
                return;
            }
            None => PreviewMsg::Failed { generation },
        };
        let _ = sender.send(message);
    });
}

fn prepare_image_highlight(ui: &Rc<Ui>, base: PathBuf, source: String, query: String, literal:String) {
    let generation = ui.preview_generation.get(); let sender = ui.preview_sender.clone();
    preview_workers::submit("highlight", move || {
        let job = preview_highlight::prepare_image(&base, &source, &query, &literal);
        let _ = sender.send(PreviewMsg::HighlightPrepared { generation, job });
    });
}

/// GTK reads PNG/JPEG/WebP/GIF/SVG; HEIC, AVIF and TIFF go through vips, ImageMagick or ffmpeg first.
pub(super) fn readable_image(path: &Path, cancel: &preview_cancel::Cancel) -> Option<PathBuf> {
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg") {
        return Some(path.to_path_buf());
    }
    let cached = preview_cache_path("image", &preview_key_for(&path.to_string_lossy(), 0, ""));
    if cached.is_file() {
        return Some(cached);
    }
    let output = preview_temp("image").with_extension("png");
    let mut candidates: Vec<Vec<String>> = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.push(vec!["snapx-preview-render".into(), "image".into(), path.display().to_string(), output.display().to_string()]);
    }
    candidates.extend(vec![
        vec!["vips".into(), "thumbnail".into(), path.display().to_string(), output.display().to_string(),
             "1200".into(), "--height".into(), "800".into(), "--size".into(), "down".into()],
        vec!["magick".into(), path.display().to_string(), "-auto-orient".into(), "-thumbnail".into(),
             "1200x800".into(), output.display().to_string()],
        vec!["convert".into(), path.display().to_string(), "-auto-orient".into(), "-thumbnail".into(),
             "1200x800".into(), output.display().to_string()],
        vec!["heif-convert".into(), path.display().to_string(), output.display().to_string()],
        vec!["ffmpeg".into(), "-nostdin".into(), "-v".into(), "error".into(), "-y".into(), "-i".into(),
             path.display().to_string(), "-frames:v".into(), "1".into(), output.display().to_string()],
    ]);
    for argv in candidates {
        let ok = preview_cancel::run_cancelled(&argv, cancel, Duration::from_secs(30));
        if cancel.cancelled() { break; }
        if ok && output.is_file() {
            return Some(publish_preview(&output, &cached));
        }
    }
    let _ = std::fs::remove_file(output);
    None
}

/// A PDF page rendered with poppler, then shown in the media slot when the selection still wants it.
pub(super) fn start_pdf_preview(ui: &Rc<Ui>, media: &gtk::Box, hit: &FileHit, query: &str) {
    let page = hit.loc.unwrap_or(1.0).max(1.0) as i32;
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let path = hit.path.clone();
    let crop = hit.info.get("pdf_region").and_then(Value::as_str)
        .and_then(|value| serde_json::from_str::<[u32; 5]>(value).ok())
        .filter(|&[scale,x,y,w,h]| (1..=18000).contains(&scale) && x < scale && y < scale
            && (1..=1400).contains(&w) && (1..=1400).contains(&h));
    let literal=preview_highlight::literal_query(query,&hit.excerpt);
    let query = query.to_string();
    ui.state.borrow_mut().preview_pending = true;
    pending_media(media, &format!("Rendering page {page}…"));
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("pdf", move || {
        if cancel.cancelled() { return; }
        let variant = crop.map(|c| format!("pdf-region-{c:?}")).unwrap_or_else(|| "plain-pdf-v2".into());
        let key = preview_key_for(&path, page as u64, &variant);
        let cached = preview_cache_path("pdf", &key);
        let extension = Path::new(&path).extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase();
        if cached.is_file() {
            let _ = sender.send(PreviewMsg::Ready { generation, path: cached.clone() });
            if crop.is_none() && !query.trim().is_empty() && !matches!(extension.as_str(),"cbz"|"cbr"|"cb7"|"djv"|"djvu") {
                let job = preview_highlight::prepare_pdf(&cached, &path, page, &query, &literal);
                let _ = sender.send(PreviewMsg::HighlightPrepared { generation, job });
            }
            return;
        }
        if matches!(extension.as_str(), "cbz" | "cbr" | "cb7" | "djv" | "djvu") {
            let output = preview_temp("page").with_extension("png");
            let result = render_other_page(&path, page as usize, &extension, &output);
            let message = if result { PreviewMsg::Ready { generation, path: publish_preview(&output, &cached) } }
                else { let _ = std::fs::remove_file(output); PreviewMsg::Failed { generation } };
            let _ = sender.send(message);
            return;
        }
        let prefix = preview_temp("pdf");
        let page_arg = page.to_string();
        let mut argv = vec!["pdftoppm".to_string(), "-f".into(), page_arg.clone(), "-l".into(), page_arg,
            "-png".into(), "-singlefile".into()];
        if let Some([scale,x,y,w,h]) = crop {
            for (flag,value) in [("-scale-to",scale),("-x",x),("-y",y),("-W",w),("-H",h)] {
                argv.extend([flag.into(), value.to_string()]);
            }
        } else {
            argv.extend(["-scale-to".into(), "900".into()]);
        }
        argv.extend([path.clone(), prefix.to_string_lossy().into_owned()]);
        let output = prefix.with_extension("png");
        let native = crop.is_none() && cfg!(target_os = "macos") && preview_cancel::run_cancelled(&[
            "snapx-preview-render".into(), "pdf".into(), path.clone(), output.to_string_lossy().into_owned(), page.to_string(),
        ], &cancel, Duration::from_secs(15));
        let rendered = native || preview_cancel::run_cancelled(&argv, &cancel, Duration::from_secs(60));
        let ok = rendered && !cancel.cancelled() && output.is_file();
        if ok {
            let base = publish_preview(&output, &cached);
            let _ = sender.send(PreviewMsg::Ready { generation, path: base.clone() });
            if crop.is_none() && !query.trim().is_empty() {
                let job = preview_highlight::prepare_pdf(&base, &path, page, &query, &literal);
                let _ = sender.send(PreviewMsg::HighlightPrepared { generation, job });
            }
            return;
        }
        let message = if ok {
            PreviewMsg::Ready { generation, path: output }
        } else {
            let _ = std::fs::remove_file(output);
            PreviewMsg::Failed { generation }
        };
        let _ = sender.send(message);
    });
}

/// Decode bounded comic or DjVu output to a small, internally named PNG.
pub(super) fn render_other_page(path: &str, page: usize, extension: &str, output: &Path) -> bool {
    let bytes = if matches!(extension, "cbz" | "cbr" | "cb7") {
        snapx::comic::page_bytes(Path::new(path), page)
    } else {
        snapx::comic::bounded_command("ddjvu", &["-format=ppm", &format!("-page={page}"), "-size=900x900", path], 64 * 1024 * 1024)
    };
    let Ok(bytes) = bytes else { return false };
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() else { return false };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok().is_some_and(|image| image.thumbnail(900, 900).save(output).is_ok())
}

/// A video frame grabbed at the matched moment with ffmpeg.
pub(super) fn start_video_preview(ui: &Rc<Ui>, media: &gtk::Box, hit: &FileHit) {
    let seconds = hit.loc.unwrap_or(0.0).max(0.0);
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let path = hit.path.clone();
    ui.state.borrow_mut().preview_pending = true;
    pending_media(media, &format!("Grabbing frame at {}…", clock(seconds)));
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("video", move || {
        if cancel.cancelled() { return; }
        // ffmpeg seeks at centisecond precision, so use the same precision in the key.
        let key = preview_key_for(&path, (seconds * 100.0).round() as u64, "");
        let cached = preview_cache_path("video", &key);
        if cached.is_file() {
            let _ = sender.send(PreviewMsg::Ready { generation, path: cached });
            return;
        }
        let output = preview_temp("frame").with_extension("png");
        let argv = vec![
            "ffmpeg".to_string(), "-nostdin".into(), "-loglevel".into(), "error".into(),
            "-ss".into(), format!("{seconds:.2}"), "-i".into(), path.clone(),
            "-frames:v".into(), "1".into(), "-vf".into(), "scale=640:-1".into(),
            "-y".into(), output.to_string_lossy().into_owned(),
        ];
        let ok = preview_cancel::run_cancelled(&argv, &cancel, Duration::from_secs(30))
            && !cancel.cancelled() && output.is_file();
        let message = if ok {
            PreviewMsg::Ready { generation, path: publish_preview(&output, &cached) }
        } else {
            let _ = std::fs::remove_file(output);
            PreviewMsg::Failed { generation }
        };
        let _ = sender.send(message);
    });
}

/// The media slot while a page or frame renders.
pub(super) fn pending_media(media: &gtk::Box, caption: &str) {
    clear_box(media);
    let stack = gtk::Box::new(gtk::Orientation::Vertical, 10);
    stack.set_halign(gtk::Align::Center);
    stack.set_valign(gtk::Align::Center);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(26, 26);
    spinner.set_halign(gtk::Align::Center);
    spinner.start();
    let caption = label(caption, "preview-meta");
    caption.set_xalign(0.5);
    stack.append(&spinner);
    stack.append(&caption);
    media.append(&stack);
}

/// Load clipboard paths without touching the referenced files or blocking GTK.
pub(super) fn start_clipboard_files(ui: &Rc<Ui>, media: &gtk::Box, id: i64) {
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    ui.state.borrow_mut().preview_pending = true;
    pending_media(media, "Loading file list…");
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("clipboard-files", move || {
        if cancel.cancelled() { return; }
        let path = paths::support().join("clipboard.sqlite");
        let message = match snapx_app::quick::clipboard::ClipboardStore::read_files(&path, id) {
            Ok(files) => PreviewMsg::ClipboardFiles { generation, files },
            Err(_) => PreviewMsg::Failed { generation },
        };
        let _ = sender.send(message);
    });
}

pub(super) fn show_clipboard_files(ui: &Rc<Ui>, files: &[String]) {
    let Some(media) = ui.media_slot.borrow().clone() else { return };
    let paths = files.iter().filter_map(|uri| url::Url::parse(uri).ok()?.to_file_path().ok())
        .map(|path| path.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
    let text = label(&paths, "preview-text");
    text.set_wrap(true); text.set_selectable(true); text.set_xalign(0.0); text.set_yalign(0.0);
    text.set_margin_top(14); text.set_margin_bottom(14); text.set_margin_start(16); text.set_margin_end(16);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true); scroll.set_child(Some(&text)); scroll.add_css_class("preview-text-scroll");
    clear_box(&media); media.append(&scroll);
}

/// Decode clipboard images on a worker without writing a thumbnail to disk.
pub(super) fn start_clipboard_thumbnail(ui: &Rc<Ui>, media: &gtk::Box, id: i64) {
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    ui.state.borrow_mut().preview_pending = true;
    pending_media(media, "Loading clipboard image…");
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("clipboard-image", move || {
        if cancel.cancelled() { return; }
        let path = paths::support().join("clipboard.sqlite");
        let image = snapx_app::quick::clipboard::ClipboardStore::read_image(&path, id)
            .and_then(|(mime, data)| snapx_app::quick::clipboard_images::thumbnail(&data, &mime, 512));
        let message = match image {
            Ok((width, height, rgba)) => PreviewMsg::ClipboardImage { generation, width, height, rgba },
            Err(_) => PreviewMsg::Failed { generation },
        };
        let _ = sender.send(message);
    });
}

pub(super) fn show_clipboard_thumbnail(ui: &Rc<Ui>, width: u32, height: u32, rgba: Vec<u8>) {
    let Some(media) = ui.media_slot.borrow().clone() else { return };
    let bytes = glib::Bytes::from_owned(rgba);
    let texture = gtk::gdk::MemoryTexture::new(width as i32, height as i32, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, width as usize * 4);
    clear_box(&media);
    media.append(&image_zoom::view(gtk::Picture::for_paintable(&texture)));
}

fn poster_slot(ui: &Ui) -> Option<gtk::Box> {
    ui.media_preview.borrow().as_ref().map(|preview| preview.poster.clone())
        .or_else(|| ui.media_slot.borrow().clone())
}

/// Swap the media slot's contents for a rendered picture.
pub(super) fn show_picture(ui: &Rc<Ui>, path: &Path) {
    let Some(media) = poster_slot(ui) else { return };
    clear_box(&media);
    let (picture, boxes) = picture_widget(path);
    media.append(&picture);
    *ui.face_boxes.borrow_mut() = Some(boxes);
    start_face_boxes(ui);
}

/// Ask the face index for the stored boxes of the selected picture. Detection is not
/// repeated here: preview costs one indexed query, and images outside the face scope
/// simply have no rows.
fn start_face_boxes(ui: &Rc<Ui>) {
    let source = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::File(hit) if matches!(hit.kind.as_str(), "image" | "screenshot") => {
                Some(PathBuf::from(&hit.path))
            }
            _ => None,
        })
    };
    let Some(source) = source else { return };
    let snapshot = query_session::snapshot();
    let settings = snapx::faces::Settings::effective(snapshot.value());
    if !settings.enabled || !settings.show_boxes {
        return;
    }
    let index = snapshot.index();
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("faces", move || {
        if cancel.cancelled() { return; }
        // Converted previews are already upright; GTK's direct decoders are not.
        let orientation = if face_boxes::gtk_reads_raw(&source) {
            face_boxes::orientation(&source)
        } else {
            1
        };
        let faces = snapx::faces::file_faces(&index, &settings, &source)
            .unwrap_or_default()
            .into_iter()
            .map(|face| face_boxes::unorient(face, orientation))
            .collect();
        let _ = sender.send(PreviewMsg::FaceBoxes { generation, faces });
    });
}

/// A render that failed says so instead of leaving a spinner forever.
pub(super) fn show_preview_failure(ui: &Rc<Ui>) {
    let Some(media) = poster_slot(ui) else { return };
    clear_box(&media);
    let stack = gtk::Box::new(gtk::Orientation::Vertical, 8);
    stack.set_halign(gtk::Align::Center);
    stack.set_valign(gtk::Align::Center);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    let icon = gtk::Image::from_icon_name("image-missing-symbolic");
    icon.set_pixel_size(56);
    icon.add_css_class("media-icon");
    let caption = label("Preview unavailable", "preview-meta");
    caption.set_xalign(0.5);
    stack.append(&icon);
    stack.append(&caption);
    media.append(&stack);
}

/// Open at the place the hit matched, not just the file.
pub(super) fn open_label(hit: &FileHit) -> String {
    match (hit.kind.as_str(), hit.segment.as_str(), hit.loc) {
        ("folder", "browse", _) => "Browse Folder".to_string(),
        ("pdf", "name", _) => "Open".into(),
        ("pdf", _, _) => file_open::page_label(&file_open::default_viewer(&hit.path),hit.loc,&hit.path),
        (_, "lines", Some(line)) => format!("Open at L{}", line.max(1.0) as i64),
        (_, "cells", Some(cell)) => format!("Open at cell {}", cell.max(1.0) as i64),
        _ => "Open".to_string(),
    }
}

pub(super) struct PdfWord {
    pub(super) x0: f32,
    pub(super) y0: f32,
    pub(super) x1: f32,
    pub(super) y1: f32,
    pub(super) text: String,
}

pub(super) fn pdf_page_width(html: &str) -> Option<f32> {
    let page = Regex::new(r#"<page[^>]*width="([0-9.]+)""#).ok()?;
    page.captures(html)?.get(1)?.as_str().parse().ok()
}

pub(super) fn pdf_words(html: &str) -> Vec<PdfWord> {
    let Ok(word) = Regex::new(r#"(?s)<word xMin="([0-9.]+)" yMin="([0-9.]+)" xMax="([0-9.]+)" yMax="([0-9.]+)"[^>]*>(.*?)</word>"#) else {
        return Vec::new();
    };
    word.captures_iter(html)
        .filter_map(|capture| {
            Some(PdfWord {
                x0: capture.get(1)?.as_str().parse().ok()?,
                y0: capture.get(2)?.as_str().parse().ok()?,
                x1: capture.get(3)?.as_str().parse().ok()?,
                y1: capture.get(4)?.as_str().parse().ok()?,
                text: capture
                    .get(5)?
                    .as_str()
                    .replace("<[^>]+>", "")
                    .replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'"),
            })
        })
        .collect()
}

pub(super) fn preview_temp(tag: &str) -> PathBuf {
    let count = PREVIEW_FILES.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("snapx-quick-preview-{}-{}-{}", std::process::id(), count, tag))
}

#[cfg(target_os = "macos")]
extern "C" {
    fn snapx_macos_quicklook_open(path: *const std::ffi::c_char) -> i32;
    fn snapx_macos_quicklook_close();
}

fn close_native_preview() {
    #[cfg(target_os = "macos")]
    unsafe { snapx_macos_quicklook_close(); }
}

fn visual_document(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|extension| matches!(
        extension.to_ascii_lowercase().as_str(),
        "doc" | "docx" | "docm" | "odt" | "rtf" | "xls" | "xlsx" | "xlsm" | "ods"
        | "ppt" | "pptx" | "pptm" | "odp" | "pages" | "numbers" | "key"
    ))
}

fn start_document_thumbnail(ui: &Rc<Ui>, media: &gtk::Box, hit: &FileHit) {
    let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
    slot.set_widget_name("native-document-preview");
    slot.set_height_request(180);
    slot.set_vexpand(true);
    pending_media(&slot, launcher_text("Loading document preview…", "جارٍ تحميل معاينة المستند…"));
    media.append(&slot);
    let path = hit.path.clone();
    let generation = ui.preview_generation.get();
    let sender = ui.preview_sender.clone();
    let cancel = ui.preview_cancel.borrow().clone();
    preview_workers::submit("document", move || {
        if cancel.cancelled() { return; }
        let cached = preview_cache_path("document", &preview_key_for(&path, 0, "quicklook-v1"));
        let rendered = cached.is_file() || {
            let output = preview_temp("document").with_extension("png");
            let ok = preview_cancel::run_cancelled(&[
                "snapx-preview-render".into(), "document".into(), path, output.to_string_lossy().into_owned(),
            ], &cancel, Duration::from_secs(20));
            let success = ok && !cancel.cancelled() && output.is_file();
            if success { publish_preview(&output, &cached); }
            let _ = std::fs::remove_file(output);
            success && cached.is_file()
        };
        if !cancel.cancelled() {
            let _ = sender.send(PreviewMsg::DocumentThumbnail { generation, path: rendered.then_some(cached) });
        }
    });
}


#[cfg(test)]
mod generation_tests {
    use super::*;
    #[test]
    fn kill_preview_cache_tracks_the_selected_processes() {
        let make_row = |pids| row_data(&Row { kind: "kill".into(), title: "Example".into(),
            subtitle: "CPU: 1.0% · RAM: 2 MB".into(), icon: String::new(),
            action: Action::KillApp { pids, name: "Example".into() }, score: 0.0 });
        assert_ne!(preview_key(&make_row(vec![10])), preview_key(&make_row(vec![11])));
    }
    #[test]
    fn final_meaning_pass_refreshes_the_same_file_preview() {
        let row=file_row(&serde_json::json!({"path":"/books/a.pdf","kind":"pdf","segment":"page","loc":2})).unwrap();
        assert_ne!(preview_key_with_phase(&row,false),preview_key_with_phase(&row,true));
        assert_eq!(preview_key_with_phase(&row,true),preview_key_with_phase(&row,true));
    }
    #[test]
    fn every_preview_payload_rejects_obsolete_and_future_selections() {
        let messages = [
            PreviewMsg::Ready { generation: 7, path: "preview.png".into() },
            PreviewMsg::ClipboardImage { generation: 7, width: 1, height: 1, rgba: vec![0; 4] },
            PreviewMsg::ClipboardFiles { generation: 7, files: vec!["/file".into()] },
            PreviewMsg::BookText { generation: 7, text: Some("passage".into()) },
            PreviewMsg::Failed { generation: 7 },
            PreviewMsg::DocumentThumbnail { generation: 7, path: None },
            PreviewMsg::ImageDetails { generation: 7, text: "metadata".into(), location: None },
            PreviewMsg::Location { generation: 7, location: LocationResult {
                coordinates: valid_coordinates(30.0, 31.0).unwrap(),
                description: snapx::geo_location::LocationDescription {
                    country: None, city: None, city_distance_km: None,
                },
                name: None,
            }},
        ];
        for message in messages {
            assert!(message.is_current(7));
            assert!(!message.is_current(6));
            assert!(!message.is_current(8));
        }
    }

    #[test]
    fn metadata_requires_a_finite_wgs84_pair() {
        assert!(valid_coordinates(90.0, -180.0).is_some());
        assert!(valid_coordinates(f64::NAN, 30.0).is_none());
        assert!(valid_coordinates(0.0, f64::INFINITY).is_none());
        assert!(valid_coordinates(90.1, 0.0).is_none());
        assert!(valid_coordinates(0.0, -180.1).is_none());
    }
}
