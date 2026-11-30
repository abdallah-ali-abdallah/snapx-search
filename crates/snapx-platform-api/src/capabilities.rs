//! Capability detection shared by the launcher and the desktop shell.
//!
//! Detection is pure: callers pass a probe, so tests never need a live D-Bus session.

use crate::platform::Desktop;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionType {
    Wayland,
    X11,
    Native,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unsupported,
    PermissionRequired,
    MissingDependency,
    Unknown,
}

/// One portable capability the UI may offer. The UI branches on this enum, never on a
/// desktop name or on the presence of a Linux-specific tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    PanelActivation,
    GlobalShortcut,
    ClipboardCapture,
    ClipboardWrite,
    AppCatalog,
    AppLaunch,
    OpenPath,
    RevealPath,
    Tray,
    Notifications,
    Autostart,
    LoginItem,
    SessionLock,
    SessionLogout,
    SystemPower,
    WindowControl,
    ProcessControl,
    FileWatch,
    PowerState,
    Maps,
    MediaPreview,
    Ocr,
    FaceIndex,
    Agent,
    Container,
    PackageInstall,
}

impl Feature {
    pub fn key(self) -> &'static str {
        match self {
            Self::PanelActivation => "panel_activation",
            Self::GlobalShortcut => "global_shortcut",
            Self::ClipboardCapture => "clipboard_capture",
            Self::ClipboardWrite => "clipboard_write",
            Self::AppCatalog => "app_catalog",
            Self::AppLaunch => "app_launch",
            Self::OpenPath => "open_path",
            Self::RevealPath => "reveal_path",
            Self::Tray => "tray",
            Self::Notifications => "notifications",
            Self::Autostart => "autostart",
            Self::LoginItem => "login_item",
            Self::SessionLock => "session_lock",
            Self::SessionLogout => "session_logout",
            Self::SystemPower => "system_power",
            Self::WindowControl => "window_control",
            Self::ProcessControl => "process_control",
            Self::FileWatch => "file_watch",
            Self::PowerState => "power_state",
            Self::Maps => "maps",
            Self::MediaPreview => "media_preview",
            Self::Ocr => "ocr",
            Self::FaceIndex => "face_index",
            Self::Agent => "agent",
            Self::Container => "container",
            Self::PackageInstall => "package_install",
        }
    }
}

/// State of one feature plus the provider that supplies it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityState {
    pub availability: Availability,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CapabilityState {
    pub fn new(availability: Availability, provider: impl Into<String>) -> Self {
        Self {
            availability,
            provider: provider.into(),
            reason: None,
        }
    }

    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub session: SessionType,
    pub desktop: Desktop,
    pub global_shortcuts_portal: Availability,
    pub clipboard_data_control: Availability,
    pub status_notifier_host: Availability,
    pub hyprctl: Availability,
    pub swaymsg: Availability,
    pub power_profiles: Availability,
    /// The portable semantic map. Legacy fields above remain for older Linux callers.
    #[serde(default)]
    pub features: BTreeMap<Feature, CapabilityState>,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            session: SessionType::Unknown,
            desktop: Desktop::Other,
            global_shortcuts_portal: Availability::Unknown,
            clipboard_data_control: Availability::Unknown,
            status_notifier_host: Availability::Unknown,
            hyprctl: Availability::Unknown,
            swaymsg: Availability::Unknown,
            power_profiles: Availability::Unknown,
            features: BTreeMap::new(),
        }
    }
}

/// The small set of probes detection needs. Real implementations live in the platform layer.
pub trait Probe {
    fn env(&self, key: &str) -> Option<String>;
    fn portal_interface(&self, interface: &str) -> bool;
    fn bus_name_owner(&self, name: &str) -> bool;
    fn tool(&self, name: &str) -> bool;
    fn clipboard_data_control(&self) -> Option<bool>;
    /// The platform the probe represents. Defaults to Linux so pure tests can keep
    /// simulating a Linux session on a macOS host; the live GTK probe overrides it.
    fn host_os(&self) -> Option<&'static str> { None }
}

