//! Bounded, cancellable subprocesses for the HEIF decoder.
use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, mpsc},
    thread,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;

const MAX_OUTPUT: usize = 4 * 1024 * 1024;

// Keep the group leader unreaped until group cleanup, so its PID cannot be reused.
struct OwnedChild {
    child: Child,
    owned: bool,
}

impl OwnedChild {
    fn exited(&mut self) -> io::Result<bool> {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(libc::P_PID, self.child.id() as libc::id_t, &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT)
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) { return Ok(false); }
            if error.raw_os_error() == Some(libc::ECHILD) { self.owned = false; }
            return Err(error);
        }
        Ok(unsafe { info.si_pid() } != 0)
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        if !self.owned { return Err(io::Error::other("decoder process is no longer owned")); }
        #[cfg(target_os = "linux")]
        let target = -(self.child.id() as i32);
        #[cfg(not(target_os = "linux"))]
        let target = self.child.id() as i32;
        if unsafe { libc::kill(target, libc::SIGKILL) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) { return Err(error); }
        }
        let result = self.child.wait();
        self.owned = false;
        result
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.owned {
            let _ = self.finish();
        }
    }
}

fn collect(mut reader: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            let mut output = Vec::new();
            let mut buffer = [0; 8192];
            let mut overflow = false;
            loop {
                let n = reader.read(&mut buffer)?;
                if n == 0 { break; }
                let keep = n.min(MAX_OUTPUT.saturating_sub(output.len()));
                output.extend_from_slice(&buffer[..keep]);
                overflow |= keep != n;
            }
            if overflow { return Err(io::Error::other("decoder output exceeded limit")); }
            Ok(output)
        })();
        let _ = send.send(result);
    });
    receive
}

pub fn run(mut command: Command, timeout: Duration, cancel: &AtomicBool) -> io::Result<Output> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::other("operation cancelled"));
    }
    #[cfg(target_os = "linux")]
    let spawned = command.process_group(0).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    #[cfg(not(target_os = "linux"))]
    let spawned = command.stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = spawned?;
    let stdout = collect(child.stdout.take().expect("piped stdout"));
    let stderr = collect(child.stderr.take().expect("piped stderr"));
    let mut child = OwnedChild { child, owned: true };
    let started = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("operation cancelled"));
        }
        if started.elapsed() >= timeout {
            return Err(io::Error::other("operation timed out"));
        }
        if child.exited()? { break child.finish()?; }
        thread::sleep(Duration::from_millis(20));
    };
    let receive = |pipe: mpsc::Receiver<io::Result<Vec<u8>>>| {
        pipe.recv_timeout(Duration::from_secs(2))
            .map_err(|_| io::Error::other("decoder output did not close"))?
    };
    Ok(Output { status, stdout: receive(stdout)?, stderr: receive(stderr)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_output_and_preserves_exit_status() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf result; printf problem >&2; exit 7"]);
        let output = run(command, Duration::from_secs(3), &AtomicBool::new(false)).unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"result");
        assert_eq!(output.stderr, b"problem");
    }

    #[test]
    fn cancellation_timeout_and_output_are_bounded() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 20"]);
        assert!(run(command, Duration::from_millis(100), &AtomicBool::new(false))
            .unwrap_err().to_string().contains("timed out"));
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        assert!(run(command, Duration::from_secs(3), &AtomicBool::new(true))
            .unwrap_err().to_string().contains("cancelled"));
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 5000000 /dev/zero"]);
        assert!(run(command, Duration::from_secs(3), &AtomicBool::new(false))
            .unwrap_err().to_string().contains("output exceeded"));
    }
}
