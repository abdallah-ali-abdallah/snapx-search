//! Launch the configured Omarchy agent with a literal prompt.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use anyhow::{bail, Context, Result};

// Omarchy's public prompt wrapper treats a first argument of `--inline` as a
// flag. The underlying agent command accepts --prompt followed by any value,
// including that exact string, and delegates terminal selection to Omarchy.
fn launch_with(prompt: &str, executable: &Path) -> Result<()> {
    launch_with_deadline(prompt, executable, Duration::from_millis(500))
}

fn launch_with_deadline(prompt: &str, executable: &Path, wait: Duration) -> Result<()> {
    if prompt.trim().is_empty() { bail!("agent prompt is empty"); }
    let mut child = Command::new(executable).arg("--prompt").arg(prompt)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .spawn().context("Could not start Omarchy's agent launcher; make sure Omarchy is installed")?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let _ = (&mut stderr).take(4096).read_to_end(&mut captured);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        let _ = send.send(String::from_utf8_lossy(&captured).trim().to_owned());
    });
    let deadline = Instant::now() + wait;
    loop {
        match child.try_wait().context("checking Omarchy's agent launcher")? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let detail = receive.recv_timeout(Duration::from_millis(100)).unwrap_or_default();
                if detail.is_empty() { bail!("Omarchy could not launch the agent ({status})"); }
                bail!("Omarchy could not launch the agent: {detail}");
            }
            None if Instant::now() >= deadline => {
                // Some terminals stay alive until their window closes. Reap them
                // later without making the panel wait for the agent session.
                std::thread::spawn(move || { let _ = child.wait(); });
                return Ok(());
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

pub fn launch(prompt: &str) -> Result<()> {
    launch_with(prompt, Path::new("omarchy-agent"))
}

// Omarchy's agent launcher is Linux-specific until a macOS provider exists.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn launch_passes_prompt_as_one_literal_argument() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("args");
        let launcher = script(dir.path(), "omarchy-agent", &format!("printf '%s\\n' \"$@\" > '{}'", output.display()));
        for prompt in ["--inline", "صور البحر $(echo unsafe) 'quotes'\nnext"] {
            // Give a loaded test machine time to start the fixture script before the
            // product's 500 ms "still running" path treats it as an interactive terminal.
            launch_with_deadline(prompt, &launcher, Duration::from_secs(5)).unwrap();
            assert_eq!(std::fs::read_to_string(&output).unwrap(), format!("--prompt\n{prompt}\n"));
        }
    }

    #[test]
    fn reports_empty_missing_and_failed_launcher() {
        let dir = tempfile::tempdir().unwrap();
        assert!(launch_with("  ", Path::new("/missing")).unwrap_err().to_string().contains("empty"));
        assert!(format!("{:#}", launch_with("hello", Path::new("/missing")).unwrap_err()).contains("Omarchy"));
        let launcher = script(dir.path(), "failure", "echo 'Choose default agent with: omarchy default agent <name>' >&2; exit 1");
        let error = format!("{:#}", launch_with_deadline("hello", &launcher, Duration::from_secs(5)).unwrap_err());
        assert!(error.contains("Choose default agent"), "{error}");
    }

    #[test]
    fn running_terminal_does_not_block_the_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = script(dir.path(), "slow", "sleep 2");
        let start = std::time::Instant::now();
        launch_with("hello", &launcher).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_millis(1500));
    }
}
