//! Production EPUB extraction must work without a Python executable or shell tools on PATH.
use std::{io::Write, process::Command};
use zip::write::SimpleFileOptions;

fn book(path: &std::path::Path) {
    let mut archive = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, text) in [
        ("META-INF/container.xml", r#"<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>"#),
        ("OPS/book.opf", r#"<package><metadata><title>Rust extraction</title></metadata><manifest><item id="one" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="one"/></spine></package>"#),
        ("OPS/chapter.xhtml", "<html><body><h1 id=\"start\">Chapter</h1><p>Native EPUB text — كتاب.</p></body></html>"),
    ] {
        archive.start_file(name, SimpleFileOptions::default()).unwrap();
        archive.write_all(text.as_bytes()).unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn epub_extraction_does_not_require_python_or_helper_programs() {
    const CHILD: &str = "SNAPX_EPUB_WITHOUT_HELPERS_TEST";
    if let Some(path) = std::env::var_os(CHILD) {
        let parsed = snapx::epub::read(std::path::Path::new(&path)).unwrap();
        assert_eq!(parsed.title, "Rust extraction");
        assert_eq!(parsed.parts.len(), 1);
        assert_eq!(parsed.parts[0].href, "OPS/chapter.xhtml#start");
        assert!(parsed.parts[0].text.contains("Native EPUB text — كتاب."));
        return;
    }
    let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("book.epub"); book(&path);
    let empty = dir.path().join("empty-path"); std::fs::create_dir(&empty).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "epub_extraction_does_not_require_python_or_helper_programs", "--nocapture"])
        .env(CHILD, path).env("PATH", empty).output().unwrap();
    assert!(result.status.success(), "isolated native EPUB check failed: {}", String::from_utf8_lossy(&result.stderr));
}
