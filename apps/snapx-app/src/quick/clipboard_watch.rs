//! Keep the clipboard history fed while the quick panel runs: poll the Wayland/X clipboard and record new text.
//!
//! `arboard` serves while this process lives, which the panel does; a one-shot CLI cannot keep selection ownership.

use std::thread;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::quick::clipboard::{ClipboardConfig, ClipboardStore};
use crate::paths;

static WAYLAND_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

pub fn wayland_unavailable() -> bool { WAYLAND_UNAVAILABLE.load(Ordering::Relaxed) }

const POLL: Duration = Duration::from_millis(900);
const RETENTION_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Track successful retention runs so idle polling does not keep opening write transactions.
#[derive(Default)]
struct RetentionSchedule {
    applied: Option<(usize, Option<u64>, Instant)>,
}

impl RetentionSchedule {
    fn due(&self, config: &ClipboardConfig, now: Instant) -> bool {
        match self.applied {
            None => true,
            Some((limit, age, last)) => {
                limit != config.max_entries || age != config.max_age_days
                    || (age.is_some() && now.duration_since(last) >= RETENTION_INTERVAL)
            }
        }
    }

    fn applied(&mut self, config: &ClipboardConfig, now: Instant) {
        self.applied = Some((config.max_entries, config.max_age_days, now));
    }
}

/// Start one detached reader. A missing display or database simply leaves the history empty.
pub fn spawn() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() { spawn_wayland(); }
    thread::spawn(|| {
        let path = paths::support().join("clipboard.sqlite");
        let mut store: Option<ClipboardStore> = None;
        let mut clipboard: Option<arboard::Clipboard> = None;
        let mut last = String::new();
        let mut was_enabled = false;
        let mut retention = RetentionSchedule::default();
        loop {
            let config = ClipboardConfig::load(&ClipboardConfig::path());
            if config.enabled {
                if store.is_none() {
                    store = ClipboardStore::open(&path, config.max_entries).ok();
                }
                if let Some(store) = store.as_mut() {
                    let now = Instant::now();
                    if retention.due(&config, now) && store.retain(config.max_entries, config.max_age_days).is_ok() {
                        retention.applied(&config, now);
                    }
                    if std::env::var_os("WAYLAND_DISPLAY").is_none() && clipboard.is_none() {
                        clipboard = arboard::Clipboard::new().ok();
                    }
                    if let Some(clipboard) = clipboard.as_mut() {
                        if !was_enabled { last = clipboard.get_text().unwrap_or_default(); }
                        if let Ok(text) = clipboard.get_text() {
                            if text.len() >= 2 && text != last {
                                // Re-read before storing so a newly enabled exclusion takes effect.
                                let current = ClipboardConfig::load(&ClipboardConfig::path());
                                if !current.enabled || !current.allows_text(&text) {
                                    // Do not capture this same clipboard later when exclusions change.
                                    last = text;
                                } else if store.record(&text).is_ok() {
                                    if store.retain(current.max_entries, current.max_age_days).is_ok() {
                                        retention.applied(&current, Instant::now());
                                    }
                                    last = text;
                                }
                            }
                        }
                    }
                }
            } else {
                // Re-enabling must not silently capture the current, potentially sensitive clipboard.
                if let Some(clipboard) = clipboard.as_mut() {
                    if let Ok(text) = clipboard.get_text() { last = text; }
                }
            }
            was_enabled = config.enabled;
            thread::sleep(POLL);
        }
    });
}

