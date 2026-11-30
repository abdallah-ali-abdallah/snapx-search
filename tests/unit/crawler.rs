use super::*;
use tempfile::TempDir;

fn write(root: &Path, relative: &str, body: &[u8]) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

fn paths(report: &CrawlReport, root: &Path) -> Vec<String> {
    report
        .candidates
        .iter()
        .map(|file| {
            Path::new(&file.path)
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn walk_order_is_stable_and_overlapping_roots_do_not_duplicate_files() {
    let directory = TempDir::new().unwrap();
    for file in ["z.txt", "child/b.txt", "a.txt", "child/deep/c.txt"] {
        write(directory.path(), file, b"text");
    }
    let report = crawl(
        &[directory.path().into(), directory.path().join("child")],
        &IndexOptions::default(),
    );
    assert_eq!(
        paths(&report, directory.path()),
        ["a.txt", "z.txt", "child/b.txt", "child/deep/c.txt"]
    );
    assert!(report
        .candidates
        .iter()
        .all(|file| file.size == 4 && file.inode != 0 && file.mtime > 0.0));
}

#[test]
fn hidden_paths_and_symlink_directories_are_never_walked() {
    let directory = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    write(directory.path(), ".hidden/file.txt", b"hidden");
    write(directory.path(), ".secret.txt", b"hidden");
    write(outside.path(), "outside.txt", b"outside");
    write(directory.path(), "visible.txt", b"yes");
    std::os::unix::fs::symlink(outside.path(), directory.path().join("linked-folder")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("outside.txt"),
        directory.path().join("linked.txt"),
    )
    .unwrap();
    let report = crawl(&[directory.path().into()], &IndexOptions::default());
    assert_eq!(paths(&report, directory.path()), ["visible.txt"]);
    assert_eq!(report.skipped["link or special file"], 1);
}

#[test]
fn chosen_subfolder_is_walked_even_when_its_parent_is_excluded() {
    let directory = TempDir::new().unwrap();
    let child = directory.path().join("child");
    write(directory.path(), "child/note.txt", b"text");
    let options = IndexOptions {
        excluded_folders: vec![directory.path().to_str().unwrap().into()],
        ..Default::default()
    };
    assert_eq!(
        paths(&crawl(&[child.clone()], &options), &child),
        ["note.txt"]
    );
}

#[test]
fn excluded_and_developer_folders_report_their_reasons() {
    let directory = TempDir::new().unwrap();
    for file in [
        "skip/note.txt",
        "skip-sibling/note.txt",
        "node_modules/pkg/note.txt",
        "cache.noindex/note.txt",
    ] {
        write(directory.path(), file, b"text");
    }
    let options = IndexOptions {
        excluded_folders: vec![directory.path().join("skip").to_str().unwrap().into()],
        ..Default::default()
    };
    let report = crawl(&[directory.path().into()], &options);
    assert_eq!(paths(&report, directory.path()), ["skip-sibling/note.txt"]);
    for reason in ["excluded folder", "developer folder", ".noindex folder"] {
        assert_eq!(report.skipped_folders[reason], 1);
    }
}

#[test]
fn projects_keep_screenshots_and_vault_notes_without_indexing_assets() {
    let directory = TempDir::new().unwrap();
    for file in [
        "project/Cargo.toml",
        "project/photo.jpg",
        "project/Screenshot one.png",
        "project/readme.md",
        "vault/.git/config",
        "vault/note.md",
    ] {
        write(directory.path(), file, b"text");
    }
    let options = IndexOptions {
        obsidian_vaults: vec![directory.path().join("vault")],
        ..Default::default()
    };
    let report = crawl(&[directory.path().into()], &options);
    assert_eq!(
        paths(&report, directory.path()),
        ["project/Screenshot one.png", "vault/note.md"]
    );
    assert_eq!(report.skipped["inside a code project"], 2);
    assert_eq!(report.candidates[1].kind, FileKind::Note);
}

#[test]
fn dataset_policy_has_an_explicit_root_and_opt_in_escape_hatch() {
    let directory = TempDir::new().unwrap();
    for index in 0..300 {
        write(
            directory.path(),
            &format!("dataset/clip_{index:04}.wav"),
            b"audio",
        );
    }
    write(directory.path(), "dataset/notes.txt", b"keep");
    let report = crawl(&[directory.path().into()], &IndexOptions::default());
    assert_eq!(paths(&report, directory.path()), ["dataset/notes.txt"]);
    assert_eq!(report.skipped["dataset"], 300);
    assert_eq!(report.datasets.values().copied().collect::<Vec<_>>(), [300]);
    let options = IndexOptions {
        include_datasets: true,
        ..Default::default()
    };
    assert_eq!(
        crawl(&[directory.path().into()], &options).candidates.len(),
        301
    );
    assert_eq!(
        crawl(
            &[directory.path().join("dataset")],
            &IndexOptions::default()
        )
        .candidates
        .len(),
        301
    );
}

#[test]
fn code_size_limits_distinguish_notebooks_and_handwritten_source() {
    let directory = TempDir::new().unwrap();
    write(directory.path(), "at_limit.rs", b"1234");
    write(directory.path(), "too_big.rs", b"12345");
    write(directory.path(), "book.ipynb", b"123456");
    write(directory.path(), "huge.ipynb", b"1234567");
    write(directory.path(), "vendor/other.rs", b"x");
    let options = IndexOptions {
        code: true,
        max_code_bytes: 4,
        max_notebook_bytes: 6,
        ..Default::default()
    };
    let report = crawl(&[directory.path().into()], &options);
    assert_eq!(
        paths(&report, directory.path()),
        ["at_limit.rs", "book.ipynb"]
    );
    assert_eq!(report.skipped["too big to be written by hand"], 2);
    assert_eq!(report.skipped_folders["vendored or built code"], 1);
}

#[test]
fn git_ignored_files_are_skipped_when_a_repo_subfolder_is_selected() {
    let directory = TempDir::new().unwrap();
    let status = Command::new("git")
        .args(["init", "--quiet"])
        .arg(directory.path())
        .status()
        .unwrap();
    assert!(status.success());
    write(directory.path(), ".gitignore", b"ignored.rs\n");
    write(directory.path(), "src/kept.rs", b"x");
    write(directory.path(), "src/ignored.rs", b"x");
    let options = IndexOptions {
        code: true,
        ..Default::default()
    };
    let report = crawl(&[directory.path().join("src")], &options);
    assert_eq!(paths(&report, directory.path()), ["src/kept.rs"]);
    assert_eq!(report.skipped["ignored by git"], 1);
}

#[test]
fn missing_roots_and_broken_git_metadata_do_not_drop_readable_source() {
    let directory = TempDir::new().unwrap();
    fs::create_dir(directory.path().join(".git")).unwrap();
    write(directory.path(), "main.rs", b"x");
    let options = IndexOptions {
        code: true,
        ..Default::default()
    };
    let report = crawl(
        &[directory.path().join("missing"), directory.path().into()],
        &options,
    );
    assert_eq!(paths(&report, directory.path()), ["main.rs"]);
    assert!(git_files(directory.path().to_str().unwrap()).is_none());
}

#[test]
fn code_walk_discovers_nested_repositories_and_memoizes_plain_subfolders() {
    let directory = TempDir::new().unwrap();
    write(directory.path(), "loose/src/main.rs", b"x");
    let repo = directory.path().join("project");
    fs::create_dir(&repo).unwrap();
    assert!(Command::new("git")
        .args(["init", "--quiet"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    write(&repo, ".gitignore", b"ignored.rs\n");
    write(&repo, "src/deep/kept.rs", b"x");
    write(&repo, "src/deep/ignored.rs", b"x");
    let options = IndexOptions {
        code: true,
        ..Default::default()
    };
    let report = crawl(&[directory.path().into()], &options);
    assert_eq!(
        paths(&report, directory.path()),
        ["loose/src/main.rs", "project/src/deep/kept.rs"]
    );
    assert_eq!(report.skipped["ignored by git"], 1);
    write(&repo, "photo.jpg", b"image");
    write(&repo, "Screenshot one.png", b"image");
    let report = crawl(&[repo.clone()], &IndexOptions::default());
    assert_eq!(paths(&report, &repo), ["Screenshot one.png"]);
}
