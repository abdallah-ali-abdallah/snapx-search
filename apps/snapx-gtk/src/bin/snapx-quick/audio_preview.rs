//! Supervised audio preview. The child is owned by the selection and never invokes a shell.
//!
//! GTK's GStreamer backend can abort on some tagged audio files. Keep audio playback in a
//! separate process so a broken decoder cannot take down the search UI.
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::process::{Child, Command, ExitStatus, Stdio};

/// Cap malformed index timestamps without passing infinity or an enormous value to ffplay.
const MAX_START_SECONDS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

fn start_seconds(seconds: Option<f64>) -> f64 {
    match seconds {
        Some(value) if value.is_finite() && value > 0.0 => value.min(MAX_START_SECONDS),
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Finished,
    Failed,
}

pub struct AudioPreview {
    child: Child,
    paused: bool,
    exit: Option<ExitStatus>,
    stderr: Arc<Mutex<Vec<u8>>>,
    reader: Option<std::thread::JoinHandle<()>>,
    offset: f64,
    elapsed: Duration,
    playing_since: Option<Instant>,
}

impl AudioPreview {
    /// Start immediately; call `state` from the UI timer to detect startup/decode errors.
    pub fn start_volume(path: &Path, seconds: Option<f64>, volume: f64) -> io::Result<Self> {
        let executable = snapx::tools::path("ffplay")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "ffplay is not installed"))?;
        Self::start_with_volume(&executable, path, seconds, volume)
    }

    #[cfg(test)]
    fn start_with(executable: impl AsRef<std::ffi::OsStr>, path: &Path, seconds: Option<f64>) -> io::Result<Self> {
        Self::start_with_volume(executable, path, seconds, 1.0)
    }

    fn start_with_volume(executable: impl AsRef<std::ffi::OsStr>, path: &Path, seconds: Option<f64>, volume: f64) -> io::Result<Self> {
        let mut command = Command::new(executable);
        let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
        command.args(["-nodisp", "-vn", "-autoexit", "-nostats", "-loglevel", "error", "-volume"])
            .arg(format!("{:.0}", volume * 100.0))
            .arg("-ss")
            .arg(format!("{:.3}", start_seconds(seconds)))
            .arg("-i")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // Kernel ETXTBSY can be transient during installation/replacement. Other
        // failures stay immediate; retrying never changes the literal player arguments.
        let mut attempt = 0;
        let mut child = loop {
            match command.spawn() {
                Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) && attempt < 9 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => break result?,
            }
        };
        let Some(mut stderr) = child.stderr.take() else {
            let _ = child.kill(); let _ = child.wait();
            return Err(io::Error::other("ffplay stderr unavailable"));
        };
        const MAX_ERROR_BYTES: usize = 4096;
        let errors = Arc::new(Mutex::new(Vec::new()));
        let captured = errors.clone();
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buffer) {
                if n == 0 { break; }
                let mut errors = captured.lock().unwrap();
                let remaining = MAX_ERROR_BYTES.saturating_sub(errors.len());
                errors.extend_from_slice(&buffer[..n.min(remaining)]);
            }
        });
        Ok(Self { child, paused: false, exit: None, stderr: errors, reader: Some(reader),
            offset: start_seconds(seconds), elapsed: Duration::ZERO, playing_since: Some(Instant::now()) })
    }

    pub fn error_detail(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).trim().to_string()
    }

    /// Poll without blocking. A nonzero exit is a failed preview, not successful completion.
    pub fn state(&mut self) -> io::Result<PlaybackState> {
        if self.exit.is_none() {
            self.exit = self.child.try_wait()?;
        }
        if self.exit.is_some() {
            self.freeze_clock();
            if self.reader.as_ref().is_some_and(|reader| !reader.is_finished()) {
                return Ok(PlaybackState::Playing);
            }
            self.reader.take();
        }
        Ok(match self.exit {
            Some(status) if status.success() && self.error_detail().is_empty() => PlaybackState::Finished,
            Some(_) => PlaybackState::Failed,
            None if self.paused => PlaybackState::Paused,
            None => PlaybackState::Playing,
        })
    }

    /// Toggle the running child without affecting any other process.
    pub fn toggle_pause(&mut self) -> io::Result<PlaybackState> {
        match self.state()? {
            PlaybackState::Playing | PlaybackState::Paused => {},
            state => return Ok(state),
        }
        if self.exit.is_some() { return self.state(); }
        let signal = if self.paused { libc::SIGCONT } else { libc::SIGSTOP };
        // The unreaped Child still owns its PID; it cannot be recycled before try_wait reaps it.
        if unsafe { libc::kill(self.child.id() as libc::pid_t, signal) } != 0 {
            let error = io::Error::last_os_error();
            // A child may exit between polling and signalling; report its actual state.
            return match self.state() {
                Ok(state @ (PlaybackState::Finished | PlaybackState::Failed)) => Ok(state),
                _ => Err(error),
            };
        }
        self.paused = !self.paused;
        if self.paused { self.freeze_clock(); } else { self.playing_since = Some(Instant::now()); }
        self.state()
    }

    fn freeze_clock(&mut self) {
        if let Some(started) = self.playing_since.take() { self.elapsed += started.elapsed(); }
    }

    fn position_at(&self, now: Instant) -> f64 {
        self.offset + (self.elapsed + self.playing_since.map(|started| now.saturating_duration_since(started)).unwrap_or_default()).as_secs_f64()
    }

    /// Approximate playhead from active wall time. ffplay has no decoder-position interface;
    /// the clock stops while paused and when the owned process finishes or is stopped.
    pub fn position(&self) -> f64 { self.position_at(Instant::now()) }

    /// Stop and reap the child. Safe to call repeatedly and also called on drop.
    pub fn stop(&mut self) {
        self.freeze_clock();
        if self.exit.is_none() {
            // SIGKILL also terminates a stopped process; no resume is necessary.
            let _ = self.child.kill();
            self.exit = self.child.wait().ok();
        }
        self.reader.take();
    }
}

