//! Security regression tests for the production native EPUB archive layer.
#[path = "../src/epub_native_archive.rs"]
mod archive;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;

fn make(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[test]
fn bounded_reads_and_unsafe_names() {
    let data = make(&[("OPS/a.xhtml", b"hello")]);
    let mut a = archive::Archive::new(Cursor::new(data)).unwrap();
    assert!(a.contains("OPS/a.xhtml"));
    // ZIP member identity is case-sensitive and does not normalize traversal aliases.
    for absent in ["OPS/A.xhtml", "OPS/../a.xhtml", "missing"] {
        assert!(!a.contains(absent), "unexpected archive member {absent}");
    }
    assert_eq!(a.read("OPS/a.xhtml", true).unwrap(), b"hello");
    assert!(a.contains("OPS/a.xhtml"), "reading a member must not remove it");
    for name in ["", "../a", "OPS/../a", "/OPS/a", "OPS\\a", "missing"] {
        assert!(a.read(name, false).is_err(), "{name}");
    }
}

#[test]
fn rejects_oversize_and_limits_repeated_spine_reads() {
    let size = 16 * 1024 * 1024;
    let exact = vec![0; size];
    let oversized = vec![0; size + 1];
    let data = make(&[("exact", &exact), ("oversized", &oversized)]);
    let mut a = archive::Archive::new(Cursor::new(data)).unwrap();
    assert!(a.read("oversized", false).is_err());
    for _ in 0..4 { assert_eq!(a.read("exact", true).unwrap().len(), size); }
    assert!(a.read("exact", true).is_err());
}

#[test]
fn rejects_duplicates_and_bad_zip() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("x", SimpleFileOptions::default()).unwrap();
    // zip writer itself rejects duplicate names; construct a duplicate by patching two equal-length names.
    z.start_file("y", SimpleFileOptions::default()).unwrap();
    let mut bytes = z.finish().unwrap().into_inner();
    for marker in [b"PK\x03\x04".as_slice(), b"PK\x01\x02".as_slice()] {
        let pos = bytes.windows(4).rposition(|w| w == marker).unwrap();
        let name_offset = if marker[2] == 3 { 30 } else { 46 };
        bytes[pos + name_offset] = b'x';
    }
    assert!(archive::Archive::new(Cursor::new(bytes)).is_err());
    assert!(archive::Archive::new(Cursor::new(b"bad".to_vec())).is_err());
}

#[test]
fn archive_member_bytes_match_python_zipfile() {
    use std::process::Command;
    let chapter = "<html><body><h1>الفصل &amp; Title</h1><p>Text</p></body></html>".as_bytes();
    let bytes = make(&[("OPS/chapter.xhtml", chapter)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fixture.epub");
    std::fs::write(&file, &bytes).unwrap();
    let python = Command::new("python3").args(["-I", "-c", "import sys,zipfile; sys.stdout.buffer.write(zipfile.ZipFile(sys.argv[1]).read(sys.argv[2]))"])
        .arg(&file).arg("OPS/chapter.xhtml").output().unwrap();
    assert!(python.status.success());
    let mut native = archive::Archive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(native.read("OPS/chapter.xhtml", true).unwrap(), python.stdout);
}

#[test]
fn rejects_highly_compressed_oversize_member() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("bomb.xhtml", SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
    z.write_all(&vec![b'A'; 16 * 1024 * 1024 + 1]).unwrap();
    let bytes = z.finish().unwrap().into_inner();
    assert!(bytes.len() < 100_000);
    assert!(archive::Archive::new(Cursor::new(bytes)).unwrap().read("bomb.xhtml", true).is_err());
}
#[test]
fn rejects_too_many_entries() {
    let mut z=zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..10_001 { z.start_file(format!("{i}"),SimpleFileOptions::default()).unwrap(); }
    assert!(archive::Archive::new(Cursor::new(z.finish().unwrap().into_inner())).is_err());
}

#[test]
fn local_and_central_header_names_must_agree() {
    let mut bytes = make(&[("OPS/chapter.xhtml", b"<p>Body</p>")]);
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    bytes[30] = b'X';
    let mut archive = archive::Archive::new(Cursor::new(bytes)).unwrap();
    assert!(archive.read("OPS/chapter.xhtml", true).is_err());
}
