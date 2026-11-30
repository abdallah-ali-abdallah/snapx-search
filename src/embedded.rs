//! Bounded discovery of embedded office images and local note attachments.
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use regex::Regex;
use crate::tools::{ExtractError, Result};

pub fn office_format(ext: &str) -> Option<&'static str> {
    match ext {
        "odp" | "otp" | "sxi" | "sti" | "ppt" | "pps" | "pot" => Some("pptx"),
        "ods" | "ots" | "sxc" | "stc" | "xls" | "xlt" | "xlsb" => Some("xlsx"),
        "sxw" | "stw" | "dot" | "doc" | "rtf" => Some("docx"),
        _ => None,
    }
}

pub fn convertible_book(ext: &str) -> bool {
    matches!(ext, "fb2" | "fbz" | "mobi" | "azw" | "azw3" | "azw4" | "prc" | "chm" | "htmlz" | "txtz" | "lit" | "lrf" | "pdb" | "pml" | "rb" | "snb" | "tcr" | "cbc")
}

pub fn office_archive(ext: &str) -> bool {
    matches!(ext, "docx" | "docm" | "dotx" | "dotm" | "odt" | "ott" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "xlsx" | "xlsm" | "xltx" | "xltm")
}

pub fn image_extension(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif")
}

/// Only media directories; do not follow links or use archive-provided names as output paths.
pub fn office_images(path: &Path) -> Result<Vec<String>> {
    let file = std::fs::File::open(path).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
    if zip.len() > 10_000 || zip.has_duplicate_names() {
        return Err(ExtractError::Unreadable("office archive has too many or duplicate members".into()));
    }
    let mut found = Vec::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        let name = entry.name().map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        if ["word/media/", "ppt/media/", "xl/media/", "Pictures/"].iter().any(|p| name.starts_with(p)) && image_extension(&name) {
            found.push(name.to_string());
        }
    }
    found.sort();
    Ok(found)
}

/// Find only local inline images; paths must stay within the note's vault or containing directory.
pub fn local_images(body: &str, note: &Path, root: &Path) -> Vec<PathBuf> {
    static INLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"!\[[^\]]*\]\(([^)]+)\)|!\[\[([^\]]+)\]\]|(?i)<img\b[^>]*\bsrc\s*=\s*[\"']([^\"']+)[\"']"#).unwrap());
    let Ok(root) = root.canonicalize() else { return Vec::new() };
    let mut found = Vec::new();
    for cap in INLINE.captures_iter(body).take(1000) {
        let Some(value) = (1..=3).find_map(|n| cap.get(n).map(|m| m.as_str())) else { continue };
        let value = value.split('|').next().unwrap_or("").trim().trim_matches(['<', '>']);
        let value = value.split('#').next().unwrap_or("");
        if value.contains("://") || value.starts_with("data:") || value.starts_with('/') || value.contains('\\') { continue; }
        let Ok(decoded) = percent_decode(value) else { continue };
        if !image_extension(&decoded) { continue; }
        let candidates = [note.parent().unwrap_or(&root).join(&decoded), root.join(&decoded)];
        let resolved = candidates.iter().filter_map(|p| p.canonicalize().ok()).find(|p| p.starts_with(&root) && p.is_file())
            .or_else(|| if cap.get(2).is_some() && !decoded.contains('/') { find_unique(&root, &decoded) } else { None });
        if let Some(path) = resolved { if !found.contains(&path) { found.push(path); } }
    }
    found
}

/// Obsidian permits a bare filename anywhere in a vault. Avoid guessing if it is ambiguous.
fn find_unique(root: &Path, name: &str) -> Option<PathBuf> {
    let mut dirs = vec![root.to_path_buf()]; let mut seen = 0usize; let mut found = None;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            seen += 1; if seen > 10_000 { return None; }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') { dirs.push(entry.path()); }
            else if kind.is_file() && entry.file_name() == name {
                if found.is_some() { return None; }
                let Ok(path) = entry.path().canonicalize() else { continue };
                if path.starts_with(root) { found = Some(path); }
            }
        }
    }
    found
}

