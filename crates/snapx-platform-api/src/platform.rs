//! Desktop and session capability detection shared by the engine and the launcher.
//!
//! The launcher must not offer commands that the current session cannot execute. Detection is kept
//! GTK-free and pure so callers can pass an explicit desktop in tests and in the engine.

use serde::{Deserialize, Serialize};

pub use crate::capabilities::SessionType;

/// The operating system family, independent of the desktop that owns the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Os {
    #[serde(rename = "macos")]
    MacOs,
    Linux,
    Other,
}

impl Os {
    pub fn key(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

/// A Linux distribution as `/etc/os-release` describes it. Kept open-ended: unknown IDs remain
/// useful in diagnostics instead of collapsing to a guessed desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Distro {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub like: Vec<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistroFamily {
    Ubuntu,
    Debian,
    Fedora,
    Arch,
    Other,
}

impl Distro {
    /// Parse the small, documented subset of `/etc/os-release` needed for display and provider
    /// selection. Quoted values, comments and blank lines follow the freedesktop format.
    pub fn parse(text: &str) -> Option<Self> {
        let mut id = String::new();
        let mut like = Vec::new();
        let mut name = String::new();
        let mut version = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') { continue; }
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim().trim_matches('"').trim_matches('\'').to_string();
            match key.trim() {
                "ID" => id = value.to_ascii_lowercase(),
                "ID_LIKE" => like = value.split_whitespace().map(str::to_ascii_lowercase).collect(),
                "NAME" => name = value,
                "VERSION_ID" => version = value,
                _ => {}
            }
        }
        if id.is_empty() { return None; }
        if name.is_empty() { name = id.clone(); }
        Some(Self { id, like, name, version })
    }

    /// The package family used by packaging and diagnostics. Ubuntu is checked before Debian so an
    /// `ID_LIKE="debian"` derivative does not lose its own identity.
    pub fn family(&self) -> DistroFamily {
        let matches = |id: &str| self.id == id || self.like.iter().any(|like| like == id);
        if matches("ubuntu") { DistroFamily::Ubuntu }
        else if matches("debian") { DistroFamily::Debian }
        else if matches("fedora") { DistroFamily::Fedora }
        else if matches("arch") { DistroFamily::Arch }
        else { DistroFamily::Other }
    }

    pub fn label(&self) -> String {
        if self.version.is_empty() || self.name.contains(&self.version) {
            self.name.clone()
        } else {
            format!("{} {}", self.name, self.version)
        }
    }
}

/// The OS, distribution, desktop and session detected for this process. `/etc/os-release` text is
/// supplied by the caller so this crate remains filesystem-free.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub os: Os,
    pub distro: Option<Distro>,
    pub desktop: Desktop,
    pub session: SessionType,
}

impl Environment {
    /// A compact human label such as `Ubuntu 24.04.1 LTS · GNOME · Wayland`.
    pub fn summary(&self) -> String {
        let os = match self.os {
            Os::MacOs => "macOS".to_string(),
            Os::Linux => self.distro.as_ref().map(Distro::label).unwrap_or_else(|| "Linux".into()),
            Os::Other => "Unknown OS".into(),
        };
        if self.os == Os::MacOs {
            return format!("{os} · {}", self.session.label());
        }
        format!("{os} · {} · {}", self.desktop.label(), self.session.label())
    }
}

impl SessionType {
    pub fn key(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Native => "native",
            Self::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wayland => "Wayland",
            Self::X11 => "X11",
            Self::Native => "Native",
            Self::Unknown => "Unknown session",
        }
    }
}

/// The desktop or compositor that owns the current session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Desktop {
    Gnome,
    Kde,
    Hyprland,
    Sway,
    #[serde(rename = "macos")]
    MacOs,
    Other,
}

impl Desktop {
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        detect_from(env)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Gnome => "gnome",
            Self::Kde => "kde",
            Self::Hyprland => "hyprland",
            Self::Sway => "sway",
            Self::MacOs => "macos",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gnome => "GNOME",
            Self::Kde => "KDE Plasma",
            Self::Hyprland => "Hyprland",
            Self::Sway => "Sway",
            Self::MacOs => "macOS",
            Self::Other => "Other desktop",
        }
    }

    /// Window and workspace commands are Hyprland's `hyprctl` syntax. Other desktops must not
    /// receive those rows; Sway uses a different command surface and is intentionally excluded.
    pub fn supports_hyprland_commands(self) -> bool {
        matches!(self, Self::Hyprland)
    }
}

