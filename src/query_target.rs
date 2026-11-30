//! Source-backed requested file types. Recognition never rewrites quoted text.
//! The catalog covers common file nouns in 16 languages, not general language
//! understanding. Unknown or ambiguous phrasing leaves search unconstrained.
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
use unicode_segmentation::UnicodeSegmentation;

mod formats;
use formats::Format;

pub const SCHEMA_VERSION: u64 = 2;
pub const MAX_QUERY_CHARS: usize = 2048;
pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "ar", "zh", "es", "fr", "pt", "de", "ru", "hi", "bn", "ja", "ko", "it", "tr", "id", "ur",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceSpan {
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExplicitTarget {
    pub kind: String,
    pub kinds: Vec<String>,
    /// A precise extension predicate. When present it defines the positive
    /// filter independently of the coarse kinds reported for interpretation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_extensions: Vec<String>,
    pub noun_span: SourceSpan,
    pub request_span: SourceSpan,
    pub removal_spans: Vec<SourceSpan>,
    pub residual: String,
    /// Lexicon/prefix language, or `und` for shared/invariant words.
    pub language: String,
    pub source: String,
}
impl ExplicitTarget {
    pub fn allowed_kinds(&self) -> Vec<String> {
        self.kinds.clone()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetAnalysis {
    pub target: Option<ExplicitTarget>,
    pub abstention: Option<String>,
}

struct Group {
    language: &'static str,
    kind: &'static str,
    words: &'static [&'static str],
    broad: bool,
    strong: bool,
    format: Option<Format>,
}
macro_rules! g {($l:literal,$k:literal,$b:literal,$($w:literal),+)=>{Group{language:$l,kind:$k,words:&[$($w),+],broad:$b,strong:true,format:None}}}
static CATALOG: &[Group] = &[
    g!(
        "en",
        "screenshot",
        false,
        "screenshot",
        "screenshots",
        "screen shot",
        "screen shots",
        "screen capture"
    ),
    g!(
        "en",
        "image",
        false,
        "photo",
        "photos",
        "photograph",
        "photographs"
    ),
    g!("en", "image", true, "picture", "pictures", "image", "images", "pic", "pics"),
    g!(
        "en",
        "video",
        false,
        "screen recording",
        "video recording",
        "video recordings",
        "video",
        "videos"
    ),
    g!("en", "doc", true, "document", "documents", "doc", "docs"),
    g!(
        "en",
        "audio",
        false,
        "audio recording",
        "audio recordings",
        "sound file",
        "sound files",
        "voice note",
        "voice notes",
        "voice memo",
        "voice memos",
        "audio",
        "music"
    ),
    g!(
        "ar",
        "screenshot",
        false,
        "لقطة شاشة",
        "لقطة الشاشة",
        "لقطات شاشة",
        "لقطات الشاشة",
        "سكرينشوت",
        "سكرين شوت"
    ),
    g!("ar", "image", true, "صورة", "صوره", "صور", "فوتو"),
    g!(
        "ar",
        "video",
        false,
        "فيديو",
        "فيديوهات",
        "تسجيل شاشة",
        "تسجيل الشاشة"
    ),
    g!("ar", "doc", true, "مستند", "مستندات", "وثيقة", "وثائق"),
    g!(
        "ar",
        "audio",
        false,
        "تسجيل صوتي",
        "تسجيل صوت",
        "التسجيل الصوتي",
        "ملف صوتي",
        "ملف صوت",
        "رسالة صوتية",
        "مذكرة صوتية",
        "فويس نوت",
        "صوت",
        "موسيقى"
    ),
    g!("zh", "screenshot", false, "屏幕截图", "截屏", "截图"),
    g!("zh", "image", false, "照片"),
    g!("zh", "image", true, "图片", "图像"),
    g!("zh", "video", false, "视频", "影片"),
    g!("zh", "doc", true, "文档", "文檔"),
    Group {
        language: "zh",
        kind: "doc",
        words: &["文件"],
        broad: true,
        strong: false,
        format: None,
    },
    g!("zh", "audio", false, "音频", "音頻", "语音", "語音", "音乐"),
    g!("de", "screenshot", false, "bildschirmfoto"),
    g!("de", "image", false, "foto", "fotos"),
    g!("de", "image", true, "bild", "bilder"),
    g!("de", "doc", true, "dokument", "dokumente"),
    g!(
        "de",
        "audio",
        false,
        "musik",
        "sprachnotiz",
        "sprachnotizen",
        "sprachmemo",
        "sprachnachricht",
        "sprachnachrichten"
    ),
    g!("es", "screenshot", false, "captura de pantalla"),
    g!("es", "image", false, "foto", "fotos"),
    g!("es", "image", true, "imagen", "imágenes"),
    g!("es", "video", false, "vídeo", "vídeos"),
    g!("es", "doc", true, "documento", "documentos"),
    g!("es", "audio", false, "música"),
    g!(
        "fr",
        "screenshot",
        false,
        "capture d'écran",
        "capture d’écran"
    ),
    g!("fr", "image", false, "photo", "photos"),
    g!("fr", "image", true, "image", "images"),
    g!("fr", "video", false, "vidéo", "vidéos"),
    g!("fr", "doc", true, "document", "documents"),
    g!(
        "fr",
        "audio",
        false,
        "musique",
        "vocal",
        "message vocal",
        "messages vocaux",
        "note vocale",
        "notes vocales"
    ),
    g!("pt", "screenshot", false, "captura de tela"),
    g!("pt", "image", false, "foto", "fotos"),
    g!("pt", "video", false, "vídeo", "vídeos"),
    g!("pt", "doc", true, "documento", "documentos"),
    g!("pt", "audio", false, "música"),
    g!("ru", "screenshot", false, "скриншот"),
    g!("ru", "image", false, "фото"),
    g!("ru", "video", false, "видео"),
    g!("ru", "doc", true, "документ"),
    g!("ru", "audio", false, "музыка"),
    g!("hi", "screenshot", false, "स्क्रीनशॉट"),
    g!("hi", "image", false, "तस्वीर", "फोटो"),
    g!("hi", "video", false, "वीडियो"),
    g!("hi", "doc", true, "दस्तावेज़"),
    g!("hi", "audio", false, "संगीत"),
    g!("bn", "screenshot", false, "স্ক্রিনশট"),
    g!("bn", "image", false, "ছবি"),
    g!("bn", "video", false, "ভিডিও"),
    g!("bn", "doc", true, "নথি"),
    g!("bn", "audio", false, "সঙ্গীত"),
    g!("ja", "screenshot", false, "スクリーンショット"),
    g!("ja", "image", false, "写真"),
    g!("ja", "image", true, "画像"),
    g!("ja", "video", false, "動画"),
    g!("ja", "doc", true, "文書"),
    g!("ja", "audio", false, "音楽"),
    g!("ko", "screenshot", false, "스크린샷"),
    g!("ko", "image", false, "사진"),
    g!("ko", "video", false, "비디오", "영상"),
    g!("ko", "doc", true, "문서"),
    g!("ko", "audio", false, "음악"),
    g!("it", "image", true, "immagine", "immagini"),
    g!("it", "image", false, "foto"),
    g!("it", "doc", true, "documento", "documenti"),
    g!("it", "audio", false, "musica"),
    g!("tr", "screenshot", false, "ekran görüntüsü"),
    g!("tr", "image", true, "resim"),
    g!("tr", "video", false, "videolar"),
    g!("tr", "doc", true, "belge"),
    g!("tr", "audio", false, "müzik"),
    g!("id", "screenshot", false, "tangkapan layar"),
    g!("id", "image", true, "gambar"),
    g!("id", "doc", true, "dokumen"),
    g!("ur", "screenshot", false, "اسکرین شاٹ"),
    g!("ur", "image", true, "تصویر", "تصاویر"),
    g!("ur", "video", false, "ویڈیو"),
    g!("ur", "doc", true, "دستاویز"),
    g!("ur", "audio", false, "آڈیو", "موسیقی"),
];
/// Shared vocabulary for the launcher's existing ranking-only hint.
pub fn kind_words() -> impl Iterator<Item = (&'static str, &'static str)> {
    CATALOG
        .iter()
        .chain(formats::CATALOG)
        .flat_map(|g| g.words.iter().map(move |w| (*w, g.kind)))
}

#[derive(Clone)]
struct Unit {
    start: usize,
    end: usize,
    source_start: usize,
    source_end: usize,
}
pub(super) struct Normalized {
    pub(super) text: String,
    units: Vec<Unit>,
}
pub(super) fn normalized(s: &str) -> Normalized {
    let mut out = Normalized {
        text: String::new(),
        units: Vec::new(),
    };
    for (start, cluster) in s.grapheme_indices(true) {
        for mut c in cluster.nfkc().flat_map(char::to_lowercase) {
            if matches!(c as u32, 0x0640 | 0x064b..=0x065f | 0x0670) {
                if let Some(last) = out.units.last_mut() {
                    last.source_end = start + cluster.len();
                }
                continue;
            }
            if c == '’'
                && s[..start].chars().next_back().is_some_and(is_word)
                && s[start + cluster.len()..]
                    .chars()
                    .next()
                    .is_some_and(is_word)
            {
                c = '\'';
            }
            if c.is_whitespace() {
                c = ' ';
                if out.text.ends_with(' ') {
                    if let Some(last) = out.units.last_mut() {
                        last.source_end = start + cluster.len();
                    }
                    continue;
                }
            }
            let at = out.text.len();
            out.text.push(c);
            out.units.push(Unit {
                start: at,
                end: out.text.len(),
                source_start: start,
                source_end: start + cluster.len(),
            });
        }
    }
    out
}
impl Normalized {
    pub(super) fn span(&self, start: usize, end: usize) -> SourceSpan {
        let a = self
            .units
            .iter()
            .find(|u| u.end > start)
            .map(|u| u.source_start)
            .unwrap_or_else(|| self.units.last().map_or(0, |u| u.source_end));
        let b = self
            .units
            .iter()
            .rev()
            .find(|u| u.start < end)
            .map(|u| u.source_end)
            .unwrap_or(a);
        SourceSpan { start: a, end: b }
    }
}
fn fold(s: &str) -> String {
    normalized(s).text
}
pub(super) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_combining_mark(c)
}
pub(super) fn cjk(c: char) -> bool {
    matches!(c as u32,0x3040..=0x30ff|0x3400..=0x9fff)
}
fn skip_space(s: &str, at: usize) -> usize {
    at + s[at..].len() - s[at..].trim_start_matches(' ').len()
}
pub(super) fn protected(s: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut open: Option<(usize, char)> = None;
    let chars = s.char_indices().collect::<Vec<_>>();
    for (i, (at, c)) in chars.iter().enumerate() {
        if let Some((start, close)) = open {
            if *c == close {
                spans.push((start, at + c.len_utf8()));
                open = None;
            }
            continue;
        }
        if *c == '\'' && i > 0 && is_word(chars[i - 1].1) {
            continue;
        }
        let close = match c {
            '"' => '"',
            '\'' => '\'',
            '“' => '”',
            '„' => '“',
            '«' => '»',
            '‘' => '’',
            '‚' => '‘',
            '「' => '」',
            '『' => '』',
            _ => continue,
        };
        open = Some((*at, close));
    }
    if let Some((start, _)) = open {
        spans.push((start, s.len()));
    }
    spans
}
pub(super) fn overlaps(spans: &[(usize, usize)], start: usize, end: usize) -> bool {
    spans.iter().any(|&(a, b)| start < b && end > a)
}

struct Term {
    word: String,
    language: &'static str,
    kind: &'static str,
    broad: bool,
    format: Option<Format>,
}
impl Term {
    fn new(word: String, group: &Group) -> Self {
        Self {
            word,
            language: group.language,
            kind: group.kind,
            broad: group.broad,
            format: group.format,
        }
    }
}
static TERMS: LazyLock<Vec<Term>> = LazyLock::new(|| {
    let mut v = Vec::new();
    for g in CATALOG.iter().chain(formats::CATALOG) {
        if !g.strong {
            continue;
        }
        for w in g.words {
            let word = fold(w);
            v.push(Term::new(word.clone(), g));
            if g.language == "ar" && !word.starts_with("ال") {
                v.push(Term::new(format!("ال{word}"), g));
            }
        }
    }
    for (ext, kind) in crate::rules::format_suffixes() {
        let exact = |word| Term {
            word,
            kind,
            language: "und",
            broad: kind == "image",
            format: Some(Format::Exact(ext)),
        };
        v.push(exact(format!(".{ext}")));
        if formats::BARE_SUFFIXES.contains(&ext) {
            v.push(exact(ext.to_string()));
            v.push(Term {
                language: "ar",
                ..exact(format!("ال{ext}"))
            });
        }
    }
    v.push(Term {
        word: "الpdf".into(),
        kind: "pdf",
        language: "ar",
        broad: false,
        format: Some(Format::Exact("pdf")),
    });
    v.push(Term::new("表".to_owned(), &formats::CHINESE_TABLE));
    v.sort_by_key(|t| std::cmp::Reverse(t.word.len()));
    v
});
static PREFIXES: &[(&str, &str)] = &[
    ("en", "could you please"),
    ("en", "would you please"),
    ("en", "can you please"),
    ("en", "could you"),
    ("en", "would you"),
    ("en", "can you"),
    ("en", "i would like"),
    ("en", "i'd like"),
    ("en", "i need"),
    ("en", "i want"),
    ("en", "please"),
    ("en", "kindly"),
    ("en", "show me"),
    ("en", "give me"),
    ("en", "find me"),
    ("en", "get me"),
    ("en", "search for"),
    ("en", "look for"),
    ("en", "pull up"),
    ("en", "find"),
    ("en", "show"),
    ("en", "locate"),
    ("en", "get"),
    ("en", "retrieve"),
    ("en", "display"),
    ("en", "all"),
    ("en", "the"),
    ("en", "an"),
    ("en", "a"),
    ("en", "any"),
    ("en", "editable"),
    ("ar", "من فضلك"),
    ("ar", "لو سمحت"),
    ("ar", "ممكن"),
    ("ar", "عايز"),
    ("ar", "عاوز"),
    ("ar", "عايزة"),
    ("ar", "عاوزة"),
    ("ar", "محتاج"),
    ("ar", "محتاجة"),
    ("ar", "معانا نسخة"),
    ("ar", "دورلي على"),
    ("ar", "دور لي على"),
    ("ar", "دور على"),
    ("ar", "ابحث عن"),
    ("ar", "اعثر على"),
    ("ar", "هات لي"),
    ("ar", "هاتلي"),
    ("ar", "هات"),
    ("ar", "ابعت"),
    ("ar", "فين"),
    ("ar", "ملف"),
    ("ar", "وريني"),
    ("ar", "اعرض لي"),
    ("ar", "اعرضلي"),
    ("ar", "اعرض"),
    ("de", "ich brauche"),
    ("de", "zeig mir"),
    ("de", "zeige mir"),
    ("de", "suche nach"),
    ("de", "bitte"),
    ("de", "zeige"),
    ("de", "suche"),
    ("de", "finde"),
    ("de", "gibt's"),
    ("de", "gibt es"),
    ("de", "ein"),
    ("de", "eine"),
    ("de", "der"),
    ("de", "die"),
    ("de", "das"),
    ("de", "alles zu"),
    ("de", "bearbeitbare"),
    ("fr", "s'il vous plaît"),
    ("fr", "montre-moi"),
    ("fr", "montrez-moi"),
    ("fr", "cherche"),
    ("fr", "trouve"),
    ("fr", "tu retrouves"),
    ("fr", "retrouve"),
    ("fr", "une"),
    ("fr", "un"),
    ("fr", "les"),
    ("fr", "le"),
    ("fr", "la"),
    ("fr", "tout pour"),
    ("fr", "l'"),
    ("es", "por favor"),
    ("es", "muéstrame"),
    ("es", "muestrame"),
    ("es", "busca"),
    ("es", "encuentra"),
    ("es", "una"),
    ("es", "un"),
    ("es", "el"),
    ("es", "la"),
    ("es", "los"),
    ("es", "las"),
    ("zh", "请帮我找"),
    ("zh", "请查找"),
    ("zh", "请找"),
    ("zh", "帮我找"),
    ("zh", "给我看"),
    ("zh", "查找"),
    ("zh", "寻找"),
    ("zh", "搜索"),
    ("zh", "找一下"),
    ("zh", "找找"),
    ("zh", "找"),
    ("zh", "请"),
    ("pt", "por favor"),
    ("pt", "mostre"),
    ("it", "per favore"),
    ("it", "mostra"),
    ("ru", "пожалуйста"),
    ("ru", "покажи"),
    ("ru", "найди"),
    ("hi", "कृपया"),
    ("hi", "दिखाओ"),
    ("bn", "দেখাও"),
    ("ko", "보여줘"),
    ("tr", "lütfen"),
    ("id", "tolong"),
    ("ur", "دکھاؤ"),
];
static LINKS: &[(&str, &str)] = &[
    ("en", "of"),
    ("en", "about"),
    ("en", "on"),
    ("en", "for"),
    ("en", "with"),
    ("de", "über"),
    ("de", "zum"),
    ("de", "zu"),
    ("de", "für"),
    ("de", "zur"),
    ("de", "vom"),
    ("de", "von der"),
    ("de", "von dem"),
    ("de", "von"),
    ("de", "der"),
    ("de", "des"),
    ("fr", "de la"),
    ("fr", "du"),
    ("fr", "des"),
    ("fr", "de"),
    ("fr", "d'"),
    ("fr", "sur"),
    ("fr", "pour"),
    ("fr", "où on parle du"),
    ("fr", "où on parle de"),
    ("fr", "où on parle des"),
    ("fr", "où"),
    ("fr", "à propos de"),
    ("es", "del"),
    ("es", "de"),
    ("it", "della"),
    ("it", "di"),
    ("pt", "da"),
    ("pt", "do"),
    ("pt", "de"),
    ("ar", "من"),
    ("ar", "عن"),
    ("ar", "بتاع"),
    ("ar", "بتاعة"),
    ("ar", "بخصوص"),
    ("ar", "اللي فيه"),
    ("ar", "اللي فيها"),
];
static ALTERNATIVES: &[&str] = &[
    "and/or", "or", "and", "/", "|", "أو", "او", "ولا", "و", "oder", "und", "ou", "o", "y", "e",
    "или", "或者", "或", "和", "か", "또는",
];
fn phrase_end(s: &str, at: usize, phrase: &str, language: &str) -> Option<usize> {
    let rest = s.get(at..)?.strip_prefix(phrase)?;
    let boundary = phrase.chars().all(|c| !is_word(c))
        || phrase.ends_with('\'')
        || rest.chars().next().is_none_or(|c| !is_word(c));
    let unspaced = matches!(language, "zh" | "ja")
        || language == "ar" && rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    (boundary || unspaced).then_some(at + phrase.len())
}
fn prefix(s: &str, quotes: &[(usize, usize)]) -> (usize, Option<&'static str>) {
    let mut at = skip_space(s, 0);
    let mut language = None;
    for _ in 0..8 {
        let found = PREFIXES
            .iter()
            .filter_map(|(l, w)| phrase_end(s, at, &fold(w), l).map(|end| (*l, end)))
            .filter(|(_, end)| !overlaps(quotes, at, *end))
            .max_by_key(|(_, end)| *end);
        let Some((l, end)) = found else { break };
        at = skip_space(s, end);
        language = Some(l);
    }
    (at, language)
}
fn head(s: &str, at: usize, quotes: &[(usize, usize)]) -> Option<&'static Term> {
    TERMS.iter().find(|t| {
        if t.word == "表"
            || !s[at..].starts_with(&t.word)
            || overlaps(quotes, at, at + t.word.len())
        {
            return false;
        }
        let rest = &s[at + t.word.len()..];
        // A basename, a component of an ID, or a path starts the same way
        // as a format in some queries (e.g. PDF-103 or PDF.pdf).
        if rest
            .strip_prefix(['.', '-', '_', ':', '\\'])
            .is_some_and(|suffix| suffix.chars().next().is_some_and(is_word))
        {
            return false;
        }
        rest.chars().next().is_none_or(|c| !is_word(c))
            || matches!(t.language, "zh" | "ja")
            || (t.format.is_some() && rest.chars().next().is_some_and(cjk))
    })
}
fn negative(s: &str) -> bool {
    [
        "not ",
        "no ",
        "without ",
        "excluding ",
        "except ",
        "anything but ",
        "مش ",
        "غير ",
        "بدون ",
        "من غير ",
        "لا ",
        "kein ",
        "keine ",
        "nicht ",
        "pas ",
        "sans ",
        "不要",
        "不是",
        "并非",
        "没有",
        "无需",
    ]
    .iter()
    .any(|p| s.starts_with(p))
}
fn modifier(s: &str) -> bool {
    [
        "printing",
        "editing",
        "editor",
        "processing",
        "compression",
        "conversion",
        "generation",
        "recognition",
        "analysis",
        "production",
        "طباعة",
        "تحرير",
        "معالجة",
        "ضغط",
        "تعديل",
        "编辑",
        "处理",
        "编辑器",
        "识别",
        "識別",
        "录入",
        "轉文字",
        "转文字",
        "加工",
        "編集",
        "検索",
    ]
    .iter()
    .any(|w| s.starts_with(w))
}
fn kinds(t: &Term) -> Vec<String> {
    let values: &[&str] = if t.kind == "doc" && t.broad {
        &["doc", "pdf"]
    } else if t.kind == "image" && t.broad {
        &["image", "screenshot"]
    } else {
        std::slice::from_ref(&t.kind)
    };
    values.iter().map(|v| (*v).to_owned()).collect()
}
fn result(
    original: &str,
    n: &Normalized,
    t: &Term,
    noun: (usize, usize),
    request: (usize, usize),
    extra: Option<(usize, usize)>,
    language: Option<&str>,
    source: &str,
) -> ExplicitTarget {
    let request_span = n.span(request.0, request.1);
    let mut removal_spans = vec![request_span.clone()];
    if let Some((a, b)) = extra.filter(|(a, b)| a < b) {
        removal_spans.push(n.span(a, b));
    }
    removal_spans.sort_by_key(|s| s.start);
    let residual: String = original
        .char_indices()
        .filter(|(at, _)| !removal_spans.iter().any(|s| s.start <= *at && *at < s.end))
        .map(|(_, c)| c)
        .collect();
    ExplicitTarget {
        kind: t.kind.into(),
        kinds: kinds(t),
        extensions: t
            .format
            .map(|format| format.extensions().map(str::to_owned).collect()),
        excluded_extensions: Vec::new(),
        noun_span: n.span(noun.0, noun.1),
        request_span,
        removal_spans,
        residual: residual.trim().into(),
        language: language.unwrap_or(t.language).into(),
        source: source.into(),
    }
}

