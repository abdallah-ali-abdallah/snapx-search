use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use snapx::file_metadata;
use zip::write::SimpleFileOptions;

fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/image-exif-gps.jpg")
}

fn tiff() -> Vec<u8> {
    let jpeg = std::fs::read(fixture()).unwrap();
    let offset = jpeg.windows(6).position(|w| w == b"Exif\0\0").unwrap();
    let len = u16::from_be_bytes([jpeg[offset - 2], jpeg[offset - 1]]) as usize;
    jpeg[offset + 6..offset + len - 2].to_vec()
}

fn check_cairo(metadata: &file_metadata::FileMetadata) {
    assert!((metadata.latitude.unwrap() - 30.0866667).abs() < 0.00001);
    assert!((metadata.longitude.unwrap() - 31.25).abs() < 0.00001);
    assert_eq!(metadata.values.get("captured").unwrap(), "2020:01:02 03:04:05");
    assert!(!metadata.values.contains_key("capture_offset"));
}

fn check_location(path: &Path) {
    let (latitude, longitude) = file_metadata::read_location(path, "image").unwrap();
    assert!((latitude.unwrap() - 30.0866667).abs() < 0.00001);
    assert!((longitude.unwrap() - 31.25).abs() < 0.00001);
}

fn png_chunk(tag: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    chunk.extend_from_slice(tag);
    chunk.extend_from_slice(bytes);
    let mut crc = 0xffff_ffffu32;
    for byte in tag.iter().chain(bytes) {
        crc ^= u32::from(*byte);
        for _ in 0..8 { crc = if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 }; }
    }
    chunk.extend_from_slice(&(!crc).to_be_bytes());
    chunk
}

#[test]
fn jpeg_tiff_png_webp_preserve_real_exif_and_originals() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = std::fs::read(fixture()).unwrap();
    let path = dir.path().join("photo.jpg");
    std::fs::write(&path, &jpeg).unwrap();
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);
    assert_eq!(std::fs::read(&path).unwrap(), jpeg);

    let tiff = tiff();
    let path = dir.path().join("photo.tiff");
    std::fs::write(&path, &tiff).unwrap();
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);

    let path = dir.path().join("photo.png");
    image::RgbImage::new(2, 3).save(&path).unwrap();
    let mut png = std::fs::read(&path).unwrap();
    png.splice(33..33, png_chunk(b"eXIf", &tiff));
    std::fs::write(&path, &png).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    check_cairo(&metadata);
    check_location(&path);
    assert_eq!(metadata.values.get("dimensions").unwrap(), "2 × 3");
    assert_eq!(std::fs::read(&path).unwrap(), png);

    let path = dir.path().join("photo.webp");
    image::RgbImage::new(2, 3).save(&path).unwrap();
    let mut webp = std::fs::read(&path).unwrap();
    webp.extend_from_slice(b"EXIF");
    webp.extend_from_slice(&(tiff.len() as u32).to_le_bytes());
    webp.extend_from_slice(&tiff);
    if tiff.len() % 2 != 0 { webp.push(0); }
    let length = (webp.len() - 8) as u32;
    webp[4..8].copy_from_slice(&length.to_le_bytes());
    std::fs::write(&path, &webp).unwrap();
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);
    assert_eq!(std::fs::read(&path).unwrap(), webp);
}

#[test]
fn jpeg_recovers_valid_gps_with_an_unexpected_next_ifd() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("partial-exif.jpg");
    let mut jpeg = std::fs::read(fixture()).unwrap();
    let start = jpeg.windows(6).position(|bytes| bytes == b"Exif\0\0").unwrap() + 6;
    let gps_tag = jpeg[start..].windows(8).position(|bytes| bytes == b"\x88\x25\0\x04\0\0\0\x01").unwrap() + start;
    let gps = start + u32::from_be_bytes(jpeg[gps_tag + 8..gps_tag + 12].try_into().unwrap()) as usize;
    let count = u16::from_be_bytes(jpeg[gps..gps + 2].try_into().unwrap()) as usize;
    let next_ifd = gps + 2 + count * 12;
    jpeg[next_ifd..next_ifd + 4].copy_from_slice(&1u32.to_be_bytes());
    std::fs::write(&path, &jpeg).unwrap();
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);

    let east = jpeg[start..].windows(8).position(|bytes| bytes == b"\0\x03\0\x02\0\0\0\x02").unwrap() + start + 8;
    jpeg[east] = b'X';
    std::fs::write(&path, &jpeg).unwrap();
    assert_eq!(file_metadata::read_location(&path, "image").unwrap(), (None, None));
}

