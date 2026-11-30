//! Text from documents: txt and md as they are, HTML without its tags, docx and odt from their zipped XML, slide decks
//! (pptx) a slide at a time with their speaker notes, spreadsheets (xlsx) a row at a time under their column headers,
//! and other common office formats via an isolated LibreOffice conversion,
//! RTF read here, old Word files through catdoc or antiword; and the text cut into overlapping chunks for the model.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::rules;
use crate::tools::{self, ExtractError, Result};

pub fn text_of(path: &Path) -> Result<String> {
    match rules::extension(path).as_str() {
        "docx" | "docm" | "dotx" | "dotm" => Ok(xml_text(&unzipped("word/document.xml", path)?, "w:p", "w:tab", "w:br", None)),
        "odt" | "ott" => Ok(xml_text(&unzipped("content.xml", path)?, "text:p|text:h", "text:tab", "text:line-break", Some("text:s"))),
        "rtf" => Ok(rtf(&std::fs::read(path).map_err(|e| ExtractError::Unreadable(e.to_string()))?)),
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => slides(path),
        "xlsx" | "xlsm" | "xltx" | "xltm" => spreadsheet(path),
        "odp" | "otp" | "sxi" | "sti" | "ppt" | "pps" | "pot" => converted_office(path, "pptx"),
        "ods" | "ots" | "sxc" | "stc" | "xls" | "xlt" | "xlsb" => converted_office(path, "xlsx"),
        "sxw" | "stw" | "dot" => converted_office(path, "docx"),
        "doc" => old_word(path),
        "html" | "htm" => Ok(plain_text_from_html(&read_text(path)?)),
        "fb2" | "fbz" => fictionbook(path),
        "mobi" | "azw" | "azw3" | "azw4" | "prc" | "chm" | "htmlz" | "txtz" | "lit" | "lrf" | "pdb" |
        "pml" | "rb" | "snb" | "tcr" | "cbc" => converted_book(path),
        "kfx" => Err(ExtractError::Unreadable("KFX is not supported; protected Kindle books cannot be read".into())),
        _ => read_text(path),
    }
}


/// FictionBook is XML; embedded binary illustrations are intentionally not treated as words.
fn fictionbook(path: &Path) -> Result<String> {
    const MAX_XML: u64 = 64 * 1024 * 1024;
    let bytes = if rules::extension(path) == "fbz" {
        let file = path.to_string_lossy();
        let listing = crate::comic::archive(&["-tf", &file], 1024 * 1024)?;
        let listing = String::from_utf8(listing).map_err(|_| ExtractError::Unreadable("FBZ contains invalid paths".into()))?;
        let entries: Vec<&str> = listing.lines().filter(|name| name.to_ascii_lowercase().ends_with(".fb2")).collect();
        if entries.len() != 1 {
            return Err(ExtractError::Unreadable("FBZ must contain exactly one FB2 book".into()));
        }
        let name = entries[0];
        if name.starts_with('/') || name.split('/').any(|part| part == ".." || part == ".")
            || name.bytes().any(|c| c < 32 || b"*?[]\\".contains(&c)) {
            return Err(ExtractError::Unreadable("FBZ has an unsafe member name".into()));
        }
        crate::comic::archive(&["-xOf", &file, "--", name], MAX_XML)?
    } else {
        let meta = std::fs::metadata(path).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        if meta.len() > MAX_XML { return Err(ExtractError::Unreadable("FB2 XML exceeds size limit".into())); }
        std::fs::read(path).map_err(|e| ExtractError::Unreadable(e.to_string()))?
    };
    let xml = decode_book_xml(&bytes)?;
    static BOOK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<(?:[a-z_][a-z0-9_.-]*:)?fictionbook\b").unwrap());
    static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(?:[a-z_][a-z0-9_.-]*:)?body\b[^>]*>(.*?)</(?:[a-z_][a-z0-9_.-]*:)?body\s*>").unwrap());
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(<|</)[a-zA-Z_][a-zA-Z0-9_.-]*:").unwrap());
    if !BOOK.is_match(&xml) { return Err(ExtractError::Unreadable("not a FictionBook XML document".into())); }
    let mut out = String::new();
    static BINARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(?:[a-z_][a-z0-9_.-]*:)?binary\b[^>]*>.*?</(?:[a-z_][a-z0-9_.-]*:)?binary\s*>").unwrap());
    for body in BODY.captures_iter(&xml) {
        let without_binary = BINARY.replace_all(&body[1], " ");
        let clean = PREFIX.replace_all(&without_binary, "$1");
        let part = xml_text(&clean, "p|subtitle|text-author|v", "__no_tab__", "empty-line", None);
        if !part.is_empty() { out.push_str(&part); out.push('\n'); }
    }
    if out.trim().is_empty() { return Err(ExtractError::Empty("FictionBook has no readable text".into())); }
    Ok(out.trim_end().to_string())
}

