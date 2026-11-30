//! Explicit, reversible shortcut setup for desktops whose portal cannot register a global shortcut.
//!
//! The portal remains the first choice. This module is the Wayland fallback for GNOME releases before 48,
//! KDE when its portal binding is unavailable, and Hyprland/sway where a compositor binding is normal.
use std::path::Path;
use std::process::{Command, Stdio};

use gtk4::{gio, glib::prelude::ToVariant};
use snapx_platform_api::capabilities::{self, Availability, Probe};

#[cfg(not(target_os = "macos"))]
pub use snapx_app::quick::platform::detect;
pub use snapx_app::quick::platform::Desktop;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Run(Vec<String>),
    Note(String),
}

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const PANEL_PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/snapx/";
const CLIPBOARD_PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/snapx-clipboard/";

/// The live session probe. D-Bus calls are short and only run at startup/status.
pub fn capabilities() -> capabilities::Capabilities {
    struct Live;
    impl Probe for Live {
        fn env(&self, key: &str) -> Option<String> {
            std::env::var(key).ok()
        }
        fn portal_interface(&self, interface: &str) -> bool {
            if std::env::var_os("SNAPX_DISABLE_PORTAL").is_some() {
                return false;
            }
            let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
                return false;
            };
            let Ok(reply) = bus.call_sync(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
                None,
                None,
                gio::DBusCallFlags::NONE,
                750,
                None::<&gio::Cancellable>,
            ) else {
                return false;
            };
            reply.get::<(String,)>().is_some_and(|(xml,)| xml.contains(interface))
        }
        fn bus_name_owner(&self, name: &str) -> bool {
            let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
                return false;
            };
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(name,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                500,
                None::<&gio::Cancellable>,
            )
            .ok()
            .and_then(|reply| reply.get::<(bool,)>())
            .is_some_and(|(owned,)| owned)
        }
        fn tool(&self, name: &str) -> bool {
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .any(|directory| directory.join(name).is_file())
        }
        fn host_os(&self) -> Option<&'static str> {
            if cfg!(target_os = "macos") { Some("macos") } else { Some("linux") }
        }
        fn clipboard_data_control(&self) -> Option<bool> {
            #[cfg(target_os = "linux")]
            {
                if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                    return Some(!snapx_app::quick::clipboard_watch::wayland_unavailable());
                }
                // X11 capture still works through the GTK/arboard watcher.
                return Some(true);
            }
            // The data-control protocol is Linux-only. GDK still provides explicit
            // clipboard reads/writes on macOS; passive capture is reported separately.
            None
        }
    }
    let mut caps = capabilities::detect(&Live);
    // Platform detection cannot know which renderers this GTK shell links.
    if cfg!(feature = "maps") {
        caps.features.insert(
            capabilities::Feature::Maps,
            capabilities::CapabilityState::new(Availability::Available, "libshumate"),
        );
    }
    caps
}

/// Hidden login can restore a shortcut after setup or after an explicit choice.
#[cfg(any(not(target_os = "macos"), test))]
pub fn should_register_on_startup(private_bus: bool, can_restore: bool) -> bool {
    !private_bus && can_restore
}

/// The backend selected for the current session, for status and diagnostics.
pub fn shortcut_backend() -> capabilities::ShortcutBackend {
    capabilities::shortcut_backend(&capabilities())
}

fn availability(value: Availability) -> &'static str {
    match value {
        Availability::Available => "available",
        Availability::Unsupported => "unsupported",
        Availability::PermissionRequired => "permission_required",
        Availability::MissingDependency => "missing_dependency",
        Availability::Unknown => "unknown",
    }
}

/// Machine-readable state for the GTK shell and the real-session test harness.
pub fn status_json() -> serde_json::Value {
    let caps = capabilities();
    serde_json::json!({
        "session": match caps.session {
            capabilities::SessionType::Wayland => "wayland",
            capabilities::SessionType::X11 => "x11",
            capabilities::SessionType::Native => "native",
            capabilities::SessionType::Unknown => "unknown",
        },
        "desktop": caps.desktop.key(),
        "shortcut_backend": format!("{:?}", shortcut_backend()),
        "global_shortcuts_portal": availability(caps.global_shortcuts_portal),
        "clipboard_data_control": availability(caps.clipboard_data_control),
        "clipboard_capture": {"available": caps.clipboard_data_control == Availability::Available},
        "status_notifier_host": availability(caps.status_notifier_host),
        "tray": {"available": caps.status_notifier_host == Availability::Available},
        "hyprctl": availability(caps.hyprctl),
        "swaymsg": availability(caps.swaymsg),
        "power_profiles": availability(caps.power_profiles),
        "features": caps.features,
    })
}