#[test]
fn large_files_and_late_png_metadata_do_not_require_loading_image_data() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = dir.path().join("large.jpg");
    std::fs::write(&jpeg, std::fs::read(fixture()).unwrap()).unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&jpeg).unwrap();
    file.set_len(300 * 1024 * 1024).unwrap();
    check_cairo(&file_metadata::read(&jpeg, "image").unwrap());

    let path = dir.path().join("late.png");
    image::RgbImage::new(2, 3).save(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&original[..33]).unwrap(); // signature and IHDR
    let image_chunk_size = 300 * 1024 * 1024u32;
    file.write_all(&image_chunk_size.to_be_bytes()).unwrap();
    file.write_all(b"IDAT").unwrap();
    file.seek(SeekFrom::Current(i64::from(image_chunk_size) + 4)).unwrap();
    file.write_all(&png_chunk(b"eXIf", &tiff())).unwrap();
    file.write_all(&png_chunk(b"IEND", b"")).unwrap();
    drop(file);
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);
}

#[test]
fn tiff_indexing_seeks_to_gps_ifd_beyond_the_metadata_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.tiff");
    let mut bytes = tiff();
    let gps = bytes.windows(8).position(|w| w == b"\x88\x25\0\x04\0\0\0\x01").unwrap();
    let original = u32::from_be_bytes(bytes[gps + 8..gps + 12].try_into().unwrap()) as usize;
    let directory = bytes[original..original + 2 + 4 * 12 + 4].to_vec();
    let offset = 20 * 1024 * 1024u32;
    bytes[gps + 8..gps + 12].copy_from_slice(&offset.to_be_bytes());
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&bytes).unwrap();
    file.seek(SeekFrom::Start(u64::from(offset))).unwrap();
    file.write_all(&directory).unwrap();
    file.set_len(300 * 1024 * 1024).unwrap();
    drop(file);
    check_location(&path);
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert!((metadata.latitude.unwrap() - 30.0866667).abs() < 0.00001);
    assert!((metadata.longitude.unwrap() - 31.25).abs() < 0.00001);
}

