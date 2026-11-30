//! Wayland compositor rules that keep the launcher an overlay instead of a tiled window.
//!
//! GNOME and KDE manage placement themselves. Hyprland and sway need an explicit float/center rule;
//! the rule is applied once per compositor instance and the same line is printed for persistence.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use snapx_platform_api::capabilities::{Availability, Capabilities};

#[cfg(test)]
use super::shortcut_setup::Desktop;

#[cfg(test)]
fn commands(desktop: Desktop, app_id: &str) -> Vec<Vec<String>> {
    match desktop {
        Desktop::Hyprland => vec![
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("float,class:^({app_id})$")],
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("center,class:^({app_id})$")],
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("size 1050 620,class:^({app_id})$")],
        ],
        Desktop::Sway => vec![vec![
            "swaymsg".into(),
            format!("for_window [app_id=\"{app_id}\"] floating enable, resize set 1050 620, move position center"),
        ]],
        _ => Vec::new(),
    }
}

/// Rules come from what the compositor actually exposes, not from a desktop-name guess.
pub fn commands_for_capabilities(caps: &Capabilities, app_id: &str) -> Vec<Vec<String>> {
    if caps.hyprctl == Availability::Available {
        vec![
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("float,class:^({app_id})$")],
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("center,class:^({app_id})$")],
            vec!["hyprctl".into(), "keyword".into(), "windowrulev2".into(), format!("size 1050 620,class:^({app_id})$")],
        ]
    } else if caps.swaymsg == Availability::Available {
        vec![vec![
            "swaymsg".into(),
            format!("for_window [app_id=\"{app_id}\"] floating enable, resize set 1050 620, move position center"),
        ]]
    } else {
        Vec::new()
    }
}

/// Apply the rules off the startup path. A missing compositor or a failed rule is not fatal.
pub fn apply_async() {
    std::thread::spawn(|| {
        let caps = super::shortcut_setup::capabilities();
        let marker = marker_path(&caps);
        let commands = commands_for_capabilities(&caps, super::APP_ID);
        if let Err(error) = apply_commands(&commands, &marker, run) {
            eprintln!("Snapx window rules: {error}");
        }
    });
}

fn marker_path(caps: &Capabilities) -> PathBuf {
    // User-owned state, not a world-writable /tmp path: the marker is only a once-per-session hint.
    let (backend, instance) = if caps.hyprctl == Availability::Available {
        ("hyprland", std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default())
    } else {
        ("sway", std::env::var("SWAYSOCK").unwrap_or_default())
    };
    let safe: String = instance.chars().map(|character| if character.is_ascii_alphanumeric() { character } else { '_' }).collect();
    snapx::paths::state().join("window-rules").join(format!("{backend}-{safe}.done"))
}

fn apply_commands(
    commands: &[Vec<String>],
    marker: &Path,
    mut run: impl FnMut(&[String]) -> Result<(), String>,
) -> Result<bool, String> {
    if commands.is_empty() || marker.is_file() {
        return Ok(false);
    }
    for arguments in commands {
        run(arguments)?;
    }
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::write(marker, b"applied\n").map_err(|error| format!("cannot record {}: {error}", marker.display()))?;
    Ok(true)
}

#[cfg(test)]
fn apply_with(
    desktop: Desktop,
    app_id: &str,
    marker: &Path,
    run: impl FnMut(&[String]) -> Result<(), String>,
) -> Result<bool, String> {
    apply_commands(&commands(desktop, app_id), marker, run)
}

fn run(arguments: &[String]) -> Result<(), String> {
    let Some((program, rest)) = arguments.split_first() else { return Err("empty window rule".into()) };
    let output = Command::new(program)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("{program} is unavailable: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed: {}", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const APP: &str = "org.snapxsearch.Snapx";

    #[test]
    fn hyprland_floats_centers_and_sizes_only_the_launcher() {
        let commands = commands(Desktop::Hyprland, APP);
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0][2], "windowrulev2");
        assert_eq!(commands[0][3], format!("float,class:^({APP})$"));
        assert_eq!(commands[1][3], format!("center,class:^({APP})$"));
        assert_eq!(commands[2][3], format!("size 1050 620,class:^({APP})$"));
    }

    #[test]
    fn sway_floats_and_centers_by_app_id() {
        let commands = commands(Desktop::Sway, APP);
        assert_eq!(commands.len(), 1);
        assert!(commands[0][1].contains(&format!("[app_id=\"{APP}\"]")));
        assert!(commands[0][1].contains("floating enable"));
        assert!(commands[0][1].contains("move position center"));
    }

    #[test]
    fn capability_probe_selects_the_compositor_rules() {
        let mut caps = Capabilities::default();
        caps.hyprctl = Availability::Available;
        assert_eq!(commands_for_capabilities(&caps, APP)[0][0], "hyprctl");
        caps.hyprctl = Availability::Unsupported;
        caps.swaymsg = Availability::Available;
        assert_eq!(commands_for_capabilities(&caps, APP)[0][0], "swaymsg");
        caps.swaymsg = Availability::Unsupported;
        assert!(commands_for_capabilities(&caps, APP).is_empty());
    }

    #[test]
    fn other_desktops_need_no_rules() {
        for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Other] {
            assert!(commands(desktop, APP).is_empty());
        }
    }

    #[test]
    fn a_marker_prevents_duplicate_rules_in_one_session() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("snapx/rules.done");
        let calls = Cell::new(0);
        let mut run = |_: &[String]| { calls.set(calls.get() + 1); Ok(()) };
        assert!(apply_with(Desktop::Hyprland, APP, &marker, &mut run).unwrap());
        assert_eq!(calls.get(), 3);
        assert!(!apply_with(Desktop::Hyprland, APP, &marker, &mut run).unwrap());
        assert_eq!(calls.get(), 3);
        assert!(marker.is_file());
    }

    #[test]
    fn a_failed_rule_does_not_record_success() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("rules.done");
        let mut run = |_: &[String]| Err("compositor refused".into());
        assert!(apply_with(Desktop::Hyprland, APP, &marker, &mut run).is_err());
        assert!(!marker.exists());
    }
}
