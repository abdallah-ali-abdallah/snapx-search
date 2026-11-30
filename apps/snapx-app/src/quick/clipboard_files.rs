//! Local file URI clipboard lists. Never opens the referenced files.
use std::os::unix::ffi::OsStrExt;
use anyhow::{bail, Result};

pub const MAX_FILE_LIST_BYTES: usize = 64 * 1024;
pub const MAX_FILES: usize = 100;

/// Validate and normalize a text/uri-list to local file URIs only.
pub fn normalize(data: &[u8]) -> Result<Vec<String>> {
    if data.len() > MAX_FILE_LIST_BYTES { bail!("file list too large"); }
    let text = std::str::from_utf8(data)?;
    let mut files = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') { continue; }
        if files.len() >= MAX_FILES { bail!("too many files"); }
        let uri = url::Url::parse(line)?;
        if uri.scheme() != "file" || uri.query().is_some() || uri.fragment().is_some() { bail!("invalid file URI"); }
        let path = uri.to_file_path().map_err(|_| anyhow::anyhow!("nonlocal file URI"))?;
        if !path.is_absolute() || path.as_os_str().as_bytes().iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n')) { bail!("invalid file path"); }
        let canonical = url::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("invalid file path"))?;
        files.push(canonical.to_string());
    }
    if files.is_empty() { bail!("empty file list"); }
    Ok(files)
}

pub fn encode(files: &[String]) -> Vec<u8> { format!("{}\r\n", files.join("\r\n")).into_bytes() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_local_files_without_touching_the_filesystem() {
        let list = normalize(b"# comment\r\nfile:///does/not/exist\r\nfile:///tmp/a%20b\r\n").unwrap();
        assert_eq!(list, ["file:///does/not/exist", "file:///tmp/a%20b"]);
        assert_eq!(normalize(&encode(&list)).unwrap(), list);
    }
    #[test]
    fn rejects_remote_invalid_oversized_and_control_paths() {
        for value in ["https://example.com/x", "file://evil.example/etc/passwd", "file:///tmp/a%00b", "file:///tmp/a%0Ab", "file:///tmp/a?x=1", ""] {
            assert!(normalize(value.as_bytes()).is_err(), "{value:?}");
        }
        assert!(normalize(&vec![b'x'; MAX_FILE_LIST_BYTES + 1]).is_err());
        assert!(normalize("file:///tmp/x\n".repeat(MAX_FILES + 1).as_bytes()).is_err());
    }
}