/// Detect the full environment from the host. The caller supplies the `/etc/os-release` text on
/// Linux; macOS ignores it.
pub fn environment_detect(os_release: Option<&str>) -> Environment {
    #[cfg(target_os = "macos")]
    let macos = true;
    #[cfg(not(target_os = "macos"))]
    let macos = false;
    environment_from(os_release, |key| std::env::var(key).ok(), macos)
}

/// Pure environment detection used by tests and by clients that already know the session.
pub fn environment_from(
    os_release: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    macos: bool,
) -> Environment {
    if macos {
        return Environment { os: Os::MacOs, distro: None, desktop: Desktop::MacOs, session: SessionType::Native };
    }
    let distro = os_release.and_then(Distro::parse);
    let desktop = detect_from(&env);
    let session = session_from(&env);
    Environment { os: Os::Linux, distro, desktop, session }
}

fn session_from(env: impl Fn(&str) -> Option<String>) -> SessionType {
    match env("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase().as_str() {
        "wayland" => SessionType::Wayland,
        "x11" => SessionType::X11,
        _ if env("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()) => SessionType::Wayland,
        _ if env("DISPLAY").is_some_and(|value| !value.is_empty()) => SessionType::X11,
        _ => SessionType::Unknown,
    }
}

/// Detect the running desktop from the session environment.
pub fn detect() -> Desktop {
    #[cfg(target_os = "macos")]
    {
        return Desktop::MacOs;
    }
    #[cfg(not(target_os = "macos"))]
    {
        detect_from(|key| std::env::var(key).ok())
    }
}

/// Pure detection used by tests and by callers that already know the environment.
pub fn detect_from(env: impl Fn(&str) -> Option<String>) -> Desktop {
    if env("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|value| !value.is_empty()) {
        return Desktop::Hyprland;
    }
    if env("SWAYSOCK").is_some_and(|value| !value.is_empty()) {
        return Desktop::Sway;
    }
    ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "DESKTOP_SESSION", "GDMSESSION"]
        .into_iter()
        .filter_map(env)
        .map(|value| desktop_named(&value))
        .find(|desktop| *desktop != Desktop::Other)
        .unwrap_or(Desktop::Other)
}

