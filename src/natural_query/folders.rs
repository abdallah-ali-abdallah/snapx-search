use crate::query_target::{cjk, is_word, normalized, overlaps, protected, SourceSpan};
use regex::Regex;
use std::sync::LazyLock;

const ALIASES: &[&[&str]] = &[
    &[
        "downloads",
        "download",
        "telechargements",
        "téléchargements",
        "التنزيلات",
        "تنزيلات",
        "التحميلات",
        "تحميلات",
        "下载",
        "下載",
        "下载目录",
        "下載目錄",
        "下载文件夹",
        "下載資料夾",
    ],
    &[
        "documents",
        "dokumente",
        "المستندات",
        "مستندات",
        "الوثائق",
        "文档",
        "文檔",
        "文件",
        "文件夹",
        "文件夾",
    ],
    &["desktop", "bureau", "schreibtisch", "سطح المكتب", "桌面"],
    &[
        "pictures",
        "bilder",
        "images",
        "الصور",
        "صور",
        "图片",
        "圖片",
        "相片",
    ],
    &["music", "musique", "musik", "الموسيقى", "音乐", "音樂"],
    &[
        "videos",
        "vidéos",
        "فيديوهات",
        "الفيديوهات",
        "视频",
        "視頻",
        "影片",
    ],
];
const MULTIPLE_MATCHES: &str = "multiple indexed folders match this name";

static CONNECTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"in the folder|in the directory|from the folder|from the directory|in (?:my |the )?(?:folder|directory)|from (?:my |the )?(?:folder|directory)|im ordner|aus dem ordner|dans (?:le |mon )?dossier|depuis (?:le |mon )?dossier|داخل مجلد|داخل فولدر|في مجلد|من مجلد|in my|from my|in the|from the|dans les|dans le|dans la|depuis les|aus den|aus dem|im|in|from|dans|depuis|aus|في|من|داخل|在|从|從").expect("folder connector grammar")
});

fn alias(name: &str) -> Option<usize> {
    ALIASES.iter().position(|group| group.contains(&name))
}

/// Normalize a typed name and an indexed folder basename. A localized system
/// label can match the standard name, and exact names work in any language.
pub fn folder_name_matches(requested: &str, basename: &str) -> bool {
    folder_name_key(requested) == folder_name_key(basename)
}

pub fn folder_name_key(name: &str) -> String {
    let name = normalized(name.trim()).text;
    alias(&name).map_or(name, |group| ALIASES[group][0].to_owned())
}

fn explicit_marker(connector: &str) -> bool {
    ["folder", "directory", "ordner", "dossier", "مجلد", "فولدر"]
        .iter()
        .any(|noun| connector.contains(noun))
}

fn explicit_path(value: &str) -> bool {
    value.starts_with('/') || value.starts_with("~/")
}

fn trim_end(text: &str) -> usize {
    text.trim_end_matches([' ', ',', '،', '，', '.', '?', '？', '؟', '!', '！', '。'])
        .len()
}

fn named_folder(
    value: &str,
    resolve: &mut impl FnMut(&str) -> Vec<String>,
) -> Result<Vec<String>, &'static str> {
    let mut folders = resolve(value);
    folders.sort_unstable();
    folders.dedup();
    match folders.len() {
        0 => Err("folder is not indexed within scope"),
        1 => Ok(folders),
        _ => Err(MULTIPLE_MATCHES),
    }
}

