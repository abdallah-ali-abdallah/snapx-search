//! Comic archives: stream image pages out of CBZ/CBR/CB7 without extracting archive paths to the filesystem.
//! Returned pages use the same one-based positions and image/OCR pipeline as scanned PDF pages.

use std::cmp::Ordering;
use std::io::Read;
use std::ops::Range;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::image;
use crate::ocr;
use crate::pdf::{Page, Read as Pages};
use crate::tools::{self, ExtractError, Result};

const MAX_LIST: u64 = 8 * 1024 * 1024;
const MAX_IMAGE: u64 = 64 * 1024 * 1024;
const MAX_PAGES: usize = 20_000;
const TIMEOUT: Duration = Duration::from_secs(60);

/// Captures bounded output and a deadline so a corrupt archive cannot consume unbounded memory or hang indexing.
pub(crate) fn archive(args: &[&str], max: u64) -> Result<Vec<u8>> {
    bounded_command("bsdtar", args, max)
}

/// Capture helper output with a byte limit and deadline.
pub fn bounded_command(program: &str, args: &[&str], max: u64) -> Result<Vec<u8>> {
    bounded_command_timeout(program, args, max, TIMEOUT)
}

/// A helper-specific deadline; the byte limit and process ownership are shared.
pub fn bounded_command_timeout(program: &str, args: &[&str], max: u64, timeout: Duration) -> Result<Vec<u8>> {
    let (success, output) = bounded_command_output(program, args, max, timeout)?;
    if !success {
        return Err(ExtractError::Unreadable("helper failed; the file may be corrupt, encrypted or unsupported".into()));
    }
    Ok(output)
}

/// Preserve diagnostic output even on a nonzero exit (e.g. missing media codecs).
pub fn bounded_command_output(program: &str, args: &[&str], max: u64, timeout: Duration) -> Result<(bool, Vec<u8>)> {
    let executable = tools::path(program)
        .ok_or_else(|| ExtractError::Unreadable(format!("missing helper: {program}")))?;
    let mut child = Command::new(executable).args(args).stdin(Stdio::null()).stderr(Stdio::null())
        .stdout(Stdio::piped()).spawn()
        .map_err(|err| ExtractError::Unreadable(format!("cannot start bsdtar: {err}")))?;
    let mut output = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let result = (&mut output).take(max + 1).read_to_end(&mut data).map(|_| data);
        let _ = tx.send(result);
    });
    let start = Instant::now();
    let result = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => break result.map_err(|err| ExtractError::Unreadable(format!("archive read: {err}"))),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err(ExtractError::Unreadable("archive reader stopped".into())),
            Err(mpsc::RecvTimeoutError::Timeout) if start.elapsed() >= timeout => {
                break Err(ExtractError::Unreadable("archive read timed out".into()));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    if result.as_ref().map_or(true, |data| data.len() as u64 > max) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ExtractError::Unreadable("archive output exceeded limits or could not be read".into()));
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ExtractError::Unreadable("archive reader timed out or failed".into()));
            }
        }
    };
    result.map(|output| (status.success(), output))
}

fn image_name(name: &str) -> bool {
    if name.starts_with('/') || name.split('/').any(|part| part == ".." || part == "." || part.starts_with('.'))
        || name.starts_with("__MACOSX/") || name.bytes().any(|c| c < 32 || b"*?[]\\".contains(&c)) {
        return false;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif")
}

/// Natural order puts page2 before page10 and remains deterministic for equal numbers.
fn natural(a: &str, b: &str) -> Ordering {
    let (a_bytes, b_bytes) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a_bytes.len() && j < b_bytes.len() {
        if a_bytes[i].is_ascii_digit() && b_bytes[j].is_ascii_digit() {
            let (mut ie, mut je) = (i, j);
            while ie < a_bytes.len() && a_bytes[ie].is_ascii_digit() { ie += 1; }
            while je < b_bytes.len() && b_bytes[je].is_ascii_digit() { je += 1; }
            let (mut iz, mut jz) = (i, j);
            while iz + 1 < ie && a_bytes[iz] == b'0' { iz += 1; }
            while jz + 1 < je && b_bytes[jz] == b'0' { jz += 1; }
            let order = (ie - iz).cmp(&(je - jz)).then_with(|| a_bytes[iz..ie].cmp(&b_bytes[jz..je]));
            if order != Ordering::Equal { return order; }
            i = ie;
            j = je;
        } else {
            let order = a_bytes[i].to_ascii_lowercase().cmp(&b_bytes[j].to_ascii_lowercase());
            if order != Ordering::Equal { return order; }
            i += 1;
            j += 1;
        }
    }
    (a_bytes.len() - i).cmp(&(b_bytes.len() - j)).then_with(|| a.cmp(b))
}

fn members(path: &Path) -> Result<Vec<String>> {
    let path = path.to_string_lossy();
    let listed = archive(&["-tf", &path], MAX_LIST)?;
    let listing = String::from_utf8(listed).map_err(|_| ExtractError::Unreadable("comic archive has invalid names".into()))?;
    let mut pages: Vec<String> = listing.lines().filter(|name| image_name(name)).map(str::to_string).collect();
    pages.sort_by(|a, b| natural(a, b));
    if pages.len() > MAX_PAGES {
        return Err(ExtractError::Unreadable(format!("comic exceeds {MAX_PAGES} pages")));
    }
    if pages.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(ExtractError::Unreadable("comic has duplicate image paths".into()));
    }
    if pages.is_empty() {
        return Err(ExtractError::Empty("comic has no readable image pages".into()));
    }
    Ok(pages)
}

