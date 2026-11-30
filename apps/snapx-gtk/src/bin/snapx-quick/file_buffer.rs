//! Session-only, non-destructive multi-file buffer.
#[derive(Default)]
pub struct FileBuffer { paths: Vec<String> }

impl FileBuffer {
    pub fn add_files(&mut self, paths: &[String]) -> Result<(), &'static str> {
        let mut additions = Vec::new();
        for path in paths {
            if !std::path::Path::new(path).is_absolute() || !std::path::Path::new(path).is_file() {
                return Err("A bundle file is no longer available");
            }
            if !self.contains(path) && !additions.contains(path) {
                additions.push(path.clone());
            }
        }
        if self.paths.len() + additions.len() > 100 {
            return Err("File buffer is full (100 items)");
        }
        self.paths.extend(additions);
        Ok(())
    }

    pub fn toggle(&mut self, path: &str) -> Result<bool, &'static str> {
        if let Some(index) = self.paths.iter().position(|p| p == path) {
            self.paths.remove(index); return Ok(false);
        }
        if path.is_empty() { return Err("Empty file path"); }
        if !std::path::Path::new(path).is_absolute() || !std::path::Path::new(path).exists() {
            return Err("File or folder is no longer available");
        }
        if self.paths.len() >= 100 { return Err("File buffer is full (100 items)"); }
        self.paths.push(path.to_string()); Ok(true)
    }
    pub fn remove(&mut self, path: &str) { self.paths.retain(|p| p != path); }
    pub fn clear(&mut self) { self.paths.clear(); }
    pub fn contains(&self, path: &str) -> bool { self.paths.iter().any(|p| p == path) }
    pub fn paths(&self) -> &[String] { &self.paths }
}

