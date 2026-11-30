//! Bounded raw image clipboard transfers for Wayland.
use std::io::Cursor;
use anyhow::{bail, Context, Result};
use image::{ImageFormat, ImageReader};

pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;
const MAX_PIXELS: u64 = 8_000_000;

/// Check format, dimensions, and decoder limits before accepting untrusted bytes.
pub fn validate(data: &[u8], mime: &str) -> Result<(u32, u32)> {
    if data.len() > MAX_IMAGE_BYTES { bail!("clipboard image too large"); }
    let format = match mime { "image/png" => ImageFormat::Png, "image/jpeg" => ImageFormat::Jpeg, _ => bail!("unsupported image type") };
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION); limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let (width, height) = ImageReader::with_format(Cursor::new(data), format).into_dimensions()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS { bail!("clipboard image dimensions exceed limit"); }
    reader.decode().context("invalid clipboard image")?;
    Ok((width, height))
}

/// Decode a bounded thumbnail in memory; clipboard images never enter a preview cache.
pub fn thumbnail(data: &[u8], mime: &str, size: u32) -> Result<(u32, u32, Vec<u8>)> {
    validate(data, mime)?;
    let format = match mime { "image/png" => ImageFormat::Png, "image/jpeg" => ImageFormat::Jpeg, _ => bail!("unsupported image type") };
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION); limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let bitmap = reader.decode()?.thumbnail(size.min(512).max(1), size.min(512).max(1)).into_rgba8();
    Ok((bitmap.width(), bitmap.height(), bitmap.into_raw()))
}

/// Recognized clipboard manager exclusion markers used by password managers.
pub fn history_excluded(types: &str) -> bool {
    types.lines().map(str::trim).any(|line| matches!(line,
        "x-kde-passwordManagerHint" | "application/x-kde-passwordManagerHint" |
        "application/x-keepassxc-secret" | "x-keepassxc-secret"))
}

/// Restore a validated image through the compositor's data-control protocol.
pub fn restore(data: Vec<u8>, mime: &str) -> Result<()> {
    validate(&data, mime)?;
    restore_bytes(data, mime)
}

/// Transfer bounded, already validated content to the Wayland clipboard.
///
/// `wl-clipboard-rs` speaks the compositor's data-control protocol directly, so it works on KDE (ext-data-control)
/// and does not depend on a `wl-copy` binary whose version varies by distribution. GNOME/Mutter exposes neither
/// protocol; the error is reported to the caller instead of silently pretending the copy succeeded.
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub fn restore_bytes(data: Vec<u8>, mime: &str) -> Result<()> {
    if data.len() > MAX_IMAGE_BYTES || !matches!(mime, "image/png" | "image/jpeg" | "text/uri-list") {
        bail!("unsupported clipboard content");
    }
    use wl_clipboard_rs::copy::{MimeType, Options, Source};
    Options::new()
        .copy(Source::Bytes(data.into()), MimeType::Specific(mime.to_owned()))
        .map_err(|error| anyhow::anyhow!("clipboard restore failed: {error}"))
}

/// Clipboard restore is a desktop capability; a headless build cannot own a Wayland selection.
#[cfg(not(feature = "desktop"))]
pub fn restore_bytes(_data: Vec<u8>, _mime: &str) -> Result<()> {
    bail!("clipboard restore requires the desktop feature")
}

/// The macOS clipboard adapter lands in Phase 3.
#[cfg(all(feature = "desktop", not(target_os = "linux")))]
pub fn restore_bytes(_data: Vec<u8>, _mime: &str) -> Result<()> {
    bail!("clipboard restore is unavailable on this platform; the macOS adapter lands in Phase 3")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    #[test]
    fn restore_rejects_unsupported_mime() {
        assert!(restore_bytes(b"not an image".to_vec(), "text/plain").is_err());
        assert!(restore_bytes(vec![0; MAX_IMAGE_BYTES + 1], "image/png").is_err());
    }

    #[test]
    fn secret_hints_are_detected_independently_of_other_mime_types() {
        assert!(!history_excluded("text/plain\nimage/png\n"));
        for hint in ["x-kde-passwordManagerHint", "application/x-kde-passwordManagerHint", "application/x-keepassxc-secret", "x-keepassxc-secret"] {
            assert!(history_excluded(&format!("text/plain\n{hint}\n")));
        }
        assert!(!history_excluded("text/plain\nx-kde-passwordManagerHint-extra\n"));
    }

    #[test]
    fn thumbnails_are_bounded_and_reject_invalid_data() {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8).unwrap();
        let (width, height, rgba) = thumbnail(&png, "image/png", 1).unwrap();
        assert_eq!((width, height, rgba.len()), (1, 1, 4));
        assert!(thumbnail(b"invalid", "image/png", 100).is_err());
    }

    #[test]
    fn validates_jpeg() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(&[0; 12], 2, 2, image::ExtendedColorType::Rgb8).unwrap();
        assert_eq!(validate(&jpeg, "image/jpeg").unwrap(), (2, 2));
    }
    #[test]
    fn validates_png_and_rejects_bad_or_oversized_inputs() {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8).unwrap();
        assert_eq!(validate(&png, "image/png").unwrap(), (2, 2));
        assert!(validate(&png, "image/jpeg").is_err());
        assert!(validate(&vec![0; MAX_IMAGE_BYTES + 1], "image/png").is_err());
        assert!(validate(&png, "image/svg+xml").is_err());
    }
}
