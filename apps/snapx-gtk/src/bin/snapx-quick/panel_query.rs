//! Clipboard and query-image wiring: what a copied item becomes before it is searched.
use super::*;

pub(super) fn sync_stock_view(ui: &Rc<Ui>) {
    match ui.launcher.stock_query(&ui.entry.text()) {
        Some(Ok(query)) => {
            let mut symbol = ui.stock_symbol.borrow_mut();
            if *symbol != query.instrument.id {
                *symbol = query.instrument.id.clone();
                ui.stock_view.set(query.view);
            }
        }
        _ => {
            ui.stock_symbol.borrow_mut().clear();
            ui.stock_view.set(snapx_app::quick::stocks::View::Day);
        }
    }
}

/// Text mime types win over pictures: copying a file or a selection should paste its words, as it always did.
const TEXT_FORMATS: [&str; 6] =
    ["text/plain", "text/plain;charset=utf-8", "text/plain;charset=UTF-8", "UTF8_STRING", "text/uri-list", "COMPOUND_TEXT"];
const IMAGE_FORMATS: [&str; 5] = ["image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp"];

/// Whether the clipboard's offered types should be read as a picture (it offers one and no text).
pub(super) fn picture_preferred(types: &[String]) -> bool {
    if snapx_app::quick::clipboard_images::history_excluded(&types.join("\n")) {
        return false;
    }
    let has = |wanted: &str| types.iter().any(|mime| mime == wanted);
    !TEXT_FORMATS.iter().any(|mime| has(mime)) && IMAGE_FORMATS.iter().any(|mime| has(mime))
}

/// How much clipboard text becomes a query: a longer copy is a passage, not a search term.
pub(super) const CLIPBOARD_QUERY_CHARS: usize = 2000;

/// The clipboard as one search line; `None` when it holds only whitespace.
pub(super) fn clipboard_query(text: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() { return None; }
    Some(flat.chars().take(CLIPBOARD_QUERY_CHARS).collect())
}

/// How many times a GTK clipboard read is retried before reporting the clipboard as empty.
const CLIPBOARD_READ_RETRIES: u32 = 2;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(150);

/// One explicit clipboard read. On Wayland, data-control answers before the panel gains focus;
/// on X11, GTK's selection read has no such race.
pub(super) fn schedule_clipboard_query(ui: &Rc<Ui>) {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::clipboard_watch::wayland_snapshot()); });
        let weak = Rc::downgrade(ui);
        let started = std::time::Instant::now();
        glib::timeout_add_local(Duration::from_millis(25), move || {
            let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
            if started.elapsed() > Duration::from_secs(4) { apply_clipboard_query(&ui); return glib::ControlFlow::Break; }
            match receiver.try_recv() {
                Ok(snapshot) => { apply_clipboard_snapshot(&ui, snapshot); glib::ControlFlow::Break }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => { apply_clipboard_query(&ui); glib::ControlFlow::Break }
            }
        });
        return;
    }
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local_once(Duration::from_millis(120), move || {
        if let Some(ui) = weak.upgrade() { apply_clipboard_query(&ui); }
    });
}

/// The clipboard tabs have no pictures to search; every other tab accepts the clipboard as it is.
pub(super) fn prepare_clipboard_search(ui: &Rc<Ui>) {
    let filter = ui.state.borrow().filter;
    if matches!(filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History | Filter::Code) {
        apply_filter(ui, Filter::All);
    }
}

/// Apply a data-control snapshot; `None` means the protocol is unavailable and GTK must read.
#[cfg(target_os = "linux")]
pub(super) fn apply_clipboard_snapshot(ui: &Rc<Ui>, snapshot: Option<snapx_app::quick::clipboard_watch::Snapshot>) {
    let Some(snapshot) = snapshot else { apply_clipboard_query(ui); return };
    prepare_clipboard_search(ui);
    if snapx_app::quick::clipboard_images::history_excluded(&snapshot.types.join("\n")) {
        ui.count.set_text("The clipboard marks its content as private");
        return;
    }
    let text_query = snapshot.text.as_deref().and_then(clipboard_query);
    let had_text = snapshot.text.is_some();
    if let Some(query) = text_query {
        clear_query_image(ui);
        let unchanged = ui.entry.text().as_str() == query;
        ui.entry.set_text(&query);
        ui.entry.set_position(-1);
        if unchanged { refresh(ui); }
        return;
    }
    if let Some(bytes) = snapshot.image {
        match gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
            Ok(texture) => { ui.entry.set_text(""); attach_query_image(ui, &texture); }
            Err(_) => apply_clipboard_query(ui),
        }
        return;
    }
    if had_text { apply_clipboard_query(ui); return; }
    ui.count.set_text("The clipboard has no text or picture to search");
}