#[test]
fn little_endian_tiff_gps_is_read_by_indexer_and_preview() {
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0x8825u16.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&26u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    for (tag, ty, count, value) in [
        (1u16, 2u16, 2u32, u32::from_le_bytes([b'N', 0, 0, 0])),
        (2, 5, 3, 80),
        (3, 2, 2, u32::from_le_bytes([b'E', 0, 0, 0])),
        (4, 5, 3, 104),
    ] {
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&ty.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    for n in [30u32, 5, 12, 31, 15, 0] {
        bytes.extend_from_slice(&n.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("little.tiff");
    std::fs::write(&path, bytes).unwrap();
    check_location(&path);
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert!((metadata.latitude.unwrap() - 30.0866667).abs() < 0.00001);
    assert!((metadata.longitude.unwrap() - 31.25).abs() < 0.00001);
}

#[test]
fn signed_gps_and_corrupt_references_are_handled_without_guessing() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = tiff();
    let north = data.windows(8).position(|w| w == b"\0\x01\0\x02\0\0\0\x02").unwrap() + 8;
    let east = data.windows(8).position(|w| w == b"\0\x03\0\x02\0\0\0\x02").unwrap() + 8;
    data[north] = b'S'; data[east] = b'W';
    let path = dir.path().join("south-west.tiff");
    std::fs::write(&path, &data).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert!((metadata.latitude.unwrap() + 30.0866667).abs() < 0.00001);
    assert!((metadata.longitude.unwrap() + 31.25).abs() < 0.00001);
    let (lat, lon) = file_metadata::read_location(&path, "image").unwrap();
    assert!((lat.unwrap() + 30.0866667).abs() < 0.00001);
    assert!((lon.unwrap() + 31.25).abs() < 0.00001);
    data[east] = b'X';

    std::fs::write(&path, &data).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!((metadata.latitude, metadata.longitude), (None, None));
    assert_eq!(file_metadata::read_location(&path, "image").unwrap(), (None, None));

    let mut data = tiff();
    let latitude = data.windows(8).position(|w| w == b"\0\x02\0\x05\0\0\0\x03").unwrap();
    let offset = u32::from_be_bytes(data[latitude + 8..latitude + 12].try_into().unwrap()) as usize;
    data[offset..offset + 4].copy_from_slice(&91u32.to_be_bytes());
    std::fs::write(&path, &data).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!((metadata.latitude, metadata.longitude), (None, None));
    data[offset..offset + 4].copy_from_slice(&30u32.to_be_bytes());
    data[offset + 4..offset + 8].copy_from_slice(&0u32.to_be_bytes());
    std::fs::write(&path, data).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!((metadata.latitude, metadata.longitude), (None, None));
}
#[test]
fn camera_details_and_capture_offset_are_extracted_from_tiff() {
    // TIFF IFD0 points to an EXIF IFD with a timestamp, offset and camera settings.
    let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
    tiff.extend_from_slice(&3u16.to_be_bytes());
    for (tag, text) in [(0x010fu16, b"ABC\0"), (0x0110u16, b"XYZ\0")] {
        tiff.extend_from_slice(&tag.to_be_bytes());
        tiff.extend_from_slice(&2u16.to_be_bytes());
        tiff.extend_from_slice(&4u32.to_be_bytes());
        tiff.extend_from_slice(text);
    }
    tiff.extend_from_slice(&0x8769u16.to_be_bytes());
    tiff.extend_from_slice(&4u16.to_be_bytes());
    tiff.extend_from_slice(&1u32.to_be_bytes());
    tiff.extend_from_slice(&50u32.to_be_bytes());
    tiff.extend_from_slice(&0u32.to_be_bytes());
    let entries: [(u16, u16, u32, &[u8]); 7] = [
        (0x829a, 5, 1, &[0, 0, 0, 1, 0, 0, 0, 125]),
        (0x829d, 5, 1, &[0, 0, 0, 28, 0, 0, 0, 10]),
        (0x8827, 3, 1, &[0, 200]),
        (0x9003, 2, 20, b"2023:04:05 06:07:08\0"),
        (0x9011, 2, 7, b"+02:00\0"),
        (0x920a, 5, 1, &[0, 0, 0, 50, 0, 0, 0, 1]),
        (0xa434, 2, 11, b"Test Lens!\0"),
    ];
    tiff.extend_from_slice(&(entries.len() as u16).to_be_bytes());
    let mut data_offset = 50 + 2 + 12 * entries.len() + 4;
    let mut extra = Vec::new();
    for (tag, ty, count, value) in entries {
        tiff.extend_from_slice(&tag.to_be_bytes());
        tiff.extend_from_slice(&ty.to_be_bytes());
        tiff.extend_from_slice(&count.to_be_bytes());
        if value.len() <= 4 {
            tiff.extend_from_slice(value);
            tiff.resize(tiff.len() + (4 - value.len()), 0);
        } else {
            tiff.extend_from_slice(&(data_offset as u32).to_be_bytes());
            extra.extend_from_slice(value);
            data_offset += value.len();
        }
    }
    tiff.extend_from_slice(&0u32.to_be_bytes());
    tiff.extend_from_slice(&extra);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("camera.tiff");
    std::fs::write(&path, tiff).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!(metadata.values.get("captured").unwrap(), "2023:04:05 06:07:08");
    assert_eq!(metadata.values.get("capture_offset").unwrap(), "+02:00");
    assert_eq!(metadata.values.get("camera_make").unwrap(), "ABC");
    assert_eq!(metadata.values.get("camera_model").unwrap(), "XYZ");
    assert_eq!(metadata.values.get("lens").unwrap(), "Test Lens!");
    for key in ["exposure", "aperture", "iso", "focal_length"] {
        assert!(metadata.values.contains_key(key), "missing {key}");
    }
}

#[test]
fn heif_original_is_read_without_mutation() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rotated.heic");
    let before = std::fs::read(&path).unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!(metadata.values.get("size").unwrap(), &before.len().to_string());
    assert_eq!(std::fs::read(path).unwrap(), before);
}

fn bmff_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut result = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    result.extend_from_slice(kind);
    result.extend_from_slice(body);
    result
}

