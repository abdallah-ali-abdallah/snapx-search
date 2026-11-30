//! Read metadata from original files without modifying them. Missing or malformed optional
//! metadata is omitted; filesystem errors are reported to the caller.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

use exif::{Context, In, Tag, Value};
use quick_xml::{events::Event, name::ResolveResult, NsReader, Reader};
use regex::Regex;
use serde_json::Value as Json;

const MAX_EXIF_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CONTAINER_PARTS: usize = 10_000;
const MAX_XML: u64 = 1024 * 1024;
const MAX_MEMBERS: usize = 10_000;

#[derive(Clone, Debug, Default)]
pub struct FileMetadata {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Stable, untranslated field names and displayable values. Absent fields are omitted.
    pub values: BTreeMap<String, String>,
}

fn put(values: &mut BTreeMap<String, String>, key: &str, value: impl AsRef<str>) {
    let value = value.as_ref().trim().trim_matches('\0').trim();
    if !value.is_empty() { values.entry(key.to_owned()).or_insert_with(|| value.to_owned()); }
}

/// Read common filesystem details and the optional metadata appropriate to `kind`.
/// Format readers are best effort: a missing helper, corrupt tag or unsupported file does
/// not hide the common metadata. GPS is published only as a valid coordinate pair.
pub fn read(path: &Path, kind: &str) -> anyhow::Result<FileMetadata> {
    let stat = std::fs::metadata(path)?;
    let mut result = FileMetadata::default();
    put(&mut result.values, "size", stat.len().to_string());
    if let Ok(modified) = stat.modified() {
        let modified: chrono::DateTime<chrono::Local> = modified.into();
        put(&mut result.values, "modified", modified.format("%Y-%m-%d %H:%M").to_string());
    }
    if !stat.is_file() { return Ok(result); }
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(kind, "image" | "screenshot") || matches!(ext.as_str(), "jpg" | "jpeg" | "tif" | "tiff" | "heic" | "heif" | "png" | "webp") {
        image_metadata(path, &mut result);
    } else if matches!(kind, "video" | "audio") {
        media_metadata(path, &mut result);
    } else if kind == "pdf" || ext == "pdf" {
        pdf_metadata(path, &mut result.values);
        if let Some((lat, lon)) = pdf_location(path) { result.latitude = Some(lat); result.longitude = Some(lon); }
    } else if matches!(ext.as_str(), "docx" | "docm" | "dotx" | "dotm" | "xlsx" | "xlsm" | "xltx" | "xltm" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "odt" | "ott" | "ods" | "ots" | "odp" | "otp" | "epub" | "kepub") {
        archive_metadata(path, &ext, &mut result);
    }
    Ok(result)
}

fn exif_text(exif: &exif::Exif, tag: Tag) -> Option<String> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let text = match &field.value {
        Value::Ascii(values) => String::from_utf8_lossy(values.first()?).trim().trim_matches('\0').trim().to_owned(),
        _ => field.display_value().with_unit(exif).to_string(),
    };
    (!text.is_empty()).then_some(text)
}

fn exif_coordinate(exif: &exif::Exif, tag: Tag, reference: Tag, positive: &str, negative: &str, limit: f64) -> Option<f64> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let Value::Rational(parts) = &field.value else { return None };
    if parts.len() != 3 || parts.iter().any(|r| r.denom == 0) { return None; }
    let value = |i: usize| parts[i].num as f64 / parts[i].denom as f64;
    signed_coordinate([value(0), value(1), value(2)], &exif_text(exif, reference)?, positive, negative, limit)
}

fn signed_coordinate([degrees, minutes, seconds]: [f64; 3], reference: &str, positive: &str, negative: &str, limit: f64) -> Option<f64> {
    if !degrees.is_finite() || !minutes.is_finite() || !seconds.is_finite() || degrees < 0.0
        || !(0.0..60.0).contains(&minutes) || !(0.0..60.0).contains(&seconds) { return None; }
    let degrees = degrees + minutes / 60.0 + seconds / 3600.0;
    if !degrees.is_finite() || degrees > limit { return None; }
    if reference.eq_ignore_ascii_case(positive) { Some(degrees) }
    else if reference.eq_ignore_ascii_case(negative) { Some(-degrees) }
    else { None }
}

