//! Login startup for the desktop shell: SMAppService on macOS, XDG on Linux.
//! All reads are side-effect free; only explicit settings saves change startup.
#[cfg(any(not(target_os = "macos"), test))]
use std::fs::{self, OpenOptions};
use std::io;
#[cfg(any(not(target_os = "macos"), test))]
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(any(not(target_os = "macos"), test))]
use super::APP_ID;

/// The canonical application identity. The GApplication ID, desktop file, icon and autostart all use it.
#[cfg(any(not(target_os = "macos"), test))]
const FILE: &str = "org.snapxsearch.Snapx.desktop";
/// The pre-unification helper entry; recognized so an upgrade does not create a duplicate login start.
#[cfg(any(not(target_os = "macos"), test))]
const LEGACY_FILE: &str = "org.snapxsearch.SnapxQuick.desktop";
#[cfg(any(not(target_os = "macos"), test))]
const LEGACY_APP_ID: &str = "org.snapxsearch.SnapxQuick";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Disabled,
    Enabled,
    /// Registered with macOS, but requires consent in System Settings.
    RequiresApproval,
    /// An existing entry is not exactly the one managed by this helper (including symlinks).
    Conflict,
}

/// Resolve the XDG config root without creating it.
pub fn config_directory() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| snapx::paths::home().join(".config"))
}

#[cfg(any(not(target_os = "macos"), test))]
pub fn entry_path(config: &Path) -> PathBuf { config.join("autostart").join(FILE) }
#[cfg(any(not(target_os = "macos"), test))]
pub fn legacy_entry_path(config: &Path) -> PathBuf { config.join("autostart").join(LEGACY_FILE) }

#[cfg(any(not(target_os = "macos"), test))]
fn contents_with_icon(executable: &Path, icon: &str) -> io::Result<String> {
    let path = executable.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Launcher path is not UTF-8"))?;
    if !executable.is_absolute() || path.chars().any(|c| c.is_control()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Launcher path must be absolute and contain no control characters"));
    }
    // Desktop Exec quoting: percent is a field-code escape, backslash/quote are escaped in a quoted argument.
    let escaped = path.replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`").replace('$', "\\$").replace('%', "%%");
    Ok(format!("[Desktop Entry]\nType=Application\nName=Snapx\nExec=\"{escaped}\" background\nIcon={icon}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"))
}

#[cfg(any(not(target_os = "macos"), test))]
fn contents(executable: &Path) -> io::Result<String> {
    contents_with_icon(executable, APP_ID)
}

/// The entry written by the pre-unification helper.
#[cfg(any(not(target_os = "macos"), test))]
fn helper_legacy_contents(executable: &Path) -> io::Result<String> {
    contents_with_icon(executable, LEGACY_APP_ID)
}

/// Installer-managed legacy entry, when the executable is in a checkout's target directory.
#[cfg(any(not(target_os = "macos"), test))]
fn legacy_contents(executable: &Path) -> Option<String> {
    let release = executable.parent()?;
    let target = release.parent()?;
    if target.file_name()? != "target" { return None; }
    let wrapper = target.parent()?.join("app/snapx-quick");
    let path = wrapper.to_str()?;
    if path.chars().any(|c| c.is_control()) { return None; }
    let escaped = path.replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`").replace('$', "\\$").replace('%', "%%");
    Some(format!("[Desktop Entry]\nType=Application\nName=Snapx\nComment=Search your files by what's in them\nExec=\"{escaped}\" --background\nIcon={APP_ID}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nNoDisplay=false\n"))
}

#[cfg(any(not(target_os = "macos"), test))]
fn entry_status_any(path: &Path, expected: &[Option<&str>]) -> io::Result<Status> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Status::Disabled),
        Err(e) => return Err(e),
    };
    if !metadata.file_type().is_file() { return Ok(Status::Conflict); }
    let data = fs::read(path)?;
    Ok(if expected.iter().flatten().any(|expected| data == expected.as_bytes()) { Status::Enabled } else { Status::Conflict })
}

pub fn status(config: &Path, executable: &Path) -> io::Result<Status> {
    #[cfg(target_os = "macos")]
    {
        let _ = (config, executable);
        super::macos_services::login_item_status().map_err(io::Error::other)
    }
    #[cfg(not(target_os = "macos"))]
    xdg_status(config, executable)
}

#[cfg(any(not(target_os = "macos"), test))]
fn xdg_status(config: &Path, executable: &Path) -> io::Result<Status> {
    let data = contents(executable)?;
    let helper = helper_legacy_contents(executable)?;
    let installer = legacy_contents(executable);
    // The canonical path may still hold an installer entry from before the identity unification.
    let current = entry_status_any(&entry_path(config), &[Some(&data), Some(&helper), installer.as_deref()])?;
    let old = entry_status_any(&legacy_entry_path(config), &[Some(&helper), installer.as_deref()])?;
    if current == Status::Conflict || old == Status::Conflict { Ok(Status::Conflict) }
    else if current == Status::Enabled || old == Status::Enabled { Ok(Status::Enabled) }
    else { Ok(Status::Disabled) }
}

