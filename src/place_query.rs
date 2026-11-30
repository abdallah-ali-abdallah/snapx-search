//! Extract only source-backed place names from multilingual search text.
//!
//! An implicit location needs a location connector and an exact gazetteer or
//! installed OSM alias. Quoted or negated locations are never interpreted.
use crate::place_search::{self, Place};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct GroundedQuery {
    /// The original, exact source spelling, including any qualifiers.
    pub place_text: String,
    /// UTF-8 byte range in the source query, for an explicit user selection.
    pub source_range: Range<usize>,
    pub places: Vec<Place>,
    /// The remaining subject words, never a model-generated rewrite.
    pub residual: String,
}

#[derive(Clone, Copy)]
struct Connector {
    word: &'static str,
    before: bool,
    attached: bool,
}

// Languages without spaces use attached connectors; the others require word
// boundaries, so English "in" does not match the middle of another word.
const CONNECTORS: &[Connector] = &[
    Connector { word: "near", before: true, attached: false },
    Connector { word: "from", before: true, attached: false },
    Connector { word: "fra", before: true, attached: false },
    Connector { word: "within", before: true, attached: false },
    Connector { word: "in", before: true, attached: false },
    Connector { word: "at", before: true, attached: false },
    Connector { word: "في", before: true, attached: false },
    Connector { word: "من", before: true, attached: false },
    Connector { word: "داخل", before: true, attached: false },
    Connector { word: "قرب", before: true, attached: false },
    Connector { word: "en", before: true, attached: false },
    Connector { word: "dans", before: true, attached: false },
    Connector { word: "depuis", before: true, attached: false },
    Connector { word: "desde", before: true, attached: false },
    Connector { word: "de", before: true, attached: false },
    Connector { word: "à", before: true, attached: false },
    Connector { word: "em", before: true, attached: false },
    Connector { word: "aus", before: true, attached: false },
    Connector { word: "bei", before: true, attached: false },
    Connector { word: "из", before: true, attached: false },
    Connector { word: "в", before: true, attached: false },
    Connector { word: "di", before: true, attached: false },
    Connector { word: "dari", before: true, attached: false },
    Connector { word: "在", before: true, attached: true },
    Connector { word: "从", before: true, attached: true },
    Connector { word: "於", before: true, attached: true },
    Connector { word: "में", before: false, attached: false },
    Connector { word: "से", before: false, attached: false },
    Connector { word: "থেকে", before: false, attached: false },
    Connector { word: "তে", before: false, attached: true },
    Connector { word: "میں", before: false, attached: false },
    Connector { word: "سے", before: false, attached: false },
    Connector { word: "から", before: false, attached: true },
    Connector { word: "で", before: false, attached: true },
    Connector { word: "の", before: false, attached: true },
    Connector { word: "의", before: false, attached: true },
    Connector { word: "에서", before: false, attached: true },
    Connector { word: "에", before: false, attached: true },
    Connector { word: "'da", before: false, attached: true },
    Connector { word: "'de", before: false, attached: true },
    Connector { word: "'dan", before: false, attached: true },
    Connector { word: "'den", before: false, attached: true },
];

fn word(c: char) -> bool { c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c) }
fn unspaced(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9fff | 0xf900..=0xfaff | 0x3040..=0x30ff | 0xac00..=0xd7af)
}

fn quoted_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut open: Option<(char, usize)> = None;
    for (at, c) in text.char_indices() {
        if let Some((quote, start)) = open {
            if c == quote {
                ranges.push(start..at + c.len_utf8());
                open = None;
            }
        } else if c == '"' || (c == '\'' && text[..at].chars().last().is_none_or(|c| !word(c))) {
            open = Some((c, at));
        }
    }
    if let Some((_, start)) = open { ranges.push(start..text.len()); }
    ranges
}

fn overlaps(range: &Range<usize>, protected: &[Range<usize>]) -> bool {
    protected.iter().any(|p| range.start < p.end && p.start < range.end)
}

