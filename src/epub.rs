//! EPUB extraction: reads package and spine in order; no archive member is extracted to disk.
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use serde::Deserialize;
use crate::tools::{ExtractError, Result};

#[derive(Debug, Deserialize)]
pub struct Book {
    pub title: String,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Part {
    pub title: String,
    pub href: String,
    pub text: String,
    #[serde(default)]
    pub images: Vec<String>,
}

pub fn read(path: &Path) -> Result<Book> {
    let file = std::fs::File::open(path).map_err(|e| ExtractError::Unreadable(format!("EPUB: {e}")))?;
    let book = crate::epub_native::reader::read(file).map_err(|e| ExtractError::Unreadable(format!("EPUB: {e}")))?;
    Ok(Book { title: book.title, parts: book.parts.into_iter().map(|p| Part { title: p.title, href: p.href, text: p.text, images: p.images }).collect() })
}

/// Extract just one image to an internally named scratch file, never an archive-controlled path.
pub fn image(path: &Path, href: &str, folder: &Path) -> Result<std::path::PathBuf> {
    const MAX_MEMBERS: usize = 10_000;
    const MAX_MEMBER_BYTES: u64 = 16 * 1024 * 1024;
    let unreadable = |message: String| ExtractError::Unreadable(format!("EPUB image: {message}"));
    let member = Path::new(href);
    if href.contains('\\') || member.is_absolute() || member.components().any(|part| matches!(part, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err(unreadable("unsafe archive path".into()));
    }
    let extension = member.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif") {
        return Err(unreadable("unsupported image type".into()));
    }
    let file = std::fs::File::open(path).map_err(|e| unreadable(e.to_string()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| unreadable(e.to_string()))?;
    if archive.len() > MAX_MEMBERS || archive.has_duplicate_names() {
        return Err(unreadable("too many members or duplicate archive names".into()));
    }
    let options = zip::read::ZipReadOptions::new().enforce_header_consistency(true);
    let mut entry = archive.by_name_with_options(href, options).map_err(|e| unreadable(e.to_string()))?;
    if entry.encrypted() || entry.size() > MAX_MEMBER_BYTES {
        return Err(unreadable("image is encrypted or too large".into()));
    }
    let mut bytes = Vec::new();
    entry.by_ref().take(MAX_MEMBER_BYTES + 1).read_to_end(&mut bytes).map_err(|e| unreadable(e.to_string()))?;
    if bytes.len() as u64 > MAX_MEMBER_BYTES { return Err(unreadable("image is too large".into())); }
    let output_path = folder.join(format!("{}.{}", uuid::Uuid::new_v4(), extension));
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&output_path)
        .map_err(|error| unreadable(error.to_string()))?;
    if let Err(error) = output.write_all(&bytes) {
        drop(output);
        let _ = std::fs::remove_file(&output_path);
        return Err(unreadable(error.to_string()));
    }
    Ok(output_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;
    #[test]
    fn rejects_duplicate_names_and_excessive_members() {
        let dir = tempfile::tempdir().unwrap();
        let duplicate = dir.path().join("duplicate.epub");
        let file = std::fs::File::create(&duplicate).unwrap(); let mut zip = zip::ZipWriter::new(file);
        for name in ["a.png", "b.png"] { zip.start_file(name, SimpleFileOptions::default()).unwrap(); zip.write_all(b"x").unwrap(); }
        zip.finish().unwrap();
        let mut bytes = std::fs::read(&duplicate).unwrap();
        for offset in 0..bytes.len().saturating_sub(4) { if &bytes[offset..offset + 5] == b"b.png" { bytes[offset] = b'a'; } }
        std::fs::write(&duplicate, bytes).unwrap();
        assert!(image(&duplicate, "a.png", dir.path()).is_err());
        let large = dir.path().join("many.epub");
        let file = std::fs::File::create(&large).unwrap(); let mut zip = zip::ZipWriter::new(file);
        for i in 0..10_001 { zip.start_file(format!("{i}.png"), SimpleFileOptions::default()).unwrap(); }
        zip.finish().unwrap();
        assert!(image(&large, "0.png", dir.path()).is_err());
    }

    #[test]
    fn rejects_local_header_name_mismatch() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("bad.epub");
        let file = std::fs::File::create(&path).unwrap(); let mut zip = zip::ZipWriter::new(file);
        zip.start_file("OPS/image.png", SimpleFileOptions::default()).unwrap(); zip.write_all(b"image").unwrap(); zip.finish().unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        bytes[30] = b'X'; // Central directory still names OPS/image.png.
        std::fs::write(&path, bytes).unwrap();
        assert!(image(&path, "OPS/image.png", dir.path()).is_err());
    }

    #[test]
    fn image_extract_is_bounded_and_never_uses_archive_paths_for_output() {
        let dir = tempfile::tempdir().unwrap(); let book = dir.path().join("book.epub");
        let file = std::fs::File::create(&book).unwrap(); let mut zip = zip::ZipWriter::new(file);
        zip.start_file("OPS/image.png", SimpleFileOptions::default()).unwrap(); zip.write_all(b"image payload").unwrap();
        zip.start_file("OPS/large.png", SimpleFileOptions::default()).unwrap(); zip.write_all(&vec![0; 16 * 1024 * 1024 + 1]).unwrap(); zip.finish().unwrap();
        let output = image(&book, "OPS/image.png", dir.path()).unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"image payload");
        assert_eq!(output.parent(), Some(dir.path())); assert_ne!(output.file_name().unwrap(), "image.png");
        for invalid in ["../image.png", "/OPS/image.png", "OPS/../image.png", "OPS\\image.png", "OPS/missing.png", "OPS/image.txt", "OPS/large.png"] {
            assert!(image(&book, invalid, dir.path()).is_err(), "{invalid}");
        }
    }
}