pub fn desktop_named(name: &str) -> Desktop {
    let name = name.trim().to_ascii_lowercase();
    if name.contains("macos") || name.contains("darwin") {
        Desktop::MacOs
    } else if name.contains("hyprland") || name.split(':').any(|part| part.trim() == "omarchy") {
        Desktop::Hyprland
    } else if name.contains("sway") {
        Desktop::Sway
    } else if name.contains("kde") || name.contains("plasma") {
        Desktop::Kde
    } else if name.contains("gnome") || name.contains("unity") {
        Desktop::Gnome
    } else {
        Desktop::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| pairs.iter().find(|(name, _)| *name == key).map(|(_, value)| (*value).to_string())
    }

    #[test]
    fn hyprland_wins_over_other_session_markers() {
        assert_eq!(
            detect_from(env(&[("HYPRLAND_INSTANCE_SIGNATURE", "sig"), ("SWAYSOCK", "/run/sway"), ("XDG_CURRENT_DESKTOP", "GNOME")])),
            Desktop::Hyprland
        );
    }

    #[test]
    fn sway_is_detected_from_its_socket() {
        assert_eq!(detect_from(env(&[("SWAYSOCK", "/run/sway")])), Desktop::Sway);
    }

    #[test]
    fn plasma_and_gnome_are_detected_from_the_desktop_name() {
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "KDE")])), Desktop::Kde);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "plasma")])), Desktop::Kde);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "GNOME")])), Desktop::Gnome);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")])), Desktop::Gnome);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "Unity")])), Desktop::Gnome);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "KDE:Plasma")])), Desktop::Kde);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "Hyprland")])), Desktop::Hyprland);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "sway")])), Desktop::Sway);
    }

    #[test]
    fn empty_session_markers_fall_through() {
        assert_eq!(
            detect_from(env(&[("HYPRLAND_INSTANCE_SIGNATURE", ""), ("SWAYSOCK", ""), ("XDG_CURRENT_DESKTOP", "KDE")])),
            Desktop::Kde
        );
    }

    #[test]
    fn desktop_session_names_are_a_fallback_when_current_desktop_is_unset() {
        assert_eq!(detect_from(env(&[("DESKTOP_SESSION", "plasma")])), Desktop::Kde);
        assert_eq!(detect_from(env(&[("XDG_SESSION_DESKTOP", "gnome")])), Desktop::Gnome);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "custom"), ("XDG_SESSION_DESKTOP", "GNOME")])), Desktop::Gnome);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "Omarchy")])), Desktop::Hyprland);
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "KDE"), ("DESKTOP_SESSION", "gnome")])), Desktop::Kde);
        assert_eq!(
            detect_from(env(&[("XDG_CURRENT_DESKTOP", ""), ("GDMSESSION", "kde-plasma")])),
            Desktop::Kde
        );
    }

    #[test]
    fn unknown_desktops_are_other() {
        assert_eq!(detect_from(env(&[("XDG_CURRENT_DESKTOP", "Xfce")])), Desktop::Other);
        assert_eq!(detect_from(env(&[])), Desktop::Other);
    }

    #[test]
    fn only_hyprland_supports_hyprctl_commands() {
        assert!(Desktop::Hyprland.supports_hyprland_commands());
        for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Sway, Desktop::Other] {
            assert!(!desktop.supports_hyprland_commands(), "{desktop:?}");
        }
    }

    #[test]
    fn keys_are_stable() {
        assert_eq!(Desktop::Hyprland.key(), "hyprland");
        assert_eq!(Desktop::Kde.key(), "kde");
        assert_eq!(Desktop::Gnome.key(), "gnome");
        assert_eq!(Desktop::Sway.key(), "sway");
        assert_eq!(Desktop::Other.key(), "other");
    }

    #[test]
    fn os_release_parsing_keeps_distro_identity_and_version() {
        let ubuntu = Distro::parse("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n").unwrap();
        assert_eq!(ubuntu.id, "ubuntu");
        assert_eq!(ubuntu.family(), DistroFamily::Ubuntu);
        assert_eq!(ubuntu.label(), "Ubuntu 24.04");
        let arch = Distro::parse("NAME=\"Arch Linux\"\nID=arch\n").unwrap();
        assert_eq!(arch.family(), DistroFamily::Arch);
        assert_eq!(arch.label(), "Arch Linux");
        assert!(Distro::parse("NO_ID_HERE=1\n").is_none());
    }

    #[test]
    fn environment_detection_separates_os_distro_desktop_and_session() {
        let environment = environment_from(
            Some("NAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=41\n"),
            env(&[("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "KDE")]),
            false,
        );
        assert_eq!(environment.os, Os::Linux);
        assert_eq!(environment.distro.as_ref().unwrap().family(), DistroFamily::Fedora);
        assert_eq!(environment.desktop, Desktop::Kde);
        assert_eq!(environment.session, SessionType::Wayland);
        assert_eq!(environment.summary(), "Fedora Linux 41 · KDE Plasma · Wayland");
    }

    #[test]
    fn session_falls_back_to_display_markers() {
        assert_eq!(
            environment_from(None, env(&[("WAYLAND_DISPLAY", "wayland-0")]), false).session,
            SessionType::Wayland
        );
        assert_eq!(
            environment_from(None, env(&[("DISPLAY", ":0")]), false).session,
            SessionType::X11
        );
    }

    #[test]
    fn macos_environment_is_native_regardless_of_linux_markers() {
        let environment = environment_from(Some("ID=arch\n"), env(&[("XDG_CURRENT_DESKTOP", "GNOME")]), true);
        assert_eq!(environment.os, Os::MacOs);
        assert_eq!(environment.desktop, Desktop::MacOs);
        assert_eq!(environment.session, SessionType::Native);
        assert!(environment.distro.is_none());
        assert_eq!(environment.summary(), "macOS · Native");
    }
}