/// Limit the HEIF parser's actual reads, not the file offsets it is allowed to seek to.
struct ReadBudget<R> { inner: R, remaining: u64 }
impl<R: Read> Read for ReadBudget<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() { return Ok(0); }
        if self.remaining == 0 { return Err(io::Error::other("EXIF read budget exceeded")); }
        let limit = bytes.len().min(self.remaining as usize);
        let read = self.inner.read(&mut bytes[..limit])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}
impl<R: Seek> Seek for ReadBudget<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> { self.inner.seek(from) }
}

fn skip(file: &mut File, amount: u64, end: u64) -> Option<()> {
    let next = file.stream_position().ok()?.checked_add(amount)?;
    if next > end { return None; }
    file.seek(SeekFrom::Start(next)).ok()?;
    Some(())
}
fn payload(file: &mut File, len: u64, end: u64) -> Option<Vec<u8>> {
    if len > MAX_EXIF_BYTES || file.stream_position().ok()?.checked_add(len)? > end { return None; }
    let mut data = vec![0; len as usize];
    file.read_exact(&mut data).ok()?;
    Some(data)
}

// Some otherwise usable files have a nonzero next pointer in a GPS/EXIF IFD.
// Recover only that parser warning; coordinate fields are still validated independently.
fn usable_exif(result: Result<exif::Exif, exif::Error>) -> Option<exif::Exif> {
    match result {
        Ok(exif) => Some(exif),
        Err(exif::Error::PartialResult(partial)) => {
            let (exif, errors) = partial.into_inner();
            errors.iter().all(|error| matches!(error, exif::Error::InvalidFormat("Unexpected next IFD"))).then_some(exif)
        }
        Err(_) => None,
    }
}

/// Seek past image data while bounding EXIF payloads and container traversal.
/// TIFF is offset-based, so only its bounded prefix is read. HEIF's parser seeks
/// to metadata extents through a read-budget wrapper.
fn read_exif(path: &Path) -> Option<exif::Exif> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut header = [0u8; 12];
    let count = file.read(&mut header).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let raw = if header[..count].starts_with(b"II\x2a\0") || header[..count].starts_with(b"MM\0\x2a") {
        let mut data = Vec::new();
        file.take(MAX_EXIF_BYTES).read_to_end(&mut data).ok()?;
        data
    } else if header[..count].starts_with(b"\xff\xd8") {
        file.seek(SeekFrom::Start(2)).ok()?;
        let mut found = None;
        for _ in 0..MAX_CONTAINER_PARTS {
            let mut marker = [0u8; 2];
            file.read_exact(&mut marker).ok()?;
            if marker[0] != 0xff { return None; }
            while marker[1] == 0xff { file.read_exact(&mut marker[1..]).ok()?; }
            if matches!(marker[1], 0xd9 | 0xda | 0x00) { break; }
            if matches!(marker[1], 0x01 | 0xd0..=0xd8) { continue; }
            let mut length = [0; 2];
            file.read_exact(&mut length).ok()?;
            let len = u16::from_be_bytes(length).checked_sub(2)? as u64;
            if marker[1] == 0xe1 {
                let mut data = payload(&mut file, len, size)?;
                if data.starts_with(b"Exif\0\0") { data.drain(..6); found = Some(data); break; }
            } else { skip(&mut file, len, size)?; }
        }
        found?
    } else if header[..count].starts_with(b"\x89PNG\r\n\x1a\n") {
        file.seek(SeekFrom::Start(8)).ok()?;
        let mut found = None;
        for _ in 0..MAX_CONTAINER_PARTS {
            let mut chunk = [0; 8]; file.read_exact(&mut chunk).ok()?;
            let len = u32::from_be_bytes(chunk[..4].try_into().ok()?) as u64;
            if &chunk[4..] == b"eXIf" { found = payload(&mut file, len, size); break; }
            if &chunk[4..] == b"IEND" { break; }
            skip(&mut file, len.checked_add(4)?, size)?;
        }
        found?
    } else if count == 12 && &header[..4] == b"RIFF" && &header[8..] == b"WEBP" {
        let end = u64::from(u32::from_le_bytes(header[4..8].try_into().ok()?)).checked_add(8)?;
        if end > size || end < 12 { return None; }
        file.seek(SeekFrom::Start(12)).ok()?;
        let mut found = None;
        for _ in 0..MAX_CONTAINER_PARTS {
            if file.stream_position().ok()? == end { break; }
            let mut chunk = [0; 8]; file.read_exact(&mut chunk).ok()?;
            let len = u32::from_le_bytes(chunk[4..].try_into().ok()?) as u64;
            if &chunk[..4] == b"EXIF" {
                let mut data = payload(&mut file, len, end)?;
                if data.starts_with(b"Exif\0\0") { data.drain(..6); }
                found = Some(data);
                break;
            }
            skip(&mut file, len.checked_add(len % 2)?, end)?;
        }
        found?
    } else {
        let budget = ReadBudget { inner: file, remaining: MAX_EXIF_BYTES };
        return usable_exif(exif::Reader::new().continue_on_error(true).read_from_container(&mut BufReader::new(budget)));
    };
    usable_exif(exif::Reader::new().continue_on_error(true).read_raw(raw))
}