/// A negator before the connector negates the place only when the words
/// between them are glue or a media noun. "no photos in Berlin" is negated;
/// "photos without snow in Berlin" still asks for Berlin.
fn negated(prefix: &str) -> bool {
    let text = crate::text::MatchText::new(prefix);
    let Some(negator) = crate::lexicon::negation::before(&text, prefix.len()) else {
        return false;
    };
    let between = &prefix[negator.end..];
    between.split_whitespace().all(|token| {
        let clean = token.trim_matches(|c: char| !word(c)).to_lowercase();
        clean.is_empty()
            || GLUE.contains(&clean.as_str())
            || crate::lexicon::kinds::is_kind_word(&clean)
    })
}

fn trimmed_span(text: &str, range: Range<usize>) -> Range<usize> {
    let slice = &text[range.clone()];
    let trim = |c: char| c.is_whitespace() || matches!(c, ',' | '،' | '，' | '.' | '!' | '?' | '؟' | '。' | '、');
    let start = range.start + slice.len() - slice.trim_start_matches(trim).len();
    let end = range.start + slice.trim_end_matches(trim).len();
    start.min(end)..end
}

fn boundary_at(text: &str, at: usize) -> bool {
    let previous = text[..at].chars().last();
    let next = text[at..].chars().next();
    previous.is_none_or(|c| !word(c) || unspaced(c)) || next.is_none_or(|c| !word(c) || unspaced(c))
}

const GLUE: &[&str] = &[
        "a", "an", "the", "my", "mine", "me", "of", "for", "taken", "take", "i", "that", "which", "show", "find", "please",
        "photo", "photos", "picture", "pictures", "image", "images", "photograph", "photographs",
        "صور", "الصور", "صوري", "صورة", "صوره", "الصورة", "صورتها", "التقطتها", "التقطت", "التقطها", "التقطناها", "لي", "خاصتي", "اعرض", "اريد",
        "foto", "fotos", "bild", "bilder", "imagen", "imágenes", "imagem", "imagens", "фото", "तस्वीर", "फोटो", "ছবি", "写真", "画像", "照片", "图片", "图像", "사진", "fotoğraf", "fotoğraflar", "تصویر", "تصاویر",
        "meine", "mein", "mes", "moi", "mis", "mías", "minhas", "minha", "мои", "मेरी", "मेरे", "আমার", "私の", "내", "benim", "saya", "میرے", "میری",
    "拍的", "拍摄的", "我拍的", "撮った", "撮影した", "찍은",
];

fn meaningful_residual(text: String) -> String {
    let text = crate::query_target::explicit_target(&text)
        .filter(|target| target.kind == "image")
        .map(|target| target.residual)
        .unwrap_or(text);
    let protected = quoted_ranges(&text);
    let mut offset = 0;
    text.split_whitespace().filter(|token| {
        let start = offset + text[offset..].find(*token).unwrap_or(0);
        offset = start + token.len();
        if overlaps(&(start..offset), &protected) { return true; }
        let clean = token.trim_matches(|c: char| !word(c)).to_lowercase();
        !clean.is_empty() && !GLUE.contains(&clean.as_str())
    }).collect::<Vec<_>>().join(" ")
}