pub fn page_count(path: &Path) -> Option<usize> { members(path).ok().map(|p| p.len()) }

/// Read one one-based page without extracting an archive-controlled path.
pub fn page_bytes(path: &Path, page: usize) -> Result<Vec<u8>> {
    let pages = members(path)?;
    let name = page.checked_sub(1).and_then(|index| pages.get(index))
        .ok_or_else(|| ExtractError::Unreadable("invalid comic page".into()))?;
    archive(&["-xOf", &path.to_string_lossy(), "--", name], MAX_IMAGE)
}


/// Decode selected image pages in a scratch folder owned by Snapx. Archive entry paths are never written to disk.
pub fn pages(path: &Path, range: impl FnOnce(usize) -> Range<usize>, render_pixels: u32, folder: &Path) -> Result<Pages> {
    pages_with_progress(path, range, render_pixels, folder, |_, _| {})
}

/// Reports pages prepared in this batch, which are not indexed until embedding and the transaction finish.
pub fn pages_with_progress(path: &Path, range: impl FnOnce(usize) -> Range<usize>, render_pixels: u32, folder: &Path,
                           mut progress: impl FnMut(usize, usize)) -> Result<Pages> {
    let members = members(path)?;
    let total = members.len();
    let wanted = range(total);
    let mut pages = Vec::new();
    progress(wanted.start.min(total), total);
    for (i, name) in members.iter().enumerate().take(wanted.end.min(total)).skip(wanted.start.min(total)) {
        let bytes = archive(&["-xOf", &path.to_string_lossy(), "--", name], MAX_IMAGE)?;
        if bytes.is_empty() {
            return Err(ExtractError::Unreadable(format!("comic page {} is empty or unreadable", i + 1)));
        }
        let suffix = Path::new(name).extension().and_then(|s| s.to_str()).unwrap_or("img");
        let raw = folder.join(format!("{}.{}", uuid::Uuid::new_v4(), suffix));
        std::fs::write(&raw, bytes).map_err(|err| ExtractError::Unreadable(format!("comic scratch: {err}")))?;
        let prepared = image::prepare(&raw, render_pixels, 1, folder, true);
        let _ = std::fs::remove_file(&raw);
        let image = prepared?;
        let read = ocr::text(Path::new(&image.path));
        pages.push(Page { regions: Vec::new(), number: i + 1, ocr: !read.trim().is_empty(), text: read, image_path: Some(image.path), garbled: None });
        progress(i + 1, total);
    }
    Ok(Pages { pages, total, title: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_page_order_and_untrusted_names() {
        let mut names = ["page10.jpg", "page02.jpg", "page1.png", "page2.jpg"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["page1.png", "page02.jpg", "page2.jpg", "page10.jpg"]);
        assert!(!image_name("../escape.jpg"));
        assert!(!image_name("/absolute.jpg"));
        assert!(!image_name("page*.png"));
        assert!(image_name("Chapter 1/Page 2.JPG"));
    }
    #[test]
    fn comic_pages_are_rendered_with_stable_page_numbers() {
        if tools::path("zip").is_none() || tools::path("bsdtar").is_none() || tools::path("ffmpeg").is_none() { return; }
        let dir = tempfile::tempdir().unwrap();
        let ppm = dir.path().join("sample.ppm");
        let mut raw = b"P6\n20 20\n255\n".to_vec();
        raw.extend(vec![200u8; 20 * 20 * 3]);
        std::fs::write(&ppm, raw).unwrap();
        for n in [1, 2, 10] {
            let png = dir.path().join(format!("page{n}.png"));
            let status = Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-y", "-i"])
                .arg(&ppm).args(["-frames:v", "1", "-update", "1"]).arg(png).status().unwrap();
            assert!(status.success());
        }
        let status = Command::new("zip").current_dir(dir.path()).args(["-q", "images.cbz", "page10.png", "page2.png", "page1.png"]).status().unwrap();
        assert!(status.success());
        let book = dir.path().join("images.cbz");
        let result = pages(&book, |_| 1..2, 300, dir.path()).unwrap();
        assert_eq!(result.total, 3);
        assert_eq!(result.pages.len(), 1);
        assert_eq!(result.pages[0].number, 2);
        assert!(Path::new(result.pages[0].image_path.as_ref().unwrap()).exists());
    }

    #[test]
    fn zip_archive_streams_ordered_image_members() {
        if tools::path("zip").is_none() || tools::path("bsdtar").is_none() { return; }
        let dir = tempfile::tempdir().unwrap();
        for name in ["page10.jpg", "page2.jpg", "page1.jpg", "not-a-page.txt"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let status = Command::new("zip").current_dir(dir.path()).args(["-q", "book.cbz", "page10.jpg", "page2.jpg", "page1.jpg", "not-a-page.txt"]).status().unwrap();
        assert!(status.success());
        let path = dir.path().join("book.cbz");
        assert_eq!(members(&path).unwrap(), ["page1.jpg", "page2.jpg", "page10.jpg"]);
        assert_eq!(page_bytes(&path, 2).unwrap(), b"page2.jpg");
        assert!(page_bytes(&path, 0).is_err());
        assert!(page_bytes(&path, 4).is_err());
        assert_eq!(archive(&["-xOf", &path.to_string_lossy(), "--", "page2.jpg"], 1024).unwrap(), b"page2.jpg");
        assert!(archive(&["-xOf", &path.to_string_lossy(), "--", "page2.jpg"], 2).is_err());
    }
}