fn tiff_u16(bytes: &[u8], little: bool) -> u16 {
    let bytes = [bytes[0], bytes[1]];
    if little { u16::from_le_bytes(bytes) } else { u16::from_be_bytes(bytes) }
}
fn tiff_u32(bytes: &[u8], little: bool) -> u32 {
    let bytes = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) }
}
fn tiff_directory(file: &mut File, offset: u32, little: bool) -> Option<Vec<[u8; 12]>> {
    file.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    let mut count = [0; 2];
    file.read_exact(&mut count).ok()?;
    let count = usize::from(tiff_u16(&count, little));
    if count > 4096 { return None; }
    let mut entries = vec![[0; 12]; count];
    for entry in &mut entries { file.read_exact(entry).ok()?; }
    Some(entries)
}
fn tiff_coordinate(file: &mut File, entries: &[[u8; 12]], little: bool, coordinate: u16, reference: u16, positive: &str, negative: &str, limit: f64) -> Option<f64> {
    let field = entries.iter().find(|entry| tiff_u16(*entry, little) == coordinate)?;
    let direction = entries.iter().find(|entry| tiff_u16(*entry, little) == reference)?;
    if tiff_u16(&field[2..], little) != 5 || tiff_u32(&field[4..], little) != 3
        || tiff_u16(&direction[2..], little) != 2 { return None; }
    let count = tiff_u32(&direction[4..], little) as usize;
    if !(1..=4).contains(&count) { return None; }
    let direction = std::str::from_utf8(&direction[8..8 + count]).ok()?.trim_matches('\0').trim();
    file.seek(SeekFrom::Start(u64::from(tiff_u32(&field[8..], little)))).ok()?;
    let mut raw = [0; 24];
    file.read_exact(&mut raw).ok()?;
    let mut parts = [0.0; 3];
    for (index, part) in parts.iter_mut().enumerate() {
        let offset = index * 8;
        let numerator = tiff_u32(&raw[offset..], little);
        let denominator = tiff_u32(&raw[offset + 4..], little);
        if denominator == 0 { return None; }
        *part = f64::from(numerator) / f64::from(denominator);
    }
    signed_coordinate(parts, direction, positive, negative, limit)
}

/// TIFF image data may precede or be interleaved with IFDs. Read only the two
/// directories and GPS values by offset rather than streaming pixel data.
fn tiff_location(file: &mut File, header: &[u8; 8]) -> Option<(f64, f64)> {
    let little = &header[..4] == b"II\x2a\0";
    if !little && &header[..4] != b"MM\0\x2a" { return None; }
    let root = tiff_directory(file, tiff_u32(&header[4..], little), little)?;
    let gps = root.iter().find(|entry| tiff_u16(*entry, little) == 0x8825)?;
    if tiff_u16(&gps[2..], little) != 4 || tiff_u32(&gps[4..], little) != 1 { return None; }
    let entries = tiff_directory(file, tiff_u32(&gps[8..], little), little)?;
    let lat = tiff_coordinate(file, &entries, little, 2, 1, "N", "S", 90.0)?;
    let lon = tiff_coordinate(file, &entries, little, 4, 3, "E", "W", 180.0)?;
    Some((lat, lon))
}