pub fn detect(probe: &impl Probe) -> Capabilities {
    detect_for(probe, probe.host_os() == Some("macos"))
}

pub fn detect_for(probe: &impl Probe, macos: bool) -> Capabilities {
    let session = if macos {
        SessionType::Native
    } else {
        match probe.env("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase().as_str() {
            "wayland" => SessionType::Wayland,
            "x11" => SessionType::X11,
            _ => SessionType::Unknown,
        }
    };
    let desktop = if macos { Desktop::MacOs } else { Desktop::from_env(|key| probe.env(key)) };
    // Never touch the Linux session bus/tool probes on macOS: the live GTK probe's
    // portal methods are blocking D-Bus calls, and none of them can be available.
    let (portal, data_control, status_notifier_host, hyprctl, swaymsg, power_profiles) = if macos {
        (false, None, Availability::Unsupported, Availability::Unsupported, Availability::Unsupported, Availability::Unknown)
    } else {
        let portal = probe.portal_interface("org.freedesktop.portal.GlobalShortcuts");
        let data_control = probe.clipboard_data_control();
        let status = if probe.bus_name_owner("org.kde.StatusNotifierWatcher") {
            Availability::Available
        } else {
            Availability::Unsupported
        };
        let hyprctl = if probe.tool("hyprctl") && desktop == Desktop::Hyprland {
            Availability::Available
        } else {
            Availability::Unsupported
        };
        let swaymsg = if probe.tool("swaymsg") && desktop == Desktop::Sway {
            Availability::Available
        } else {
            Availability::Unsupported
        };
        let power = if probe.tool("powerprofilesctl") { Availability::Available } else { Availability::Unknown };
        (portal, data_control, status, hyprctl, swaymsg, power)
    };
    let global_shortcuts_portal = if macos {
        Availability::Unsupported
    } else if portal {
        Availability::Available
    } else if session == SessionType::Wayland {
        Availability::Unsupported
    } else {
        Availability::Unknown
    };
    let clipboard_data_control = data_control
        .map(|available| if available { Availability::Available } else { Availability::Unsupported })
        .unwrap_or(Availability::Unknown);
    let shortcut = shortcut_backend_for(desktop, session, global_shortcuts_portal, hyprctl, swaymsg);
    let mut features = BTreeMap::new();
    features.insert(
        Feature::GlobalShortcut,
        CapabilityState::new(
            if shortcut == ShortcutBackend::Manual { Availability::Unsupported } else { Availability::Available },
            shortcut_provider(shortcut),
        ),
    );
    features.insert(
        Feature::PanelActivation,
        CapabilityState::new(
            if shortcut == ShortcutBackend::Manual { Availability::Unsupported } else { Availability::Available },
            "shortcut",
        ),
    );
    features.insert(
        Feature::ClipboardCapture,
        CapabilityState::new(clipboard_data_control, "clipboard-data-control"),
    );
    features.insert(
        Feature::ClipboardWrite,
        CapabilityState::new(Availability::Available, "desktop-clipboard"),
    );
    features.insert(
        Feature::AppCatalog,
        CapabilityState::new(Availability::Available, "desktop-entry"),
    );
    features.insert(
        Feature::AppLaunch,
        CapabilityState::new(Availability::Available, "desktop-entry"),
    );
    features.insert(
        Feature::OpenPath,
        CapabilityState::new(Availability::Available, "desktop-opener"),
    );
    features.insert(
        Feature::RevealPath,
        CapabilityState::new(Availability::Unknown, "file-manager"),
    );
    features.insert(
        Feature::Tray,
        CapabilityState::new(status_notifier_host, "status-notifier"),
    );
    features.insert(
        Feature::Notifications,
        CapabilityState::new(Availability::Unknown, "notification-service"),
    );
    features.insert(
        Feature::FileWatch,
        CapabilityState::new(Availability::Available, if std::env::consts::OS == "linux" { "inotify" } else { "native-watch" }),
    );
    features.insert(
        Feature::PowerState,
        CapabilityState::new(power_profiles, "power-profiles-daemon"),
    );
    features.insert(
        Feature::SessionLock,
        CapabilityState::new(tool_state(probe, "loginctl"), "logind"),
    );
    features.insert(
        Feature::SessionLogout,
        CapabilityState::new(tool_state(probe, "loginctl"), "logind"),
    );
    features.insert(
        Feature::SystemPower,
        CapabilityState::new(tool_state(probe, "systemctl"), "systemd"),
    );
    features.insert(
        Feature::WindowControl,
        CapabilityState::new(hyprctl, "hyprctl"),
    );
    features.insert(
        Feature::ProcessControl,
        CapabilityState::new(Availability::Available, "native-process"),
    );
    features.insert(
        Feature::Maps,
        CapabilityState::new(Availability::Unsupported, "libshumate")
            .reason("Offline maps are not packaged for this build"),
    );
    features.insert(
        Feature::MediaPreview,
        CapabilityState::new(Availability::Unknown, "gdk-pixbuf"),
    );
    features.insert(
        Feature::Ocr,
        CapabilityState::new(Availability::Unknown, "ocr-provider"),
    );
    features.insert(
        Feature::FaceIndex,
        CapabilityState::new(Availability::Unknown, "face-index"),
    );
    features.insert(
        Feature::Agent,
        CapabilityState::new(Availability::Unknown, "agent"),
    );
    features.insert(
        Feature::Container,
        CapabilityState::new(Availability::Unknown, "docker-or-podman"),
    );
    features.insert(
        Feature::PackageInstall,
        CapabilityState::new(Availability::Unknown, "package-manager"),
    );
    features.insert(
        Feature::Autostart,
        CapabilityState::new(Availability::Unknown, "xdg-autostart"),
    );
    features.insert(
        Feature::LoginItem,
        CapabilityState::new(Availability::Unknown, "login-item"),
    );
    if macos {
        // Do not advertise Linux providers on macOS. Each entry is replaced as its native
        // adapter lands; absent entries would make the UI guess.
        let unavailable = |provider: &'static str, reason: &'static str| {
            CapabilityState::new(Availability::Unsupported, provider).reason(reason)
        };
        features.insert(Feature::PanelActivation, CapabilityState::new(Availability::Available, "appkit"));
        features.insert(Feature::GlobalShortcut, CapabilityState::new(Availability::Available, "carbon"));
        features.insert(Feature::ClipboardCapture, unavailable("nspasteboard", "native clipboard capture is not implemented yet"));
        features.insert(Feature::ClipboardWrite, CapabilityState::new(Availability::Available, "gtk-clipboard"));
        features.insert(Feature::AppCatalog, CapabilityState::new(Availability::Available, "launch-services"));
        features.insert(Feature::AppLaunch, CapabilityState::new(Availability::Available, "launch-services"));
        features.insert(Feature::OpenPath, CapabilityState::new(Availability::Available, "launch-services"));
        features.insert(Feature::RevealPath, CapabilityState::new(Availability::Available, "finder"));
        features.insert(Feature::Tray, CapabilityState::new(Availability::Available, "nsstatusitem"));
        features.insert(Feature::Notifications, CapabilityState::new(Availability::PermissionRequired, "user-notifications"));
        features.insert(Feature::Autostart, CapabilityState::new(Availability::Available, "smappservice"));
        features.insert(Feature::LoginItem, CapabilityState::new(Availability::Available, "smappservice"));
        features.insert(Feature::SessionLock, unavailable("macos-session", "lock is not implemented yet"));
        features.insert(Feature::SessionLogout, unavailable("macos-session", "logout is not implemented yet"));
        features.insert(Feature::SystemPower, unavailable("macos-session", "power actions are not implemented yet"));
        features.insert(Feature::WindowControl, unavailable("macos-windows", "window control is not implemented yet"));
        features.insert(Feature::ProcessControl, unavailable("proc-pidinfo", "process identity is not implemented yet"));
        features.insert(Feature::FileWatch, CapabilityState::new(Availability::Available, "fsevents"));
        features.insert(Feature::PowerState, CapabilityState::new(Availability::Available, "pmset"));
        features.insert(Feature::Agent, unavailable("omarchy", "Omarchy is Linux-only"));
        features.insert(Feature::PackageInstall, unavailable("package-manager", "no macOS package provider yet"));
    }
    Capabilities {
        session,
        desktop,
        global_shortcuts_portal,
        clipboard_data_control,
        status_notifier_host,
        hyprctl,
        swaymsg,
        power_profiles,
        features,
    }
}

