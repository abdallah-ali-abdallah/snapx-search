//! Emoji lookup for the overlay: `:smile` or `emoji heart` gives the glyph.
//!
//! Search walks the `emojis` crate (Unicode 16, the ~1,900 default-tone glyphs) and matches both its display name and
//! its GitHub shortcodes, so ":tada" and "emoji party" both land on 🎉. Nothing here touches the network.

use std::collections::HashSet;

use serde::Serialize;

/// One result. Rust cannot name a field `char`, so the glyph is `character` (and serialized as `char`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Emoji {
    #[serde(rename = "char")]
    pub character: String,
    pub name: String,
}

impl Emoji {
    pub fn as_str(&self) -> &str {
        &self.character
    }
}

/// Emoji whose name or shortcode matches, best first, one row per glyph.
pub fn search(text: &str, limit: usize) -> Vec<Emoji> {
    let query = normalize(text);
    if query.is_empty() {
        return Vec::new();
    }
    let annotation_scores = super::emoji_annotations::scores(&query);
    let mut scored: Vec<(u8, &'static emojis::Emoji)> = emojis::iter()
        .filter_map(|emoji| {
            let score = score(&query, emoji).max(annotation_scores.get(emoji.as_str()).copied().unwrap_or(0));
            (score > 0).then_some((score, emoji))
        })
        .collect();
    scored.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.name().cmp(right.1.name())));

    let mut seen = HashSet::new();
    scored
        .into_iter()
        .filter(|(_, emoji)| seen.insert(emoji.as_str()))
        .take(limit)
        .map(|(_, emoji)| Emoji { character: emoji.as_str().to_string(), name: emoji.name().to_string() })
        .collect()
}

/// Whether the query exactly names a Unicode emoji or one of its shortcodes.
/// Normalization follows `search`, including optional `emoji` and colon markers.
pub fn is_exact_query(text: &str) -> bool {
    let query = normalize(text);
    !query.is_empty() && emojis::iter().any(|emoji| {
        emoji.name().eq_ignore_ascii_case(&query)
            || emoji.shortcodes().any(|shortcode| shortcode.eq_ignore_ascii_case(&query))
    })
}

/// "emoji heart", ":heart", "heart:" and "heart" all name the same query.
fn normalize(text: &str) -> String {
    let mut query = text.trim().to_lowercase();
    for prefix in ["emoji ", "emoji: ", "emoji:", "emojis "] {
        if let Some(rest) = query.strip_prefix(prefix) {
            query = rest.trim().to_string();
            break;
        }
    }
    query.trim_matches(|character: char| character == ':' || character.is_whitespace()).to_string()
}

fn score(query: &str, emoji: &emojis::Emoji) -> u8 {
    // Common conversational terms are not always present in Unicode names or
    // GitHub shortcodes. Keep exact aliases ahead of partial matches.
    let mut best = if matches!((query, emoji.as_str()),
        ("haha" | "hahaha" | "lol" | "laugh" | "laughter", "😂")
        | ("rofl" | "lmao", "🤣")) { 7 } else { semantic_alias(query, emoji.as_str()) };
    for shortcode in emoji.shortcodes() {
        let shortcode = shortcode.to_lowercase();
        let value = if shortcode == query {
            6
        } else if shortcode.starts_with(query) {
            4
        } else {
            0
        };
        best = best.max(value);
    }
    let name = emoji.name().to_lowercase();
    let name_score = if name == query {
        5
    } else if name.starts_with(query) {
        3
    } else if starts_a_word(&name, query) {
        2
    } else {
        0
    };
    best.max(name_score)
}

/// Conversational aliases fill gaps in Unicode names and shortcodes. Exact
/// aliases rank below exact shortcodes; inflections and typos rank lower still.
fn semantic_alias(query: &str, glyph: &str) -> u8 {
    let groups: &[(&[&str], &[&str])] = &[
        (&["correct", "right", "check", "checked", "yes", "approved", "approve", "confirmation", "confirmed", "success", "done", "complete", "completed"], &["✅", "✔️"]),
        (&["wrong", "incorrect", "error", "failed", "failure", "no", "rejected", "reject", "cancel"], &["❌", "✖️"]),
        (&["happy", "joy", "joyful", "cheerful"], &["😄", "😊"]),
        (&["sad", "unhappy", "sorrow"], &["😢", "😞"]),
        (&["cry", "crying", "tears"], &["😢", "😭"]),
        (&["angry", "anger", "mad"], &["😠", "😡"]),
        (&["love", "affection"], &["❤️", "🥰"]),
        (&["thanks", "thank you", "thankyou", "grateful", "gratitude"], &["🙏"]),
        (&["congratulations", "congrats", "celebrate", "celebration"], &["🎉", "🥳"]),
        (&["idea", "inspiration"], &["💡"]),
        (&["warning", "caution", "danger"], &["⚠️"]),
        (&["question", "confused"], &["❓", "🤔"]),
        (&["thinking", "think"], &["🤔"]),
        (&["fire", "hot"], &["🔥"]),
        (&["good job", "well done", "thumbs up"], &["👍", "👏"]),
    ];
    let mut best = 0;
    for (terms, glyphs) in groups {
        if !glyphs.contains(&glyph) { continue; }
        for term in *terms {
            if *term == query { return 5; }
            if super::emoji_annotations::similar(query, term) { best = 2; }
        }
    }
    best
}