/// Capture from one Wayland offer, so MIME exclusions and payload refer to the same owner.
fn spawn_wayland() {
    thread::spawn(|| {
        use wl_clipboard_rs::{paste::Seat, watch::{ClipboardEvent, ClipboardType, Watcher}};
        let mut watcher = None;
        // A compositor may not expose data-control at startup; retry briefly, then record a
        // definitive unsupported capability instead of polling a dead protocol forever.
        for attempt in 0..3 {
            match Watcher::new(ClipboardType::Regular, Seat::Unspecified) {
                Ok(created) => { watcher = Some(created); break; }
                Err(_) if attempt < 2 => thread::sleep(Duration::from_secs(1)),
                Err(_) => {}
            }
        }
        let Some(mut watcher) = watcher else {
            WAYLAND_UNAVAILABLE.store(true, Ordering::Relaxed);
            return;
        };
        WAYLAND_UNAVAILABLE.store(false, Ordering::Relaxed);
        let mut initial = true;
        loop {
            let event = match watcher.next_event() { Ok(Some(event)) => event, _ => break };
            // Never record whatever was already on the clipboard when the watcher started.
            if initial { initial = false; continue; }
            let ClipboardEvent::Changed { mime_types, mut offer, .. } = event else { continue };
            let config = ClipboardConfig::load(&ClipboardConfig::path());
            let path = paths::support().join("clipboard.sqlite");
            visit_offer(&config, &mime_types, |kind, mime, limit| {
                // If capture changed while another representation was read, do not request this one.
                let current = ClipboardConfig::load(&ClipboardConfig::path());
                if !capture_still_enabled(&current, kind) { return; }
                let Ok(pipe) = offer.receive(mime) else { return };
                let Ok(bytes) = bounded_pipe(pipe, limit, Duration::from_secs(2)) else { return };
                let current = ClipboardConfig::load(&ClipboardConfig::path());
                if !capture_still_enabled(&current, kind) { return; }
                match kind {
                    OfferKind::Text => {
                        let Ok(text) = String::from_utf8(bytes) else { return };
                        if current.allows_text(&text) {
                            if let Ok(mut store) = ClipboardStore::open(&path, current.max_entries) { let _ = store.record(&text); }
                        }
                    }
                    OfferKind::Image => {
                        if let Ok(mut store) = ClipboardStore::open(&path, current.max_entries) { let _ = store.record_image(&bytes, mime); }
                    }
                    OfferKind::Files => {
                        if let Ok(mut store) = ClipboardStore::open(&path, current.max_entries) { let _ = store.record_files(&bytes); }
                    }
                }
            });
        }
        WAYLAND_UNAVAILABLE.store(true, Ordering::Relaxed);
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OfferKind { Text, Image, Files }

fn capture_still_enabled(config: &ClipboardConfig, kind: OfferKind) -> bool {
    config.enabled && match kind { OfferKind::Text => true, OfferKind::Image => config.capture_images, OfferKind::Files => config.capture_files }
}

/// Decide what to read before touching the offer. File representations never fall back to text or images.
fn visit_offer(config: &ClipboardConfig, types: &[String], mut receive: impl FnMut(OfferKind, &str, usize)) {
    if !config.enabled || !allowed_offer(types) { return; }
    if has_file_list(types) {
        if capture_file_offer(config, types) { receive(OfferKind::Files, "text/uri-list", crate::quick::clipboard_files::MAX_FILE_LIST_BYTES); }
        return;
    }
    if let Some(mime) = choose_text_type(types) { receive(OfferKind::Text, mime, 1024 * 1024); }
    if config.capture_images {
        if let Some(mime) = choose_image_type(types) { receive(OfferKind::Image, mime, crate::quick::clipboard_images::MAX_IMAGE_BYTES); }
    }
}

fn allowed_offer(types: &[String]) -> bool {
    !crate::quick::clipboard_images::history_excluded(&types.join("\n"))
}

fn has_file_list(types: &[String]) -> bool { types.iter().any(|mime| mime == "text/uri-list") }

fn capture_file_offer(config: &ClipboardConfig, types: &[String]) -> bool {
    config.enabled && config.capture_files && has_file_list(types) && allowed_offer(types)
}

fn choose_text_type(types: &[String]) -> Option<&str> {
    ["text/plain;charset=utf-8", "text/plain;charset=UTF-8", "UTF8_STRING", "text/plain"].into_iter()
        .find(|mime| types.iter().any(|offered| offered == mime))
}

fn choose_image_type(types: &[String]) -> Option<&str> {
    ["image/png", "image/jpeg"].into_iter().find(|mime| types.iter().any(|offered| offered == mime))
}

/// One explicit clipboard read for the launcher's clipboard shortcut.
///
/// Wayland's data-control protocol serves it before the panel has keyboard focus, unlike GTK's
/// focus-gated selection read. Text wins over a picture, and password-manager offers stay unread.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub types: Vec<String>,
    pub text: Option<String>,
    pub image: Option<Vec<u8>>,
}

pub fn wayland_snapshot() -> Option<Snapshot> {
    use wl_clipboard_rs::paste::{get_contents, get_mime_types_ordered, ClipboardType, MimeType, Seat};
    let types = get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified).ok()?;
    let mut snapshot = Snapshot { types, text: None, image: None };
    if !allowed_offer(&snapshot.types) { return Some(snapshot); }
    if let Some(mime) = choose_text_type(&snapshot.types) {
        if let Ok((pipe, _)) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime)) {
            if let Ok(bytes) = bounded_pipe(pipe, 1024 * 1024, Duration::from_secs(2)) {
                snapshot.text = String::from_utf8(bytes).ok();
            }
        }
    }
    if snapshot.text.is_none() {
        if let Some(mime) = choose_image_type(&snapshot.types) {
            if let Ok((pipe, _)) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime)) {
                if let Ok(bytes) = bounded_pipe(pipe, crate::quick::clipboard_images::MAX_IMAGE_BYTES, Duration::from_secs(2)) {
                    snapshot.image = Some(bytes);
                }
            }
        }
    }
    Some(snapshot)
}

