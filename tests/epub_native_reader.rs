#[path = "../src/epub_native_archive.rs"] mod archive;
#[path = "../src/epub_native_markup.rs"] mod markup;
#[path = "../src/epub_native_reader.rs"] mod reader;
use std::io::{Cursor, Write};
use std::process::Command;
use zip::write::SimpleFileOptions;
fn book(href: &str, chapter: &[u8]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let container = r#"<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>"#;
    let opf = format!(r#"<package><metadata><title>Art &amp; Science</title></metadata><manifest><item id="a" href="{href}" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/><itemref idref="a" linear="no"/></spine></package>"#);
    for (name, data) in [("META-INF/container.xml",container.as_bytes()),("OPS/book.opf",opf.as_bytes()),("OPS/chapter.xhtml",chapter)] {
        z.start_file(name, SimpleFileOptions::default()).unwrap(); z.write_all(data).unwrap();
    }
    z.finish().unwrap().into_inner()
}
#[test]
fn complete_book_matches_python_reader() {
    let bytes = book("chapter.xhtml", "<html><body><h1 id='a b'>الفصل &amp; One</h1><p>Body text</p><img src='img/pic.png'/><h2>Next</h2><p>More</p></body></html>".as_bytes());
    let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("book.epub"); std::fs::write(&path,&bytes).unwrap();
    let out = Command::new("python3").arg("-I").arg("-c").arg(include_str!("reference/epub_reader.py")).arg(&path).output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    let expected: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(serde_json::to_value(reader::read(Cursor::new(bytes)).unwrap()).unwrap(),expected);
}
#[test]
fn traversal_and_external_manifest_are_rejected() {
    for href in ["../../secret", "%2e%2e/%2e%2e/secret", "https://example.org/x", "/absolute", "bad\\path"] {
        assert!(reader::read(Cursor::new(book(href,b"<p>text</p>"))).is_err(),"{href}");
    }
}
#[test]
fn utf16_chapter_is_decoded() {
    let mut bytes = vec![0xff,0xfe];
    for c in "<h1>فصل</h1><p>نص</p>".encode_utf16() { bytes.extend(c.to_le_bytes()); }
    let result = reader::read(Cursor::new(book("chapter.xhtml",&bytes))).unwrap();
    assert_eq!(result.parts[0].title,"فصل");
}
fn with_encryption(bytes: Vec<u8>, uri: &str) -> Vec<u8> {
    let mut z = zip::ZipWriter::new_append(Cursor::new(bytes)).unwrap();
    z.start_file("META-INF/encryption.xml", SimpleFileOptions::default()).unwrap();
    write!(z,"<encryption><EncryptedData><CipherReference URI=\"{uri}\"/></EncryptedData></encryption>").unwrap();
    z.finish().unwrap().into_inner()
}
#[test]
fn encrypted_font_is_allowed_but_encrypted_spine_rejected() {
    let fixture = book("chapter.xhtml",b"<h1>Title</h1><p>Text</p>");
    assert!(reader::read(Cursor::new(with_encryption(fixture.clone(),"OPS/font.otf"))).is_ok());
    assert!(reader::read(Cursor::new(with_encryption(fixture,"OPS/chapter.xhtml"))).is_err());
}
#[test]
fn dtd_in_package_is_rejected() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("META-INF/container.xml",SimpleFileOptions::default()).unwrap();
    z.write_all(b"<!DOCTYPE container [<!ENTITY x 'x'>]><container>&x;</container>").unwrap();
    assert!(reader::read(Cursor::new(z.finish().unwrap().into_inner())).is_err());
}
#[test]
fn malformed_html_and_entities_match_python() {
    for html in ["<h1>One &amp; Two</h1><p>Broken <b>bold<p>next", "<h1 id='x'>First</h1><p>A&nbsp;B</p><h2>Second</h2><div>End"] {
        let bytes=book("chapter.xhtml",html.as_bytes()); let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("test.epub"); std::fs::write(&path,&bytes).unwrap();
        let out=Command::new("python3").arg("-I").arg("-c").arg(include_str!("reference/epub_reader.py")).arg(path).output().unwrap();
        assert!(out.status.success());
        assert_eq!(serde_json::to_value(reader::read(Cursor::new(bytes)).unwrap()).unwrap(),serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap());
    }
}