/// XML permits legacy declared encodings; do not silently index mangled text as valid UTF-8.
fn decode_book_xml(bytes: &[u8]) -> Result<String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little = bytes.starts_with(&[0xff, 0xfe]);
        let rest = &bytes[2..];
        if rest.len() % 2 != 0 { return Err(ExtractError::Unreadable("invalid UTF-16 FB2".into())); }
        let units: Vec<u16> = rest.chunks_exact(2).map(|p| if little { u16::from_le_bytes([p[0],p[1]]) } else { u16::from_be_bytes([p[0],p[1]]) }).collect();
        return String::from_utf16(&units).map_err(|_| ExtractError::Unreadable("invalid UTF-16 FB2".into()));
    }
    if let Ok(text) = std::str::from_utf8(bytes) { return Ok(text.trim_start_matches('\u{feff}').to_string()); }
    static ENCODING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)encoding\s*=\s*['\"]([a-z0-9._-]+)['\"]"#).unwrap());
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    let encoding = ENCODING.captures(&prefix).map(|m| m[1].to_owned())
        .ok_or_else(|| ExtractError::Unreadable("FB2 has non-UTF-8 text without a declared encoding".into()))?;
    let temporary = std::env::temp_dir().join(format!("snapx-fb2-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, bytes).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
    let result = tools::run("iconv", &["-f", encoding.as_str(), "-t", "UTF-8", &temporary.to_string_lossy()]);
    let _ = std::fs::remove_file(&temporary);
    let output = result?;
    if !output.ok() { return Err(ExtractError::Unreadable(format!("can't decode FB2 {encoding}: {}", output.complaint()))); }
    String::from_utf8(output.stdout).map_err(|_| ExtractError::Unreadable("invalid converted FB2 text".into()))
}

/// Calibre is optional. Keep the original filename in the index; conversion output is only temporary.
fn converted_book(path: &Path) -> Result<String> {
    let converter = crate::ocr::config().converter().ok_or_else(|| ExtractError::Unreadable(
        "this ebook needs Calibre's ebook-convert; install Calibre or set its path in OCR settings".into()))?;
    converted_book_with(path, &converter)
}

/// Calibre's EPUB conversion retains illustrations in formats whose text reader converts to plain text.
pub fn with_converted_book<T>(path: &Path, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let converter = crate::ocr::config().converter()
        .ok_or_else(|| ExtractError::Unreadable("this ebook needs Calibre's ebook-convert; install Calibre or set its path in OCR settings".into()))?;
    convert_book_with(path, &converter, "epub", read)
}

fn converted_book_with(path: &Path, converter: &Path) -> Result<String> {
    convert_book_with(path, converter, "txt", |output| {
        let text = read_text(output)?;
        if text.trim().is_empty() { return Err(ExtractError::Empty("ebook has no readable text".into())); }
        Ok(text)
    })
}

fn convert_book_with<T>(path: &Path, converter: &Path, format: &str, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let dir = std::env::temp_dir().join(format!("snapx-book-{}", uuid::Uuid::new_v4()));
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
    let output = dir.join(format!("book.{format}"));
    let converted = (|| -> Result<T> {
        let mut child = Command::new(converter).arg(path).arg(&output)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
            .map_err(|e| ExtractError::Unreadable(format!("cannot run ebook-convert: {e}")))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err(ExtractError::Unreadable("Calibre could not read this book; it may be protected, unsupported, or corrupt".into())),
                Ok(None) if started.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(100)),
                _ => { let _ = child.kill(); let _ = child.wait(); return Err(ExtractError::Unreadable("ebook conversion timed out or failed".into())); }
            }
        }
        let size = std::fs::metadata(&output).map_err(|e| ExtractError::Unreadable(format!("converted book missing: {e}")))?.len();
        if size > 64 * 1024 * 1024 { return Err(ExtractError::Unreadable("converted book exceeds size limit".into())); }
        read(&output)
    })();
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir_all(&dir);
    converted
}

/// Convert office formats that have no built-in reader using an isolated LibreOffice profile.
/// Index the original file; the converted copy and profile are discarded after extraction.
fn converted_office(path: &Path, format: &str) -> Result<String> {
    with_converted_office(path, format, |converted| text_of(converted))
}

