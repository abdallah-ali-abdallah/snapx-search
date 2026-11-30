//! Useful display and opening guarantees retained from the retired desktop's tests.
use super::*;

fn hit(path: &str, segment: &str, location: f64) -> FileHit {
    FileHit { path: path.into(), kind: "pdf".into(), segment: segment.into(), segment_id: None,
        loc: Some(location), loc_end: None, excerpt: String::new(), phrase_match: None, info: Value::Null,
        modified: None, size: None, focus: None, cosine: None,
        index_state: None, index_detail: None, content_searchable: None }
}

#[test]
fn labels_name_actual_book_formats_and_keep_page_positions() {
    for (path, expected) in [("/books/book.cbz", "Comic (CBZ)"), ("/books/book.djvu", "DjVu"), ("/books/book.pdf", "PDF")] {
        assert_eq!(kind_title("pdf", path), expected);
        assert_eq!(place_badge(&hit(path, "page_image", 2.0)), "p. 2");
    }
}

#[test]
fn media_and_code_locations_remain_visible() {
    let mut row = hit("/recording.wav", "audio", 65.0); row.kind = "audio".into();
    assert_eq!(place_badge(&row), "1:05");
    row.segment = "lines".into(); row.loc = Some(12.0); row.loc_end = Some(40.0);
    assert_eq!(place_badge(&row), "L12–40");
    assert_eq!(clock(3661.0), "1:01:01");
}

#[test]
fn reveal_failure_falls_back_to_the_parent_directory() {
    let opened = RefCell::new(Vec::new());
    reveal_with("/documents/report.pdf", |_| false, |parent| opened.borrow_mut().push(parent.to_string()));
    assert_eq!(*opened.borrow(), ["/documents"]);
}
