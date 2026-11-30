//! Installed macOS application bundles for the launcher.
//!
//! Only the standard application roots are scanned, and helper bundles inside
//! `Contents/` are never treated as user applications.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use super::apps::{document_for_launcher, AppEntry};

#[cfg(test)]
static TEST_ROOTS: std::sync::Mutex<Option<Vec<PathBuf>>> = std::sync::Mutex::new(None);

/// The application roots a desktop session shows, in precedence order.
fn roots() -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(roots) = TEST_ROOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
    {
        return roots;
    }
    let mut roots = vec![PathBuf::from("/Applications"), PathBuf::from("/System/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    roots
}

/// Replace the production roots for one test and restore them on drop. The scanner runs on a worker
/// thread, so this is a process-wide lock rather than a thread local; no other test calls the
/// platform scanner while it is held.
#[cfg(test)]
pub(crate) fn test_roots(roots: &[PathBuf]) -> TestRoots {
    *TEST_ROOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(roots.to_vec());
    TestRoots
}

#[cfg(test)]
#[must_use]
pub(crate) struct TestRoots;

#[cfg(test)]
impl Drop for TestRoots {
    fn drop(&mut self) {
        *TEST_ROOTS
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
}

pub fn scan() -> Vec<AppEntry> {
    scan_roots(&roots())
}

/// Scan explicit roots. Tests and clients inject a temporary application folder instead of mutating
/// HOME or reading the machine's installed applications.
pub(crate) fn scan_roots(roots: &[PathBuf]) -> Vec<AppEntry> {
    let mut found = Vec::new();
    for root in roots {
        collect(root, 2, &mut found);
    }
    found.sort_by_cached_key(|entry| entry.name.to_lowercase());
    found.dedup_by(|left, right| left.id == right.id);
    found
}

fn collect(directory: &Path, depth: usize, found: &mut Vec<AppEntry>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if name.starts_with('.') { continue; }
        if path.extension().and_then(|extension| extension.to_str()) == Some("app") {
            if let Some(app) = bundle_entry(&path) {
                found.push(app);
            }
            continue;
        }
        if depth > 0 && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            collect(&path, depth - 1, found);
        }
    }
}

fn bundle_entry(path: &Path) -> Option<AppEntry> {
    let info = path.join("Contents/Info.plist");
    let value = plist::Value::from_file(&info).ok()?;
    let dictionary = value.as_dictionary()?;
    let string = |key: &str| dictionary.get(key).and_then(|value| value.as_string());
    if dictionary.get("LSUIElement").and_then(|value| value.as_boolean()).unwrap_or(false) {
        return None;
    }
    if dictionary.get("CFBundlePackageType").and_then(|value| value.as_string()) != Some("APPL") {
        return None;
    }
    let bundle = string("CFBundleIdentifier")?;
    let name = string("CFBundleDisplayName")
        .or_else(|| string("CFBundleName"))
        .or_else(|| path.file_stem().and_then(|name| name.to_str()))?
        .to_string();
    Some(AppEntry {
        id: format!("macos-bundle:{bundle}"),
        name,
        generic: String::new(),
        comment: string("CFBundleGetInfoString").unwrap_or_default().to_string(),
        keywords: Vec::new(),
        exec: bundle.to_string(),
        icon: super::macos_icons::bundle_icon(path, dictionary, "application-x-executable-symbolic"),
        path: path.to_string_lossy().into_owned(),
        settings_topics: Vec::new(),
        terminal: false,
    })
}

/// Open a bundle through Launch Services, passing every selected document literally. The command is waited for so a
/// refused launch is reported instead of silently disappearing. `open` is a parameter so tests can prove the exact
/// arguments without invoking the real Launch Services.
pub fn launch(entry: &AppEntry, files: &[PathBuf]) -> Result<()> {
    launch_with(Path::new("/usr/bin/open"), entry, files)
}

fn launch_with(open: &Path, entry: &AppEntry, files: &[PathBuf]) -> Result<()> {
    let mut command = Command::new(open);
    let path = entry.path.trim();
    if !path.is_empty() {
        let bundle = Path::new(path);
        validate_bundle(bundle, entry)?;
        command.arg("-a").arg(bundle);
    } else {
        let bundle = bundle_identifier(entry);
        if bundle.is_empty() || !bundle.contains('.') || bundle.contains('/') {
            bail!("{} has no application bundle", entry.name);
        }
        command.args(["-b", bundle.as_str()]);
    }
    if !files.is_empty() {
        // End option parsing and normalize relative names so `--args` and other option-like
        // filenames remain documents.
        command.arg("--");
        for file in files {
            command.arg(document_for_launcher(file));
        }
    }
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .with_context(|| format!("launching {}", entry.name))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            bail!("opening {} failed with {}", entry.name, output.status);
        }
        bail!("opening {} failed: {detail}", entry.name);
    }
    Ok(())
}

fn bundle_identifier(entry: &AppEntry) -> String {
    entry
        .id
        .strip_prefix("macos-bundle:")
        .or_else(|| entry.exec.trim().strip_prefix("macos-bundle:"))
        .unwrap_or(entry.exec.trim())
        .trim()
        .to_string()
}