/// GPS-only read for indexing. Photo metadata is parsed in process without
/// image decoding or external helpers; video coordinates use bounded ffprobe.
pub fn read_location(path: &Path, kind: &str) -> anyhow::Result<(Option<f64>, Option<f64>)> {
    let stat = std::fs::metadata(path)?;
    if !stat.is_file() { return Ok((None, None)); }
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(kind, "image" | "screenshot") || matches!(ext.as_str(), "jpg" | "jpeg" | "tif" | "tiff" | "heic" | "heif" | "png" | "webp") {
        let mut file = File::open(path)?;
        let mut header = [0; 8];
        let count = file.read(&mut header)?;
        let pair = if count == 8 && (header.starts_with(b"II\x2a\0") || header.starts_with(b"MM\0\x2a")) {
            tiff_location(&mut file, &header)
        } else {
            read_exif(path).and_then(|exif| {
                exif_coordinate(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "N", "S", 90.0)
                    .zip(exif_coordinate(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "E", "W", 180.0))
            })
        };
        Ok(pair.map_or((None, None), |(lat, lon)| (Some(lat), Some(lon))))
    } else if matches!(kind, "video" | "audio") {
        let mut metadata = FileMetadata::default();
        media_metadata(path, &mut metadata);
        Ok((metadata.latitude, metadata.longitude))
    } else {
        Ok((None, None))
    }
}

fn image_metadata(path: &Path, result: &mut FileMetadata) {
    if let Ok((width, height)) = image::image_dimensions(path) {
        put(&mut result.values, "dimensions", format!("{width} × {height}"));
    }
    if let Some(exif) = read_exif(path) {
        if !result.values.contains_key("dimensions") {
            let integer = |tag| exif.get_field(tag, In::PRIMARY).and_then(|field| field.value.get_uint(0)).filter(|n| *n > 0);
            let dimensions = integer(Tag(Context::Exif, 0xa002)).zip(integer(Tag(Context::Exif, 0xa003)))
                .or_else(|| integer(Tag(Context::Tiff, 0x0100)).zip(integer(Tag(Context::Tiff, 0x0101))));
            if let Some((width, height)) = dimensions { put(&mut result.values, "dimensions", format!("{width} × {height}")); }
        }
        for (key, tag) in [
            ("camera_make", Tag(Context::Tiff, 0x010f)), ("camera_model", Tag(Context::Tiff, 0x0110)),
            ("lens", Tag(Context::Exif, 0xa434)), ("exposure", Tag(Context::Exif, 0x829a)),
            ("aperture", Tag(Context::Exif, 0x829d)), ("iso", Tag(Context::Exif, 0x8827)),
            ("focal_length", Tag(Context::Exif, 0x920a)),
        ] {
            if let Some(value) = exif_text(&exif, tag) { put(&mut result.values, key, value); }
        }
        let original = exif_text(&exif, Tag(Context::Exif, 0x9003));
        let digitized = exif_text(&exif, Tag(Context::Exif, 0x9004));
        let (date, offset_tag) = if let Some(date) = original { (Some(date), 0x9011) } else { (digitized, 0x9012) };
        if let Some(date) = date {
            put(&mut result.values, "captured", &date);
            if let Some(offset) = exif_text(&exif, Tag(Context::Exif, offset_tag)).filter(|s| valid_offset(s)) {
                put(&mut result.values, "capture_offset", offset);
            }
        }
        let lat = exif_coordinate(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "N", "S", 90.0);
        let lon = exif_coordinate(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "E", "W", 180.0);
        if let (Some(lat), Some(lon)) = (lat, lon) { result.latitude = Some(lat); result.longitude = Some(lon); }
    }
    // TIFF GPS IFDs can be outside the bounded metadata prefix.
    if result.latitude.is_none() {
        if let Ok(mut file) = File::open(path) {
            let mut header = [0; 8];
            if file.read_exact(&mut header).is_ok() {
                if let Some((lat, lon)) = tiff_location(&mut file, &header) {
                    result.latitude = Some(lat);
                    result.longitude = Some(lon);
                }
            }
        }
    }
}

fn valid_offset(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 6 && matches!(bytes[0], b'+' | b'-') && bytes[3] == b':'
        && bytes[1..3].iter().all(u8::is_ascii_digit) && bytes[4..6].iter().all(u8::is_ascii_digit)
        && s[1..3].parse::<u8>().is_ok_and(|n| n <= 23) && s[4..6].parse::<u8>().is_ok_and(|n| n < 60)
}