#[cfg(test)]
pub fn plan(desktop: Desktop, executable: &Path, panel: &str, clipboard: Option<&str>, existing: &[String]) -> Vec<Action> {
    match desktop {
        Desktop::Gnome => gnome_actions(executable, panel, clipboard, existing),
        Desktop::Hyprland => hyprland_actions(executable, panel, clipboard, existing),
        Desktop::Sway => sway_actions(executable, panel, clipboard),
        Desktop::Kde => vec![Action::Note(kde_note(executable, panel, clipboard))],
        Desktop::MacOs | Desktop::Other => vec![Action::Note(other_note(executable, panel, clipboard))],
    }
}

/// The explicit fallback plan for probed capabilities. A portal session needs no setup here. `existing` is the
/// selected backend's current state, from `existing_state`.
pub fn plan_for_capabilities(
    caps: &capabilities::Capabilities,
    executable: &Path,
    panel: &str,
    clipboard: Option<&str>,
    existing: &[String],
) -> Vec<Action> {
    match capabilities::shortcut_backend(caps) {
        capabilities::ShortcutBackend::Portal => Vec::new(),
        capabilities::ShortcutBackend::GnomeGsettings => gnome_actions(executable, panel, clipboard, existing),
        capabilities::ShortcutBackend::HyprlandBind => hyprland_actions(executable, panel, clipboard, existing),
        capabilities::ShortcutBackend::SwayBind => sway_actions(executable, panel, clipboard),
        capabilities::ShortcutBackend::Manual => match caps.desktop {
            Desktop::Kde => vec![Action::Note(kde_note(executable, panel, clipboard))],
            _ => vec![Action::Note(other_note(executable, panel, clipboard))],
        },
    }
}

/// Apply the fallback selected after a portal refusal, not the portal backend again.
/// macOS uses AppKit services instead, so only the Linux backends reach this.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn apply_fallback(executable: &Path, panel: &str, clipboard: Option<&str>) -> Result<Vec<String>, String> {
    let mut caps = capabilities();
    caps.global_shortcuts_portal = Availability::Unsupported;
    let actions = plan_for_capabilities(&caps, executable, panel, clipboard, &existing_state(&caps)?);
    apply_actions(&actions, run)
}

/// Read the backend's existing shortcuts, then apply the capability plan.
#[cfg(not(target_os = "macos"))]
pub fn apply(_desktop: Desktop, executable: &Path, panel: &str, clipboard: Option<&str>) -> Result<Vec<String>, String> {
    let caps = capabilities();
    let actions = plan_for_capabilities(&caps, executable, panel, clipboard, &existing_state(&caps)?);
    apply_actions(&actions, run)
}

/// What the fallback must preserve: GNOME's custom-keybinding paths, or the keys Hyprland already binds.
fn existing_state(caps: &capabilities::Capabilities) -> Result<Vec<String>, String> {
    match capabilities::shortcut_backend(caps) {
        capabilities::ShortcutBackend::GnomeGsettings => gnome_paths(),
        capabilities::ShortcutBackend::HyprlandBind => hypr_bound_keys(),
        _ => Ok(Vec::new()),
    }
}

fn apply_actions(actions: &[Action], mut run: impl FnMut(&[String]) -> Result<(), String>) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for action in actions {
        match action {
            Action::Run(arguments) => run(arguments)?,
            Action::Note(note) => notes.push(note.clone()),
        }
    }
    Ok(notes)
}

fn run(arguments: &[String]) -> Result<(), String> {
    let Some((program, rest)) = arguments.split_first() else { return Err("empty shortcut command".into()) };
    let output = Command::new(program)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("{program} is unavailable: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(format!("{program} failed: {}", message.trim()))
    }
}

fn command(executable: &Path, flag: &str) -> String {
    let path = executable.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{path}\" {flag}")
}

/// GNOME's gsettings parser treats a leading quote as GVariant syntax, not part of the command.
/// Installed paths have no whitespace; keep the compositor-quoted form for Hyprland/sway.
fn gnome_command(executable: &Path, flag: &str) -> String {
    format!("{} {flag}", executable.display())
}