fn python_book(bytes: &[u8]) -> Option<serde_json::Value> {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("test.epub"); std::fs::write(&path,bytes).unwrap();
    let out=Command::new("python3").arg("-I").arg("-c").arg(include_str!("reference/epub_reader.py")).arg(path).output().unwrap();
    if out.status.success() { serde_json::from_slice(&out.stdout).ok() } else { None }
}
#[test]
fn utf16_both_byte_orders_match_python() {
    for little in [true,false] {
        let mut chapter=if little { vec![0xff,0xfe] } else { vec![0xfe,0xff] };
        for c in "<h1 id='فصل'>فصل &amp; text</h1><p>نص</p>".encode_utf16() { chapter.extend(if little {c.to_le_bytes()} else {c.to_be_bytes()}); }
        let bytes=book("chapter.xhtml",&chapter);
        assert_eq!(Some(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap()),python_book(&bytes));
    }
}
#[test]
fn namespace_and_repeated_spine_match_python() {
    let mut z=zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name,data) in [
        ("META-INF/container.xml",r#"<c:container xmlns:c="urn:container"><c:rootfile full-path="OPS/book.opf"/></c:container>"#),
        ("OPS/book.opf",r#"<o:package xmlns:o="urn:opf" xmlns:dc="urn:dc"><dc:title>Book</dc:title><o:item id="c" href="chapter.xhtml" media-type="text/html"/><o:itemref idref="c"/><o:itemref idref="c"/></o:package>"#),
        ("OPS/chapter.xhtml","<h1>Chapter</h1><p>Body</p>") ] {
        z.start_file(name,SimpleFileOptions::default()).unwrap(); z.write_all(data.as_bytes()).unwrap();
    }
    let bytes=z.finish().unwrap().into_inner();
    assert_eq!(Some(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap()),python_book(&bytes));
}
#[test]
fn rejects_missing_manifest_and_encrypted_spine() {
    let mut z=zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name,data) in [("META-INF/container.xml", "<container><rootfile full-path='book.opf'/></container>"), ("book.opf", "<package><spine><itemref idref='missing'/></spine></package>")] {
        z.start_file(name,SimpleFileOptions::default()).unwrap(); z.write_all(data.as_bytes()).unwrap();
    }
    let bytes=z.finish().unwrap().into_inner();
    assert!(python_book(&bytes).is_none()); assert!(reader::read(Cursor::new(bytes)).is_err());
}

#[test]
fn legacy_html_markup_matches_python() {
    for html in [
        "<html><body>Intro<p>First &copy; 2024</p><h1 id='old'>Old &amp; New</h1><p>One<br/>Two</p></body></html>",
        "<html><body><nav>hidden <p>navigation</p></nav><h1>Title <em>with emphasis</em></h1><section><p>Text</p></section></body></html>",
        "<html><body><h1>A</h1><p>before</p><h2 id='b'>B</h2><ul><li>one</li><li>two</li></ul></body></html>",
    ] {
        let bytes=book("chapter.xhtml",html.as_bytes());
        assert_eq!(Some(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap()),python_book(&bytes));
    }
}
#[test]
fn malformed_package_and_missing_member_fail_closed() {
    for container in ["<container><rootfile full-path='book.opf'></container>", "<container><rootfile full-path='../book.opf'/></container>", "<container><rootfile full-path='missing.opf'/></container>"] {
        let mut z=zip::ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("META-INF/container.xml",SimpleFileOptions::default()).unwrap(); z.write_all(container.as_bytes()).unwrap();
        let bytes=z.finish().unwrap().into_inner();
        assert!(python_book(&bytes).is_none()); assert!(reader::read(Cursor::new(bytes)).is_err());
    }
}