#[test]
fn heif_exif_after_large_media_box_is_read_by_seeking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.heic");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&bmff_box(b"ftyp", b"mif1\0\0\0\0mif1")).unwrap();
    let media_size = 300 * 1024 * 1024u32;
    file.write_all(&media_size.to_be_bytes()).unwrap();
    file.write_all(b"mdat").unwrap();
    file.seek(SeekFrom::Current(i64::from(media_size) - 8)).unwrap();
    let raw_tiff = tiff();
    let mut exif = vec![0, 0, 0, 0];
    exif.extend_from_slice(&raw_tiff);
    let infe = bmff_box(b"infe", b"\x02\0\0\0\0\x01\0\0Exif\0");
    let mut iinf = vec![0, 0, 0, 0, 0, 1];
    iinf.extend_from_slice(&infe);
    // iloc v1: 4-byte offset and length, item 1 constructed from idat.
    let mut iloc = vec![1, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1];
    iloc.extend_from_slice(&0u32.to_be_bytes());
    iloc.extend_from_slice(&(exif.len() as u32).to_be_bytes());
    let mut meta = vec![0, 0, 0, 0];
    meta.extend_from_slice(&bmff_box(b"iinf", &iinf));
    meta.extend_from_slice(&bmff_box(b"iloc", &iloc));
    meta.extend_from_slice(&bmff_box(b"idat", &exif));
    file.write_all(&bmff_box(b"meta", &meta)).unwrap();
    drop(file);
    check_cairo(&file_metadata::read(&path, "image").unwrap());
    check_location(&path);
}

fn archive(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, content) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn office_and_epub_metadata_uses_only_explicit_fields() {
    let dir = tempfile::tempdir().unwrap();
    let docx = dir.path().join("document.docx");
    archive(&docx, &[("docProps/core.xml", "<cp:coreProperties xmlns:cp='urn:cp' xmlns:dc='urn:dc'><dc:title>Research &amp; notes</dc:title><dc:creator>Ada</dc:creator></cp:coreProperties>"), ("docProps/app.xml", "<Properties><Pages>3</Pages></Properties>")]);
    let metadata = file_metadata::read(&docx, "doc").unwrap();
    assert_eq!(metadata.values.get("title").unwrap(), "Research & notes");
    assert_eq!(metadata.values.get("author").unwrap(), "Ada");
    assert_eq!(metadata.values.get("pages").unwrap(), "3");
    assert!(!metadata.values.contains_key("captured"));
    let odt = dir.path().join("document.odt");
    archive(&odt, &[("meta.xml", "<office:document-meta xmlns:office='urn:office' xmlns:meta='urn:meta' xmlns:dc='urn:dc'><office:meta><dc:creator>Editor</dc:creator><meta:initial-creator>Writer</meta:initial-creator><meta:document-statistic meta:page-count='12'/></office:meta></office:document-meta>")]);
    let metadata = file_metadata::read(&odt, "doc").unwrap();
    assert_eq!(metadata.values.get("author").unwrap(), "Writer");
    assert_eq!(metadata.values.get("last_editor").unwrap(), "Editor");
    assert_eq!(metadata.values.get("pages").unwrap(), "12");
    let epub = dir.path().join("book.epub");
    archive(&epub, &[("META-INF/container.xml", "<container><rootfiles><rootfile full-path='OPS/book.opf'/></rootfiles></container>"), ("OPS/book.opf", "<package xmlns:dc='urn:dc'><metadata><dc:title>A Book</dc:title><dc:creator>An Author</dc:creator><dc:date>2020</dc:date></metadata></package>")]);
    let metadata = file_metadata::read(&epub, "doc").unwrap();
    assert_eq!(metadata.values.get("title").unwrap(), "A Book");
    assert_eq!(metadata.values.get("author").unwrap(), "An Author");
    assert_eq!(metadata.values.get("date").unwrap(), "2020");
    assert!(!metadata.values.contains_key("document_modified"));
    assert!(!metadata.values.contains_key("pages"));
}

fn xmp_description(contents: &str) -> String {
    let closing = if contents.trim_end().ends_with("/>") { "" } else { "</rdf:Description>" };
    format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:geo="http://ns.adobe.com/exif/1.0/"><rdf:Description rdf:about="" {contents}{closing}</rdf:RDF></x:xmpmeta>"#)
}

