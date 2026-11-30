//! Native EPUB package and reading-order parser.
use std::io::{Read, Seek};
use quick_xml::{events::{BytesStart, Event}, Reader};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use super::{archive::Archive, markup};

const FRAGMENT: &AsciiSet = &CONTROLS.add(b' ').add(b'!').add(b'"').add(b'#').add(b'$').add(b'%').add(b'&').add(b'\'').add(b'(').add(b')').add(b'*').add(b'+').add(b',').add(b'/').add(b':').add(b';').add(b'<').add(b'=').add(b'>').add(b'?').add(b'@').add(b'[').add(b'\\').add(b']').add(b'^').add(b'`').add(b'{').add(b'|').add(b'}');
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Book { pub title: String, pub parts: Vec<Part> }
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Part { pub title: String, pub href: String, pub text: String, pub images: Vec<String> }

fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little = bytes[0] == 0xff;
        let words = bytes[2..].chunks(2).map(|b| if b.len() == 2 { if little { u16::from_le_bytes([b[0],b[1]]) } else { u16::from_be_bytes([b[0],b[1]]) } } else { 0xfffd });
        std::char::decode_utf16(words).map(|c| c.unwrap_or('\u{fffd}')).collect()
    } else { String::from_utf8_lossy(bytes.strip_prefix(&[0xef,0xbb,0xbf]).unwrap_or(bytes)).into_owned() }
}
fn resolve(base: &str, href: &str) -> Result<String, String> {
    // Match urlsplit's removal of leading C0/space and embedded ASCII tab/newline characters.
    let href = href.trim_start_matches(|c: char| c <= ' ').replace(['\t','\r','\n'], "");
    let href = href.split(['?', '#']).next().unwrap_or("");
    let scheme = href.split_once(':').is_some_and(|(scheme, _)| !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic() && scheme.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c,b'+'|b'-'|b'.')));
    if href.starts_with('/') || scheme { return Err("external or absolute EPUB path".into()); }
    let raw = percent_decode_str(href).decode_utf8_lossy();
    if raw.starts_with('/') || raw.contains('\\') || raw.contains('\0') { return Err("unsafe EPUB path".into()); }
    let mut parts: Vec<&str> = base.rsplit_once('/').map(|x| x.0.split('/').filter(|s| !s.is_empty() && *s != ".").collect()).unwrap_or_default();
    for part in raw.split('/') { match part { "" | "." => {}, ".." => { if parts.pop().is_none() { return Err("unsafe EPUB path".into()); } }, _ => parts.push(part) } }
    Ok(if parts.is_empty() { ".".into() } else { parts.join("/") })
}
fn attr(e: &BytesStart<'_>, name: &[u8]) -> Result<Option<String>, String> {
    for a in e.attributes() {
        let a = a.map_err(|e| e.to_string())?;
        if a.key.as_ref() == name {
            return a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map(|x| Some(x.into_owned())).map_err(|e| e.to_string());
        }
    }
    Ok(None)
}
fn xml(bytes: &[u8]) -> Result<String, String> {
    // Package XML used to be read by ElementTree: honor its declared encoding and UTF-16 signatures. Chapter
    // HTML deliberately keeps the previous UTF-8/UTF-16 replacement behavior in `decode` instead.
    let utf16 = bytes.starts_with(&[0xff,0xfe]) || bytes.starts_with(&[0xfe,0xff]);
    let utf16_without_bom = bytes.len() >= 4 && ((bytes[0] == 0 && bytes[1] == b'<') || (bytes[0] == b'<' && bytes[1] == 0));
    let mut text = if utf16 || utf16_without_bom {
        let little = if utf16 { bytes[0] == 0xff } else { bytes[0] == b'<' };
        let bytes = if utf16 { &bytes[2..] } else { bytes };
        if bytes.len() % 2 != 0 { return Err("invalid UTF-16 package XML".into()); }
        let words: Vec<_> = bytes.chunks_exact(2).map(|b| if little { u16::from_le_bytes([b[0],b[1]]) } else { u16::from_be_bytes([b[0],b[1]]) }).collect();
        String::from_utf16(&words).map_err(|_| "invalid UTF-16 package XML")?
    } else {
        let bytes = bytes.strip_prefix(&[0xef,0xbb,0xbf]).unwrap_or(bytes);
        let mut reader = Reader::from_reader(bytes);
        let latin1 = match reader.read_event().map_err(|e| e.to_string())? {
            Event::Decl(decl) => decl.encoding().transpose().map_err(|e| e.to_string())?.is_some_and(|encoding|
                matches!(String::from_utf8_lossy(&encoding).to_ascii_lowercase().as_str(), "iso-8859-1" | "iso8859-1" | "latin-1" | "latin1")),
            _ => false,
        };
        if latin1 { bytes.iter().map(|byte| char::from(*byte)).collect() }
        else { reader.decoder().decode(bytes).map_err(|e| e.to_string())?.into_owned() }
    };
    // The decoded buffer is UTF-8 now; retaining an old encoding declaration would mislead subsequent readers.
    if text.starts_with("<?xml") {
        let end = text.find("?>").ok_or("incomplete XML declaration")?;
        text.drain(..end + 2);
    }
    text = text.replace("\r\n", "\n").replace('\r', "\n");
    markup::validate_xml(text.as_bytes())?; Ok(text)
}
pub fn read<R: Read + Seek>(input: R) -> Result<Book, String> {
    let mut zip = Archive::new(input)?;
    let container = xml(&zip.read("META-INF/container.xml", false)?)?;
    let mut reader = Reader::from_str(&container);
    let mut package = None;
    loop { match reader.read_event().map_err(|e| e.to_string())? {
        Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"rootfile" => { if package.is_none() { package = attr(&e,b"full-path")?.filter(|path| !path.is_empty()); } },
        Event::Eof => break, _ => {} } }
    let package = package.ok_or("EPUB has no package document")?;
    if package.starts_with('/') || package.contains('\\') || package.split('/').any(|s| s == "..") { return Err("unsafe package path".into()); }
    let opf = xml(&zip.read(&package, false)?)?;
    let mut reader = Reader::from_str(&opf);
    let mut manifest = std::collections::HashMap::new(); let mut spine = Vec::new();
    let mut title_parts: Option<Vec<String>> = None; let mut title_depth = 0usize; let mut title_text = String::new();
    let flush_title = |parts: &mut Option<Vec<String>>, text: &mut String| {
        if !text.is_empty() { if let Some(parts) = parts { parts.push(std::mem::take(text)); } }
    };
    loop { match reader.read_event().map_err(|e| e.to_string())? {
        event @ (Event::Start(_) | Event::Empty(_)) => {
            let empty = matches!(event, Event::Empty(_));
            let e = match event { Event::Start(e) | Event::Empty(e) => e, _ => unreachable!() };
            if title_depth > 0 { flush_title(&mut title_parts, &mut title_text); if !empty { title_depth += 1; } }
            else if title_parts.is_none() && e.local_name().as_ref() == b"title" { title_parts = Some(Vec::new()); if !empty { title_depth = 1; } }
            if e.local_name().as_ref() == b"item" {
                if let (Some(id), Some(href)) = (attr(&e,b"id")?.filter(|s| !s.is_empty()),attr(&e,b"href")?.filter(|s| !s.is_empty())) {
                    manifest.insert(id,(resolve(&package,&href)?,attr(&e,b"media-type")?.unwrap_or_default()));
                }
            }
            if e.local_name().as_ref() == b"itemref" && attr(&e,b"linear")?.as_deref() != Some("no") {
                if let Some(id) = attr(&e,b"idref")?.filter(|s| !s.is_empty()) { spine.push(id); }
            }
        },
        Event::End(_) if title_depth > 0 => { flush_title(&mut title_parts, &mut title_text); title_depth -= 1; },
        Event::Text(t) if title_depth > 0 => { let t = t.decode().map_err(|e| e.to_string())?; title_text.push_str(&quick_xml::escape::unescape(&t).map_err(|e| e.to_string())?); },
        Event::CData(t) if title_depth > 0 => title_text.push_str(&t.decode().map_err(|e| e.to_string())?),
        Event::GeneralRef(t) if title_depth > 0 => { let t = t.decode().map_err(|e| e.to_string())?; title_text.push_str(&quick_xml::escape::unescape(&format!("&{t};")).map_err(|e| e.to_string())?); },
        Event::Eof => break, _ => {} } }
    if spine.is_empty() { return Err("EPUB has no reading order".into()); }
    let mut encrypted = std::collections::HashSet::new();
    if zip.contains("META-INF/encryption.xml") {
        let enc = xml(&zip.read("META-INF/encryption.xml", false)?)?;
        let mut enc_reader = Reader::from_str(&enc);
        loop { match enc_reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"CipherReference" => {
                if let Some(uri) = attr(&e,b"URI")? {
                    encrypted.insert(percent_decode_str(&uri).decode_utf8_lossy().into_owned());
                }
            }, Event::Eof => break, _ => {} } }
    }
    let mut parts = Vec::new();
    for id in spine {
        let (href, media) = manifest.get(&id).ok_or("EPUB reading order refers to missing resource")?;
        if encrypted.contains(href) { return Err("EPUB content is encrypted or DRM protected".into()); }
        if media != "application/xhtml+xml" && media != "text/html" { continue; }
        let content = decode(&zip.read(href,true)?);
        for section in markup::sections(&content)? {
            let location = if section.anchor.is_empty() { href.clone() } else { format!("{}#{}",href,utf8_percent_encode(&section.anchor, FRAGMENT)) };
            let images = section.images.iter().filter_map(|image| resolve(href,image).ok()).collect();
            parts.push(Part { title: section.title, href: location, text: section.text, images });
        }
    }
    if parts.is_empty() { return Err("EPUB has no readable content".into()); }
    Ok(Book { title: title_parts.unwrap_or_default().join(" ").trim().into(), parts })
}
