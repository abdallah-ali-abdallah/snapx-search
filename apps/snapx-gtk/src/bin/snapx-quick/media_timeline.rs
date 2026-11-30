//! Media preview timeline: bounded waveform preparation and deterministic range/seek geometry.
use gtk4::{self as gtk, glib, prelude::*};
use super::preview_cancel::Cancel;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    fs,
    io::{self, Read},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::{mpsc, Arc, Condvar, LazyLock, Mutex},
    time::{Duration, Instant, UNIX_EPOCH},
};

const BINS: usize = 240;
const MAX_BINS: usize = 1024;
const MAX_PCM_BYTES: usize = 8 * 1024 * 1024 * 1024;
const SAMPLE_RATE: usize = 4000;
const TIMEOUT: Duration = Duration::from_secs(120);

fn positive(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

#[derive(Clone, Debug)]
pub struct Timeline {
    pub duration: f64,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub playhead: Option<f64>,
    pub waveform: Vec<f32>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub matched: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub bars: Vec<Bar>,
    pub interval: Option<(f64, f64)>,
    pub playhead: Option<f64>,
}

impl Timeline {
    pub fn new(duration: Option<f64>, start: Option<f64>, end: Option<f64>) -> Self {
        let duration = duration.and_then(positive).unwrap_or(0.0);
        let time = |value: Option<f64>| value.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        Self {
            duration,
            start: time(start),
            end: time(end),
            playhead: None,
            waveform: Vec::new(),
        }
    }
    pub fn seek(&self, x: f64, width: f64) -> Option<f64> {
        positive(self.duration)?;
        positive(width)?;
        x.is_finite()
            .then(|| self.duration * (x / width).clamp(0.0, 1.0))
    }
    fn x(&self, time: f64, width: f64) -> f64 {
        if self.duration <= 0.0 {
            0.0
        } else {
            width * (time / self.duration).clamp(0.0, 1.0)
        }
    }
    pub fn geometry(&self, width: f64, height: f64) -> Geometry {
        if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
            return Geometry::default();
        }
        let interval = self.start.map(|start| {
            let x = self.x(start, width);
            let end = self.end.unwrap_or(start + 3.0).max(start);
            let right = self.x(end, width).max(x + 4.0).min(width);
            (x, (right - x).max(0.0))
        });
        let bars = self
            .waveform
            .iter()
            .take(MAX_BINS)
            .enumerate()
            .map(|(index, peak)| {
                let count = self.waveform.len().min(MAX_BINS) as f64;
                let step = width / count;
                let t = self.duration * (index as f64 + 0.5) / count;
                let matched = self
                    .start
                    .is_some_and(|start| t >= start && t <= self.end.unwrap_or(start).max(start));
                let peak = if peak.is_finite() {
                    peak.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar = (f64::from(peak) * (height - 4.0).max(0.0))
                    .max(2.0)
                    .min(height);
                Bar {
                    x: index as f64 * step + step * 0.15,
                    y: (height - bar) / 2.0,
                    width: step * 0.7,
                    height: bar,
                    matched,
                }
            })
            .collect();
        Geometry {
            bars,
            interval,
            playhead: self
                .playhead
                .filter(|v| v.is_finite())
                .map(|v| self.x(v, width)),
        }
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn chunks(
    command: &mut Command,
    limit: usize,
    timeout: Duration,
    cancel: &Cancel,
    mut consume: impl FnMut(&[u8]),
) -> Result<(), String> {
    if cancel.cancelled() { return Err("Waveform cancelled".into()); }
    let mut child = Process(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?,
    );
    let mut stdout = child.0.stdout.take().ok_or("Waveform output unavailable")?;
    let fd = stdout.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let until = Instant::now() + timeout;
    let mut received = 0usize;
    loop {
        if cancel.cancelled() { return Err("Waveform cancelled".into()); }
        let left = until
            .checked_duration_since(Instant::now())
            .ok_or("Waveform decoding timed out")?;
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let result = unsafe {
            libc::poll(
                &mut poll,
                1,
                left.as_millis().saturating_add(1).min(50) as i32,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.to_string());
        }
        if result == 0 {
            continue;
        }
        let mut buffer = [0u8; 8192];
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                received = received.checked_add(count).ok_or("Waveform output limit")?;
                if received > limit {
                    return Err("Waveform decoding exceeded output limit".into());
                }
                consume(&buffer[..count]);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    loop {
        if cancel.cancelled() { return Err("Waveform cancelled".into()); }
        match child.0.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err("Media has no decodable audio".into()),
            None if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            None => return Err("Waveform decoding timed out".into()),
        }
    }
}

fn output_cancelled(command: &mut Command, limit: usize, timeout: Duration, cancel: &Cancel) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    chunks(command, limit, timeout, cancel, |part| {
        bytes.extend_from_slice(part)
    })?;
    Ok(bytes)
}

#[cfg(test)]
fn output(command: &mut Command, limit: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    output_cancelled(command, limit, timeout, &Cancel::default())
}

#[derive(Clone, Debug)]
struct Waveform {
    duration: f64,
    peaks: Vec<f32>,
}
struct Peaks {
    values: Vec<f32>,
    expected: usize,
    seen: usize,
    carry: Option<u8>,
}
impl Peaks {
    fn new(expected: usize, bins: usize) -> Self {
        Self {
            values: vec![0.0; bins.clamp(1, MAX_BINS)],
            expected: expected.max(1),
            seen: 0,
            carry: None,
        }
    }
    fn sample(&mut self, bytes: [u8; 2]) {
        let amplitude = f32::from(i16::from_le_bytes(bytes)).abs();
        let slot = (self.seen.saturating_mul(self.values.len()) / self.expected)
            .min(self.values.len() - 1);
        self.values[slot] = self.values[slot].max(amplitude);
        self.seen = self.seen.saturating_add(1);
    }
    fn push(&mut self, mut bytes: &[u8]) {
        if let Some(first) = self.carry.take() {
            if let Some(second) = bytes.first() {
                self.sample([first, *second]);
                bytes = &bytes[1..];
            } else {
                self.carry = Some(first);
                return;
            }
        }
        let mut pairs = bytes.chunks_exact(2);
        for pair in &mut pairs {
            self.sample([pair[0], pair[1]]);
        }
        self.carry = pairs.remainder().first().copied();
    }
    fn finish(mut self) -> Vec<f32> {
        if self.seen == 0 {
            return Vec::new();
        }
        let top = self.values.iter().copied().fold(0.0f32, f32::max).max(1.0);
        for peak in &mut self.values {
            *peak = (*peak / top * 1000.0).round() / 1000.0;
        }
        self.values
    }
}
#[cfg(test)]
fn peaks(samples: &[u8], bins: usize) -> Vec<f32> {
    let mut peaks = Peaks::new(samples.len() / 2, bins);
    peaks.push(samples);
    peaks.finish()
}

fn cache_file(
    path: &Path,
    bins: usize,
    duration: Option<f64>,
    folder: &Path,
) -> Result<PathBuf, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Media path is not a file".into());
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|v| v.as_nanos())
        .unwrap_or_default();
    let key = format!(
        "{}|{}|{modified}|{bins}|{duration:?}|waveform-v2",
        path.to_string_lossy(),
        meta.len()
    );
    Ok(folder.join(format!("{:x}.json", Sha256::digest(key.as_bytes()))))
}
fn waveform_cancelled(
    path: &Path,
    duration: Option<f64>,
    bins: usize,
    folder: &Path,
    cancel: &Cancel,
) -> Result<Waveform, String> {
    if cancel.cancelled() { return Err("Waveform cancelled".into()); }
    let bins = bins.clamp(1, MAX_BINS);
    let duration = duration.and_then(positive);
    let cache = cache_file(path, bins, duration, folder)?;
    let cached = fs::File::open(&cache).ok().and_then(|file| {
        let mut bytes = Vec::new();
        file.take(64 * 1024 + 1).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    });
    if let Some(bytes) = cached {
        if bytes.len() < 64 * 1024 {
            if let Ok((duration, peaks)) = serde_json::from_slice::<(f64, Vec<f32>)>(&bytes) {
                if positive(duration).is_some()
                    && !peaks.is_empty()
                    && peaks.len() <= bins
                    && peaks
                        .iter()
                        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
                {
                    return Ok(Waveform { duration, peaks });
                }
            }
        }
    }
    let duration = match duration {
        Some(duration) => duration,
        None => {
            let bytes = output_cancelled(
                snapx::tools::command("ffprobe")
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "format=duration",
                        "-of",
                        "default=noprint_wrappers=1:nokey=1",
                    ])
                    .arg(path),
                64 * 1024,
                Duration::from_secs(10),
                cancel,
            )?;
            std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .and_then(positive)
                .ok_or("Media duration unavailable")?
        }
    };
    // Decode at the original preview rate, keeping only peak bins in memory. This preserves
    // long recordings' waveform instead of low-pass filtering speech away to fit a PCM buffer.
    let expected = (duration * SAMPLE_RATE as f64)
        .ceil()
        .clamp(1.0, (MAX_PCM_BYTES / 2) as f64) as usize;
    let mut envelope = Peaks::new(expected, bins);
    chunks(
        snapx::tools::command("ffmpeg")
            .args(["-nostdin", "-v", "error", "-threads", "1", "-i"])
            .arg(path)
            .args(["-map", "0:a:0", "-ac", "1", "-ar"])
            .arg(SAMPLE_RATE.to_string())
            .args(["-f", "s16le", "pipe:1"]),
        MAX_PCM_BYTES,
        TIMEOUT,
        cancel,
        |bytes| envelope.push(bytes),
    )?;
    let peaks = envelope.finish();
    if peaks.is_empty() {
        return Err("Media contains no audio samples".into());
    }
    if fs::create_dir_all(folder).is_ok() {
        if let Ok(bytes) = serde_json::to_vec(&(duration, &peaks)) {
            let temporary = folder.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
            if fs::write(&temporary, bytes).is_ok() {
                let _ = fs::rename(&temporary, &cache);
            }
            let _ = fs::remove_file(temporary);
        }
    }
    Ok(Waveform { duration, peaks })
}
#[cfg(test)]
fn waveform(path: &Path, duration: Option<f64>, bins: usize, folder: &Path) -> Result<Waveform, String> {
    waveform_cancelled(path, duration, bins, folder, &Cancel::default())
}
fn cache_folder() -> PathBuf {
    snapx::paths::cache().join("waveforms")
}
struct Work {
    path: PathBuf,
    duration: Option<f64>,
    reply: mpsc::Sender<Result<Waveform, String>>,
    cancel: Cancel,
}
type Worker = Arc<(Mutex<Option<Work>>, Condvar)>;
static WORKER: LazyLock<Worker> = LazyLock::new(|| {
    let pending: Worker = Arc::new((Mutex::new(None), Condvar::new()));
    let worker = pending.clone();
    std::thread::spawn(move || loop {
        let work = {
            let (lock, wake) = &*worker;
            let mut pending = lock.lock().unwrap_or_else(|error| error.into_inner());
            while pending.is_none() {
                pending = wake
                    .wait(pending)
                    .unwrap_or_else(|error| error.into_inner());
            }
            pending.take().expect("a queued waveform")
        };
        let _ = work
            .reply
            .send(waveform_cancelled(&work.path, work.duration, BINS, &cache_folder(), &work.cancel));
    });
    pending
});