pub(super) fn identify(
    query: &str,
    resolve: &mut impl FnMut(&str) -> Vec<String>,
) -> Option<(SourceSpan, Result<Vec<String>, String>)> {
    let n = normalized(query);
    let s = n.text.as_str();
    let quotes = protected(s);
    let end = trim_end(s);
    let mut found = Vec::new();
    let starting = s.trim_start();
    let start = s.len() - starting.len();
    if let Some((name_len, stop)) = ALIASES[0]
        .iter()
        .filter(|name| name.chars().any(cjk))
        .filter_map(|name| {
            let tail = starting.strip_prefix(name)?;
            let suffix = ["里面", "裡面", "里的", "裡的", "中的", "里", "裡", "中"]
                .into_iter()
                .find(|suffix| tail.starts_with(suffix))?;
            Some((name.len(), start + name.len() + suffix.len()))
        })
        .max_by_key(|(_, stop)| *stop)
    {
        let name = n.span(start, start + name_len);
        found.push((
            n.span(start, stop),
            named_folder(&query[name.start..name.end], resolve).map_err(str::to_owned),
        ));
    }
    for marker in CONNECTOR.find_iter(&s[..end]) {
        let connector = marker.as_str();
        let attached = matches!(connector, "在" | "从" | "從");
        if overlaps(&quotes, marker.start(), marker.end())
            || (!attached
                && (s[..marker.start()].chars().next_back().is_some_and(is_word)
                    || s[marker.end()..].chars().next().is_some_and(is_word)))
            || [
                "not", "outside", "except", "nicht", "pas", "مش", "ليس", "不",
            ]
            .iter()
            .any(|negator| {
                s[..marker.start()]
                    .trim_end()
                    .strip_suffix(negator)
                    .is_some_and(|before| {
                        before
                            .chars()
                            .next_back()
                            .is_none_or(|c| !is_word(c) || cjk(c))
                    })
            })
        {
            continue;
        }
        let rest = s[marker.end()..end].trim_start();
        if rest.is_empty() || rest.len() > 512 {
            continue;
        }
        let value_start = end - rest.len();
        let quoted = quotes.iter().find(|&&(start, _)| start == value_start);
        let noun = explicit_marker(connector);
        let mut candidates = Vec::new();
        if let Some(&(_, stop)) = quoted {
            if !noun || stop > end {
                continue;
            }
            let open = rest.chars().next().expect("nonempty quoted folder");
            let close = s[..stop].chars().next_back().expect("closing folder quote");
            if !matches!(
                (open, close),
                ('\'', '\'')
                    | ('"', '"')
                    | ('“', '”')
                    | ('„', '“')
                    | ('«', '»')
                    | ('‘', '’')
                    | ('「', '」')
                    | ('『', '』')
            ) {
                continue;
            }
            candidates.push((
                value_start + open.len_utf8(),
                stop - close.len_utf8(),
                stop,
                true,
            ));
        } else if attached {
            for name in ALIASES
                .iter()
                .flat_map(|group| group.iter().copied())
                .filter(|name| name.chars().any(cjk))
            {
                if let Some(tail) = rest.strip_prefix(name) {
                    let suffix = [
                        "里面", "裡面", "里的", "裡的", "中的", "里", "裡", "中", "的",
                    ]
                    .into_iter()
                    .find(|suffix| tail.starts_with(suffix))
                    .unwrap_or("");
                    if tail.is_empty()
                        || !suffix.is_empty()
                        || name.ends_with("目录")
                        || name.ends_with("資料夾")
                    {
                        let stop = value_start + name.len();
                        candidates.push((value_start, stop, stop + suffix.len(), true));
                    }
                }
            }
            if candidates.is_empty() {
                let (length, suffix_len) = rest
                    .char_indices()
                    .find(|&(_, ch)| matches!(ch, '里' | '裡' | '中'))
                    .map_or((rest.len(), 0), |(at, ch)| (at, ch.len_utf8()));
                candidates.push((
                    value_start,
                    value_start + length,
                    value_start + length + suffix_len,
                    suffix_len > 0,
                ));
            }
        } else {
            let terminal = rest
                .split([',', '،', '，', ';', '；'])
                .next()
                .unwrap_or(rest)
                .trim_end();
            candidates.push((
                value_start,
                value_start + terminal.len(),
                value_start + terminal.len(),
                noun || explicit_path(terminal) || alias(terminal).is_some(),
            ));
            for name in ALIASES.iter().flat_map(|group| group.iter().copied()) {
                if let Some(tail) = rest
                    .strip_prefix(name)
                    .and_then(|tail| tail.strip_prefix(' '))
                {
                    let stop = value_start + name.len();
                    if ["or", "and", "ou", "et", "oder", "und", "أو", "او", "و"]
                        .iter()
                        .any(|word| {
                            tail.strip_prefix(word)
                                .is_some_and(|after| after.starts_with(' '))
                        })
                    {
                        found.push((
                            n.span(marker.start(), value_start + terminal.len()),
                            Err("multiple folder names need an explicit selection".into()),
                        ));
                        candidates.clear();
                        break;
                    }
                    candidates.push((value_start, stop, stop, true));
                }
            }
        }
        candidates.sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.1));
        let mut unknown = None;
        for (start, stop, clause_end, explicit) in candidates {
            if start >= stop
                || (quoted.is_none() && overlaps(&quotes, start, stop))
                || stop - start > 256
            {
                continue;
            }
            let name = n.span(start, stop);
            let value = &query[name.start..name.end];
            let span = n.span(marker.start(), clause_end);
            match named_folder(value, resolve) {
                Ok(folders) => {
                    found.push((span, Ok(folders)));
                    unknown = None;
                    break;
                }
                Err(MULTIPLE_MATCHES) => {
                    found.push((span, Err(MULTIPLE_MATCHES.into())));
                    unknown = None;
                    break;
                }
                Err(reason) if explicit => {
                    unknown.get_or_insert((span, Err(reason.into())));
                }
                Err(_) => (),
            }
        }
        found.extend(unknown);
    }
    let mut found = found.into_iter();
    let mut first = found.next()?;
    if let Some((second, _)) = found.next() {
        first.0.end = second.end.max(first.0.end);
        first.1 = Err("multiple folder clauses need an explicit selection".into());
    }
    Some(first)
}
