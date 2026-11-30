use super::*;

#[test]
fn local_image_lookup_decodes_unicode_and_deduplicates_markdown_wiki_and_html() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("مرحبا image.PNG"), b"image").unwrap();
    let body =
        "![x](<مرحبا%20image.PNG>) ![[مرحبا image.PNG|100]] <IMG src='مرحبا%20image.PNG#page'>";
    assert_eq!(
        local_images(body, &root.join("note.md"), root),
        [root.join("مرحبا image.PNG").canonicalize().unwrap()]
    );
}

#[test]
fn invalid_percent_encoding_and_nonlocal_references_are_ignored() {
    let directory = tempfile::tempdir().unwrap();
    let body = "![a](bad%2.png) ![b](bad%GG.png) ![c](bad%FF.png) ![d](data:image/png;base64,aA==) ![e](/absolute.png) ![f](https://example.com/a.png) ![g](folder\\a.png) ![h](document.pdf)";
    assert!(local_images(body, &directory.path().join("note.md"), directory.path()).is_empty());
    assert!(local_images(
        "![[a.png]]",
        Path::new("missing/note.md"),
        &directory.path().join("missing")
    )
    .is_empty());
}

#[test]
fn bare_wiki_names_require_a_unique_visible_regular_file() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for child in ["a", "b", ".hidden"] {
        std::fs::create_dir(root.join(child)).unwrap();
    }
    std::fs::write(root.join("a/photo.png"), b"one").unwrap();
    std::fs::write(root.join(".hidden/photo.png"), b"hidden").unwrap();
    assert_eq!(
        local_images("![[photo.png]]", &root.join("note.md"), root),
        [root.join("a/photo.png").canonicalize().unwrap()]
    );
    std::fs::write(root.join("b/photo.png"), b"two").unwrap();
    assert!(local_images("![[photo.png]]", &root.join("note.md"), root).is_empty());
}

#[test]
fn attachment_policy_rejects_hidden_developer_and_outside_paths() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("vault");
    for path in [
        "photo.png",
        ".hidden/photo.png",
        "node_modules/photo.png",
        "sub/photo.png",
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    let options = crate::model::IndexOptions::default();
    assert!(allowed_local(&root.join("photo.png"), &root, &options));
    for path in [
        root.join(".hidden/photo.png"),
        root.join("node_modules/photo.png"),
        directory.path().join("outside.png"),
        root.join("missing.png"),
    ] {
        assert!(!allowed_local(&path, &root, &options), "{}", path.display());
    }
    let options = crate::model::IndexOptions {
        excluded_folders: vec![root.to_str().unwrap().into()],
        ..Default::default()
    };
    assert!(
        allowed_local(&root.join("sub/photo.png"), &root, &options),
        "a chosen root is allowed inside its excluded ancestor"
    );
}

#[test]
fn attachment_fingerprint_changes_for_content_metadata_and_missing_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("image.png");
    let missing = fingerprint(std::slice::from_ref(&path));
    std::fs::write(&path, b"one").unwrap();
    let first = fingerprint(std::slice::from_ref(&path));
    assert_ne!(first, missing);
    assert_eq!(first, fingerprint(std::slice::from_ref(&path)));
    std::fs::write(&path, b"different size").unwrap();
    assert_ne!(first, fingerprint(&[path]));
}

#[test]
fn legacy_notebook_outputs_decode_arrays_and_ignore_nonimage_or_invalid_bundles() {
    let notebook = serde_json::json!({"worksheets": [{"cells": [{"outputs": [
        {"png": ["aG", "VsbG8=\n"]}, {"data": {"image/jpeg": "d29ybGQ="}},
        {"data": {"text/plain": "skip"}}, {"data": {"image/png": "%%%"}},
        {"data": {"image/png": 42}}, {"data": null}
    ]}]}]});
    assert_eq!(
        notebook_images(&serde_json::to_vec(&notebook).unwrap()),
        [
            (1, b"hello".to_vec(), "png".into()),
            (1, b"world".to_vec(), "jpg".into())
        ]
    );
    assert!(notebook_images(b"invalid").is_empty());
    assert!(notebook_images(b"{}").is_empty());
}

#[test]
fn notebook_output_count_is_bounded_even_for_valid_small_images() {
    let notebook = serde_json::json!({"cells": [{"outputs": vec![serde_json::json!({"data": {"image/png": "aA=="}}); 260]}]});
    assert_eq!(
        notebook_images(&serde_json::to_vec(&notebook).unwrap()).len(),
        256
    );
}

#[test]
fn data_urls_accept_wrapped_base64_and_case_insensitive_mime_types() {
    assert_eq!(
        inline_images("data:image/JPEG;base64,aGVs\nbG8=\n\" data:image/svg+xml;base64,aA=="),
        [(b"hello".to_vec(), "jpeg".into())]
    );
    assert!(inline_images("data:image/png;base64,===").is_empty());
}

#[test]
fn office_archives_return_only_sorted_media_names() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("book.docx");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for name in [
        "word/media/z.PNG",
        "word/media/a.jpg",
        "Pictures/one.webp",
        "word/document.xml",
        "elsewhere/image.png",
        "word/media/movie.mp4",
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"fixture").unwrap();
    }
    zip.finish().unwrap();
    assert_eq!(
        office_images(&path).unwrap(),
        ["Pictures/one.webp", "word/media/a.jpg", "word/media/z.PNG"]
    );
    assert!(office_images(&directory.path().join("missing")).is_err());
    std::fs::write(&path, "not a zip").unwrap();
    assert!(office_images(&path).is_err());
}