/// Run extraction while the converted copy exists; both the copy and its profile are removed afterwards.
pub fn with_converted_office<T>(path: &Path, format: &str, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let executable = tools::path("libreoffice").or_else(|| tools::path("soffice"))
        .ok_or_else(|| ExtractError::Unreadable("this office format needs LibreOffice installed".into()))?;
    let dir = std::env::temp_dir().join(format!("snapx-office-{}", uuid::Uuid::new_v4()));
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
    let result = (|| -> Result<T> {
        let input = path.canonicalize().map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        let profile_dir = dir.join("profile");
        std::fs::create_dir_all(profile_dir.join("user")).map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        // Level 3 permits only macros from trusted locations; this fresh profile has none.
        std::fs::write(profile_dir.join("user/registrymodifications.xcu"), r#"<?xml version="1.0" encoding="UTF-8"?><oor:items xmlns:oor="http://openoffice.org/2001/registry"><item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop></item></oor:items>"#)
            .map_err(|e| ExtractError::Unreadable(e.to_string()))?;
        let profile = url::Url::from_directory_path(profile_dir)
            .map_err(|_| ExtractError::Unreadable("invalid LibreOffice profile path".into()))?;
        let mut child = Command::new(executable)
            .arg(format!("-env:UserInstallation={profile}"))
            .args(["--headless", "--convert-to", format, "--outdir"])
            .arg(&dir).arg(&input).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().map_err(|e| ExtractError::Unreadable(format!("cannot run LibreOffice: {e}")))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err(ExtractError::Unreadable("LibreOffice could not convert this file".into())),
                Ok(None) if started.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(100)),
                _ => { let _ = child.kill(); let _ = child.wait(); return Err(ExtractError::Unreadable("LibreOffice conversion timed out or failed".into())); }
            }
        }
        let mut output_name = input.file_stem().ok_or_else(|| ExtractError::Unreadable("invalid office filename".into()))?.to_os_string();
        output_name.push(format!(".{format}"));
        let output = dir.join(output_name);
        if !output.is_file() { return Err(ExtractError::Unreadable("LibreOffice could not convert this file; it may be protected or corrupt".into())); }
        if output.metadata().map_err(|e| ExtractError::Unreadable(e.to_string()))?.len() > 128 * 1024 * 1024 {
            return Err(ExtractError::Unreadable("converted office file exceeds size limit".into()));
        }
        read(&output)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// A text file in UTF-8 or UTF-16 (with its byte order mark), else Latin-1.
pub fn read_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|error| ExtractError::Unreadable(error.to_string()))?;
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Ok(String::from_utf8_lossy(rest).into_owned());
    }
    let utf16 = |rest: &[u8], little: bool| {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| if little { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok(utf16(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Ok(utf16(rest, false));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => Ok(error.into_bytes().iter().map(|byte| *byte as char).collect()),
    }
}

fn old_word(path: &Path) -> Result<String> {
    let file = path.to_string_lossy().into_owned();
    for (tool, arguments) in [("catdoc", vec!["-d", "utf-8", "-w", file.as_str()]), ("antiword", vec!["-w", "0", file.as_str()])] {
        if tools::path(tool).is_some() {
            let read = tools::run(tool, &arguments)?;
            if !read.ok() {
                return Err(ExtractError::Unreadable(format!("{tool}: {}", read.complaint())));
            }
            return Ok(read.text());
        }
    }
    Err(ExtractError::Unreadable("old Word files need catdoc or antiword".into()))
}

fn unzipped(member: &str, path: &Path) -> Result<String> {
    let read = tools::run("unzip", &["-p", &path.to_string_lossy(), member])?;
    if !read.ok() || read.stdout.is_empty() {
        return Err(ExtractError::Unreadable(format!("not a {} file", rules::extension(path))));
    }
    Ok(read.text())
}

/// A zipped document's members, as (name, bytes once unzipped).
pub fn zip_members(path: &Path) -> Result<Vec<(String, u64)>> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+\S+\s+\S+\s+(.+)$").unwrap());
    let read = tools::run("unzip", &["-l", &path.to_string_lossy()])?;
    if !read.ok() {
        return Err(ExtractError::Unreadable(format!("not a {} file", rules::extension(path))));
    }
    Ok(read
        .text()
        .lines()
        .filter_map(|line| LINE.captures(line))
        .filter_map(|found| Some((found[2].trim_end().to_string(), found[1].parse().ok()?)))
        .collect())
}

/// About how many characters of text a zipped document holds, from the size of the XML that has its words (the rest is
/// pictures and styles): for estimates, which can't go by the file's size.
pub fn zipped_text_size(path: &Path) -> Option<u64> {
    let text = |name: &str| match rules::extension(path).as_str() {
        "docx" | "docm" | "dotx" | "dotm" => name == "word/document.xml",
        "odt" | "ott" => name == "content.xml",
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => name.starts_with("ppt/slides/slide") || name.starts_with("ppt/notesSlides/notesSlide"),
        "xlsx" | "xlsm" | "xltx" | "xltm" => name == "xl/sharedStrings.xml" || name.starts_with("xl/worksheets/sheet"),
        _ => false,
    };
    let bytes: u64 = zip_members(path).ok()?.iter().filter(|(name, _)| text(name)).map(|(_, size)| size).sum();
    Some(bytes / 6) // the markup around each word is most of it
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let pattern = Regex::new(&format!(r#"\s{}="([^"]*)""#, regex::escape(name))).unwrap();
    pattern.captures(tag).map(|found| unescape(&found[1]))
}

fn unescape(text: &str) -> String {
    let mut text = text.to_string();
    for (entity, character) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'")] {
        text = text.replace(entity, character);
    }
    decode_numeric_entities(&text.replace("&amp;", "&"))
}

/// A part's relationships (`_rels/<part>.rels`): id → the member it points at.
fn relationships(path: &Path, part: &str) -> std::collections::HashMap<String, (String, String)> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Relationship\b[^>]*>").unwrap());
    let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
    let rels = if folder.is_empty() { format!("_rels/{name}.rels") } else { format!("{folder}/_rels/{name}.rels") };
    let Ok(xml) = unzipped(&rels, path) else { return Default::default() };
    TAG.find_iter(&xml)
        .filter_map(|tag| {
            let tag = tag.as_str();
            let target = attribute(tag, "Target")?;
            Some((attribute(tag, "Id")?, (resolve(folder, &target), attribute(tag, "Type").unwrap_or_default())))
        })
        .collect()
}

/// `target` relative to the folder `base` (or from the root, with a leading slash), with `..` taken out.
fn resolve(base: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') { Vec::new() } else { base.split('/').filter(|p| !p.is_empty()).collect() };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// The members named `prefix<n>.xml`, by n.
fn numbered(members: &[(String, u64)], prefix: &str) -> Vec<String> {
    let mut found: Vec<(u64, String)> = members
        .iter()
        .filter_map(|(name, _)| {
            let n = name.strip_prefix(prefix)?.strip_suffix(".xml")?.parse().ok()?;
            Some((n, name.clone()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

// MARK: Slides

/// A deck's slides in the order they're shown, each with its speaker notes: "Slide 3", its text a paragraph a line,
/// then "Notes: …".
fn slides(path: &Path) -> Result<String> {
    static SLIDE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<p:sldId\b[^>]*>").unwrap());
    static FIELDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<a:fld\b.*?</a:fld>").unwrap());
    let presentation = unzipped("ppt/presentation.xml", path)?;
    let rels = relationships(path, "ppt/presentation.xml");
    let mut order: Vec<String> = SLIDE_ID
        .find_iter(&presentation)
        .filter_map(|tag| attribute(tag.as_str(), "r:id"))
        .filter_map(|id| rels.get(&id).map(|(member, _)| member.clone()))
        .collect();
    if order.is_empty() {
        order = numbered(&zip_members(path)?, "ppt/slides/slide");
    }
    let mut out = String::new();
    for (index, member) in order.iter().enumerate() {
        let Ok(xml) = unzipped(member, path) else { continue };
        let text = xml_text(&xml, "a:p", "a:tab", "a:br", None);
        // The notes, without the slide number field their page carries.
        let notes = relationships(path, member)
            .into_values()
            .find(|(_, kind)| kind.ends_with("/notesSlide"))
            .and_then(|(notes, _)| unzipped(&notes, path).ok())
            .map(|xml| xml_text(&FIELDS.replace_all(&xml, ""), "a:p", "a:tab", "a:br", None))
            .unwrap_or_default();
        if text.is_empty() && notes.is_empty() {
            continue;
        }
        out += &format!("Slide {}\n", index + 1);
        if !text.is_empty() {
            out += &format!("{text}\n");
        }
        if !notes.is_empty() {
            out += &format!("Notes: {notes}\n");
        }
        out.push('\n');
    }
    Ok(out.trim_end().to_string())
}

// MARK: Spreadsheets

/// Text past this is left out: a sheet of a million rows is data, and the chunks would stop at the cap anyway.
const MAX_SHEET_TEXT: usize = 8_000_000;

/// A workbook's visible sheets: "Sheet: Name", then each row as "Header: value · Header: value" under the first row's
/// column headers (when the first row looks like headers), so a row reads as a sentence about one thing. Dates are
/// written as dates.
fn spreadsheet(path: &Path) -> Result<String> {
    static SHEET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<sheet\b[^>]*>").unwrap());
    static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<row\b[^>]*>(.*?)</row>").unwrap());
    static CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<c\b([^>]*?)(?:/>|>(.*?)</c>)").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<v>(.*?)</v>").unwrap());
    let workbook = unzipped("xl/workbook.xml", path)?;
    let rels = relationships(path, "xl/workbook.xml");
    let shared = shared_strings(path);
    let dates = date_styles(path);
    let mut out = String::new();
    for tag in SHEET.find_iter(&workbook) {
        let tag = tag.as_str();
        if attribute(tag, "state").is_some_and(|state| state != "visible") {
            continue;
        }
        let Some((member, _)) = attribute(tag, "r:id").and_then(|id| rels.get(&id).cloned()) else { continue };
        let Ok(xml) = unzipped(&member, path) else { continue };
        let mut rows: Vec<Vec<(usize, String)>> = Vec::new();
        for row in ROW.captures_iter(&xml) {
            let mut cells = Vec::new();
            for (position, cell) in CELL.captures_iter(&row[1]).enumerate() {
                let attributes = &cell[1];
                let body = cell.get(2).map_or("", |body| body.as_str());
                let column = attribute(attributes, "r").and_then(|place| column_of(&place)).unwrap_or(position);
                let raw = VALUE.captures(body).map(|value| unescape(&value[1]));
                let value = match attribute(attributes, "t").as_deref() {
                    Some("s") => raw.and_then(|index| index.parse::<usize>().ok()).and_then(|index| shared.get(index).cloned()),
                    Some("inlineStr") => Some(run_text(body)),
                    Some("b") => raw.map(|value| if value == "1" { "TRUE".into() } else { "FALSE".into() }),
                    Some("e") => None,
                    Some("str") => raw,
                    _ => raw.map(|value| {
                        let style = attribute(attributes, "s").and_then(|s| s.parse::<usize>().ok());
                        match (style.is_some_and(|style| dates.contains(&style)), value.parse::<f64>()) {
                            (true, Ok(serial)) => date(serial),
                            _ => value,
                        }
                    }),
                };
                if let Some(value) = value.map(|value| value.split_whitespace().collect::<Vec<_>>().join(" ")) {
                    if !value.is_empty() {
                        cells.push((column, value));
                    }
                }
            }
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
        if rows.is_empty() {
            continue;
        }
        let name = attribute(tag, "name").unwrap_or_default();
        out += &format!("Sheet: {name}\n");
        // Headers: a first row of words, not numbers.
        let first = &rows[0];
        let wordy = first.iter().filter(|(_, value)| value.parse::<f64>().is_err()).count();
        let headers: std::collections::HashMap<usize, String> =
            if rows.len() > 1 && wordy * 2 > first.len() { first.iter().cloned().collect() } else { Default::default() };
        let start = if headers.is_empty() { 0 } else { 1 };
        if !headers.is_empty() {
            out += &format!("Columns: {}\n", first.iter().map(|(_, value)| value.as_str()).collect::<Vec<_>>().join(" · "));
        }
        for row in &rows[start..] {
            let line: Vec<String> = row
                .iter()
                .map(|(column, value)| match headers.get(column) {
                    Some(header) => format!("{header}: {value}"),
                    None => value.clone(),
                })
                .collect();
            out += &line.join(" · ");
            out.push('\n');
            if out.len() > MAX_SHEET_TEXT {
                return Ok(out);
            }
        }
        out.push('\n');
    }
    Ok(out.trim_end().to_string())
}

/// The text of a cell's or a shared string's runs (`<t>`), without the phonetic guides some languages add.
fn run_text(xml: &str) -> String {
    static PHONETIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<rPh\b.*?</rPh>").unwrap());
    static TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<t\b[^>]*>(.*?)</t>").unwrap());
    let xml = PHONETIC.replace_all(xml, "");
    unescape(&TEXT.captures_iter(&xml).map(|found| found[1].to_string()).collect::<String>())
}

fn shared_strings(path: &Path) -> Vec<String> {
    static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<si\b[^>]*>(.*?)</si>|<si\s*/>").unwrap());
    let Ok(xml) = unzipped("xl/sharedStrings.xml", path) else { return Vec::new() };
    ITEM.captures_iter(&xml).map(|item| item.get(1).map_or(String::new(), |body| run_text(body.as_str()))).collect()
}

/// The cell styles (by index) that show a number as a date: Excel's own date formats (14–22, 45–47) and custom ones
/// with a day or a year in them.
fn date_styles(path: &Path) -> HashSet<usize> {
    static FORMAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<numFmt\b[^>]*>").unwrap());
    static STYLES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<cellXfs\b[^>]*>(.*?)</cellXfs>").unwrap());
    static STYLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<xf\b[^>]*>").unwrap());
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*"|\[[^\]]*\]|\\."#).unwrap());
    let Ok(xml) = unzipped("xl/styles.xml", path) else { return HashSet::new() };
    let mut formats: HashSet<u32> = (14..=22).chain(45..=47).collect();
    for tag in FORMAT.find_iter(&xml) {
        let (Some(id), Some(code)) = (attribute(tag.as_str(), "numFmtId"), attribute(tag.as_str(), "formatCode")) else {
            continue;
        };
        let code = QUOTED.replace_all(&code, "").to_lowercase();
        if code.contains('d') || code.contains('y') {
            if let Ok(id) = id.parse() {
                formats.insert(id);
            }
        }
    }
    let Some(styles) = STYLES.captures(&xml) else { return HashSet::new() };
    STYLE
        .find_iter(&styles[1])
        .enumerate()
        .filter(|(_, tag)| {
            attribute(tag.as_str(), "numFmtId").and_then(|id| id.parse().ok()).is_some_and(|id: u32| formats.contains(&id))
        })
        .map(|(index, _)| index)
        .collect()
}

/// "B12" → 1 (columns from 0).
fn column_of(place: &str) -> Option<usize> {
    let letters: String = place.chars().take_while(char::is_ascii_alphabetic).collect();
    if letters.is_empty() {
        return None;
    }
    Some(letters.to_ascii_uppercase().bytes().fold(0, |column, letter| column * 26 + (letter - b'A' + 1) as usize) - 1)
}

/// A spreadsheet's date number (days since 30 December 1899) as "2026-03-14", with the time when it has one.
fn date(serial: f64) -> String {
    let days = serial.floor() as i64 - 25569; // to days since 1970
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let seconds = ((serial - serial.floor()) * 86_400.0).round() as i64;
    if seconds == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", seconds / 3600, seconds / 60 % 60)
    }
}

static NUMERIC_ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&#(x[0-9a-fA-F]+|[0-9]+);").unwrap());

pub fn decode_numeric_entities(text: &str) -> String {
    if !text.contains("&#") {
        return text.to_string();
    }
    NUMERIC_ENTITY
        .replace_all(text, |captures: &regex::Captures| {
            let code = &captures[1];
            let value = match code.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => code.parse().ok(),
            };
            value.and_then(char::from_u32).map(String::from).unwrap_or_else(|| " ".into())
        })
        .into_owned()
}

/// The text of a word processor's XML: paragraphs become lines, tags go, entities are decoded.
pub fn xml_text(xml: &str, paragraph: &str, tab: &str, line_break: &str, space: Option<&str>) -> String {
    let replace = |text: &str, pattern: &str, with: &str| Regex::new(pattern).unwrap().replace_all(text, with).into_owned();
    let mut text = replace(xml, &format!(r"<({paragraph})\b[^>]*/>"), "\n");
    text = replace(&text, &format!("</({paragraph})>"), "\n");
    text = replace(&text, &format!(r"<{tab}\b[^>]*/>"), "\t");
    text = replace(&text, &format!(r"<{line_break}\b[^>]*/>"), "\n");
    if let Some(space) = space {
        text = replace(&text, &format!(r"<{space}\b[^>]*/>"), " ");
    }
    text = replace(&text, "<[^>]+>", "");
    for (entity, character) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'")] {
        text = text.replace(entity, character);
    }
    decode_numeric_entities(&text.replace("&amp;", "&")).trim().to_string()
}

static HTML_DROPS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [r"(?is)<script\b.*?</script\s*>", r"(?is)<style\b.*?</style\s*>", r"(?s)<!--.*?-->", r"(?is)<head\b.*?</head\s*>"]
        .iter()
        .map(|pattern| Regex::new(pattern).unwrap())
        .collect()
});
static HTML_BREAKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(br|/p|/div|/li|/h[1-6]|/tr|/section|/article)\b[^>]*>").unwrap());
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
static BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+").unwrap());
static LINE_BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\n\s*").unwrap());

/// Good enough for search: drops scripts, styles and comments, turns block ends into line breaks, strips the remaining
/// tags, and decodes common entities.
pub fn plain_text_from_html(html: &str) -> String {
    let mut text = html.to_string();
    for pattern in HTML_DROPS.iter() {
        text = pattern.replace_all(&text, " ").into_owned();
    }
    text = HTML_BREAKS.replace_all(&text, "\n").into_owned();
    text = TAGS.replace_all(&text, " ").into_owned();
    for (entity, character) in [
        ("&nbsp;", " "), ("&amp;", "&"), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&apos;", "'"),
        ("&mdash;", "—"), ("&ndash;", "–"), ("&hellip;", "…"),
    ] {
        text = text.replace(entity, character);
    }
    text = decode_numeric_entities(&text);
    let text = BLANKS.replace_all(&text, " ");
    LINE_BREAKS.replace_all(&text, "\n").trim().to_string()
}

static CHUNK_BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t\x{00A0}]+").unwrap());
static CHUNK_GAPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n\s*\n+").unwrap());