fn iso6709(value: &str) -> Option<(f64, f64)> {
    static LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([+-]\d{2}(?:\.\d+)?)([+-]\d{3}(?:\.\d+)?)(?:[+-]\d+(?:\.\d+)?)?/$").unwrap());
    let parts = LOCATION.captures(value.trim())?;
    let lat = parts.get(1)?.as_str().parse::<f64>().ok()?;
    let lon = parts.get(2)?.as_str().parse::<f64>().ok()?;
    (lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

fn json_text(value: &Json) -> Option<String> {
    match value { Json::String(s) if !s.trim().is_empty() => Some(s.clone()), Json::Number(n) => Some(n.to_string()), _ => None }
}
fn tag<'a>(tags: &'a Json, names: &[&str]) -> Option<&'a str> {
    let tags = tags.as_object()?;
    names.iter().find_map(|name| tags.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).and_then(|(_, value)| value.as_str()).filter(|s| !s.trim().is_empty()))
}
fn media_metadata(path: &Path, result: &mut FileMetadata) {
    let Some(path) = path.to_str() else { return };
    let Ok(output) = crate::comic::bounded_command("ffprobe", &["-v", "error", "-show_entries", "format=duration:format_tags:stream=codec_type,codec_name,width,height,avg_frame_rate:stream_tags:stream_disposition=attached_pic", "-of", "json", path], 2 * 1024 * 1024) else { return };
    let Ok(json) = serde_json::from_slice::<Json>(&output) else { return };
    if let Some(duration) = json.pointer("/format/duration").and_then(json_text).and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0) {
        put(&mut result.values, "duration", format!("{duration:.2}"));
    }
    let mut all_tags = Vec::new();
    if let Some(tags) = json.pointer("/format/tags") { all_tags.push(tags); }
    if let Some(streams) = json.get("streams").and_then(Json::as_array) {
        for stream in streams {
            if let Some(tags) = stream.get("tags") { all_tags.push(tags); }
            match stream.get("codec_type").and_then(Json::as_str) {
                Some("video") if stream.pointer("/disposition/attached_pic").and_then(Json::as_i64) != Some(1) => {
                    if let Some(codec) = stream.get("codec_name").and_then(json_text) { put(&mut result.values, "video_codec", codec); }
                    if let Some((w, h)) = stream.get("width").and_then(Json::as_u64).filter(|n| *n > 0).zip(stream.get("height").and_then(Json::as_u64).filter(|n| *n > 0)) { put(&mut result.values, "dimensions", format!("{w} × {h}")); }
                    if let Some(rate) = stream.get("avg_frame_rate").and_then(Json::as_str).and_then(|s| s.split_once('/')).and_then(|(a,b)| Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?))).filter(|(a,b)| a.is_finite() && b.is_finite() && *a > 0.0 && *b > 0.0).map(|(a,b)| a/b).filter(|n| n.is_finite()) { put(&mut result.values, "frame_rate", format!("{rate:.2}")); }
                },
                Some("audio") => if let Some(codec) = stream.get("codec_name").and_then(json_text) { put(&mut result.values, "audio_codec", codec); },
                _ => {}
            }
        }
    }
    for tags in all_tags {
        if let Some(value) = tag(tags, &["creation_time", "date", "com.apple.quicktime.creationdate"]) { put(&mut result.values, "captured", value); }
        if result.latitude.is_none() {
            if let Some((lat, lon)) = tag(tags, &["location", "location-eng", "com.apple.quicktime.location.ISO6709"]).and_then(iso6709) { result.latitude = Some(lat); result.longitude = Some(lon); }
        }
    }
}

fn pdf_metadata(path: &Path, values: &mut BTreeMap<String, String>) {
    let Some(path) = path.to_str() else { return };
    let Ok(output) = crate::comic::bounded_command("pdfinfo", &[path], 1024 * 1024) else { return };
    for line in String::from_utf8_lossy(&output).lines() {
        if let Some((name, value)) = line.split_once(':') {
            let key = match name.trim() { "Title" => "title", "Author" => "author", "Subject" => "subject", "Creator" => "creator", "Producer" => "producer", "CreationDate" => "created", "ModDate" => "document_modified", "Pages" if value.trim().parse::<u32>().is_ok_and(|n| n > 0) => "pages", _ => continue };
            put(values, key, value);
        }
    }
}

