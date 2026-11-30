use anyhow::{bail, Context, Result};
use std::process::{Command, Stdio};

use crate::quick::platform::{self, Desktop};

/// The command behind a known system id, generated the same way `system::parse` names them.
fn system_command(id: &str) -> Option<String> {
    system_command_for(id, platform::detect())
}

fn system_command_for(id: &str, desktop: Desktop) -> Option<String> {
    let fixed = match id {
        "lock" => "loginctl lock-session",
        "sleep" => "systemctl suspend",
        "logout" => "loginctl terminate-session $XDG_SESSION_ID",
        "restart" => "systemctl reboot",
        "shutdown" => "systemctl poweroff",
        "window_left" if desktop.supports_hyprland_commands() => "hyprctl dispatch movewindow l",
        "window_right" if desktop.supports_hyprland_commands() => "hyprctl dispatch movewindow r",
        "window_up" if desktop.supports_hyprland_commands() => "hyprctl dispatch movewindow u",
        "window_down" if desktop.supports_hyprland_commands() => "hyprctl dispatch movewindow d",
        "maximize" if desktop.supports_hyprland_commands() => "hyprctl dispatch fullscreen 1",
        "float" if desktop.supports_hyprland_commands() => "hyprctl dispatch togglefloating",
        "close_window" if desktop.supports_hyprland_commands() => "hyprctl dispatch killactive",
        _ => return dynamic_system_command(id, desktop),
    };
    Some(fixed.to_string())
}

/// `workspace_N` and `move_workspace_N`, 1 through 10.
fn dynamic_system_command(id: &str, desktop: Desktop) -> Option<String> {
    if !desktop.supports_hyprland_commands() {
        return None;
    }
    for (prefix, dispatch) in [
        ("workspace_", "workspace"),
        ("move_workspace_", "movetoworkspace"),
    ] {
        let Some(number) = id.strip_prefix(prefix) else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let index: u32 = number.parse().ok()?;
        if !(1..=10).contains(&index) {
            return None;
        }
        return Some(format!("hyprctl dispatch {dispatch} {index}"));
    }
    None
}

/// Run a system command as an argv list, expanding `$NAME` tokens from the environment. No shell.
pub(super) fn run_system(id: &str) -> Result<()> {
    let command = system_command(id).with_context(|| format!("no system command {id}"))?;
    let mut argv: Vec<String> = Vec::new();
    for token in command.split_whitespace() {
        if let Some(name) = token.strip_prefix('$') {
            let value = std::env::var(name).with_context(|| format!("{name} is not set"))?;
            if value.is_empty() {
                bail!("{name} is not set");
            }
            argv.push(value);
        } else {
            argv.push(token.to_string());
        }
    }
    let Some((program, arguments)) = argv.split_first() else {
        bail!("system command {id} is empty");
    };
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {program}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyprland_commands_are_not_offered_elsewhere() {
        for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Sway, Desktop::Other] {
            for id in [
                "window_left",
                "window_right",
                "window_up",
                "window_down",
                "maximize",
                "float",
                "close_window",
                "workspace_1",
                "move_workspace_1",
            ] {
                assert!(
                    system_command_for(id, desktop).is_none(),
                    "{id} must not be offered on {desktop:?}"
                );
            }
        }
        for id in ["window_left", "workspace_1", "move_workspace_1"] {
            assert!(system_command_for(id, Desktop::Hyprland).is_some(), "{id}");
        }
    }

    #[test]
    fn session_commands_are_available_on_every_desktop() {
        for desktop in [
            Desktop::Gnome,
            Desktop::Kde,
            Desktop::Hyprland,
            Desktop::Sway,
            Desktop::Other,
        ] {
            for id in ["lock", "sleep", "logout", "restart", "shutdown"] {
                assert!(
                    system_command_for(id, desktop).is_some(),
                    "{id} must work on {desktop:?}"
                );
            }
        }
    }

    #[test]
    fn unknown_and_out_of_range_ids_are_rejected() {
        assert!(system_command_for("unknown", Desktop::Hyprland).is_none());
        assert!(system_command_for("workspace_0", Desktop::Hyprland).is_none());
        assert!(system_command_for("workspace_11", Desktop::Hyprland).is_none());
        assert!(system_command_for("move_workspace_0", Desktop::Hyprland).is_none());
    }
}