/// Splits text into ~`size`-character pieces (~450 tokens) that overlap a little, breaking at whitespace. Characters
/// are counted as people see them (a Bengali letter with its vowel sign is one).
pub fn chunks(text: &str, size: usize, overlap: usize, limit: usize) -> Vec<String> {
    let clean = CHUNK_BLANKS.replace_all(text, " ");
    let clean = CHUNK_GAPS.replace_all(&clean, "\n\n");
    let clean = clean.trim();
    let graphemes: Vec<&str> = clean.graphemes(true).collect();
    let is_space = |index: usize| graphemes[index].chars().all(char::is_whitespace);
    let mut out = Vec::new();
    let mut start = 0;
    while start < graphemes.len() && out.len() < limit {
        let mut end = (start + size).min(graphemes.len());
        if end < graphemes.len() {
            if let Some(space) = (start..end).rev().find(|&index| is_space(index)) {
                if space - start > size / 2 {
                    end = space;
                }
            }
        }
        let chunk = graphemes[start..end].concat();
        let chunk = chunk.trim();
        if !chunk.is_empty() {
            out.push(chunk.to_string());
        }
        if end >= graphemes.len() {
            break;
        }
        let mut next = if end >= start + overlap { end - overlap } else { end };
        if next <= start {
            next = end;
        }
        // Start the next chunk on a word boundary.
        while next < end && !is_space(next) {
            next += 1;
        }
        start = if next < end { next } else { end };
    }
    out
}