/// Identify one unquoted, non-negated location span. Unknown and ambiguous
/// multi-location phrases are left to the ordinary search, not guessed.
pub fn identify(text: &str) -> Option<GroundedQuery> {
    if text.len() > 256 || text.trim().is_empty() { return None; }
    if crate::query_target::explicit_target(text).is_some_and(|target| target.kind != "image") { return None; }
    let protected = quoted_ranges(text);
    let boundaries: Vec<usize> = text.char_indices().map(|(at, _)| at).chain(std::iter::once(text.len())).collect();
    let mut found: Vec<(Range<usize>, Range<usize>, Vec<Place>)> = Vec::new();
    let mut attempts = 0;
    for &at in &boundaries {
        for connector in CONNECTORS {
            let end = at.saturating_add(connector.word.len());
            let Some(piece) = text.get(at..end) else { continue };
            if !piece.eq_ignore_ascii_case(connector.word) { continue; }
            if !connector.attached && (!boundary_at(text, at) || !boundary_at(text, end)) { continue; }
            let marker = at..end;
            if overlaps(&marker, &protected) || negated(&text[..at]) { continue; }
            let mut spans: Vec<Range<usize>> = if connector.before {
                boundaries.iter().copied().filter(|&end| end > marker.end && end - marker.end <= 128 && boundary_at(text, end))
                    .map(|end| trimmed_span(text, marker.end..end)).collect()
            } else {
                boundaries.iter().copied().filter(|&start| start < marker.start && marker.start - start <= 128 && boundary_at(text, start))
                    .map(|start| trimmed_span(text, start..marker.start)).collect()
            };
            spans.sort_by_key(|span| std::cmp::Reverse(span.end - span.start));
            spans.dedup();
            for span in spans {
                if span.start >= span.end || overlaps(&span, &protected) { continue; }
                let candidate = &text[span.clone()];
                if candidate.chars().filter(|c| word(*c)).count() < 2 { continue; }
                attempts += 1;
                if attempts > 96 { return None; }
                let places = place_search::resolve_exact(candidate);
                if !places.is_empty() {
                    found.push((span, marker.clone(), places));
                    break;
                }
            }
        }
    }
    found.sort_by_key(|(span, _, _)| std::cmp::Reverse(span.end - span.start));
    let (span, marker, places) = found.first()?.clone();
    if found.iter().skip(1).any(|(other, _, _)| other.end <= span.start || span.end <= other.start) { return None; }
    let residual: String = text.char_indices().filter(|(at, _)| !span.contains(at) && !marker.contains(at)).map(|(_, c)| c).collect();
    Some(GroundedQuery { place_text: text[span.clone()].to_owned(), source_range: span, places, residual: meaningful_residual(residual) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_subjects_and_abstains_on_quoted_or_negated_places() {
        let query = identify("photos of my dog in Berlin").unwrap();
        assert_eq!(query.place_text, "Berlin");
        assert!(query.residual.contains("dog"));
        assert!(identify("photos not in Berlin").is_none());
        assert!(identify("photos in \"Berlin\"").is_none());
        assert!(identify("Cairo vacation photos").is_none());
    }

    #[test]
    fn clause_negation_does_not_swallow_a_subject() {
        assert!(identify("no photos in Berlin").is_none());
        assert!(identify("not photos in Berlin").is_none());
        assert!(identify("مش صور في برلين").is_none());
        assert_eq!(
            identify("photos without snow in Berlin").unwrap().place_text,
            "Berlin"
        );
        assert_eq!(
            identify("صور بدون ثلج في برلين").unwrap().place_text,
            "برلين"
        );
    }

    #[test]
    fn multilingual_connectors_are_source_backed() {
        assert_eq!(identify("my photos from Berlin").unwrap().residual, "");
        assert_eq!(identify("在柏林拍的照片").unwrap().place_text, "柏林");
        assert_eq!(identify("صور التقطتها في القاهرة").unwrap().residual, "");
    }

    #[test]
    fn grounded_aliases_work_across_supported_scripts() {
        for (query, place) in [
            ("photos from Berlin", "Berlin"),
            ("صور في برلين", "برلين"),
            ("fotos en Berlín", "Berlín"),
            ("photos à Berlin", "Berlin"),
            ("fotos em Berlim", "Berlim"),
            ("Bilder aus Berlin", "Berlin"),
            ("фото в Берлин", "Берлин"),
            ("billeder fra Berlin", "Berlin"),
            ("बर्लिन में तस्वीर", "बर्लिन"),
            ("বার্লিন থেকে ছবি", "বার্লিন"),
            ("在柏林拍的照片", "柏林"),
            ("ベルリンで撮った写真", "ベルリン"),
            ("베를린에서 찍은 사진", "베를린"),
            ("Berlin'de fotoğraflar", "Berlin"),
            ("foto dari Berlin", "Berlin"),
            ("برلین میں تصاویر", "برلین"),
        ] {
            assert_eq!(identify(query).map(|found| found.place_text).as_deref(), Some(place), "{query}");
        }
    }
}
