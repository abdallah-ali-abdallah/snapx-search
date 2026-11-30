//! Compile the embedded TSV lexemes into one regex per canonical id.
//!
//! The regexes run on `text::MatchText`, which folds case, accents and Arabic
//! spelling variants while retaining a map back to source byte spans.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use regex::Regex;

use super::language::{boundary_for_phrase, language_for_phrase, Boundary, Language};
use crate::text::{self, MatchText};

/// One rule hit, in source byte offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub id: &'static str,
    pub start: usize,
    pub end: usize,
}

impl Match {
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
}

/// One concept group: all surface forms of every canonical id.
pub struct Group {
    pub name: &'static str,
    ids: BTreeMap<&'static str, Regex>,
    /// Folded surface forms, boundary mode and language, for extending a
    /// prefix match and for language-specific negation.
    phrases: Vec<(String, Boundary, Language)>,
    /// language -> id -> surface forms, for the coverage gate.
    entries: BTreeMap<Language, BTreeMap<&'static str, usize>>,
    pub required: bool,
}

impl std::fmt::Debug for Group {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Group")
            .field("name", &self.name)
            .field("ids", &self.ids.keys().collect::<Vec<_>>())
            .field("required", &self.required)
            .finish()
    }
}

impl Group {
    pub fn ids(&self) -> impl Iterator<Item = &&'static str> {
        self.ids.keys()
    }

    pub fn count(&self, language: Language, id: &str) -> usize {
        self.entries
            .get(&language)
            .and_then(|ids| ids.get(id))
            .copied()
            .unwrap_or(0)
    }

    pub fn total(&self) -> usize {
        self.entries
            .values()
            .flat_map(|ids| ids.values())
            .sum()
    }

    fn phrase_for(&self, matched: &str) -> Option<&(String, Boundary, Language)> {
        let folded = text::folded(matched);
        let stripped = strip_arabic_prefixes(&folded);
        self.phrases
            .iter()
            .filter(|(phrase, _, _)| {
                folded == *phrase
                    || stripped == *phrase
                    || folded.starts_with(phrase.as_str())
                    || stripped.starts_with(phrase.as_str())
            })
            .max_by_key(|(phrase, _, _)| phrase.len())
    }

    fn mode_of(&self, matched: &str) -> Option<Boundary> {
        self.phrase_for(matched).map(|(_, boundary, _)| *boundary)
    }

    pub fn language_of(&self, matched: &str) -> Option<Language> {
        self.phrase_for(matched).map(|(_, _, language)| *language)
    }

    pub fn find_all(&self, text: &MatchText<'_>) -> Vec<Match> {
        let mut found: Vec<(usize, usize, &'static str)> = Vec::new();
        let folded = text.as_str();
        for (id, pattern) in &self.ids {
            for captures in pattern.captures_iter(folded) {
                let Some(m) = captures.get(1) else { continue };
                let (mut start, mut stop) = (m.start(), m.end());
                // The Arabic prefix pattern consumes the separator before the
                // word; the reported span starts at the word itself.
                let matched = &folded[start..stop];
                let trimmed = matched.trim_start_matches(|c: char| !text::is_word_char(c));
                start += matched.len() - trimmed.len();
                // Arabic and Indic scripts attach endings to the word; the
                // regex finds the stem, and the span must cover the word.
                if self.mode_of(&folded[start..stop]) == Some(Boundary::Prefix) {
                    let extra: usize = folded[stop..]
                        .chars()
                        .take_while(|c| text::is_word_char(*c))
                        .map(char::len_utf8)
                        .sum();
                    stop += extra;
                }
                found.push((start, stop, id));
            }
        }
        // At one position the longest id wins ("last week" over a shorter form).
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        let mut end = 0;
        let mut out = Vec::new();
        for (start, stop, id) in found {
            if start < end {
                continue;
            }
            end = stop;
            let span = text.span(start..stop);
            out.push(Match {
                id,
                start: span.start,
                end: span.end,
            });
        }
        out
    }

    pub fn find(&self, text: &MatchText<'_>) -> Option<Match> {
        self.find_all(text).into_iter().next()
    }

    pub fn is_match(&self, text: &MatchText<'_>) -> bool {
        self.ids.values().any(|pattern| pattern.is_match(text.as_str()))
    }

    /// A hit that starts after only whitespace, for command wrappers.
    pub fn find_at_start(&self, text: &MatchText<'_>) -> Option<Match> {
        self.find_all(text)
            .into_iter()
            .find(|m| text.source()[..m.start].trim().is_empty())
    }

    /// A hit that ends at `at` (or with whitespace before it), for "and"/"but".
    /// Prefix/word connectors must start at a word boundary, so the Arabic
    /// conjunction و does not match the same letter inside المسودة.
    pub fn ending_at(&self, text: &MatchText<'_>, at: usize) -> Option<Match> {
        let source = text.source();
        self.find_all(text)
            .into_iter()
            .filter(|m| m.end <= at && source[m.end..at].trim().is_empty())
            .filter(|m| {
                source[..m.start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !text::is_word_char(c))
                    || self.mode_of(&source[m.start..m.end]) == Some(Boundary::Substring)
            })
            .max_by_key(|m| m.end)
    }

    /// A hit whose start is `at` after whitespace, for a kind after a wrapper.
    pub fn starting_at(&self, text: &MatchText<'_>, at: usize) -> Option<Match> {
        self.find_all(text)
            .into_iter()
            .find(|m| m.start >= at && text.source()[at..m.start].trim().is_empty())
    }
}

