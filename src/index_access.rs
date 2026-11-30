//! Lifetime lock for cooperating Snapx processes in one user profile. This does not lock SQLite
//! against external programs, older Snapx versions, or a different home directory.
use std::{fs::{self, File, OpenOptions}, io, os::{fd::AsRawFd, unix::fs::OpenOptionsExt}, path::Path};
use anyhow::{bail, Context, Result};

fn acquire(path: &Path, exclusive: bool) -> Result<File> {
    fs::create_dir_all(path.parent().context("index lock has no parent")?)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW).open(path)?;
    let operation = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
    if unsafe { libc::flock(lock.as_raw_fd(), operation | libc::LOCK_NB) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            bail!(if exclusive { "Snapx is using the index; quit all Snapx apps, CLI and MCP servers first" }
                else { "Snapx index maintenance is in progress; try again afterwards" });
        }
        return Err(error.into());
    }
    Ok(lock)
}
fn lock_path() -> std::path::PathBuf { crate::paths::state().join("index-access.lock") }

/// Hold for the whole lifetime of an index-using process, before opening any index store.
pub fn shared() -> Result<File> { acquire(&lock_path(), false) }
/// Nonblocking: the operator must first stop every cooperating process.
pub fn exclusive() -> Result<File> { acquire(&lock_path(), true) }

/// Used by the detached maintenance helper after the desktop has initiated shutdown.
pub fn exclusive_wait(timeout: std::time::Duration) -> Result<File> {
    let path = lock_path();
    fs::create_dir_all(path.parent().context("index lock has no parent")?)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW).open(path)?;
    let started = std::time::Instant::now();
    loop {
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 { return Ok(lock); }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock { return Err(error.into()); }
        if started.elapsed() >= timeout { bail!("Snapx index users did not stop; quit all Snapx and MCP processes"); }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub fn result_path() -> std::path::PathBuf { crate::paths::state().join("database-maintenance-result.txt") }
pub fn log_path() -> std::path::PathBuf { crate::paths::state().join("database-maintenance.log") }

/// Persist the outcome before attempting to restart the desktop.
pub fn write_result(message: &str) -> Result<()> {
    use std::io::Write;
    let path = result_path(); let parent = path.parent().context("result path has no parent")?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".database-result-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(message.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(temp); }
    result
}

/// Consume the most recent maintenance result when the desktop displays it.
pub fn take_result() -> Result<Option<String>> {
    let path = result_path();
    match fs::read_to_string(&path) {
        Ok(text) => { fs::remove_file(path)?; Ok(Some(text)) },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_users_prevent_maintenance_and_maintenance_blocks_new_users() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("lock");
        let first = acquire(&path, false).unwrap();
        let second = acquire(&path, false).unwrap();
        assert!(acquire(&path, true).is_err());
        drop(first); drop(second);
        // A concurrent test can fork between our drop and its exec; that child briefly inherits
        // the lock descriptor. Give the descriptor up to a second to be released by exec.
        let maintenance = (0..200).find_map(|_| match acquire(&path, true) {
            Ok(lock) => Some(lock),
            Err(_) => { std::thread::sleep(std::time::Duration::from_millis(5)); None }
        }).expect("the exclusive lock is available once every shared user closed it");
        assert!(acquire(&path, false).is_err());
        drop(maintenance);
        assert!(acquire(&path, false).is_ok());
    }
}
