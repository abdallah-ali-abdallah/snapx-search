use serde_json::{json, Value};
use snapx::natural_query::{folder_name_matches, interpret};
use snapx::query_target::explicit_target;

fn clock() -> Value {
    json!({"reference_now":"2026-11-17T10:00:00Z","timezone":"Africa/Cairo","week_start":"monday"})
}

fn folders(name: &str) -> Vec<String> {
    [
        "/home/me/Downloads",
        "/home/me/Work/Invoices",
        "/home/me/Personal/Invoices",
        "/home/me/Q3 Invoices",
    ]
    .into_iter()
    .filter(|path| name == *path || folder_name_matches(name, path.rsplit('/').next().unwrap()))
    .map(str::to_owned)
    .collect()
}

#[test]
fn exact_formats_and_families_across_five_languages() {
    for (query, subject, extension, other) in [
        ("PDF of the lease", "the lease", "pdf", "djvu"),
        ("الـPDF بتاع عقد الإيجار", "عقد الإيجار", "pdf", "djvu"),
        ("租房合同的PDF版", "租房合同", "pdf", "djvu"),
        ("Mietvertrag als PDF", "Mietvertrag", "pdf", "djvu"),
        ("le bail en PDF", "bail", "pdf", "djvu"),
        (
            "expo scientifique en PDF stp",
            "expo scientifique",
            "pdf",
            "djvu",
        ),
        ("le bail en PDF, s’il te plaît", "bail", "pdf", "djvu"),
        ("bakery order slides", "bakery order", "odp", "pdf"),
        (
            "Bäckereibestellung-Folien",
            "Bäckereibestellung",
            "odp",
            "pdf",
        ),
        ("فين الـxlsx بتاع معرض العلوم", "معرض العلوم", "xlsx", "xls"),
        ("word of the lease", "the lease", "docm", "odt"),
        ("عايز نسخة الوورد من عقد الشقة", "عقد الشقة", "doc", "odt"),
        ("租房合同的Word版", "租房合同", "dotx", "odt"),
        ("Word-Version vom Mietvertrag", "Mietvertrag", "dotm", "odt"),
        ("la version Word du bail", "bail", "docx", "odt"),
        (
            "slides about renewing the lease",
            "renewing the lease",
            "odp",
            "pdf",
        ),
        ("سلايدات تجديد عقد الإيجار", "تجديد عقد الإيجار", "odp", "pdf"),
        ("續租的幻燈片", "續租", "odp", "pdf"),
        (
            "Folien zur Mietvertragsverlängerung",
            "Mietvertragsverlängerung",
            "otp",
            "pdf",
        ),
        (
            "les diapos sur le renouvellement du bail",
            "le renouvellement du bail",
            "ppsx",
            "pdf",
        ),
        ("PPTX of orchid budget", "orchid budget", "pptx", "pptm"),
        ("swim meet PDF", "swim meet", "pdf", "djvu"),
        ("cost of travel xlsx", "cost of travel", "xlsx", "xls"),
        ("budget de juin pptx", "budget de juin", "pptx", "odp"),
        ("signed swim meet PDF", "signed swim meet", "pdf", "djvu"),
        ("bike repair in DOCM", "bike repair", "docm", "docx"),
        ("science fair in Word", "science fair", "docx", "odt"),
        (
            "editable Word copy of bakery order",
            "bakery order",
            "docx",
            "odt",
        ),
        ("Praxisumzug, PDF-Fassung", "Praxisumzug", "pdf", "djvu"),
        (
            "la copie Word modifiable pour expo scientifique",
            "expo scientifique",
            "docx",
            "odt",
        ),
        ("科学展要可编辑的Word", "科学展", "docx", "odt"),
        (
            "Schwimmwettkampf: bitte die .pptx",
            "Schwimmwettkampf",
            "pptx",
            "pptm",
        ),
        (
            "tu retrouves les slides .pptx pour compétition de natation ?",
            "compétition de natation ?",
            "pptx",
            "odp",
        ),
        (
            "any docm copy of the swim meet?",
            "the swim meet?",
            "docm",
            "docx",
        ),
        (
            "معانا نسخة docm من بطولة السباحة؟",
            "بطولة السباحة؟",
            "docm",
            "docx",
        ),
        ("游泳比赛有docm版吗", "游泳比赛", "docm", "docx"),
        (".doc of orchid budget", "orchid budget", "doc", "docx"),
        ("Excel-Datei zur Rechnung", "Rechnung", "xlsb", "ods"),
        (
            "spreadsheet about the invoice",
            "the invoice",
            "ods",
            "docx",
        ),
    ] {
        let target = explicit_target(query).unwrap_or_else(|| panic!("unrecognized {query}"));
        assert_eq!(target.residual, subject, "{query}");
        let extensions = target.extensions.expect("format target");
        assert!(
            extensions.contains(&extension.to_owned()),
            "{query}: {extensions:?}"
        );
        assert!(
            !extensions.contains(&other.to_owned()),
            "{query}: {extensions:?}"
        );
        assert!(!query[target.noun_span.start..target.noun_span.end].is_empty());
    }
}

