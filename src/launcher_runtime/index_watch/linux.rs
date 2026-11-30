//! Bounded inotify tree watches and debounce.
use super::FALLBACK;
use std::{collections::{HashMap, HashSet}, ffi::CString, io, os::{fd::{AsRawFd, FromRawFd, OwnedFd}, unix::ffi::OsStrExt}, path::PathBuf, time::{Duration, Instant}};

const MAX_WATCHES: usize = 8192;
const QUIET: Duration = Duration::from_millis(750);
const MAX_WAIT: Duration = Duration::from_secs(5);
const MASK: u32 = libc::IN_CLOSE_WRITE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_DELETE | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_ATTRIB | libc::IN_ONLYDIR;
const NOISE: &[&str] = &["node_modules", "bower_components", "venv", "site-packages", "__pycache__", "DerivedData", "Pods", "Carthage", "vendor", "build", "dist", "target", "out", ".build", "Vendor", "third_party"];

pub struct Watcher {
    fd: OwnedFd,
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    watched: HashMap<i32, PathBuf>,
    incomplete: bool,
    first: Option<Instant>,
    last: Option<Instant>,
    fallback_at: Instant,
}
impl Watcher {
    pub fn new(roots: Vec<PathBuf>, excluded: Vec<PathBuf>, now: Instant) -> io::Result<Self> {
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 { return Err(io::Error::last_os_error()); }
        let roots = roots.into_iter().map(|p| std::fs::canonicalize(&p).unwrap_or(p)).collect();
        let excluded = excluded.into_iter().map(|p| std::fs::canonicalize(&p).unwrap_or(p)).collect();
        let mut watcher = Self { fd: unsafe { OwnedFd::from_raw_fd(raw) }, roots, excluded, watched: HashMap::new(), incomplete: false, first: None, last: None, fallback_at: now + FALLBACK };
        watcher.rebuild(); Ok(watcher)
    }
    fn rebuild(&mut self) {
        for wd in self.watched.keys() { unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), *wd); } }
        self.watched.clear(); self.incomplete = false;
        let mut pending = self.roots.clone(); let mut seen = HashSet::new();
        while let Some(path) = pending.pop() {
            let excluded = self.excluded.iter().any(|excluded| {
                path.starts_with(excluded) && !self.roots.iter().any(|root| root.starts_with(excluded) && path.starts_with(root))
            });
            if excluded || !seen.insert(path.clone()) { continue; }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else { self.incomplete = true; continue };
            if metadata.file_type().is_symlink() && self.roots.contains(&path) {
                match std::fs::metadata(&path) { Ok(target) if target.is_dir() => {}, _ => { self.incomplete = true; continue; } }
            } else if !metadata.is_dir() || metadata.file_type().is_symlink() { continue; }
            if self.watched.len() >= MAX_WATCHES { self.incomplete = true; break; }
            let Ok(path_bytes) = CString::new(path.as_os_str().as_bytes()) else { self.incomplete = true; continue };
            let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), path_bytes.as_ptr(), MASK) };
            if wd < 0 { self.incomplete = true; continue; }
            self.watched.insert(wd, path.clone());
            match std::fs::read_dir(&path) {
                Ok(children) => for child in children {
                    match child {
                        Ok(child) => {
                            let name = child.file_name(); let name = name.to_string_lossy();
                            if name.starts_with('.') || name.ends_with(".noindex") || NOISE.contains(&name.as_ref()) { continue; }
                            match child.file_type() {
                                Ok(kind) if kind.is_dir() => {
                                    if pending.len() + self.watched.len() < MAX_WATCHES { pending.push(child.path()); }
                                    else { self.incomplete = true; }
                                }
                                Ok(_) => {}, Err(_) => self.incomplete = true,
                            }
                        }
                        Err(_) => self.incomplete = true,
                    }
                },
                Err(_) => self.incomplete = true,
            }
        }
    }
    /// Returns true after changes settle, or periodically if watches are incomplete.
    pub fn poll(&mut self, now: Instant) -> io::Result<bool> {
        let mut bytes = [0u8; 65536]; let mut changed = false; let mut rebuild = false;
        loop {
            let n = unsafe { libc::read(self.fd.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len()) };
            if n < 0 { let error = io::Error::last_os_error(); if error.kind() == io::ErrorKind::WouldBlock { break; } return Err(error); }
            if n == 0 { break; }
            let mut offset = 0usize;
            while offset + std::mem::size_of::<libc::inotify_event>() <= n as usize {
                let event = unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(offset).cast::<libc::inotify_event>()) };
                let start = offset + std::mem::size_of::<libc::inotify_event>();
                let end = start.saturating_add(event.len as usize);
                if end > n as usize { self.incomplete = true; break; }
                let name = &bytes[start..end];
                let hidden = name.first() == Some(&b'.');
                if event.mask & libc::IN_Q_OVERFLOW != 0 { self.incomplete = true; changed = true; rebuild = true; }
                else if event.mask & libc::IN_IGNORED == 0 && !hidden {
                    changed = true;
                    if event.mask & (libc::IN_ISDIR | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 { rebuild = true; }
                }
                offset = end;
            }
        }
        if rebuild { self.rebuild(); }
        if changed { self.first.get_or_insert(now); self.last = Some(now); }
        if self.incomplete && now >= self.fallback_at {
            self.rebuild(); self.fallback_at = now + FALLBACK; self.first = None; self.last = None; return Ok(true);
        }
        if self.last.is_some_and(|last| now.duration_since(last) >= QUIET) || self.first.is_some_and(|first| now.duration_since(first) >= MAX_WAIT) {
            self.first = None; self.last = None; return Ok(true);
        }
        Ok(false)
    }
    pub fn incomplete(&self) -> bool { self.incomplete }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_nested_and_new_directory_changes_with_debounce() {
        let root = tempfile::tempdir().unwrap(); let now = Instant::now();
        std::fs::create_dir(root.path().join("nested")).unwrap();
        let mut watcher = Watcher::new(vec![root.path().into()], vec![], now).unwrap();
        std::fs::write(root.path().join("nested/a"), "x").unwrap();
        assert!(!watcher.poll(now).unwrap()); assert!(watcher.poll(now + Duration::from_secs(1)).unwrap());
        std::fs::create_dir(root.path().join("new")).unwrap();
        assert!(!watcher.poll(now + Duration::from_secs(2)).unwrap());
        std::fs::write(root.path().join("new/b"), "y").unwrap();
        assert!(!watcher.poll(now + Duration::from_secs(3)).unwrap());
        assert!(watcher.poll(now + Duration::from_secs(4)).unwrap());
    }
    #[test]
    fn missing_root_uses_fallback() {
        let root = tempfile::tempdir().unwrap(); let now = Instant::now();
        let mut watcher = Watcher::new(vec![root.path().join("missing")], vec![], now).unwrap();
        assert!(watcher.incomplete()); assert!(!watcher.poll(now).unwrap()); assert!(watcher.poll(now + FALLBACK).unwrap());
    }
    #[test]
    fn explicitly_selected_root_inside_exclusion_is_watched() {
        let root = tempfile::tempdir().unwrap(); let selected = root.path().join("chosen");
        std::fs::create_dir(&selected).unwrap(); let now = Instant::now();
        let mut watcher = Watcher::new(vec![selected.clone()], vec![root.path().into()], now).unwrap();
        std::fs::write(selected.join("new.txt"), "x").unwrap();
        assert!(!watcher.poll(now).unwrap()); assert!(watcher.poll(now + Duration::from_secs(1)).unwrap());
    }

    #[test]
    fn ignored_directories_and_hidden_files_do_not_schedule_a_rescan() {
        let root = tempfile::tempdir().unwrap(); let now = Instant::now();
        for name in [".hidden", "node_modules", "excluded", "cache.noindex"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        let mut watcher = Watcher::new(vec![root.path().into()], vec![root.path().join("excluded")], now).unwrap();
        for name in [".hidden/file", "node_modules/file", "excluded/file", "cache.noindex/file", ".secret"] {
            std::fs::write(root.path().join(name), "not indexed").unwrap();
        }
        assert!(!watcher.poll(now).unwrap());
        assert!(!watcher.poll(now + Duration::from_secs(2)).unwrap());
        std::fs::write(root.path().join("visible"), "indexed").unwrap();
        assert!(!watcher.poll(now + Duration::from_secs(3)).unwrap());
        assert!(watcher.poll(now + Duration::from_secs(4)).unwrap());
        assert!(!watcher.poll(now + Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn explicitly_selected_symlink_root_is_watched_without_following_nested_links() {
        let root = tempfile::tempdir().unwrap(); let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let selected = root.path().join("selected");
        std::os::unix::fs::symlink(&target, &selected).unwrap();
        let now = Instant::now();
        let mut watcher = Watcher::new(vec![selected], vec![], now).unwrap();
        assert!(!watcher.incomplete());
        std::fs::write(target.join("new"), "index me").unwrap();
        assert!(!watcher.poll(now).unwrap());
        assert!(watcher.poll(now + Duration::from_secs(1)).unwrap());
    }
}
