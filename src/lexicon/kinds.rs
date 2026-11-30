//! File-kind nouns. The catalog stays in `query_target`; this module compiles
//! it once for boundary-aware matching anywhere in a query.

use std::sync::LazyLock;

use super::compile::{from_pairs, Group};
use crate::text::MatchText;

/// The kinds the decision model can request.
pub const IDS: &[&str] = &["image", "screenshot", "audio", "video", "pdf", "doc"];

static KINDS: LazyLock<Group> = LazyLock::new(|| {
    let pairs = crate::query_target::kind_words().filter(|pair| IDS.contains(&pair.1));
    from_pairs("kinds", pairs, IDS, false)
});

pub fn group() -> &'static Group {
    &KINDS
}

/// Whether `query` names `kind` anywhere, with the catalog's script rules.
pub fn matches(query: &str, kind: &str) -> bool {
    let text = MatchText::new(query);
    group().find_all(&text).iter().any(|m| m.id == kind)
}

/// The kind named at the start of `query`, for "find photos …".
pub fn at_start(query: &str) -> Option<&'static str> {
    let text = MatchText::new(query);
    group().find_at_start(&text).map(|m| m.id)
}

/// Whether a whole token is a file-kind noun, for separating "photos without
/// snow in Berlin" (snow is a subject) from "no photos in Berlin".
pub fn is_kind_word(word: &str) -> bool {
    let text = MatchText::new(word);
    group()
        .find_all(&text)
        .iter()
        .any(|m| m.start == 0 && m.end == word.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_boundary_aware() {
        assert!(matches("the pdf invoice", "pdf"));
        assert!(!matches("pdfreader source", "pdf"));
        assert!(matches("my photos from Berlin", "image"));
        assert!(matches("صور من برلين", "image"));
        assert!(matches("屏幕截图", "screenshot"));
        assert!(!matches("a document about pdfs", "image"));
    }

    #[test]
    fn kind_at_start_uses_the_catalog() {
        assert_eq!(at_start("photos from Berlin"), Some("image"));
        assert_eq!(at_start("pdf files"), Some("pdf"));
        assert_eq!(at_start("vacation photos"), None);
        assert_eq!(at_start("المستند اللي اتعدل"), Some("doc"));
        assert_eq!(
            crate::lexicon::strip_wrapper("هات المستند اللي اتعدل"),
            Some("مستند اللي اتعدل")
        );
        assert!(is_kind_word("photos"));
        assert!(is_kind_word("الصور"));
        assert!(!is_kind_word("snow"));
    }
}