fn tool_state(probe: &impl Probe, tool: &str) -> Availability {
    if probe.tool(tool) {
        Availability::Available
    } else {
        Availability::Unknown
    }
}

fn shortcut_provider(backend: ShortcutBackend) -> &'static str {
    match backend {
        ShortcutBackend::Portal => "org.freedesktop.portal.GlobalShortcuts",
        ShortcutBackend::GnomeGsettings => "gsettings",
        ShortcutBackend::HyprlandBind => "hyprctl",
        ShortcutBackend::SwayBind => "swaymsg",
        ShortcutBackend::Manual => "manual",
    }
}

fn shortcut_backend_for(
    desktop: Desktop,
    session: SessionType,
    portal: Availability,
    hyprctl: Availability,
    swaymsg: Availability,
) -> ShortcutBackend {
    if portal == Availability::Available {
        return ShortcutBackend::Portal;
    }
    match desktop {
        Desktop::Gnome if session == SessionType::Wayland => ShortcutBackend::GnomeGsettings,
        Desktop::Hyprland if hyprctl == Availability::Available => ShortcutBackend::HyprlandBind,
        Desktop::Sway if swaymsg == Availability::Available => ShortcutBackend::SwayBind,
        _ => ShortcutBackend::Manual,
    }
}

/// A launcher action triggered by a global shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    Panel,
    Clipboard,
}