/// Parse one embedded TSV. Panics with the file, line and reason on a bad row;
/// the coverage tests exercise every file at build time in CI.
pub fn load(
    source: &'static str,
    name: &'static str,
    allowed: &'static [&'static str],
    required: bool,
) -> Group {
    let mut rows: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut phrases: Vec<(String, Boundary, Language)> = Vec::new();
    let mut entries: BTreeMap<Language, BTreeMap<&'static str, usize>> = BTreeMap::new();
    let mut seen: HashMap<String, &'static str> = HashMap::new();
    for (number, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if !(3..=4).contains(&fields.len()) {
            panic!(
                "{name}.tsv:{}: expected lang<TAB>id<TAB>phrase[<TAB>word|prefix|substring]",
                number + 1
            );
        }
        let language = Language::from_code(fields[0])
            .unwrap_or_else(|| panic!("{name}.tsv:{}: unknown language {}", number + 1, fields[0]));
        let id = allowed
            .iter()
            .copied()
            .find(|id| *id == fields[1])
            .unwrap_or_else(|| panic!("{name}.tsv:{}: unknown id {}", number + 1, fields[1]));
        let boundary = fields
            .get(3)
            .filter(|mode| !mode.trim().is_empty() && **mode != "-")
            .map(|mode| {
                Boundary::parse(mode)
                    .unwrap_or_else(|| panic!("{name}.tsv:{}: unknown boundary {mode}", number + 1))
            })
            .unwrap_or_else(|| language.boundary());
        let phrase = fields[2].trim();
        if phrase.is_empty() || phrase.chars().count() > 80 {
            panic!("{name}.tsv:{}: empty or overlong phrase", number + 1);
        }
        let folded = text::folded(phrase);
        if folded.trim().is_empty() {
            panic!("{name}.tsv:{}: phrase folds to nothing", number + 1);
        }
        if let Some(previous) = seen.get(&folded).copied() {
            if previous != id {
                panic!(
                    "{name}.tsv:{}: '{phrase}' maps to both {previous} and {id}",
                    number + 1
                );
            }
            // The same spelling can legitimately cover two languages ("final"
            // in English, Spanish and Portuguese); the regex is shared but the
            // coverage gate still counts each language.
            *entries
                .entry(language)
                .or_default()
                .entry(id)
                .or_insert(0) += 1;
            continue;
        }
        seen.insert(folded.clone(), id);
        phrases.push((folded.clone(), boundary, language));
        rows.entry(id)
            .or_default()
            .push(pattern(&folded, language, boundary));
        *entries
            .entry(language)
            .or_default()
            .entry(id)
            .or_insert(0) += 1;
    }
    if rows.is_empty() {
        panic!("{name}.tsv: no rows");
    }
    compile(name, rows, phrases, entries, required)
}

/// Compile a set of phrase/id pairs whose language is inferred from the script.
pub fn from_pairs(
    name: &'static str,
    pairs: impl IntoIterator<Item = (&'static str, &'static str)>,
    allowed: &'static [&'static str],
    required: bool,
) -> Group {
    let mut rows: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut phrases: Vec<(String, Boundary, Language)> = Vec::new();
    let mut seen: HashMap<String, &'static str> = HashMap::new();
    for (phrase, id) in pairs {
        if !allowed.contains(&id) {
            continue;
        }
        let folded = text::folded(phrase);
        if folded.trim().is_empty() {
            continue;
        }
        if let Some(previous) = seen.get(&folded).copied() {
            if previous != id {
                continue;
            }
            continue;
        }
        seen.insert(folded.clone(), id);
        let language = language_for_phrase(&folded);
        let boundary = boundary_for_phrase(&folded);
        phrases.push((folded.clone(), boundary, language));
        rows.entry(id)
            .or_default()
            .push(pattern(&folded, language, boundary));
    }
    compile(name, rows, phrases, BTreeMap::new(), required)
}

