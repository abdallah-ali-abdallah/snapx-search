//! Supplemental lexical evidence. The main Porter index still owns words and exact phrases.

use super::{folded, marked_snippet, matches_folded, needle, Folded};
use regex::Regex;
use std::fmt::Write;
use std::ops::Range;
use std::sync::LazyLock;

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Han}+|[\p{L}\p{M}\p{N}&&[^\p{Han}ʼ]]+").unwrap());
static HAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{Han}+$").unwrap());
static HAN_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Han}").unwrap());
static ELISION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:[cdjlmnst]|qu|jusqu|lorsqu|puisqu)[’'ʼ]\p{L}").unwrap());

const GERMAN_ROOT: &[(&str, &[&str])] = &[
    ("angebot", &["angebot", "angebote", "angeboten", "angebots"]),
    (
        "bestaetigung",
        &[
            "bestatigung",
            "bestatigungen",
            "bestaetigung",
            "bestaetigungen",
        ],
    ),
    (
        "entscheidung",
        &["entscheidung", "entscheidungen", "entscheidungs"],
    ),
    ("kunde", &["kunden", "kunde"]),
    (
        "kuendigung",
        &["kundigung", "kundigungen", "kuendigung", "kuendigungen"],
    ),
    ("miete", &["miet", "miete", "mieten"]),
    ("planung", &["planung", "planungen"]),
    ("protokoll", &["protokoll", "protokolle", "protokolls"]),
    ("rechnung", &["rechnung", "rechnungen", "rechnungs"]),
    ("termin", &["termin", "termine", "terminen", "termins"]),
    ("vereinbarung", &["vereinbarung", "vereinbarungen"]),
    (
        "verlaengerung",
        &[
            "verlangerung",
            "verlangerungen",
            "verlaengerung",
            "verlaengerungen",
        ],
    ),
    (
        "vertrag",
        &["vertrag", "vertrage", "vertragen", "vertrages", "vertrags"],
    ),
    ("zahlung", &["zahlung", "zahlungen", "zahlungs"]),
];

// Fast rejection on ordinary English passages. Accented variants also enter through
// the umlaut branch, before the same spelling folds used for the root table.
static POSSIBLE: LazyLock<Regex> = LazyLock::new(|| {
    let roots = GERMAN_ROOT
        .iter()
        .flat_map(|(_, forms)| forms.iter().copied())
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!(
        r"(?i)[\p{{Han}}\u{{0621}}-\u{{064a}}äöüß]|(?:{roots})\b"
    ))
    .unwrap()
});

fn elision(prefix: &str, following: &str) -> bool {
    matches!(
        prefix,
        "c" | "d" | "j" | "l" | "m" | "n" | "s" | "t" | "qu" | "jusqu" | "lorsqu" | "puisqu"
    ) && following
        .strip_prefix(['’', '\'', 'ʼ'])
        .is_some_and(|rest| rest.starts_with(char::is_alphabetic))
}

/// Split scripts at the same boundaries as the supplemental index. French
/// function particles immediately before an apostrophe don't count as subjects.
pub(crate) fn query_words(normalized: &str) -> impl Iterator<Item = &str> {
    WORD.find_iter(normalized).filter_map(|part| {
        let word = part.as_str();
        (!elision(word, &normalized[part.end()..])).then_some(word)
    })
}

pub(crate) fn query_needs_special_words(text: &str) -> bool {
    ELISION.is_match(text) || has_han(text)
}

pub(crate) fn has_han(text: &str) -> bool {
    HAN_ANY.is_match(text)
}

pub(crate) fn has_potential_aliases(text: &str) -> bool {
    POSSIBLE.is_match(text)
}

fn arabic_root(word: &str) -> Option<&str> {
    if word.len() < 6 || !word.chars().all(|ch| matches!(ch, 'ء'..='غ' | 'ف'..='ي')) {
        return None;
    }
    // Definite article, optionally preceded by a conjunction and/or preposition.
    // The article loses its alef after ل. Require three remaining letters.
    let conjunction = word.strip_prefix(['و', 'ف']).unwrap_or(word);
    const PREFIXES: &[&str] = &["بال", "كال", "لل", "ال"];
    for surface in [conjunction, word] {
        for prefix in PREFIXES {
            if let Some(root) = surface.strip_prefix(prefix).filter(|root| root.len() >= 6) {
                return Some(root);
            }
        }
    }
    Some(word)
}

fn german_head(word: &str) -> Option<(&str, &'static str)> {
    GERMAN_ROOT
        .iter()
        .flat_map(|(root, forms)| forms.iter().map(move |form| (*root, *form)))
        .filter_map(|(root, form)| word.strip_suffix(form).map(|prefix| (prefix, root)))
        .filter(|(prefix, _)| prefix.is_empty() || prefix.len() >= 3)
        .min_by_key(|(prefix, _)| prefix.len())
}

// Use a small set of unambiguous domain heads. For a recognized suffix,
// recursively split the remaining prefix, trimming a linking s when it belongs
// to a recognized component. Arbitrary Latin infixes never become search terms.
fn german_aliases(word: &str) -> Vec<String> {
    if word.len() < 4 || !word.chars().all(char::is_alphabetic) || !POSSIBLE.is_match(word) {
        return Vec::new();
    }
    let folded = folded(word).replace('ß', "ss");
    let mut suffix = folded.as_str();
    let mut aliases = Vec::new();
    while let Some((prefix, root)) = german_head(suffix) {
        aliases.push(format!("{prefix}{root}"));
        if prefix.is_empty() {
            break;
        }
        aliases.push(root.to_string());
        suffix = prefix;
    }
    aliases
}