static SUFFIX_LINKS: &[(&str, &str)] = &[
    ("en", "as an"),
    ("en", "as a"),
    ("en", "as"),
    ("en", "in the format"),
    ("en", "in"),
    ("de", "als"),
    ("de", "auch als"),
    ("de", "im format"),
    ("fr", "au format"),
    ("fr", "en"),
    ("fr", "existe en"),
    ("fr", "sous format"),
    ("ar", "بصيغة"),
    ("ar", "بتنسيق"),
];
static EXCLUSIONS: &[(&str, &str)] = &[
    ("en", "anything but"),
    ("en", "but not"),
    ("en", "excluding"),
    ("en", "except"),
    ("en", "without"),
    ("de", "außer"),
    ("de", "ohne"),
    ("fr", "sauf"),
    ("fr", "hors"),
    ("fr", "sans"),
    ("ar", "ما عدا"),
    ("ar", "باستثناء"),
    ("ar", "من غير"),
    ("ar", "بدون"),
    ("zh", "除了"),
    ("zh", "不包括"),
    ("zh", "排除"),
];
static FORMAT_WRAPPERS: &[(&str, &str)] = &[
    ("en", "copy"),
    ("en", "copies"),
    ("en", "file"),
    ("en", "files"),
    ("en", "version"),
    ("de", "datei"),
    ("de", "version"),
    ("fr", "version"),
    ("fr", "fichier"),
];

