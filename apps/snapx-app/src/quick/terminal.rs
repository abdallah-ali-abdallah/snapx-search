//! Run an explicit shell command in a terminal emulator.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

// A separate shell receives the user's text as one argument. Keeping the outer
// shell alive lets people read short-lived output and see failures.
const WRAPPER: &str = "sh -c \"$1\"; status=$?; printf '\\nCommand exited with status %s. Press Enter to close. ' \"$status\"; read -r _; exit \"$status\"";

#[derive(Debug, PartialEq, Eq)]
struct Terminal {
    program: String,
    separator: Option<&'static str>,
}

fn terminal(program: &str) -> Terminal {
    let name = Path::new(program).file_name().and_then(|s| s.to_str()).unwrap_or(program);
    let separator = match name {
        "xdg-terminal-exec" | "gnome-terminal" | "kgx" | "ptyxis" | "tilix" | "blackbox" | "wezterm" => Some("--"),
        "kitty" | "foot" | "footclient" => None,
        _ => Some("-e"),
    };
    Terminal { program: program.into(), separator }
}

fn candidates(configured: Option<&str>) -> Vec<Terminal> {
    let mut programs = vec!["xdg-terminal-exec".to_owned()];
    // TERMINAL is commonly an executable name or an absolute path, not a shell command.
    if let Some(value) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        programs.push(value.to_owned());
    }
    programs.extend(["x-terminal-emulator", "ptyxis", "kgx", "gnome-terminal", "konsole", "xfce4-terminal", "mate-terminal", "tilix", "blackbox", "ghostty", "kitty", "alacritty", "foot", "wezterm", "xterm", "urxvt", "st"].iter().map(|s| (*s).to_owned()));
    let mut seen = std::collections::HashSet::new();
    programs.retain(|program| seen.insert(program.clone()));
    programs.iter().map(|s| terminal(s)).collect()
}

fn launch_program(args: &[&str], terminals: &[Terminal]) -> Result<()> {
    if args.is_empty() { bail!("terminal command is empty"); }
    for terminal in terminals {
        // The XDG launcher can exist without a usable configured terminal.
        if Path::new(&terminal.program).file_name().is_some_and(|name| name == "xdg-terminal-exec")
            && !Command::new(&terminal.program).arg("--print-id").stdin(Stdio::null())
                .stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success()) {
            continue;
        }
        let mut process = Command::new(&terminal.program);
        // WezTerm's command launcher is a subcommand.
        if Path::new(&terminal.program).file_name().is_some_and(|name| name == "wezterm") {
            process.arg("start");
        }
        if let Some(separator) = terminal.separator { process.arg(separator); }
        match process.args(args)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("starting terminal {}", terminal.program)),
        }
    }
    bail!("no supported terminal found; install xdg-terminal-exec or set TERMINAL to a terminal executable")
}

fn launch_with(command: &str, terminals: &[Terminal]) -> Result<()> {
    if command.trim().is_empty() { bail!("shell command is empty"); }
    launch_program(&["sh", "-c", WRAPPER, "snapx", command], terminals)
}

pub fn launch(command: &str) -> Result<()> {
    launch_with(command, &candidates(std::env::var("TERMINAL").ok().as_deref()))
}

/// Run a program with literal arguments, preserving an interactive terminal and errors.
pub fn launch_argv(args: &[&str]) -> Result<()> {
    if args.is_empty() { bail!("terminal command is empty"); }
    let wrapper = "\"$@\"; status=$?; printf '\\nCommand exited with status %s. Press Enter to close. ' \"$status\"; read -r _; exit \"$status\"";
    let mut command = vec!["sh", "-c", wrapper, "snapx"];
    command.extend_from_slice(args);
    launch_program(&command, &candidates(std::env::var("TERMINAL").ok().as_deref()))
}