/// Search with the clipboard, opened by Super+M or `snapx-quick --clipboard`.
/// Text wins over a picture, exactly as an explicit paste decides.
pub(super) fn apply_clipboard_query(ui: &Rc<Ui>) { apply_clipboard_query_attempt(ui, 0) }

pub(super) fn apply_clipboard_query_attempt(ui: &Rc<Ui>, attempt: u32) {
    prepare_clipboard_search(ui);
    let Some(display) = gtk::gdk::Display::default() else { return };
    let clipboard = display.clipboard();
    let types: Vec<String> = clipboard.formats().mime_types().into_iter().map(String::from).collect();
    if snapx_app::quick::clipboard_images::history_excluded(&types.join("\n")) {
        ui.count.set_text("The clipboard marks its content as private");
        return;
    }
    let has = |wanted: &[&str]| wanted.iter().any(|mime| types.iter().any(|offered| offered == mime));
    let has_text = has(&TEXT_FORMATS);
    let has_picture = has(&IMAGE_FORMATS);
    if !has_text {
        if has_picture { receive_clipboard_picture(ui, true); }
        else { ui.count.set_text("The clipboard has no text or picture to search"); }
        return;
    }
    let weak = Rc::downgrade(ui);
    clipboard.read_text_async(None::<&gtk::gio::Cancellable>, move |result| {
        let Some(ui) = weak.upgrade() else { return };
        let text = result.ok().flatten().unwrap_or_default();
        if let Some(query) = clipboard_query(&text) {
            // The text replaces any picture left in the query: one clipboard, one query.
            clear_query_image(&ui);
            let unchanged = ui.entry.text().as_str() == query;
            ui.entry.set_text(&query);
            ui.entry.set_position(-1);
            // Setting the same text emits no change signal, but clearing the picture still needs a search.
            if unchanged { refresh(&ui); }
            return;
        }
        // A focus race on Wayland hides the selection for the first frames after present().
        if attempt < CLIPBOARD_READ_RETRIES {
            let weak = Rc::downgrade(&ui);
            glib::timeout_add_local_once(CLIPBOARD_RETRY_DELAY, move || {
                if let Some(ui) = weak.upgrade() { apply_clipboard_query_attempt(&ui, attempt + 1); }
            });
            return;
        }
        if has_picture { receive_clipboard_picture(&ui, true); }
        else { ui.count.set_text("The clipboard has no text or picture to search"); }
    });
}

/// Read the clipboard's picture into the query. `replace_text` drops an older typed query first.
pub(super) fn receive_clipboard_picture(ui: &Rc<Ui>, replace_text: bool) { receive_clipboard_picture_attempt(ui, replace_text, 0) }

pub(super) fn receive_clipboard_picture_attempt(ui: &Rc<Ui>, replace_text: bool, attempt: u32) {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let clipboard = display.clipboard();
    let weak = Rc::downgrade(ui);
    clipboard.read_texture_async(None::<&gtk::gio::Cancellable>, move |result| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(Some(texture)) = result else {
            if attempt < CLIPBOARD_READ_RETRIES {
                let weak = Rc::downgrade(&ui);
                glib::timeout_add_local_once(CLIPBOARD_RETRY_DELAY, move || {
                    if let Some(ui) = weak.upgrade() { receive_clipboard_picture_attempt(&ui, replace_text, attempt + 1); }
                });
            } else {
                ui.count.set_text("The clipboard picture could not be read");
            }
            return;
        };
        if replace_text { ui.entry.set_text(""); }
        attach_query_image(&ui, &texture);
    });
}

/// Read a picture from the clipboard into the query. False means the key was not ours: paste text as usual.
pub(super) fn paste_image_clipboard(ui: &Rc<Ui>) -> bool {
    let filter = ui.state.borrow().filter;
    if matches!(filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History) {
        return false;
    }
    let Some(display) = gtk::gdk::Display::default() else { return false };
    let clipboard = display.clipboard();
    let types: Vec<String> = clipboard.formats().mime_types().into_iter().map(String::from).collect();
    if !picture_preferred(&types) {
        return false;
    }
    if filter == Filter::Code {
        ui.count.set_text("Pictures search files, not code");
        return true;
    }
    receive_clipboard_picture(ui, true);
    true
}

