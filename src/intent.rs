//! What the user is asking for: local kind, online lane, subject.
//!
//! Ported from the Omarchy plugin's `lib/intent.py`. The rules are multilingual
//! (English, Arabic, and the common European words for the same media) and
//! conservative: a media word narrows the local search, while an explicit
//! `web`/`online`/`latest` word starts the web lane immediately. A media
//! request with a subject also asks the web for that subject, which is what
//! "photo of tomato" means in a launcher.

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Local};
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// The user's request, split into the lanes the launcher runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Intent {
    pub kinds: Vec<String>,
    pub media: bool,
    pub subject: String,
    pub web: bool,
    pub web_query: String,
    pub explicit_web: bool,
    pub live: bool,
    pub possessive: bool,
    pub question: bool,
}

/// The plugin's word groups: kinds produced, words, and the English media noun.
const MEDIA: &[(&[&str], &[&str], &str)] = &[
    (
        &["image", "screenshot"],
        &[
            "photo", "photos", "picture", "pictures", "image", "images", "pic", "pics",
            "screenshot", "screenshots", "drawing", "drawings", "scan", "scans", "صورة", "صور",
            "لقطة", "لقطات", "سكرين", "رسم", "رسومات", "فوتو", "foto", "fotos", "bild", "bilder",
            "imagen", "imagenes", "image", "images", "photo", "photos", "фото", "写真", "사진",
        ],
        "photo",
    ),
    (
        &["video"],
        &[
            "video", "videos", "clip", "clips", "film", "films", "movie", "movies", "recording",
            "recordings", "screen recording", "فيديو", "فيديوهات", "مقطع", "مقاطع", "فيلم",
            "أفلام", "تسجيل", "vidéo", "vidéos", "vídeo", "vídeos", "видео", "動画", "영상",
        ],
        "video",
    ),
    (
        &["audio"],
        &[
            "audio", "music", "song", "songs", "track", "tracks", "album", "albums", "playlist",
            "sound", "voice", "recording", "recordings", "موسيقى", "أغنية", "أغاني", "ألبوم",
            "ألبومات", "صوت", "تسجيل صوتي", "musique", "música", "musik", "музыка", "音楽",
            "음악",
        ],
        "audio",
    ),
    (
        &["pdf", "doc"],
        &[
            "document", "documents", "doc", "docs", "pdf", "pdfs", "book", "books", "contract",
            "contracts", "invoice", "invoices", "report", "reports", "مستند", "مستندات", "ملف",
            "ملفات", "كتاب", "كتب", "عقد", "عقود", "فاتورة", "فواتير", "تقرير", "تقارير",
            "document", "documents", "documento", "documentos", "dokument", "документ", "文書",
            "문서",
        ],
        "document",
    ),
    (
        &["code"],
        &[
            "code", "source", "repo", "script", "scripts", "كود", "برمجة", "سكربت", "código",
            "code", "quellcode", "код", "コード", "코드",
        ],
        "code",
    ),
];

const WEB_WORDS: &str = r"(?i)\b(?:web|online|internet|google|search the web|search online|on the web|الويب|النت|الإنترنت|اونلاين|أونلاين|على النت|ابحث في الويب)\b|\b(?:بحث\s+ويب|بحث\s+على\s+النت)\b";
const LIVE_WORDS: &str = r"(?i)\b(?:latest|newest|today|now|current|currently|news|release|released|price|cost|weather|score|exchange rate|rate today|trending)\b|(?:أحدث|اخر|آخر|اليوم|الآن|سعر|أسعار|خبر|أخبار|إصدار|الطقس|نتيجة)";
const MY_WORDS: &str =
    r"(?i)\b(?:my|mine|our|ours)\b|(?:ملفاتي|صوري|فيديوهاتي|مستنداتي|عندي|الخاصة بي|بلدي)";
const QUESTION_WORDS: &str = r"(?i)^\s*(?:who|what|when|where|why|which|how|is|are|was|were|can|could|should|does|did|will)\b|^\s*(?:من|ما|ماذا|متى|أين|لماذا|كيف|هل|كم)\b";
const PREFIX_WORDS: &str = r"(?i)^\s*(?:(?:please|pls)\s+)?(?:search|find|show|look\s+for|get|ابحث|دور|اعرض|هات)\s+";
const ARTICLE: &str = r"(?i)^\s*(?:the|a|an|ال)\s+";
const LEADING_CONNECTOR: &str = r"(?i)^\s*(?:on|about|for|في|على|عن)\s+";

