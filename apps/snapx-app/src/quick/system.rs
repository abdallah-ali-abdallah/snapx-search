//! Whole-query launcher commands: lock, sleep, logout, restart, shutdown,
//! Hyprland window actions and workspace switching.

use super::platform::{detect, Desktop};

/// One runnable system/window command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemCommand {
    pub id: String,
    pub title: String,
    pub command: String,
    pub dangerous: bool,
}

/// GUI confirmation text for actions that end a session or close a window.
pub fn confirmation(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match id {
        "logout" => Some(("Log out?", "End this session? Unsaved work may be lost.", "Log out")),
        "restart" => Some(("Restart?", "Restart the computer? Unsaved work may be lost.", "Restart")),
        "shutdown" => Some(("Shut down?", "Shut down the computer? Unsaved work may be lost.", "Shut down")),
        "close_window" => Some(("Close window?", "Close the window focused before Snapx opened?", "Close window")),
        _ => None,
    }
}

fn mk_command(id: &str, title: &str, command: &str, dangerous: bool) -> SystemCommand {
    SystemCommand {
        id: id.to_string(),
        title: title.to_string(),
        command: command.to_string(),
        dangerous,
    }
}

fn is_window_command(query: &str) -> bool {
    matches!(
        query,
        "window left"
            | "window right"
            | "window up"
            | "window down"
            | "maximize"
            | "fullscreen"
            | "float"
            | "close window"
    )
}

fn fixed(query: &str, desktop: Desktop) -> Option<SystemCommand> {
    if !desktop.supports_hyprland_commands() && is_window_command(query) {
        return None;
    }
    let command = match query {
        "lock" | "lock screen" => mk_command("lock", "Lock", "loginctl lock-session", false),
        "sleep" | "suspend" => mk_command("sleep", "Sleep", "systemctl suspend", false),
        "logout" | "log out" => mk_command(
            "logout",
            "Log out",
            "loginctl terminate-session $XDG_SESSION_ID",
            true,
        ),
        "restart" | "reboot" => mk_command("restart", "Restart", "systemctl reboot", true),
        "shutdown" | "shut down" | "power off" => {
            mk_command("shutdown", "Shut down", "systemctl poweroff", true)
        }
        "window left" => mk_command(
            "window_left",
            "Window left",
            "hyprctl dispatch movewindow l",
            false,
        ),
        "window right" => mk_command(
            "window_right",
            "Window right",
            "hyprctl dispatch movewindow r",
            false,
        ),
        "window up" => mk_command(
            "window_up",
            "Window up",
            "hyprctl dispatch movewindow u",
            false,
        ),
        "window down" => mk_command(
            "window_down",
            "Window down",
            "hyprctl dispatch movewindow d",
            false,
        ),
        "maximize" | "fullscreen" => mk_command(
            "maximize",
            "Maximize",
            "hyprctl dispatch fullscreen 1",
            false,
        ),
        "float" => mk_command(
            "float",
            "Toggle floating",
            "hyprctl dispatch togglefloating",
            false,
        ),
        "close window" => mk_command(
            "close_window",
            "Close window",
            "hyprctl dispatch killactive",
            true,
        ),
        _ => return None,
    };
    Some(command)
}

fn workspace(number: &str, id: &str, title: &str, dispatch: &str) -> Option<SystemCommand> {
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index: u32 = number.parse().ok()?;
    if !(1..=10).contains(&index) {
        return None;
    }
    Some(mk_command(
        &format!("{id}_{index}"),
        &format!("{title} {index}"),
        &format!("hyprctl dispatch {dispatch} {index}"),
        false,
    ))
}

/// Parse an exact command query for the running desktop, case-insensitively.
pub fn parse(query: &str) -> Option<SystemCommand> {
    parse_in(query, detect())
}

