//! Pictures for the model: a downscaled copy, with the EXIF orientation applied, and what's known about the original.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;

use crate::tools::{self, ExtractError, Result};

pub struct Prepared {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// EXIF DateTimeOriginal, as written by the camera.
    pub taken: Option<String>,
}

static VIPS_SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r": (\d+)x(\d+)\s").unwrap());
static EXIF_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}:\d\d:\d\d \d\d:\d\d:\d\d").unwrap());

/// Limits are checked on the original image before decoding, not on the thumbnail.
#[derive(Clone, Copy)]
pub struct HeifLimits {
    pub bytes: u64,
    pub side: u32,
    pub pixels: u64,
}

pub const HEIF_REFERENCE_LIMITS: HeifLimits = HeifLimits {
    bytes: 16 * 1024 * 1024,
    side: 8192,
    pixels: 32_000_000,
};
pub const HEIF_PHOTO_LIMITS: HeifLimits = HeifLimits {
    bytes: 64 * 1024 * 1024,
    side: 16_384,
    pixels: 128_000_000,
};

pub fn is_heif(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif"))
}

/// A private, oriented copy, retained until its consumer finishes.
#[derive(Debug)]
pub struct HeifImage {
    folder: PathBuf,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

impl Drop for HeifImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn heif_tool(name: &str, args: &[&std::ffi::OsStr], cancel: &AtomicBool) -> Result<Vec<u8>> {
    let program = tools::path(name).ok_or_else(|| ExtractError::Unreadable(
        "HEIC/HEIF needs libvips tools with libheif and an HEVC decoder installed".into()
    ))?;
    let mut command = Command::new(program);
    command.args(args).env("VIPS_CONCURRENCY", "2");
    let output = crate::heif_process::run(command, Duration::from_secs(30), cancel)
        .map_err(|error| ExtractError::Unreadable(format!("HEIC/HEIF decoder: {error}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let detail = message.lines().rev().find(|line| !line.trim().is_empty())
            .unwrap_or("decoder failed");
        let detail: String = detail.chars().take(300).collect();
        let reason = detail.to_ascii_lowercase();
        let missing = ["no decoding plugin", "unsupported codec", "decoder unavailable",
            "unsupported compression", "could not load plugin"].iter().any(|text| reason.contains(text));
        return Err(ExtractError::Unreadable(if missing {
            format!("HEIC/HEIF decoder unavailable; install libheif with an HEVC decoder: {detail}")
        } else {
            format!("can't decode HEIC/HEIF; the image may be damaged or unsupported: {detail}")
        }));
    }
    Ok(output.stdout)
}

/// Decode the primary HEIC/HEIF image, including container transforms and EXIF orientation.
/// The temporary copy is lossless and kept in a private directory until dropped.
pub fn prepare_heif(path: &Path, max_pixel: u32, limits: HeifLimits, cancel: &AtomicBool) -> Result<HeifImage> {
    if max_pixel == 0 || max_pixel > 8192 {
        return Err(ExtractError::Unreadable("invalid HEIC thumbnail size".into()));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut input = options.open(path).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    let metadata = input.metadata().map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limits.bytes {
        return Err(ExtractError::Unreadable(format!("HEIC/HEIF must be a file of at most {} MiB", limits.bytes / 1024 / 1024)));
    }
    let folder = std::env::temp_dir().join(format!("snapx-heif-{}", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&folder)
            .map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir(&folder).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    let mut image = HeifImage { path: folder.join("image.png"), folder, width: 0, height: 0 };
    // libvips interprets brackets in filenames as loader options. Give it an owned,
    // bounded copy with a fixed name rather than interpreting a user's filename.
    let source = image.folder.join("source.heic");
    let mut copy = std::fs::File::create(&source).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    let copied = std::io::copy(&mut (&mut input).take(limits.bytes.saturating_add(1)), &mut copy)
        .map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    if copied == 0 || copied > limits.bytes {
        return Err(ExtractError::Unreadable("HEIC/HEIF file exceeds the image limit".into()));
    }
    let header = heif_tool("vipsheader", &[source.as_os_str()], cancel)?;
    let header = String::from_utf8_lossy(&header);
    if !header.contains("heifload") {
        return Err(ExtractError::Unreadable("not a HEIC/HEIF image".into()));
    }
    let (width, height) = VIPS_SIZE.captures(&header)
        .and_then(|c| Some((c[1].parse::<u32>().ok()?, c[2].parse::<u32>().ok()?)))
        .ok_or_else(|| ExtractError::Unreadable("can't read HEIC/HEIF dimensions".into()))?;
    if width == 0 || height == 0 || width > limits.side || height > limits.side
        || u64::from(width) * u64::from(height) > limits.pixels {
        return Err(ExtractError::Unreadable("HEIC/HEIF dimensions exceed the image limit".into()));
    }
    image.width = width;
    image.height = height;
    let size = format!("{max_pixel}x{max_pixel}>");
    heif_tool("vipsthumbnail", &[source.as_os_str(), "--size".as_ref(), size.as_ref(), "-o".as_ref(), image.path.as_os_str()], cancel)?;
    if !image.path.is_file() {
        return Err(ExtractError::Unreadable("HEIC/HEIF decoder produced no image".into()));
    }
    Ok(image)
}

/// An ffmpeg filter that fits a picture into a square of `side`, never enlarging it.
pub fn fit(side: u32) -> String {
    format!("scale=w='min({side},iw)':h='min({side},ih)':force_original_aspect_ratio=decrease")
}

/// Writes a downscaled copy for the model into `folder` (PNG for screenshots and HEIF, JPEG for other photos).
/// vips applies orientation; other formats use ffmpeg if vips is unavailable.
pub fn prepare(path: &Path, max_pixel: u32, min_side: u32, folder: &Path, png: bool) -> Result<Prepared> {
    if is_heif(path) {
        let converted = prepare_heif(path, max_pixel, HEIF_PHOTO_LIMITS, &AtomicBool::new(false))?;
        if converted.width.max(converted.height) < min_side {
            return Err(ExtractError::TooSmall(converted.width, converted.height));
        }
        let out = folder.join(format!("{}.png", uuid::Uuid::new_v4()));
        std::fs::copy(&converted.path, &out).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
        let taken = heif_tool("vipsheader", &["-f".as_ref(), "exif-ifd2-DateTimeOriginal".as_ref(), converted.folder.join("source.heic").as_os_str()], &AtomicBool::new(false))
            .ok().and_then(|bytes| EXIF_DATE.find(&String::from_utf8_lossy(&bytes)).map(|found| found.as_str().to_string()));
        return Ok(Prepared { path: out.to_string_lossy().into_owned(), width: converted.width, height: converted.height, taken });
    }
    let out = folder.join(format!("{}.{}", uuid::Uuid::new_v4(), if png { "png" } else { "jpg" }));
    let out_text = out.to_string_lossy().into_owned();
    let source = path.to_string_lossy().into_owned();
    if tools::path("vipsthumbnail").is_some() && tools::path("vipsheader").is_some() {
        // "photo.jpg: 4032x3024 uchar, 3 bands, srgb, jpegload"
        let header = tools::run("vipsheader", &[&source])?;
        let size = header.ok().then(|| header.text()).and_then(|text| {
            let captures = VIPS_SIZE.captures(&text)?;
            Some((captures[1].parse::<u32>().ok()?, captures[2].parse::<u32>().ok()?))
        });
        let (width, height) = size.ok_or_else(|| ExtractError::Unreadable("not an image".into()))?;
        if width.max(height) < min_side {
            return Err(ExtractError::TooSmall(width, height));
        }
        let target = if png { out_text.clone() } else { format!("{out_text}[Q=90]") };
        let made = tools::run("vipsthumbnail", &[source.as_str(), "--size", &format!("{max_pixel}x{max_pixel}>"), "-o", &target])?;
        if !made.ok() {
            return Err(ExtractError::Unreadable(format!("can't decode image: {}", made.complaint())));
        }
        // "2024:06:01 18:22:05 (2024:06:01 18:22:05, ASCII, 20 components, 20 bytes)"
        let taken = tools::run("vipsheader", &["-f", "exif-ifd2-DateTimeOriginal", source.as_str()])
            .ok()
            .filter(|output| output.ok())
            .and_then(|output| EXIF_DATE.find(&output.text()).map(|found| found.as_str().to_string()));
        return Ok(Prepared { path: out_text, width, height, taken });
    }
    #[derive(Deserialize)]
    struct Stream {
        width: Option<u32>,
        height: Option<u32>,
        tags: Option<std::collections::HashMap<String, String>>,
    }
    #[derive(Deserialize)]
    struct Probe {
        streams: Option<Vec<Stream>>,
    }
    let probe = tools::run(
        "ffprobe",
        &["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height:stream_tags=DateTimeOriginal",
          "-of", "json", &source],
    )?;
    let stream = probe
        .ok()
        .then(|| serde_json::from_slice::<Probe>(&probe.stdout).ok())
        .flatten()
        .and_then(|probe| probe.streams)
        .and_then(|streams| streams.into_iter().next())
        .ok_or_else(|| ExtractError::Unreadable("not an image".into()))?;
    let (Some(width), Some(height)) = (stream.width, stream.height) else {
        return Err(ExtractError::Unreadable("not an image".into()));
    };
    if width.max(height) < min_side {
        return Err(ExtractError::TooSmall(width, height));
    }
    let made = tools::run(
        "ffmpeg",
        &["-nostdin", "-v", "error", "-y", "-i", &source, "-frames:v", "1", "-vf", &fit(max_pixel), "-q:v", "2",
          "-update", "1", &out_text],
    )?;
    if !made.ok() {
        return Err(ExtractError::Unreadable(format!("can't decode image: {}", made.complaint())));
    }
    let taken = stream.tags.and_then(|tags| tags.get("DateTimeOriginal").cloned());
    Ok(Prepared { path: out_text, width, height, taken })
}

/// Puts a picture made in the scratch folder (a rendered PDF page) where it's wanted, as PNG or JPEG.
pub fn write(image: &Path, to: &Path, png: bool) -> Result<()> {
    let is_png = image.extension().is_some_and(|ext| ext == "png");
    if png == is_png {
        return std::fs::rename(image, to).map_err(|error| ExtractError::Unreadable(error.to_string()));
    }
    let made = tools::run(
        "ffmpeg",
        &["-nostdin", "-v", "error", "-y", "-i", &image.to_string_lossy(), "-q:v", "2", "-update", "1",
          &to.to_string_lossy()],
    )?;
    if !made.ok() {
        return Err(ExtractError::Unreadable(format!("can't encode image: {}", made.complaint())));
    }
    Ok(())
}