fn gnome_actions(executable: &Path, panel: &str, clipboard: Option<&str>, existing: &[String]) -> Vec<Action> {
    let mut paths: Vec<String> = existing.iter().filter(|path| path.ends_with('/')).cloned().collect();
    for path in std::iter::once(PANEL_PATH).chain(clipboard.map(|_| CLIPBOARD_PATH)) {
        if !paths.iter().any(|current| current == path) {
            paths.push(path.to_string());
        }
    }
    let list = format!("[{}]", paths.iter().map(|path| format!("'{path}'")).collect::<Vec<_>>().join(", "));
    let mut actions = vec![Action::Run(vec![
        "gsettings".into(), "set".into(), MEDIA_KEYS.into(), "custom-keybindings".into(), list,
    ])];
    let mut bind = |path: &str, name: &str, flag: &str, binding: &str| {
        let schema = format!("{MEDIA_KEYS}.custom-keybinding:{path}");
        for (key, value) in [("name", name), ("command", &gnome_command(executable, flag)), ("binding", binding)] {
            actions.push(Action::Run(vec!["gsettings".into(), "set".into(), schema.clone(), key.into(), value.into()]));
        }
    };
    bind(PANEL_PATH, "Snapx", "--toggle", panel);
    if let Some(binding) = clipboard {
        bind(CLIPBOARD_PATH, "Snapx clipboard", "--clipboard", binding);
    }
    actions
}

