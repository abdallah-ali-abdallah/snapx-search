use super::*;

fn candidate(path: impl Into<String>, kind: FileKind, size: i64) -> Candidate {
    Candidate {
        path: path.into(),
        kind,
        size,
        mtime: 0.0,
        inode: 0,
        device: 0,
    }
}

fn costs() -> Costs {
    Costs {
        image: 2.0,
        screenshot: 3.0,
        pdf_page: 5.0,
        doc_chunk: 7.0,
        audio_second: 11.0,
        video_second: 13.0,
        code_stretch: 17.0,
    }
}

#[test]
fn empty_input_has_no_work_or_storage() {
    let result = estimate(&[], &IndexOptions::default(), &costs());
    assert!(result.files.is_empty());
    assert_eq!(
        (result.seconds, result.bytes, result.later_seconds),
        (0.0, 0.0, 0.0)
    );
}

#[test]
fn image_kinds_use_their_own_costs() {
    let files = [
        candidate("photo.jpg", FileKind::Image, 100),
        candidate("shot.png", FileKind::Screenshot, 100),
    ];
    let result = estimate(&files, &IndexOptions::default(), &costs());
    assert_eq!(
        result.files,
        BTreeMap::from([(FileKind::Image, 1), (FileKind::Screenshot, 1)])
    );
    assert_eq!(result.seconds, 5.0);
    assert_eq!(result.long_files, 0);
}

#[test]
fn document_sizes_obey_first_pass_and_total_chunk_limits() {
    let options = IndexOptions {
        max_chunks: 5,
        doc_step: 2,
        ..Default::default()
    };
    for (bytes, first, later, long) in [
        (0, 1, 0, 0),
        (3999, 1, 0, 0),
        (4000, 2, 0, 0),
        (6000, 2, 1, 1),
        (20000, 2, 3, 1),
    ] {
        for kind in [FileKind::Doc, FileKind::Note] {
            let result = estimate(&[candidate("note.md", kind, bytes)], &options, &costs());
            assert_eq!(
                (result.doc_chunks, result.long_files),
                (first, long),
                "{bytes}"
            );
            assert_eq!(
                (result.seconds, result.later_seconds),
                (first as f64 * 7.0, later as f64 * 7.0)
            );
        }
    }
}

#[test]
fn zero_chunk_limit_still_estimates_a_minimum_document() {
    let options = IndexOptions {
        max_chunks: 0,
        doc_step: 1,
        ..Default::default()
    };
    assert_eq!(
        estimate(
            &[candidate("empty.txt", FileKind::Doc, 0)],
            &options,
            &costs()
        )
        .doc_chunks,
        1
    );
}

#[test]
fn zipped_documents_use_extracted_text_instead_of_archive_size() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("writing.docx");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    zip.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    write!(
        zip,
        "<w:document><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:document>",
        "a".repeat(72_000)
    )
    .unwrap();
    zip.finish().unwrap();
    let options = IndexOptions {
        max_chunks: 10,
        doc_step: 2,
        ..Default::default()
    };
    let result = estimate(
        &[candidate(path.to_str().unwrap(), FileKind::Doc, 99_000_000)],
        &options,
        &costs(),
    );
    assert_eq!(
        (result.doc_chunks, result.long_files, result.later_seconds),
        (2, 1, 28.0)
    );
    let result = estimate(
        &[candidate("missing.docx", FileKind::Doc, 99_000_000)],
        &options,
        &costs(),
    );
    assert_eq!((result.doc_chunks, result.long_files), (1, 0));
}

#[test]
fn code_stretches_round_up_and_notebooks_discount_outputs() {
    for (name, bytes, stretches, characters) in [
        ("main.rs", 0, 1, 0),
        ("main.rs", 1400, 1, 1400),
        ("main.rs", 1401, 2, 1401),
        ("BOOK.IPYNB", 11208, 2, 1401),
    ] {
        let result = estimate(
            &[candidate(name, FileKind::Code, bytes)],
            &IndexOptions::default(),
            &costs(),
        );
        assert_eq!(result.code_stretches, stretches);
        assert_eq!(result.seconds, stretches as f64 * 17.0);
        assert_eq!(
            result.bytes,
            characters as f64 * 2.4 + stretches as f64 * 1600.0
        );
    }
}