/// Parse an exact command query for an explicit desktop. Window and workspace commands are returned
/// only when the desktop supports Hyprland's `hyprctl` syntax.
pub fn parse_in(query: &str, desktop: Desktop) -> Option<SystemCommand> {
    let lowered = query.trim().to_lowercase();
    let tokens: Vec<&str> = lowered.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    if let Some(found) = fixed(&tokens.join(" "), desktop) {
        return Some(found);
    }
    match tokens.as_slice() {
        ["workspace", number] if desktop.supports_hyprland_commands() => {
            workspace(*number, "workspace", "Workspace", "workspace")
        }
        ["move", "to", "workspace", number] if desktop.supports_hyprland_commands() => workspace(
            *number,
            "move_workspace",
            "Move to workspace",
            "movetoworkspace",
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_session_ending_and_window_close_only() {
        for id in ["logout", "restart", "shutdown", "close_window"] { assert!(confirmation(id).is_some()); }
        for id in ["lock", "sleep", "float", "maximize", "workspace_1", "unknown"] { assert!(confirmation(id).is_none()); }
    }

    fn check(query: &str, id: &str, command: &str, dangerous: bool) {
        let parsed = parse_in(query, Desktop::Hyprland).unwrap_or_else(|| panic!("missing: {query}"));
        assert_eq!(parsed.id, id, "{query}");
        assert_eq!(parsed.command, command, "{query}");
        assert_eq!(parsed.dangerous, dangerous, "{query}");
    }

    #[test]
    fn exact_session_commands() {
        check("lock", "lock", "loginctl lock-session", false);
        check("lock screen", "lock", "loginctl lock-session", false);
        check("sleep", "sleep", "systemctl suspend", false);
        check("suspend", "sleep", "systemctl suspend", false);
        check(
            "logout",
            "logout",
            "loginctl terminate-session $XDG_SESSION_ID",
            true,
        );
        check(
            "log out",
            "logout",
            "loginctl terminate-session $XDG_SESSION_ID",
            true,
        );
        check("restart", "restart", "systemctl reboot", true);
        check("reboot", "restart", "systemctl reboot", true);
        check("shutdown", "shutdown", "systemctl poweroff", true);
        check("shut down", "shutdown", "systemctl poweroff", true);
        check("power off", "shutdown", "systemctl poweroff", true);
    }

    #[test]
    fn window_commands() {
        check("window left", "window_left", "hyprctl dispatch movewindow l", false);
        check(
            "window right",
            "window_right",
            "hyprctl dispatch movewindow r",
            false,
        );
        check("window up", "window_up", "hyprctl dispatch movewindow u", false);
        check(
            "window down",
            "window_down",
            "hyprctl dispatch movewindow d",
            false,
        );
        check("maximize", "maximize", "hyprctl dispatch fullscreen 1", false);
        check(
            "fullscreen",
            "maximize",
            "hyprctl dispatch fullscreen 1",
            false,
        );
        check("float", "float", "hyprctl dispatch togglefloating", false);
        check(
            "close window",
            "close_window",
            "hyprctl dispatch killactive",
            true,
        );
    }

    #[test]
    fn workspace_commands() {
        for number in 1..=10 {
            check(
                &format!("workspace {number}"),
                &format!("workspace_{number}"),
                &format!("hyprctl dispatch workspace {number}"),
                false,
            );
            check(
                &format!("move to workspace {number}"),
                &format!("move_workspace_{number}"),
                &format!("hyprctl dispatch movetoworkspace {number}"),
                false,
            );
        }
        assert!(parse_in("workspace 0", Desktop::Hyprland).is_none());
        assert!(parse_in("workspace 11", Desktop::Hyprland).is_none());
        assert!(parse_in("workspace", Desktop::Hyprland).is_none());
        assert!(parse_in("workspace two", Desktop::Hyprland).is_none());
        assert!(parse_in("move workspace 2", Desktop::Hyprland).is_none());
    }

    #[test]
    fn whole_query_and_case_insensitive() {
        check("LOCK", "lock", "loginctl lock-session", false);
        check(
            "Move To Workspace 4",
            "move_workspace_4",
            "hyprctl dispatch movetoworkspace 4",
            false,
        );
        assert!(parse_in("lock now", Desktop::Hyprland).is_none());
        assert!(parse_in("window sideways", Desktop::Hyprland).is_none());
        assert!(parse_in("", Desktop::Hyprland).is_none());
        assert!(parse_in("volume up", Desktop::Hyprland).is_none());
    }

    #[test]
    fn titles_are_present() {
        assert_eq!(
            parse_in("workspace 3", Desktop::Hyprland).unwrap().title,
            "Workspace 3"
        );
        assert_eq!(
            parse_in("move to workspace 3", Desktop::Hyprland)
                .unwrap()
                .title,
            "Move to workspace 3"
        );
        assert_eq!(
            parse_in("lock", Desktop::Hyprland).unwrap().title,
            "Lock"
        );
    }

    #[test]
    fn window_and_workspace_commands_are_hyprland_only() {
        for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Sway, Desktop::Other] {
            for query in [
                "window left",
                "window right",
                "window up",
                "window down",
                "maximize",
                "fullscreen",
                "float",
                "close window",
                "workspace 1",
                "move to workspace 1",
            ] {
                assert!(
                    parse_in(query, desktop).is_none(),
                    "{query} must not be offered on {desktop:?}"
                );
            }
        }
        for query in ["window left", "workspace 1", "move to workspace 1"] {
            assert!(parse_in(query, Desktop::Hyprland).is_some(), "{query}");
        }
    }

    #[test]
    fn session_commands_work_on_every_desktop() {
        for desktop in [
            Desktop::Gnome,
            Desktop::Kde,
            Desktop::Hyprland,
            Desktop::Sway,
            Desktop::Other,
        ] {
            for query in ["lock", "sleep", "logout", "restart", "shutdown"] {
                assert!(
                    parse_in(query, desktop).is_some(),
                    "{query} must work on {desktop:?}"
                );
            }
        }
    }
}