fn gnome_paths() -> Result<Vec<String>, String> {
    let output = Command::new("gsettings")
        .args(["get", MEDIA_KEYS, "custom-keybindings"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("gsettings is unavailable: {error}"))?;
    if !output.status.success() {
        return Err(format!("gsettings failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(parse_gvariant_paths(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_gvariant_paths(value: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in value.chars() {
        match character {
            '\'' if quoted => {
                paths.push(std::mem::take(&mut current));
                quoted = false;
            }
            '\'' => quoted = true,
            _ if quoted => current.push(character),
            _ => {}
        }
    }
    paths
}

/// Bind only keys Hyprland leaves free. A second bind on a taken key runs both commands per press: with the user's
/// own Snapx bind, or this process's bind from an earlier start, the panel opens and closes again at once.
fn hyprland_actions(executable: &Path, panel: &str, clipboard: Option<&str>, bound: &[String]) -> Vec<Action> {
    let mut actions = Vec::new();
    for (accelerator, flag) in std::iter::once((panel, "--toggle")).chain(clipboard.map(|binding| (binding, "--clipboard"))) {
        let Some(binding) = hypr_binding(accelerator) else { continue };
        let command = command(executable, flag);
        if hypr_key(accelerator).is_some_and(|key| bound.contains(&key)) {
            actions.push(Action::Note(format!(
                "{binding} is already bound in Hyprland; Snapx left it unchanged. Bind it to `{command}` to open Snapx with it."
            )));
            continue;
        }
        let lua = hypr_lua_bind(&binding, &command);
        actions.push(Action::Run(vec!["hyprctl".into(), "eval".into(), lua.clone()]));
        actions.push(Action::Note(format!("Runtime bind applied. Persist it in hyprland.lua: {lua}")));
    }
    actions
}

/// Every key Hyprland binds in its root submap, as `hypr_key` spells it.
fn hypr_bound_keys() -> Result<Vec<String>, String> {
    let output = Command::new("hyprctl")
        .args(["-j", "binds"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("hyprctl is unavailable: {error}"))?;
    if !output.status.success() {
        return Err(format!("hyprctl binds failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    parse_hypr_binds(&output.stdout)
}

fn parse_hypr_binds(json: &[u8]) -> Result<Vec<String>, String> {
    let binds: Vec<serde_json::Value> =
        serde_json::from_slice(json).map_err(|error| format!("unexpected hyprctl binds output: {error}"))?;
    Ok(binds
        .iter()
        .filter(|bind| bind["submap"].as_str().unwrap_or_default().is_empty())
        .filter_map(|bind| {
            let key = bind["key"].as_str().filter(|key| !key.is_empty())?;
            Some(format!("{}:{}", bind["modmask"].as_u64()?, key.to_ascii_lowercase()))
        })
        .collect())
}

/// `modmask:key` as `hyprctl -j binds` reports it: SHIFT 1, CTRL 4, ALT 8, SUPER 64; key names compare caselessly.
fn hypr_key(accelerator: &str) -> Option<String> {
    let (bits, key) = modifiers(accelerator, &[
        ("shift", "1"), ("control", "4"), ("ctrl", "4"), ("primary", "4"),
        ("alt", "8"), ("super", "64"), ("meta", "64"),
    ])?;
    let mask = bits.iter().filter_map(|bit| bit.parse::<u64>().ok()).fold(0, |mask, bit| mask | bit);
    Some(format!("{mask}:{}", key.to_ascii_lowercase()))
}

fn hypr_lua_bind(binding: &str, command: &str) -> String {
    let command = command.replace('\\', "\\\\").replace('"', "\\\"");
    format!("hl.bind(\"{binding}\", hl.dsp.exec_cmd(\"{command}\"))")
}

fn sway_actions(executable: &Path, panel: &str, clipboard: Option<&str>) -> Vec<Action> {
    let mut actions = Vec::new();
    if let Some(binding) = sway_binding(panel) {
        let line = format!("bindsym {binding} exec {}", command(executable, "--toggle"));
        actions.push(Action::Run(vec!["swaymsg".into(), line.clone()]));
        actions.push(Action::Note(format!("Persist it in the sway config: {line}")));
    }
    if let Some(binding) = clipboard.and_then(sway_binding) {
        let line = format!("bindsym {binding} exec {}", command(executable, "--clipboard"));
        actions.push(Action::Run(vec!["swaymsg".into(), line.clone()]));
        actions.push(Action::Note(format!("Persist it in the sway config: {line}")));
    }
    actions
}

fn modifiers(accelerator: &str, names: &[(&str, &str)]) -> Option<(Vec<String>, String)> {
    let mut result = Vec::new();
    let mut rest = accelerator.trim();
    while let Some(stripped) = rest.strip_prefix('<') {
        let (name, remaining) = stripped.split_once('>')?;
        let name = name.to_ascii_lowercase();
        let mapped = names.iter().find(|(candidate, _)| *candidate == name).map(|(_, mapped)| *mapped)?;
        result.push(mapped.to_string());
        rest = remaining;
    }
    if result.is_empty() || rest.is_empty() { return None; }
    Some((result, rest.to_string()))
}

fn hypr_binding(accelerator: &str) -> Option<String> {
    let (modifiers, key) = modifiers(accelerator, &[
        ("shift", "SHIFT"), ("control", "CTRL"), ("ctrl", "CTRL"), ("primary", "CTRL"),
        ("alt", "ALT"), ("super", "SUPER"), ("meta", "SUPER"),
    ])?;
    Some(format!("{} + {}", modifiers.join(" + "), key.to_ascii_uppercase()))
}

fn sway_binding(accelerator: &str) -> Option<String> {
    let (modifiers, key) = modifiers(accelerator, &[
        ("shift", "Shift"), ("control", "Ctrl"), ("ctrl", "Ctrl"), ("primary", "Ctrl"),
        ("alt", "Alt"), ("super", "Super"), ("meta", "Super"),
    ])?;
    Some(format!("{}+{}", modifiers.join("+"), key))
}

fn kde_note(executable: &Path, panel: &str, clipboard: Option<&str>) -> String {
    let mut text = format!(
        "KDE Plasma 6 usually binds this through the GlobalShortcuts portal. If no dialog appeared, open System Settings → Shortcuts → Custom Shortcuts and add a Command/URL for `{} --toggle` with {panel}.",
        executable.display()
    );
    if let Some(binding) = clipboard {
        text.push_str(&format!(" Add `{} --clipboard` for {binding}.", executable.display()));
    }
    text
}

fn other_note(executable: &Path, panel: &str, clipboard: Option<&str>) -> String {
    let mut text = format!(
        "No automatic shortcut backend was detected. Assign `{} --toggle` to {panel} in your desktop's keyboard settings.",
        executable.display()
    );
    if let Some(binding) = clipboard {
        text.push_str(&format!(" Assign `{} --clipboard` to {binding}.", executable.display()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapx_app::quick::platform::detect_from;
    use std::path::PathBuf;

    fn executable() -> PathBuf { PathBuf::from("/opt/Snapx app/snapx-quick") }

    #[test]
    fn detects_compositors_before_desktop_names() {
        assert_eq!(detect_from(|key| (key == "HYPRLAND_INSTANCE_SIGNATURE").then(|| "sig".into())), Desktop::Hyprland);
        assert_eq!(detect_from(|key| (key == "SWAYSOCK").then(|| "/run/sway".into())), Desktop::Sway);
        assert_eq!(detect_from(|key| (key == "XDG_CURRENT_DESKTOP").then(|| "KDE".into())), Desktop::Kde);
        assert_eq!(detect_from(|key| (key == "XDG_CURRENT_DESKTOP").then(|| "GNOME".into())), Desktop::Gnome);
        assert_eq!(detect_from(|_| None), Desktop::Other);
    }

    #[test]
    fn gnome_plan_preserves_existing_paths_and_sets_both_shortcuts() {
        let existing = vec!["/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/".to_string()];
        let actions = plan(Desktop::Gnome, &executable(), "<Shift><Super>space", Some("<Super>m"), &existing);
        let list = actions.iter().find_map(|action| match action {
            Action::Run(args) if args.get(3).is_some_and(|key| key == "custom-keybindings") => args.get(4),
            _ => None,
        }).expect("custom-keybindings update");
        assert!(list.contains("custom0/"));
        assert!(list.contains(PANEL_PATH));
        assert!(list.contains(CLIPBOARD_PATH));
        let commands: Vec<_> = actions.iter().filter_map(|action| match action {
            Action::Run(args) if args.get(3).is_some_and(|key| key == "command") => args.get(4),
            _ => None,
        }).collect();
        assert_eq!(commands.len(), 2);
        assert!(commands[0].contains("--toggle"));
        assert!(commands[0].contains("/opt/Snapx app/snapx-quick"));
        assert!(commands[1].contains("--clipboard"));
        let bindings: Vec<_> = actions.iter().filter_map(|action| match action {
            Action::Run(args) if args.get(3).is_some_and(|key| key == "binding") => args.get(4),
            _ => None,
        }).collect();
        assert_eq!(bindings, ["<Shift><Super>space", "<Super>m"]);
    }

    #[test]
    fn gnome_path_parser_handles_empty_quoted_and_malformed_values() {
        assert!(parse_gvariant_paths("@as []").is_empty());
        assert_eq!(parse_gvariant_paths("['/a/', '/b/']"), ["/a/", "/b/"]);
        assert_eq!(parse_gvariant_paths("['unterminated"), Vec::<String>::new());
    }

    #[test]
    fn hyprland_plan_uses_compositor_syntax_and_a_persistent_note() {
        let actions = plan(Desktop::Hyprland, &executable(), "<Shift><Super>space", Some("<Super>m"), &[]);
        let runs: Vec<_> = actions.iter().filter_map(|action| match action {
            Action::Run(args) => Some(args.join(" ")),
            _ => None,
        }).collect();
        assert_eq!(runs.len(), 2);
        assert!(runs[0].starts_with("hyprctl eval hl.bind(\"SHIFT + SUPER + SPACE\", hl.dsp.exec_cmd("));
        assert!(runs[0].contains("--toggle"));
        assert!(runs[1].contains("SUPER + M"));
        assert!(runs[1].contains("--clipboard"));
        let notes: Vec<_> = actions.iter().filter_map(|action| match action {
            Action::Note(note) => Some(note),
            _ => None,
        }).collect();
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|note| note.contains("hyprland.lua")));
    }

    /// `hyprctl -j binds` from Hyprland 0.56 with Omarchy: a user bind on SUPER+E, a submap bind, a keycode bind.
    const HYPR_BINDS: &str = r#"[
        {"modmask":64,"submap":"","key":"E","keycode":0,"description":"Snapx","dispatcher":"__lua","arg":"250"},
        {"modmask":68,"submap":"","key":"E","keycode":0,"description":"Emojis","dispatcher":"__lua","arg":"267"},
        {"modmask":64,"submap":"resize","key":"M","keycode":0,"description":"","dispatcher":"__lua","arg":"12"},
        {"modmask":64,"submap":"","key":"","keycode":65,"description":"","dispatcher":"__lua","arg":"13"}
    ]"#;

    fn hyprland_runs(actions: &[Action]) -> Vec<String> {
        actions.iter().filter_map(|action| match action {
            Action::Run(args) => Some(args.join(" ")),
            _ => None,
        }).collect()
    }

    #[test]
    fn hyprland_bound_keys_use_root_submap_modmasks_and_caseless_names() {
        let bound = parse_hypr_binds(HYPR_BINDS.as_bytes()).unwrap();
        assert_eq!(bound, ["64:e", "68:e"]);
        assert_eq!(hypr_key("<Super>e").as_deref(), Some("64:e"));
        assert_eq!(hypr_key("<Shift><Super>space").as_deref(), Some("65:space"));
        assert_eq!(hypr_key("<Primary><Alt>F12").as_deref(), Some("12:f12"));
        assert!(parse_hypr_binds(b"keyword can't work with non-legacy parsers").is_err());
    }

    #[test]
    fn hyprland_fallback_never_binds_a_key_twice() {
        let bound = parse_hypr_binds(HYPR_BINDS.as_bytes()).unwrap();
        // The user's own SUPER+E bind stays the only one; the free clipboard key is still bound.
        let actions = plan(Desktop::Hyprland, &executable(), "<Super>e", Some("<Super>m"), &bound);
        let runs = hyprland_runs(&actions);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].contains("SUPER + M") && runs[0].contains("--clipboard"));
        assert!(actions.iter().any(|action| matches!(action, Action::Note(note) if note.contains("SUPER + E is already bound"))));
        // A later start sees the binds the first one added and adds nothing.
        let first = plan(Desktop::Hyprland, &executable(), "<Super>e", Some("<Super>m"), &[]);
        assert_eq!(hyprland_runs(&first).len(), 2);
        let after_first = r#"[{"modmask":64,"submap":"","key":"E"},{"modmask":64,"submap":"","key":"M"}]"#;
        let again = plan(Desktop::Hyprland, &executable(), "<Super>e", Some("<Super>m"), &parse_hypr_binds(after_first.as_bytes()).unwrap());
        assert!(hyprland_runs(&again).is_empty());
    }

    #[test]
    fn sway_plan_uses_literal_modifiers() {
        let actions = plan(Desktop::Sway, &executable(), "<Shift><Super>space", None, &[]);
        let line = actions.iter().find_map(|action| match action {
            Action::Run(args) if args.first().is_some_and(|program| program == "swaymsg") => args.get(1),
            _ => None,
        }).expect("sway binding");
        assert!(line.starts_with("bindsym Shift+Super+space exec "));
        assert!(line.contains("--toggle"));
    }

    #[test]
    fn kde_and_other_desktops_return_notes_without_running_commands() {
        for desktop in [Desktop::Kde, Desktop::Other] {
            let actions = plan(desktop, &executable(), "<Shift><Super>space", Some("<Super>m"), &[]);
            assert!(!actions.is_empty());
            assert!(actions.iter().all(|action| matches!(action, Action::Note(_))));
        }
    }

    #[test]
    fn startup_registration_requires_onboarding_and_a_public_bus() {
        assert!(should_register_on_startup(false, true));
        assert!(!should_register_on_startup(true, true));
        assert!(!should_register_on_startup(false, false));
        assert!(!should_register_on_startup(true, false));
    }

    #[test]
    fn capability_plan_prefers_portal_then_the_probed_backend() {
        let executable = executable();
        let mut caps = capabilities::Capabilities { global_shortcuts_portal: Availability::Available, ..Default::default() };
        assert!(plan_for_capabilities(&caps, &executable, "<Shift><Super>space", None, &[]).is_empty());
        caps.global_shortcuts_portal = Availability::Unsupported;
        caps.session = capabilities::SessionType::Wayland;
        caps.desktop = Desktop::Hyprland;
        caps.hyprctl = Availability::Available;
        let runs = plan_for_capabilities(&caps, &executable, "<Shift><Super>space", None, &[]);
        assert!(runs.iter().any(|action| matches!(action, Action::Run(args) if args.first().is_some_and(|arg| arg == "hyprctl"))));
        caps.desktop = Desktop::Gnome;
        let runs = plan_for_capabilities(&caps, &executable, "<Shift><Super>space", None, &[]);
        assert!(runs.iter().any(|action| matches!(action, Action::Run(args) if args.first().is_some_and(|arg| arg == "gsettings"))));
    }

    #[test]
    fn actions_run_in_order_and_notes_are_collected() {
        let actions = vec![
            Action::Run(vec!["first".into()]),
            Action::Note("remember".into()),
            Action::Run(vec!["second".into(), "arg".into()]),
        ];
        let mut seen = Vec::new();
        let notes = apply_actions(&actions, |arguments| {
            seen.push(arguments.join(" "));
            Ok(())
        }).unwrap();
        assert_eq!(seen, ["first", "second arg"]);
        assert_eq!(notes, ["remember"]);
    }

    #[test]
    fn a_failed_action_stops_before_later_commands() {
        let actions = vec![Action::Run(vec!["first".into()]), Action::Run(vec!["second".into()])];
        let mut seen = Vec::new();
        let error = apply_actions(&actions, |arguments| {
            seen.push(arguments[0].clone());
            Err("failed".into())
        }).unwrap_err();
        assert_eq!(error, "failed");
        assert_eq!(seen, ["first"]);
    }
}
