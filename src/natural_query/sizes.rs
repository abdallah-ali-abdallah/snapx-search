use crate::query_target::{cjk, is_word, normalized, overlaps, protected, SourceSpan};
use crate::search_filters::{parse_bytes, FilterSpec, SizeRange};
use regex::Regex;
use std::sync::LazyLock;

const NUMBER: &str = r"[0-9٠-٩۰-۹]+(?:[.,٫٬][0-9٠-٩۰-۹]+)*";
const UNIT: &str = r"(?:[kmgt]i?b|[kmgt]o|bytes?|octets?|b|字节|位元組|位元组|千字节|千位元組|兆字节|兆位元組|吉字节|吉位元組|بايت|كيلو\s?بايت|مي[جغ]ا\s?بايت|جي[جغ]ا\s?بايت|مي[جغ]ا|جي[جغ]ا|تيرا\s?بايت|ك\.ب|م\.ب|ج\.ب)";
const AT_MOST: &str = "less than or equal to|no more than|at most|up to|<=|≤|bis zu|höchstens|maximal|au maximum|au plus|jusqu'à|ne dépassant pas|على الأكثر|بحد أقصى|لا يزيد عن|不超过|不超過|不大于|不大於";
const UNDER: &str = "less than|smaller than|under|below|<|kleiner als|weniger als|unter|moins de|inférieur à|inférieure à|أقل من|اقل من|اصغر من|أصغر من|小于|小於|低于|低於|不到";
const AT_LEAST: &str = "greater than or equal to|no less than|at least|>=|≥|mindestens|au moins|على الأقل|على الاقل|不低于|不低於|不少于|不少於|不小于|不小於";
const OVER: &str = "greater than|larger than|bigger than|more than|over|above|>|größer als|mehr als|über|plus de|supérieur à|supérieure à|أكبر من|اكبر من|أكثر من|اكثر من|大于|大於|超过|超過|高于|高於";
const EXACT: &str = "exactly|equals|equal to|=|genau|exactement|بالضبط|等于|等於";
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?:(?:file size|size|taille|dateigröße|größe|اللي|حجم|大小)\s*)?(?P<cmp>{AT_MOST}|{AT_LEAST}|{UNDER}|{OVER}|{EXACT})\s*(?P<num>{NUMBER})\s*(?P<unit>{UNIT})(?:的)?"
    )).expect("size comparator grammar")
});
static POSTFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?P<num>{NUMBER})\s*(?P<unit>{UNIT})\s*(?P<cmp>以下|以内|以內|及以下|或以下|以上|及以上|或以上|未満|未满)(?:的)?"))
        .expect("postfix size comparator grammar")
});
static COMPARATORS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:(?P<max>{AT_MOST}|以下|以内|以內|及以下|或以下)|(?P<min>{AT_LEAST}|以上|及以上|或以上)|(?P<under>{UNDER}|未満|未满)|(?P<over>{OVER})|(?P<equal>{EXACT}))$"))
        .expect("size comparator definitions")
});

fn numeric(c: char) -> Option<char> {
    match c {
        '٠'..='٩' => char::from_digit(c as u32 - '٠' as u32, 10),
        '۰'..='۹' => char::from_digit(c as u32 - '۰' as u32, 10),
        '٬' => None,
        ',' | '٫' => Some('.'),
        c => Some(c),
    }
}

fn unit(unit: &str) -> &str {
    match unit {
        "byte" | "bytes" | "octet" | "octets" | "字节" | "位元組" | "位元组" | "بايت" => {
            "b"
        }
        "ko" | "千字节" | "千位元組" | "كيلوبايت" | "كيلو بايت" | "ك.ب" => {
            "kb"
        }
        "mo" | "兆字节" | "兆位元組" | "ميجابايت" | "ميجا بايت" | "ميغابايت" | "ميغا بايت"
        | "ميجا" | "ميغا" | "م.ب" => "mb",
        "go" | "吉字节" | "吉位元組" | "جيجابايت" | "جيجا بايت" | "جيغابايت" | "جيغا بايت"
        | "جيجا" | "جيغا" | "ج.ب" => "gb",
        "to" | "تيرابايت" | "تيرا بايت" => "tb",
        unit => unit,
    }
}