/// Standard URI-list and GNOME's copy marker, both representing copies, never cuts.
#[cfg(any(test, not(target_os = "macos")))]
pub fn clipboard_formats(paths: &[String]) -> (Vec<u8>, Vec<u8>) {
    use gtk4::prelude::*;
    let uris: Vec<String> = paths.iter().map(|path| gtk4::gio::File::for_path(path).uri().to_string()).collect();
    // URI lists use CRLF terminators, but Nautilus rejects a trailing newline
    // in gnome-copied-files because it becomes an empty file entry.
    (format!("{}\r\n", uris.join("\r\n")).into_bytes(), format!("copy\n{}", uris.join("\n")).into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toggle_removal_and_order_are_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = ["a", "b", "c"].iter().map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, "").unwrap();
            path.to_str().unwrap().into()
        }).collect();
        let mut b = FileBuffer::default();
        assert_eq!(b.toggle(&paths[0]), Ok(true)); assert_eq!(b.toggle(&paths[1]), Ok(true));
        assert!(b.contains(&paths[0])); assert_eq!(b.toggle(&paths[0]), Ok(false));
        assert_eq!(b.paths(), &paths[1..2]); b.remove(&paths[1]); assert!(b.paths().is_empty());
        assert!(b.toggle("").is_err()); b.toggle(&paths[2]).unwrap(); b.clear(); assert!(b.paths().is_empty());
    }
    #[test]
    fn capacity_does_not_prevent_removing() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..101).map(|i| {
            let path = dir.path().join(i.to_string());
            std::fs::write(&path, "").unwrap();
            path.to_str().unwrap().into()
        }).collect();
        let mut b = FileBuffer::default();
        for path in &paths[..100] { b.toggle(path).unwrap(); }
        assert!(b.toggle(&paths[100]).is_err()); assert_eq!(b.toggle(&paths[0]), Ok(false));
        assert!(b.toggle(&paths[100]).is_ok());
    }

    #[test]
    fn toggle_rejects_missing_and_relative_paths_but_supports_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut buffer = FileBuffer::default();
        assert!(buffer.toggle("relative.txt").is_err());
        assert!(buffer.toggle(dir.path().join("missing").to_str().unwrap()).is_err());
        assert!(buffer.paths().is_empty());
        assert_eq!(buffer.toggle(dir.path().to_str().unwrap()), Ok(true));
    }
    #[test]
    fn bulk_add_is_atomic_and_keeps_existing_entries() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::write(&first, "").unwrap();
        std::fs::write(&second, "").unwrap();
        let first = first.to_str().unwrap().to_owned();
        let second = second.to_str().unwrap().to_owned();
        let mut buffer = FileBuffer::default();
        buffer.toggle(&first).unwrap();
        assert!(buffer.add_files(&[second.clone(), "/missing-bundle-file".into()]).is_err());
        assert_eq!(buffer.paths(), &[first.clone()]);
        buffer.add_files(&[first.clone(), second.clone(), second.clone()]).unwrap();
        assert_eq!(buffer.paths(), &[first, second]);
    }

    #[test]
    fn bulk_capacity_counts_unique_additions_and_failure_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..101).map(|i| {
            let path = dir.path().join(format!("file {i}"));
            std::fs::write(&path, "fixture").unwrap();
            path.to_str().unwrap().to_string()
        }).collect();
        let mut buffer = FileBuffer::default();
        buffer.add_files(&paths[..99]).unwrap();
        assert!(buffer.add_files(&paths[99..]).is_err());
        assert_eq!(buffer.paths(), &paths[..99]);
        buffer.add_files(&[paths[0].clone(), paths[99].clone(), paths[99].clone()]).unwrap();
        assert_eq!(buffer.paths(), &paths[..100]);
        buffer.add_files(&paths[..100]).unwrap();
        assert_eq!(buffer.paths().len(), 100, "duplicates are allowed at capacity");
    }

    #[test]
    fn bulk_rejects_relative_paths_and_directories_and_stale_entries_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "fixture").unwrap();
        let path = file.to_str().unwrap().to_string();
        let mut buffer = FileBuffer::default();
        assert!(buffer.add_files(&[path.clone(), "relative.txt".into()]).is_err());
        assert!(buffer.add_files(&[dir.path().to_str().unwrap().into()]).is_err());
        assert!(buffer.paths().is_empty());
        buffer.add_files(std::slice::from_ref(&path)).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(buffer.toggle(&path), Ok(false), "missing files remain removable");
        buffer.remove(&path);
        buffer.clear();
        assert!(buffer.paths().is_empty());
    }
    #[test]
    fn file_clipboard_formats_escape_names_and_mark_copy() {
        let (uri, gnome) = clipboard_formats(&["/tmp/a #1".into(), "/tmp/b\nc".into()]);
        assert_eq!(String::from_utf8(uri).unwrap(), "file:///tmp/a%20%231\r\nfile:///tmp/b%0Ac\r\n");
        assert_eq!(String::from_utf8(gnome).unwrap(), "copy\nfile:///tmp/a%20%231\nfile:///tmp/b%0Ac");
    }

    #[test]
    fn nautilus_copy_list_has_no_empty_entries() {
        use gtk4::prelude::*;

        let paths = ["/tmp/تصميم الألعاب #1.epub".to_string(), "/tmp/second\nbook.epub".to_string()];
        for count in 1..=paths.len() {
            let (_, gnome) = clipboard_formats(&paths[..count]);
            let text = String::from_utf8(gnome).unwrap();
            // Nautilus uses g_strsplit, which preserves a final empty entry.
            let mut lines = text.split('\n');
            assert_eq!(lines.next(), Some("copy"));
            let files: Vec<_> = lines.map(|uri| {
                assert!(!uri.is_empty(), "Nautilus rejects empty clipboard entries");
                gtk4::gio::File::for_uri(uri).path().expect("local file URI")
            }).collect();
            let expected: Vec<_> = paths[..count].iter().map(std::path::PathBuf::from).collect();
            assert_eq!(files, expected);
        }
    }
}
