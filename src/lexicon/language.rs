//! Languages and the small grammatical differences the compiled rules need.
//!
//! Lexemes live in `assets/lexicon/decision/*.tsv`; word order and attachment
//! stay here because a translator must never write a regex or a matcher.

/// Languages the decision lexicon knows. `ar` carries both Modern Standard
/// Arabic and Egyptian Arabic surface forms; `arz` is accepted as an alias.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Language {
    En,
    Ar,
    Zh,
    Es,
    Fr,
    Pt,
    De,
    Ru,
    Hi,
    Bn,
    Ja,
    Ko,
    It,
    Tr,
    Id,
    Ur,
}

/// How a phrase meets the text around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    /// A whole word: `\bphrase\b`.
    Word,
    /// The start of a word, for scripts that attach endings (Arabic, Indic).
    Prefix,
    /// No word boundary, for scripts written without spaces (Chinese, Japanese).
    Substring,
}

impl Boundary {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "word" => Some(Self::Word),
            "prefix" => Some(Self::Prefix),
            "substring" | "sub" => Some(Self::Substring),
            _ => None,
        }
    }
}

impl Language {
    pub const ALL: [Self; 16] = [
        Self::En,
        Self::Ar,
        Self::Zh,
        Self::Es,
        Self::Fr,
        Self::Pt,
        Self::De,
        Self::Ru,
        Self::Hi,
        Self::Bn,
        Self::Ja,
        Self::Ko,
        Self::It,
        Self::Tr,
        Self::Id,
        Self::Ur,
    ];

    /// The gate: every mandatory rule id must have a phrase in every one of
    /// these. They are the first ten of `query_target::SUPPORTED_LANGUAGES`,
    /// so the decision layer cannot claim more than the noun catalog.
    pub const REQUIRED: [Self; 10] = [
        Self::En,
        Self::Ar,
        Self::Zh,
        Self::Es,
        Self::Fr,
        Self::Pt,
        Self::De,
        Self::Ru,
        Self::Hi,
        Self::Bn,
    ];

    pub const EXTENDED: [Self; 6] = [Self::Ja, Self::Ko, Self::It, Self::Tr, Self::Id, Self::Ur];

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ar => "ar",
            Self::Zh => "zh",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::Pt => "pt",
            Self::De => "de",
            Self::Ru => "ru",
            Self::Hi => "hi",
            Self::Bn => "bn",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::It => "it",
            Self::Tr => "tr",
            Self::Id => "id",
            Self::Ur => "ur",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "en" => Some(Self::En),
            // `arz` (Egyptian Arabic) shares the Arabic tables.
            "ar" | "arz" => Some(Self::Ar),
            "zh" | "zh-cn" | "zh-hans" => Some(Self::Zh),
            "es" => Some(Self::Es),
            "fr" => Some(Self::Fr),
            "pt" => Some(Self::Pt),
            "de" => Some(Self::De),
            "ru" => Some(Self::Ru),
            "hi" => Some(Self::Hi),
            "bn" => Some(Self::Bn),
            "ja" => Some(Self::Ja),
            "ko" => Some(Self::Ko),
            "it" => Some(Self::It),
            "tr" => Some(Self::Tr),
            "id" => Some(Self::Id),
            "ur" => Some(Self::Ur),
            _ => None,
        }
    }

    pub fn boundary(self) -> Boundary {
        match self {
            Self::Ar | Self::Hi | Self::Bn => Boundary::Prefix,
            Self::Zh | Self::Ja => Boundary::Substring,
            _ => Boundary::Word,
        }
    }

    /// Scripts that can negate after the word ("অনুমোদিত নয়", "स्वीकृत नहीं").
    pub fn negates_after(self) -> bool {
        matches!(self, Self::Bn | Self::Hi | Self::Ja)
    }

    /// Whether a phrase of this language is matched as a prefix of a word.
    pub fn is_prefix(self) -> bool {
        self.boundary() == Boundary::Prefix
    }
}

/// Language inferred from the script of a phrase, for the kind catalog which
/// does not carry a language code.
pub fn language_for_phrase(phrase: &str) -> Language {
    phrase
        .chars()
        .find_map(|c| match c as u32 {
            0x0600..=0x06ff => Some(Language::Ar),
            0x0980..=0x09ff => Some(Language::Bn),
            0x0900..=0x097f => Some(Language::Hi),
            _ => None,
        })
        .unwrap_or(Language::En)
}

/// Boundary inferred from the script of a phrase, for the kind catalog which
/// does not carry a language code.
pub fn boundary_for_phrase(phrase: &str) -> Boundary {
    if phrase
        .chars()
        .any(|c| matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff))
    {
        Boundary::Substring
    } else if crate::text::inflects(phrase) {
        Boundary::Prefix
    } else {
        Boundary::Word
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_languages_are_the_first_ten_of_the_catalog() {
        assert_eq!(Language::REQUIRED.len(), 10);
        assert_eq!(Language::REQUIRED[0], Language::En);
        assert_eq!(Language::REQUIRED[9], Language::Bn);
        assert!(Language::REQUIRED.contains(&Language::Ar));
        assert!(Language::EXTENDED.contains(&Language::Ja));
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
        assert_eq!(Language::from_code("arz"), Some(Language::Ar));
        assert_eq!(Language::from_code("zh-CN"), Some(Language::Zh));
        assert_eq!(Language::from_code("xx"), None);
    }

    #[test]
    fn script_attachment_rules_are_explicit() {
        assert_eq!(Language::En.boundary(), Boundary::Word);
        assert_eq!(Language::Ar.boundary(), Boundary::Prefix);
        assert_eq!(Language::Hi.boundary(), Boundary::Prefix);
        assert_eq!(Language::Bn.boundary(), Boundary::Prefix);
        assert_eq!(Language::Zh.boundary(), Boundary::Substring);
        assert_eq!(Language::Ja.boundary(), Boundary::Substring);
        assert!(Language::Bn.negates_after());
        assert!(Language::Hi.negates_after());
        assert!(!Language::En.negates_after());
    }
}
