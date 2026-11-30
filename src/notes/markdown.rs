//! Markdown notes as text: the words and headings, without the syntax that dilutes a meaning vector.
//!
//! Obsidian and Joplin both write Markdown. Frontmatter is metadata (its `title`, `aliases` and `tags` are kept), wiki
//! links and images become their labels, and headings become the places a chunk belongs to.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::docs;

/// One heading's worth of text. `heading` is empty for the preamble.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    pub text: String,
}

/// A note ready for chunking: its title, where it lives, its tags, and its text by heading.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub title: String,
    pub notebook: String,
    pub tags: Vec<String>,
    pub sections: Vec<Section>,
    /// Local image resources referenced by this note.
    pub images: Vec<std::path::PathBuf>,
    pub inline_images: Vec<(Vec<u8>, String)>,
}

impl Parsed {
    pub fn characters(&self) -> usize {
        self.sections.iter().map(|section| section.text.chars().count()).sum()
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for section in &self.sections {
            if !section.text.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&section.text);
            }
        }
        out
    }
}

/// A Markdown file: its name is the title when nothing in the note gives one.
pub fn parse_file(path: &Path) -> Result<Parsed, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("");
    Ok(parse(&body, stem, false))
}

/// A Markdown (or HTML) body from a note app. `title` is the app's own title, when it has one.
pub fn parse(body: &str, title: &str, html: bool) -> Parsed {
    if html {
        let text = docs::plain_text_from_html(body);
        let mut parsed = split_sections(&text, "");
        if parsed.title.is_empty() {
            parsed.title = title.trim().to_string();
        }
        return parsed;
    }
    let (body, metadata) = frontmatter(body);
    let mut parsed = split_sections(body, "");
    parsed.tags = metadata.tags;
    for alias in metadata.aliases {
        if !alias.is_empty() && !parsed.tags.iter().any(|tag| tag.eq_ignore_ascii_case(&alias)) {
            parsed.tags.push(alias);
        }
    }
    if parsed.title.is_empty() {
        parsed.title = metadata.title.filter(|title| !title.trim().is_empty()).unwrap_or_else(|| title.trim().to_string());
    }
    parsed
}

#[derive(Default)]
struct Metadata {
    title: Option<String>,
    aliases: Vec<String>,
    tags: Vec<String>,
}

/// The YAML frontmatter Joplin and Obsidian both write, without a YAML parser: `title`, `aliases` and `tags` as a
/// scalar, an inline list or a block list. Anything else is metadata too, but not searchable words.
fn frontmatter(body: &str) -> (&str, Metadata) {
    let mut metadata = Metadata::default();
    let Some(first_end) = body.find('\n') else { return (body, metadata) };
    if body[..first_end].trim_end_matches('\r').trim() != "---" {
        return (body, metadata);
    }
    let rest = &body[first_end + 1..];
    let mut offset = 0;
    let mut key = String::new();
    for line in rest.split_inclusive('\n') {
        let clean = line.trim_end_matches(['\r', '\n']);
        let trimmed = clean.trim();
        if trimmed == "---" || trimmed == "..." {
            let content = &rest[offset + line.len()..];
            return (content, metadata);
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            let item = trim_value(trimmed[2..].trim());
            if !item.is_empty() {
                push_value(&mut metadata, &key, &item);
            }
            offset += line.len();
            continue;
        }
        if let Some((raw_key, raw_value)) = clean.split_once(':') {
            key = raw_key.trim().to_ascii_lowercase();
            let value = raw_value.trim();
            if !value.is_empty() {
                for item in list_value(value) {
                    push_value(&mut metadata, &key, &item);
                }
            }
        }
        offset += line.len();
    }
    // No closing marker: the file starts with a horizontal rule, not frontmatter.
    (body, Metadata::default())
}

fn push_value(metadata: &mut Metadata, key: &str, item: &str) {
    match key {
        "title" => {
            if metadata.title.is_none() {
                metadata.title = Some(item.to_string());
            }
        }
        "aliases" | "alias" => metadata.aliases.push(item.to_string()),
        "tags" | "tag" => metadata.tags.push(item.to_string()),
        _ => {}
    }
}