/// Call only in response to the user's toggle. Never overwrites an existing entry.
/// A changed, foreign or symbolic-link entry is reported as a conflict and left alone.
pub fn set_enabled(config: &Path, executable: &Path, enabled: bool) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let _ = (config, executable);
        super::macos_services::set_login_item(enabled).map_err(io::Error::other)
    }
    #[cfg(not(target_os = "macos"))]
    xdg_set_enabled(config, executable, enabled)
}

#[cfg(any(not(target_os = "macos"), test))]
fn xdg_set_enabled(config: &Path, executable: &Path, enabled: bool) -> io::Result<()> {
    let data = contents(executable)?;
    let helper = helper_legacy_contents(executable)?;
    let installer = legacy_contents(executable);
    let path = entry_path(config);
    match (xdg_status(config, executable)?, enabled) {
        (Status::Enabled, true) | (Status::Disabled, false) => Ok(()),
        (Status::Conflict, _) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "Autostart entry is not managed by Snapx; it was left unchanged")),
        (Status::RequiresApproval, _) => unreachable!("XDG entries do not require macOS approval"),
        (Status::Disabled, true) => {
            fs::create_dir_all(path.parent().expect("autostart parent"))?;
            let mut file = OpenOptions::new().write(true).create_new(true).open(&path)?;
            file.write_all(data.as_bytes())
        }
        (Status::Enabled, false) => {
            let current = [Some(data.as_str()), Some(helper.as_str()), installer.as_deref()];
            let old = [Some(helper.as_str()), installer.as_deref()];
            for (path, expected) in [(path, &current[..]), (legacy_entry_path(config), &old[..])] {
                if entry_status_any(&path, expected)? == Status::Enabled { fs::remove_file(path)?; }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_toggle_leaves_other_entries_alone() {
        let dir = tempfile::tempdir().unwrap(); let config = dir.path(); let exe = Path::new("/opt/Snapx app/snapx-quick");
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Disabled);
        assert!(!config.join("autostart").exists());
        xdg_set_enabled(config, exe, true).unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Enabled);
        let unrelated = config.join("autostart/other.desktop"); fs::write(&unrelated, "other").unwrap();
        xdg_set_enabled(config, exe, false).unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Disabled);
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "other");
    }
    #[test]
    fn foreign_entries_and_symlinks_are_preserved() {
        let dir = tempfile::tempdir().unwrap(); let config = dir.path(); let exe = Path::new("/usr/bin/snapx-quick");
        fs::create_dir_all(config.join("autostart")).unwrap();
        let path = entry_path(config); fs::write(&path, "foreign").unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Conflict);
        assert!(xdg_set_enabled(config, exe, true).is_err()); assert!(xdg_set_enabled(config, exe, false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");
        fs::remove_file(&path).unwrap(); let target = config.join("target"); fs::write(&target, contents(exe).unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Conflict);
        assert!(xdg_set_enabled(config, exe, false).is_err()); assert!(path.is_symlink()); assert!(target.exists());
    }
    #[test]
    fn recognizes_both_legacy_entries_without_creating_a_duplicate() {
        let dir = tempfile::tempdir().unwrap(); let config = dir.path();
        let exe = Path::new("/home/user/Snapx/target/release/snapx-quick");
        fs::create_dir_all(config.join("autostart")).unwrap();

        // The installer wrote the canonical filename before the identity unification.
        fs::write(entry_path(config), legacy_contents(exe).unwrap()).unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Enabled);
        xdg_set_enabled(config, exe, true).unwrap(); assert!(!legacy_entry_path(config).exists());
        xdg_set_enabled(config, exe, false).unwrap(); assert!(!entry_path(config).exists());

        // The old helper wrote its own filename with the SnapxQuick icon.
        fs::write(legacy_entry_path(config), helper_legacy_contents(exe).unwrap()).unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Enabled);
        xdg_set_enabled(config, exe, false).unwrap(); assert!(!legacy_entry_path(config).exists());

        fs::write(legacy_entry_path(config), "custom legacy").unwrap();
        assert_eq!(xdg_status(config, exe).unwrap(), Status::Conflict);
        assert!(xdg_set_enabled(config, exe, false).is_err());
        assert_eq!(fs::read_to_string(legacy_entry_path(config)).unwrap(), "custom legacy");
    }
    #[test]
    fn canonical_entry_uses_the_unified_identity() {
        assert_eq!(FILE, format!("{APP_ID}.desktop"));
        let entry = contents(Path::new("/usr/bin/snapx-quick")).unwrap();
        assert!(entry.contains(&format!("Icon={APP_ID}")));
        assert!(!entry.contains(LEGACY_APP_ID));
        assert!(entry_path(Path::new("/tmp/config")).ends_with(FILE));
    }
}
