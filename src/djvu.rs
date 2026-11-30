//! Read DjVu page text, or render scanned pages for the same visual/OCR pipeline as a PDF.

use std::ops::Range;
use std::path::Path;
use crate::image;
use crate::ocr;
use crate::pdf::{Page, Read as Pages};
use crate::text;
use crate::tools::{self, ExtractError, Result};

pub fn page_count(path: &Path) -> Option<usize> {
    let result = tools::run("djvused", &[path.to_string_lossy().as_ref(), "-e", "n"]).ok()?;
    if !result.ok() { return None; }
    result.text().trim().parse().ok()
}

pub fn pages(path: &Path, range: impl FnOnce(usize) -> Range<usize>, min_text: usize, pixels: u32, folder: &Path) -> Result<Pages> {
    pages_with_progress(path, range, min_text, pixels, folder, |_, _| {})
}

pub fn pages_with_progress(path: &Path, range: impl FnOnce(usize) -> Range<usize>, min_text: usize, pixels: u32,
                           folder: &Path, mut progress: impl FnMut(usize, usize)) -> Result<Pages> {
    let total = page_count(path).ok_or_else(|| ExtractError::Unreadable("DjVu needs djvused and a readable document".into()))?;
    let wanted = range(total);
    let mut pages = Vec::new();
    progress(wanted.start.min(total), total);
    for i in wanted.start.min(total)..wanted.end.min(total) {
        let page_number = i + 1;
        let flag = format!("-page={page_number}");
        let read = tools::run("djvutxt", &[flag.as_str(), path.to_string_lossy().as_ref()])?;
        if !read.ok() { return Err(ExtractError::Unreadable(format!("cannot read DjVu page {page_number}: {}", read.complaint()))); }
        let mut page_text = read.text().trim().to_string();
        let raw = folder.join(format!("{}.ppm", uuid::Uuid::new_v4()));
        let render = tools::run("ddjvu", &["-format=ppm", &flag, &format!("-size={pixels}x{pixels}"),
                                          path.to_string_lossy().as_ref(), raw.to_string_lossy().as_ref()])?;
        if !render.ok() { return Err(ExtractError::Unreadable(format!("cannot render DjVu page {page_number}: {}", render.complaint()))); }
        let prepared = image::prepare(&raw, pixels, 1, folder, true);
        let _ = std::fs::remove_file(raw);
        let image = prepared?;
        let recognized = ocr::text(Path::new(&image.path));
        let used_ocr = !recognized.trim().is_empty();
        if text::length_chars(&page_text) < min_text || text::PageTextProblem::check(&page_text).is_some() {
            if text::length_chars(&recognized) > text::length_chars(&page_text) { page_text = recognized; }
        } else if used_ocr { page_text.push('\n'); page_text.push_str(recognized.trim()); }
        pages.push(Page { regions: Vec::new(), number: page_number, text: page_text, image_path: Some(image.path), ocr: used_ocr, garbled: None });
        progress(page_number, total);
    }
    Ok(Pages { pages, total, title: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unreadable_djvu_has_no_page_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.djvu");
        std::fs::write(&path, b"not a djvu").unwrap();
        assert!(page_count(&path).is_none());
    }
    #[test]
    fn scanned_djvu_has_a_real_page_and_a_render() {
        if tools::path("c44").is_none() || tools::path("ddjvu").is_none() || tools::path("ffmpeg").is_none() { return; }
        let dir = tempfile::tempdir().unwrap();
        let ppm = dir.path().join("page.ppm");
        let mut data = b"P6\n16 16\n255\n".to_vec();
        data.extend(vec![180u8; 16 * 16 * 3]);
        std::fs::write(&ppm, data).unwrap();
        let path = dir.path().join("test.djvu");
        let status = std::process::Command::new("c44").arg(&ppm).arg(&path).status().unwrap();
        assert!(status.success());
        assert_eq!(page_count(&path), Some(1));
        let result = pages(&path, |_| 0..1, 50, 300, dir.path()).unwrap();
        assert_eq!(result.pages[0].number, 1);
        assert!(Path::new(result.pages[0].image_path.as_ref().unwrap()).exists());
    }
}
