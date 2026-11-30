//! Clause-scoped negation shared by status rules and grounded place queries.
//!
//! A negator must be in the same clause as the word it negates. This is
//! deliberately conservative: missing a rare construction is better than
//! filtering out a document the user asked for.

use super::compile::Match;
use super::language::Language;
use super::rules::decision;
use crate::text::MatchText;

fn boundary(c: char) -> bool {
    matches!(
        c,
        '.' | '!' | '?' | ';' | '،' | '؛' | '。' | '！' | '？' | '\n'
    )
}

fn clause_start(source: &str, at: usize) -> usize {
    let mut start = at;
    let mut count = 0;
    for (index, ch) in source[..at].char_indices().rev() {
        if boundary(ch) {
            return index + ch.len_utf8();
        }
        start = index;
        count += 1;
        if count >= 48 {
            break;
        }
    }
    start
}

/// The closest negator wholly inside the clause before `at`.
pub fn before(text: &MatchText<'_>, at: usize) -> Option<Match> {
    let start = clause_start(text.source(), at);
    decision()
        .negators
        .find_all(text)
        .into_iter()
        .filter(|m| m.end <= at && m.start >= start)
        .max_by_key(|m| m.end)
}

/// The first negator after `at` in the same short clause, for suffix negation.
pub fn after(text: &MatchText<'_>, at: usize) -> Option<Match> {
    let source = text.source();
    let rest = &source[at..];
    let limit = rest
        .char_indices()
        .take(16)
        .last()
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0);
    decision()
        .negators
        .find_all(text)
        .into_iter()
        .filter(|m| m.start >= at && m.start.saturating_sub(at) <= limit)
        .min_by_key(|m| m.start)
}

pub fn negated(text: &MatchText<'_>, at: usize, language: Language) -> bool {
    before(text, at).is_some() || (language.negates_after() && after(text, at).is_some())
}

pub fn start_before(text: &MatchText<'_>, at: usize) -> Option<usize> {
    before(text, at).map(|m| m.start)
}

pub fn has_negator(text: &MatchText<'_>) -> bool {
    decision().negators.is_match(text)
}

/// A negator guards an action only when auxiliaries or a short adverb sit
/// between it and the verb. "not draft … edited" is not a negated edit.
pub fn negates_action(text: &MatchText<'_>, at: usize) -> bool {
    let Some(negator) = before(text, at) else {
        return false;
    };
    let between = text.source()[negator.end..at].trim();
    between.is_empty()
        || between.split_whitespace().all(|token| {
            let token = MatchText::new(token);
            decision().auxiliaries.is_match(&token)
                || matches!(
                    token.source().to_ascii_lowercase().as_str(),
                    "recently" | "just"
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(query: &str, at_word: &str) -> bool {
        let text = MatchText::new(query);
        let at = query.find(at_word).unwrap();
        negated(&text, at, Language::En)
    }

    #[test]
    fn negation_is_clause_scoped() {
        assert!(check("the file was not approved", "approved"));
        assert!(check("not the final version", "final"));
        assert!(!check("approved last week. not relevant", "approved"));
        assert!(!check("the file was approved", "approved"));
    }

    #[test]
    fn arabic_prefix_and_egyptian_negators_work() {
        let text = MatchText::new("الملف غير معتمد");
        let at = text.source().find("معتمد").unwrap();
        assert!(negated(&text, at, Language::Ar));
        let text = MatchText::new("الملف مش معتمد");
        let at = text.source().find("معتمد").unwrap();
        assert!(negated(&text, at, Language::Ar));
    }

    #[test]
    fn bengali_suffix_negation_is_found() {
        let text = MatchText::new("নথি অনুমোদিত নয়");
        let at = text.source().find("অনুমোদিত").unwrap();
        assert!(negated(&text, at, Language::Bn));
        let text = MatchText::new("নথি অনুমোদিত");
        let at = text.source().find("অনুমোদিত").unwrap();
        assert!(!negated(&text, at, Language::Bn));
    }

    #[test]
    fn french_post_negator_is_found() {
        let text = MatchText::new("le document n'est pas approuvé");
        let at = text.source().find("approuvé").unwrap();
        assert!(negated(&text, at, Language::Fr));
    }
}
