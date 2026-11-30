//! Resolve the desktop integration providers from a detected environment.
//!
//! Detection here is intentionally conservative: a provider is selected only when the desktop and
//! the provider's launcher are both present. Unknown or partial sessions keep application search
//! and simply omit settings/action providers instead of offering commands that cannot run.

use crate::platform::{Desktop, Environment, Os};
use serde::{Deserialize, Serialize};

/// Where the launcher reads installed applications from. The OS alone selects this source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSource {
    MacBundles,
    XdgDesktopEntries,
}

impl AppSource {
    pub fn key(self) -> &'static str {
        match self {
            Self::MacBundles => "mac_bundles",
            Self::XdgDesktopEntries => "xdg_desktop_entries",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MacBundles => "Application bundles",
            Self::XdgDesktopEntries => "Desktop entries",
        }
    }
}

/// The native settings catalog selected for the current desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSource {
    Gnome,
    Kde,
    Omarchy,
    #[serde(rename = "macos")]
    MacOs,
}

impl SettingsSource {
    pub fn key(self) -> &'static str {
        match self {
            Self::Gnome => "gnome",
            Self::Kde => "kde",
            Self::Omarchy => "omarchy",
            Self::MacOs => "macos",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gnome => "GNOME Settings",
            Self::Kde => "KDE System Settings",
            Self::Omarchy => "Omarchy menu",
            Self::MacOs => "System Settings",
        }
    }
}

/// The native desktop-action provider selected for the current desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    OmarchyMenu,
}

impl ActionSource {
    pub fn key(self) -> &'static str {
        match self {
            Self::OmarchyMenu => "omarchy_menu",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OmarchyMenu => "Omarchy menu",
        }
    }
}

/// The small set of host facts provider selection needs. Implemented by the live launcher with
/// filesystem/PATH probes and by tests with deterministic fakes.
pub trait IntegrationProbe {
    fn command_exists(&self, name: &str) -> bool;
    fn omarchy_menu(&self) -> bool;
    fn omarchy_agent(&self) -> bool;
}

/// Resolved providers plus the environment that selected them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationPlan {
    pub environment: Environment,
    pub apps: AppSource,
    pub settings: Option<SettingsSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kde_launcher: Option<String>,
    pub actions: Option<ActionSource>,
    pub agent: bool,
}

impl IntegrationPlan {
    pub fn summary(&self) -> String {
        self.environment.summary()
    }

    pub fn applications_label(&self) -> &'static str {
        self.apps.label()
    }

    pub fn settings_label(&self) -> &'static str {
        self.settings.map(SettingsSource::label).unwrap_or("Not available on this desktop")
    }

    pub fn actions_label(&self) -> &'static str {
        self.actions.map(ActionSource::label).unwrap_or("Not available on this desktop")
    }

    pub fn agent_label(&self) -> &'static str {
        if self.agent { "Omarchy agent" } else { "Not available on this desktop" }
    }
}

/// Select providers from the detected environment. No provider is inferred from a distribution
/// name: Ubuntu can run GNOME, KDE or another desktop, and Arch can run Omarchy or a plain session.
pub fn resolve(environment: Environment, probe: &impl IntegrationProbe) -> IntegrationPlan {
    resolve_with_kde_version(environment, probe, None)
}