/// Whether `needle` is at the start of a word of `haystack`: "smile" starts "smiling", "mile" does not.
fn starts_a_word(haystack: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = haystack[from..].find(needle) {
        let at = from + offset;
        if haystack[..at].chars().next_back().is_none_or(|character| !character.is_alphanumeric()) {
            return true;
        }
        from = at + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_exact_names_and_shortcodes() {
        assert!(is_exact_query(":HEART:"));
        assert!(is_exact_query("emoji Red Heart"));
        assert!(is_exact_query(":smile"));
        assert!(!is_exact_query("hear"));
        assert!(!is_exact_query("correctly"));
        assert!(!is_exact_query(":"));
    }

    #[test]
    fn finds_a_smiling_face() {
        let hits = search(":smile", 5);
        assert_eq!(hits[0].character, "😄");
        assert_eq!(hits[0].name, "grinning face with smiling eyes");
        assert_eq!(hits[0], search("smile", 5)[0], "the colon is only decoration");
        assert_eq!(search("smile", 2).len(), 2);
        assert!(hits.iter().all(|hit| !hit.character.is_empty() && !hit.name.is_empty()));
    }

    #[test]
    fn finds_common_laughter_aliases() {
        for query in [":haha", "emoji haha", ":LOL:", "laugh", "laughter"] {
            assert_eq!(search(query, 1)[0].character, "😂", "{query}");
        }
        assert_eq!(search(":rofl", 1)[0].character, "🤣");
        assert_eq!(search(":lmao", 1)[0].character, "🤣");
    }

    #[test]
    fn finds_unicode_annotation_keywords_in_english_and_arabic() {
        assert!(search(":liquid", 20).iter().any(|hit| hit.character == "🫠"));
        assert!(search(":فرح", 20).iter().any(|hit| hit.character == "😂"));
        assert_eq!(search(":smile", 1)[0].character, "😄");
    }

    #[test]
    fn finds_conversational_intents_without_changing_exact_shortcodes() {
        let correct = search(":correct", 5);
        let correctly = search(":correctly", 30);
        assert!(correctly.iter().any(|hit| hit.character == "✅"));
        assert!(correctly.iter().any(|hit| hit.character == "✔️"));
        assert!(!correctly.iter().any(|hit| matches!(hit.character.as_str(), "❌" | "✖️")));
        assert!(correct.iter().any(|hit| hit.character == "✅"));
        assert!(correct.iter().any(|hit| hit.character == "✔️"));
        assert!(search("thank you", 5).iter().any(|hit| hit.character == "🙏"));
        assert!(search("wrong", 5).iter().any(|hit| hit.character == "❌"));
        assert_eq!(search(":heart", 1)[0].character, "❤️");
    }

    #[test]
    fn finds_related_terms_inflections_and_typos_across_categories() {
        // "car" connects automobile to other car annotations, while exact
        // annotations remain ahead of related concepts.
        let automobiles = search("automobile", 30);
        assert!(automobiles.iter().any(|hit| hit.character == "🚓"));
        assert!(search("running", 20).iter().any(|hit| hit.character == "🏃"));
        assert!(search("runners", 30).iter().any(|hit| hit.character == "🏃"));
        assert!(search("zebras", 20).iter().any(|hit| hit.character == "🦓"));
        assert!(search("guiter", 20).iter().any(|hit| hit.character == "🎸"));
        assert!(search("brocoli", 20).iter().any(|hit| hit.character == "🥦"));
        assert_eq!(search("heart", 1)[0].character, "❤️");
    }

    #[test]
    fn finds_a_heart() {
        let hits = search("emoji heart", 3);
        assert_eq!(hits[0].character, "❤️");
        assert_eq!(hits[0], search(":heart", 3)[0]);
        assert_eq!(search("emoji red heart", 1)[0].character, "❤️");
        assert!(hits.len() <= 3);
    }

    #[test]
    fn empty_queries_and_nonsense_find_nothing() {
        assert!(search("", 5).is_empty());
        assert!(search("   ", 5).is_empty());
        assert!(search(":", 5).is_empty());
        assert!(search("zzzzzz not an emoji", 5).is_empty());
    }

    #[test]
    fn one_row_per_glyph() {
        let hits = search("heart", 20);
        assert!(!hits.is_empty());
        let mut characters: Vec<&str> = hits.iter().map(|hit| hit.character.as_str()).collect();
        let total = characters.len();
        characters.sort_unstable();
        characters.dedup();
        assert_eq!(characters.len(), total);
    }
}