/// How long text is, in characters as people see them.
pub fn length(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Plain text from RTF: the body's text, without font tables, pictures, headers and other destinations.
pub fn rtf(bytes: &[u8]) -> String {
    static SKIPPED: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        [
            "fonttbl", "colortbl", "stylesheet", "info", "pict", "header", "headerl", "headerr", "headerf", "footer",
            "footerl", "footerr", "footerf", "object", "themedata", "colorschememapping", "latentstyles", "datastore",
            "xmlnstbl", "listtable", "listoverridetable", "rsidtbl", "generator", "mmathPr", "fldinst", "filetbl",
            "revtbl", "pgdsctbl", "listtext", "pntext", "pntxta", "pntxtb", "bkmkstart", "bkmkend", "xe", "tc",
        ]
        .into_iter()
        .collect()
    });
    #[derive(Clone, Copy)]
    struct Group {
        skip: bool,
        unicode_skip: usize,
    }
    struct State {
        out: String,
        /// \'hh bytes, decoded together (a multi-byte code page character).
        pending: Vec<u8>,
        stack: Vec<Group>,
        /// Characters still to skip after a \u (its fallback).
        to_skip: usize,
    }
    impl State {
        fn skipping(&self) -> bool {
            self.stack.last().is_some_and(|group| group.skip)
        }
        fn flush(&mut self) {
            if self.pending.is_empty() {
                return;
            }
            // Windows-1252 for the bytes of the usual \ansicpg1252 (Latin-1 with its extra punctuation).
            let text: String = self.pending.iter().map(|byte| windows_1252(*byte)).collect();
            if !self.skipping() {
                self.out.push_str(&text);
            }
            self.pending.clear();
        }
        fn emit(&mut self, ch: char) {
            self.flush();
            if self.to_skip > 0 {
                self.to_skip -= 1;
                return;
            }
            if !self.skipping() {
                self.out.push(ch);
            }
        }
    }
    let mut state = State { out: String::new(), pending: Vec::new(), stack: vec![Group { skip: false, unicode_skip: 1 }], to_skip: 0 };
    let is_letter = |byte: u8| byte.is_ascii_alphabetic();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'{' => {
                state.flush();
                let top = *state.stack.last().expect("a group");
                state.stack.push(top);
                // A destination nobody reads ("{\*\…}") or one of the known non-text ones.
                let mut j = i + 1;
                if j + 1 < bytes.len() && bytes[j] == b'\\' && bytes[j + 1] == b'*' {
                    state.stack.last_mut().expect("a group").skip = true;
                } else if j < bytes.len() && bytes[j] == b'\\' {
                    j += 1;
                    let start = j;
                    while j < bytes.len() && is_letter(bytes[j]) {
                        j += 1;
                    }
                    if SKIPPED.contains(String::from_utf8_lossy(&bytes[start..j]).as_ref()) {
                        state.stack.last_mut().expect("a group").skip = true;
                    }
                }
                i += 1;
            }
            b'}' => {
                state.flush();
                if state.stack.len() > 1 {
                    state.stack.pop();
                }
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                if next == b'\'' && i + 2 < bytes.len() {
                    if let Ok(value) = u8::from_str_radix(&String::from_utf8_lossy(&bytes[i + 1..i + 3]), 16) {
                        if state.to_skip > 0 {
                            state.to_skip -= 1;
                        } else {
                            state.pending.push(value);
                        }
                        i += 3;
                        continue;
                    }
                }
                if is_letter(next) {
                    let start = i;
                    while i < bytes.len() && is_letter(bytes[i]) {
                        i += 1;
                    }
                    let word = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                    let digits_start = i;
                    if i < bytes.len() && bytes[i] == b'-' {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let parameter: Option<i64> = String::from_utf8_lossy(&bytes[digits_start..i]).parse().ok();
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1; // the delimiter
                    }
                    match word.as_str() {
                        "par" | "line" | "sect" | "page" | "row" => state.emit('\n'),
                        "tab" | "cell" => state.emit('\t'),
                        "emdash" => state.emit('\u{2014}'),
                        "endash" => state.emit('\u{2013}'),
                        "lquote" => state.emit('\u{2018}'),
                        "rquote" => state.emit('\u{2019}'),
                        "ldblquote" => state.emit('\u{201C}'),
                        "rdblquote" => state.emit('\u{201D}'),
                        "bullet" => state.emit('\u{2022}'),
                        "uc" => state.stack.last_mut().expect("a group").unicode_skip = parameter.unwrap_or(1).max(0) as usize,
                        "u" => {
                            if let Some(mut value) = parameter {
                                if value < 0 {
                                    value += 65536;
                                }
                                state.emit(char::from_u32(value as u32).unwrap_or('\u{FFFD}'));
                                state.to_skip = state.stack.last().expect("a group").unicode_skip;
                            }
                        }
                        other => {
                            if SKIPPED.contains(other) {
                                state.stack.last_mut().expect("a group").skip = true;
                            }
                        }
                    }
                } else {
                    // \\ \{ \} are the characters themselves; \~ is a no-break space, \- an optional hyphen.
                    match next {
                        b'~' => state.emit('\u{00A0}'),
                        b'-' | b'*' => {}
                        b'\n' | b'\r' => state.emit('\n'),
                        other => state.emit(other as char),
                    }
                    i += 1;
                }
            }
            b'\n' | b'\r' => i += 1, // line breaks in the source mean nothing
            _ => {
                if state.to_skip > 0 {
                    state.to_skip -= 1;
                } else if byte < 0x80 {
                    state.emit(byte as char);
                } else {
                    state.pending.push(byte);
                }
                i += 1;
            }
        }
    }
    state.flush();
    state.out.trim().to_string()
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9F => HIGH[(byte - 0x80) as usize],
        _ => byte as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fictionbook_reads_sections_without_binary_and_supports_legacy_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.fb2");
        let xml = r#"<?xml version="1.0" encoding="utf-8"?><FictionBook><description><book-title>Metadata</book-title></description><body><section><title><p>الفصل الأول</p></title><p>ارسم شجرة &amp; غصناً.</p><binary>not book text</binary></section></body></FictionBook>"#;
        std::fs::write(&path, xml).unwrap();
        let result = text_of(&path).unwrap();
        assert!(result.contains("الفصل الأول\nارسم شجرة & غصناً."), "{result}");
        assert!(!result.contains("not book text"));
        assert!(!result.contains("Metadata"));
        let cp1251 = [b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook><body><p>".as_slice(),
            &[0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2], b"</p></body></FictionBook>"].concat();
        std::fs::write(&path, cp1251).unwrap();
        assert_eq!(text_of(&path).unwrap(), "Привет");
        std::fs::write(&path, "not XML").unwrap();
        assert!(text_of(&path).is_err());
    }

    #[test]
    fn zipped_fictionbook_and_converter_are_read_without_replacing_the_source() {
        use std::os::unix::fs::PermissionsExt;
        if tools::path("zip").is_none() || tools::path("bsdtar").is_none() { return; }
        let dir = tempfile::tempdir().unwrap();
        let fb2 = dir.path().join("book.fb2");
        let xml = "<FictionBook><body><section><p>A tree drawing lesson</p></section></body></FictionBook>";
        std::fs::write(&fb2, xml).unwrap();
        let status = std::process::Command::new("zip").current_dir(dir.path()).args(["-q", "book.fbz", "book.fb2"]).status().unwrap();
        assert!(status.success());
        assert_eq!(text_of(&dir.path().join("book.fbz")).unwrap(), "A tree drawing lesson");
        let converter = dir.path().join("convert");
        std::fs::write(&converter, "#!/bin/sh\nprintf 'Converted book chapter' > \"$2\"\n").unwrap();
        std::fs::set_permissions(&converter, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(converted_book_with(&fb2, &converter).unwrap(), "Converted book chapter");
        assert_eq!(std::fs::read_to_string(&fb2).unwrap(), xml);
        std::fs::write(&converter, "#!/bin/sh\nexit 1\n").unwrap();
        assert!(converted_book_with(&fb2, &converter).unwrap_err().to_string().contains("protected"));
    }

    #[test]
    fn rtf_keeps_the_body_and_drops_tables() {
        let rtf_text = concat!(
            r"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\froman Times;}}{\colortbl;\red0\green0\blue0;}",
            "\n",
            r"{\*\generator Writer;}{\info{\title Lease}}",
            "\n",
            r"\pard\plain Section 7. Pets.\par",
            "\n",
            r"The tenant may keep one cat \endash  with consent.\tab Caf\'e9\par",
            "\n",
            r"{\*\bkmkstart pets}Unicode: \u1575?\u1604?\u1605? and \{braces\}.\par}",
        );
        assert_eq!(
            rtf(rtf_text.as_bytes()),
            "Section 7. Pets.\nThe tenant may keep one cat \u{2013} with consent.\tCafé\nUnicode: الم and {braces}."
        );
    }

    #[test]
    fn word_processor_xml_becomes_lines() {
        let docx = concat!(
            r#"<w:document><w:body><w:p><w:r><w:t>Pets &amp; rent</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>One</w:t><w:tab/><w:t>cat</w:t><w:br/><w:t>&#233;t&#xE9;</w:t></w:r></w:p><w:p/></w:body></w:document>"#
        );
        assert_eq!(xml_text(docx, "w:p", "w:tab", "w:br", None), "Pets & rent\nOne\tcat\nété");
        let odt = r#"<office:text><text:h>Lease</text:h><text:p>A<text:s/>b<text:line-break/>c</text:p></office:text>"#;
        assert_eq!(xml_text(odt, "text:p|text:h", "text:tab", "text:line-break", Some("text:s")), "Lease\nA b\nc");
    }

    #[test]
    fn html_becomes_text() {
        let html = "<html><head><title>x</title></head><body><script>var a</script><h1>Trip &amp; plans</h1>\
                    <p>Fly to Tokyo on Friday.</p><p>Caf&#233; &mdash; ramen</p></body></html>";
        assert_eq!(plain_text_from_html(html), "Trip & plans\nFly to Tokyo on Friday.\nCafé — ramen");
    }

    #[test]
    fn chunks_overlap_and_break_at_spaces() {
        let text: String = (0..400).map(|i| format!("word{i} ")).collect();
        let pieces = chunks(&text, 500, 100, 100);
        assert!(pieces.len() > 4);
        assert!(pieces.iter().all(|piece| length(piece) <= 500));
        assert!(pieces.iter().all(|piece| piece.starts_with("word")));
        // Each next chunk starts within the end of the last one.
        let last_word = pieces[0].split_whitespace().last().unwrap();
        assert!(pieces[1].contains(last_word));
    }
}
