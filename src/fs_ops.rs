//! Filesystem primitives whose kernel interface differs between Linux and macOS.
//!
//! `rename_noreplace` publishes a name only when the destination is still absent, so a
//! concurrent writer can never have its entry replaced. `dir_path` names a directory that
//! is already held open, which lets callers enumerate it without re-resolving the path.
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// `MAXPATHLEN` from `<sys/param.h>`. `libc` does not expose it on Apple targets.
#[cfg(target_os = "macos")]
const MAXPATHLEN: usize = 1024;

fn cstr(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn unsupported(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{what} is implemented only on Linux and macOS"),
    )
}

/// Rename `from` to `to` without replacing an existing destination.
///
/// Fails with [`io::ErrorKind::AlreadyExists`] when `to` exists.
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    rename_noreplace_at(libc::AT_FDCWD, &cstr(from)?, &cstr(to)?)
}

/// Rename relative to `dir_fd` without replacing an existing destination.
///
/// Both names are resolved in `dir_fd`; pass [`libc::AT_FDCWD`] to use the process working
/// directory. Linux uses `renameat2(RENAME_NOREPLACE)`; macOS uses
/// `renameatx_np(RENAME_EXCL)`. Both are exposed by `libc` 0.2.190, so no hand-written extern
/// declaration is needed.
pub fn rename_noreplace_at(dir_fd: RawFd, from: &CStr, to: &CStr) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return linux_rename(dir_fd, from, to);
    #[cfg(target_os = "macos")]
    return macos_rename(dir_fd, from, to);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (dir_fd, from, to);
        Err(unsupported("rename_noreplace_at"))
    }
}

/// Canonicalize the existing prefix of `path` and re-append the missing components.
///
/// This is for path identity comparisons, not for `O_NOFOLLOW` traversal: it accepts
/// user-created directory symlinks. macOS `/var` and `/tmp` are resolved as part of the walk.
pub fn canonicalize_existing(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        let Some(parent) = current.parent() else {
            return path.to_path_buf();
        };
        if let Some(name) = current.file_name() {
            missing.push(name.to_os_string());
        }
        current = parent;
        if let Ok(mut real) = current.canonicalize() {
            for part in missing.iter().rev() {
                real.push(part);
            }
            return real;
        }
    }
}

/// Resolve the system symlinks that are part of every macOS temporary path.
///
/// `/var` points at `/private/var` and `/tmp` at `/private/tmp`. A component-by-component
/// `O_NOFOLLOW` walk would reject those prefixes. Resolve only these known system prefixes;
/// any other configured symlink is still rejected by the walk.
pub fn resolve_system_prefix(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Ok(rest) = path.strip_prefix("/var") {
            return Path::new("/private/var").join(rest);
        }
        if let Ok(rest) = path.strip_prefix("/tmp") {
            return Path::new("/private/tmp").join(rest);
        }
    }
    path.to_path_buf()
}

/// Absolute path of the directory held open as `fd`.
///
/// Linux reads `/proc/self/fd/N`; macOS asks the kernel with `fcntl(F_GETPATH)`. The result
/// is the on-disk spelling at the time of the call, not necessarily the configured path.
pub fn dir_path(fd: RawFd) -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    return std::fs::read_link(format!("/proc/self/fd/{fd}"));
    #[cfg(target_os = "macos")]
    return macos_dir_path(fd);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = fd;
        Err(unsupported("dir_path"))
    }
}

#[cfg(target_os = "linux")]
fn linux_rename(dir_fd: RawFd, from: &CStr, to: &CStr) -> io::Result<()> {
    let rc = unsafe {
        libc::renameat2(dir_fd, from.as_ptr(), dir_fd, to.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn macos_rename(dir_fd: RawFd, from: &CStr, to: &CStr) -> io::Result<()> {
    let rc = unsafe {
        libc::renameatx_np(dir_fd, from.as_ptr(), dir_fd, to.as_ptr(), libc::RENAME_EXCL)
    };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn macos_dir_path(fd: RawFd) -> io::Result<PathBuf> {
    let mut buffer = vec![0u8; MAXPATHLEN];
    let rc = unsafe { libc::fcntl(fd, libc::F_GETPATH, buffer.as_mut_ptr()) };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    let len = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
    buffer.truncate(len);
    Ok(PathBuf::from(std::ffi::OsString::from_vec(buffer)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::fd::AsRawFd;

    #[test]
    fn rename_publishes_only_into_an_absent_destination() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        let to = root.path().join("to");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("payload"), b"payload").unwrap();
        rename_noreplace(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read(to.join("payload")).unwrap(), b"payload");

        let second = root.path().join("second");
        fs::create_dir(&second).unwrap();
        let parent = fs::File::open(root.path()).unwrap();
        let name = cstr(Path::new("second")).unwrap();
        let renamed = cstr(Path::new("renamed-with-at")).unwrap();
        rename_noreplace_at(parent.as_raw_fd(), &name, &renamed).unwrap();
        assert!(!second.exists());
        assert!(root.path().join("renamed-with-at").is_dir());
    }

    #[test]
    fn rename_refuses_an_existing_destination() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        let to = root.path().join("to");
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(to.join("keep"), b"keep").unwrap();
        let error = rename_noreplace(&from, &to).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(to.join("keep")).unwrap(), b"keep");
        assert!(from.is_dir());
    }

    #[test]
    fn canonicalize_existing_resolves_the_prefix_and_keeps_missing_parts() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("a/b");
        assert_eq!(
            canonicalize_existing(&missing),
            root.path().canonicalize().unwrap().join("a/b")
        );
    }

    #[test]
    fn system_prefixes_are_resolved_without_touching_user_paths() {
        let user = Path::new("/Users/ada/Notes");
        assert_eq!(resolve_system_prefix(user), user);
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                resolve_system_prefix(Path::new("/var/folders/x/T/snapx")),
                PathBuf::from("/private/var/folders/x/T/snapx")
            );
            assert_eq!(
                resolve_system_prefix(Path::new("/tmp/snapx")),
                PathBuf::from("/private/tmp/snapx")
            );
        }
    }

    #[test]
    fn dir_path_resolves_an_open_directory() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let directory = fs::File::open(&nested).unwrap();
        let path = dir_path(directory.as_raw_fd()).unwrap();
        assert_eq!(
            path.canonicalize().unwrap(),
            nested.canonicalize().unwrap()
        );
    }
}
