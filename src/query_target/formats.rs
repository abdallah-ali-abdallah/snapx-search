use super::Group;
use crate::rules;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Exact(&'static str),
    Word,
    PowerPoint,
    Presentation,
    Excel,
    Spreadsheet,
}

impl Format {
    pub(super) fn extensions(self) -> impl Iterator<Item = &'static str> {
        let (main, other): (&[&str], &[&str]) = match self {
            Self::Exact(_) => (&[], &[]),
            Self::Word => (rules::WORD_EXTENSIONS, &[]),
            Self::PowerPoint => (rules::POWERPOINT_EXTENSIONS, &[]),
            Self::Presentation => (
                rules::POWERPOINT_EXTENSIONS,
                rules::OTHER_PRESENTATION_EXTENSIONS,
            ),
            Self::Excel => (rules::EXCEL_EXTENSIONS, &[]),
            Self::Spreadsheet => (rules::EXCEL_EXTENSIONS, rules::OTHER_SPREADSHEET_EXTENSIONS),
        };
        let exact = match self {
            Self::Exact(ext) => Some(ext),
            _ => None,
        };
        exact.into_iter().chain(main.iter().chain(other).copied())
    }
}

macro_rules! format {
    ($l:literal, $k:literal, $family:expr, $($word:literal),+ $(,)?) => {
        Group { language: $l, kind: $k, words: &[$($word),+], broad: false, strong: true, format: Some($family) }
    };
}

