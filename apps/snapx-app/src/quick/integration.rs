//! Live desktop-integration detection.
//!
//! The pure contracts live in `snapx-platform-api`; this module supplies the host probes that
//! read `/etc/os-release`, PATH and the Omarchy menu location. Detection runs once at startup and
//! only reads metadata, so it is safe to call from the launcher's composition root.

use std::path::{Path, PathBuf};

use snapx_platform_api::integration::{self, IntegrationPlan, IntegrationProbe};
use snapx_platform_api::platform;

use super::omarchy;

/// Reads the host facts provider selection needs.
pub struct HostProbe;

fn executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    if !metadata.is_file() { return false; }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

impl HostProbe {
    fn command_exists_in(path: Option<&std::ffi::OsStr>, name: &str) -> bool {
        let candidate = Path::new(name);
        if candidate.is_absolute() || candidate.components().count() > 1 {
            return executable(candidate);
        }
        std::env::split_paths(&path.unwrap_or_default().to_os_string())
            .any(|directory| executable(&directory.join(name)))
    }
}

impl IntegrationProbe for HostProbe {
    fn command_exists(&self, name: &str) -> bool {
        Self::command_exists_in(std::env::var_os("PATH").as_deref(), name)
    }

    fn omarchy_menu(&self) -> bool {
        omarchy::paths().is_some_and(|(default, _)| default.is_file())
    }

    fn omarchy_agent(&self) -> bool {
        self.command_exists("omarchy-agent")
    }
}

/// Detect the current session. `/etc/os-release` is read on Linux only; macOS uses its native
/// session values.
pub fn detect() -> IntegrationPlan {
    let os_release = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/etc/os-release")
            .or_else(|error| if error.kind() == std::io::ErrorKind::NotFound {
                std::fs::read_to_string("/usr/lib/os-release")
            } else {
                Err(error)
            }).ok()
    } else {
        None
    };
    detect_with(
        os_release.as_deref(),
        |key| std::env::var(key).ok(),
        cfg!(target_os = "macos"),
        &HostProbe,
    )
}

/// Pure entry point for tests and clients that already own the environment.
pub fn detect_with(
    os_release: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    macos: bool,
    probe: &impl IntegrationProbe,
) -> IntegrationPlan {
    let kde_version = env("KDE_SESSION_VERSION");
    integration::resolve_with_kde_version(
        platform::environment_from(os_release, env, macos), probe, kde_version.as_deref(),
    )
}

/// Where the live settings catalog should look. Kept here so detection and the scanner agree on
/// the same XDG roots without re-reading the environment in each provider.
pub(crate) fn data_roots() -> Vec<(PathBuf, bool)> {
    let home = crate::paths::home();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    let mut roots = vec![(data_home.clone(), true)];
    for directory in data_dirs.split(':').filter(|value| !value.is_empty()) {
        let path = PathBuf::from(directory);
        if path.is_absolute() && !roots.iter().any(|(known, _)| *known == path) {
            roots.push((path, false));
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapx_platform_api::integration::{ActionSource, AppSource, SettingsSource};
    use snapx_platform_api::platform::Desktop;

    struct Fake {
        commands: Vec<&'static str>,
        menu: bool,
    }
    impl IntegrationProbe for Fake {
        fn command_exists(&self, name: &str) -> bool { self.commands.contains(&name) }
        fn omarchy_menu(&self) -> bool { self.menu }
        fn omarchy_agent(&self) -> bool { self.commands.contains(&"omarchy-agent") }
    }
    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| (*value).to_string())
    }

    #[test]
    fn ubuntu_gnome_selects_gnome_panels() {
        let plan = detect_with(
            Some("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n"),
            env(&[("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]),
            false,
            &Fake { commands: vec!["gnome-control-center"], menu: false },
        );
        assert_eq!(plan.apps, AppSource::XdgDesktopEntries);
        assert_eq!(plan.settings, Some(SettingsSource::Gnome));
        assert!(plan.summary().starts_with("Ubuntu 24.04"));
        assert_eq!(plan.environment.desktop, Desktop::Gnome);
    }

    #[test]
    fn omarchy_selects_menu_actions_and_agent() {
        let plan = detect_with(
            Some("NAME=\"Arch Linux\"\nID=arch\n"),
            env(&[("HYPRLAND_INSTANCE_SIGNATURE", "sig"), ("XDG_SESSION_TYPE", "wayland")]),
            false,
            &Fake { commands: vec!["omarchy-agent"], menu: true },
        );
        assert_eq!(plan.environment.desktop, Desktop::Hyprland);
        assert_eq!(plan.settings, Some(SettingsSource::Omarchy));
        assert_eq!(plan.actions, Some(ActionSource::OmarchyMenu));
        assert!(plan.agent);
    }

    #[test]
    fn distro_does_not_override_the_detected_desktop() {
        let plan = detect_with(
            Some("ID=ubuntu\nID_LIKE=debian\n"),
            env(&[("XDG_CURRENT_DESKTOP", "KDE"), ("XDG_SESSION_TYPE", "x11"), ("KDE_SESSION_VERSION", "5")]),
            false,
            &Fake { commands: vec!["kcmshell6", "kcmshell5"], menu: false },
        );
        assert_eq!(plan.environment.desktop, Desktop::Kde);
        assert_eq!(plan.settings, Some(SettingsSource::Kde));
        assert_eq!(plan.kde_launcher.as_deref(), Some("kcmshell5"));
    }

    #[test]
    fn macos_uses_bundles_and_system_settings_without_linux_actions() {
        let plan = detect_with(None, env(&[]), true, &Fake { commands: vec![], menu: true });
        assert_eq!(plan.apps, AppSource::MacBundles);
        assert_eq!(plan.settings, Some(SettingsSource::MacOs));
        assert_eq!(plan.actions, None);
    }
}