fn check_document_location(path: &Path, kind: &str, expected: (Option<f64>, Option<f64>)) {
    let metadata = file_metadata::read(path, kind).unwrap();
    assert_eq!((metadata.latitude, metadata.longitude), expected, "{}", path.display());
}

#[test]
fn office_document_xmp_coordinates_are_read_from_metadata_not_content() {
    let dir = tempfile::tempdir().unwrap();
    let attrs = xmp_description(r#"geo:GPSLatitude="30,30N" geo:GPSLongitude="31,15E"/>"#);
    let elements = xmp_description(r#"><geo:GPSLatitude>-33.5</geo:GPSLatitude><geo:GPSLongitude>151,15,0E</geo:GPSLongitude>"#);
    let southwest = xmp_description(r#"geo:GPSLatitude="33,30S" geo:GPSLongitude="151,15W"/>"#);
    for (extension, part, xml, expected) in [
        ("docx", "docProps/core.xml", &attrs, (Some(30.5), Some(31.25))),
        ("xlsx", "docProps/app.xml", &elements, (Some(-33.5), Some(151.25))),
        ("pptx", "docProps/core.xml", &attrs, (Some(30.5), Some(31.25))),
        ("odt", "meta.xml", &elements, (Some(-33.5), Some(151.25))),
        ("ods", "meta.xml", &southwest, (Some(-33.5), Some(-151.25))),
    ] {
        let path = dir.path().join(format!("test.{extension}"));
        let xml = match part {
            "meta.xml" => format!(r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:meta>{xml}</office:meta></office:document-meta>"#),
            "docProps/core.xml" => format!(r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties">{xml}</cp:coreProperties>"#),
            _ => format!(r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">{xml}</Properties>"#),
        };
        archive(&path, &[(part, &xml)]);
        check_document_location(&path, "doc", expected);
    }
    let path = dir.path().join("no-document-gps.docx");
    archive(&path, &[("docProps/core.xml", "<core><title>Report</title></core>"), ("word/document.xml", &attrs)]);
    check_document_location(&path, "doc", (None, None));
}

#[test]
fn office_document_xmp_requires_valid_complete_document_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let invalid = [
        r#"geo:GPSLatitude="91N" geo:GPSLongitude="31E"/>"#,
        r#"geo:GPSLatitude="30,60N" geo:GPSLongitude="31E"/>"#,
        r#"geo:GPSLatitude="30N" geo:GPSLongitude="181E"/>"#,
        r#"geo:GPSLatitude="-30N" geo:GPSLongitude="31E"/>"#,
        r#"geo:GPSLatitude="30N"/>"#,
        r#"geo:GPSLatitude="30N" geo:GPSLongitude="31Q"/>"#,
        r#"geo:GPSLatitude="30N" geo:GPSLongitude="NaN"/>"#,
    ];
    for (index, attrs) in invalid.into_iter().enumerate() {
        let path = dir.path().join(format!("invalid-{index}.docx"));
        archive(&path, &[("docProps/core.xml", &xmp_description(attrs))]);
        check_document_location(&path, "doc", (None, None));
    }
    let path = dir.path().join("wrong-namespace.docx");
    let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:geo="urn:not-exif"><rdf:Description geo:GPSLatitude="30N" geo:GPSLongitude="31E"/></rdf:RDF>"#;
    archive(&path, &[("docProps/core.xml", xml)]);
    check_document_location(&path, "doc", (None, None));
    let path = dir.path().join("other-subject.docx");
    let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:geo="http://ns.adobe.com/exif/1.0/"><rdf:Description rdf:about="embedded-photo" geo:GPSLatitude="30N" geo:GPSLongitude="31E"/></rdf:RDF>"#;
    archive(&path, &[("docProps/core.xml", xml)]);
    check_document_location(&path, "doc", (None, None));
    let path = dir.path().join("truncated.docx");
    archive(&path, &[("docProps/core.xml", &xmp_description(r#"geo:GPSLatitude="30N" geo:GPSLongitude="31E"/>"#)[..100])]);
    check_document_location(&path, "doc", (None, None));
    let path = dir.path().join("oversized.docx");
    let xml = format!("{}{}", xmp_description(r#"geo:GPSLatitude="30N" geo:GPSLongitude="31E"/>"#), " ".repeat(1024 * 1024));
    archive(&path, &[("docProps/core.xml", &xml)]);
    check_document_location(&path, "doc", (None, None));
}

fn pdf_with_xmp(path: &Path, metadata: Option<&str>, content: &str) {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    let catalog = if metadata.is_some() { "<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R >>" } else { "<< /Type /Catalog /Pages 2 0 R >>" };
    let objects = [
        catalog.to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 5 0 R >>".to_owned(),
        format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{}\nendstream", metadata.unwrap_or("").len(), metadata.unwrap_or("")),
        format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
    ];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        write!(pdf, "{} 0 obj\n{}\nendobj\n", index + 1, object).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 {}\n0000000000 65535 f \n", offsets.len()).unwrap();
    for offset in offsets.iter().skip(1) { write!(pdf, "{offset:010} 00000 n \n").unwrap(); }
    write!(pdf, "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len()).unwrap();
    std::fs::write(path, pdf).unwrap();
}

#[test]
fn pdf_document_xmp_coordinates_are_distinct_from_page_content() {
    if snapx::tools::path("pdfinfo").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    let valid = xmp_description(r#"geo:GPSLatitude="33,30S" geo:GPSLongitude="151,15E"/>"#);
    let path = dir.path().join("with-xmp.pdf");
    pdf_with_xmp(&path, Some(&valid), "");
    check_document_location(&path, "pdf", (Some(-33.5), Some(151.25)));
    let path = dir.path().join("page-only.pdf");
    pdf_with_xmp(&path, None, &valid);
    check_document_location(&path, "pdf", (None, None));
    let path = dir.path().join("invalid-xmp.pdf");
    pdf_with_xmp(&path, Some(&xmp_description(r#"geo:GPSLatitude="90,1N" geo:GPSLongitude="31E"/>"#)), "");
    check_document_location(&path, "pdf", (None, None));
}

#[test]
fn absent_malformed_and_missing_metadata_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.docx");
    archive(&path, &[("docProps/core.xml", "<root><title>incomplete")]);
    let metadata = file_metadata::read(&path, "doc").unwrap();
    assert!(metadata.values.contains_key("size"));
    assert!(!metadata.values.contains_key("title"));
    assert!(!metadata.values.contains_key("author"));
    assert!(!metadata.values.contains_key("pages"));
    assert!(file_metadata::read(&dir.path().join("missing"), "image").is_err());
    let path = dir.path().join("bad.jpg");
    std::fs::write(&path, b"not an image").unwrap();
    let metadata = file_metadata::read(&path, "image").unwrap();
    assert_eq!((metadata.latitude, metadata.longitude), (None, None));
    assert!(!metadata.values.contains_key("captured"));
}

#[test]
fn pdf_real_page_count_when_pdfinfo_is_available() {
    if snapx::tools::path("pdfinfo").is_none() { return; }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/office/mixed-page.pdf");
    let metadata = file_metadata::read(&path, "pdf").unwrap();
    assert!(metadata.values.get("pages").and_then(|s| s.parse::<u32>().ok()).is_some_and(|n| n > 0));
}

#[test]
fn real_video_container_metadata_when_ffmpeg_is_available() {
    if snapx::tools::path("ffmpeg").is_none() || snapx::tools::path("ffprobe").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.mp4");
    let status = std::process::Command::new(snapx::tools::path("ffmpeg").unwrap()).args([
        "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=32x24:r=5", "-f", "lavfi", "-i", "anullsrc=r=8000:cl=mono", "-t", "1", "-c:v", "mpeg4", "-c:a", "aac", "-metadata", "location=+30.0867+031.2500/", "-metadata", "creation_time=2020-01-02T03:04:05Z", "-movflags", "use_metadata_tags", "-y",
    ]).arg(&path).status().unwrap();
    assert!(status.success());
    let metadata = file_metadata::read(&path, "video").unwrap();
    assert_eq!(metadata.values.get("dimensions").unwrap(), "32 × 24");
    assert_eq!(metadata.values.get("video_codec").unwrap(), "mpeg4");
    assert_eq!(metadata.values.get("audio_codec").unwrap(), "aac");
    assert!(metadata.values.contains_key("duration"));
    assert!(metadata.values.contains_key("frame_rate"));
    assert!(metadata.values.contains_key("captured"));
    assert!((metadata.latitude.unwrap() - 30.0867).abs() < 0.00001);
    assert!((metadata.longitude.unwrap() - 31.25).abs() < 0.00001);
}
