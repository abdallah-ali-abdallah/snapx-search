//! FSEvents invalidation stream and debounce.
//!
//! FSEvents reports directory-level changes in batches and may drop them, so
//! every event is treated as an invalidation hint: the supervisor rescans the
//! affected roots instead of applying per-file deltas. Dropped-event flags,
//! root changes, channel overflow and unsuccessful stream (re)starts keep
//! `incomplete()` set, and a missing or unreadable root is retried on the same
//! 300 s fallback interval as the Linux adapter.
//!
//! FSEvents watches directory trees, so a nested symlink is reported as an
//! entry but its target is never traversed; explicit symlink roots are
//! canonicalized once, like inotify roots.
use super::FALLBACK;
use fsevent_sys::{core_foundation as cf, *};
use std::{
    ffi::{c_void, CStr, CString, OsStr},
    io,
    os::{raw::c_char, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(750);
const MAX_WAIT: Duration = Duration::from_secs(5);
/// How often the stream thread wakes to notice cancellation.
const TICK: Duration = Duration::from_millis(250);
const MAX_HINTS: usize = 4096;
/// NoDefer is used so tests and interactive edits see events promptly; the
/// debounce below still coalesces the bursts FSEvents itself does not.
const LATENCY: f64 = 0.0;
/// Keep in sync with `NOISE` in `linux.rs`.
const NOISE: &[&str] = &[
    "node_modules",
    "bower_components",
    "venv",
    "site-packages",
    "__pycache__",
    "DerivedData",
    "Pods",
    "Carthage",
    "vendor",
    "build",
    "dist",
    "target",
    "out",
    ".build",
    "Vendor",
    "third_party",
];
const CREATE_FLAGS: FSEventStreamCreateFlags = kFSEventStreamCreateFlagFileEvents
    | kFSEventStreamCreateFlagNoDefer
    | kFSEventStreamCreateFlagWatchRoot;
const RESCAN_FLAGS: FSEventStreamEventFlags = kFSEventStreamEventFlagMustScanSubDirs
    | kFSEventStreamEventFlagUserDropped
    | kFSEventStreamEventFlagKernelDropped
    | kFSEventStreamEventFlagEventIdsWrapped;

// The run loop is driven in short slices so shutdown needs no cross-thread
// CFRunLoopStop and cannot race the loop startup.
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRunLoopRunInMode(
        mode: cf::CFStringRef,
        seconds: f64,
        return_after_source_handled: cf::Boolean,
    ) -> i32;
}

/// One raw FSEvents callback entry. Flags are kept because dropped-event and
/// root-change flags matter even when the path itself is excluded.
struct Hint {
    flags: FSEventStreamEventFlags,
    path: PathBuf,
}

struct CallbackContext {
    hints: SyncSender<Hint>,
    overflow: Arc<AtomicBool>,
}

extern "C" fn release_context(info: *const c_void) {
    if info.is_null() {
        return;
    }
    // The stream owns the context and calls this when it is deallocated.
    unsafe { drop(Box::from_raw(info as *mut CallbackContext)) };
}

extern "C" fn handle_events(
    _stream: FSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const FSEventStreamEventFlags,
    _ids: *const FSEventStreamEventId,
) {
    if info.is_null() || paths.is_null() || flags.is_null() {
        return;
    }
    let context = unsafe { &*(info as *const CallbackContext) };
    let paths = paths as *const *const c_char;
    for index in 0..count {
        let path = unsafe { *paths.add(index) };
        if path.is_null() {
            continue;
        }
        let path_name = unsafe { CStr::from_ptr(path) };
        let bytes = path_name.to_bytes();
        let hint = Hint {
            flags: unsafe { *flags.add(index) },
            path: PathBuf::from(OsStr::from_bytes(bytes)),
        };
        match context.hints.try_send(hint) {
            Ok(()) => {}
            // A full queue is equivalent to dropped FSEvents: rescan.
            Err(TrySendError::Full(_)) => {
                context.overflow.store(true, Ordering::Relaxed);
                return;
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

struct StreamThread {
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for StreamThread {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            // The thread wakes within TICK and releases the stream itself.
            let _ = join.join();
        }
    }
}

pub struct Watcher {
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    overflow: Arc<AtomicBool>,
    stream: Option<StreamThread>,
    rx: Receiver<Hint>,
    incomplete: bool,
    first: Option<Instant>,
    last: Option<Instant>,
    fallback_at: Instant,
}

impl Watcher {
    pub fn new(roots: Vec<PathBuf>, excluded: Vec<PathBuf>, now: Instant) -> io::Result<Self> {
        let roots = roots
            .into_iter()
            .map(|path| crate::fs_ops::canonicalize_existing(&path))
            .collect();
        let excluded = excluded
            .into_iter()
            .map(|path| crate::fs_ops::canonicalize_existing(&path))
            .collect();
        let (_hints, rx) = mpsc::sync_channel(MAX_HINTS);
        let mut watcher = Self {
            roots,
            excluded,
            overflow: Arc::new(AtomicBool::new(false)),
            stream: None,
            rx,
            incomplete: true,
            first: None,
            last: None,
            fallback_at: now + FALLBACK,
        };
        watcher.rebuild();
        Ok(watcher)
    }

    /// (Re)starts the stream for every root that currently exists and is a
    /// directory. Roots that cannot be watched are retried on the fallback.
    fn rebuild(&mut self) {
        // Joining the old thread happens here; it may block for at most TICK.
        self.stream = None;
        let (hints, rx) = mpsc::sync_channel(MAX_HINTS);
        self.rx = rx;
        self.overflow = Arc::new(AtomicBool::new(false));

        let mut problems = false;
        let mut watchable = Vec::new();
        let mut normalized_roots = Vec::with_capacity(self.roots.len());
        for root in &self.roots {
            match std::fs::metadata(root) {
                Ok(metadata) if metadata.is_dir() => {
                    // FSEvents can watch an unreadable directory, but the
                    // indexer cannot crawl it, so keep the fallback active.
                    if std::fs::read_dir(root).is_err() {
                        problems = true;
                    }
                    let canonical = crate::fs_ops::canonicalize_existing(root);
                    normalized_roots.push(canonical.clone());
                    watchable.push(canonical);
                }
                // Explicit file roots are ignored, matching inotify.
                Ok(_) => normalized_roots.push(root.clone()),
                Err(_) => {
                    problems = true;
                    normalized_roots.push(root.clone());
                }
            }
        }
        // A symlink root may be retargeted; event filtering must use the same
        // spelling the stream now watches, or every event is discarded.
        self.roots = normalized_roots;

        if !watchable.is_empty() {
            self.stream = spawn_stream(watchable, hints, self.overflow.clone());
        }
        self.incomplete = problems || self.stream.is_none();
    }

    /// Returns true after changes settle, or periodically if the stream is
    /// incomplete.
    pub fn poll(&mut self, now: Instant) -> io::Result<bool> {
        let mut changed = false;
        let mut restart = false;
        if self.overflow.swap(false, Ordering::Relaxed) {
            // The bounded hint queue dropped events; only a rescan is safe.
            self.incomplete = true;
            changed = true;
        }
        loop {
            match self.rx.try_recv() {
                Ok(hint) => {
                    if hint.flags & kFSEventStreamEventFlagHistoryDone != 0 {
                        continue;
                    }
                    if hint.flags & kFSEventStreamEventFlagRootChanged != 0 {
                        // The watched root moved or was deleted; restart the
                        // stream so a reappearing root is picked up again.
                        // Check this before RESCAN_FLAGS because a root event
                        // may carry MustScanSubDirs too.
                        self.incomplete = true;
                        changed = true;
                        restart = true;
                        continue;
                    }
                    if hint.flags & RESCAN_FLAGS != 0 {
                        // Either FSEvents or our queue dropped hints: the only
                        // safe response is a bounded rescan.
                        self.incomplete = true;
                        changed = true;
                        continue;
                    }
                    if self.ignored(&hint.path) {
                        continue;
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Only a live stream's thread is expected to hold a
                    // sender. A disconnected channel while a stream is
                    // registered means the thread died: everything may be
                    // stale, so rebuild and rescan.
                    if self.stream.take().is_some() {
                        self.incomplete = true;
                        changed = true;
                        restart = true;
                    }
                    break;
                }
            }
        }

        if restart {
            self.rebuild();
        }
        if changed {
            self.first.get_or_insert(now);
            self.last = Some(now);
        }
        if self.incomplete && now >= self.fallback_at {
            self.rebuild();
            self.fallback_at = now + FALLBACK;
            self.first = None;
            self.last = None;
            return Ok(true);
        }
        if self
            .last
            .is_some_and(|last| now.duration_since(last) >= QUIET)
            || self
                .first
                .is_some_and(|first| now.duration_since(first) >= MAX_WAIT)
        {
            self.first = None;
            self.last = None;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn incomplete(&self) -> bool {
        self.incomplete
    }

    /// Hidden entries, noise directories and explicit exclusions are hints
    /// about files the indexer would never crawl, so they must not schedule a
    /// rescan. A selected root nested inside an exclusion stays visible.
    fn ignored(&self, path: &Path) -> bool {
        let path = crate::fs_ops::canonicalize_existing(path);
        let path = path.as_path();
        let Some(root) = self.roots.iter().find(|root| path.starts_with(root)) else {
            return true;
        };
        let excluded = self.excluded.iter().any(|excluded| {
            path.starts_with(excluded)
                && !self
                    .roots
                    .iter()
                    .any(|root| root.starts_with(excluded) && path.starts_with(root))
        });
        if excluded {
            return true;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            return true;
        };
        relative.components().any(|component| {
            let name = component.as_os_str().as_bytes();
            name.first() == Some(&b'.')
                || name.ends_with(b".noindex")
                || NOISE.iter().any(|noise| noise.as_bytes() == name)
        })
    }
}

/// Starts the run-loop thread and blocks until the stream is running or has
/// failed. A `None` result means "no stream", which the caller records as
/// incomplete and retries on the fallback interval.
fn spawn_stream(
    paths: Vec<PathBuf>,
    hints: SyncSender<Hint>,
    overflow: Arc<AtomicBool>,
) -> Option<StreamThread> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = Arc::clone(&cancel);
    let handle = thread::Builder::new()
        .name("snapx fsevents".to_string())
        .spawn(move || stream_loop(paths, hints, overflow, thread_cancel, ready_tx))
        .ok()?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(true) => Some(StreamThread {
            cancel,
            join: Some(handle),
        }),
        Ok(false) => {
            let _ = handle.join();
            None
        }
        // A stuck stream setup must not hang the supervisor.
        Err(_) => {
            cancel.store(true, Ordering::Relaxed);
            None
        }
    }
}

fn stream_loop(
    paths: Vec<PathBuf>,
    hints: SyncSender<Hint>,
    overflow: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    ready: SyncSender<bool>,
) {
    unsafe {
        let array =
            cf::CFArrayCreateMutable(cf::kCFAllocatorDefault, 0, &cf::kCFTypeArrayCallBacks);
        if array.is_null() {
            let _ = ready.send(false);
            return;
        }
        for path in &paths {
            if let Some(string) = cf_string(path) {
                cf::CFArrayAppendValue(array, string);
                cf::CFRelease(string);
            }
        }
        if cf::CFArrayGetCount(array) == 0 {
            cf::CFRelease(array);
            let _ = ready.send(false);
            return;
        }

        let context = Box::into_raw(Box::new(CallbackContext { hints, overflow }));
        let stream_context = FSEventStreamContext {
            version: 0,
            info: context.cast(),
            retain: None,
            release: Some(release_context),
            copy_description: None,
        };
        let stream = FSEventStreamCreate(
            cf::kCFAllocatorDefault,
            handle_events,
            &stream_context,
            array,
            kFSEventStreamEventIdSinceNow,
            LATENCY,
            CREATE_FLAGS,
        );
        if stream.is_null() {
            // No stream exists to own the context, so release it here.
            cf::CFRelease(array);
            drop(Box::from_raw(context));
            let _ = ready.send(false);
            return;
        }

        FSEventStreamScheduleWithRunLoop(
            stream,
            cf::CFRunLoopGetCurrent(),
            cf::kCFRunLoopDefaultMode,
        );
        if FSEventStreamStart(stream) == 0 {
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
            cf::CFRelease(array);
            let _ = ready.send(false);
            return;
        }
        let _ = ready.send(true);

        while !cancel.load(Ordering::Relaxed) {
            let _ = CFRunLoopRunInMode(cf::kCFRunLoopDefaultMode, TICK.as_secs_f64(), 0);
        }
        FSEventStreamStop(stream);
        FSEventStreamInvalidate(stream);
        FSEventStreamRelease(stream);
        // Held for the whole stream lifetime instead of relying on the
        // documented retain to be enough for every macOS version.
        cf::CFRelease(array);
    }
}

/// Builds a CFString from a filesystem path without requiring UTF-8.
unsafe fn cf_string(path: &Path) -> Option<cf::CFStringRef> {
    let bytes = path.as_os_str().as_bytes();
    let path_c = CString::new(bytes).ok()?;
    let url = cf::CFURLCreateFromFileSystemRepresentation(
        cf::kCFAllocatorDefault,
        path_c.as_ptr(),
        bytes.len() as cf::CFIndex,
        true,
    );
    if url.is_null() {
        return None;
    }
    let string = cf::CFURLCopyFileSystemPath(url, cf::kCFURLPOSIXPathStyle);
    cf::CFRelease(url);
    if string.is_null() {
        None
    } else {
        Some(string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn wait_for_change(watcher: &mut Watcher, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if watcher.poll(Instant::now()).unwrap() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    /// Asserts that no debounced rescan fires during `window`; events arriving
    /// inside the window only extend the debounce, so this also proves the
    /// burst was coalesced.
    fn assert_quiet(watcher: &mut Watcher, window: Duration) {
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            assert!(
                !watcher.poll(Instant::now()).unwrap(),
                "unexpected rescan for ignored or already-coalesced changes"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn detects_create_modify_rename_and_delete() {
        let root = tempfile::tempdir().unwrap();
        let mut watcher = Watcher::new(vec![root.path().into()], vec![], Instant::now()).unwrap();
        assert!(!watcher.incomplete());

        let file = root.path().join("a.txt");
        std::fs::write(&file, "one").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));

        std::fs::write(&file, "two").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));

        std::fs::rename(&file, root.path().join("b.txt")).unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));

        std::fs::remove_file(root.path().join("b.txt")).unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));
    }

    #[test]
    fn watches_nested_directories_created_after_start() {
        let root = tempfile::tempdir().unwrap();
        let mut watcher = Watcher::new(vec![root.path().into()], vec![], Instant::now()).unwrap();

        let nested = root.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));

        std::fs::write(nested.join("child"), "x").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));
    }

    #[test]
    fn coalesces_a_burst_into_one_rescan() {
        let root = tempfile::tempdir().unwrap();
        let mut watcher = Watcher::new(vec![root.path().into()], vec![], Instant::now()).unwrap();

        for index in 0..3 {
            std::fs::write(root.path().join(format!("burst-{index}")), "x").unwrap();
        }
        assert!(wait_for_change(&mut watcher, TIMEOUT));
        assert_quiet(&mut watcher, Duration::from_millis(1200));
    }

    #[test]
    fn missing_root_uses_fallback_until_it_appears() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        let now = Instant::now();
        let mut watcher = Watcher::new(vec![missing.clone()], vec![], now).unwrap();

        assert!(watcher.incomplete());
        assert!(!watcher.poll(now).unwrap());
        assert!(watcher.poll(now + FALLBACK).unwrap());
        assert!(watcher.incomplete());

        std::fs::create_dir(&missing).unwrap();
        assert!(watcher.poll(now + 2 * FALLBACK).unwrap());
        assert!(!watcher.incomplete());

        std::fs::write(missing.join("late"), "x").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));
    }

    #[test]
    fn ignored_directories_and_hidden_files_do_not_schedule_a_rescan() {
        let root = tempfile::tempdir().unwrap();
        for name in [".hidden", "node_modules", "excluded", "cache.noindex"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        let mut watcher = Watcher::new(
            vec![root.path().into()],
            vec![root.path().join("excluded")],
            Instant::now(),
        )
        .unwrap();

        for name in [
            ".hidden/file",
            "node_modules/file",
            "excluded/file",
            "cache.noindex/file",
        ] {
            std::fs::write(root.path().join(name), "not indexed").unwrap();
        }
        std::fs::write(root.path().join(".secret"), "not indexed").unwrap();

        assert_quiet(&mut watcher, Duration::from_secs(2));

        std::fs::write(root.path().join("visible"), "indexed").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));
    }

    #[test]
    fn explicitly_selected_root_inside_exclusion_is_watched() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("chosen");
        std::fs::create_dir(&selected).unwrap();
        let mut watcher = Watcher::new(
            vec![selected.clone()],
            vec![root.path().into()],
            Instant::now(),
        )
        .unwrap();

        std::fs::write(selected.join("new.txt"), "x").unwrap();
        assert!(wait_for_change(&mut watcher, TIMEOUT));
    }

    #[test]
    fn dropped_and_overflowed_events_schedule_a_bounded_rescan() {
        let root = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let (sender, rx) = mpsc::sync_channel(MAX_HINTS);
        let overflow = Arc::new(AtomicBool::new(false));
        let mut watcher = Watcher {
            roots: vec![root.path().into()],
            excluded: Vec::new(),
            overflow: overflow.clone(),
            stream: None,
            rx,
            incomplete: false,
            first: None,
            last: None,
            fallback_at: now + FALLBACK,
        };

        sender
            .send(Hint {
                flags: kFSEventStreamEventFlagMustScanSubDirs,
                path: root.path().into(),
            })
            .unwrap();
        assert!(!watcher.poll(now).unwrap());
        assert!(watcher.incomplete());
        assert!(watcher.poll(now + QUIET).unwrap());

        overflow.store(true, Ordering::Relaxed);
        assert!(!watcher.poll(now + QUIET).unwrap());
        assert!(watcher.incomplete());
        assert!(watcher.poll(now + 2 * QUIET).unwrap());
    }

    #[test]
    fn watcher_replacement_starts_a_fresh_stream() {
        let root = tempfile::tempdir().unwrap();
        let mut first = Watcher::new(vec![root.path().into()], vec![], Instant::now()).unwrap();
        std::fs::write(root.path().join("a"), "x").unwrap();
        assert!(wait_for_change(&mut first, TIMEOUT));
        drop(first);

        let mut second = Watcher::new(vec![root.path().into()], vec![], Instant::now()).unwrap();
        assert!(!second.incomplete());
        std::fs::write(root.path().join("b"), "x").unwrap();
        assert!(wait_for_change(&mut second, TIMEOUT));
    }
}