pub(super) static CATALOG: &[Group] = &[
    format!(
        "en",
        "pdf",
        Format::Exact("pdf"),
        "pdf",
        "pdfs",
        "pdf file",
        "pdf files",
        "pdf copy",
        "pdf document",
        "pdf documents"
    ),
    format!(
        "en",
        "doc",
        Format::Word,
        "word",
        "word file",
        "word files",
        "word copy",
        "word version",
        "word document",
        "word documents",
        "microsoft word"
    ),
    format!(
        "en",
        "doc",
        Format::PowerPoint,
        "powerpoint",
        "microsoft powerpoint",
        "powerpoint file",
        "powerpoint deck",
        "powerpoint presentation",
        "powerpoint slides"
    ),
    format!(
        "en",
        "doc",
        Format::Excel,
        "excel",
        "microsoft excel",
        "excel file",
        "excel spreadsheet",
        "excel workbook"
    ),
    format!(
        "en",
        "doc",
        Format::Presentation,
        "presentation",
        "presentations",
        "slides",
        "slide deck",
        "slide decks",
        "deck",
        "decks"
    ),
    format!(
        "en",
        "doc",
        Format::Spreadsheet,
        "spreadsheet",
        "spreadsheets",
        "spreadsheet file",
        "workbook",
        "workbooks"
    ),
    format!(
        "ar",
        "pdf",
        Format::Exact("pdf"),
        "بي دي اف",
        "بي دي إف",
        "ملف pdf",
        "ملفات pdf",
        "نسخة pdf"
    ),
    format!(
        "ar",
        "doc",
        Format::Word,
        "وورد",
        "ورد",
        "ملف وورد",
        "ملفات وورد",
        "مستند وورد",
        "نسخة وورد",
        "نسخة الوورد",
        "نسخة الورد"
    ),
    format!(
        "ar",
        "doc",
        Format::PowerPoint,
        "بوربوينت",
        "باوربوينت",
        "باور بوينت",
        "ملف باوربوينت"
    ),
    format!(
        "ar",
        "doc",
        Format::Excel,
        "اكسل",
        "إكسل",
        "ملف اكسل",
        "ملف إكسل"
    ),
    format!(
        "ar",
        "doc",
        Format::Presentation,
        "عرض تقديمي",
        "العرض التقديمي",
        "عروض تقديمية",
        "شرائح عرض",
        "شرائح",
        "سلايدز",
        "سلايدات"
    ),
    format!(
        "ar",
        "doc",
        Format::Spreadsheet,
        "جدول بيانات",
        "جداول بيانات",
        "جدول حسابي"
    ),
    format!(
        "zh",
        "pdf",
        Format::Exact("pdf"),
        "pdf文件",
        "pdf文档",
        "pdf文檔",
        "pdf檔",
        "pdf档",
        "pdf版",
        "pdf版本",
        "pdf格式"
    ),
    format!(
        "zh",
        "doc",
        Format::Word,
        "word文件",
        "word文档",
        "word文檔",
        "word檔",
        "word档",
        "word版",
        "word版本",
        "word格式"
    ),
    format!(
        "zh",
        "doc",
        Format::PowerPoint,
        "powerpoint文件",
        "powerpoint文档",
        "powerpoint檔",
        "powerpoint版"
    ),
    format!(
        "zh",
        "doc",
        Format::Excel,
        "excel文件",
        "excel文档",
        "excel文檔",
        "excel表格",
        "excel表",
        "excel檔",
        "excel版"
    ),
    format!(
        "zh",
        "doc",
        Format::Presentation,
        "演示文稿",
        "簡報",
        "简报",
        "幻灯片",
        "幻燈片",
        "投影片"
    ),
    format!(
        "zh",
        "doc",
        Format::Spreadsheet,
        "电子表格",
        "電子表格",
        "试算表",
        "試算表",
        "工作表",
        "表格"
    ),
    format!(
        "de",
        "pdf",
        Format::Exact("pdf"),
        "pdf-datei",
        "pdf-dateien",
        "pdf-version",
        "pdf-fassung",
        "pdf-dokument"
    ),
    format!(
        "de",
        "doc",
        Format::Word,
        "word-datei",
        "word-dateien",
        "word-version",
        "word-fassung",
        "word-dokument",
        "word-dokumente",
        "worddatei",
        "worddokument"
    ),
    format!(
        "de",
        "doc",
        Format::Exact("xlsx"),
        "xlsx-tabelle",
        "xlsx-datei",
        "xlsx-tabellen"
    ),
    format!(
        "de",
        "doc",
        Format::PowerPoint,
        "powerpoint-datei",
        "powerpoint-präsentation",
        "powerpoint-folien"
    ),
    format!(
        "de",
        "doc",
        Format::Excel,
        "excel-datei",
        "excel-tabelle",
        "excel-arbeitsmappe"
    ),
    format!(
        "de",
        "doc",
        Format::Presentation,
        "präsentation",
        "präsentationen",
        "folien",
        "foliensatz"
    ),
    format!(
        "de",
        "doc",
        Format::Spreadsheet,
        "tabellenkalkulation",
        "tabellenkalkulationen",
        "tabellendatei"
    ),
    format!(
        "fr",
        "pdf",
        Format::Exact("pdf"),
        "fichier pdf",
        "fichiers pdf",
        "version pdf",
        "document pdf"
    ),
    format!(
        "fr",
        "doc",
        Format::Word,
        "fichier word",
        "fichiers word",
        "version word",
        "copie word",
        "copie word modifiable",
        "document word",
        "documents word"
    ),
    format!(
        "fr",
        "doc",
        Format::PowerPoint,
        "présentation powerpoint",
        "fichier powerpoint",
        "diaporama powerpoint"
    ),
    format!(
        "fr",
        "doc",
        Format::Excel,
        "fichier excel",
        "classeur excel",
        "tableau excel"
    ),
    format!(
        "fr",
        "doc",
        Format::Presentation,
        "présentation",
        "présentations",
        "diaporama",
        "diaporamas",
        "diapos",
        "diapo",
        "diapositives"
    ),
    format!(
        "fr",
        "doc",
        Format::Spreadsheet,
        "feuille de calcul",
        "feuilles de calcul",
        "tableur",
        "tableurs"
    ),
    format!("hi", "pdf", Format::Exact("pdf"), "पीडीएफ"),
    format!("bn", "pdf", Format::Exact("pdf"), "পিডিএফ"),
    format!("ur", "pdf", Format::Exact("pdf"), "پی ڈی ایف"),
];

pub(super) static CHINESE_TABLE: Group = format!("zh", "doc", Format::Spreadsheet, "表");

/// Short suffixes with a reasonably clear format reading on their own. All
/// other indexed suffixes still match in dot form (`.doc`, `.dot`, `.pot`).
pub(super) const BARE_SUFFIXES: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "odt", "ott", "ppt", "pptx", "pptm", "ppsx", "ppsm", "potx",
    "potm", "odp", "otp", "xls", "xlsx", "xlsm", "xlsb", "xltx", "xltm", "ods", "ots", "csv",
    "tsv", "txt", "rtf", "epub", "djvu", "cbz", "cbr", "png", "jpeg", "jpg", "gif", "bmp", "webp",
    "heic", "heif", "tiff", "avif", "mp4", "mkv", "webm", "avi", "mp3", "wav", "flac", "m4a",
    "aac", "opus",
];