impl Drop for AudioPreview {
    fn drop(&mut self) { self.stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn script(body: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mock-player");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, path.to_str().unwrap().to_owned())
    }

    fn wait_for_exit(player: &mut AudioPreview) -> PlaybackState {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let state = player.state().unwrap();
            if matches!(state, PlaybackState::Finished | PlaybackState::Failed) { return state; }
            assert!(Instant::now() < deadline, "mock player did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn timestamps_are_finite_nonnegative_and_bounded() {
        assert_eq!(start_seconds(Some(2.5)), 2.5);
        assert_eq!(start_seconds(None), 0.0);
        assert_eq!(start_seconds(Some(f64::NAN)), 0.0);
        assert_eq!(start_seconds(Some(f64::INFINITY)), 0.0);
        assert_eq!(start_seconds(Some(-1.0)), 0.0);
        assert_eq!(start_seconds(Some(f64::MAX)), MAX_START_SECONDS);
    }

    #[test]
    fn volume_is_bounded_and_passed_as_a_literal_player_argument() {
        let (dir, exe) = script("printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args\"; exit 0");
        let mut player = AudioPreview::start_with_volume(&exe, Path::new("fixture.wav"), None, 0.35).unwrap();
        assert_eq!(wait_for_exit(&mut player), PlaybackState::Finished);
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        assert!(args.contains("-volume\n35\n-ss\n"));
    }

    #[test]
    fn playhead_tracks_seek_offset_and_freezes_on_pause_and_stop() {
        let (_dir, exe) = script("exec sleep 30");
        let mut player=AudioPreview::start_with(&exe,Path::new("fixture"),Some(12.5)).unwrap();
        let now=Instant::now();
        player.elapsed=Duration::from_secs(1);
        player.playing_since=Some(now-Duration::from_secs(2));
        assert_eq!(player.position_at(now),15.5);
        assert_eq!(player.toggle_pause().unwrap(),PlaybackState::Paused);
        let paused=player.position();
        assert_eq!(player.position_at(now+Duration::from_secs(100)),paused);
        assert_eq!(player.toggle_pause().unwrap(),PlaybackState::Playing);
        assert!(player.position_at(Instant::now()+Duration::from_secs(10))>=paused+10.0);
        player.stop();
        let stopped=player.position();
        assert_eq!(player.position_at(Instant::now()+Duration::from_secs(100)),stopped);
    }

    #[test]
    fn player_receives_literal_path_and_timestamp_without_a_shell() {
        let (dir, exe) = script("printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args\"; exit 0");
        let path = Path::new("a file;$(touch never).mp3");
        let mut player = AudioPreview::start_with(&exe, path, Some(12.5)).unwrap();
        assert_eq!(wait_for_exit(&mut player), PlaybackState::Finished);
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        assert!(args.contains("-ss\n12.500\n-i\na file;$(touch never).mp3\n"));
    }

    #[test]
    fn distinguishes_failure_and_reaps_a_paused_child() {
        let (_dir, exe) = script("exit 7");
        let mut player = AudioPreview::start_with(&exe, Path::new("x"), None).unwrap();
        assert_eq!(wait_for_exit(&mut player), PlaybackState::Failed);
        let (_dir, exe) = script("exec sleep 30");
        let mut player = AudioPreview::start_with(&exe, Path::new("x"), None).unwrap();
        assert_eq!(player.toggle_pause().unwrap(), PlaybackState::Paused);
        assert_eq!(player.toggle_pause().unwrap(), PlaybackState::Playing);
        assert_eq!(player.toggle_pause().unwrap(), PlaybackState::Paused);
        player.stop();
        assert_eq!(player.state().unwrap(), PlaybackState::Failed);
    }

    #[test]
    fn ffplay_error_output_is_failure_even_if_exit_code_is_zero() {
        let (_dir, exe) = script("echo decoder-error >&2; exit 0");
        let mut player = AudioPreview::start_with(&exe, Path::new("bad"), None).unwrap();
        assert_eq!(wait_for_exit(&mut player), PlaybackState::Failed);
        assert_eq!(player.error_detail(), "decoder-error");
    }
}