fn list_value(value: &str) -> Vec<String> {
    let value = value.trim();
    let value = value.strip_prefix('[').and_then(|value| value.strip_suffix(']')).unwrap_or(value);
    value
        .split(',')
        .map(|item| trim_value(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

fn trim_value(value: &str) -> String {
    value.trim_matches(['"', '\'']).trim_start_matches('#').trim().to_string()
}

/// Cut at ATX headings. The note's first level-one heading is its title unless frontmatter named one.
fn split_sections(body: &str, fallback_title: &str) -> Parsed {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$").unwrap());
    let mut parsed = Parsed::default();
    let mut heading = String::new();
    let mut text = String::new();
    let mut in_fence = false;
    let mut title_seen = false;

    let flush = |parsed: &mut Parsed, heading: &mut String, text: &mut String| {
        let clean = clean_text(text);
        if !clean.is_empty() {
            parsed.sections.push(Section { heading: std::mem::take(heading), text: clean });
        } else {
            heading.clear();
        }
        text.clear();
    };

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue; // the fence line itself is syntax, its contents are words
        }
        if !in_fence {
            if let Some(captures) = HEADING.captures(line) {
                flush(&mut parsed, &mut heading, &mut text);
                let name = clean_inline(captures.get(2).map(|m| m.as_str()).unwrap_or(""));
                if !name.is_empty() {
                    if !title_seen && captures.get(1).is_some_and(|marks| marks.as_str() == "#") {
                        parsed.title = name.clone();
                        title_seen = true;
                    }
                    heading = name;
                }
                continue;
            }
        }
        let line = strip_block_prefix(line);
        text.push_str(&line);
        text.push('\n');
    }
    flush(&mut parsed, &mut heading, &mut text);
    if parsed.title.is_empty() {
        parsed.title = fallback_title.trim().to_string();
    }
    for tag in inline_tags(&parsed.text()) {
        if !parsed.tags.iter().any(|known| known.eq_ignore_ascii_case(&tag)) {
            parsed.tags.push(tag);
        }
    }
    parsed
}

/// Blockquote and list markers say structure, not content.
fn strip_block_prefix(line: &str) -> String {
    let mut line = line.trim_end();
    // A table separator is syntax; a table row keeps its cells as words.
    if line.chars().all(|ch| matches!(ch, '|' | '-' | ':' | ' ')) && line.contains('-') {
        return String::new();
    }
    if let Some(rest) = line.trim_start().strip_prefix('>') {
        line = rest.trim_start();
    }
    let trimmed = line.trim_start();
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return rest.to_string();
        }
    }
    static ORDERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+[.)]\s+").unwrap());
    ORDERED.replace(trimmed, "").into_owned()
}

fn clean_text(text: &str) -> String {
    text.lines()
        .map(clean_inline)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_inline(text: &str) -> String {
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[([^\]]*)\]\([^)]*\)").unwrap());
    static WIKI_IMAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"!\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]").unwrap());
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\([^)]*\)").unwrap());
    static WIKI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[\[([^\]|#]+)(?:#([^\]|]*))?(?:\|([^\]]+))?\]\]").unwrap());
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]+)`").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
    static STRONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*(.+?)\*\*|__(.+?)__").unwrap());
    static STRIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"~~(.+?)~~").unwrap());
    static EMPHASIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*([^*]+)\*|_([^_]+)_").unwrap());

    let mut text = IMAGE.replace_all(text, "$1").into_owned();
    text = WIKI_IMAGE.replace_all(&text, "$1").into_owned();
    text = LINK.replace_all(&text, "$1").into_owned();
    text = WIKI.replace_all(&text, |captures: &regex::Captures| {
        captures.get(3).or_else(|| captures.get(1)).map(|m| m.as_str().to_string()).unwrap_or_default()
    }).into_owned();
    text = CODE.replace_all(&text, "$1").into_owned();
    text = TAG.replace_all(&text, " ").into_owned();
    text = STRONG.replace_all(&text, |captures: &regex::Captures| {
        captures.get(1).or_else(|| captures.get(2)).map(|m| m.as_str().to_string()).unwrap_or_default()
    }).into_owned();
    text = STRIKE.replace_all(&text, "$1").into_owned();
    text = EMPHASIS.replace_all(&text, |captures: &regex::Captures| {
        captures.get(1).or_else(|| captures.get(2)).map(|m| m.as_str().to_string()).unwrap_or_default()
    }).into_owned();
    for (entity, character) in [
        ("&nbsp;", " "), ("&amp;", "&"), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"),
        ("&apos;", "'"), ("&mdash;", "—"), ("&ndash;", "–"), ("&hellip;", "…"),
    ] {
        text = text.replace(entity, character);
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Inline `#tags`, for the keyword row that makes a note findable by its tags.
pub fn inline_tags(text: &str) -> Vec<String> {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|\s)#([A-Za-z0-9_][A-Za-z0-9_/-]*)").unwrap());
    let mut tags: Vec<String> = TAG.captures_iter(text).map(|captures| captures[1].to_string()).collect();
    tags.sort();
    tags.dedup();
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_wikilinks_and_headings_become_words() {
        let note = "---\ntitle: Plan\ntags: [work, q3]\n---\n\nProject [[Globex|the client]] and `retry`.\n\n## Decisions\n- Ship [[Retry policy#backoff|backoff]] after the **freeze**.\n![diagram](shot.png)\n";
        let parsed = parse(note, "Untitled", false);
        assert_eq!(parsed.title, "Plan");
        assert_eq!(parsed.tags, ["work", "q3"]);
        assert_eq!(parsed.sections[0].text, "Project the client and retry.");
        assert_eq!(parsed.sections[1].heading, "Decisions");
        assert_eq!(parsed.sections[1].text, "Ship backoff after the freeze. diagram");
        assert!(parsed.characters() > 60);
    }

    #[test]
    fn a_h1_titles_the_note_and_a_git_vault_is_a_note() {
        let parsed = parse("# Hiring\n\nWe froze hiring in June.", "fallback", false);
        assert_eq!(parsed.title, "Hiring");
        assert_eq!(parsed.sections[0].heading, "Hiring");
    }

    #[test]
    fn inline_tags_are_keywords() {
        assert_eq!(inline_tags("ship #q3 and #work/globex"), ["q3", "work/globex"]);
    }

    #[test]
    fn an_unclosed_rule_is_not_frontmatter() {
        let parsed = parse("---\njust a rule\n", "x", false);
        assert_eq!(parsed.title, "x");
        assert!(parsed.sections[0].text.contains("just a rule"));
    }
}