struct Group {
    kinds: &'static [&'static str],
    english: &'static str,
    detect: Regex,
    strip: Vec<Regex>,
}

struct Rules {
    media: Vec<Group>,
    web: Regex,
    live: Regex,
    possessive: Regex,
    question: Regex,
    prefix: Regex,
    article: Regex,
    leading_connector: Regex,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
        let media = MEDIA
            .iter()
            .map(|(kinds, words, english)| {
                let alternation = words
                    .iter()
                    .map(|word| regex::escape(word))
                    .collect::<Vec<_>>()
                    .join("|");
                let detect = Regex::new(&format!(r"(?i)\b(?:{alternation})\b"))
                    .expect("intent media pattern");
                let mut sorted = words.to_vec();
                sorted.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
                let strip = sorted
                    .into_iter()
                    .map(|word| {
                        Regex::new(&format!(
                            r"(?i)^\s*{}\s*(?:of|for|about|with|de|di|von|من|عن|ل|على)?\s*",
                            regex::escape(word)
                        ))
                        .expect("intent strip pattern")
                    })
                    .collect();
                Group {
                    kinds,
                    english,
                    detect,
                    strip,
                }
            })
            .collect();
        Rules {
            media,
            web: Regex::new(WEB_WORDS).expect("intent web pattern"),
            live: Regex::new(LIVE_WORDS).expect("intent live pattern"),
            possessive: Regex::new(MY_WORDS).expect("intent possessive pattern"),
            question: Regex::new(QUESTION_WORDS).expect("intent question pattern"),
            prefix: Regex::new(PREFIX_WORDS).expect("intent prefix pattern"),
            article: Regex::new(ARTICLE).expect("intent article pattern"),
            leading_connector: Regex::new(LEADING_CONNECTOR).expect("intent connector pattern"),
        }
});

/// A source-backed type request used as a ranking hint, never as a filter.
pub fn preferred_kind(text: &str) -> Option<(&'static str, String)> {
    let target = crate::query_target::explicit_target(text)?;
    if target.kinds.is_empty() || target.source == "explicit_format_alternatives" {
        return None;
    }
    let kind = crate::model::FileKind::parse(&target.kind)?;
    Some((kind.as_str(), target.residual))
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fold(text: &str) -> String {
    let lowered = text.to_lowercase();
    let normalized: String = lowered.nfkc().collect();
    collapse(&normalized)
}

fn trim_punctuation(text: &str) -> &str {
    text.trim_matches(|ch| matches!(ch, ' ' | ',' | '.' | '،' | '؟' | '?'))
}

fn strip_web(text: &str, rules: &Rules) -> String {
    let replaced = rules.web.replace_all(text, " ").into_owned();
    let mut cleaned = replaced;
    for _ in 0..3 {
        let stripped = rules.leading_connector.replace(&cleaned, "").into_owned();
        if stripped == cleaned {
            break;
        }
        cleaned = stripped;
    }
    trim_punctuation(&collapse(&cleaned)).to_string()
}

fn contains_word(text: &str, word: &str) -> bool {
    Regex::new(&format!(r"\b{}\b", regex::escape(word)))
        .map(|pattern| pattern.is_match(text))
        .unwrap_or(false)
}

fn strip_media(text: &str, group: &Group) -> String {
    for pattern in &group.strip {
        let stripped = pattern.replace(text, "");
        if stripped.as_ref() != text {
            return trim_punctuation(&stripped).to_string();
        }
    }
    text.to_string()
}

/// One year token as a decimal digit, including Arabic-Indic and Persian forms.
fn decimal(c: char) -> Option<u32> {
    match c {
        '0'..='9' => Some(c as u32 - '0' as u32),
        '٠'..='٩' => Some(c as u32 - '٠' as u32),
        '۰'..='۹' => Some(c as u32 - '۰' as u32),
        _ => None,
    }
}

/// A current or near-future year means the query needs fresh web data. The
/// window moves with the clock; there is no fixed `202[5-9]` literal.
fn mentions_recent_year(text: &str, current: i32) -> bool {
    let mut run = String::new();
    let mut years = Vec::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if let Some(digit) = decimal(c) {
            run.push(char::from(b'0' + digit as u8));
        } else {
            if run.len() == 4 {
                if let Ok(year) = run.parse::<i32>() {
                    years.push(year);
                }
            }
            run.clear();
        }
    }
    years
        .into_iter()
        .any(|year| year >= current && year <= current + 5)
}