fn pdf_location(path: &Path) -> Option<(f64, f64)> {
    let output = crate::comic::bounded_command("pdfinfo", &["-meta", path.to_str()?], MAX_XML).ok()?;
    xmp_location(&output)
}

/// XMP EXIF coordinates are decimal degrees or comma-separated degrees/minutes[/seconds],
/// optionally followed by a hemisphere. Reject conflicting signs and invalid components.
fn xmp_coordinate(value: &str, positive: char, negative: char, limit: f64) -> Option<f64> {
    let mut value = value.trim();
    let hemisphere = match value.chars().last() {
        Some(c) if c.eq_ignore_ascii_case(&positive) || c.eq_ignore_ascii_case(&negative) => {
            value = value[..value.len() - c.len_utf8()].trim_end();
            Some(c.to_ascii_uppercase())
        },
        _ => None,
    };
    let sign = match value.as_bytes().first() {
        Some(b'+') => { value = &value[1..]; Some(false) },
        Some(b'-') => { value = &value[1..]; Some(true) },
        _ => None,
    };
    let is_negative = hemisphere.map_or(sign.unwrap_or(false), |h| h == negative);
    if sign.is_some_and(|s| hemisphere.is_some() && s != is_negative) { return None; }
    let mut parts = [0.0; 3];
    let mut count = 0;
    for part in value.split(',') {
        if count == 3 { return None; }
        let part = part.trim();
        if part.is_empty() || !part.bytes().any(|b| b.is_ascii_digit())
            || part.bytes().any(|b| !b.is_ascii_digit() && b != b'.')
            || part.bytes().filter(|&b| b == b'.').count() > 1 { return None; }
        if count == 0 && value.contains(',') && part.contains('.') { return None; }
        if count == 1 && value.matches(',').count() == 2 && part.contains('.') { return None; }
        parts[count] = part.parse::<f64>().ok()?;
        count += 1;
    }
    let reference = if is_negative { "-" } else { "+" };
    signed_coordinate(parts, reference, "+", "-", limit)
}

