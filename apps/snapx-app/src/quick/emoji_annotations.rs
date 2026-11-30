//! Local Unicode CLDR emoji annotations, sourced from fcitx5's English and
//! Arabic dictionaries. These are keyword associations, not a general semantic
//! model: concepts absent from CLDR and other languages will not match.
//!
//! The bundled TSV files are a lossless text conversion of the dictionaries;
//! see `emoji_annotations_data/LICENSE-Unicode.txt` for their license.

use std::collections::HashMap;
use std::sync::OnceLock;

const ENGLISH: &str = include_str!("emoji_annotations_data/en.tsv");
const ARABIC: &str = include_str!("emoji_annotations_data/ar.tsv");
const MAX_DATA_BYTES: usize = 1_000_000;
const MAX_ROWS: usize = 5_000;
const MAX_LINE_BYTES: usize = 4_096;
const MAX_QUERY_BYTES: usize = 256;

type Index = HashMap<&'static str, Vec<&'static str>>;
static INDEX: OnceLock<Index> = OnceLock::new();

// Ignore malformed lines rather than letting an unusable resource affect search.
// Each input is bounded before parsing; the bundled files need no filesystem or
// decompression at runtime. Values borrow from the statically embedded data.
fn add_data(index: &mut Index, data: &'static str) {
    if data.len() > MAX_DATA_BYTES {
        return;
    }
    for line in data.lines().take(MAX_ROWS) {
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        let Some((glyph, words)) = line.split_once('\t') else { continue };
        if glyph.is_empty() || glyph.len() > 128 || words.is_empty() || words.contains('\t') {
            continue;
        }
        let terms: Vec<_> = words.split('|').filter(|word| !word.is_empty()).collect();
        if !terms.is_empty() {
            index.entry(glyph).or_default().extend(terms);
        }
    }
}

/// Bundled English and Arabic labels for building the semantic catalog.
pub(super) fn catalog_terms(glyph: &str) -> Vec<&'static str> {
    let index = INDEX.get_or_init(|| {
        let mut index = Index::new();
        add_data(&mut index, ENGLISH);
        add_data(&mut index, ARABIC);
        index
    });
    index.get(glyph).cloned().unwrap_or_default()
}

/// Score the entire catalog once per query. Direct annotation matches rank above
/// morphological and spelling matches; co-occurring CLDR terms provide a weaker
/// related-concept signal. No model, filesystem, or network is needed.
pub(super) fn scores(query: &str) -> HashMap<&'static str, u8> {
    if query.is_empty() || query.len() > MAX_QUERY_BYTES {
        return HashMap::new();
    }
    let index = INDEX.get_or_init(|| {
        let mut index = Index::new();
        add_data(&mut index, ENGLISH);
        add_data(&mut index, ARABIC);
        index
    });
    let words: Vec<_> = query.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
    if words.is_empty() || words.len() > 8 { return HashMap::new(); }
    let mut results = HashMap::new();
    let mut anchors = Vec::new();
    for (&glyph, terms) in index {
        let mut best = 0;
        for term in terms {
            if *term == query {
                best = 5;
                anchors.push(glyph);
                break;
            }
            let term_words: Vec<_> = term.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
            // Every query word must be accounted for, preventing unrelated long
            // phrases from matching because of one common word.
            if words.iter().all(|q| term_words.iter().any(|w| w.starts_with(q))) {
                best = best.max(2);
            } else if words.iter().all(|q| term_words.iter().any(|w| similar(q, w))) {
                best = best.max(2);
            }
        }
        if best > 0 { results.insert(glyph, best); }
    }
    // Terms accompanying an exact match link related concepts in CLDR. Ignore
    // very common terms (e.g. "face") to avoid flooding results with a category.
    if !anchors.is_empty() && anchors.len() <= 40 {
        let mut related = HashMap::<&str, usize>::new();
        for terms in index.values() {
            for term in terms {
                *related.entry(term).or_default() += 1;
            }
        }
        let mut links = std::collections::HashSet::new();
        for glyph in anchors {
            for term in &index[glyph] {
                if *term != query && related.get(term).is_some_and(|count| *count > 1 && *count <= 20) {
                    links.insert(*term);
                }
            }
        }
        for (&glyph, terms) in index {
            if terms.iter().any(|term| links.contains(term)) {
                results.entry(glyph).or_insert(1);
            }
        }
    }
    results
}

// Conservative English inflections and bounded Unicode edit distance. Short
// words are excluded from typo matching to avoid returning unrelated results.
pub(super) fn similar(a: &str, b: &str) -> bool {
    fn stem(s: &str) -> &str {
        for suffix in ["ingly", "edly", "ing", "ied", "ers", "ed", "er", "es", "ly", "s"] {
            if let Some(root) = s.strip_suffix(suffix) {
                if root.chars().count() >= 3 && (!matches!(suffix, "er" | "ers") || root.as_bytes().windows(2).last().is_some_and(|pair| pair[0] == pair[1])) { return root; }
            }
        }
        s
    }
    let (a, b) = (stem(a), stem(b));
    if a == b { return true; }
    // A spelling correction must not erase a negating prefix and invert intent.
    // Compare stems so inflected forms ("incorrectly" / "correct") are covered.
    for prefix in ["un", "in", "im", "il", "ir", "dis", "non"] {
        if a.strip_prefix(prefix) == Some(b) || b.strip_prefix(prefix) == Some(a) {
            return false;
        }
    }
    let ac: Vec<_> = a.chars().collect();
    let bc: Vec<_> = b.chars().collect();
    let max_len = ac.len().max(bc.len());
    if max_len < 4 || max_len > 40 { return false; }
    let limit = if max_len >= 8 { 2 } else { 1 };
    if ac.len().abs_diff(bc.len()) > limit { return false; }
    let mut previous: Vec<usize> = (0..=bc.len()).collect();
    for (i, ca) in ac.iter().enumerate() {
        let mut row = vec![i + 1; bc.len() + 1];
        for (j, cb) in bc.iter().enumerate() {
            row[j + 1] = (previous[j + 1] + 1).min(row[j] + 1).min(previous[j] + usize::from(ca != cb));
        }
        previous = row;
    }
    previous[bc.len()] <= limit
}

#[cfg(test)]
fn score(query: &str, glyph: &str) -> u8 {
    scores(query).get(glyph).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_english_and_arabic_annotations() {
        assert_eq!(score("joy", "😂"), 5);
        assert_eq!(score("فرح", "😂"), 5);
        assert_eq!(score("liquid", "🫠"), 5);
        assert_eq!(score("zebra", "😂"), 0);
        assert_eq!(score("", "😂"), 0);
    }

    #[test]
    fn fuzzy_matching_respects_negation() {
        for (positive, negative) in [("correctly", "incorrect"), ("happy", "unhappy"), ("approve", "disapprove")] {
            assert!(!similar(positive, negative));
            assert!(!similar(negative, positive));
        }
        assert!(similar("guiter", "guitar"));
        assert!(similar("brocoli", "broccoli"));
    }

    #[test]
    fn malformed_and_oversized_data_are_ignored() {
        let mut index = Index::new();
        add_data(&mut index, "broken\n\tterm\n😀\t\n😀\tjoy\tbad\n😀\tjoy|smile\n");
        assert_eq!(index.get("😀").unwrap(), &["joy", "smile"]);
        assert_eq!(index.len(), 1);
        let oversized: &'static str = Box::leak("a".repeat(MAX_DATA_BYTES + 1).into_boxed_str());
        add_data(&mut index, oversized);
        assert_eq!(index.len(), 1);
    }
}
