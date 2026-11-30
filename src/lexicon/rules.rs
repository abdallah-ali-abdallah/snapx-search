//! The compiled decision lexicon. Data lives in `assets/lexicon/decision/`.

use std::sync::LazyLock;

use super::compile::{load, Group};

pub const VERSION: u64 = 1;

pub const PERIOD_IDS: &[&str] = &[
    "today",
    "yesterday",
    "rolling_7_days",
    "previous_calendar_week",
    "previous_calendar_month",
    "previous_calendar_year",
];
pub const STATUS_IDS: &[&str] = &[
    "approved",
    "rejected",
    "pending",
    "draft",
    "final",
    "cancelled",
    "open",
    "closed",
];
pub const MODIFIED_IDS: &[&str] = &["modified"];
pub const MODIFY_VERB_IDS: &[&str] = &["modify"];
pub const CREATED_IDS: &[&str] = &["created"];
pub const NEGATOR_IDS: &[&str] = &["negator"];
pub const AUXILIARY_IDS: &[&str] = &["auxiliary"];
pub const WRAPPER_IDS: &[&str] = &["wrapper"];
pub const CONTENT_IDS: &[&str] = &["content"];
pub const IRRELEVANT_IDS: &[&str] = &["irrelevant"];
pub const MTIME_IDS: &[&str] = &["mtime"];
pub const DIFFERENT_IDS: &[&str] = &["different"];
pub const ARTICLE_IDS: &[&str] = &["article"];
pub const CONNECTOR_IDS: &[&str] = &["connector"];

pub struct RuleSet {
    pub periods: Group,
    pub statuses: Group,
    pub modified: Group,
    pub modify_verbs: Group,
    pub created: Group,
    pub negators: Group,
    pub auxiliaries: Group,
    pub wrappers: Group,
    pub content: Group,
    pub irrelevant: Group,
    pub mtime: Group,
    pub different: Group,
    pub articles: Group,
    pub connectors: Group,
}

macro_rules! data {
    ($path:literal, $name:literal, $ids:expr, $required:literal) => {
        load(include_str!(concat!("../../assets/lexicon/decision/", $path)), $name, $ids, $required)
    };
}

static RULES: LazyLock<RuleSet> = LazyLock::new(|| RuleSet {
    periods: data!("periods.tsv", "periods", PERIOD_IDS, true),
    statuses: data!("statuses.tsv", "statuses", STATUS_IDS, true),
    modified: data!("modified.tsv", "modified", MODIFIED_IDS, true),
    modify_verbs: data!("modify_verbs.tsv", "modify_verbs", MODIFY_VERB_IDS, true),
    created: data!("created.tsv", "created", CREATED_IDS, true),
    negators: data!("negators.tsv", "negators", NEGATOR_IDS, true),
    auxiliaries: data!("auxiliaries.tsv", "auxiliaries", AUXILIARY_IDS, false),
    wrappers: data!("wrappers.tsv", "wrappers", WRAPPER_IDS, false),
    content: data!("content.tsv", "content", CONTENT_IDS, false),
    irrelevant: data!("irrelevant.tsv", "irrelevant", IRRELEVANT_IDS, false),
    mtime: data!("mtime.tsv", "mtime", MTIME_IDS, false),
    different: data!("different.tsv", "different", DIFFERENT_IDS, false),
    articles: data!("articles.tsv", "articles", ARTICLE_IDS, false),
    connectors: data!("connectors.tsv", "connectors", CONNECTOR_IDS, false),
});