/// Bound both bytes and time even when the clipboard owner stops writing.
fn bounded_pipe(mut pipe: impl std::io::Read + std::os::fd::AsRawFd, max: usize, timeout: Duration) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind};
    let start = Instant::now();
    let mut data = Vec::new();
    loop {
        let remaining = timeout.checked_sub(start.elapsed()).ok_or_else(|| Error::new(ErrorKind::TimedOut, "clipboard timed out"))?;
        let mut fd = libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut fd, 1, remaining.as_millis().min(i32::MAX as u128) as i32) };
        if ready < 0 { return Err(Error::last_os_error()); }
        if ready == 0 { return Err(Error::new(ErrorKind::TimedOut, "clipboard timed out")); }
        let mut buffer = [0u8; 8192];
        let n = pipe.read(&mut buffer)?;
        if n == 0 { return Ok(data); }
        if data.len().saturating_add(n) > max { return Err(Error::new(ErrorKind::InvalidData, "clipboard too large")); }
        data.extend_from_slice(&buffer[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_secret_offers_and_selects_supported_types() {
        let mut types = vec!["text/plain".to_string(), "image/png".to_string()];
        assert!(allowed_offer(&types));
        assert_eq!(choose_text_type(&types), Some("text/plain"));
        assert_eq!(choose_image_type(&types), Some("image/png"));
        types.push("x-kde-passwordManagerHint".to_string());
        assert!(!allowed_offer(&types));
    }

    #[test]
    fn file_offers_require_opt_in_and_no_secret_marker() {
        let mut config = ClipboardConfig::default();
        let mut types = vec!["text/uri-list".to_string(), "text/plain".to_string()];
        assert!(has_file_list(&types));
        assert!(!capture_file_offer(&config, &types));
        config.capture_files = true;
        assert!(capture_file_offer(&config, &types));
        types.push("x-kde-passwordManagerHint".to_string());
        assert!(!capture_file_offer(&config, &types));
        types.pop(); config.enabled = false;
        assert!(!capture_file_offer(&config, &types));
    }

    #[test]
    fn fake_offer_never_reads_secret_or_opted_out_representations() {
        let mut config = ClipboardConfig::default();
        let mut types = vec!["text/plain".to_string(), "image/png".to_string()];
        let mut reads = Vec::new();
        visit_offer(&config, &types, |kind, _, _| reads.push(kind));
        assert_eq!(reads, [OfferKind::Text]);
        for hint in ["x-kde-passwordManagerHint", "application/x-kde-passwordManagerHint", "application/x-keepassxc-secret", "x-keepassxc-secret"] {
            types.push(hint.into()); reads.clear();
            visit_offer(&config, &types, |kind, _, _| reads.push(kind));
            assert!(reads.is_empty(), "secret offer must not be read: {hint}");
            types.pop();
        }
        config.enabled = false; reads.clear();
        visit_offer(&config, &types, |kind, _, _| reads.push(kind)); assert!(reads.is_empty());
        config.enabled = true; config.capture_images = true; reads.clear();
        visit_offer(&config, &types, |kind, _, _| reads.push(kind)); assert_eq!(reads, [OfferKind::Text, OfferKind::Image]);
        types.push("text/uri-list".into()); reads.clear();
        visit_offer(&config, &types, |kind, _, _| reads.push(kind)); assert!(reads.is_empty(), "file opt-out cannot fall back to text or image");
        config.capture_files = true; reads.clear();
        visit_offer(&config, &types, |kind, _, _| reads.push(kind)); assert_eq!(reads, [OfferKind::Files]);
        assert!(capture_still_enabled(&config, OfferKind::Files));
        config.capture_files = false; assert!(!capture_still_enabled(&config, OfferKind::Files));
        config.enabled = false; assert!(!capture_still_enabled(&config, OfferKind::Text));
    }

    #[test]
    fn clipboard_pipe_has_byte_and_time_limits() {
        use std::io::Write;
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        writer.write_all(b"abcdef").unwrap(); drop(writer);
        assert!(bounded_pipe(reader, 5, Duration::from_secs(1)).is_err());
        let (reader, _writer) = std::os::unix::net::UnixStream::pair().unwrap();
        assert_eq!(bounded_pipe(reader, 10, Duration::from_millis(20)).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        writer.write_all(b"hello").unwrap(); drop(writer);
        assert_eq!(bounded_pipe(reader, 5, Duration::from_secs(1)).unwrap(), b"hello");
    }

    #[test]
    fn retention_runs_on_changes_and_periodically_for_age_limits() {
        let mut schedule = RetentionSchedule::default();
        let mut config = ClipboardConfig::default();
        let start = Instant::now();
        assert!(schedule.due(&config, start));
        schedule.applied(&config, start);
        assert!(!schedule.due(&config, start + RETENTION_INTERVAL));
        config.max_entries = 10;
        assert!(schedule.due(&config, start));
        schedule.applied(&config, start);
        config.max_age_days = Some(30);
        assert!(schedule.due(&config, start));
        schedule.applied(&config, start);
        assert!(!schedule.due(&config, start + RETENTION_INTERVAL - Duration::from_secs(1)));
        assert!(schedule.due(&config, start + RETENTION_INTERVAL));
    }
}