fn bounded(source: &str, start: usize, end: usize) -> bool {
    source[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word(c) || cjk(c))
        && source[end..].chars().next().is_none_or(|c| {
            !is_word(c) || cjk(c) || source[..end].chars().next_back().is_some_and(cjk)
        })
}

pub(super) fn identify(query: &str) -> Option<(Vec<SourceSpan>, Result<SizeRange, String>)> {
    let n = normalized(query);
    let s = n.text.as_str();
    let quotes = protected(s);
    let mut matches = PREFIX
        .captures_iter(s)
        .chain(POSTFIX.captures_iter(s))
        .filter(|capture| {
            let m = capture.get(0).expect("entire size clause");
            let negated = ["not", "nicht", "pas", "مش", "不"].iter().any(|p| {
                s[..m.start()]
                    .trim_end()
                    .strip_suffix(p)
                    .is_some_and(|before| {
                        before
                            .chars()
                            .next_back()
                            .is_none_or(|c| !is_word(c) || cjk(c))
                    })
            });
            !negated && !overlaps(&quotes, m.start(), m.end()) && bounded(s, m.start(), m.end())
        })
        .collect::<Vec<_>>();
    matches.sort_by_key(|capture| capture.get(0).expect("entire size clause").start());
    if matches.is_empty() {
        return None;
    }
    let mut spans = Vec::new();
    let mut range = SizeRange::default();
    let mut error = None;
    let mut previous = None;
    for capture in matches {
        let m = capture.get(0).expect("entire size clause");
        let mut start = m.start();
        if let Some(end) = previous {
            if start < end {
                error = Some("size clause specifies conflicting comparisons".into());
                continue;
            }
            let between = s[end..start].trim();
            if [
                "and", "und", "et", "و", "且", "并且", "並且", ",", "،", "，",
            ]
            .contains(&between)
            {
                start = end;
            } else if !between.is_empty() {
                error = Some("size clauses have an unsupported connector".into());
            }
        }
        previous = Some(m.end());
        spans.push(n.span(start, m.end()));
        let number: String = capture["num"].chars().filter_map(numeric).collect();
        let value = format!("{number} {}", unit(&capture["unit"]));
        let bytes = match parse_bytes(&value) {
            Ok(bytes) => bytes,
            Err(reason) => {
                error = Some(reason);
                continue;
            }
        };
        let cmp = COMPARATORS
            .captures(&capture["cmp"])
            .expect("recognized comparator");
        let set_min = |range: &mut SizeRange, n| {
            range.min_bytes = Some(range.min_bytes.map_or(n, |old| old.max(n)))
        };
        let set_max = |range: &mut SizeRange, n| {
            range.max_bytes = Some(range.max_bytes.map_or(n, |old| old.min(n)))
        };
        if cmp.name("min").is_some() {
            set_min(&mut range, bytes);
        } else if cmp.name("max").is_some() {
            set_max(&mut range, bytes);
        } else if cmp.name("under").is_some() {
            if let Some(maximum) = bytes.checked_sub(1) {
                set_max(&mut range, maximum);
            } else {
                error = Some("size is below the indexed byte range".into());
            }
        } else if cmp.name("over").is_some() {
            set_min(&mut range, bytes + 1);
        } else {
            set_min(&mut range, bytes);
            set_max(&mut range, bytes);
        }
    }
    let result = if let Some(reason) = error {
        Err(reason)
    } else {
        FilterSpec {
            size: Some(range.clone()),
            ..Default::default()
        }
        .validate()
        .map(|_| range)
    };
    Some((spans, result))
}