// The terminal providers are Linux-specific until the macOS shell adapter lands.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // Some filesystems briefly report ETXTBSY immediately after writing a test script.
    fn launch_fixture(command: &str, terminals: &[Terminal]) -> Result<()> {
        for attempt in 0..10 {
            match launch_with(command, terminals) {
                Err(error) if attempt < 9 && error.chain().any(|cause| cause.downcast_ref::<std::io::Error>().is_some_and(|e| e.raw_os_error() == Some(libc::ETXTBSY))) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return result,
            }
        }
        unreachable!()
    }

    #[test]
    fn selection_prefers_xdg_and_uses_terminal_specific_arguments() {
        let list = candidates(Some("/usr/bin/gnome-terminal"));
        assert_eq!(list[0], terminal("xdg-terminal-exec"));
        assert_eq!(list[1].separator, Some("--"));
        assert_eq!(terminal("x-terminal-emulator").separator, Some("-e"));
        assert_eq!(terminal("kitty").separator, None);
        assert_eq!(terminal("ghostty").separator, Some("-e"));
    }

    #[test]
    fn launch_passes_shell_text_as_one_argument_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("fake-terminal");
        let output = dir.path().join("args");
        std::fs::write(&executable, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", output.display())).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = "printf '%s' \"$HOME\"; echo 'two words' | cat";
        launch_fixture(text, &[terminal("/definitely/missing/snapx-terminal"), terminal(executable.to_str().unwrap())]).unwrap();
        for _ in 0..500 {
            if let Ok(args) = std::fs::read_to_string(&output) {
                if args.ends_with(&format!("{text}\n")) {
                    assert!(args.starts_with("-e\nsh\n-c\n"));
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("terminal did not receive the command");
    }

    #[test]
    fn unconfigured_xdg_launcher_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let xdg = dir.path().join("xdg-terminal-exec");
        let fallback = dir.path().join("fallback");
        let output = dir.path().join("launched");
        std::fs::write(&xdg, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::write(&fallback, format!("#!/bin/sh\ntouch '{}'\n", output.display())).unwrap();
        for path in [&xdg, &fallback] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        launch_fixture("echo ok", &[terminal(xdg.to_str().unwrap()), terminal(fallback.to_str().unwrap())]).unwrap();
        for _ in 0..500 {
            if output.exists() { return; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("fallback terminal did not launch");
    }

    #[test]
    fn configured_xdg_launcher_is_used_before_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let xdg = dir.path().join("xdg-terminal-exec");
        let fallback = dir.path().join("fallback");
        let output = dir.path().join("launched");
        std::fs::write(&xdg, format!("#!/bin/sh\n[ \"$1\" = --print-id ] && exit 0\nprintf xdg > '{}'\n", output.display())).unwrap();
        std::fs::write(&fallback, format!("#!/bin/sh\nprintf fallback > '{}'\n", output.display())).unwrap();
        for path in [&xdg, &fallback] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        launch_fixture("echo ok", &[terminal(xdg.to_str().unwrap()), terminal(fallback.to_str().unwrap())]).unwrap();
        for _ in 0..500 {
            if let Ok(value) = std::fs::read_to_string(&output) {
                if !value.is_empty() { assert_eq!(value, "xdg"); return; }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("configured XDG terminal did not launch");
    }

    #[test]
    fn wezterm_receives_start_subcommand_and_separator() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("wezterm");
        let output = dir.path().join("args");
        std::fs::write(&executable, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", output.display())).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        launch_fixture("echo ok", &[terminal(executable.to_str().unwrap())]).unwrap();
        for _ in 0..500 {
            if let Ok(value) = std::fs::read_to_string(&output) {
                if value.ends_with("echo ok\n") { assert!(value.starts_with("start\n--\nsh\n-c\n")); return; }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("WezTerm did not receive command arguments");
    }

    #[test]
    fn terminal_launch_runs_the_command_with_quoting_and_redirection() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("fake-terminal");
        let output = dir.path().join("result");
        std::fs::write(&executable, "#!/bin/sh\nshift\nexec \"$@\" </dev/null >/dev/null\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let command = format!("printf '%s' 'two words' | tr a-z A-Z > '{}'", output.display());
        launch_fixture(&command, &[terminal(executable.to_str().unwrap())]).unwrap();
        for _ in 0..500 {
            if let Ok(value) = std::fs::read_to_string(&output) {
                if !value.is_empty() { assert_eq!(value, "TWO WORDS"); return; }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("shell command did not produce its result");
    }

    #[test]
    fn literal_program_arguments_are_not_interpreted_by_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let terminal_path = dir.path().join("fake-terminal");
        let output = dir.path().join("args");
        std::fs::write(&terminal_path, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", output.display())).unwrap();
        std::fs::set_permissions(&terminal_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let args = ["sh", "-c", "\"$@\"", "snapx", "docker", "exec", "-it", "abcdef012345", "/bin/sh;touch /tmp/nope"];
        for attempt in 0..10 {
            match launch_program(&args, &[terminal(terminal_path.to_str().unwrap())]) {
                Err(error) if attempt < 9 && error.chain().any(|cause| cause.downcast_ref::<std::io::Error>().is_some_and(|e| e.raw_os_error() == Some(libc::ETXTBSY))) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => { result.unwrap(); break; }
            }
        }
        for _ in 0..500 {
            if let Ok(text) = std::fs::read_to_string(&output) {
                if text.ends_with("/bin/sh;touch /tmp/nope\n") { assert!(text.contains("docker\nexec\n-it\nabcdef012345\n")); return; }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("terminal did not receive literal arguments");
    }

    #[test]
    fn configured_terminal_candidates_are_deduplicated() {
        let list = candidates(Some("  xdg-terminal-exec  "));
        assert_eq!(list.iter().filter(|item| item.program == "xdg-terminal-exec").count(), 1);
        assert_eq!(candidates(Some(" ")), candidates(None));
    }

    #[test]
    fn wrapper_executes_shell_syntax_and_keeps_the_exit_status() {
        use std::io::Write;
        let mut child = Command::new("sh").args(["-c", WRAPPER, "snapx", "printf '%s' 'two words' | tr a-z A-Z; exit 7"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(7));
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(output.contains("TWO WORDS"));
        assert!(output.contains("status 7"));
    }

    #[test]
    fn reports_missing_terminal_and_empty_command() {
        let list = [terminal("/definitely/missing/snapx-terminal")];
        assert!(launch_with("echo ok", &list).unwrap_err().to_string().contains("no supported terminal"));
        assert!(launch_with("   ", &list).unwrap_err().to_string().contains("empty"));
    }
}