fn package_book(container: &[u8], package: &[u8], chapter: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in [("META-INF/container.xml", container), ("OPS/book.opf", package), ("OPS/chapter.xhtml", chapter)] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap(); zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn package(metadata: &str) -> String {
    format!("<package><metadata>{metadata}</metadata><manifest><item id='a' href='chapter.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='a'/></spine></package>")
}

#[test]
fn package_titles_cdata_empty_titles_and_xml_line_endings_match_python() {
    for metadata in ["<title>Title <em>nested &amp; two</em> tail</title>",
        "<title><![CDATA[Art & <science>]]> after &amp; more</title>", "<title/><title>Ignored</title>",
        "<title></title><title>Ignored</title>", "<title>First</title><title>Second</title>",
        "<title>One\r\nTwo\rThree</title>", "<title>before<em/>after</title>"] {
        let bytes = package_book(b"<container><rootfile full-path='OPS/book.opf'/></container>", package(metadata).as_bytes(), b"<p>Body</p>");
        let expected = python_book(&bytes).expect("valid oracle fixture");
        assert_eq!(serde_json::to_value(reader::read(Cursor::new(bytes)).unwrap()).unwrap(), expected, "{metadata}");
    }
}

#[test]
fn package_encodings_match_the_previous_xml_reader() {
    let container = "<container><rootfile full-path='OPS/book.opf'/></container>";
    let contents = package("<title>Café &amp; Science</title>");
    for little in [true,false] {
        for bom in [true,false] {
            let encode = |text: &str| {
                let mut bytes = if bom { if little { vec![0xff,0xfe] } else { vec![0xfe,0xff] } } else { Vec::new() };
                for c in text.encode_utf16() { bytes.extend(if little { c.to_le_bytes() } else { c.to_be_bytes() }); }
                bytes
            };
            let bytes = package_book(&encode(container), &encode(&contents), b"<h1>Heading</h1><p>Body</p>");
            assert_eq!(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap(), python_book(&bytes).unwrap());
        }
    }
    for (label, byte) in [("iso-8859-1", 0xe9), ("windows-1252", 0xe9)] {
        let xml = format!("<?xml version='1.0' encoding='{label}'?>{}", package("<title>Caf~</title>"));
        let encoded: Vec<_> = xml.bytes().map(|c| if c == b'~' { byte } else { c }).collect();
        let bytes = package_book(container.as_bytes(), &encoded, b"<p>Body</p>");
        assert_eq!(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap(), python_book(&bytes).unwrap(), "{label}");
    }
}

#[test]
fn empty_package_attributes_and_non_linear_spine_entries_match_python() {
    let container = b"<container><rootfile full-path=''/><rootfile full-path='OPS/book.opf'/></container>";
    let opf = b"<package><title>Book</title><manifest><item id='' href='missing.xhtml'/><item id='ignored' href=''/><item id='a' href='chapter.xhtml' media-type='text/html'/></manifest><spine><itemref idref=''/><itemref idref='missing' linear='no'/><itemref idref='a'/><itemref idref='a'/></spine></package>";
    let bytes = package_book(container, opf, b"<h1>Chapter</h1><p>Body</p>");
    assert_eq!(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap(), python_book(&bytes).unwrap());
}

#[test]
fn local_uri_normalization_keeps_the_previous_archive_locations() {
    for (href, member) in [("1:chapter.xhtml", "OPS/1:chapter.xhtml"), ("%FF.xhtml", "OPS/�.xhtml"),
        (" chapter.xhtml", "OPS/chapter.xhtml"), ("./chapter.xhtml?ignored#anchor", "OPS/chapter.xhtml")] {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opf = format!("<package><item id='a' href='{href}' media-type='text/html'/><itemref idref='a'/></package>");
        for (name, content) in [("META-INF/container.xml", "<container><rootfile full-path='OPS/book.opf'/></container>"),
            ("OPS/book.opf", opf.as_str()), (member, "<h1 id='a/b'>Title</h1><p>Body</p><img src='#local'/>")] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap(); zip.write_all(content.as_bytes()).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        assert_eq!(serde_json::to_value(reader::read(Cursor::new(&bytes)).unwrap()).unwrap(), python_book(&bytes).unwrap(), "{href}");
    }
}