#[test]
fn unreadable_page_and_media_metadata_have_bounded_fallbacks() {
    let directory = tempfile::tempdir().unwrap();
    for extension in ["pdf", "cbz", "djvu"] {
        let path = directory.path().join(format!("missing.{extension}"));
        let result = estimate(
            &[candidate(path.to_str().unwrap(), FileKind::Pdf, 1)],
            &IndexOptions::default(),
            &costs(),
        );
        assert_eq!(
            (result.pdf_pages, result.pdf_pages_total, result.seconds),
            (1, 1, 5.0)
        );
    }
    for kind in [FileKind::Audio, FileKind::Video] {
        let result = estimate(
            &[candidate(
                directory.path().join("missing").to_str().unwrap(),
                kind,
                1,
            )],
            &IndexOptions::default(),
            &costs(),
        );
        assert_eq!(
            (result.audio_seconds, result.video_seconds, result.seconds),
            (0.0, 0.0, 0.0)
        );
    }
}

#[test]
fn comic_page_counts_split_first_pass_and_later_work() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("comic.cbz");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for page in 1..=9 {
        zip.start_file(
            format!("{page}.jpg"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"page").unwrap();
    }
    zip.finish().unwrap();
    let options = IndexOptions {
        max_pages: 7,
        big_pdf_pages: 4,
        pdf_step: 2,
        ..Default::default()
    };
    let result = estimate(
        &[candidate(path.to_str().unwrap(), FileKind::Pdf, 1)],
        &options,
        &costs(),
    );
    assert_eq!(
        (result.pdf_pages_total, result.pdf_pages, result.long_files),
        (9, 2, 1)
    );
    assert_eq!((result.seconds, result.later_seconds), (10.0, 25.0));
}

#[test]
fn adding_estimates_preserves_every_counter() {
    let make = || Estimate {
        files: BTreeMap::from([(FileKind::Doc, 2)]),
        pdf_pages: 3,
        pdf_pages_total: 4,
        audio_seconds: 5.0,
        video_seconds: 6.0,
        doc_chunks: 7,
        seconds: 8.0,
        long_files: 9,
        later_seconds: 10.0,
        code_stretches: 11,
        bytes: 12.0,
    };
    let result = make() + make();
    assert_eq!(result.files[&FileKind::Doc], 4);
    assert_eq!(
        (result.pdf_pages, result.pdf_pages_total, result.doc_chunks),
        (6, 8, 14)
    );
    assert_eq!(
        (result.audio_seconds, result.video_seconds, result.seconds),
        (10.0, 12.0, 16.0)
    );
    assert_eq!(
        (
            result.long_files,
            result.later_seconds,
            result.code_stretches,
            result.bytes
        ),
        (18, 20.0, 22, 24.0)
    );
}

#[test]
fn subfolder_groups_keep_direct_files_and_merge_deeper_descendants() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    let files = [
        candidate(format!("{root}/photo.jpg"), FileKind::Image, 1),
        candidate(format!("{root}/work/a.txt"), FileKind::Doc, 1),
        candidate(format!("{root}/work/deep/b.txt"), FileKind::Doc, 1),
    ];
    for folder in [root.to_string(), format!("{root}/")] {
        let groups = estimates_by_subfolder(&files, &folder, &IndexOptions::default(), &costs());
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[&folder].seconds, 2.0);
        assert_eq!(groups[&format!("{root}/work")].doc_chunks, 2);
    }
}

#[test]
fn subfolder_groups_use_the_chosen_symlink_name() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("real");
    let alias = directory.path().join("alias");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    // The estimator compares candidates against the canonical real path, so the file must be
    // spelled canonically too (`/private/var/...` on macOS) even though the group key keeps the
    // alias spelling the user chose.
    let files = [candidate(
        root.canonicalize().unwrap().join("child/photo.jpg").to_str().unwrap(),
        FileKind::Image,
        1,
    )];
    let groups = estimates_by_subfolder(
        &files,
        alias.to_str().unwrap(),
        &IndexOptions::default(),
        &costs(),
    );
    assert_eq!(groups[alias.join("child").to_str().unwrap()].seconds, 2.0);
}
