//! Deterministic requested-target contracts. No model or search index is used.
use serde_json::{json, Value};
use snapx::decision::{plan_query, router, Config};

fn rules(query: &str) -> Value {
    let config = Config {
        url: String::new(),
        model: String::new(),
        strategy: "rules_status".into(),
        threshold: 0.7,
        timeout_ms: 500,
    };
    serde_json::to_value(plan_query(&config, query, &json!({})).unwrap()).unwrap()
}

#[test]
fn bare_photo_query_has_the_same_strong_kind_as_wrapped_query() {
    assert_eq!(
        rules("photo of rice invoice")["request"]["kinds"],
        json!(["image"])
    );
    assert_eq!(
        rules("Find photo of rice invoice")["request"]["kinds"],
        json!(["image"])
    );
    assert_eq!(
        rules("صورة فاتورة رز")["request"]["kinds"],
        json!(["image", "screenshot"])
    );
}

#[test]
fn supported_catalog_languages_have_source_backed_head_or_suffix_forms() {
    for (language, query, kind, residual) in [
        ("en", "photos of rice invoice", "image", "rice invoice"),
        ("ar", "صورة فاتورة رز", "image", "فاتورة رز"),
        ("zh", "米饭发票的照片", "image", "米饭发票"),
        ("de", "Foto von der Reisrechnung", "image", "Reisrechnung"),
        ("es", "imagen de la factura", "image", "factura"),
        (
            "fr",
            "capture d'écran de la facture",
            "screenshot",
            "facture",
        ),
        ("pt", "vídeo da fatura", "video", "fatura"),
        ("ru", "фото квитанции", "image", "квитанции"),
        ("hi", "तस्वीर रसीद", "image", "रसीद"),
        ("bn", "ছবি রসিদ", "image", "রসিদ"),
        ("ja", "領収書の画像", "image", "領収書"),
        ("ko", "사진 영수증", "image", "영수증"),
        ("it", "immagine della fattura", "image", "fattura"),
        ("tr", "resim fatura", "image", "fatura"),
        ("id", "gambar faktur", "image", "faktur"),
        ("ur", "تصویر رسید", "image", "رسید"),
    ] {
        assert!(snapx::query_target::SUPPORTED_LANGUAGES.contains(&language));
        let target =
            router::explicit_target(query).unwrap_or_else(|| panic!("missing target: {query}"));
        assert_eq!(target.kind, kind, "{query}");
        assert_eq!(target.residual, residual, "{query}");
        assert!(!&query[target.noun_span.start..target.noun_span.end].is_empty());
        assert!(
            query.is_char_boundary(target.request_span.start)
                && query.is_char_boundary(target.request_span.end)
        );
    }
}

#[test]
fn type_ontology_is_narrow_for_formats_and_photos_and_broad_for_documents() {
    for (query, kinds) in [
        ("photo of rice invoice", vec!["image"]),
        ("images of rice invoice", vec!["image", "screenshot"]),
        ("screenshot of rice invoice", vec!["screenshot"]),
        ("PDF of rice invoice", vec!["pdf"]),
        ("PDF document of rice invoice", vec!["pdf"]),
        ("video of rice invoice", vec!["video"]),
        ("audio recording of rice invoice", vec!["audio"]),
        ("document about a photo", vec!["doc", "pdf"]),
        ("米饭发票PDF文件", vec!["pdf"]),
        ("发票图片", vec!["image", "screenshot"]),
        ("تسجيل صوتي للفاتورة", vec!["audio"]),
    ] {
        assert_eq!(
            router::explicit_target(query).unwrap().kinds,
            kinds,
            "{query}"
        );
    }
    for query in ["photo", "PDF", "video", "audio"] {
        assert!(router::explicit_target(query).unwrap().residual.is_empty());
    }
    for query in ["recording of rice invoice", "تسجيل الفاتورة", "文件"] {
        assert!(
            router::explicit_target(query).is_none(),
            "ambiguous {query}"
        );
    }
}

#[test]
fn polite_mixed_language_and_nfkc_recognition_keep_original_source_offsets() {
    for (query, residual) in [
        (
            "Could you please show me a photo of rice invoice",
            "rice invoice",
        ),
        ("لو سمحت هاتلي صورة فاتورة رز", "فاتورة رز"),
        ("عايزPDF", ""),
        ("عايز ＰＤＦ لفاتورة الرز", "لفاتورة الرز"),
        ("Bitte zeig mir ein Bild der Rechnung", "Rechnung"),
        ("请找米饭发票的照片", "米饭发票"),
        ("صُورَة فاتورة رز", "فاتورة رز"),
    ] {
        assert_eq!(
            router::explicit_target(query).unwrap().residual,
            residual,
            "{query}"
        );
    }
    let query = "  Please show me a ＰＨＯＴＯ of  \"Rice   Invoice\"  not PDF  ";
    let target = router::explicit_target(query).unwrap();
    assert_eq!(
        &query[target.noun_span.start..target.noun_span.end],
        "ＰＨＯＴＯ"
    );
    assert_eq!(target.residual, "\"Rice   Invoice\"  not PDF");
    let target = router::explicit_target("「米飯の請求書」の写真").unwrap();
    assert_eq!(target.residual, "「米飯の請求書」");
}

#[test]
fn negation_quotes_alternatives_content_modifiers_and_actions_do_not_become_filters() {
    for query in [
        "not a photo",
        "Find not a photo of rice invoice",
        "عايز مش صورة فاتورة",
        "بدون صورة فاتورة",
        "keine Fotos von Rechnungen",
        "不是发票的照片",
        "请不要照片",
        "Find \"photo\" of rice invoice",
        "\"photo of rice invoice\"",
        "«صورة» فاتورة رز",
        "photo or PDF of invoice",
        "photo/PDF of invoice",
        "photos and videos",
        "صورة أو PDF",
        "照片或PDF",
        "PDF或照片",
        "invoice for photo printing",
        "photo printing invoice",
        "image editing tutorial",
        "图片编辑",
        "photojournalism",
        "pdfreader",
        "take screenshot",
        "change wallpaper photo",
        "qwerty unknown topic",
    ] {
        assert!(
            router::explicit_target(query).is_none(),
            "must not constrain: {query}"
        );
    }
    for query in [
        "photo of \"invoice or PDF\"",
        "document about a photo",
        "document about photo or PDF",
    ] {
        assert!(
            router::explicit_target(query).is_some(),
            "outer target lost: {query}"
        );
    }
    assert!(router::explicit_target(&format!("photo {}", "x".repeat(2048))).is_none());
}
