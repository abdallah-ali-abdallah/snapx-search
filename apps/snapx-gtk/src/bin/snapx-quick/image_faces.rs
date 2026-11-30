use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::{self as gtk, glib, prelude::*};
use snapx::faces::{ImageFaceMatch, Settings};
use snapx::settings::SettingsSnapshot;

use super::{
    apply_filter, clear_preview, preview_workers, query_session, refresh as refresh_panel, Filter, Ui,
};

const PAGE: &str = "image-people";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Both,
    People,
    Similar,
    Files,
}

#[derive(Clone, PartialEq, Eq)]
struct RequestKey {
    picture: PathBuf,
    revision: u64,
}

struct PhotoFace {
    found: ImageFaceMatch,
    thumbnail: Option<Vec<u8>>,
}

type Outcome = Result<Vec<PhotoFace>, String>;

struct Request {
    key: RequestKey,
    outcome: Option<Outcome>,
}

pub(super) struct View {
    tabs: gtk::Box,
    both: gtk::ToggleButton,
    people: gtk::ToggleButton,
    similar: gtk::ToggleButton,
    files: gtk::ToggleButton,
    strip: gtk::Box,
    strip_summary: gtk::Label,
    strip_cards: gtk::Box,
    scroller: gtk::ScrolledWindow,
    summary: gtk::Label,
    cards: gtk::Box,
    first_candidate: glib::WeakRef<gtk::Button>,
    mode: Cell<Mode>,
    request: RefCell<Option<Request>>,
    displayed_filter: RefCell<Option<String>>,
    before_files: RefCell<Option<(String, String)>>,
}

impl View {
    pub(super) fn new() -> Self {
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        tabs.add_css_class("image-query-modes");
        tabs.set_visible(false);
        let both = gtk::ToggleButton::with_label("Both");
        both.set_tooltip_text(Some("Show people matches and similar images together"));
        let people = gtk::ToggleButton::with_label("People");
        people.set_tooltip_text(Some("Find people in the indexed folders using this photo"));
        let similar = gtk::ToggleButton::with_label("Similar images");
        similar.set_tooltip_text(Some("Search for images with similar content"));
        similar.set_group(Some(&both));
        people.set_group(Some(&both));
        let files = gtk::ToggleButton::with_label("Files");
        files.set_group(Some(&both));
        files.set_visible(false);
        for tab in [&both, &people, &similar, &files] {
            tabs.append(tab);
        }
        both.set_widget_name("image-query-both");
        people.set_widget_name("image-query-people");
        similar.set_widget_name("image-query-similar");
        files.set_widget_name("image-query-person-files");

        let strip = gtk::Box::new(gtk::Orientation::Vertical, 6);
        strip.add_css_class("image-people-strip");
        strip.set_visible(false);
        let strip_summary = label("", "image-people-summary");
        let strip_cards = gtk::Box::new(gtk::Orientation::Vertical, 6);
        strip.append(&strip_summary);
        strip.append(&strip_cards);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.add_css_class("image-people");
        let summary = label("", "image-people-summary");
        content.append(&summary);
        let cards = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.append(&cards);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_child(Some(&content));
        scroller.set_vexpand(true);
        scroller.set_widget_name("image-people-results");
        Self {
            tabs,
            both,
            people,
            similar,
            files,
            strip,
            strip_summary,
            strip_cards,
            scroller,
            summary,
            cards,
            first_candidate: glib::WeakRef::new(),
            mode: Cell::new(Mode::Similar),
            request: RefCell::new(None),
            displayed_filter: RefCell::new(None),
            before_files: RefCell::new(None),
        }
    }

    pub(super) fn add_tabs(&self, bar: &gtk::Box) {
        bar.append(&self.tabs);
    }

    /// The compact people section that sits above similar-image results in Both mode.
    pub(super) fn add_strip(&self, column: &gtk::Box) {
        column.append(&self.strip);
    }

    #[cfg(test)]
    pub(super) fn strip_visible(&self) -> bool {
        self.strip.get_visible()
    }