/// One shortcut press, including the portal's activation token when the session provides it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationEvent {
    pub target: Activation,
    pub token: Option<String>,
    pub timestamp: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutBackend {
    Portal,
    GnomeGsettings,
    HyprlandBind,
    SwayBind,
    Manual,
}

/// Choose the first backend the session actually supports, not merely one its desktop name implies.
pub fn shortcut_backend(capabilities: &Capabilities) -> ShortcutBackend {
    shortcut_backend_for(
        capabilities.desktop,
        capabilities.session,
        capabilities.global_shortcuts_portal,
        capabilities.hyprctl,
        capabilities.swaymsg,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        env: Vec<(&'static str, &'static str)>,
        portal: bool,
        sni: bool,
        tools: Vec<&'static str>,
        data_control: Option<bool>,
    }
    impl Probe for Fake {
        fn env(&self, key: &str) -> Option<String> {
            self.env.iter().find(|(name, _)| *name == key).map(|(_, value)| (*value).to_string())
        }
        fn portal_interface(&self, _interface: &str) -> bool {
            self.portal
        }
        fn bus_name_owner(&self, _name: &str) -> bool {
            self.sni
        }
        fn tool(&self, name: &str) -> bool {
            self.tools.contains(&name)
        }
        fn clipboard_data_control(&self) -> Option<bool> {
            self.data_control
        }
    }

    fn with_env(env: Vec<(&'static str, &'static str)>, portal: bool, tools: Vec<&'static str>) -> Fake {
        Fake { env, portal, tools, ..Default::default() }
    }

    #[test]
    fn detects_wayland_portal_and_clipboard_capabilities() {
        let caps = detect(&Fake {
            env: vec![("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "GNOME")],
            portal: true,
            sni: true,
            tools: vec!["powerprofilesctl"],
            data_control: Some(false),
        });
        assert_eq!(caps.session, SessionType::Wayland);
        assert_eq!(caps.desktop, Desktop::Gnome);
        assert_eq!(caps.global_shortcuts_portal, Availability::Available);
        assert_eq!(caps.clipboard_data_control, Availability::Unsupported);
        assert_eq!(caps.status_notifier_host, Availability::Available);
    }

    #[test]
    fn chooses_capability_backend_not_desktop_name() {
        let gnome_with_portal = detect(&with_env(vec![("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "GNOME")], true, vec![]));
        assert_eq!(shortcut_backend(&gnome_with_portal), ShortcutBackend::Portal);
        let gnome_without = detect(&with_env(vec![("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "GNOME")], false, vec![]));
        assert_eq!(shortcut_backend(&gnome_without), ShortcutBackend::GnomeGsettings);
        let hypr = detect(&with_env(vec![("HYPRLAND_INSTANCE_SIGNATURE", "sig")], false, vec!["hyprctl"]));
        assert_eq!(shortcut_backend(&hypr), ShortcutBackend::HyprlandBind);
        let sway = detect(&with_env(vec![("SWAYSOCK", "/run/sway")], false, vec!["swaymsg"]));
        assert_eq!(shortcut_backend(&sway), ShortcutBackend::SwayBind);
        let kde = detect(&with_env(vec![("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "KDE")], false, vec![]));
        assert_eq!(shortcut_backend(&kde), ShortcutBackend::Manual);
    }

    #[test]
    fn semantic_feature_map_is_populated_independently_of_legacy_fields() {
        let caps = detect(&with_env(
            vec![("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "GNOME")],
            true,
            vec!["loginctl", "systemctl"],
        ));
        assert_eq!(
            caps.features[&Feature::GlobalShortcut].availability,
            Availability::Available
        );
        assert_eq!(
            caps.features[&Feature::GlobalShortcut].provider,
            "org.freedesktop.portal.GlobalShortcuts"
        );
        assert_eq!(
            caps.features[&Feature::SessionLock].availability,
            Availability::Available
        );
        assert_eq!(
            caps.features[&Feature::Maps].availability,
            Availability::Unsupported
        );
        assert!(caps.features[&Feature::Maps].reason.is_some());
        assert_eq!(
            caps.features[&Feature::Tray].availability,
            Availability::Unsupported
        );
    }

    #[test]
    fn x11_without_a_portal_is_not_a_wayland_fallback() {
        let caps = detect(&with_env(vec![("XDG_SESSION_TYPE", "x11"), ("XDG_CURRENT_DESKTOP", "GNOME")], false, vec![]));
        assert_eq!(shortcut_backend(&caps), ShortcutBackend::Manual);
    }

    #[test]
    fn macos_does_not_advertise_linux_providers() {
        let caps = detect_for(&Fake::default(), true);
        assert_eq!(caps.session, SessionType::Native);
        assert_eq!(caps.desktop, Desktop::MacOs);
        assert_eq!(caps.features[&Feature::FileWatch].provider, "fsevents");
        assert_eq!(caps.features[&Feature::GlobalShortcut].availability, Availability::Available);
        assert_eq!(caps.features[&Feature::GlobalShortcut].provider, "carbon");
        assert_eq!(caps.features[&Feature::Tray].availability, Availability::Available);
        assert_eq!(caps.features[&Feature::LoginItem].availability, Availability::Available);
        assert_eq!(caps.features[&Feature::AppCatalog].availability, Availability::Available);
        assert_eq!(caps.features[&Feature::AppLaunch].availability, Availability::Available);
        assert_eq!(caps.features[&Feature::ProcessControl].availability, Availability::Unsupported);
    }
}