#[derive(Clone)]
pub struct TimelineWidget {
    pub area: gtk::DrawingArea,
    state: Rc<RefCell<Timeline>>,
    pending: Rc<RefCell<Option<Work>>>,
}
impl TimelineWidget {
    /// A video needs no audio scan merely to display its poster/timeline.
    /// Debounce actual requests and let selection cancellation reap a decoder.
    pub fn request_waveform(&self) {
        let pending = self.pending.clone();
        glib::timeout_add_local_once(Duration::from_millis(350), move || {
            let Some(work) = pending.borrow_mut().take() else { return; };
            if work.cancel.cancelled() { return; }
            let (queue, wake) = &**WORKER;
            *queue.lock().unwrap_or_else(|error| error.into_inner()) = Some(work);
            wake.notify_one();
        });
    }

    pub fn set_duration(&self, duration: f64) {
        if let Some(duration) = positive(duration) { self.state.borrow_mut().duration = duration; }
    }
    pub fn set_playhead(&self, seconds: f64) {
        self.state.borrow_mut().playhead = seconds.is_finite().then_some(seconds);
        self.area.queue_draw();
    }

}
pub fn widget(
    path: &Path,
    duration: Option<f64>,
    start: Option<f64>,
    end: Option<f64>,
    cancel: Cancel,
    on_seek: impl Fn(f64) + 'static,
) -> TimelineWidget {
    let area = gtk::DrawingArea::builder()
        .content_height(32)
        .hexpand(true)
        .build();
    area.add_css_class("themed-drawing");
    area.set_cursor_from_name(Some("pointer"));
    let state = Rc::new(RefCell::new(Timeline::new(duration, start, end)));
    let draw = state.clone();
    area.set_draw_func(move |area, cr, width, height| {
        let model = draw.borrow();
        let geometry = model.geometry(width as f64, height as f64);
        let (red, green, blue) = super::theme::drawing_color(area, "sx_fg", (0.95, 0.95, 0.95));
        let (accent_red, accent_green, accent_blue) =
            super::theme::drawing_color(area, "sx_accent_text", (0.949, 0.635, 0.165));
        if geometry.bars.is_empty() {
            cr.set_source_rgba(
                red, green, blue,
                0.18,
            );
            cr.rectangle(0.0, height as f64 / 2.0 - 3.0, width as f64, 6.0);
            let _ = cr.fill();
            if let Some((x, span)) = geometry.interval {
                cr.set_source_rgb(accent_red, accent_green, accent_blue);
                cr.rectangle(x, height as f64 / 2.0 - 5.0, span, 10.0);
                let _ = cr.fill();
            }
        } else {
            for bar in geometry.bars {
                if bar.matched {
                    cr.set_source_rgb(accent_red, accent_green, accent_blue);
                } else {
                    cr.set_source_rgba(
                        red, green, blue,
                        0.35,
                    );
                }
                cr.rectangle(bar.x, bar.y, bar.width, bar.height);
                let _ = cr.fill();
            }
        }
        if let Some(x) = geometry.playhead {
            cr.set_source_rgb(
                red, green, blue,
            );
            cr.rectangle(x - 1.0, 0.0, 2.0, height as f64);
            let _ = cr.fill();
        }
    });
    let click = gtk::GestureClick::new();
    let clicked = state.clone();
    let weak = area.downgrade();
    click.connect_pressed(move |_, _, x, _| {
        if let Some(area) = weak.upgrade() {
            let seconds = { clicked.borrow().seek(x, area.width() as f64) };
            if let Some(seconds) = seconds {
                on_seek(seconds);
            }
        }
    });
    area.add_controller(click);
    let (sender, receiver) = mpsc::channel();
    let pending = Rc::new(RefCell::new(Some(Work {
        path: path.into(),
        duration,
        reply: sender,
        cancel: cancel.clone(),
    })));
    let weak = area.downgrade();
    let completed = state.clone();
    glib::timeout_add_local(Duration::from_millis(50), move || {
        if cancel.cancelled() { return glib::ControlFlow::Break; }
        let Some(area) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        match receiver.try_recv() {
            Ok(Ok(waveform)) => {
                let mut state = completed.borrow_mut();
                state.duration = waveform.duration;
                state.waveform = waveform.peaks;
                area.queue_draw();
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            _ => glib::ControlFlow::Break,
        }
    });
    TimelineWidget { area, state, pending }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeking_clamps_coordinates_and_rejects_unknown_or_invalid_duration() {
        let timeline = Timeline::new(Some(100.0), Some(20.0), Some(40.0));
        assert_eq!(timeline.seek(50.0, 200.0), Some(25.0));
        assert_eq!(timeline.seek(-10.0, 200.0), Some(0.0));
        assert_eq!(timeline.seek(250.0, 200.0), Some(100.0));
        for width in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(timeline.seek(10.0, width), None);
        }
        assert_eq!(timeline.seek(f64::NAN, 200.0), None);
        for duration in [None, Some(-1.0), Some(f64::INFINITY), Some(f64::NAN)] {
            assert_eq!(Timeline::new(duration, None, None).seek(10.0, 200.0), None);
        }
    }

    #[test]
    fn geometry_marks_the_match_and_playhead_with_or_without_waveform() {
        let mut timeline = Timeline::new(Some(100.0), Some(20.0), Some(40.0));
        timeline.playhead = Some(30.0);
        let plain = timeline.geometry(200.0, 30.0);
        assert_eq!(plain.interval, Some((40.0, 40.0)));
        assert_eq!(plain.playhead, Some(60.0));
        assert!(plain.bars.is_empty());
        timeline.waveform = vec![0.0, 0.5, 1.0, f32::NAN, 2.0];
        let geometry = timeline.geometry(200.0, 30.0);
        assert_eq!(geometry.bars.len(), 5);
        assert_eq!(
            geometry.bars.iter().map(|b| b.matched).collect::<Vec<_>>(),
            [false, true, false, false, false]
        );
        assert!(geometry
            .bars
            .iter()
            .all(|b| b.width > 0.0 && b.height >= 2.0 && b.height <= 30.0 && b.y >= 0.0));
        timeline.playhead = Some(200.0);
        assert_eq!(timeline.geometry(200.0, 30.0).playhead, Some(200.0));
        timeline.playhead = Some(f64::NAN);
        assert_eq!(timeline.geometry(200.0, 30.0).playhead, None);
        assert_eq!(timeline.geometry(0.0, 30.0), Geometry::default());
        assert_eq!(timeline.geometry(200.0, f64::NAN), Geometry::default());
        let short = Timeline::new(Some(10.0), Some(9.0), None).geometry(100.0, 30.0);
        assert_eq!(short.interval, Some((90.0, 10.0)));
    }

    #[test]
    fn pcm_peaks_are_normalized_and_handle_silence_minimum_samples_and_trailing_bytes() {
        let mut pcm: Vec<_> = [0i16, 16384, i16::MIN, 0]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        assert_eq!(peaks(&pcm, 2), [0.5, 1.0]);
        let mut streamed = Peaks::new(4, 2);
        for chunk in pcm.chunks(3) { streamed.push(chunk); }
        assert_eq!(streamed.finish(), [0.5, 1.0], "pipe chunk boundaries cannot change the waveform");
        pcm.push(255);
        assert_eq!(peaks(&pcm, 2), [0.5, 1.0]);
        assert!(peaks(&[], 10).is_empty());
        assert_eq!(peaks(&[0, 0, 0, 0], 2), [0.0, 0.0]);
        assert_eq!(peaks(&pcm, 0), [1.0]);
        assert_eq!(peaks(&pcm, usize::MAX).len(), MAX_BINS);
    }

    #[test]
    fn cancelling_waveform_reaps_a_decoder_even_when_its_pipe_is_idle() {
        let cancel = Cancel::default();
        let token = cancel.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            chunks(
                Command::new("sh").args(["-c", "printf '%s\\n' \"$$\"; exec sleep 30"]),
                1024, Duration::from_secs(60), &token,
                |part| { let _ = send.try_send(part.to_vec()); },
            )
        });
        let pid = String::from_utf8(receive.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        let started = Instant::now();
        cancel.cancel();
        assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "decoder must be killed and reaped");
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    #[test]
    fn external_decoders_have_bounded_output_time_and_failure_handling() {
        assert_eq!(
            output(
                Command::new("sh").args(["-c", "printf hello"]),
                5,
                Duration::from_secs(1)
            )
            .unwrap(),
            b"hello"
        );
        assert!(output(
            Command::new("sh").args(["-c", "printf hello"]),
            4,
            Duration::from_secs(1)
        )
        .is_err());
        assert!(output(
            Command::new("sh").args(["-c", "exit 7"]),
            10,
            Duration::from_secs(1)
        )
        .is_err());
        let started = Instant::now();
        assert!(output(
            Command::new("sh").args(["-c", "exec sleep 10"]),
            10,
            Duration::from_millis(30)
        )
        .is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(output(
            &mut Command::new("/missing-waveform-decoder"),
            10,
            Duration::from_secs(1)
        )
        .is_err());
    }

    #[test]
    fn cache_keys_change_with_source_metadata_bins_and_duration_and_preserve_literal_paths() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("a ; $(not-a-command).wav");
        fs::write(&media, b"one").unwrap();
        let folder = dir.path().join("cache");
        let first = cache_file(&media, 240, Some(10.0), &folder).unwrap();
        assert_ne!(first, cache_file(&media, 120, Some(10.0), &folder).unwrap());
        assert_ne!(first, cache_file(&media, 240, Some(20.0), &folder).unwrap());
        fs::write(&media, b"changed source").unwrap();
        assert_ne!(first, cache_file(&media, 240, Some(10.0), &folder).unwrap());
        assert!(cache_file(dir.path(), 240, None, &folder).is_err());
        assert!(cache_file(&dir.path().join("missing"), 240, None, &folder).is_err());
        fs::create_dir(&folder).unwrap();
        let cached = cache_file(&media, 2, Some(10.0), &folder).unwrap();
        fs::write(&cached, "[10.0,[0.25,1.0]]").unwrap();
        let result = waveform(&media, Some(10.0), 2, &folder).unwrap();
        assert_eq!(result.duration, 10.0);
        assert_eq!(result.peaks, [0.25, 1.0]);
    }

    fn wav(path: &Path) {
        let rate = 8000u32;
        let samples: Vec<i16> = (0..rate)
            .map(|i| ((i as f64 / 20.0).sin() * 20000.0) as i16)
            .collect();
        let size = (samples.len() * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&size.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn actual_ffmpeg_waveform_and_duration_probe_use_only_temporary_audio_and_cache() {
        if snapx::tools::path("ffmpeg").is_none() || snapx::tools::path("ffprobe").is_none() {
            eprintln!("skipped: optional ffmpeg tools unavailable");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("test tone.wav");
        let folder = dir.path().join("cache");
        wav(&media);
        let result = waveform(&media, None, 24, &folder).unwrap();
        assert!((result.duration - 1.0).abs() < 0.01);
        assert_eq!(result.peaks.len(), 24);
        assert!(result
            .peaks
            .iter()
            .all(|p| p.is_finite() && *p > 0.0 && *p <= 1.0));
        let cache = cache_file(&media, 24, None, &folder).unwrap();
        assert!(cache.is_file());
        // A corrupt cache is regenerated, and cache writes leave no temporary artifacts.
        fs::write(&cache, "{broken").unwrap();
        assert_eq!(
            waveform(&media, None, 24, &folder).unwrap().peaks,
            result.peaks
        );
        assert!(fs::read_dir(&folder).unwrap().all(|p| !p
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }
}