    pub(super) fn add_page(&self, stack: &gtk::Stack) {
        stack.add_named(&self.scroller, Some(PAGE));
    }

    pub(super) fn connect(&self, ui: &Rc<Ui>) {
        for (tab, mode) in [(&self.both, Mode::Both), (&self.people, Mode::People), (&self.similar, Mode::Similar)] {
            let panel = Rc::downgrade(ui);
            tab.connect_clicked(move |tab| {
                if let Some(ui) = panel.upgrade().filter(|_| tab.is_active()) {
                    let restore = ui.image_faces.before_files.borrow_mut().take();
                    set_mode(&ui, mode);
                    if let Some((old, generated)) = restore {
                        if ui.entry.text() == generated {
                            ui.entry.set_text(&old);
                        }
                    }
                    ui.entry.grab_focus();
                    refresh_panel(&ui);
                }
            });
        }
    }

    fn clear_results(&self) {
        self.first_candidate.set(None::<&gtk::Button>);
        while let Some(child) = self.cards.first_child() {
            self.cards.remove(&child);
        }
    }

    fn clear_strip_results(&self) {
        while let Some(child) = self.strip_cards.first_child() {
            self.strip_cards.remove(&child);
        }
    }

    pub(super) fn clear(&self) {
        self.request.borrow_mut().take();
        self.displayed_filter.borrow_mut().take();
        self.before_files.borrow_mut().take();
        self.clear_results();
        self.clear_strip_results();
        self.summary.set_text("");
        self.strip_summary.set_text("");
        self.strip.set_visible(false);
        self.tabs.set_visible(false);
    }
}

fn label(text: &str, style: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class(style);
    label
}

pub(super) fn attached(ui: &Rc<Ui>, width: i32, height: i32) {
    let view = &ui.image_faces;
    let restore = view.before_files.borrow_mut().take();
    view.clear();
    let enabled = Settings::from_value(query_session::snapshot().value()).enabled;
    set_mode(ui, if enabled { Mode::Both } else { Mode::Similar });
    view.tabs.set_visible(enabled);
    if let Some((old, generated)) = restore {
        if ui.entry.text() == generated {
            ui.entry.set_text(&old);
        }
    }
    ui.image_query_label
        .set_text(&format!("Pasted photo · {width} × {height}"));
    ui.image_query_label.set_tooltip_text(Some(
        "This photo is the source for the selected search mode",
    ));
}

fn set_mode(ui: &Rc<Ui>, mode: Mode) {
    let view = &ui.image_faces;
    if view.mode.replace(mode) != mode {
        let mut state = ui.state.borrow_mut();
        state.invalidate_delays();
        state.pending = None;
        state.pending_meaning = None;
        state.rows.clear();
        state.selected = 0;
        drop(state);
        // Both shows the ordinary results page, so only the People page drops its preview.
        if mode == Mode::People {
            clear_preview(ui);
        }
        // The new surface redraws its cards and its own typed filter.
        view.displayed_filter.borrow_mut().take();
    }
    view.files.set_visible(mode == Mode::Files);
    match mode {
        Mode::Both => view.both.set_active(true),
        Mode::People => view.people.set_active(true),
        Mode::Similar => view.similar.set_active(true),
        Mode::Files => view.files.set_active(true),
    }
    ui.entry.set_placeholder_text(Some(if mode == Mode::People {
        "Filter people in this photo…"
    } else {
        super::localization::tr("search")
    }));
    update_strip(ui);
}

/// The compact people lane is only meaningful while a photo is attached in Both mode.
fn update_strip(ui: &Ui) {
    let visible = ui.image_faces.mode.get() == Mode::Both && ui.state.borrow().query_image.is_some();
    ui.image_faces.strip.set_visible(visible);
}

pub(super) fn visual_path(ui: &Ui) -> Option<PathBuf> {
    matches!(ui.image_faces.mode.get(), Mode::Both | Mode::Similar)
        .then(|| {
            ui.state
                .borrow()
                .query_image
                .as_ref()
                .map(|image| image.path.clone())
        })
        .flatten()
}

