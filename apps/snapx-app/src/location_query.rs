//! One place for the explicit location prefixes used by the search server and
//! the launcher. Adding a synonym here updates both surfaces.

/// Prefixes that name a location explicitly, with or without a colon.
pub const PREFIXES: &[&str] = &[
    "location",
    "photos-in",
    "photos in",
    "موقع",
    "الموقع",
    "صور-في",
    "صور في",
];

/// Prefixes that request photos at a place, written without a colon.
pub const PHOTO_PREFIXES: &[&str] = &["photos-in", "photos in", "صور-في", "صور في"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parsed<'a> {
    /// The text after the prefix, trimmed. Empty for `"location:"`.
    pub text: &'a str,
    /// True when the user wrote an explicit prefix.
    pub explicit: bool,
}

/// Parse one query. `None` means the query uses an unrelated prefix such as
/// `time:` or `code:`; a plain query is `Some` with `explicit = false`.
pub fn parse(query: &str) -> Option<Parsed<'_>> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    for prefix in PHOTO_PREFIXES {
        if query
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            if let Some(rest) = query
                .get(prefix.len()..)
                .filter(|rest| rest.starts_with(char::is_whitespace))
            {
                return Some(Parsed {
                    text: rest.trim(),
                    explicit: true,
                });
            }
        }
    }
    if let Some((prefix, rest)) = query.split_once(':') {
        if PREFIXES
            .iter()
            .any(|name| prefix.trim().eq_ignore_ascii_case(name))
        {
            return Some(Parsed {
                text: rest.trim(),
                explicit: true,
            });
        }
        return None;
    }
    Some(Parsed {
        text: query,
        explicit: false,
    })
}

/// Whether this query can carry a location. An explicit prefix with no text
/// does not.
pub fn is_candidate(query: &str) -> bool {
    parse(query).is_some_and(|parsed| !parsed.text.is_empty())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_prefixes_are_shared_and_case_insensitive() {
        assert_eq!(
            parse("LOCATION: Cairo"),
            Some(Parsed { text: "Cairo", explicit: true })
        );
        assert_eq!(
            parse("Photos In Cairo"),
            Some(Parsed { text: "Cairo", explicit: true })
        );
        assert_eq!(
            parse("صور في: القاهرة"),
            Some(Parsed { text: "القاهرة", explicit: true })
        );
        assert_eq!(
            parse("photos in Berlin"),
            Some(Parsed { text: "Berlin", explicit: true })
        );
        assert_eq!(
            parse("cAiRo"),
            Some(Parsed { text: "cAiRo", explicit: false })
        );
        assert_eq!(parse("time: Cairo"), None);
        assert_eq!(parse("code: Cairo"), None);
        assert!(!is_candidate("location: "));
        assert!(is_candidate("location: Cairo"));
    }
}