fn percent_decode(s: &str) -> std::result::Result<String, ()> {
    let mut out = Vec::new(); let bytes = s.as_bytes(); let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() { return Err(()); }
            let hex = std::str::from_utf8(&bytes[i+1..i+3]).map_err(|_| ())?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| ())?); i += 3;
        } else { out.push(bytes[i]); i += 1; }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// Track attachment changes separately from the note file's own timestamp.
pub fn fingerprint(paths: &[PathBuf]) -> String {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::MetadataExt;
    let mut hash = Sha256::new();
    for path in paths {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        hash.update((bytes.len() as u64).to_le_bytes()); hash.update(bytes);
        match std::fs::metadata(path) {
            Ok(m) => { hash.update(m.len().to_le_bytes()); hash.update(m.mtime().to_le_bytes()); hash.update(m.mtime_nsec().to_le_bytes()); },
            Err(_) => hash.update(b"missing"),
        }
    }
    format!("{:x}", hash.finalize())
}

/// Embedded data URLs (HTML/Markdown), with bounded aggregate decoded size.
pub fn inline_images(body: &str) -> Vec<(Vec<u8>, String)> {
    use base64::Engine;
    static DATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)data:image/(png|jpeg|jpg|webp|gif|bmp|tiff);base64,([a-z0-9+/=\r\n]+)"#).unwrap());
    let mut images = Vec::new(); let mut total = 0usize;
    for item in DATA.captures_iter(body).take(256) {
        if item[2].len() > 24 * 1024 * 1024 { continue; }
        let encoded = item[2].chars().filter(|c| !c.is_ascii_whitespace()).collect::<String>();
        if encoded.len() > 22_369_624 { continue; }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else { continue };
        total = total.saturating_add(bytes.len());
        if bytes.len() > 16 * 1024 * 1024 || total > 64 * 1024 * 1024 { break; }
        images.push((bytes, item[1].to_ascii_lowercase()));
    }
    images
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_note_images_stay_in_root_and_wiki_names_resolve() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("vault");
        std::fs::create_dir_all(root.join("attachments")).unwrap();
        std::fs::write(root.join("attachments/real image.jpg"), b"image").unwrap();
        std::fs::write(temp.path().join("private.jpg"), b"private").unwrap();
        symlink(temp.path().join("private.jpg"), root.join("escape.jpg")).unwrap();
        let note = root.join("note.md");
        let body = "![[real image.jpg]] ![same](attachments/real%20image.jpg) ![no](../private.jpg) ![no](escape.jpg) ![no](https://example.com/x.jpg)";
        let images = local_images(body, &note, &root);
        assert_eq!(images, vec![root.join("attachments/real image.jpg").canonicalize().unwrap()]);
        let options = crate::model::IndexOptions { excluded_folders: vec![root.join("attachments").to_string_lossy().into()], ..Default::default() };
        assert!(allowed_local_images(body, &note, &root, &options).is_empty());
        let options = crate::model::IndexOptions { excluded_extensions: std::collections::HashSet::from(["jpg".into()]), ..Default::default() };
        assert!(allowed_local_images(body, &note, &root, &options).is_empty());
    }
    #[test]
    fn notebook_reads_output_and_attachment_images_with_cell_numbers() {
        let data = br#"{"cells":[{"outputs":[{"data":{"image/png":["aGVs","bG8="],"image/jpeg":"YWJj"}}]},{"attachments":{"picture":{"image/jpeg":"d29ybGQ="}}}]}"#;
        let images = notebook_images(data);
        assert_eq!(images, vec![(1, b"hello".to_vec(), "png".into()), (2, b"world".to_vec(), "jpg".into())]);
    }
    #[test]
    fn embedded_data_urls_are_decoded_without_accepting_invalid_base64() {
        let images = inline_images(r#"<img src="data:image/png;base64,aGVsbG8="><img src="data:image/png;base64,===">"#);
        assert_eq!(images, vec![(b"hello".to_vec(), "png".to_string())]);
    }
}

