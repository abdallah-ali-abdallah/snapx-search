//! Bounded ZIP access for the native EPUB reader.
use std::io::{Read, Seek};

const MAX_MEMBERS: usize = 10_000;
const MAX_MEMBER_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;

pub struct Archive<R: Read + Seek> {
    zip: zip::ZipArchive<R>,
    text_bytes: u64,
}

impl<R: Read + Seek> Archive<R> {
    pub fn new(input: R) -> Result<Self, String> {
        let zip = zip::ZipArchive::new(input).map_err(|e| e.to_string())?;
        if zip.len() > MAX_MEMBERS || zip.has_duplicate_names() {
            return Err("EPUB has too many members or duplicate archive paths".into());
        }
        Ok(Self { zip, text_bytes: 0 })
    }

    pub fn contains(&self, name: &str) -> bool { self.zip.file_names().any(|n| n.ok().as_deref() == Some(name)) }

    /// Read only a named member; no archive-controlled path is ever written to disk.
    /// Spine reads are additionally counted across repetitions in the reading order.
    pub fn read(&mut self, name: &str, spine: bool) -> Result<Vec<u8>, String> {
        if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.split('/').any(|p| p == "..") {
            return Err("unsafe EPUB archive path".into());
        }
        let options = zip::read::ZipReadOptions::new().enforce_header_consistency(true);
        let mut entry = self.zip.by_name_with_options(name, options).map_err(|e| e.to_string())?;
        if entry.encrypted() || entry.size() > MAX_MEMBER_BYTES {
            return Err("EPUB member is encrypted or too large".into());
        }
        let mut bytes = Vec::new();
        entry.by_ref().take(MAX_MEMBER_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_MEMBER_BYTES { return Err("EPUB member is too large".into()); }
        if spine {
            let total = self.text_bytes.checked_add(bytes.len() as u64).ok_or("EPUB text exceeds safe size limit")?;
            if total > MAX_TEXT_BYTES { return Err("EPUB text exceeds safe size limit".into()); }
            self.text_bytes = total;
        }
        Ok(bytes)
    }
}