fn leading_phrase(
    rules: &[(&'static str, &str)],
    s: &str,
    at: usize,
) -> Option<(&'static str, usize)> {
    rules
        .iter()
        .filter_map(|(l, w)| phrase_end(s, at, w, l).map(|end| (*l, end)))
        .max_by_key(|(_, end)| *end)
}

fn alternative(s: &str, at: usize) -> Option<usize> {
    ALTERNATIVES
        .iter()
        .find_map(|&word| phrase_end(s, at, word, if word.chars().any(cjk) { "zh" } else { "en" }))
}

fn alternatives(
    s: &str,
    mut stop: usize,
    first: &'static Term,
    quotes: &[(usize, usize)],
) -> Option<(Vec<&'static Term>, usize)> {
    let mut other_terms = Vec::new();
    while let Some(end) = alternative(s, stop) {
        let start = skip_space(s, end);
        let other = head(s, start, quotes)
            .filter(|other| first.format.is_some() && other.format.is_some())?;
        other_terms.push(other);
        stop = skip_space(s, start + other.word.len());
    }
    Some((other_terms, stop))
}

fn add_alternatives(target: &mut ExplicitTarget, other_terms: Vec<&Term>) {
    if other_terms.is_empty() {
        return;
    }
    target
        .kinds
        .extend(other_terms.iter().flat_map(|t| kinds(t)));
    target.kinds.sort_unstable();
    target.kinds.dedup();
    let extensions = target.extensions.get_or_insert_with(Vec::new);
    extensions.extend(
        other_terms
            .iter()
            .filter_map(|t| t.format)
            .flat_map(Format::extensions)
            .map(str::to_owned),
    );
    extensions.sort_unstable();
    extensions.dedup();
    target.source = "explicit_format_alternatives".into();
}

fn terminal_end(s: &str) -> usize {
    s.trim_end_matches([' ', '?', '？', '؟', '!', '！', '.', '。'])
        .len()
}

fn format_subject_allowed(t: &Term, subject: &str, linked: bool) -> bool {
    if t.word == "word" {
        return subject.is_empty()
            || linked
                && !["mouth", "advice", "caution", "wisdom", "warning", "thanks"]
                    .iter()
                    .any(|w| phrase_end(subject, 0, w, "en").is_some());
    }
    if matches!(
        t.word.as_str(),
        "powerpoint"
            | "microsoft powerpoint"
            | "microsoft word"
            | "excel"
            | "microsoft excel"
            | "ورد"
            | "الورد"
            | "وورد"
            | "الوورد"
    ) {
        return subject.is_empty() || linked || subject.chars().next().is_some_and(cjk);
    }
    true
}

fn postfix_target(
    original: &str,
    n: &Normalized,
    quotes: &[(usize, usize)],
    at: usize,
    prefix_language: Option<&str>,
) -> Option<ExplicitTarget> {
    let s = n.text.as_str();
    let end = terminal_end(s);
    // A punctuation-delimited type fragment can follow the subject and its
    // own command wrapper, such as “budget: bitte die .pptx”.
    for (relative, delimiter) in s[at..end.max(at)].char_indices().rev() {
        if !matches!(delimiter, ',' | '،' | '，' | ':' | '：' | ';' | '；') {
            continue;
        }
        let marker = at + relative;
        let after = marker + delimiter.len_utf8();
        let (prefix, language) = prefix(&s[after..], &protected(&s[after..]));
        let start = after + prefix;
        let Some(t) = head(s, start, quotes) else {
            continue;
        };
        let stop = start + t.word.len();
        if marker <= at
            || stop != end
            || overlaps(quotes, marker, stop)
            || (t.format.is_none()
                && !t.word.starts_with("voice memo")
                && !t.word.starts_with("voice note"))
        {
            continue;
        }
        return Some(result(
            original,
            n,
            t,
            (start, stop),
            (marker, s.len()),
            (at > 0).then_some((0, at)),
            prefix_language.or(language),
            "explicit_postfix_target",
        ));
    }

    // Chinese can ask whether the same subject has a named format copy.
    let without_question = s[..end].trim_end_matches(['吗', '嗎', '么', '麼']);
    if let Some(format_end) = ["版本", "格式", "表格", "檔", "档", "表", "版"]
        .into_iter()
        .find_map(|suffix| without_question.strip_suffix(suffix).map(str::len))
    {
        for (relative, marker) in s[at..format_end.max(at)].char_indices().rev() {
            if !matches!(marker, '有' | '的') {
                continue;
            }
            let marker_start = at + relative;
            let start = marker_start + marker.len_utf8();
            let Some(t) = head(s, start, quotes).filter(|t| t.format.is_some()) else {
                continue;
            };
            if marker_start > at
                && start + t.word.len() == format_end
                && !overlaps(quotes, marker_start, end)
            {
                return Some(result(
                    original,
                    n,
                    t,
                    (start, format_end),
                    (marker_start, s.len()),
                    (at > 0).then_some((0, at)),
                    prefix_language.or(Some("zh")),
                    "explicit_postfix_target",
                ));
            }
        }
    }
    for marker_word in ["要可编辑的", "要可編輯的", "的可编辑", "的可編輯"] {
        if let Some(relative) = s[at..].rfind(marker_word) {
            let marker = at + relative;
            let noun_start = marker + marker_word.len();
            if let Some(t) = head(s, noun_start, quotes).filter(|t| {
                marker > at
                    && t.format.is_some()
                    && noun_start + t.word.len() == end
                    && !overlaps(quotes, marker, end)
            }) {
                return Some(result(
                    original,
                    n,
                    t,
                    (noun_start, end),
                    (marker, s.len()),
                    (at > 0).then_some((0, at)),
                    prefix_language.or(Some("zh")),
                    "explicit_postfix_target",
                ));
            }
        }
    }
    // In a conversion construction the same positive alternatives can follow
    // the format connector, as in “lease as PDF or Word”.
    let french_polite_end = [" stp", " svp", " s'il te plaît", " s'il vous plaît"]
        .into_iter()
        .find_map(|ending| s[..end].strip_suffix(ending))
        .map_or(end, |before| before.trim_end_matches([' ', ',']).len());
    for (relative, previous) in s[at..end.max(at)].char_indices() {
        let marker = at + relative;
        let begin = marker + previous.len_utf8();
        let (l, after) = if previous == '的' {
            ("zh", begin)
        } else if previous == ' ' {
            let Some(found) = leading_phrase(SUFFIX_LINKS, s, begin) else {
                continue;
            };
            found
        } else {
            continue;
        };
        if marker <= at || overlaps(quotes, marker, after) {
            continue;
        }
        let start = skip_space(s, after);
        let Some(first) = head(s, start, quotes).filter(|t| t.format.is_some()) else {
            continue;
        };
        let first_end = start + first.word.len();
        let Some((others, stop)) = alternatives(s, skip_space(s, first_end), first, quotes) else {
            continue;
        };
        let expected_end = if l == "fr" { french_polite_end } else { end };
        if stop != skip_space(s, expected_end) || others.is_empty() && l == "zh" {
            continue;
        }
        let mut target = result(
            original,
            n,
            first,
            (start, first_end),
            (marker, s.len()),
            (at > 0).then_some((0, at)),
            prefix_language.or(Some(l)),
            "explicit_postfix_target",
        );
        add_alternatives(&mut target, others);
        return Some(target);
    }
    for t in TERMS.iter() {
        let Some(start) = s[..end].strip_suffix(&t.word).map(str::len) else {
            continue;
        };
        if start <= at || overlaps(quotes, start, end) {
            continue;
        }
        let before = s[at..start].trim_end_matches(' ');
        if t.word.starts_with('.') && s[..start].chars().next_back().is_some_and(is_word) {
            let Some(subject) = ["那套", "那份", "那个", "那個"]
                .into_iter()
                .find_map(|marker| before.strip_suffix(marker))
            else {
                continue;
            };
            if subject.is_empty() || !subject.chars().any(cjk) {
                continue;
            }
            return Some(result(
                original,
                n,
                t,
                (start, end),
                (at + subject.len(), s.len()),
                (at > 0).then_some((0, at)),
                prefix_language.or(Some("zh")),
                "explicit_postfix_target",
            ));
        }
        let presentation_subject = match t.word.as_str() {
            "slides" | "slide deck" | "slide decks" if s[at..start].ends_with(' ') => Some(before),
            "folien" | "foliensatz" => before
                .strip_suffix('-')
                .or_else(|| s[at..start].ends_with(' ').then_some(before)),
            _ => None,
        }
        .filter(|subject| {
            let last = subject.rsplit([' ', '-']).next().unwrap_or_default();
            ![
                "water",
                "playground",
                "microscope",
                "microscopy",
                "histology",
                "specimen",
                "glass",
                "drawer",
                "shoe",
                "kunststoff",
                "frischhalte",
                "aluminium",
                "klebefolie",
                "kleb",
            ]
            .contains(&last)
        });
        let bare_suffix = (matches!(t.format, Some(Format::Exact(_)))
            && (t.word.starts_with('.')
                || t.word == "pdf"
                || formats::BARE_SUFFIXES.contains(&t.word.as_str()))
            || matches!(
                t.word.as_str(),
                "word version" | "word copy" | "وورد" | "الوورد"
            ))
            && s[at..start].ends_with(' ');
        let linked_content = presentation_subject.is_some() && before.contains(" on ")
            || LINKS.iter().any(|(_, link)| {
                before
                    .strip_suffix(link)
                    .is_some_and(|head| head.ends_with(' '))
                    // Genitives inside the subject ("cost of travel") do not bind a
                    // trailing suffix. Topic markers can explicitly make it content.
                    || (matches!(*link, "about" | "über" | "sur" | "à propos de" | "عن" | "بخصوص")
                        && before.contains(&format!(" {link} ")))
            });
        let eastern = matches!(t.language, "zh" | "ja")
            || t.format.is_some() && before.chars().next_back().is_some_and(cjk);
        let (remove_start, language) =
            if !linked_content && (bare_suffix || presentation_subject.is_some()) {
                (at + presentation_subject.unwrap_or(before).len(), None)
            } else if eastern {
                let linker = if t.language == "ja" { 'の' } else { '的' };
                let subject = before.strip_suffix(linker).unwrap_or(before);
                let linked = subject != before;
                if subject.is_empty()
                    || negative(subject)
                    || [
                        "不要", "不是", "没有", "更改", "删除", "拍摄", "编辑", "转换",
                    ]
                    .iter()
                    .any(|w| subject.contains(w))
                    || (t.word == "表"
                        && ![
                            "预算", "預算", "费用", "費用", "报销", "報銷", "工资", "工資", "统计",
                            "統計",
                        ]
                        .iter()
                        .any(|word| subject.ends_with(word)))
                    || (!linked
                        && (t.language == "ja"
                            || !subject.chars().any(cjk)
                            || subject.contains(' ')
                            || subject.contains("关于")))
                    || ALTERNATIVES.iter().any(|&word| {
                        subject.strip_suffix(word).is_some_and(|before| {
                            word.chars().any(cjk)
                                || word.chars().all(|c| !is_word(c))
                                || before.chars().next_back().is_none_or(|c| !is_word(c))
                        })
                    })
                {
                    continue;
                }
                (
                    at + subject.len(),
                    Some(if t.language == "ja" { "ja" } else { "zh" }),
                )
            } else {
                continue;
            };
        if remove_start <= at || overlaps(quotes, remove_start, end) {
            continue;
        }
        return Some(result(
            original,
            n,
            t,
            (start, end),
            (remove_start, s.len()),
            (at > 0).then_some((0, at)),
            prefix_language.or(language),
            "explicit_postfix_target",
        ));
    }
    None
}

fn excluded_target(
    original: &str,
    n: &Normalized,
    quotes: &[(usize, usize)],
    at: usize,
) -> Option<ExplicitTarget> {
    let s = n.text.as_str();
    let (language, after) = leading_phrase(EXCLUSIONS, s, at)?;
    let start = skip_space(s, after);
    let t = head(s, start, quotes)?;
    let format = t.format?;
    let noun_end = start + t.word.len();
    let stop = skip_space(s, noun_end);
    let stop = match leading_phrase(LINKS, s, stop) {
        Some((_, end)) => skip_space(s, end),
        None if stop >= terminal_end(s) => s.len(),
        None => return None,
    };
    let mut target = result(
        original,
        n,
        t,
        (start, noun_end),
        (0, stop),
        None,
        Some(language),
        "explicit_type_exclusion",
    );
    target.kinds.clear();
    target.extensions = None;
    target
        .excluded_extensions
        .extend(format.extensions().map(str::to_owned));
    Some(target)
}

fn postfix_exclusion(
    original: &str,
    n: &Normalized,
    quotes: &[(usize, usize)],
    at: usize,
) -> Option<ExplicitTarget> {
    let s = n.text.as_str();
    let end = terminal_end(s);
    let at = s[at..]
        .strip_prefix("أي ملف ل")
        .map_or(at, |tail| s.len() - tail.len());
    let markers = [
        ("en", "excluding"),
        ("en", "except"),
        ("fr", "sauf"),
        ("de", "außer"),
        ("ar", "ما عدا"),
        ("ar", "باستثناء"),
        ("zh", "除了"),
        ("zh", "不包括"),
        ("zh", "排除"),
    ];
    for (relative, _) in s.get(at..end)?.char_indices() {
        let marker = at + relative;
        let Some((language, after)) = leading_phrase(&markers, s, marker) else {
            continue;
        };
        if language != "zh"
            && !s[..marker]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | '،' | ';'))
        {
            continue;
        }
        let (relative, _) = prefix(&s[after..], &protected(&s[after..]));
        let start = after + relative;
        let Some(t) = head(s, start, quotes).filter(|t| t.format.is_some()) else {
            continue;
        };
        let stop = start + t.word.len();
        if stop > end
            || overlaps(quotes, marker, stop)
            || !matches!(s[stop..end].trim(), "" | "都行" | "都可以")
        {
            continue;
        }
        let subject_end = s[..marker]
            .trim_end_matches([' ', ',', '،', '，', ';', '；'])
            .len()
            .max(at);
        let mut target = result(
            original,
            n,
            t,
            (start, stop),
            (subject_end, s.len()),
            (at > 0).then_some((0, at)),
            Some(language),
            "explicit_type_exclusion",
        );
        target.kinds.clear();
        target.excluded_extensions = target.extensions.take().unwrap_or_default();
        return Some(target);
    }
    None
}

