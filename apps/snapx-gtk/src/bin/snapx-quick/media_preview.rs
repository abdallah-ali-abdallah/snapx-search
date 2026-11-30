//! Playback and external app selection for one search preview.
use super::*;
use gtk::gio;
use std::time::Instant;

fn media_button(title: &str, primary: bool) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    button.add_css_class("preview-action");
    button.set_cursor_from_name(Some("pointer"));
    if primary {
        button.add_css_class("primary");
    }
    button
}

pub(super) fn is_media(hit: &FileHit) -> bool {
    matches!(hit.kind.as_str(), "audio" | "video") || (hit.kind == "image"
        && Path::new(&hit.path).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("gif")))
}

enum Backend {
    Audio(audio_preview::AudioPreview),
    Video {
        stream: gtk::MediaFile,
        started: Instant,
        ready: bool,
        signals: Vec<glib::SignalHandlerId>,
    },
}

pub(super) struct MediaPreview {
    hit: FileHit,
    stack: gtk::Stack,
    pub poster: gtk::Box,
    player: gtk::Box,
    timeline: media_timeline::TimelineWidget,
    status: gtk::Label,
    retry: gtk::Button,
    pub menu: gtk::MenuButton,
    backend: RefCell<Option<Backend>>,
    attempt: Cell<u64>,
    start_at: Cell<f64>,
    error: RefCell<Option<String>>,
    missing: RefCell<Vec<media_plugins::MissingPlugin>>,
    volume: Cell<f64>,
    volume_change: Cell<u64>,
    audio_pause: RefCell<Option<gtk::Button>>,
}