/// Accept only EXIF properties of the document's XMP RDF subject, never image members
/// or coordinates appearing in document content. A complete XML document and pair are required.
fn xmp_location(xml: &[u8]) -> Option<(f64, f64)> {
    const RDF: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    const EXIF: &[u8] = b"http://ns.adobe.com/exif/1.0/";
    if xml.len() as u64 > MAX_XML { return None; }
    let mut reader = NsReader::from_reader(xml);
    let mut depth = 0usize;
    let mut roots = 0usize;
    let mut rdf_depth = None;
    let mut description_depth = None;
    let mut capture: Option<(usize, usize, String)> = None;
    let mut fields: [Option<String>; 2] = [None, None];
    for _ in 0..100_000 {
        let (namespace, event) = reader.read_resolved_event().ok()?;
        if matches!(namespace, ResolveResult::Unknown(_)) { return None; }
        let is_rdf = matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == RDF);
        let is_exif = matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == EXIF);
        match event {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(event, Event::Empty(_));
                let element = match event { Event::Start(e) | Event::Empty(e) => e, _ => unreachable!() };
                let here = depth + 1;
                if here > 128 || capture.is_some() { return None; }
                if depth == 0 { roots += 1; if roots > 1 { return None; } }
                for attr in element.attributes() {
                    let attr = attr.ok()?;
                    if matches!(reader.resolver().resolve_attribute(attr.key).0, ResolveResult::Unknown(_)) { return None; }
                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
                }
                let local = element.local_name();
                if is_rdf && local.as_ref() == b"RDF" && rdf_depth.is_none() && !empty {
                    rdf_depth = Some(here);
                } else if is_rdf && local.as_ref() == b"Description" && rdf_depth == Some(depth) {
                    let mut document_subject = true;
                    let mut description_fields: [Option<String>; 2] = [None, None];
                    for attr in element.attributes() {
                        let attr = attr.ok()?;
                        let (ns, name) = reader.resolver().resolve_attribute(attr.key);
                        let is_rdf_attr = matches!(ns, ResolveResult::Bound(ns) if ns.as_ref() == RDF);
                        let is_exif_attr = matches!(ns, ResolveResult::Bound(ns) if ns.as_ref() == EXIF);
                        let index = if is_exif_attr { match name.as_ref() {
                            b"GPSLatitude" => Some(0), b"GPSLongitude" => Some(1), _ => None,
                        } } else { None };
                        if is_rdf_attr && name.as_ref() == b"about" {
                            document_subject &= attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.is_empty();
                        } else if is_rdf_attr && (name.as_ref() == b"nodeID" || name.as_ref() == b"ID") {
                            document_subject = false;
                        }
                        if let Some(index) = index {
                            if description_fields[index].is_some() { return None; }
                            description_fields[index] = Some(attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned());
                        }
                    }
                    if document_subject {
                        for (index, value) in description_fields.into_iter().enumerate() {
                            if value.is_some() {
                                if fields[index].is_some() { return None; }
                                fields[index] = value;
                            }
                        }
                        if !empty { description_depth = Some(here); }
                    }
                } else if is_exif && description_depth == Some(depth) {
                    let index = match local.as_ref() {
                        b"GPSLatitude" => Some(0), b"GPSLongitude" => Some(1), _ => None,
                    };
                    if let Some(index) = index {
                        if fields[index].is_some() || empty { return None; }
                        capture = Some((here, index, String::new()));
                    }
                }
                if !empty { depth = here; }
            },
            Event::Text(e) => {
                let text = e.decode().ok()?;
                if let Some((_, _, value)) = &mut capture { value.push_str(&text); }
                else if depth == 0 && !text.trim().is_empty() { return None; }
            },
            Event::CData(e) => {
                if let Some((_, _, value)) = &mut capture { value.push_str(&e.decode().ok()?); }
                else if depth == 0 { return None; }
            },
            Event::GeneralRef(e) => {
                let name = e.decode().ok()?;
                let reference = format!("&{name};");
                let value = quick_xml::escape::unescape(&reference).ok()?;
                if let Some((_, _, text)) = &mut capture { text.push_str(&value); }
                else if depth == 0 { return None; }
            },
            Event::End(_) => {
                if capture.as_ref().is_some_and(|(d, _, _)| *d == depth) {
                    let (_, index, value) = capture.take()?;
                    fields[index] = Some(value);
                }
                if description_depth == Some(depth) { description_depth = None; }
                if rdf_depth == Some(depth) { rdf_depth = None; }
                depth = depth.checked_sub(1)?;
            },
            Event::DocType(_) => return None,
            Event::Eof => {
                if depth != 0 || roots != 1 { return None; }
                return Some((xmp_coordinate(fields[0].as_deref()?, 'N', 'S', 90.0)?,
                             xmp_coordinate(fields[1].as_deref()?, 'E', 'W', 180.0)?));
            },
            _ => {}
        }
    }
    None
}

fn member(zip: &mut zip::ZipArchive<File>, name: &str) -> Option<Vec<u8>> {
    if name.starts_with('/') || name.contains('\\') || name.split('/').any(|s| s == "..") { return None; }
    let options = zip::read::ZipReadOptions::new().enforce_header_consistency(true);
    let mut file = zip.by_name_with_options(name, options).ok()?;
    if file.encrypted() || file.size() > MAX_XML { return None; }
    let mut out = Vec::new();
    file.by_ref().take(MAX_XML + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_XML).then_some(out)
}

fn archive_metadata(path: &Path, ext: &str, result: &mut FileMetadata) {
    let Ok(file) = File::open(path) else { return };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return };
    if zip.len() > MAX_MEMBERS || zip.has_duplicate_names() { return; }
    if matches!(ext, "epub" | "kepub") {
        if let Some(container) = member(&mut zip, "META-INF/container.xml") {
            if let Some(package) = epub_package(&container) {
                if let Some(xml) = member(&mut zip, &package) { metadata_xml(&xml, &mut result.values, XmlMetadata::Epub); }
            }
        }
    } else if matches!(ext, "odt" | "ott" | "ods" | "ots" | "odp" | "otp") {
        if let Some(xml) = member(&mut zip, "meta.xml") {
            metadata_xml(&xml, &mut result.values, XmlMetadata::Odf);
            if let Some((lat, lon)) = xmp_location(&xml) { result.latitude = Some(lat); result.longitude = Some(lon); }
        }
    } else {
        for name in ["docProps/core.xml", "docProps/app.xml"] {
            if let Some(xml) = member(&mut zip, name) {
                metadata_xml(&xml, &mut result.values, XmlMetadata::Office);
                if result.latitude.is_none() {
                    if let Some((lat, lon)) = xmp_location(&xml) { result.latitude = Some(lat); result.longitude = Some(lon); }
                }
            }
        }
    }
}

