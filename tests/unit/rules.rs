use super::*;

#[test]
fn media_classification_supports_case_insensitive_extensions_and_exclusions_win() {
    let options = IndexOptions::default();
    for (name, kind) in [
        ("photo.JPEG", FileKind::Image),
        ("archive.CBZ", FileKind::Pdf),
        ("movie.MP4", FileKind::Video),
        ("voice.FLAC", FileKind::Audio),
        ("book.EPUB", FileKind::Doc),
    ] {
        assert_eq!(
            classify(Path::new(name), &options),
            Classification::Index(kind),
            "{name}"
        );
    }
    assert_eq!(
        classify(Path::new("unknown.xyz"), &options),
        Classification::Ignore
    );
    let options = IndexOptions {
        excluded_extensions: HashSet::from(["png".into()]),
        ..Default::default()
    };
    assert_eq!(
        classify(Path::new("Screenshots/a.png"), &options),
        Classification::Skip("excluded type".into())
    );
}

#[test]
fn code_policy_excludes_secrets_minified_bundles_and_licenses_before_source_detection() {
    let options = IndexOptions {
        code: true,
        ..Default::default()
    };
    for name in [
        "server.PEM",
        "credentials.yaml",
        "secret.rs",
        "id_rsa.pub",
        ".env.production",
    ] {
        assert!(is_secret(name), "{name}");
        assert_eq!(
            classify_code(Path::new(name), &options),
            Classification::Skip("key or password file".into())
        );
    }
    for name in ["bundle.min.mjs", "style.min.css"] {
        assert_eq!(
            classify_code(Path::new(name), &options),
            Classification::Skip("minified".into())
        );
    }
    for name in ["COPYING", "LICENSE.md"] {
        assert_eq!(
            classify_code(Path::new(name), &options),
            Classification::Skip("license".into())
        );
    }
    for name in [
        "Makefile",
        "Dockerfile.dev",
        "main.rs",
        "README.md",
        "analysis.ipynb",
    ] {
        assert_eq!(
            classify_code(Path::new(name), &options),
            Classification::Index(FileKind::Code)
        );
    }
    assert_eq!(
        classify_code(Path::new("image.jpg"), &options),
        Classification::Ignore
    );
}

#[test]
fn folder_exclusions_respect_component_boundaries_and_worktrees() {
    assert_eq!(
        skip_reason(Path::new("/a/node_modules"), &[]),
        Some("developer folder")
    );
    assert_eq!(
        skip_reason(Path::new("/a/cache.noindex"), &[]),
        Some(".noindex folder")
    );
    let excluded = vec!["/a/private".into()];
    assert_eq!(
        skip_reason(Path::new("/a/private/deep"), &excluded),
        Some("excluded folder")
    );
    assert_eq!(skip_reason(Path::new("/a/private-copy"), &excluded), None);
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join(".git"), "gitdir: elsewhere").unwrap();
    assert_eq!(
        code_skip_reason(directory.path()),
        Some("submodule or worktree")
    );
}

#[test]
fn avchd_transport_packets_require_all_three_sync_bytes_and_enough_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("clip.mts");
    let mut bytes = vec![0; 600];
    for index in [4, 196, 388] {
        bytes[index] = 0x47;
    }
    fs::write(&path, &bytes).unwrap();
    assert!(is_mpeg_transport_stream(&path));
    bytes[196] = 0;
    fs::write(&path, &bytes).unwrap();
    assert!(!is_mpeg_transport_stream(&path));
    fs::write(&path, &bytes[..399]).unwrap();
    assert!(!is_mpeg_transport_stream(&path));
    assert!(!is_mpeg_transport_stream(&directory.path().join("missing")));
}

#[test]
fn dataset_threshold_is_inclusive_and_counts_each_media_kind_separately() {
    let files = |machine: usize| {
        (0..10)
            .map(|i| {
                (
                    "/data".into(),
                    if i < machine {
                        format!("frame_{i:03}")
                    } else {
                        format!("personal photo {i}")
                    },
                    FileKind::Image,
                )
            })
            .collect::<Vec<_>>()
    };
    assert!(dataset_folders(&files(6), &HashSet::new(), 10).is_empty());
    assert_eq!(
        dataset_folders(&files(7), &HashSet::new(), 10).get("/data"),
        Some(&10)
    );
    assert!(dataset_folders(&files(10), &HashSet::new(), 11).is_empty());
    let mut mixed = files(10);
    for (i, file) in mixed.iter_mut().enumerate() {
        if i < 5 {
            file.2 = FileKind::Audio;
        }
    }
    assert!(dataset_folders(&mixed, &HashSet::new(), 10).is_empty());
}

#[test]
fn obsidian_notes_match_the_vault_boundary_and_can_still_be_excluded_by_type() {
    let mut options = IndexOptions {
        obsidian_vaults: vec!["/vault".into()],
        ..Default::default()
    };
    assert_eq!(
        classify(Path::new("/vault/note.md"), &options),
        Classification::Index(FileKind::Note)
    );
    assert_eq!(
        classify(Path::new("/vault-copy/note.md"), &options),
        Classification::Index(FileKind::Doc)
    );
    options.excluded_extensions.insert("md".into());
    assert_eq!(
        classify(Path::new("/vault/note.md"), &options),
        Classification::Skip("excluded type".into())
    );
}