#[test]
fn formats_preserve_requested_artifact_and_literal_content() {
    for (query, subject, extension) in [
        ("PDF of the presentation", "the presentation", "pdf"),
        ("presentation about PDFs", "PDFs", "odp"),
        ("PDF d’un dossier 007", "un dossier 007", "pdf"),
        ("Word copy of ‘PDF-9924’", "‘PDF-9924’", "doc"),
    ] {
        let target = explicit_target(query).unwrap();
        assert_eq!(target.residual, subject);
        assert!(target.extensions.unwrap().contains(&extension.into()));
    }
    for query in [
        "word of mouth",
        "word of advice",
        "the word “lease” in my notes",
        "notes about PowerPoint shortcuts",
        "“final.pptx” mentioned in the minutes",
        "final.pptx",
        "预算.pptx",
        "PDF-9924",
        "PDF.final",
        "Word-processing",
        "PowerPoint shortcuts",
        "PDF or the latest minutes",
        "photos and videos",
        "not a PDF",
        "PDF editor shortcuts",
        "how to open .pptx",
        "water slides",
        "Kunststoff-Folien",
        "notes on PowerPoint slides",
        "“bakery order slides”",
        "exemples en ‘PDF stp’",
        "فين «الـxlsx» مكتوب",
        "عرض معرض العلوم",
        "vocal exercises",
        "语音识别教程",
    ] {
        assert!(explicit_target(query).is_none(), "{query}");
        assert!(snapx::intent::preferred_kind(query).is_none(), "{query}");
    }
}

#[test]
fn explicit_spoken_formats_are_audio_but_generic_recording_is_ambiguous() {
    for (query, subject) in [
        ("back gate keys, the voice memo", "back gate keys"),
        ("التسجيل الصوتي اللي فيه استلام المفاتيح", "استلام المفاتيح"),
        ("后门拿钥匙的语音", "后门拿钥匙"),
        (
            "Sprachnotiz Schlüssel am Hintertor",
            "Schlüssel am Hintertor",
        ),
        (
            "le vocal où on parle des clés au portail arrière",
            "clés au portail arrière",
        ),
    ] {
        let target = explicit_target(query).unwrap_or_else(|| panic!("unrecognized {query}"));
        assert_eq!(target.kinds, ["audio"], "{query}");
        assert_eq!(target.residual, subject, "{query}");
    }
    assert!(explicit_target("التسجيل اللي فيه استلام المفاتيح").is_none());
}

#[test]
fn union_and_exclusion_are_independent_predicates() {
    let union = explicit_target("PDF or Word copy of the lease").unwrap();
    assert_eq!(union.residual, "the lease");
    let extensions = union.extensions.unwrap();
    for ext in ["pdf", "doc", "docx", "dotm"] {
        assert!(extensions.contains(&ext.into()));
    }
    for ext in ["djvu", "pptx", "odt"] {
        assert!(!extensions.contains(&ext.into()));
    }
    let exclusion = explicit_target("anything but PDF").unwrap();
    assert!(exclusion.kinds.is_empty());
    assert!(exclusion.extensions.is_none());
    assert!(exclusion.residual.is_empty());
    assert_eq!(exclusion.excluded_extensions, ["pdf"]);
    let combined = explicit_target("PDF or Word of the lease, except PDF").unwrap();
    assert_eq!(combined.residual, "the lease");
    assert_eq!(combined.excluded_extensions, ["pdf"]);
    for (query, subject) in [
        ("files for the lease except PDF", "files for the lease"),
        ("أي ملف لـمعرض العلوم ما عدا PDF", "معرض العلوم"),
        ("科学展除了PDF都行", "科学展"),
        ("alles zu Praxisumzug außer PDF", "Praxisumzug"),
        (
            "tout pour expo scientifique sauf le PDF",
            "expo scientifique",
        ),
    ] {
        let target = explicit_target(query).unwrap_or_else(|| panic!("unrecognized {query}"));
        assert_eq!(target.residual, subject, "{query}");
        assert_eq!(target.excluded_extensions, ["pdf"], "{query}");
        assert!(target.extensions.is_none());
    }
    for (query, subject) in [
        ("lease as PDF or Word", "lease"),
        ("租约的PDF或Word", "租约"),
    ] {
        let target = explicit_target(query).unwrap();
        assert_eq!(target.residual, subject);
        assert!(target.extensions.unwrap().contains(&"dotm".into()));
    }
}