pub fn analyze(text: &str) -> Intent {
    analyze_at(text, Local::now())
}

/// Analyze one launcher query: local kinds, whether it needs the web, and the
/// subject both lanes should use. `now` makes the live-year rule testable.
pub fn analyze_at(text: &str, now: DateTime<Local>) -> Intent {
    let rules = &RULES;
    let folded = fold(text.trim());

    let mut subject = rules
        .article
        .replace(&folded, "")
        .into_owned();
    subject = rules.prefix.replace(&subject, "").into_owned();

    let mut kinds: Vec<String> = Vec::new();
    let mut media_word = "";
    let mut media_hit = false;
    for group in &rules.media {
        if group.detect.is_match(&folded) {
            media_hit = true;
            for kind in group.kinds {
                if !kinds.iter().any(|seen| seen.as_str() == *kind) {
                    kinds.push((*kind).to_string());
                }
            }
            let stripped = strip_media(&subject, group);
            if stripped != subject {
                subject = stripped;
            }
            if media_word.is_empty() {
                media_word = group.english;
            }
        }
    }

    // The leading vocabulary covers languages beyond the legacy media groups.
    if !media_hit {
        if let Some((kind, remaining)) = preferred_kind(&folded) {
            media_hit = true;
            subject = remaining;
            match kind {
                "image" | "screenshot" => { kinds.extend(["image".into(), "screenshot".into()]); media_word = "photo"; }
                "pdf" | "doc" => { kinds.extend(["pdf".into(), "doc".into()]); media_word = "document"; }
                "video" => { kinds.push("video".into()); media_word = "video"; }
                "audio" => { kinds.push("audio".into()); media_word = "audio"; }
                _ => {}
            }
        }
    }

    let explicit_web = rules.web.is_match(&folded);
    let live = rules.live.is_match(&folded) || mentions_recent_year(&folded, now.year());
    let possessive = rules.possessive.is_match(&folded);
    let question = rules.question.is_match(&folded);
    if explicit_web {
        let stripped = strip_web(&subject, rules);
        if !stripped.is_empty() {
            subject = stripped;
        }
    }

    // "photo of tomato" searches the web too; "my photos of tomato" does not.
    let mut web = explicit_web
        || live
        || question
        || (media_hit && !subject.is_empty() && !possessive);
    let mut web_query = if media_hit && !subject.is_empty() && !possessive {
        if (media_word == "photo" || media_word == "video") && !contains_word(&subject, media_word)
        {
            format!("{subject} {media_word}")
        } else {
            subject.clone()
        }
    } else {
        subject.clone()
    };
    if explicit_web && web_query.is_empty() {
        web_query = strip_web(&folded, rules);
    }

    // A plain "photo" with no subject is local browsing, not an online query.
    if media_hit && subject.is_empty() && !explicit_web && !live {
        web = false;
    }

    Intent {
        kinds,
        media: media_hit,
        subject,
        web,
        web_query: if web { web_query } else { String::new() },
        explicit_web,
        live,
        possessive,
        question,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_types_cover_languages_and_respect_word_boundaries() {
        for (query, kind) in [
            ("screenshot of a cat", "screenshot"), ("photo cat", "image"),
            ("لقطة شاشة قط", "screenshot"), ("صورة قط", "image"),
            ("截图 猫", "screenshot"), ("照片 猫", "image"), ("照片猫", "image"), ("猫の画像", "image"), ("视频 猫", "video"),
            ("imagen gato", "image"), ("vidéo chat", "video"), ("vídeo gato", "video"),
            ("bild katze", "image"), ("фото кот", "image"), ("तस्वीर बिल्ली", "image"),
            ("ছবি বিড়াল", "image"), ("写真 猫", "image"), ("사진 고양이", "image"),
            ("تصویر بلی", "image"), ("ویڈیو بلی", "video"), ("immagine gatto", "image"), ("resim kedi", "image"), ("gambar kucing", "image"),
            ("pdf report", "pdf"), ("document report", "doc"),
        ] { assert_eq!(preferred_kind(query).map(|v| v.0), Some(kind), "{query}"); }
        for query in ["photography", "videoeditor", "pdfreader", "图片编辑", "a cat photo"] {
            assert!(preferred_kind(query).is_none(), "{query}");
        }
        assert_eq!(preferred_kind("find the photo of a cat").unwrap().1, "a cat");
        assert_eq!(analyze("照片 猫").kinds, vec!["image", "screenshot"]);
    }

    #[test]
    fn arabic_video_intent() {
        let intent = analyze("فيديو بنت لابسة اسود");
        assert_eq!(intent.kinds, vec!["video"]);
        assert!(intent.media);
        assert!(intent.web);
        assert_eq!(intent.subject, "بنت لابسة اسود");
        assert_eq!(intent.web_query, "بنت لابسة اسود video");
        assert!(!intent.explicit_web);
        assert!(!intent.live);
        assert!(!intent.possessive);
        assert!(!intent.question);
    }

    #[test]
    fn possessive_photos_stay_local() {
        for query in ["my photos", "my photos of the sea", "صوري"] {
            let intent = analyze(query);
            assert!(!intent.web, "{query}");
            assert!(intent.web_query.is_empty(), "{query}");
            assert!(intent.possessive, "{query}");
        }
        assert_eq!(
            analyze("my photos of the sea").kinds,
            vec!["image", "screenshot"]
        );
    }

    #[test]
    fn photo_of_sea_asks_the_web() {
        let intent = analyze("photo of sea");
        assert_eq!(intent.kinds, vec!["image", "screenshot"]);
        assert!(intent.media);
        assert!(intent.web);
        assert_eq!(intent.subject, "sea");
        assert_eq!(intent.web_query, "sea photo");

        let intent = analyze("photo of the sea");
        assert_eq!(intent.subject, "the sea");
        assert_eq!(intent.web_query, "the sea photo");
    }

    #[test]
    fn plain_photo_is_local_browsing() {
        let intent = analyze("photo");
        assert!(intent.media);
        assert_eq!(intent.kinds, vec!["image", "screenshot"]);
        assert!(!intent.web);
        assert!(intent.subject.is_empty());
    }

    #[test]
    fn question_and_live_words() {
        let question = analyze("what is hunter x hunter");
        assert!(question.question);
        assert!(question.web);
        assert_eq!(question.web_query, "what is hunter x hunter");

        let live = analyze("latest news");
        assert!(live.live);
        assert!(live.web);
        assert_eq!(live.web_query, "latest news");

        let today = analyze("سعر الدولار اليوم");
        assert!(today.live);
        assert!(today.web);
    }

    #[test]
    fn explicit_web_strips_the_lane_words() {
        let intent = analyze("ابحث في الويب عن القطط");
        assert!(intent.explicit_web);
        assert!(intent.web);
        assert_eq!(intent.subject, "القطط");
        assert_eq!(intent.web_query, "القطط");
    }

    #[test]
    fn rust_book_matches_the_port() {
        // The current plugin's document group includes "book"; this is the
        // plugin's own answer, kept for parity.
        let intent = analyze("rust book");
        assert_eq!(intent.kinds, vec!["pdf", "doc"]);
        assert!(intent.media);
        assert_eq!(intent.subject, "rust book");
        assert!(intent.web);
        assert_eq!(intent.web_query, "rust book");
    }

    #[test]
    fn plain_word_has_no_kind() {
        let intent = analyze("triangular lattice");
        assert!(intent.kinds.is_empty());
        assert!(!intent.media);
        assert!(!intent.web);
        assert!(intent.web_query.is_empty());
    }

    #[test]
    fn code_prefix_yields_code_kind() {
        let intent = analyze("code: retry");
        assert_eq!(intent.kinds, vec!["code"]);
        assert!(intent.media);
    }

    #[test]
    fn search_prefix_and_article_are_stripped() {
        let intent = analyze("search the rust book");
        assert_eq!(intent.subject, "the rust book");
        assert_eq!(intent.kinds, vec!["pdf", "doc"]);
    }

    #[test]
    fn empty_query_is_inert() {
        let intent = analyze("   ");
        assert_eq!(intent, Intent::default());
    }

    #[test]
    fn live_years_follow_the_clock_not_a_fixed_window() {
        use chrono::TimeZone;
        let now = Local.with_ymd_and_hms(2026, 11, 22, 12, 0, 0).unwrap();
        for (query, live) in [
            ("phones 2026", true),
            ("phones 2029", true),
            ("phones 2032", false),
            ("phones 2024", false),
            ("هواتف ٢٠٢٩", true),
            ("هواتف ۲۰۲۹", true),
            ("هواتف ٢٠٢٤", false),
        ] {
            assert_eq!(analyze_at(query, now).live, live, "{query}");
        }
    }
}