pub fn decision() -> &'static RuleSet {
    &RULES
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexicon::coverage;
    use crate::lexicon::language::{Boundary, Language};
    use crate::text::MatchText;

    fn hits(group: &Group, text: &str) -> Vec<(&'static str, String)> {
        let text = MatchText::new(text);
        group
            .find_all(&text)
            .into_iter()
            .map(|m| (m.id, text.source()[m.start..m.end].to_owned()))
            .collect()
    }

    #[test]
    fn every_required_language_covers_every_mandatory_rule() {
        let missing = coverage::missing(decision());
        assert!(missing.is_empty(), "missing rules: {missing:?}");
    }

    #[test]
    fn data_compiles_and_counts_are_nonzero() {
        let rules = decision();
        assert!(rules.periods.total() > 0);
        assert!(rules.statuses.total() > 0);
        assert!(rules.modified.total() > 0);
        assert!(rules.created.total() > 0);
        assert!(rules.negators.total() > 0);
        coverage::missing(rules);
    }

    #[test]
    fn standard_and_egyptian_arabic_are_both_present() {
        let rules = decision();
        let period = MatchText::new("الملفات اللي اتعدلت الأسبوع اللي فات");
        assert_eq!(rules.periods.find(&period).map(|m| m.id), Some("previous_calendar_week"));
        let standard = MatchText::new("الملفات المعدلة الأسبوع الماضي");
        assert_eq!(rules.periods.find(&standard).map(|m| m.id), Some("previous_calendar_week"));
        let today = MatchText::new("النهارده");
        assert_eq!(rules.periods.find(&today).map(|m| m.id), Some("today"));
    }

    #[test]
    fn statuses_cover_all_ten_required_languages() {
        let rules = decision();
        for (language, phrase, expected) in [
            (Language::En, "approved", "approved"),
            (Language::Ar, "معتمد", "approved"),
            (Language::Ar, "مرفوض", "rejected"),
            (Language::Zh, "已批准", "approved"),
            (Language::Es, "aprobado", "approved"),
            (Language::Fr, "approuvé", "approved"),
            (Language::Pt, "aprovado", "approved"),
            (Language::De, "genehmigt", "approved"),
            (Language::Ru, "утверждён", "approved"),
            (Language::Hi, "स्वीकृत", "approved"),
            (Language::Bn, "অনুমোদিত", "approved"),
        ] {
            let text = MatchText::new(phrase);
            assert_eq!(
                rules.statuses.find(&text).map(|m| m.id),
                Some(expected),
                "{}: {phrase}",
                language.code()
            );
        }
    }

    #[test]
    fn multilingual_periods_have_canonical_ids() {
        let rules = decision();
        for (phrase, expected) in [
            ("last 7 days", "rolling_7_days"),
            ("آخر ٧ أيام", "rolling_7_days"),
            ("最近7天", "rolling_7_days"),
            ("últimos 7 días", "rolling_7_days"),
            ("ces 7 derniers jours", "rolling_7_days"),
            ("últimos 7 dias", "rolling_7_days"),
            ("letzte 7 tage", "rolling_7_days"),
            ("последние 7 дней", "rolling_7_days"),
            ("पिछले 7 दिन", "rolling_7_days"),
            ("গত ৭ দিন", "rolling_7_days"),
            ("last week", "previous_calendar_week"),
            ("الأسبوع اللي فات", "previous_calendar_week"),
            ("上周", "previous_calendar_week"),
            ("la semaine dernière", "previous_calendar_week"),
            ("на прошлой неделе", "previous_calendar_week"),
            ("গত সপ্তাহ", "previous_calendar_week"),
            ("today", "today"),
            ("النهارده", "today"),
            ("昨天", "yesterday"),
            ("gestern", "yesterday"),
            ("вчера", "yesterday"),
            ("कल", "yesterday"),
        ] {
            let text = MatchText::new(phrase);
            assert_eq!(
                rules.periods.find(&text).map(|m| m.id),
                Some(expected),
                "{phrase}"
            );
        }
    }

    #[test]
    fn action_words_cover_standard_and_egyptian_arabic() {
        let rules = decision();
        for phrase in ["modified", "updated", "edited", "changed"] {
            assert!(!hits(&rules.modified, phrase).is_empty(), "{phrase}");
        }
        for phrase in ["معدل", "اتعدل", "اتحدث", "تم تعديل"] {
            assert_eq!(
                hits(&rules.modified, phrase).first().map(|m| m.0),
                Some("modified"),
                "{phrase}"
            );
        }
        for phrase in ["انشئ", "اتعمل", "اتصور", "اتسجل"] {
            assert_eq!(
                hits(&rules.created, phrase).first().map(|m| m.0),
                Some("created"),
                "{phrase}"
            );
        }
        for phrase in ["not", "without", "مش", "غير", "بدون", "لم", "pas", "nicht", "не", "नहीं", "না"] {
            assert!(!hits(&rules.negators, phrase).is_empty(), "{phrase}");
        }
    }

    #[test]
    fn boundaries_follow_the_scripts() {
        assert_eq!(Language::Ar.boundary(), Boundary::Prefix);
        assert_eq!(Language::Zh.boundary(), Boundary::Substring);
        // Arabic adjective agrees with the noun.
        let text = MatchText::new("الملف المعدلة");
        assert_eq!(decision().modified.find(&text).map(|m| m.id), Some("modified"));
        // Chinese compounds are substring matches.
        let text = MatchText::new("未批准");
        assert_eq!(decision().statuses.find(&text).map(|m| m.id), Some("approved"));
    }
}