#[test]
fn bounds_compose_and_map_back_to_source() {
    let query = "PDFs of \"budget   007\" under 2 MB in Downloads edited yesterday";
    let plan = interpret(query, &clock(), folders);
    assert!(plan.applies(false));
    assert_eq!(plan.residual, "\"budget   007\"");
    assert_eq!(plan.target.unwrap().extensions.unwrap(), ["pdf"]);
    assert_eq!(plan.filters.folders.unwrap(), ["/home/me/Downloads"]);
    assert_eq!(plan.filters.size.unwrap().max_bytes, Some(1_999_999));
    let date = plan.filters.modified.unwrap();
    assert_eq!(date.from.as_deref(), Some("2026-11-15T22:00:00Z"));
    assert_eq!(date.before.as_deref(), Some("2026-11-16T22:00:00Z"));
    let spans = plan
        .evidence
        .iter()
        .map(|e| (e.field, &query[e.span.start..e.span.end]))
        .collect::<Vec<_>>();
    assert!(spans.contains(&("folders", "in Downloads")));
    assert!(spans.contains(&("size", "under 2 MB")));
    assert!(spans.contains(&("modified", "edited yesterday")));
}

#[test]
fn localized_size_and_folder_metadata_browsing() {
    for (query, size) in [
        ("PDFs up to 2 MB in Downloads", 2_000_000),
        ("PDFs unter 2,5 MB in Downloads", 2_499_999),
        ("PDF au plus 2,5 Mo dans les Téléchargements", 2_500_000),
        ("هات الـPDF أقل من ٢٫٥ ميجابايت من التنزيلات", 2_499_999),
        ("在下載目錄裡找2MB以下的PDF", 2_000_000),
        ("下载文件夹里不到2MB的PDF", 1_999_999),
        ("هات الـPDF اللي أقل من ٢ ميجا في التنزيلات", 1_999_999),
    ] {
        let plan = interpret(query, &clock(), folders);
        assert!(plan.metadata_only, "{query}: {plan:#?}");
        assert_eq!(
            plan.filters.folders.unwrap(),
            ["/home/me/Downloads"],
            "{query}"
        );
        assert_eq!(plan.filters.size.unwrap().max_bytes, Some(size), "{query}");
    }
    let plan = interpret(
        "show files at least 1 MiB and under 2 MB",
        &clock(),
        folders,
    );
    assert!(plan.metadata_only, "{plan:#?}");
    let size = plan.filters.size.unwrap();
    assert_eq!(size.min_bytes, Some(1_048_576));
    assert_eq!(size.max_bytes, Some(1_999_999));
}

#[test]
fn ambiguity_and_unsupported_dates_stay_in_the_source() {
    let query = "PDF of orchid budget in Invoices";
    let plan = interpret(query, &clock(), folders);
    assert!(plan.filters.folders.is_none());
    assert_eq!(plan.residual, "orchid budget");
    let field = plan
        .unresolved
        .iter()
        .find(|e| e.field == "folders")
        .unwrap();
    assert!(field.requires_clarification);
    assert_eq!(&query[field.span.start..field.span.end], "in Invoices");
    let plan = interpret("PDFs in folder Unknown", &clock(), folders);
    assert!(plan.unresolved.iter().any(|e| e.field == "folders"));
    let plan = interpret("PDFs in folder \"Q3 Invoices\"", &clock(), folders);
    assert_eq!(plan.filters.folders.unwrap(), ["/home/me/Q3 Invoices"]);

    for query in [
        "invoice due last Friday",
        "le diaporama de la réunion d’hier",
        "photo taken yesterday",
        "the invoice \"edited last week\"",
        "PDF not edited yesterday",
        "latest invoice",
    ] {
        let plan = interpret(query, &clock(), folders);
        assert!(plan.filters.modified.is_none(), "{query}");
        assert!(
            plan.unresolved
                .iter()
                .all(|field| !field.requires_clarification),
            "{query}: {plan:?}"
        );
    }
    let incomplete = interpret("PDF of orchid budget edited yesterday", &json!({}), folders);
    assert_eq!(incomplete.residual, "orchid budget");
    assert!(incomplete
        .unresolved
        .iter()
        .any(|e| e.field == "modified" && e.requires_clarification));
    let plan = interpret("找一下上周改过的预算表", &clock(), folders);
    assert_eq!(plan.residual, "预算");
    assert_eq!(
        plan.filters.modified.unwrap().from.as_deref(),
        Some("2026-11-08T22:00:00Z")
    );
    assert!(plan
        .target
        .unwrap()
        .extensions
        .unwrap()
        .contains(&"ods".into()));
    let plan = interpret(
        "invoice whose modification date was last week",
        &clock(),
        folders,
    );
    assert_eq!(plan.residual, "invoice");
    assert!(plan.filters.modified.is_some());
    let plan = interpret("PDF about \"under 2 MB in Downloads\"", &clock(), folders);
    assert!(!plan.filters.has_constraints());
    assert_eq!(plan.residual, "\"under 2 MB in Downloads\"");
}