/// Apply the same excluded-folder, hidden-file, and extension policy to referenced files.
pub fn allowed_local(path: &Path, root: &Path, options: &crate::model::IndexOptions) -> bool {
    let Ok(root) = root.canonicalize() else { return false };
    let Ok(path) = path.canonicalize() else { return false };
    let Ok(relative) = path.strip_prefix(&root) else { return false };
    if options.excluded_extensions.contains(&crate::rules::extension(&path)) || crate::rules::is_secret(crate::rules::name(&path)) {
        return false;
    }
    let mut parent = root.clone();
    for part in relative.components() {
        let name = part.as_os_str().to_string_lossy();
        if name.starts_with('.') { return false; }
        parent.push(part.as_os_str());
        if parent != path && crate::rules::skip_reason(&parent, &[]).is_some() { return false; }
    }
    for excluded in &options.excluded_folders {
        let excluded = Path::new(excluded).canonicalize().unwrap_or_else(|_| PathBuf::from(excluded));
        if excluded != root && excluded.starts_with(&root) && path.starts_with(excluded) { return false; }
    }
    true
}

pub fn allowed_local_images(body: &str, note: &Path, root: &Path, options: &crate::model::IndexOptions) -> Vec<PathBuf> {
    local_images(body, note, root).into_iter().filter(|path| allowed_local(path, root, options)).collect()
}

/// Raster outputs and attachments in Jupyter notebooks, tied to their 1-based cell number.
pub fn notebook_images(data: &[u8]) -> Vec<(usize, Vec<u8>, String)> {
    use base64::Engine;
    let Ok(book) = serde_json::from_slice::<serde_json::Value>(data) else { return Vec::new() };
    let cells = book.get("cells").or_else(|| book.get("worksheets").and_then(|w| w.get(0)).and_then(|w| w.get("cells")))
        .and_then(|c| c.as_array()).cloned().unwrap_or_default();
    let mut result = Vec::new(); let mut total = 0usize;
    for (cell_index, cell) in cells.iter().enumerate() {
        let mut bundles = Vec::new();
        if let Some(outputs) = cell.get("outputs").and_then(|v| v.as_array()) {
            for output in outputs { bundles.push(output.get("data").unwrap_or(output)); }
        }
        if let Some(attachments) = cell.get("attachments").and_then(|v| v.as_object()) {
            bundles.extend(attachments.values());
        }
        for bundle in bundles {
            let Some(object) = bundle.as_object() else { continue };
            // Multiple MIME representations in one output describe the same picture.
            let item = [("image/png", "png"), ("image/jpeg", "jpg"), ("image/webp", "webp"), ("png", "png"), ("jpeg", "jpg")]
                .into_iter().find_map(|(key, ext)| object.get(key).map(|v| (v, ext)));
            let Some((value, ext)) = item else { continue };
            let encoded = if let Some(text) = value.as_str() { text.to_string() } else if let Some(parts) = value.as_array() {
                let mut joined = String::new();
                for part in parts { if let Some(s) = part.as_str() { joined.push_str(s); if joined.len() > 24 * 1024 * 1024 { break; } } }
                joined
            } else { continue };
            if encoded.len() > 24 * 1024 * 1024 { continue; }
            let encoded: String = encoded.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else { continue };
            if bytes.len() > 16 * 1024 * 1024 { continue; }
            total = total.saturating_add(bytes.len());
            if total > 64 * 1024 * 1024 || result.len() >= 256 { return result; }
            result.push((cell_index + 1, bytes, ext.to_string()));
        }
    }
    result
}

#[cfg(test)]
#[path = "../tests/unit/embedded.rs"]
mod contract_tests;