/// A launch is only valid against a live bundle whose `Info.plist` names an executable that
/// actually exists inside it. A stale row cannot point Launch Services at a deleted or helper path.
fn validate_bundle(bundle: &Path, entry: &AppEntry) -> Result<()> {
    if bundle.extension().and_then(|extension| extension.to_str()) != Some("app") || !bundle.is_dir() {
        bail!(
            "{} has no live application bundle at {}",
            entry.name,
            bundle.display()
        );
    }
    let info = bundle.join("Contents/Info.plist");
    let value = plist::Value::from_file(&info)
        .map_err(|error| anyhow::anyhow!("reading {}: {error}", info.display()))?;
    let dictionary = value
        .as_dictionary()
        .with_context(|| format!("{} is not an application bundle", bundle.display()))?;
    let executable = dictionary
        .get("CFBundleExecutable")
        .and_then(|value| value.as_string())
        .filter(|name| !name.trim().is_empty())
        .with_context(|| format!("{} has no CFBundleExecutable", info.display()))?;
    let executable = bundle.join("Contents/MacOS").join(executable);
    use std::os::unix::fs::PermissionsExt;
    let live = executable
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    if !live {
        bail!(
            "{} does not contain its executable at {}",
            entry.name,
            executable.display()
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_bundle(
    root: &Path,
    name: &str,
    bundle_id: &str,
    executable: &str,
    agent: bool,
    package_type: &str,
) -> PathBuf {
    let bundle = root.join(format!("{name}.app"));
    let contents = bundle.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    let agent = if agent {
        "<key>LSUIElement</key><true/>"
    } else {
        ""
    };
    std::fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>{bundle_id}</string>
  <key>CFBundleName</key><string>{name}</string>
  <key>CFBundleExecutable</key><string>{executable}</string>
  <key>CFBundlePackageType</key><string>{package_type}</string>
  {agent}
</dict></plist>"#
        ),
    )
    .unwrap();
    let binary = contents.join("MacOS").join(executable);
    std::fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    bundle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_open(directory: &Path, fail: bool) -> (PathBuf, PathBuf) {
        let marker = directory.join("arguments.txt");
        let script = directory.join("open");
        let body = if fail {
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho 'open: launch refused' >&2\nexit 7\n",
                marker.display()
            )
        } else {
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
                marker.display()
            )
        };
        std::fs::write(&script, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, marker)
    }

    fn entry_for(bundle: &Path) -> AppEntry {
        AppEntry {
            id: "macos-bundle:com.example.Sample".into(),
            name: "Sample".into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: "com.example.Sample".into(),
            icon: String::new(),
            path: bundle.to_string_lossy().into_owned(),
            settings_topics: Vec::new(),
            terminal: false,
        }
    }

    #[test]
    fn reads_bundle_metadata_and_skips_hidden_and_agent_bundles() {
        let root = tempfile::tempdir().unwrap();
        test_bundle(root.path(), "Sample", "com.example.Sample", "Sample", false, "APPL");
        test_bundle(root.path(), "Hidden", "com.example.Hidden", "Hidden", true, "APPL");
        test_bundle(root.path(), "Agent", "com.example.Agent", "Agent", false, "BNDL");
        let entries = scan_roots(&[root.path().to_path_buf()]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "macos-bundle:com.example.Sample");
        assert_eq!(entries[0].name, "Sample");
        assert!(entries[0].path.ends_with("Sample.app"));
    }

    #[test]
    fn launch_passes_the_bundle_and_documents_literally_and_waits() {
        let root = tempfile::tempdir().unwrap();
        let bundle = test_bundle(root.path(), "Sample", "com.example.Sample", "Sample", false, "APPL");
        let (open, marker) = fake_open(root.path(), false);
        let files = [
            PathBuf::from("/tmp/النيل $HOME; report.pdf"),
            PathBuf::from("/tmp/-leading name.txt"),
            PathBuf::from("--args"),
        ];
        launch_with(&open, &entry_for(&bundle), &files).unwrap();
        let arguments = std::fs::read_to_string(&marker).unwrap();
        let received: Vec<&str> = arguments.lines().collect();
        assert_eq!(
            received,
            [
                "-a",
                bundle.to_str().unwrap(),
                "--",
                "/tmp/النيل $HOME; report.pdf",
                "/tmp/-leading name.txt",
                "./--args",
            ]
        );
    }

    #[test]
    fn a_refused_launch_returns_the_child_stderr_instead_of_spawning_silently() {
        let root = tempfile::tempdir().unwrap();
        let bundle = test_bundle(root.path(), "Sample", "com.example.Sample", "Sample", false, "APPL");
        let (open, marker) = fake_open(root.path(), true);
        let error = launch_with(&open, &entry_for(&bundle), &[PathBuf::from("/tmp/report.pdf")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("launch refused"), "{error}");
        assert!(marker.exists(), "the launch command did run and waited");
    }

    #[test]
    fn a_deleted_or_executable_less_bundle_is_rejected_before_launch() {
        let root = tempfile::tempdir().unwrap();
        let bundle = test_bundle(root.path(), "Sample", "com.example.Sample", "Sample", false, "APPL");
        let (open, marker) = fake_open(root.path(), false);
        let mut entry = entry_for(&bundle);
        std::fs::remove_file(bundle.join("Contents/MacOS/Sample")).unwrap();
        assert!(launch_with(&open, &entry, &[]).is_err());
        assert!(!marker.exists(), "a stale bundle must not reach Launch Services");

        entry.path = root.path().join("Missing.app").to_string_lossy().into_owned();
        assert!(launch_with(&open, &entry, &[]).is_err());
        assert!(!marker.exists());
    }

    #[test]
    fn a_bundle_identifier_is_only_a_fallback_when_no_bundle_path_is_available() {
        let root = tempfile::tempdir().unwrap();
        let (open, marker) = fake_open(root.path(), false);
        let mut entry = entry_for(Path::new("/nowhere"));
        entry.path.clear();
        launch_with(&open, &entry, &[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap().lines().collect::<Vec<_>>(),
            ["-b", "com.example.Sample"]
        );
    }
}