pub(super) fn active(ui: &Ui) -> bool {
    ui.image_faces.mode.get() == Mode::People && ui.state.borrow().query_image.is_some()
}

pub(super) fn focus_first(ui: &Ui) {
    if let Some(button) = ui.image_faces.first_candidate.upgrade() {
        button.grab_focus();
    }
}

/// Owns the active photo-people mode before the general search passes are scheduled.
pub(super) fn refresh(ui: &Rc<Ui>) -> bool {
    let Some(picture) = ui
        .state
        .borrow()
        .query_image
        .as_ref()
        .map(|image| image.path.clone())
    else {
        return false;
    };
    let snapshot = query_session::snapshot();
    let enabled = Settings::from_value(snapshot.value()).enabled;
    ui.image_faces.tabs.set_visible(enabled);
    if !enabled {
        if ui.image_faces.mode.get() != Mode::Similar {
            let restore = ui.image_faces.before_files.borrow_mut().take();
            ui.image_faces.clear();
            set_mode(ui, Mode::Similar);
            if let Some((old, generated)) = restore {
                if ui.entry.text() == generated {
                    ui.entry.set_text(&old);
                }
            }
        }
        update_strip(ui);
        return false;
    }
    let mode = ui.image_faces.mode.get();
    if !matches!(mode, Mode::People | Mode::Both) {
        update_strip(ui);
        return false;
    }
    query_session::capture(ui);
    if mode == Mode::People {
        ui.entry
            .set_placeholder_text(Some("Filter people in this photo…"));
        ui.completion.set_visible(false);
        ui.result_shortcuts.clear();
    }
    let key = RequestKey {
        picture,
        revision: snapshot.revision(),
    };
    let is_current = ui
        .image_faces
        .request
        .borrow()
        .as_ref()
        .is_some_and(|request| request.key == key);
    if !is_current {
        start(ui, key, &snapshot);
    }
    redraw(ui);
    if mode == Mode::Both {
        // The ordinary image search renders beside the people strip.
        update_strip(ui);
        return false;
    }
    show(ui);
    true
}

fn start(ui: &Rc<Ui>, key: RequestKey, snapshot: &SettingsSnapshot) {
    ui.image_faces.request.replace(Some(Request {
        key: key.clone(),
        outcome: None,
    }));
    ui.image_faces.displayed_filter.borrow_mut().take();
    let image = key.picture.clone();
    // The panel's one serve child answers this too: no per-photo engine process.
    let reply = ui.workers.face_matches(snapshot, Some(ui.reply_wake.clone()), image.clone());
    let weak = Rc::downgrade(ui);
    glib::MainContext::default().spawn_local(async move {
        let Ok(matches) = reply.await else { return };
        let outcome = match matches {
            Ok(matches) => {
                let (send, receive) = futures_channel::oneshot::channel();
                let picture = image.clone();
                preview_workers::submit("faces", move || {
                    let _ = send.send(decorate(matches, &picture).map_err(|error| error.to_string()));
                });
                match receive.await {
                    Ok(outcome) => outcome,
                    Err(_) => return,
                }
            }
            Err(error) => Err(error),
        };
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut slot = ui.image_faces.request.borrow_mut();
            let Some(request) = slot.as_mut().filter(|request| request.key == key) else {
                return;
            };
            if query_session::snapshot().revision() != key.revision {
                return;
            }
            request.outcome = Some(outcome);
        }
        ui.image_faces.displayed_filter.borrow_mut().take();
        if active(&ui) {
            redraw(&ui);
            show(&ui);
        } else if ui.image_faces.mode.get() == Mode::Both {
            redraw(&ui);
            update_strip(&ui);
        }
    });
}