fn german_query_forms(word: &str) -> Vec<String> {
    let aliases = german_aliases(word);
    let Some(whole) = aliases.first() else {
        return Vec::new();
    };
    // The two halves of the compound may also occur as separate words in a passage.
    match aliases.as_slice() {
        [_, head, prefix, ..] => vec![whole.clone(), head.clone(), prefix.clone()],
        _ => vec![whole.clone()],
    }
}

fn han_grams(word: &str, out: &mut String) {
    let mut chars = word.chars();
    let Some(mut previous) = chars.next() else {
        return;
    };
    for ch in chars {
        if !out.is_empty() {
            out.push(' ');
        }
        // ASCII keeps newer Han characters searchable under SQLite's Unicode 6.1 tokenizer.
        let _ = write!(out, "h{:06x}{:06x}", previous as u32, ch as u32);
        previous = ch;
    }
}

fn add_alias(out: &mut String, namespace: char, word: &str) {
    if !out.is_empty() {
        out.push(' ');
    }
    out.push(namespace);
    out.push_str(word);
}

fn mixed_word(word: &str) -> bool {
    (2..=40).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn adjacent_han(word: Range<usize>, text: &str) -> bool {
    text[..word.start]
        .chars()
        .next_back()
        .into_iter()
        .chain(text[word.end..].chars().next())
        .any(|ch| has_han(ch.encode_utf8(&mut [0; 4])))
}

/// Stored aliases for a normalized name or passage. A separator between Han runs
/// prevents a phrase of overlapping bigrams from crossing punctuation or spaces.
pub(crate) fn index_text(text: &str) -> String {
    if !POSSIBLE.is_match(text) {
        return String::new();
    }
    let mut out = String::new();
    for part in WORD.find_iter(text) {
        let word = part.as_str();
        if HAN.is_match(word) && word.len() >= 6 {
            if !out.is_empty() {
                out.push_str(" z");
            }
            han_grams(word, &mut out);
        } else if let Some(root) = arabic_root(word) {
            add_alias(&mut out, 'a', root);
        } else {
            if mixed_word(word) && adjacent_han(part.range(), text) {
                add_alias(&mut out, 'm', &word.to_ascii_lowercase());
            }
            for alias in german_aliases(word) {
                add_alias(&mut out, 'g', &alias);
            }
        }
    }
    out
}

/// One supplemental pattern per primary term; callers merge the sources before
/// calculating term coverage.
pub(crate) fn pattern(term: &str, literal: bool, mixed: bool) -> Option<String> {
    if HAN.is_match(term) {
        let mut grams = String::new();
        han_grams(term, &mut grams);
        return (!grams.is_empty()).then(|| format!("\"{grams}\""));
    }
    if literal {
        return None;
    }
    if let Some(root) = arabic_root(term) {
        return Some(format!("\"a{root}\"*"));
    }
    if mixed && mixed_word(term) {
        return Some(format!("\"m{term}\""));
    }
    match german_query_forms(term).as_slice() {
        [whole, head, prefix] => Some(format!("(\"g{whole}\" OR (\"g{head}\" AND \"g{prefix}\"))")),
        [whole] => Some(format!("\"g{whole}\"")),
        _ => None,
    }
}

/// Source spelling, including Arabic vowel marks, when a matching alias has no
/// useful snippet in the main FTS table.
pub(crate) fn snippet(source: &str, terms: &[String], literal: bool) -> Option<String> {
    let folded = Folded::new(source);
    let mut spans: Vec<Range<usize>> = Vec::new();
    for term in terms {
        if HAN.is_match(term) {
            let term = needle(term);
            spans.extend(
                folded
                    .chars
                    .windows(term.len())
                    .enumerate()
                    .filter(|(_, chars)| *chars == term.as_slice())
                    .map(|(i, _)| folded.origin[i].start..folded.origin[i + term.len() - 1].end),
            );
        } else {
            spans.extend(matches_folded(
                &needle(term),
                &folded,
                source,
                super::inflects(term),
            ));
        }
    }
    if !literal {
        let normalized = super::MatchText::new(source);
        let arabic_queries: Vec<_> = terms.iter().filter_map(|term| arabic_root(term)).collect();
        let german_queries: Vec<_> = terms
            .iter()
            .flat_map(|term| german_query_forms(term))
            .collect();
        let mixed = terms.iter().any(|term| HAN.is_match(term));
        for part in WORD.find_iter(normalized.as_str()) {
            let word = part.as_str();
            let arabic = !arabic_queries.is_empty()
                && arabic_root(word)
                    .is_some_and(|root| arabic_queries.iter().any(|term| root.starts_with(term)));
            let german = !german_queries.is_empty()
                && german_aliases(word)
                    .iter()
                    .any(|alias| german_queries.contains(alias));
            let mixed_match = mixed
                && mixed_word(word)
                && adjacent_han(part.range(), normalized.as_str())
                && terms.iter().any(|term| term == word);
            if arabic || german || mixed_match {
                let mut span = normalized.span(part.range());
                span.end += source[span.end..]
                    .chars()
                    .take_while(|ch| unicode_normalization::char::is_combining_mark(*ch))
                    .map(char::len_utf8)
                    .sum::<usize>();
                spans.push(span);
            }
        }
    }
    marked_snippet(source, spans, 12, Some(120))
}
