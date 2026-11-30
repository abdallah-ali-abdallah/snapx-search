//! Native settings catalogs and launch targets.

use super::apps::{self, AppEntry};
use snapx_platform_api::{IntegrationPlan, SettingsSource};
use std::path::Path;

pub(crate) fn scan(plan: &IntegrationPlan) -> Vec<AppEntry> {
    match plan.settings {
        #[cfg(target_os = "macos")]
        Some(SettingsSource::MacOs) => super::macos_settings::scan(),
        Some(source @ (SettingsSource::Gnome | SettingsSource::Kde)) => {
            use super::integration::HostProbe;
            use snapx_platform_api::IntegrationProbe;
            let mut entries = apps::scan_settings();
            let kde_launcher = plan.kde_launcher.as_deref();
            entries.retain_mut(|entry| {
                if provider(entry) != Some(source) {
                    return false;
                }
                let args = argv(entry);
                let Some(program) = args.first() else {
                    return false;
                };
                if let Some(kde_launcher) = kde_launcher {
                    if ["kcmshell5", "kcmshell6"].contains(&program.as_str())
                        && program != kde_launcher
                    {
                        // A module from the other generation is usable only if the selected KDE
                        // shell enumerates it. JSON metadata can also use the Plasma 6 wrapper.
                        if !matches!(
                            (kde_launcher, program.as_str()),
                            ("systemsettings", "kcmshell6") | ("systemsettings5", "kcmshell5")
                        ) {
                            return false;
                        }
                        entry.exec = format!("{kde_launcher} {}", args[1..].join(" "));
                        return true;
                    }
                }
                HostProbe.command_exists(program)
            });
            if let Some(program) = kde_launcher.filter(|program| program.starts_with("kcmshell")) {
                super::kde_settings::merge(&mut entries, super::kde_settings::discover(program));
            }
            entries
        }
        _ => Vec::new(),
    }
}

pub fn is_macos_url(url: &str) -> bool {
    url.split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("x-apple.systempreferences"))
}

#[cfg(target_os = "macos")]
pub fn open_macos_url(url: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    let output = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .output()
        .context("opening System Settings through Launch Services")?;
    anyhow::ensure!(
        output.status.success(),
        "opening System Settings: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub(crate) fn argv(entry: &AppEntry) -> Vec<String> {
    apps::exec_argv_with(&entry.exec, &[])
}

#[cfg(target_os = "linux")]
pub fn launch(argv: &[String]) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::process::{Command, Stdio};
    let (program, arguments) = argv.split_first().context("missing settings launcher")?;
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("launching {program}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn provider(entry: &AppEntry) -> Option<SettingsSource> {
    let argv = argv(entry);
    let program = argv
        .first()
        .and_then(|value| Path::new(value).file_name())
        .and_then(|value| value.to_str());
    match program {
        Some("gnome-control-center") => return Some(SettingsSource::Gnome),
        Some("kcmshell5" | "kcmshell6" | "systemsettings" | "systemsettings5") => {
            return Some(SettingsSource::Kde)
        }
        _ => {}
    }
    let path = Path::new(&entry.path);
    if path.components().any(|part| {
        matches!(
            part.as_os_str().to_str(),
            Some("kservices5" | "kservices6" | "externalmodules")
        )
    }) || path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("kcm_"))
    {
        Some(SettingsSource::Kde)
    } else if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("gnome-"))
    {
        Some(SettingsSource::Gnome)
    } else {
        None
    }
}

#[cfg(test)]
fn provider_label(entry: &AppEntry) -> &'static str {
    provider(entry)
        .map(SettingsSource::label)
        .unwrap_or("Desktop settings")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(id: &str, path: &str, exec: &str) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: id.into(),
            generic: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            exec: exec.into(),
            icon: String::new(),
            path: path.into(),
            settings_topics: Vec::new(),
            terminal: false,
        }
    }

    #[test]
    fn provider_labels_follow_the_entry_location_and_command() {
        assert_eq!(
            provider_label(&panel(
                "display",
                "/usr/share/applications/gnome-display-panel.desktop",
                "gnome-control-center display"
            )),
            "GNOME Settings"
        );
        assert_eq!(
            provider_label(&panel(
                "kcm_test",
                "/usr/share/kservices6/kcm_test.desktop",
                "kcmshell6 kcm_test"
            )),
            "KDE System Settings"
        );
        assert_eq!(
            provider_label(&panel(
                "custom",
                "/usr/share/applications/custom.desktop",
                "custom-tool"
            )),
            "Desktop settings"
        );
    }

    #[test]
    fn rows_never_mix_gnome_and_kde_catalogs() {
        assert_eq!(
            provider(&panel(
                "display",
                "/usr/share/applications/gnome-display-panel.desktop",
                "gnome-control-center display"
            )),
            Some(SettingsSource::Gnome)
        );
        assert_eq!(
            provider(&panel(
                "kcm_test",
                "/usr/share/plasma/kcms/systemsettings/kcm_test.json",
                "kcmshell6 kcm_test"
            )),
            Some(SettingsSource::Kde)
        );
        assert_eq!(
            provider(&panel(
                "external",
                "/usr/share/plasma/systemsettings/externalmodules/x.desktop",
                "kcmshell6 x"
            )),
            Some(SettingsSource::Kde)
        );
        assert_eq!(
            provider(&panel(
                "custom",
                "/usr/share/applications/custom.desktop",
                "custom-tool"
            )),
            None
        );
    }
}