fn trailing_exclusion(
    s: &str,
    from: usize,
    quotes: &[(usize, usize)],
) -> Option<(usize, &'static Term, usize)> {
    let end = terminal_end(s);
    let direct = leading_phrase(EXCLUSIONS, s, from).and_then(|(_, after)| {
        let start = skip_space(s, after);
        let t = head(s, start, quotes).filter(|t| t.format.is_some())?;
        (start + t.word.len() == end && !overlaps(quotes, from, end)).then_some((from, t, s.len()))
    });
    if direct.is_some() {
        return direct;
    }
    for (offset, delimiter) in s
        .get(from..end)?
        .char_indices()
        .filter(|(_, c)| matches!(c, ',' | '،' | '，' | ';' | '；'))
    {
        let start = from + offset;
        let marker = skip_space(s, start + delimiter.len_utf8());
        let Some((_, after)) = leading_phrase(EXCLUSIONS, s, marker) else {
            continue;
        };
        let Some(t) = head(s, skip_space(s, after), quotes) else {
            continue;
        };
        let noun_end = skip_space(s, after) + t.word.len();
        if t.format.is_some() && noun_end == end && !overlaps(quotes, start, noun_end) {
            return Some((start, t, s.len()));
        }
    }
    None
}

pub fn explicit_target(text: &str) -> Option<ExplicitTarget> {
    analyze_target(text).target
}