fn compile(
    name: &'static str,
    rows: BTreeMap<&'static str, Vec<String>>,
    phrases: Vec<(String, Boundary, Language)>,
    entries: BTreeMap<Language, BTreeMap<&'static str, usize>>,
    required: bool,
) -> Group {
    let mut ids = BTreeMap::new();
    for (id, patterns) in rows {
        let mut unique: Vec<String> = patterns;
        unique.sort();
        unique.dedup();
        // One capture group around the whole alternation: the matched group is
        // always 1, whichever language's surface form matched.
        let expression = format!("(?i)({})", unique.join("|"));
        let pattern = Regex::new(&expression)
            .unwrap_or_else(|error| panic!("{name}: invalid pattern for {id}: {error}"));
        ids.insert(id, pattern);
    }
    Group {
        name,
        ids,
        phrases,
        entries,
        required,
    }
}

/// Arabic proclitics that can precede a stem: conjunction و/ف, prepositions
/// ب/ل/ك, and the definite article ال (assimilated as لل).
fn strip_arabic_prefixes(value: &str) -> &str {
    let value = value.strip_prefix("لل").unwrap_or(value);
    let value = ["و", "ف", "ب", "ل", "ك"]
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .unwrap_or(value);
    value.strip_prefix("ال").unwrap_or(value)
}

fn pattern(folded: &str, language: Language, boundary: Boundary) -> String {
    let body = folded
        .split_whitespace()
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join(r"\s+");
    let starts_word = folded.chars().next().is_some_and(text::is_word_char);
    let ends_word = folded.chars().next_back().is_some_and(text::is_word_char);
    match boundary {
        Boundary::Word => match (starts_word, ends_word) {
            (true, true) => format!(r"\b{body}\b"),
            (true, false) => format!(r"\b{body}"),
            (false, true) => format!(r"{body}\b"),
            (false, false) => body,
        },
        // Arabic attaches the definite article to the word. Consume a leading
        // non-letter (or the start) and make the article part of the match.
        // Arabic can attach conjunctions, prepositions and the article to the
        // stem, and Egyptian negation can be concatenated ("ومشالمسودة").
        // Do not require a word boundary before the stem; the stems are
        // distinctive and this is the same recall the old regexes had.
        Boundary::Prefix if language == Language::Ar => {
            format!(r"(?:[وفبلك])?(?:ال|لل)?{body}")
        }
        Boundary::Prefix => {
            if starts_word {
                format!(r"\b{body}")
            } else {
                body
            }
        }
        Boundary::Substring => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(group: &Group, source: &str) -> Vec<(&'static str, String)> {
        let text = MatchText::new(source);
        group
            .find_all(&text)
            .into_iter()
            .map(|m| (m.id, source[m.start..m.end].to_owned()))
            .collect()
    }

    #[test]
    fn whole_words_do_not_split_compounds() {
        let group = load(
            "en\tmodified\tmodified\n",
            "test",
            &["modified"],
            true,
        );
        assert_eq!(matches(&group, "modified document").len(), 1);
        assert!(matches(&group, "unmodified document").is_empty());
        assert!(matches(&group, "modifiedness").is_empty());
    }

    #[test]
    fn prefixes_keep_inflections_and_original_spans() {
        let group = load("ar\tapproved\tمعتمد\n", "test", &["approved"], true);
        let hits = matches(&group, "الملف معتمدة");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "approved");
        assert_eq!(hits[0].1, "معتمدة");
    }

    #[test]
    fn folds_shadda_and_alef_variants() {
        let group = load("ar\tmodified\tمعدّل\n", "test", &["modified"], true);
        assert_eq!(matches(&group, "تم معدل الملف").len(), 1);
        assert_eq!(matches(&group, "تم معدّل الملف").len(), 1);
        assert_eq!(matches(&group, "تم معدّل الملف")[0].0, "modified");
    }

    #[test]
    fn longest_match_wins_and_spans_map_back() {
        let group = load(
            "en\tprevious_calendar_week\tlast week\nen\tprevious_calendar_week\tweek\n",
            "test",
            &["previous_calendar_week"],
            true,
        );
        let text = MatchText::new("the last week report");
        let hit = group.find(&text).unwrap();
        assert_eq!(&text.source()[hit.start..hit.end], "last week");
    }

    #[test]
    fn chinese_matches_without_spaces_and_reports_source() {
        let group = load("zh\tapproved\t已批准\n", "test", &["approved"], true);
        let hits = matches(&group, "文件已批准。");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, "已批准");
    }

    #[test]
    fn starting_at_only_accepts_whitespace_before_the_hit() {
        let group = load("en\tdoc\tdocument\n", "test", &["doc"], true);
        let text = MatchText::new("find the document");
        assert_eq!(group.starting_at(&text, 9).map(|m| m.start), Some(9));
        assert!(group.starting_at(&text, 0).is_none());
    }
}
