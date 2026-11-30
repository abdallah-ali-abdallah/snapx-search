//! Hyprland window actions, addressed to the window focused before Snapx opened.
use std::{io::{Read, Write}, os::unix::net::UnixStream, path::PathBuf, process::{Command, Stdio}, time::{Duration, Instant}};

fn run(args: &[&str]) -> Result<String, String> {
    let mut child = Command::new("hyprctl").args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|e| format!("Hyprland command unavailable: {e}"))?;
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                if let Some(out) = child.stdout.take() { let _ = out.take(16384).read_to_string(&mut text); }
                if !status.success() { return Err("Hyprland command failed".into()); }
                return Ok(text);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => { let _ = child.kill(); let _ = child.wait(); return Err("Hyprland did not respond".into()); }
        }
    }
}

fn parse_active(text: &str, own_pid: u32) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if value.get("pid")?.as_u64()? == own_pid as u64 { return None; }
    let address = value.get("address")?.as_str()?;
    let digits = address.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) || digits.bytes().all(|b| b == b'0') { return None; }
    Some(address.to_string())
}

fn query(request: &str, arguments: &[&str]) -> Option<String> {
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let socket = std::env::var_os("XDG_RUNTIME_DIR").map(|runtime| {
        PathBuf::from(runtime).join("hypr").join(instance).join(".socket.sock")
    });
    if let Some(mut stream) = socket.and_then(|path| UnixStream::connect(path).ok()) {
        let timeout = Some(Duration::from_millis(250));
        stream.set_write_timeout(timeout).ok()?;
        stream.set_read_timeout(timeout).ok()?;
        stream.write_all(request.as_bytes()).ok()?;
        let mut reply = String::new();
        stream.take(16384).read_to_string(&mut reply).ok()?;
        Some(reply)
    } else {
        run(arguments).ok()
    }
}

pub fn capture() -> Option<String> {
    // Capture before mapping so window actions still address the previously focused window.
    let reply = query("j/activewindow", &["-j", "activewindow"])?;
    parse_active(&reply, std::process::id())
}

pub fn backdrop_blur_enabled() -> bool {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return true;
    }
    const OPTION: &str = "decoration:blur:enabled";
    query("j/getoption decoration:blur:enabled", &["-j", "getoption", OPTION])
        .is_some_and(|reply| blur_enabled_from_reply(&reply))
}

fn blur_enabled_from_reply(reply: &str) -> bool {
    let Ok(option) = serde_json::from_str::<serde_json::Value>(reply) else {
        return false;
    };
    option["bool"].as_bool().unwrap_or_else(|| option["int"].as_i64() == Some(1))
}

pub fn handles(id: &str) -> bool {
    matches!(id, "window_left" | "window_right" | "window_up" | "window_down" | "maximize" | "float" | "close_window") || id.starts_with("move_workspace_") || id.starts_with("workspace_")
}

fn dispatch(call: &mut impl FnMut(&[&str]) -> Result<String, String>, name: &str, argument: &str) -> Result<(), String> {
    let reply = call(&["dispatch", name, argument])?;
    if reply.trim() == "ok" { Ok(()) } else { Err(format!("Hyprland rejected {name}: {}", reply.trim())) }
}

pub fn execute(id: &str, target: Option<&str>) -> Result<(), String> {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() { return Err("Window commands require a Hyprland session".into()); }
    execute_with(id, target, &mut run)
}

fn execute_with(id: &str, target: Option<&str>, call: &mut impl FnMut(&[&str]) -> Result<String, String>) -> Result<(), String> {
    if let Some(number) = id.strip_prefix("workspace_") {
        let n = workspace_number(number)?;
        return dispatch(call, "workspace", &n.to_string());
    }
    let address = target.ok_or("No previously focused window was available when Snapx opened")?;
    // Re-validate even internal input before using it as a selector.
    let json = serde_json::json!({"address": address, "pid": 0}).to_string();
    let address = parse_active(&json, std::process::id()).ok_or("Invalid window address")?;
    let selector = format!("address:{address}");
    if id == "close_window" { return dispatch(call, "closewindow", &selector); }
    if id == "float" { return dispatch(call, "togglefloating", &selector); }
    if let Some(number) = id.strip_prefix("move_workspace_") {
        return dispatch(call, "movetoworkspace", &format!("{},{}", workspace_number(number)?, selector));
    }
    let (command, argument) = match id {
        "window_left" => ("movewindow", "l"), "window_right" => ("movewindow", "r"),
        "window_up" => ("movewindow", "u"), "window_down" => ("movewindow", "d"),
        "maximize" => ("fullscreen", "1"), _ => return Err("Unknown window command".into()),
    };
    dispatch(call, "focuswindow", &selector)?;
    let current = call(&["-j", "activewindow"])?;
    if parse_active(&current, std::process::id()).as_deref() != Some(address.as_str()) {
        return Err("The previously focused window is no longer available".into());
    }
    dispatch(call, command, argument)
}

fn workspace_number(s: &str) -> Result<u32, String> {
    let value = s.parse::<u32>().map_err(|_| "Invalid workspace")?;
    if !(1..=10).contains(&value) { return Err("Invalid workspace".into()); }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blur_query_requires_an_enabled_option() {
        for reply in [r#"{"bool":true}"#, r#"{"int":1}"#] {
            assert!(blur_enabled_from_reply(reply));
        }
        for reply in [r#"{"bool":false,"int":1}"#, r#"{"int":0}"#, r#"{}"#, "unknown option"] {
            assert!(!blur_enabled_from_reply(reply));
        }
    }
    #[test]
    fn validates_active_window_and_excludes_launcher() {
        assert_eq!(parse_active(r#"{"address":"0x123abc","pid":123}"#, 456).as_deref(), Some("0x123abc"));
        assert_eq!(parse_active(r#"{"address":"0x123abc","pid":123}"#, 123), None);
        for value in [r#"{}"#, r#"{"address":"0x0","pid":1}"#, r#"{"address":"0x1;kill","pid":1}"#] { assert_eq!(parse_active(value, 456), None); }
    }
    #[test]
    fn accepts_only_supported_workspace_numbers() {
        assert_eq!(workspace_number("10"), Ok(10));
        for value in ["", "0", "11", "2;close"] { assert!(workspace_number(value).is_err()); }
        assert!(handles("move_workspace_3")); assert!(!handles("shutdown"));
    }
    #[test]
    fn targets_previous_window_and_aborts_when_focus_does_not_match() {
        let mut calls = Vec::new();
        let mut fake = |args: &[&str]| { calls.push(args.iter().map(|s| s.to_string()).collect::<Vec<_>>()); Ok(if args[0] == "-j" { r#"{"address":"0x999","pid":42}"#.to_string() } else { "ok".to_string() }) };
        assert!(execute_with("maximize", Some("0x123"), &mut fake).is_err());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], ["dispatch", "focuswindow", "address:0x123"]);
        let mut fake = |args: &[&str]| { assert_eq!(args, ["dispatch", "closewindow", "address:0x123"]); Ok("ok".into()) };
        assert!(execute_with("close_window", Some("0x123"), &mut fake).is_ok());
        assert!(execute_with("close_window", None, &mut fake).is_err());
        let mut reject = |_: &[&str]| Ok("window not found".to_string());
        assert!(execute_with("float", Some("0x123"), &mut reject).is_err());
    }
}
