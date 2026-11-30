//! Web shortcuts: `g rust book` opens a Google search, `wiki cats` a
//! Wikipedia search, and user entries override or add prefixes.

use std::collections::HashMap;

const DEFAULTS: &[(&str, &str, &str)] = &[
    ("g", "https://www.google.com/search?q={query}", "Google"),
    ("ddg", "https://duckduckgo.com/?q={query}", "DuckDuckGo"),
    (
        "yt",
        "https://www.youtube.com/results?search_query={query}",
        "YouTube",
    ),
    ("gh", "https://github.com/search?q={query}", "GitHub"),
    (
        "wiki",
        "https://en.wikipedia.org/w/index.php?search={query}",
        "Wikipedia",
    ),
    (
        "maps",
        "https://www.google.com/maps/search/?api=1&query={query}",
        "Google Maps",
    ),
    ("define", "https://www.google.com/search?q=define+{query}", "Define"),
];

/// The URL to open and a ready-to-show title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebShortcut {
    pub url: String,
    pub title: String,
}

/// Percent-encode a query component: every UTF-8 byte except
/// `A-Z a-z 0-9 - _ . ~`; a space becomes `%20`.
pub fn encode_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            b' ' => encoded.push_str("%20"),
            _ => {
                encoded.push('%');
                encoded.push(HEX[(byte >> 4) as usize] as char);
                encoded.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    encoded
}

fn default_for(prefix: &str) -> Option<(&'static str, &'static str)> {
    DEFAULTS
        .iter()
        .find(|(name, _, _)| *name == prefix)
        .map(|(_, template, label)| (*template, *label))
}

fn expand_template(template: &str, encoded: &str) -> String {
    if template.contains("{query}") {
        template.replace("{query}", encoded)
    } else {
        // A user entry without a placeholder is a URL base: append the query.
        format!("{template}{encoded}")
    }
}

/// Expand `prefix + space + query` into a web search, if the prefix is known.
pub fn expand(query: &str, shortcuts: &HashMap<String, String>) -> Option<WebShortcut> {
    let (prefix, rest) = query.split_once(' ')?;
    let text = rest.trim();
    if text.is_empty() {
        return None;
    }
    let encoded = encode_component(text);
    let (template, label) = match shortcuts.get(prefix) {
        Some(template) => (
            template.as_str(),
            default_for(prefix).map(|(_, label)| label).unwrap_or(prefix),
        ),
        None => default_for(prefix)?,
    };
    let url = expand_template(template, &encoded);
    let title = format!("Search {label} for {text}");
    Some(WebShortcut { url, title })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn google_search() {
        let hit = expand("g rust book", &empty()).expect("known prefix");
        assert_eq!(
            hit.url,
            "https://www.google.com/search?q=rust%20book"
        );
        assert_eq!(hit.title, "Search Google for rust book");
    }

    #[test]
    fn every_default_prefix_expands() {
        let expected = [
            ("ddg cats", "https://duckduckgo.com/?q=cats"),
            ("yt cats", "https://www.youtube.com/results?search_query=cats"),
            ("gh cats", "https://github.com/search?q=cats"),
            (
                "wiki cats",
                "https://en.wikipedia.org/w/index.php?search=cats",
            ),
            (
                "maps cats",
                "https://www.google.com/maps/search/?api=1&query=cats",
            ),
            ("define cats", "https://www.google.com/search?q=define+cats"),
        ];
        for (query, url) in expected {
            assert_eq!(expand(query, &empty()).expect(query).url, url, "{query}");
        }
    }

    #[test]
    fn arabic_query_is_percent_encoded() {
        assert_eq!(encode_component("قطة"), "%D9%82%D8%B7%D8%A9");
        let hit = expand("g قطة", &empty()).expect("known prefix");
        assert_eq!(
            hit.url,
            "https://www.google.com/search?q=%D9%82%D8%B7%D8%A9"
        );
    }

    #[test]
    fn encoding_keeps_unreserved_and_encodes_space_as_percent_twenty() {
        assert_eq!(
            encode_component("a+b & c/d?e=f~g_h.i-j"),
            "a%2Bb%20%26%20c%2Fd%3Fe%3Df~g_h.i-j"
        );
    }

    #[test]
    fn empty_or_prefix_only_query_does_not_match() {
        assert!(expand("g", &empty()).is_none());
        assert!(expand("g ", &empty()).is_none());
        assert!(expand("g    ", &empty()).is_none());
        assert!(expand("", &empty()).is_none());
    }

    #[test]
    fn unknown_prefix_does_not_match() {
        assert!(expand("nope cats", &empty()).is_none());
    }

    #[test]
    fn custom_prefix_and_user_override() {
        let mut shortcuts = HashMap::new();
        shortcuts.insert(
            "x".to_string(),
            "https://example.com/search?q={query}".to_string(),
        );
        let hit = expand("x two words", &shortcuts).expect("custom prefix");
        assert_eq!(hit.url, "https://example.com/search?q=two%20words");
        assert_eq!(hit.title, "Search x for two words");

        shortcuts.insert(
            "g".to_string(),
            "https://example.org/?q={query}".to_string(),
        );
        let hit = expand("g cats", &shortcuts).expect("override");
        assert_eq!(hit.url, "https://example.org/?q=cats");
        assert_eq!(hit.title, "Search Google for cats");
    }
}