/// Crop the stored face boxes out of the source picture, off the GTK thread.
fn decorate(matches: Vec<ImageFaceMatch>, picture: &Path) -> anyhow::Result<Vec<PhotoFace>> {
    if matches.is_empty() {
        return Ok(Vec::new());
    }
    let original = read_thumbnail_source(picture);
    Ok(matches
        .into_iter()
        .map(|found| {
            let thumbnail = original
                .as_ref()
                .and_then(|image| thumbnail(image, found.bounds));
            PhotoFace { found, thumbnail }
        })
        .collect())
}

fn read_thumbnail_source(path: &Path) -> Option<::image::DynamicImage> {
    let converted = if snapx::image::is_heif(path) {
        Some(snapx::image::prepare_heif(path, 1600, snapx::image::HEIF_REFERENCE_LIMITS,
            &std::sync::atomic::AtomicBool::new(false)).ok()?)
    } else { None };
    let source = converted.as_ref().map_or(path, |image| image.path.as_path());
    let mut reader = ::image::ImageReader::open(source)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = ::image::Limits::default();
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn thumbnail(image: &::image::DynamicImage, [x, y, w, h]: [f32; 4]) -> Option<Vec<u8>> {
    let (width, height) = (image.width(), image.height());
    if width == 0
        || height == 0
        || ![x, y, w, h].iter().all(|value| value.is_finite())
        || w <= 0.
        || h <= 0.
    {
        return None;
    }
    let left = (x * width as f32).clamp(0., (width - 1) as f32) as u32;
    let top = (y * height as f32).clamp(0., (height - 1) as f32) as u32;
    let right = ((x + w) * width as f32).clamp((left + 1) as f32, width as f32) as u32;
    let bottom = ((y + h) * height as f32).clamp((top + 1) as f32, height as f32) as u32;
    let crop = image
        .crop_imm(left, top, right - left, bottom - top)
        .thumbnail(80, 80);
    let mut bytes = Cursor::new(Vec::new());
    crop.write_to(&mut bytes, ::image::ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

pub(super) fn show(ui: &Ui) -> bool {
    if !active(ui) {
        return false;
    }
    ui.body.set_visible_child_name(PAGE);
    ui.count.set_text(&ui.image_faces.summary.text());
    ui.count.set_tooltip_text(None);
    ui.status.set_text("People in this photo");
    ui.status.set_tooltip_text(None);
    let pending = ui
        .image_faces
        .request
        .borrow()
        .as_ref()
        .is_some_and(|request| request.outcome.is_none());
    if pending {
        ui.spinner.set_visible(true);
        ui.spinner.start();
    } else {
        ui.spinner.stop();
        ui.spinner.set_visible(false);
    }
    true
}

fn redraw(ui: &Rc<Ui>) {
    let view = &ui.image_faces;
    let both = view.mode.get() == Mode::Both;
    if !both && view.mode.get() != Mode::People {
        return;
    }
    let filter = ui.entry.text().trim().to_lowercase();
    if view.displayed_filter.borrow().as_deref() == Some(filter.as_str()) {
        return;
    }
    view.displayed_filter.replace(Some(filter.clone()));
    if both {
        view.clear_strip_results();
    } else {
        view.clear_results();
    }
    let (summary, cards) = if both {
        (&view.strip_summary, &view.strip_cards)
    } else {
        (&view.summary, &view.cards)
    };
    let request = view.request.borrow();
    match request
        .as_ref()
        .and_then(|request| request.outcome.as_ref())
    {
        None => summary.set_text("Looking for people in this photo…"),
        Some(Err(error)) => summary
            .set_text(&format!("Could not match people · {error}")),
        Some(Ok(faces)) if faces.is_empty() => {
            summary.set_text("No faces detected in this photo")
        }
        Some(Ok(faces)) => {
            let matched = faces
                .iter()
                .filter(|face| !face.found.candidates.is_empty())
                .count();
            let found = faces.len();
            summary.set_text(&format!(
                "{found} {} detected · {matched} with possible matches",
                if found == 1 { "face" } else { "faces" }
            ));
            let shown = if both { found.min(3) } else { found };
            for (number, face) in faces.iter().take(shown).enumerate() {
                append_face(ui, cards, number + 1, face, &filter, !both);
            }
            if both && found > shown {
                cards.append(&label(
                    &format!("+{} more · open People for all", found - shown),
                    "image-face-detail",
                ));
            }
        }
    }
}

fn append_face(ui: &Rc<Ui>, cards: &gtk::Box, number: usize, face: &PhotoFace, filter: &str, remember_first: bool) {
    let view = &ui.image_faces;
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    card.add_css_class("image-face-card");
    card.set_widget_name("image-face-group");
    let picture = gtk::Picture::new();
    picture.set_size_request(54, 54);
    picture.set_valign(gtk::Align::Start);
    picture.add_css_class("image-face-crop");
    if let Some(bytes) = &face.thumbnail {
        if let Ok(texture) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from(bytes)) {
            picture.set_paintable(Some(&texture));
        }
    }
    card.append(&picture);
    let candidates = gtk::Box::new(gtk::Orientation::Vertical, 5);
    candidates.set_hexpand(true);
    candidates.append(&label(&format!("Face {number}"), "image-face-title"));
    if face.found.candidates.is_empty() {
        candidates.append(&label("No indexed person matches", "image-face-detail"));
    } else {
        let mut matching = 0;
        for person in &face.found.candidates {
            let name = person
                .name
                .clone()
                .unwrap_or_else(|| format!("Unnamed #{}", person.id));
            if !name.to_lowercase().contains(filter) && format!("#{}", person.id) != filter {
                continue;
            }
            matching += 1;
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
            text.set_hexpand(true);
            text.append(&label(&name, "image-face-name"));
            text.append(&label(
                &format!(
                    "{} {} · {:.2} similarity",
                    person.files,
                    if person.files == 1 { "file" } else { "files" },
                    person.similarity
                ),
                "image-face-detail",
            ));
            row.append(&text);
            let button = gtk::Button::with_label("Find files");
            button.set_widget_name("image-face-find-files");
            button.set_valign(gtk::Align::Center);
            button.add_css_class("chip");
            button.set_tooltip_text(Some(&format!("Find indexed files for {name}")));
            let weak = Rc::downgrade(ui);
            let id = person.id;
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    open_files(&ui, id);
                }
            });
            if remember_first && view.first_candidate.upgrade().is_none() {
                view.first_candidate.set(Some(&button));
            }
            row.append(&button);
            candidates.append(&row);
        }
        if matching == 0 {
            candidates.append(&label(
                "No candidate matches the typed name",
                "image-face-detail",
            ));
        }
    }
    card.append(&candidates);
    cards.append(&card);
}

