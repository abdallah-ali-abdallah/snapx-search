//! Parent-death handling for child processes the engine owns.
//!
//! Linux ties the child to its parent with `PR_SET_PDEATHSIG`, so the kernel terminates the
//! child if the launcher dies without cleaning up. macOS uses a small forked guardian with
//! kernel process-exit notifications. It closes inherited descriptors, so it cannot retain
//! pipes or index locks, and exits when either the owner or the owned process exits.
use std::process::Command;

/// Configure `command` so the child does not outlive the launcher.
///
/// `parent` is the launcher's pid, captured before spawning. `new_process_group` puts the child
/// in its own process group so a terminal signal does not reach it.
pub fn configure(command: &mut Command, parent: u32, new_process_group: bool) {
    configure_with_signal(command, parent, new_process_group, libc::SIGTERM);
}

/// Configure a caller-specific Linux parent-death signal. The macOS guardian uses SIGKILL.
pub fn configure_with_signal(
    command: &mut Command,
    parent: u32,
    new_process_group: bool,
    linux_death_signal: libc::c_int,
) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // `pre_exec` runs after fork and before exec, where only async-signal-safe calls are
        // allowed; setpgid, prctl and getppid qualify.
        unsafe {
            command.pre_exec(move || {
                if new_process_group && libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, linux_death_signal) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The launcher may have exited between fork and prctl; the death signal is
                // already queued in that case, so refuse to exec at all.
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::other("launcher exited"));
                }
                Ok(())
            });
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = linux_death_signal;
        use std::os::unix::process::CommandExt;
        // After fork, the guardian executes libc calls only; it never enters Rust's
        // allocator, logger, locks or destructor machinery inherited from other threads.
        unsafe {
            command.pre_exec(move || macos_guard(parent, new_process_group));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (command, parent, new_process_group, linux_death_signal);
    }
}

#[cfg(target_os = "macos")]
unsafe fn macos_guard(parent: u32, new_process_group: bool) -> std::io::Result<()> {
    let child = libc::getpid();
    if libc::getppid() as u32 != parent {
        return Err(std::io::Error::other("launcher exited"));
    }
    if new_process_group && libc::setpgid(0, 0) != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guardian = libc::fork();
    if guardian < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if guardian == 0 {
        let target = if new_process_group { -child } else { child };
        // Keep the monitor outside the owned runtime's group: TERM of that group
        // must not disable monitoring before the runtime finishes shutting down.
        if libc::setpgid(0, 0) != 0 {
            if libc::getppid() == child {
                libc::kill(target, libc::SIGKILL);
            }
            libc::_exit(1);
        }
        // kqueue descriptors are not inherited across fork on Darwin. Create the
        // queue here, then verify the owned process still has its original owner.
        let queue = libc::kqueue();
        if queue < 0 || !close_guardian_descriptors(queue) {
            if libc::getppid() == child {
                libc::kill(target, libc::SIGKILL);
            }
            libc::_exit(1);
        }
        let changes = [parent as libc::pid_t, child].map(|pid| libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        });
        let registered = libc::kevent(
            queue,
            changes.as_ptr(),
            2,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        );
        let mut info = std::mem::zeroed::<libc::proc_bsdinfo>();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = libc::proc_pidinfo(
            child,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut _,
            size,
        );
        // Reparenting detects an owner exit before registration, including pid reuse.
        if registered < 0 || read != size || info.pbi_ppid != parent {
            if libc::getppid() == child {
                libc::kill(target, libc::SIGKILL);
            }
            libc::_exit(1);
        }
        loop {
            let mut event = std::mem::zeroed::<libc::kevent>();
            let count = libc::kevent(queue, std::ptr::null(), 0, &mut event, 1, std::ptr::null());
            if count < 0 {
                if *libc::__error() == libc::EINTR {
                    continue;
                }
                if libc::getppid() == child {
                    libc::kill(target, libc::SIGKILL);
                }
                libc::_exit(1);
            }
            if count == 1 {
                if event.ident == parent as libc::uintptr_t && libc::getppid() == child {
                    libc::kill(target, libc::SIGKILL);
                }
                libc::_exit(0);
            }
        }
    }
    // The original parent can exit while the guardian is being created.
    if libc::getppid() as u32 != parent {
        return Err(std::io::Error::other("launcher exited"));
    }
    Ok(())
}

// Enumerate the guardian's actual descriptors rather than issuing close() up to
// RLIMIT_NOFILE (245,760 on a typical Mac). mmap avoids inherited allocator locks.
#[cfg(target_os = "macos")]
unsafe fn close_guardian_descriptors(queue: libc::c_int) -> bool {
    let pid = libc::getpid();
    let needed = libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0);
    if needed <= 0 {
        return false;
    }
    let size = needed as usize + 16 * std::mem::size_of::<libc::proc_fdinfo>();
    let buffer = libc::mmap(
        std::ptr::null_mut(),
        size,
        libc::PROT_READ | libc::PROT_WRITE,
        libc::MAP_ANON | libc::MAP_PRIVATE,
        -1,
        0,
    );
    if buffer == libc::MAP_FAILED {
        return false;
    }
    let read = libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, buffer, size as libc::c_int);
    if read > 0 {
        let entries = buffer.cast::<libc::proc_fdinfo>();
        for index in 0..read as usize / std::mem::size_of::<libc::proc_fdinfo>() {
            let fd = (*entries.add(index)).proc_fd;
            if fd != queue {
                libc::close(fd);
            }
        }
    }
    libc::munmap(buffer, size);
    read > 0 && (read as usize) < size
}
