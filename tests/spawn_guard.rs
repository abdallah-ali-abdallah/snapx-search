//! Exercise ownership with a foreign executable, as used by the managed Decision runtime.
use std::{
    fs::OpenOptions,
    os::fd::AsRawFd,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn guardian_owner_fixture() {
    let Some(path) = std::env::var_os("SNAPX_GUARD_FIXTURE") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))
        .unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let mut command = Command::new("/bin/sleep");
    command
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    snapx::spawn_guard::configure(&mut command, std::process::id(), true);
    let mut child = command.spawn().unwrap();
    let pending = path.with_extension("pid.pending");
    std::fs::write(&pending, child.id().to_string()).unwrap();
    std::fs::rename(pending, path).unwrap();
    let _ = child.wait();
}

#[test]
fn foreign_workers_exit_with_their_owner_and_guardians_release_inherited_locks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("child.pid");
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "guardian_owner_fixture", "--nocapture"])
        .env("SNAPX_GUARD_FIXTURE", &path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        if Instant::now() >= deadline {
            let _ = parent.kill();
            panic!("guard fixture did not start");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = std::fs::read_to_string(&path).unwrap();
    parent.kill().unwrap();
    parent.wait().unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let status = Command::new("/bin/ps")
            .args(["-p", pid.trim(), "-o", "stat="])
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&status.stdout);
        let stopped = status.trim().is_empty() || status.trim().starts_with('Z');
        let released = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        if stopped && released {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "foreign worker or inherited lock survived owner exit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
