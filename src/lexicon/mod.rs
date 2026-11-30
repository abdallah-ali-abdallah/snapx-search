//! Compiled multilingual lexemes for deterministic query rules.
//!
//! The data lives in `assets/lexicon/decision/*.tsv`; grammar lives in
//! `language.rs`. `decision.rs` and `decision/router.rs` consume this module,
//! and `place_query` shares its negation helper. Nothing here calls a model.

pub mod compile;
pub mod coverage;
pub mod kinds;
pub mod language;
pub mod negation;
mod rules;

pub use compile::{Group, Match};
pub use language::{Boundary, Language};
pub use rules::{decision, RuleSet, STATUS_IDS, VERSION};

/// Remove one leading command wrapper and one article. `None` means the query
/// did not start with a wrapper.
pub fn strip_wrapper(query: &str) -> Option<&str> {
    let rules = decision();
    let text = crate::text::MatchText::new(query);
    let wrapper = rules.wrappers.find_at_start(&text)?;
    let rest = query[wrapper.end..].trim_start();
    let article_text = crate::text::MatchText::new(rest);
    let rest = rules
        .articles
        .find_at_start(&article_text)
        .map(|article| rest[article.end..].trim_start())
        .unwrap_or(rest);
    Some(rest)
}
