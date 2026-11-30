//! Read same-user process information through Darwin's libproc APIs.

use super::kill::ProcessStats;
use std::ffi::{OsStr, OsString};
use std::mem::{size_of, size_of_val, MaybeUninit};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const PROC_FLAG_SYSTEM: u32 = 1;

pub(super) struct Sample {
    pub process: ProcessStats,
    pub start: u64,
    pub cpu_ticks: u64,
    pub io: Option<(u64, u64)>,
}

fn pids() -> Vec<libc::pid_t> {
    // With no buffer, Darwin returns an estimate in entries. Reads return
    // entries written, and the process list can grow between the two calls.
    let estimate = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if estimate <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0; estimate as usize + 64];
    for _ in 0..3 {
        let Ok(bytes) = libc::c_int::try_from(size_of_val(pids.as_slice())) else {
            break;
        };
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            break;
        }
        if (count as usize) < pids.len() {
            pids.truncate(count as usize);
            return pids;
        }
        pids.resize(pids.len() * 2, 0);
    }
    Vec::new()
}

fn task_info(pid: libc::pid_t) -> Option<libc::proc_taskallinfo> {
    let mut info = MaybeUninit::<libc::proc_taskallinfo>::zeroed();
    let size = size_of::<libc::proc_taskallinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // libproc reports the number of bytes initialized.
    (read == size).then(|| unsafe { info.assume_init() })
}

fn bsd_info(pid: libc::pid_t) -> Option<libc::proc_bsdinfo> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    (read == size).then(|| unsafe { info.assume_init() })
}

fn start_micros(info: &libc::proc_bsdinfo) -> u64 {
    info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
}

pub(super) fn now_micros() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_micros()
        .try_into()
        .ok()
}

#[allow(deprecated)] // The pinned libc still exposes this stable SDK ABI.
pub(super) fn ticks_per_second() -> f64 {
    // Darwin reports task CPU time in Mach absolute ticks. The timebase is
    // nanoseconds per tick, which varies across hardware.
    let mut timebase = MaybeUninit::<libc::mach_timebase_info_data_t>::uninit();
    if unsafe { libc::mach_timebase_info(timebase.as_mut_ptr()) } != 0 {
        return 0.0;
    }
    let timebase = unsafe { timebase.assume_init() };
    if timebase.numer == 0 || timebase.denom == 0 {
        return 0.0;
    }
    1_000_000_000.0 * f64::from(timebase.denom) / f64::from(timebase.numer)
}

fn total_memory() -> u64 {
    let mut bytes = 0u64;
    let mut size = size_of::<u64>();
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result == 0 && size == size_of::<u64>() {
        bytes
    } else {
        0
    }
}

fn name_from(chars: &[libc::c_char]) -> String {
    let bytes: Vec<_> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn executable_path(pid: libc::pid_t) -> Option<PathBuf> {
    let mut bytes = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe { libc::proc_pidpath(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if length <= 0 {
        return None;
    }
    bytes.truncate(
        bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len()),
    );
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.is_absolute().then_some(path)
}

/// The outer application bundle owns helpers running inside its Contents directory.
pub(super) fn bundle_path(executable: &Path) -> Option<&Path> {
    executable
        .ancestors()
        .filter(|ancestor| {
            ancestor.extension() == Some(OsStr::new("app"))
                && executable
                    .strip_prefix(ancestor)
                    .is_ok_and(|relative| relative.starts_with("Contents"))
        })
        .last()
}

fn disk_counters(pid: libc::pid_t) -> Option<(u64, u64)> {
    let mut usage = MaybeUninit::<libc::rusage_info_v2>::zeroed();
    let result =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) };
    if result != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    Some((usage.ri_diskio_bytesread, usage.ri_diskio_byteswritten))
}

fn read_sample(
    pid: libc::pid_t,
    uid: libc::uid_t,
    now: u64,
    hz: f64,
    memory: u64,
    disk: bool,
) -> Option<Sample> {
    let task = task_info(pid)?;
    let bsd = &task.pbsd;
    if bsd.pbi_uid != uid
        || bsd.pbi_ruid != uid
        || bsd.pbi_status == libc::SZOMB
        || bsd.pbi_flags & PROC_FLAG_SYSTEM != 0
    {
        return None;
    }
    let start = start_micros(bsd);
    let exe = executable_path(pid);
    let io = disk.then(|| disk_counters(pid)).flatten();
    let current = bsd_info(pid)?;
    if start_micros(&current) != start || current.pbi_uid != uid || current.pbi_ruid != uid {
        return None;
    }
    let rss_bytes = task.ptinfo.pti_resident_size;
    let cpu_ticks = task
        .ptinfo
        .pti_total_user
        .saturating_add(task.ptinfo.pti_total_system);
    let age = now.saturating_sub(start) as f64 / 1_000_000.0;
    let comm = exe
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            let name = name_from(&bsd.pbi_name);
            if name.is_empty() {
                name_from(&bsd.pbi_comm)
            } else {
                name
            }
        });
    Some(Sample {
        process: ProcessStats {
            pid: bsd.pbi_pid,
            ppid: bsd.pbi_ppid,
            comm,
            cmdline: String::new(),
            exe,
            rss_bytes,
            cpu_percent: if age > 0.05 && hz > 0.0 {
                (cpu_ticks as f64 * 100.0 / hz / age) as f32
            } else {
                0.0
            },
            ram_percent: if memory > 0 {
                (rss_bytes as f64 * 100.0 / memory as f64) as f32
            } else {
                0.0
            },
            uid,
        },
        start,
        cpu_ticks,
        io,
    })
}

pub(super) fn snapshot(disk: bool) -> Vec<Sample> {
    let uid = unsafe { libc::getuid() };
    let own_pid = unsafe { libc::getpid() };
    let now = now_micros().unwrap_or_default();
    let hz = ticks_per_second();
    let memory = total_memory();
    pids()
        .into_iter()
        .filter(|&pid| pid > 1 && pid != own_pid)
        .filter_map(|pid| read_sample(pid, uid, now, hz, memory, disk))
        .collect()
}

pub(super) fn preview_details(pid: u32) -> Option<(u64, Option<PathBuf>)> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|&pid| pid > 1)?;
    let uid = unsafe { libc::getuid() };
    let before = bsd_info(pid)?;
    if before.pbi_uid != uid || before.pbi_ruid != uid || before.pbi_status == libc::SZOMB {
        return None;
    }
    let path = executable_path(pid);
    let after = bsd_info(pid)?;
    let start = start_micros(&before);
    (start_micros(&after) == start && after.pbi_uid == uid && after.pbi_ruid == uid)
        .then_some((start, path))
}

/// Read-only metadata for sockets visible to nettop, including other users and
/// system services. This does not widen snapshot() or any process-control API.
pub(super) fn network_details(pid: u32) -> Option<(u64, u32, Option<PathBuf>)> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|&pid| pid > 0)?;
    let before = bsd_info(pid)?;
    if before.pbi_status == libc::SZOMB { return None; }
    let path = executable_path(pid);
    let after = bsd_info(pid)?;
    let start = start_micros(&before);
    (start_micros(&after) == start && before.pbi_uid == after.pbi_uid)
        .then_some((start, before.pbi_uid, path))
}