pub fn resolve_with_kde_version(
    environment: Environment,
    probe: &impl IntegrationProbe,
    kde_version: Option<&str>,
) -> IntegrationPlan {
    let apps = if environment.os == Os::MacOs {
        AppSource::MacBundles
    } else {
        AppSource::XdgDesktopEntries
    };
    if environment.os == Os::MacOs {
        return IntegrationPlan {
            environment,
            apps,
            settings: Some(SettingsSource::MacOs),
            kde_launcher: None,
            actions: None,
            agent: false,
        };
    }
    let omarchy = environment.desktop == Desktop::Hyprland && probe.omarchy_menu();
    let kde_launcher = if environment.os == Os::Linux && environment.desktop == Desktop::Kde {
        let launchers: &[&str] = match kde_version {
            Some("5") => &["kcmshell5", "systemsettings5", "systemsettings"],
            Some("6") => &["kcmshell6", "systemsettings"],
            _ => &["kcmshell6", "kcmshell5", "systemsettings", "systemsettings5"],
        };
        launchers.iter().find(|name| probe.command_exists(name)).map(|name| (*name).into())
    } else {
        None
    };
    let settings = if omarchy {
        Some(SettingsSource::Omarchy)
    } else {
        match environment.desktop {
            Desktop::Gnome if probe.command_exists("gnome-control-center") => Some(SettingsSource::Gnome),
            Desktop::Kde if kde_launcher.is_some() => Some(SettingsSource::Kde),
            _ => None,
        }
    };
    let actions = omarchy.then_some(ActionSource::OmarchyMenu);
    let agent = omarchy && probe.omarchy_agent();
    IntegrationPlan { environment, apps, settings, kde_launcher, actions, agent }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::SessionType;

    struct Fake {
        commands: Vec<&'static str>,
        omarchy_menu: bool,
        omarchy_agent: bool,
    }
    impl IntegrationProbe for Fake {
        fn command_exists(&self, name: &str) -> bool { self.commands.contains(&name) }
        fn omarchy_menu(&self) -> bool { self.omarchy_menu }
        fn omarchy_agent(&self) -> bool { self.omarchy_agent }
    }
    fn probe(commands: &[&'static str], omarchy_menu: bool) -> Fake {
        Fake { commands: commands.to_vec(), omarchy_menu, omarchy_agent: omarchy_menu }
    }
    fn environment(desktop: Desktop, os: Os) -> Environment {
        Environment { os, distro: None, desktop, session: SessionType::Wayland }
    }

    #[test]
    fn gnome_selects_panels_only_when_the_settings_shell_exists() {
        let plan = resolve(environment(Desktop::Gnome, Os::Linux), &probe(&["gnome-control-center"], false));
        assert_eq!(plan.apps, AppSource::XdgDesktopEntries);
        assert_eq!(plan.settings, Some(SettingsSource::Gnome));
        assert_eq!(plan.actions, None);
        assert_eq!(resolve(environment(Desktop::Gnome, Os::Linux), &probe(&[], false)).settings, None);
    }

    #[test]
    fn kde_accepts_either_kcmshell_generation() {
        assert_eq!(resolve(environment(Desktop::Kde, Os::Linux), &probe(&["kcmshell6"], false)).settings, Some(SettingsSource::Kde));
        assert_eq!(resolve(environment(Desktop::Kde, Os::Linux), &probe(&["kcmshell5"], false)).settings, Some(SettingsSource::Kde));
        assert_eq!(resolve(environment(Desktop::Kde, Os::Linux), &probe(&[], false)).settings, None);
    }

    #[test]
    fn omarchy_requires_hyprland_and_a_menu() {
        let hypr = environment(Desktop::Hyprland, Os::Linux);
        let plan = resolve(hypr.clone(), &probe(&[], true));
        assert_eq!(plan.settings, Some(SettingsSource::Omarchy));
        assert_eq!(plan.actions, Some(ActionSource::OmarchyMenu));
        assert!(plan.agent);
        assert_eq!(resolve(hypr, &probe(&[], false)).settings, None);
        assert_eq!(resolve(environment(Desktop::Gnome, Os::Linux), &probe(&[], true)).actions, None);
    }

    #[test]
    fn unknown_desktops_keep_application_search_and_omit_native_providers() {
        let plan = resolve(environment(Desktop::Other, Os::Linux), &probe(&["gnome-control-center", "kcmshell6"], true));
        assert_eq!(plan.apps, AppSource::XdgDesktopEntries);
        assert_eq!(plan.settings, None);
        assert_eq!(plan.actions, None);
        assert!(!plan.agent);
    }

    #[test]
    fn macos_uses_bundles_and_system_settings_without_linux_providers() {
        let plan = resolve(environment(Desktop::MacOs, Os::MacOs), &probe(&["gnome-control-center"], true));
        assert_eq!(plan.apps, AppSource::MacBundles);
        assert_eq!(plan.settings, Some(SettingsSource::MacOs));
        assert_eq!(plan.settings.map(SettingsSource::key), Some("macos"));
        assert_eq!(plan.settings.map(SettingsSource::label), Some("System Settings"));
        assert_eq!(plan.actions, None);
        assert!(!plan.agent);
    }
}