impl MediaPreview {
    pub fn new(ui: &Rc<Ui>, pane: &gtk::Box, media: &gtk::Box, hit: &FileHit) -> Rc<Self> {
        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_vhomogeneous(false);
        let poster = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let player = gtk::Box::new(gtk::Orientation::Vertical, 4);
        stack.add_child(&poster);
        stack.add_child(&player);
        stack.set_visible_child(&poster);
        media.append(&stack);

        let status = label("", "preview-meta");
        status.set_wrap(true);
        status.set_selectable(true);
        status.set_visible(false);
        pane.append(&status);
        let retry = media_button(
            launcher_text("Retry preview", "إعادة محاولة المعاينة"),
            false,
        );
        retry.set_halign(gtk::Align::Start);
        retry.set_visible(false);
        pane.append(&retry);

        let menu = open_with_menu(ui, hit);
        let preview = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let preview = weak.clone();
            let timeline = media_timeline::widget(
                Path::new(&hit.path),
                info_number(&hit.info, "duration"),
                hit.loc,
                hit.loc_end,
                ui.preview_cancel.borrow().clone(),
                move |seconds| {
                    if let Some(preview) = preview.upgrade() {
                        preview.play_at(seconds);
                    }
                },
            );
            timeline.set_playhead(hit.loc.unwrap_or(0.0));
            timeline.area.set_tooltip_text(Some(launcher_text(
                "Click to play from this time",
                "اضغط للتشغيل من هذا التوقيت",
            )));
            pane.append(&timeline.area);
            Self {
                hit: hit.clone(),
                stack,
                poster,
                player,
                timeline,
                status,
                retry,
                menu,
                backend: RefCell::new(None),
                attempt: Cell::new(0),
                start_at: Cell::new(0.0),
                error: RefCell::new(None),
                missing: RefCell::new(Vec::new()),
                volume: Cell::new(1.0),
                volume_change: Cell::new(0),
                audio_pause: RefCell::new(None),
            }
        });
        if hit.kind == "audio" { preview.timeline.request_waveform(); }
        let weak = Rc::downgrade(&preview);
        preview.retry.connect_clicked(move |_| {
            if let Some(preview) = weak.upgrade() {
                preview.start(preview.start_at.get());
            }
        });
        preview
    }

    pub fn actions(self: &Rc<Self>, ui: &Ui) -> gtk::Box {
        let group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        group.set_halign(gtk::Align::Start);
        group.add_css_class("media-play-split");
        let play_label = match self
            .hit
            .loc
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        {
            Some(seconds) => format!(
                "{} {}",
                launcher_text("Play from", "تشغيل من"),
                clock(seconds)
            ),
            None => launcher_text("Play preview", "تشغيل المعاينة").into(),
        };
        let play = preview_button(ui, &play_label, true, shortcuts::PLAY);
        shortcuts::tooltip(
            &play,
            launcher_text("Play in search", "تشغيل داخل البحث"),
            shortcuts::PLAY,
        );
        let weak = Rc::downgrade(self);
        play.connect_clicked(move |_| {
            if let Some(preview) = weak.upgrade() {
                preview.play_match();
            }
        });
        group.append(&play);
        group.append(&self.menu);
        group
    }

    pub fn play_match(self: &Rc<Self>) {
        self.play_at(self.hit.loc.unwrap_or(0.0));
    }

    pub fn stop(&self) {
        self.attempt.set(self.attempt.get().wrapping_add(1));
        self.release();
        self.missing.borrow_mut().clear();
        self.error.borrow_mut().take();
        self.retry.set_visible(false);
        self.status.set_visible(false);
    }

    fn release(&self) {
        self.audio_pause.borrow_mut().take();
        self.stack.set_visible_child(&self.poster);
        clear_box(&self.player);
        if let Some(Backend::Video { stream, signals, .. }) = self.backend.borrow_mut().take() {
            for signal in signals { stream.disconnect(signal); }
            stream.pause();
            stream.clear();
        }
    }

    fn play_at(self: &Rc<Self>, seconds: f64) {
        let stream = match self.backend.borrow().as_ref() {
            Some(Backend::Video {
                stream,
                ready: true,
                ..
            }) if stream.is_seekable() => Some(stream.clone()),
            _ => None,
        };
        if let Some(stream) = stream {
            self.start_at.set(valid_seconds(seconds));
            self.seek_video(&stream);
            stream.play();
        } else {
            self.start(seconds);
        }
    }

    fn start(self: &Rc<Self>, seconds: f64) {
        self.stop();
        let seconds = clamp_time(seconds, info_number(&self.hit.info, "duration"));
        self.start_at.set(seconds);
        self.timeline.set_playhead(seconds);
        self.set_status(launcher_text("Preparing preview…", "جارٍ تجهيز المعاينة…"));
        match std::fs::metadata(&self.hit.path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                self.fail(
                    launcher_text(
                        "This is not a regular media file.",
                        "هذا المسار ليس ملف وسائط عاديًا.",
                    )
                    .into(),
                );
                return;
            }
            Err(error) => {
                self.fail(error.to_string());
                return;
            }
        }
        if self.hit.kind != "audio" {
            self.prepare_video();
            return;
        }
        match audio_preview::AudioPreview::start_volume(Path::new(&self.hit.path), Some(seconds), self.volume.get()) {
            Ok(player) => self.run(Backend::Audio(player)),
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn run(self: &Rc<Self>, backend: Backend) {
        let is_audio = matches!(backend, Backend::Audio(_));
        let video = match &backend {
            Backend::Video { stream, .. } => Some(stream.clone()),
            _ => None,
        };
        *self.backend.borrow_mut() = Some(backend);
        if is_audio {
            self.show_audio();
        }
        let weak = Rc::downgrade(self);
        let attempt = self.attempt.get();
        if let Some(stream) = video {
            let prepared = weak.clone();
            let error = weak.clone();
            let signals = vec![
                stream.connect_prepared_notify(move |_| {
                    if let Some(preview) = prepared.upgrade().filter(|p| p.attempt.get() == attempt) {
                        preview.poll();
                    }
                }),
                stream.connect_error_notify(move |_| {
                    if let Some(preview) = error.upgrade().filter(|p| p.attempt.get() == attempt) {
                        preview.poll();
                    }
                }),
            ];
            if let Some(Backend::Video { signals: owned, .. }) = self.backend.borrow_mut().as_mut() {
                *owned = signals;
            }
        }
        if !self.poll() { return; }
        // Readiness/errors arrive through notifications; the timer only updates
        // the playhead and bounds preparation when a decoder never responds.
        glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some(preview) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if preview.attempt.get() != attempt || !preview.poll() {
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn poll(self: &Rc<Self>) -> bool {
        let mut backend = self.backend.borrow_mut();
        let error = match backend.as_mut() {
            Some(Backend::Video {
                stream,
                started,
                ready,
                ..
            }) => {
                if let Some(error) = stream.error() {
                    error.message().to_string()
                } else if !*ready && stream.is_prepared() {
                    if !stream.has_video() {
                        launcher_text(
                            "No video stream could be decoded.",
                            "تعذّر فك ترميز مسار الفيديو.",
                        )
                        .into()
                    } else {
                        *ready = true;
                        let stream = stream.clone();
                        drop(backend);
                        self.show_video(&stream);
                        return true;
                    }
                } else if !*ready && started.elapsed() >= Duration::from_secs(8) {
                    launcher_text(
                        "The video took too long to prepare.",
                        "استغرق تجهيز الفيديو وقتًا طويلًا.",
                    )
                    .into()
                } else {
                    if *ready {
                        self.timeline
                            .set_playhead(stream.timestamp() as f64 / 1_000_000.0);
                    }
                    return true;
                }
            }
            Some(Backend::Audio(audio)) => match audio.state() {
                Ok(
                    audio_preview::PlaybackState::Playing | audio_preview::PlaybackState::Paused,
                ) => {
                    self.timeline.set_playhead(audio.position());
                    return true;
                }
                Ok(audio_preview::PlaybackState::Finished) => {
                    drop(backend);
                    self.stop();
                    return false;
                }
                Ok(audio_preview::PlaybackState::Failed) => audio_error(&audio.error_detail()),
                Err(error) => error.to_string(),
            },
            None => return false,
        };
        drop(backend);
        self.fail(error);
        false
    }

    fn seek_video(&self, stream: &gtk::MediaFile) {
        let start = (self.start_at.get() * 1_000_000.0) as i64;
        let end = stream.duration();
        stream.seek(if end > 0 {
            start.min(end.saturating_sub(1))
        } else {
            start
        });
    }

    fn show_video(self: &Rc<Self>, stream: &gtk::MediaFile) {
        self.timeline.set_duration(stream.duration() as f64 / 1_000_000.0);
        self.timeline.request_waveform();
        if self.start_at.get() > 0.0 && stream.is_seekable() {
            self.seek_video(stream);
        }
        let picture = gtk::Picture::for_paintable(stream);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.add_css_class("preview-picture");
        self.player.append(&picture);
        let controls = gtk::MediaControls::new(Some(stream));
        controls.set_hexpand(true);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.append(&controls);
        buttons.append(&self.stop_button());
        self.player.append(&buttons);
        self.stack.set_visible_child(&self.player);
        self.update_status();
        stream.play();
    }

    fn show_audio(self: &Rc<Self>) {
        self.player
            .append(&centered_icon("audio-x-generic-symbolic"));
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.set_halign(gtk::Align::Center);
        controls.set_margin_bottom(8);
        let pause = media_button(launcher_text("Pause", "إيقاف مؤقت"), false);
        *self.audio_pause.borrow_mut() = Some(pause.clone());
        let weak = Rc::downgrade(self);
        pause.connect_clicked(move |button| {
            let Some(preview) = weak.upgrade() else {
                return;
            };
            let result = match preview.backend.borrow_mut().as_mut() {
                Some(Backend::Audio(audio)) => audio.toggle_pause(),
                _ => return,
            };
            match result {
                Ok(audio_preview::PlaybackState::Paused) => {
                    button.set_label(launcher_text("Resume", "استئناف"))
                }
                Ok(audio_preview::PlaybackState::Playing) => {
                    button.set_label(launcher_text("Pause", "إيقاف مؤقت"))
                }
                Err(error) => preview.fail(error.to_string()),
                _ => {}
            }
        });
        controls.append(&pause);
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
        volume.set_width_request(110);
        volume.set_draw_value(false);
        volume.set_tooltip_text(Some(launcher_text("Volume", "مستوى الصوت")));
        volume.set_value(self.volume.get());
        let weak = Rc::downgrade(self);
        volume.connect_value_changed(move |scale| {
            let Some(preview) = weak.upgrade() else { return; };
            preview.volume.set(scale.value());
            let change = preview.volume_change.get().wrapping_add(1);
            preview.volume_change.set(change);
            let attempt = preview.attempt.get();
            let weak = Rc::downgrade(&preview);
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                let Some(preview) = weak.upgrade() else { return; };
                if preview.volume_change.get() != change || preview.attempt.get() != attempt { return; }
                let state = match preview.backend.borrow_mut().as_mut() {
                    Some(Backend::Audio(audio)) => Some((audio.position(), audio.state().ok())),
                    _ => None,
                };
                if let Some((position, state)) = state {
                    preview.start(position);
                    if state == Some(audio_preview::PlaybackState::Paused) {
                        if let Some(Backend::Audio(audio)) = preview.backend.borrow_mut().as_mut() {
                            let _ = audio.toggle_pause();
                        }
                        if let Some(button) = preview.audio_pause.borrow().as_ref() {
                            button.set_label(launcher_text("Resume", "استئناف"));
                        }
                    }
                }
            });
        });
        controls.append(&volume);
        controls.append(&self.stop_button());
        self.player.append(&controls);
        self.stack.set_visible_child(&self.player);
        self.update_status();
    }

    fn stop_button(self: &Rc<Self>) -> gtk::Button {
        let stop = media_button(launcher_text("Stop", "إيقاف"), false);
        let weak = Rc::downgrade(self);
        stop.connect_clicked(move |_| {
            if let Some(preview) = weak.upgrade() {
                preview.stop();
            }
        });
        stop
    }

    fn prepare_video(self: &Rc<Self>) {
        let file = gio::File::for_path(&self.hit.path);
        // GTK destroys its GstPlay on clear(); reopening the wrapper can retain
        // stale decoder/error state. Reuse only the active prepared stream in
        // play_at(), and create a fresh stream after stop or selection changes.
        let stream = gtk::MediaFile::for_file(&file);
        stream.set_volume(self.volume.get());
        self.run(Backend::Video {
            stream,
            started: Instant::now(),
            ready: false,
            signals: Vec::new(),
        });
    }

    fn diagnose_video(self: &Rc<Self>) {
        let file = gio::File::for_path(&self.hit.path);
        let uri = file.uri().to_string();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        preview_workers::submit("media-diagnostics", move || {
            let _ = send.send(media_plugins::discover_missing(&uri).unwrap_or_default());
        });
        let weak = Rc::downgrade(self);
        let attempt = self.attempt.get();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some(preview) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if preview.attempt.get() != attempt || preview.error.borrow().is_none() {
                return glib::ControlFlow::Break;
            }
            let missing = match receive.try_recv() {
                Ok(missing) => missing,
                Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => Vec::new(),
            };
            *preview.missing.borrow_mut() = missing;
            preview.update_status();
            glib::ControlFlow::Break
        });
    }

    fn fail(self: &Rc<Self>, message: String) {
        self.release();
        *self.error.borrow_mut() = Some(message);
        self.update_status();
        // Diagnostics are useful after failure, but must never delay playback
        // or open a second decoder for every successful preview.
        if self.hit.kind != "audio" { self.diagnose_video(); }
    }

    pub fn set_status(&self, message: &str) {
        self.status.set_text(message);
        self.status.set_visible(!message.is_empty());
    }

    fn update_status(&self) {
        let error = self.error.borrow();
        let missing = self.missing.borrow();
        self.retry
            .set_visible(error.is_some() || !missing.is_empty());
        let message = if !missing.is_empty() {
            let arch = std::fs::read_to_string("/etc/os-release")
                .is_ok_and(|release| media_plugins::arch_based(&release));
            let plugins = missing
                .iter()
                .map(
                    |plugin| match arch.then(|| plugin.arch_package()).flatten() {
                        Some(package) => format!("{} ({package})", plugin.description),
                        None => plugin.description.clone(),
                    },
                )
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{}\n{plugins}",
                launcher_text("Missing GStreamer components", "مكوّنات GStreamer الناقصة")
            )
        } else if let Some(error) = error.as_deref() {
            format!(
                "{}\n{error}",
                launcher_text("Preview unavailable", "المعاينة غير متاحة")
            )
        } else {
            String::new()
        };
        self.set_status(&message);
    }
}

