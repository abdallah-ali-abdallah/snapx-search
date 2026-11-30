//! Agent actions through the JSON protocol, with an isolated Omarchy command.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use serde_json::{json, Value};

fn script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn protocol_executes_literal_prompts_and_reports_errors() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let output = dir.path().join("args");
    script(&bin, "omarchy-agent", &format!("printf '%s\\n' \"$@\" > '{}'", output.display()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["serve", "--index"]).arg(dir.path().join("index"))
        .env("HOME", dir.path()).env("SNAPX_ROOT", dir.path())
        .env("PATH", &bin).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output_pipe = BufReader::new(child.stdout.take().unwrap());
    let mut run = |prompt: &str| -> Value {
        writeln!(input, "{}", json!({"id":1, "op":"launcher_execute", "action":{"type":"agent", "prompt":prompt}})).unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output_pipe.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let prompt = "--inline; $(touch unsafe) صور البحر";
    assert_eq!(run(prompt)["ok"], true);
    assert_eq!(std::fs::read_to_string(&output).unwrap(), format!("--prompt\n{prompt}\n"));
    assert!(!dir.path().join("unsafe").exists());
    script(&bin, "omarchy-agent", "echo 'Choose default agent with: omarchy default agent <name>' >&2; exit 1");
    assert!(run("hello")["error"].as_str().unwrap().contains("Choose default agent"));
    std::fs::remove_file(bin.join("omarchy-agent")).unwrap();
    assert!(run("hello")["error"].as_str().unwrap().contains("Omarchy"));
    assert!(run("   ")["error"].as_str().unwrap().contains("empty"));
    drop(run);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn installed_omarchy_builds_the_omp_command_without_running_an_agent() {
    let original = Path::new("/usr/share/omarchy/bin/omarchy-agent");
    if !original.exists() { return; }
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(original, bin.join("omarchy-agent")).unwrap();
    script(&bin, "omarchy-default-agent", "printf 'omp\\n'");
    script(&bin, "omarchy-cmd-missing", "exit 1");
    let output = dir.path().join("terminal-args");
    script(&bin, "omarchy-launch-tui", &format!("printf '%s\\n' \"$@\" > '{}'", output.display()));
    let prompt = "--inline";
    let status = Command::new(bin.join("omarchy-agent")).args(["--prompt", prompt])
        .env("HOME", dir.path()).env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .current_dir(dir.path()).status().unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(output).unwrap(), "--app-id=org.omarchy.agent\nomp\n--auto-approve\n--\n--inline\n");
}
