//! Bounded package XML and compatibility-preserving EPUB markup parsing.
use std::cell::RefCell;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::tokenizer::states::RawKind;
use quick_xml::{events::Event, name::ResolveResult, NsReader};

// Raw archive members are capped at 16 MiB; UTF-16 or replacement decoding can expand their UTF-8 representation.
const MAX_MARKUP: usize = 64 * 1024 * 1024;
const MAX_EVENTS: usize = 1_000_000;

/// Validate package XML before interpreting it. DTDs and non-built-in entities are rejected.
pub fn validate_xml(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_MARKUP { return Err("XML too large".into()); }
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let xml_character = |c: char| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}');
    if !text.chars().all(xml_character) { return Err("invalid XML character".into()); }
    let mut reader = NsReader::from_reader(bytes);
    let mut events = 0usize;
    let mut depth = 0usize;
    let mut roots = 0usize;
    loop {
        events += 1;
        if events > MAX_EVENTS { return Err("too many XML events".into()); }
        let (namespace, event) = reader.read_resolved_event().map_err(|e| e.to_string())?;
        if matches!(namespace, ResolveResult::Unknown(_)) { return Err("unbound XML namespace prefix".into()); }
        match event {
            Event::DocType(_) => return Err("DTD not supported".into()),
            Event::Decl(_) if events != 1 => return Err("misplaced XML declaration".into()),
            Event::GeneralRef(e) => {
                let name = e.decode().map_err(|e| e.to_string())?;
                let value = quick_xml::escape::unescape(&format!("&{name};")).map_err(|e| e.to_string())?.into_owned();
                if depth == 0 || !value.chars().all(xml_character) { return Err("invalid XML character reference".into()); }
            }
            Event::Start(e) => {
                if depth == 0 { roots += 1; if roots > 1 { return Err("multiple XML roots".into()); } }
                for attr in e.attributes() {
                    let attr = attr.map_err(|e| e.to_string())?;
                    if matches!(reader.resolver().resolve_attribute(attr.key).0, ResolveResult::Unknown(_)) { return Err("unbound XML attribute prefix".into()); }
                    let value = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).map_err(|e| e.to_string())?;
                    if !value.chars().all(xml_character) { return Err("invalid XML attribute character".into()); }
                }
                depth += 1; if depth > 1024 { return Err("XML nesting too deep".into()); }
            }
            Event::Empty(e) => {
                if depth == 0 { roots += 1; if roots > 1 { return Err("multiple XML roots".into()); } }
                for attr in e.attributes() {
                    let attr = attr.map_err(|e| e.to_string())?;
                    if matches!(reader.resolver().resolve_attribute(attr.key).0, ResolveResult::Unknown(_)) { return Err("unbound XML attribute prefix".into()); }
                    let value = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).map_err(|e| e.to_string())?;
                    if !value.chars().all(xml_character) { return Err("invalid XML attribute character".into()); }
                }
            }
            Event::End(_) => { depth = depth.checked_sub(1).ok_or("invalid XML nesting")?; }
            Event::Text(text) if depth == 0 && !text.decode().map_err(|e| e.to_string())?.trim().is_empty() => return Err("text outside XML root".into()),
            Event::CData(_) if depth == 0 => return Err("CDATA outside XML root".into()),
            Event::Eof => return if depth == 0 && roots == 1 { Ok(()) } else { Err("incomplete XML".into()) },
            _ => {}
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Section { pub title: String, pub anchor: String, pub text: String, pub images: Vec<String> }
#[derive(Default)]
struct State { text: String, heading: String, anchor: String, images: Vec<String>, sections: Vec<Section>, hidden: usize, in_heading: bool, events: usize, failed: bool }
fn python_whitespace(c: char) -> bool { c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}') }
fn normalize(text: &str) -> String { text.split(python_whitespace).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ") }
impl State {
    fn finish(&mut self) {
        // Match Python's splitlines rather than treating Unicode line separators as ordinary spaces.
        let text = self.text.replace("\r\n", "\n").split(|c| matches!(c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'))
            .map(normalize).collect::<Vec<_>>().join("\n").trim().to_string();
        if !text.is_empty() || !self.images.is_empty() {
            self.sections.push(Section { title: normalize(&self.heading), anchor: std::mem::take(&mut self.anchor), text, images: std::mem::take(&mut self.images) });
        }
        self.text.clear(); self.heading.clear(); self.anchor.clear(); self.images.clear();
    }
    fn end(&mut self, name: &str) {
        if matches!(name, "script" | "style" | "head" | "nav") && self.hidden > 0 { self.hidden -= 1; }
        if matches!(name, "h1" | "h2") { self.in_heading = false; }
        if self.hidden == 0 && matches!(name, "p" | "div" | "li" | "section") { self.text.push('\n'); }
    }
}
#[derive(Default)]
struct Sink(RefCell<State>);
impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut s = self.0.borrow_mut(); s.events += 1;
        if s.events > MAX_EVENTS { s.failed = true; return TokenSinkResult::Continue; }
        match token {
            Token::CharacterTokens(t) if s.hidden == 0 => { s.text.push_str(&t); if s.in_heading { s.heading.push_str(&t); } }
            Token::NullCharacterToken if s.hidden == 0 => { s.text.push('\0'); if s.in_heading { s.heading.push('\0'); } }
            Token::TagToken(tag) => {
                let name = tag.name.as_ref();
                if tag.kind == TagKind::EndTag { s.end(name); }
                else {
                    if matches!(name, "script" | "style" | "head" | "nav") { s.hidden += 1; }
                    if s.hidden == 0 {
                        if matches!(name, "img" | "image") {
                            // The old reader uses src or href or xlink:href, regardless of attribute order.
                            if let Some(value) = ["src", "href", "xlink:href"].into_iter().find_map(|name|
                                tag.attrs.iter().find(|a| &*a.name.local == name && !a.value.is_empty()).map(|a| a.value.to_string())) {
                                s.images.push(value);
                            }
                        }
                        if matches!(name, "h1" | "h2") {
                            s.finish(); s.in_heading = true;
                            if let Some(a) = tag.attrs.iter().find(|a| &*a.name.local == "id") { s.anchor = a.value.to_string(); }
                        }
                        if matches!(name, "p" | "div" | "br" | "li" | "section" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") { s.text.push('\n'); }
                    }
                    if tag.self_closing { s.end(name); }
                    else if matches!(name, "script" | "style") {
                        // HTMLParser treats both elements as raw text. Fake end tags inside scripts/styles must
                        // not decrement the hidden counter and leak their contents into searchable text.
                        return TokenSinkResult::RawData(RawKind::Rawtext);
                    }
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub fn sections(input: &str) -> Result<Vec<Section>, String> {
    if input.len() > MAX_MARKUP { return Err("HTML too large".into()); }
    let tokenizer = Tokenizer::new(Sink::default(), TokenizerOpts { discard_bom: false, ..Default::default() });
    let queue = BufferQueue::default();
    // The tokenizer never fetches linked resources or executes scripts.
    let input = remove_invalid_numeric_references(input);
    queue.push_back(html5ever::tendril::StrTendril::from_slice(&last_attributes_first(&input)));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let mut state = tokenizer.sink.0.into_inner();
    if state.failed { return Err("too many HTML events".into()); }
    state.finish(); Ok(state.sections)
}

/// HTMLParser's attribute dictionary keeps the last duplicate; HTML5 tokenization keeps the first. Reorder only
/// start tags containing duplicates before tokenizing. The quote-aware scan never interprets or fetches a value.
fn last_attributes_first(input: &str) -> String {
    let bytes = input.as_bytes(); let mut output = String::with_capacity(input.len());
    let mut copied = 0; let mut cursor = 0;
    while cursor + 1 < bytes.len() {
        if bytes[cursor] != b'<' || !bytes[cursor + 1].is_ascii_alphabetic() { cursor += 1; continue; }
        let start = cursor; cursor += 1;
        while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && !matches!(bytes[cursor], b'/' | b'>') { cursor += 1; }
        let name_end = cursor; let mut attrs = Vec::new(); let mut names = std::collections::HashSet::new(); let mut duplicate = false;
        loop {
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() { cursor += 1; }
            if cursor >= bytes.len() || bytes[cursor] == b'>' || (bytes[cursor] == b'/' && bytes.get(cursor + 1) == Some(&b'>')) { break; }
            let attr_start = cursor;
            while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && !matches!(bytes[cursor], b'/' | b'>' | b'=') { cursor += 1; }
            if cursor == attr_start { cursor += 1; continue; }
            let attr_name = input[attr_start..cursor].to_ascii_lowercase();
            if !names.insert(attr_name) { duplicate = true; }
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() { cursor += 1; }
            if bytes.get(cursor) == Some(&b'=') {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() { cursor += 1; }
                if bytes.get(cursor).is_some_and(|c| matches!(c, b'\'' | b'"')) {
                    let quote = bytes[cursor]; cursor += 1;
                    while cursor < bytes.len() && bytes[cursor] != quote { cursor += 1; }
                    if cursor < bytes.len() { cursor += 1; }
                } else {
                    while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'>' { cursor += 1; }
                }
            }
            attrs.push(attr_start..cursor);
        }
        let suffix = cursor;
        if bytes.get(cursor) == Some(&b'/') { cursor += 1; }
        if bytes.get(cursor) != Some(&b'>') { break; }
        cursor += 1;
        if duplicate {
            output.push_str(&input[copied..name_end]);
            for attr in attrs.into_iter().rev() { output.push(' '); output.push_str(input[attr].trim()); }
            output.push_str(&input[suffix..cursor]); copied = cursor;
        }
        if cursor <= start { cursor = start + 1; }
    }
    output.push_str(&input[copied..]); output
}

fn remove_invalid_numeric_references(input: &str) -> std::borrow::Cow<'_, str> {
    static NUMERIC: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = NUMERIC.get_or_init(|| regex::Regex::new(r"&#(?:[xX][0-9a-fA-F]+|[0-9]+);?").unwrap());
    pattern.replace_all(input, |found: &regex::Captures<'_>| {
        let digits = found[0].trim_start_matches("&#").trim_end_matches(';');
        let number = if digits.starts_with(['x','X']) { u32::from_str_radix(&digits[1..],16) } else { digits.parse() };
        if number.is_ok_and(|n| matches!(n, 1..=8 | 0xb | 0xe..=0x1f | 0x7f | 0xfdd0..=0xfdef)
            || (n <= 0x10ffff && matches!(n & 0xffff, 0xfffe | 0xffff))) { String::new() }
        else { found[0].to_string() }
    })
}