/// Keep the pasted texture as a PNG the search child can read, and search with it now.
pub(super) fn attach_query_image(ui: &Rc<Ui>, texture: &gtk::gdk::Texture) {
    if matches!(ui.state.borrow().filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History | Filter::Code) {
        return;
    }
    ui.image_query_request.set(ui.image_query_request.get().wrapping_add(1));
    let (width, height) = (texture.width(), texture.height());
    // The model resizes anyway; a picture past this size is a document scan, not a paste.
    if width <= 0 || height <= 0 || width > 16_384 || height > 16_384
        || i64::from(width) * i64::from(height) > 40_000_000 {
        ui.count.set_text("That picture is too large to search with");
        return;
    }
    let bytes = texture.save_to_png_bytes();
    if bytes.len() > snapx::query_image::MAX_BYTES as usize {
        ui.count.set_text("That picture is too large to search with");
        return;
    }
    static NEXT_PICTURE: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "snapx-query-{}-{}.png",
        std::process::id(),
        NEXT_PICTURE.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = store_query_png(&path, bytes.as_ref()) {
        ui.count.set_text(&format!("Couldn't keep the pasted picture: {error}"));
        return;
    }
    {
        let mut state = ui.state.borrow_mut();
        state.query_image = Some(QueryImage { path: path.clone() });
        state.image_error = None;
        state.search_off = false;
        state.pending = None;
        state.pending_meaning = None;
    }
    ui.image_query_picture.set_filename(Some(&path));
    image_faces::attached(ui, width, height);
    ui.image_query_bar.set_visible(true);
    ui.entry.grab_focus();
    refresh(ui);
}

/// Choose an original photo; conversion and thumbnail decoding run off the GTK thread.
pub(super) fn choose_query_image(ui: &Rc<Ui>) {
    if matches!(ui.state.borrow().filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History | Filter::Code) {
        ui.count.set_text("Choose a file-search category to search with a photo");
        return;
    }
    let chooser = gtk::FileChooserNative::new(
        Some("Choose a photo to search"), Some(&ui.window), gtk::FileChooserAction::Open,
        Some("Search"), Some("Cancel"),
    );
    let weak = Rc::downgrade(ui);
    chooser.connect_response(move |chooser, response| {
        let path = (response == gtk::ResponseType::Accept).then(|| chooser.file().and_then(|file| file.path())).flatten();
        chooser.destroy();
        let (Some(ui), Some(path)) = (weak.upgrade(), path) else { return };
        load_query_image(&ui, path);
    });
    chooser.show();
}

pub(super) fn load_query_image(ui: &Rc<Ui>, path: PathBuf) {
    let request = ui.image_query_request.get().wrapping_add(1);
    ui.image_query_request.set(request);
    ui.count.set_text("Loading photo…");
    let (send, receive) = futures_channel::oneshot::channel();
    let source = path.clone();
    std::thread::spawn(move || { let _ = send.send(snapx::query_image::thumbnail(&source)); });
    let weak = Rc::downgrade(ui);
    glib::MainContext::default().spawn_local(async move {
        let Ok(result) = receive.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        if ui.image_query_request.get() != request { return; }
        if matches!(ui.state.borrow().filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History | Filter::Code) { return; }
        let (bytes, width, height) = match result {
            Ok(value) => value,
            Err(error) => { ui.count.set_text(&error); return; }
        };
        let texture = match gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
            Ok(texture) => texture,
            Err(error) => { ui.count.set_text(&format!("Couldn't show the photo: {error}")); return; }
        };
        {
            let mut state = ui.state.borrow_mut();
            state.query_image = Some(QueryImage { path });
            state.image_error = None;
            state.search_off = false;
            state.pending = None;
            state.pending_meaning = None;
        }
        ui.image_query_picture.set_paintable(Some(&texture));
        image_faces::attached(&ui, width as i32, height as i32);
        ui.image_query_label.set_text(&format!("Selected photo · {width} × {height}"));
        ui.image_query_bar.set_visible(true);
        ui.entry.grab_focus();
        refresh(&ui);
    });
}

/// Drop the picture from the query. Returns whether there was one.
pub(super) fn clear_query_image(ui: &Rc<Ui>) -> bool {
    ui.image_query_request.set(ui.image_query_request.get().wrapping_add(1));
    let had = ui.state.borrow_mut().query_image.take().is_some();
    if had {
        ui.state.borrow_mut().image_error = None;
        ui.image_query_bar.set_visible(false);
        ui.image_query_picture.set_filename(None::<&str>);
        ui.image_query_label.set_text("");
        ui.image_faces.clear();
        ui.entry.set_placeholder_text(Some(localization::tr("search")));
    }
    had
}

/// Only delete a partial file that this operation actually created.
pub(super) fn store_query_png(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    if let Err(error) = std::io::Write::write_all(&mut file, bytes) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
#[test]
pub(super) fn pasted_picture_never_overwrites_or_deletes_a_preexisting_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("picture.png");
    std::fs::write(&path, b"existing").unwrap();
    assert_eq!(store_query_png(&path, b"new").unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(path).unwrap(), b"existing");
}