pub(super) fn command_prefix(text: &str) -> Option<SourceSpan> {
    let n = normalized(text);
    let (at, _) = prefix(&n.text, &protected(&n.text));
    (at > skip_space(&n.text, 0)).then(|| n.span(0, at))
}

pub fn analyze_target(text: &str) -> TargetAnalysis {
    let abstain = |reason: &str| TargetAnalysis {
        target: None,
        abstention: Some(reason.into()),
    };
    let found = |target| TargetAnalysis {
        target: Some(target),
        abstention: None,
    };
    if text.chars().take(MAX_QUERY_CHARS + 1).count() > MAX_QUERY_CHARS {
        return abstain("input_too_long");
    }
    let n = normalized(text);
    let s = n.text.as_str();
    if s.trim().is_empty() {
        return abstain("empty_query");
    }
    let quotes = protected(s);
    let (at, prefix_language) = prefix(s, &quotes);
    if let Some(target) = excluded_target(text, &n, &quotes, at) {
        return found(target);
    }
    if negative(&s[at..]) {
        return abstain("negated_target");
    }
    if [
        "how to",
        "how do",
        "how can",
        "what is",
        "what are",
        "wie man",
        "wie kann",
        "comment ouvrir",
        "comment créer",
        "ازاي",
        "كيف",
        "如何",
    ]
    .iter()
    .any(|question| {
        phrase_end(
            s,
            at,
            question,
            if question.chars().any(cjk) {
                "zh"
            } else {
                "en"
            },
        )
        .is_some()
    }) {
        return abstain("type_word_is_content_modifier");
    }

    let first = head(s, at, &quotes);
    if first.is_none() {
        if let Some(target) = postfix_exclusion(text, &n, &quotes, at) {
            return found(target);
        }
    }
    if first.is_none_or(|t| {
        let stop = skip_space(s, at + t.word.len());
        leading_phrase(LINKS, s, stop).is_none() && alternative(s, stop).is_none()
    }) {
        if let Some(target) = postfix_target(text, &n, &quotes, at, prefix_language) {
            return found(target);
        }
    }
    let Some(t) = first else {
        return abstain(if overlaps(&quotes, at, (at + 1).min(s.len())) {
            "quoted_target"
        } else {
            "no_explicit_target"
        });
    };
    let noun_end = at + t.word.len();
    let Some((others, mut stop)) = alternatives(s, skip_space(s, noun_end), t, &quotes) else {
        return abstain("ambiguous_target_alternatives");
    };
    let mut effective = t;
    let mut noun = (at, noun_end);
    if others.is_empty() {
        if let Some(other) = head(s, stop, &quotes).filter(|other| {
            if let Some(Format::Exact(ext)) = other.format {
                t.format
                    .is_some_and(|format| format.extensions().any(|allowed| allowed == ext))
                    || t.broad && kinds(t).iter().any(|kind| kind == other.kind)
            } else {
                false
            }
        }) {
            effective = other;
            noun = (stop, stop + other.word.len());
            stop = skip_space(s, noun.1);
        }
    }
    if effective.format.is_some() {
        if let Some((_, after)) = leading_phrase(FORMAT_WRAPPERS, s, stop) {
            let after = skip_space(s, after);
            if after >= terminal_end(s) || leading_phrase(LINKS, s, after).is_some() {
                stop = after;
            }
        }
    }
    if modifier(&s[stop..]) {
        return abstain("type_word_is_content_modifier");
    }
    let linked = leading_phrase(LINKS, s, stop);
    let subject_start = linked.map_or(stop, |(_, end)| skip_space(s, end));
    let subject = &s[subject_start..terminal_end(s).max(subject_start)];
    if effective.word == "vocal"
        && prefix_language != Some("fr")
        && !linked.is_some_and(|(language, _)| language == "fr")
    {
        return abstain("ambiguous_format_name");
    }
    if (others.is_empty() && !format_subject_allowed(effective, subject, linked.is_some()))
        || (effective.word == "word"
            && others.is_empty()
            && linked.is_some_and(|(_, end)| &s[stop..end] != "of"))
    {
        return abstain("ambiguous_format_name");
    }
    if effective.word == "word" && others.is_empty() && linked.is_none() && subject.is_empty() {
        let word = n.span(at, noun_end);
        if !text[word.start..word.end].starts_with('W') {
            return abstain("ambiguous_format_name");
        }
    }
    let mut language = prefix_language;
    if let Some((l, link_end)) = linked {
        stop = skip_space(s, link_end);
        language = language.or(Some(l));
    }
    let excluded = trailing_exclusion(s, stop.min(terminal_end(s)), &quotes);
    let extra = excluded.as_ref().map(|&(start, _, end)| (start, end));
    if stop >= terminal_end(s) && excluded.is_none() {
        stop = s.len();
    }
    let mut target = result(
        text,
        &n,
        effective,
        noun,
        (0, stop),
        extra,
        language,
        "explicit_prefix_target",
    );
    add_alternatives(&mut target, others);
    if let Some(format) = excluded.and_then(|(_, t, _)| t.format) {
        target
            .excluded_extensions
            .extend(format.extensions().map(str::to_owned));
    }
    found(target)
}