fn valid_seconds(seconds: f64) -> f64 {
    if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    }
}

fn clamp_time(seconds: f64, duration: Option<f64>) -> f64 {
    let seconds = valid_seconds(seconds);
    duration.filter(|end| end.is_finite() && *end > 0.0)
        .map_or(seconds, |end| seconds.min((end - 0.05).max(0.0)))
}

fn audio_error(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    let summary = if lower.contains("sdl_openaudio")
        || lower.contains("no more combinations to try")
        || lower.contains("could not open audio device")
        || lower.contains("failed to open audio device")
    {
        launcher_text(
            "Could not open an audio output device.",
            "تعذّر فتح جهاز إخراج الصوت.",
        )
    } else if lower.contains("decoder")
        && (lower.contains("not found") || lower.contains("no decoder"))
    {
        launcher_text("An audio decoder is missing.", "أداة فك ترميز الصوت ناقصة.")
    } else {
        launcher_text(
            "ffplay could not play the audio.",
            "تعذّر تشغيل الصوت باستخدام ffplay.",
        )
    };
    match detail.lines().find(|line| !line.is_empty()) {
        Some(line) => format!("{summary} {}", line.chars().take(240).collect::<String>()),
        None => summary.to_string(),
    }
}

fn open_with_menu(ui: &Rc<Ui>, hit: &FileHit) -> gtk::MenuButton {
    let open_with = launcher_text("Open With", "فتح باستخدام");
    let menu = gtk::MenuButton::new();
    menu.set_always_show_arrow(true);
    shortcuts::describe_focused(&menu, open_with);
    let popover = gtk::Popover::new();
    popover.set_position(gtk::PositionType::Top);
    super::attach_preview_menu_shortcuts(ui, &popover);
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_max_content_height(280);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&choices));
    popover.set_child(Some(&scroll));
    menu.set_popover(Some(&popover));

    let ui = Rc::downgrade(ui);
    let hit = hit.clone();
    let popup = popover.downgrade();
    popover.connect_show(move |_| {
        clear_box(&choices);
        choices.append(&label(open_with, "preview-meta"));
        let applications = file_open::associated_apps(&hit.path);
        let has_alternatives = applications.iter().any(|(_, default)| !default);
        for (app, default) in applications {
            let title = if default {
                format!(
                    "{} ({})",
                    app.display_name(),
                    launcher_text("Default", "الافتراضي")
                )
            } else {
                app.display_name().to_string()
            };
            let button = gtk::Button::with_label(&title);
            choices.append(&button);
            let ui = ui.clone();
            let popup = popup.clone();
            let hit = hit.clone();
            button.connect_clicked(move |_| {
                let (Some(ui), Some(popup)) = (ui.upgrade(), popup.upgrade()) else {
                    return;
                };
                match open_with_app(&ui, &hit, &app) {
                    Ok(()) => {
                        popup.popdown();
                        dismiss_panel(&ui);
                    }
                    Err(error) => {
                        popup.popdown();
                        if let Some(preview) = ui.media_preview.borrow().as_ref() {
                            preview.set_status(&error);
                        }
                    }
                }
            });
        }
        if !has_alternatives {
            choices.append(&label(
                launcher_text(
                    "No other applications are registered for this file type.",
                    "لا توجد تطبيقات بديلة مسجّلة لنوع الملف.",
                ),
                "preview-meta",
            ));
        }
    });
    menu
}

