//! Running the system's tools that read files: vips or ffmpeg for pictures, poppler for PDFs, unzip for docx and odt,
//! catdoc or antiword for old .doc files, ffmpeg for sound and video.

use std::env;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

/// Why a file couldn't be read.
#[derive(Clone, Debug)]
pub enum ExtractError {
    Unreadable(String),
    TooSmall(u32, u32),
    Locked,
    Empty(String),
    /// Not for the index after all, once read (code that a program made, or that holds a private key).
    LeftOut(String),
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "unreadable: {why}"),
            Self::TooSmall(width, height) => write!(f, "small image {width}×{height}"),
            Self::Locked => f.write_str("password-protected"),
            Self::Empty(why) | Self::LeftOut(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ExtractError {}

pub type Result<T> = std::result::Result<T, ExtractError>;

/// `name` on $PATH, or in the usual places (a helper launched by a desktop session may get a short PATH).
pub fn path(name: &str) -> Option<PathBuf> {
    // Installed previews must use the version shipped with the running app,
    // even when Finder supplies no shell PATH or another version is installed.
    #[cfg(target_os = "macos")]
    if let Some(path) = env::current_exe().ok().and_then(|exe| bundled_path(&exe, name)) {
        return Some(path);
    }
    let paths = env::var("PATH").unwrap_or_default();
    // An isolated Calibre install can live with Snapx without changing the desktop PATH.
    if name == "ebook-convert" {
        let bundled = crate::paths::support().join("calibre/ebook-convert");
        if is_executable(&bundled) { return Some(bundled); }
    }
    let found = paths
        .split(':')
        .filter(|dir| !dir.is_empty())
        .chain(["/usr/bin", "/usr/local/bin", "/bin", "/snap/bin"])
        // Finder/LaunchServices does not inherit the user's shell PATH on Apple Silicon.
        .chain(cfg!(target_os = "macos").then_some("/opt/homebrew/bin"))
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| is_executable(candidate));
    found
}

pub(crate) fn bundled_path(executable: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || Path::new(name).components().count() != 1 || name == "." || name == ".." {
        return None;
    }
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    let candidate = macos.join(name);
    is_executable(&candidate).then_some(candidate)
}

/// Construct a helper command with the same resolution used by extraction.
pub fn command(name: &str) -> Command {
    Command::new(path(name).unwrap_or_else(|| PathBuf::from(name)))
}

#[cfg(test)]
mod bundle_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn helpers_follow_the_app_after_relocation_and_reject_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("A space العربية.app");
        let bin = app.join("Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        let tool = bin.join("ffmpeg");
        std::fs::write(&tool, "fixture").unwrap();
        assert!(bundled_path(&bin.join("snapx-quick"), "ffmpeg").is_none());
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(bundled_path(&bin.join("snapx-quick"), "ffmpeg"), Some(tool));
        for name in ["../ffmpeg", "/usr/bin/ffmpeg", "..", ""] {
            assert!(bundled_path(&bin.join("snapx"), name).is_none());
        }
        let moved = dir.path().join("Moved.app");
        std::fs::rename(app, &moved).unwrap();
        let bin = moved.join("Contents/MacOS");
        assert_eq!(bundled_path(&bin.join("snapx"), "ffmpeg"), Some(bin.join("ffmpeg")));
    }
}

pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

pub struct Output {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.status == 0
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// The last line of a tool's complaint, for an error message.
    pub fn complaint(&self) -> String {
        self.stderr.lines().rev().find(|line| !line.trim().is_empty()).map(String::from)
            .unwrap_or_else(|| format!("exit status {}", self.status))
    }
}

/// Runs `name` and collects what it prints (both pipes at once, so neither fills up and stalls the tool).
pub fn run<S: AsRef<std::ffi::OsStr>>(name: &str, arguments: &[S]) -> Result<Output> {
    let executable =
        path(name).ok_or_else(|| ExtractError::Unreadable(format!("needs {name}, which isn't installed")))?;
    let mut child = Command::new(executable)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ExtractError::Unreadable(format!("can't run {name}: {error}")))?;
    let mut errors = child.stderr.take().expect("piped");
    let drain = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = errors.read_to_end(&mut text);
        text
    });
    let mut stdout = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_end(&mut stdout);
    }
    let stderr = drain.join().unwrap_or_default();
    let status = child.wait().map(|status| status.code().unwrap_or(-1)).unwrap_or(-1);
    Ok(Output { status, stdout, stderr: String::from_utf8_lossy(&stderr).trim().to_string() })
}