fn epub_package(xml: &[u8]) -> Option<String> {
    let mut reader = Reader::from_reader(xml);
    for _ in 0..100_000 {
        match reader.read_event().ok()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"rootfile" => {
                for attr in e.attributes() {
                    let attr = attr.ok()?;
                    if attr.key.as_ref() == b"full-path" { return attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|s| s.into_owned()); }
                }
            },
            Event::DocType(_) | Event::Eof => return None,
            _ => {}
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum XmlMetadata { Epub, Odf, Office }

fn metadata_xml(xml: &[u8], values: &mut BTreeMap<String, String>, format: XmlMetadata) {
    let mut reader = Reader::from_reader(xml);
    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut capture: Option<(usize, &'static str, String)> = None;
    let mut found = BTreeMap::new();
    for _ in 0..100_000 {
        let Ok(event) = reader.read_event() else { return };
        match event {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(event, Event::Empty(_));
                let e = match event { Event::Start(e) | Event::Empty(e) => e, _ => unreachable!() };
                let name = e.local_name().as_ref().to_vec();
                let in_metadata = format != XmlMetadata::Epub || stack.iter().any(|s| s == b"metadata");
                let key = if in_metadata { match name.as_slice() {
                    b"title" => Some("title"), b"creator" if format == XmlMetadata::Odf => Some("last_editor"),
                    b"creator" | b"initial-creator" => Some("author"),
                    b"description" | b"subject" => Some("subject"), b"creation-date" | b"created" => Some("created"),
                    b"date" if format == XmlMetadata::Epub => Some("date"),
                    b"date" | b"modified" => Some("document_modified"), b"language" => Some("language"),
                    b"publisher" => Some("publisher"), b"Pages" => Some("pages"), _ => None,
                } } else { None };
                if in_metadata && name == b"document-statistic" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"page-count" {
                            if let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                                if value.parse::<u32>().is_ok_and(|n| n > 0) { put(&mut found, "pages", value); }
                            }
                        }
                    }
                }
                if !empty {
                    stack.push(name);
                    if stack.len() > 128 { return; }
                    if capture.is_none() { if let Some(key) = key { capture = Some((stack.len(), key, String::new())); } }
                }
            },
            Event::Text(e) => if let Some((_, _, text)) = &mut capture { if let Ok(s) = e.decode() { text.push_str(&s); } else { return; } },
            Event::CData(e) => if let Some((_, _, text)) = &mut capture { if let Ok(s) = e.decode() { text.push_str(&s); } else { return; } },
            Event::GeneralRef(e) => if let Some((_, _, text)) = &mut capture {
                let Ok(name) = e.decode() else { return };
                let reference = format!("&{name};");
                let Ok(value) = quick_xml::escape::unescape(&reference) else { return };
                text.push_str(&value);
            },
            Event::End(_) => {
                if capture.as_ref().is_some_and(|(depth, _, _)| *depth == stack.len()) {
                    let (_, key, text) = capture.take().unwrap();
                    if key != "pages" || text.trim().parse::<u32>().is_ok_and(|n| n > 0) { put(&mut found, key, text); }
                }
                if stack.pop().is_none() { return; }
            },
            Event::DocType(_) => return,
            Event::Eof => { if stack.is_empty() { for (key, value) in found { put(values, &key, value); } } return; },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso6709_requires_signed_in_range_decimal_coordinate_pairs() {
        assert_eq!(iso6709("+30.5000+031.2500/"), Some((30.5, 31.25)));
        assert_eq!(iso6709("-33.8650+151.2090+12.0/"), Some((-33.865, 151.209)));
        for invalid in ["+91.0000+031.2500/", "+30.0000-181.0000/", "30.0,31.0", "+30.0+031.0", "+30.0-031.0garbage/"] {
            assert_eq!(iso6709(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn offsets_require_actual_numeric_timezone_offsets() {
        assert!(valid_offset("+02:30"));
        assert!(valid_offset("-05:00"));
        for invalid in ["UTC", "+24:00", "+02:60", "+2:00", "0200", "Z"] {
            assert!(!valid_offset(invalid), "{invalid}");
        }
    }
}