fn open_files(ui: &Rc<Ui>, id: i64) {
    apply_filter(ui, Filter::All);
    let query = format!("person: #{id}");
    ui.image_faces
        .before_files
        .replace(Some((ui.entry.text().to_string(), query.clone())));
    set_mode(ui, Mode::Files);
    let unchanged = ui.entry.text() == query;
    ui.entry.set_text(&query);
    ui.entry.grab_focus();
    if unchanged {
        refresh_panel(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapx::faces::ImagePersonMatch;
    use std::time::Duration;

    #[test]
    fn face_thumbnail_crops_normalized_coordinates() {
        let original = ::image::DynamicImage::new_rgb8(250, 120);
        let crop = ::image::load_from_memory(&thumbnail(&original, [0.2, 0.3, 0.24, 0.4]).unwrap())
            .unwrap();
        assert_eq!((crop.width(), crop.height()), (80, 64));
        assert!(thumbnail(&original, [f32::NAN, 0., 1., 1.]).is_none());
        assert!(thumbnail(&original, [0., 0., -1., 1.]).is_none());
    }

    #[test]
    fn heif_face_thumbnail_uses_the_oriented_image() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rotated.heic");
        let Some(original) = read_thumbnail_source(&path) else {
            assert!(std::env::var_os("SNAPX_REQUIRE_HEIF").is_none(), "HEIF decoder required");
            return;
        };
        let crop = ::image::load_from_memory(&thumbnail(&original, [0.15, 0.70, 0.17, 0.12]).unwrap())
            .unwrap().to_rgb8();
        let center = crop.get_pixel(crop.width() / 2, crop.height() / 2).0;
        assert!(center[0] > 190 && center[1] > 170 && center[2] < 180, "{center:?}");
    }

    #[test]
    #[ignore = "requires an isolated GTK display and session bus"]
    fn choosing_heif_attaches_the_original_and_supports_both_modes() {
        super::super::feature_ui_tests::with_ui(|ui, directory| {
            std::fs::write(directory.join("settings.json"), r#"{"faces":{"enabled":true}}"#).unwrap();
            let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rotated.heic");
            super::super::load_query_image(ui, picture.clone());
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while ui.state.borrow().query_image.is_none() {
                assert!(std::time::Instant::now() < deadline, "photo did not attach: {}", ui.count.text());
                while glib::MainContext::default().iteration(false) {}
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(ui.image_query_label.text(), "Selected photo · 768 × 1024");
            assert!(ui.image_query_picture.paintable().is_some());
            // A configured face index opens the Both tab; People is a deliberate choice.
            assert!(matches!(ui.image_faces.mode.get(), Mode::Both));
            ui.image_faces.people.emit_clicked();
            assert!(active(ui));
            ui.image_faces.similar.emit_clicked();
            assert_eq!(visual_path(ui), Some(picture));
            assert!(super::super::clear_query_image(ui));
        });
    }

    #[test]
    #[ignore = "requires an isolated GTK display and session bus"]
    fn grouped_photo_matches_link_to_files_and_preserve_visual_search() {
        super::super::feature_ui_tests::with_ui(|ui, directory| {
            std::fs::write(
                directory.join("settings.json"),
                r#"{"faces":{"enabled":true}}"#,
            )
            .unwrap();
            let picture = directory.join("copied.png");
            ui.state.borrow_mut().query_image = Some(super::super::QueryImage {
                path: picture.clone(),
            });
            attached(ui, 250, 120);
            assert!(matches!(ui.image_faces.mode.get(), Mode::Both));
            set_mode(ui, Mode::People);
            ui.image_faces.request.replace(Some(Request {
                key: RequestKey {
                    picture: picture.clone(),
                    revision: query_session::snapshot().revision(),
                },
                outcome: Some(Ok(vec![
                    PhotoFace {
                        found: ImageFaceMatch {
                            bounds: [0., 0., 0.5, 0.5],
                            confidence: 0.95,
                            candidates: vec![ImagePersonMatch {
                                id: 28,
                                name: Some("Fixture Person".into()),
                                files: 3,
                                similarity: 0.93,
                            }],
                        },
                        thumbnail: None,
                    },
                    PhotoFace {
                        found: ImageFaceMatch {
                            bounds: [0.5, 0.5, 0.5, 0.5],
                            confidence: 0.85,
                            candidates: Vec::new(),
                        },
                        thumbnail: None,
                    },
                ])),
            }));
            assert!(refresh(ui));
            assert_eq!(ui.body.visible_child_name().as_deref(), Some(PAGE));
            assert_eq!(
                ui.image_faces.summary.text(),
                "2 faces detected · 1 with possible matches"
            );
            let first = ui.image_faces.cards.first_child().unwrap();
            assert_eq!(first.widget_name(), "image-face-group");
            assert_eq!(
                first.next_sibling().unwrap().widget_name(),
                "image-face-group"
            );
            let button = ui.image_faces.first_candidate.upgrade().unwrap();
            button.emit_clicked();
            assert_eq!(ui.entry.text(), "person: #28");
            assert!(!active(ui));
            assert!(visual_path(ui).is_none());
            assert!(ui.image_faces.files.get_visible());
            assert!(ui.image_faces.files.is_active());
            ui.image_faces.people.emit_clicked();
            assert!(active(ui));
            assert!(ui.entry.text().is_empty());
            ui.image_faces.similar.emit_clicked();
            assert_eq!(visual_path(ui), Some(picture));
        });
    }
}