fn open_with_app(ui: &Rc<Ui>, hit: &FileHit, app: &gio::AppInfo) -> Result<(), String> {
    if !hit_in_scope(hit) || !Path::new(&hit.path).is_file() {
        return Err(launcher_text(
            "This file is no longer available.",
            "هذا الملف لم يعد متاحًا.",
        )
        .into());
    }
    let context = gtk::prelude::WidgetExt::display(&ui.window).app_launch_context();
    app.launch(&[gio::File::for_path(&hit.path)], Some(&context))
        .map_err(|error| {
            format!(
                "{} {}. {}",
                launcher_text("Could not open with", "تعذّر الفتح باستخدام"),
                app.display_name(),
                error.message()
            )
        })?;
    remember_query(ui);
    record_recent_file(ui, hit);
    let filter = ui.state.borrow().filter;
    record_history_use(ui, &ui.entry.text(), filter, &Target::File(hit.clone()));
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[track_caller]
    fn wait_until(mut ready: impl FnMut() -> bool) {
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() && Instant::now() < deadline {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready(), "media preview did not reach the expected state");
    }

    fn button(widget: &impl IsA<gtk::Widget>, title: &str) -> Option<gtk::Button> {
        let widget = widget.as_ref();
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            if shortcuts::button_text(button).as_deref() == Some(title) {
                return Some(button.clone());
            }
        }
        let mut children = widget.first_child();
        while let Some(child) = children {
            if let Some(button) = button(&child, title) {
                return Some(button);
            }
            children = child.next_sibling();
        }
        None
    }

    fn has_picture(widget: &gtk::Widget) -> bool {
        if let Some(picture) = widget.downcast_ref::<gtk::Picture>() {
            return picture.paintable().is_some();
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if has_picture(&current) { return true; }
            child = current.next_sibling();
        }
        false
    }

    fn select(ui: &Rc<Ui>, path: &Path, kind: &str, location: f64) -> Rc<MediaPreview> {
        let segment = if kind == "audio" { "audio" } else { "frame" };
        let row = file_row(&serde_json::json!({
            "path": path, "kind": kind, "segment": segment, "loc": location,
            "info": { "duration": 12.0 }
        }))
        .unwrap();
        ui.state.borrow_mut().rows = vec![row];
        ui.state.borrow_mut().selected = 0;
        render(ui);
        ui.media_preview.borrow().as_ref().unwrap().clone()
    }

    fn ffmpeg(args: &[&str], path: &Path) {
        let status = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(args)
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "could not generate {}", path.display());
    }

    #[cfg(all(target_os = "macos", feature = "macos-ui-tests"))]
    pub(crate) fn successful_playback_skips_discovery_and_preserves_accessory_mode() {
        feature_ui_tests::with_ui(|ui, root| {
            let path = root.join("warm-player.mp4");
            ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30", "-t", "4", "-c:v", "libx264"], &path);
            let helpers = root.join("helpers");
            std::fs::create_dir(&helpers).unwrap();
            let discovery = helpers.join("gst-discoverer-1.0");
            let marker = root.join("discovery-ran");
            std::fs::write(&discovery, format!("#!/bin/sh\ntouch '{}'\nexec sleep 4\n", marker.display())).unwrap();
            std::fs::set_permissions(&discovery, std::fs::Permissions::from_mode(0o700)).unwrap();
            let previous = std::env::var_os("PATH").unwrap();
            let mut paths = vec![helpers];
            paths.extend(std::env::split_paths(&previous));
            std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
            assert_eq!(snapx::tools::path("gst-discoverer-1.0"), Some(discovery));
            extern "C" { fn snapx_configure_accessory_app() -> i32; fn snapx_activation_policy() -> i32; }
            assert_eq!(unsafe { snapx_configure_accessory_app() }, 1);
            ui.window.present();
            let mut retained = None;
            for index in 0..3 {
                let preview = select(ui, &path, "video", 0.5);
                let started = Instant::now();
                preview.play_match();
                wait_until(|| matches!(preview.backend.borrow().as_ref(), Some(Backend::Video { ready: true, .. })));
                let stream = match preview.backend.borrow().as_ref().unwrap() {
                    Backend::Video { stream, .. } => stream.clone(),
                    _ => unreachable!(),
                };
                wait_until(|| stream.timestamp() > 600_000);
                println!("media startup trial={index} elapsed_ms={:.1}", started.elapsed().as_secs_f64() * 1000.0);
                assert!(!marker.exists(), "successful playback must not launch codec discovery");
                assert_eq!(unsafe { snapx_activation_policy() }, 1, "playback must stay out of the Dock");
                if let Some(previous) = retained.as_ref() { assert_ne!(&stream, previous, "do not reopen a cleared GTK player"); }
                preview.play_at(1.0);
                wait_until(|| (1_000_000..2_000_000).contains(&stream.timestamp()));
                assert!(matches!(preview.backend.borrow().as_ref(), Some(Backend::Video { stream: active, .. }) if active == &stream), "seeking reuses the active player");
                preview.stop();
                assert!(stream.file().is_none(), "stopping must release the media file");
                assert!(preview.backend.borrow().is_none());
                retained = Some(stream);
            }
            std::env::set_var("PATH", previous);
        });
    }

    #[cfg_attr(not(feature = "macos-ui-tests"), test)]
    #[cfg_attr(not(feature = "macos-ui-tests"), ignore = "requires isolated GTK, FFmpeg, and GStreamer decoders for H.264, AAC, and VP8")]
    pub(crate) fn media_preview_plays_seeks_recovers_and_stops_with_selection() {
        feature_ui_tests::with_ui(|ui, root| {
            let mp4 = root.join("sample.mp4");
            let webm = root.join("sample.webm");
            let wav = root.join("sample.wav");
            let mp3 = root.join("sample.mp3");
            ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=160x90:r=12",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=f=550",
                    "-t",
                    "12",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac",
                ],
                &mp4,
            );
            ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=160x90:r=12",
                    "-t",
                    "12",
                    "-c:v",
                    "libvpx",
                ],
                &webm,
            );
            ffmpeg(&["-f", "lavfi", "-i", "sine=f=550:d=12"], &wav);
            ffmpeg(
                &["-f", "lavfi", "-i", "sine=f=550:d=12", "-c:a", "libmp3lame"],
                &mp3,
            );
            ui.window.present();
            for path in [&mp4, &webm] {
                let preview = select(ui, path, "video", 9.0);
                button(&ui.preview_actions, "Play from 0:09")
                    .unwrap()
                    .emit_clicked();
                wait_until(|| {
                    if let Some(message) = preview.error.borrow().as_ref() {
                        panic!("video playback failed: {message}");
                    }
                    matches!(preview.backend.borrow().as_ref(), Some(Backend::Video { stream, ready: true, .. })
                        if stream.is_playing() && stream.timestamp() >= 9_000_000)
                });
                assert_eq!(
                    preview.stack.visible_child(),
                    Some(preview.player.clone().upcast())
                );
                preview.play_at(1.0);
                wait_until(|| {
                    matches!(preview.backend.borrow().as_ref(),
                    Some(Backend::Video { stream, .. }) if (1_000_000..2_000_000).contains(&stream.timestamp()))
                });
                button(&preview.player, "Stop").unwrap().emit_clicked();
                assert!(preview.backend.borrow().is_none());
                wait_until(|| has_picture(preview.poster.upcast_ref()));
                assert_eq!(
                    preview.stack.visible_child(),
                    Some(preview.poster.clone().upcast())
                );
            }

            let audio = select(ui, &wav, "audio", 2.0);
            wait_until(|| {
                button(&ui.preview_actions, "Play from 0:02")
                    .is_some_and(|button| button.is_mapped())
            });
            assert!(ui
                .preview_shortcuts
                .dispatch(gtk::gdk::Key::p, gtk::gdk::ModifierType::ALT_MASK));
            let pause = button(&audio.player, "Pause").unwrap();
            pause.emit_clicked();
            assert_eq!(pause.label().as_deref(), Some("Resume"));
            pause.emit_clicked();
            assert_eq!(pause.label().as_deref(), Some("Pause"));
            let next = select(ui, &mp3, "audio", 3.0);
            assert!(audio.backend.borrow().is_none());
            button(&ui.preview_actions, "Play from 0:03")
                .unwrap()
                .emit_clicked();
            wait_until(|| {
                matches!(next.backend.borrow().as_ref(),
                Some(Backend::Audio(player)) if player.position() > 3.4)
            });

            let broken = root.join("broken.mp4");
            std::fs::write(&broken, b"fixture with no valid container").unwrap();
            let failure = select(ui, &broken, "video", 0.0);
            assert!(next.backend.borrow().is_none());
            failure.play_match();
            wait_until(|| failure.retry.is_visible());
            assert!(failure.status.text().contains("Preview unavailable"));
            assert!(failure.missing.borrow().is_empty());
            failure.retry.emit_clicked();
            wait_until(|| failure.retry.is_visible());

            let preview = select(ui, &mp4, "video", 9.0);
            preview.play_match();
            dismiss_panel(ui);
            assert!(preview.backend.borrow().is_none());
            assert!(!preview.status.is_visible());
        });
    }

    #[cfg_attr(not(feature = "macos-ui-tests"), test)]
    #[cfg_attr(not(feature = "macos-ui-tests"), ignore = "requires isolated GTK and an isolated GStreamer registry without the MP4 demuxer")]
    pub(crate) fn media_preview_reports_a_real_missing_demuxer() {
        feature_ui_tests::with_ui(|ui, root| {
            let path = root.join("sample.mp4");
            ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=128x72:r=12",
                    "-t",
                    "2",
                    "-c:v",
                    "libx264",
                ],
                &path,
            );
            ui.window.present();
            let preview = select(ui, &path, "video", 0.0);
            preview.play_match();
            wait_until(|| preview.status.text().contains("Quicktime demuxer"));
            assert!(preview.retry.is_visible());
            let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            if media_plugins::arch_based(&release) {
                assert!(preview.status.text().contains("gst-plugins-good"));
            }
            assert_eq!(
                preview.stack.visible_child(),
                Some(preview.poster.clone().upcast())
            );
        });
    }

    fn register_player(root: &Path, id: &str, name: &str) -> PathBuf {
        let folder = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
        std::fs::create_dir_all(&folder).unwrap();
        let script = root.join(id);
        let log = root.join(format!("{id}-opened"));
        std::fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$1\" > '{}'", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            folder.join(format!("{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec={} %f\nMimeType=video/mp4;\n",
                script.display()
            ),
        )
        .unwrap();
        log
    }

    #[test]
    #[ignore = "requires isolated GTK, private MIME associations, and private D-Bus"]
    fn open_with_launches_the_choice_and_enter_still_launches_the_default() {
        feature_ui_tests::with_ui(|ui, root| {
            let default_id = "snapx-media-test-default";
            let alternate_id = "snapx-media-test-alternate";
            let default_log = register_player(root, default_id, "Default Test Player");
            let alternate_log = register_player(root, alternate_id, "Alternate Test Player");
            let config = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap());
            std::fs::write(config.join("mimeapps.list"), format!(
                "[Default Applications]\nvideo/mp4={default_id}.desktop;\n[Added Associations]\nvideo/mp4={default_id}.desktop;{alternate_id}.desktop;\n"
            )).unwrap();
            let path = root.join("لقطة with spaces; literal.mp4");
            std::fs::write(&path, b"external player fixture").unwrap();
            ui.window.present();
            let preview = select(ui, &path, "video", 9.0);
            wait_until(|| preview.menu.is_mapped());
            preview.menu.popup();
            let popup = preview.menu.popover().unwrap();
            wait_until(|| button(&popup, "Alternate Test Player").is_some());
            assert!(button(&popup, "Default Test Player (Default)").is_some());
            button(&popup, "Alternate Test Player")
                .unwrap()
                .emit_clicked();
            wait_until(|| alternate_log.is_file());
            assert_eq!(
                std::fs::read_to_string(alternate_log).unwrap().trim_end(),
                path.to_str().unwrap()
            );
            assert!(!default_log.exists());
            assert_eq!(
                file_open::default_viewer(path.to_str().unwrap()),
                default_id
            );

            ui.entry.emit_activate();
            wait_until(|| default_log.is_file());
            assert_eq!(
                std::fs::read_to_string(default_log).unwrap().trim_end(),
                path.to_str().unwrap()
            );
            assert!(preview.backend.borrow().is_none());
        });
    }

    #[test]
    fn timestamps_and_audio_diagnostics_distinguish_known_failures() {
        assert_eq!(valid_seconds(f64::NAN), 0.0);
        assert_eq!(valid_seconds(-3.0), 0.0);
        assert_eq!(valid_seconds(9.25), 9.25);
        assert_eq!(clamp_time(20.0, Some(10.0)), 9.95);
        assert_eq!(clamp_time(-1.0, Some(10.0)), 0.0);
        assert_eq!(clamp_time(f64::NAN, Some(10.0)), 0.0);
        assert_eq!(clamp_time(2.0, Some(f64::INFINITY)), 2.0);
        assert!(audio_error("SDL_OpenAudio failed").contains("audio output device"));
        assert!(audio_error("Decoder (codec example) not found").contains("codec example"));
        assert!(audio_error("Invalid data found").contains("Invalid data found"));
    }
}
