//! Sample resource use for the launcher's explicit process-monitor shortcuts.
use crate::quick::{
    apps::AppEntry,
    kill,
    launcher::{Action, Row},
};
use std::{collections::HashMap, time::{Duration, Instant}};
#[cfg(any(not(target_os = "macos"), test))]
use std::{io::{BufRead, BufReader}, process::{Command, Stdio}};
#[cfg(not(target_os = "macos"))]
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Cpu,
    Ram,
    Disk,
    Net,
}

pub fn parse_query(query: &str) -> Option<Resource> {
    match query.trim().to_ascii_lowercase().as_str() {
        "cpu:" => Some(Resource::Cpu),
        "ram:" => Some(Resource::Ram),
        "disk:" => Some(Resource::Disk),
        "net:" => Some(Resource::Net),
        _ => None,
    }
}

/// Values shown in the selected app's resource preview.
pub fn preview_metrics(resource: Resource, subtitle: &str) -> Vec<(&'static str, String)> {
    let fields: Vec<_> = subtitle.split(" · ").collect();
    let value = |prefix: &str| fields.iter().find_map(|field| field.strip_prefix(prefix))
        .unwrap_or("Unavailable").to_string();
    match resource {
        Resource::Cpu => vec![("CPU usage", value("CPU: "))],
        Resource::Ram => vec![("Memory usage", value("RAM: "))],
        Resource::Disk => {
            let mut read = value("Read: ");
            let mut write = value("Write: ");
            if fields.contains(&"partial") {
                read.push_str(" (partial)");
                write.push_str(" (partial)");
            }
            vec![("Read speed", read), ("Write speed", write)]
        }
        Resource::Net => vec![("↓ Download", value("Down: ")), ("↑ Upload", value("Up: "))],
    }
}

/// CPU and memory values in either kill-list ordering. CPU is a lifetime average.
pub fn kill_preview_metrics(subtitle: &str) -> Vec<(&'static str, String)> {
    let fields: Vec<_> = subtitle.split(" · ").collect();
    let value = |prefix: &str| fields.iter().find_map(|field| field.strip_prefix(prefix))
        .unwrap_or("Unavailable").to_string();
    vec![("CPU average", value("CPU: ")), ("Memory usage", value("RAM: "))]
}

/// Read only processes still present and retain their identities across both reads.
pub fn process_preview_details(pids: &[u32]) -> (Vec<(u32, u64)>, Vec<String>) {
    let mut identities = Vec::new();
    let mut paths = Vec::new();
    let mut pids = pids.to_vec();
    pids.sort_unstable();
    pids.dedup();
    for pid in pids {
        let Some((start, path)) = read_preview_details(pid) else { continue };
        identities.push((pid, start));
        if let Some(path) = path { paths.push(path.to_string_lossy().into_owned()); }
    }
    paths.sort();
    paths.dedup();
    (identities, paths)
}

#[cfg(target_os = "macos")]
use super::process_macos::preview_details as read_preview_details;

#[cfg(not(target_os = "macos"))]
fn read_preview_details(pid: u32) -> Option<(u64, Option<std::path::PathBuf>)> {
    let before = counters(pid)?;
    let path = fs::read_link(format!("/proc/{pid}/exe")).ok();
    counters(pid).is_some_and(|after| before.start == after.start).then_some((before.start, path))
}

/// Bundle roots to display alongside the real executable paths on macOS.
pub fn application_bundles(paths: &[String]) -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        let mut bundles: Vec<_> = paths.iter()
            .filter_map(|path| super::process_macos::bundle_path(std::path::Path::new(path)))
            .map(|path| path.to_string_lossy().into_owned()).collect();
        bundles.sort_unstable();
        bundles.dedup();
        bundles
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = paths;
        Vec::new()
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn elapsed_uptime(processes: &[(u32, u64)], boot_seconds: f64, ticks_per_second: f64) -> Option<u64> {
    if !boot_seconds.is_finite() || boot_seconds < 0.0 || !ticks_per_second.is_finite() || ticks_per_second <= 0.0 {
        return None;
    }
    let oldest = processes.iter().map(|(_, start)| *start).min()? as f64 / ticks_per_second;
    (oldest <= boot_seconds).then(|| (boot_seconds - oldest) as u64)
}

fn format_uptime(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = seconds / 3_600 % 24;
    let minutes = seconds / 60 % 60;
    let seconds = seconds % 60;
    if days > 0 { format!("{days}d {hours}h {minutes}m") }
    else if hours > 0 { format!("{hours}h {minutes}m {seconds}s") }
    else if minutes > 0 { format!("{minutes}m {seconds}s") }
    else { format!("{seconds}s") }
}

/// Age of the oldest process in a group, using the platform's process clock.
pub fn oldest_uptime(processes: &[(u32, u64)]) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let oldest = processes.iter().map(|(_, start)| *start).min()?;
        let micros = super::process_macos::now_micros()?.checked_sub(oldest)?;
        Some(format_uptime(micros / 1_000_000))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let uptime = fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse::<f64>().ok()?;
        elapsed_uptime(processes, uptime, ticks_per_second()).map(format_uptime)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    start: u64,
    ticks: u64,
    read: Option<u64>,
    write: Option<u64>,
}

#[cfg(not(target_os = "macos"))]
fn counters(pid: u32) -> Option<Counters> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat
        .get(stat.rfind(')')? + 1..)?
        .split_whitespace()
        .collect();
    let start = fields.get(19)?.parse().ok()?;
    let ticks = fields
        .get(11)?
        .parse::<u64>()
        .ok()?
        .saturating_add(fields.get(12)?.parse().ok()?);
    let io = fs::read_to_string(format!("/proc/{pid}/io")).ok();
    let value = |key: &str| {
        io.as_ref()?
            .lines()
            .find_map(|line| line.strip_prefix(key)?.trim().parse().ok())
    };
    Some(Counters {
        start,
        ticks,
        read: value("read_bytes:"),
        write: value("write_bytes:"),
    })
}

#[cfg(target_os = "macos")]
use super::process_macos::ticks_per_second;

#[cfg(not(target_os = "macos"))]
fn ticks_per_second() -> f64 {
    unsafe { libc::sysconf(libc::_SC_CLK_TCK) as f64 }
}

fn delta(a: u64, b: u64, seconds: f64) -> f64 {
    b.saturating_sub(a) as f64 / seconds
}
fn rate(n: f64) -> String {
    format!("{}/s", kill::format_ram(n.max(0.0) as u64))
}

#[cfg(any(not(target_os = "macos"), test))]
type NetworkCounters = HashMap<u32, (f64, f64)>;

/// netHogs is optional: Linux's /proc/PID/net reports a network namespace, not PID traffic.
#[cfg(not(target_os = "macos"))]
fn network_rates() -> Result<NetworkCounters, String> {
    // In rate mode netHogs always divides by a five-second window, including
    // immediately after startup. Byte totals avoid reporting that warm-up as a rate.
    let mut command = Command::new("timeout");
    command.args(["6s", "nethogs", "-t", "-C", "-v", "2", "-d", "1", "-c", "3"]);
    sample_network_command(&mut command)
}

#[cfg(any(not(target_os = "macos"), test))]
fn sample_network_command(command: &mut Command) -> Result<NetworkCounters, String> {
    let mut child = command.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Network monitoring needs netHogs and the timeout utility".to_string())?;
    let mut samples = NetworkSamples::default();
    let mut read_failed = false;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => samples.push_line(&line, Instant::now()),
                Err(_) => { read_failed = true; break; }
            }
        }
    } else {
        read_failed = true;
    }
    let status = child.wait().map_err(|_| "Could not wait for netHogs".to_string())?;
    if status.code() == Some(127) {
        return Err("Install netHogs to measure per-process network traffic".into());
    }
    if !status.success() || read_failed {
        return Err("Could not start netHogs; check its version and packet-capture permissions".into());
    }
    samples.rates()
}

/// Keep the last two frames and their receipt times, so an interval delayed by
/// scheduling is not automatically treated as exactly one second.
#[derive(Default)]
#[cfg(any(not(target_os = "macos"), test))]
struct NetworkSamples {
    previous: Option<(Instant, NetworkCounters)>,
    current: Option<(Instant, NetworkCounters)>,
}

#[cfg(any(not(target_os = "macos"), test))]
impl NetworkSamples {
    fn push_line(&mut self, line: &str, now: Instant) {
        if line.starts_with("Refreshing:") {
            self.previous = self.current.take();
            self.current = Some((now, HashMap::new()));
            return;
        }
        let Some((_, current)) = self.current.as_mut() else { return };
        let mut fields = line.rsplitn(3, '\t');
        let (Some(down), Some(up), Some(process)) = (fields.next(), fields.next(), fields.next()) else { return };
        let Some(pid) = process.rsplit('/').nth(1).and_then(|v| v.parse::<u32>().ok()).filter(|pid| *pid != 0) else { return };
        let (Ok(up), Ok(down)) = (up.trim().parse::<f64>(), down.trim().parse::<f64>()) else { return };
        if up.is_finite() && down.is_finite() && up >= 0.0 && down >= 0.0 {
            let entry = current.entry(pid).or_insert((0.0, 0.0));
            entry.0 += up;
            entry.1 += down;
        }
    }

    fn rates(self) -> Result<NetworkCounters, String> {
        let (Some((earlier, previous)), Some((later, current))) = (self.previous, self.current) else {
            return Err("netHogs returned too few network samples".into());
        };
        let seconds = later.saturating_duration_since(earlier).as_secs_f64();
        // Backlogged output can make adjacent receipt times unreliable; never turn
        // a near-zero interval into an enormous bogus throughput.
        if !(0.25..=5.0).contains(&seconds) {
            return Err("netHogs returned samples with unreliable timing".into());
        }
        let mut rates = HashMap::new();
        for (pid, (up, down)) in current {
            let (old_up, old_down) = previous.get(&pid).copied().unwrap_or((0.0, 0.0));
            if up.is_finite() && down.is_finite() && up >= old_up && down >= old_down {
                rates.insert(pid, ((up - old_up) / seconds, (down - old_down) / seconds));
            }
        }
        Ok(rates)
    }
}

pub(super) fn info(title: &str, subtitle: &str) -> Vec<Row> {
    vec![Row {
        kind: "resource".into(),
        title: title.into(),
        subtitle: subtitle.into(),
        icon: "utilities-system-monitor-symbolic".into(),
        action: Action::None,
        score: 1000.0,
    }]
}

pub fn loading() -> Vec<Row> {
    info(
        "Sampling resource usage…",
        "Results update while this view is open",
    )
}

#[cfg(target_os = "macos")]
fn capture(resource: Resource) -> (Vec<kill::ProcessStats>, HashMap<u32, Counters>) {
    let mut processes = Vec::new();
    let mut counters = HashMap::new();
    for sample in super::process_macos::snapshot(resource == Resource::Disk) {
        counters.insert(sample.process.pid, Counters {
            start: sample.start,
            ticks: sample.cpu_ticks,
            read: sample.io.map(|(read, _)| read),
            write: sample.io.map(|(_, write)| write),
        });
        processes.push(sample.process);
    }
    (processes, counters)
}

#[cfg(not(target_os = "macos"))]
fn capture(_resource: Resource) -> (Vec<kill::ProcessStats>, HashMap<u32, Counters>) {
    let processes = kill::scan_processes();
    let counters = processes.iter().filter_map(|p| counters(p.pid).map(|c| (p.pid, c))).collect();
    (processes, counters)
}

/// Runs off the UI thread. CPU and disk use two snapshots, RAM uses the current one.
pub fn sample(resource: Resource, apps: &[AppEntry]) -> Vec<Row> {
    #[cfg(target_os = "macos")]
    if resource == Resource::Net { return super::network::sample(apps); }
    let hz = ticks_per_second();
    if resource == Resource::Cpu && hz <= 0.0 {
        return info("CPU usage unavailable", "Cannot read the process CPU clock");
    }
    let before = if resource == Resource::Ram { HashMap::new() } else { capture(resource).1 };
    let started = Instant::now();
    let net = match resource {
        #[cfg(not(target_os = "macos"))]
        Resource::Net => match network_rates() {
            Ok(rates) => rates,
            Err(error) => return info("Network usage unavailable", &error),
        },
        #[cfg(target_os = "macos")]
        Resource::Net => unreachable!("macOS network observations use the typed provider"),
        Resource::Cpu | Resource::Disk => {
            std::thread::sleep(Duration::from_secs(1));
            HashMap::new()
        }
        Resource::Ram => HashMap::new(),
    };
    let (procs, after) = capture(resource);
    let seconds = started.elapsed().as_secs_f64().max(0.001);
    let rss = procs.iter().map(|p| (p.pid, p.rss_bytes)).collect();
    let rows = build_rows(resource, apps, &procs, &before, &after, &rss, &net, seconds, hz);
    if rows.is_empty() && matches!(resource, Resource::Cpu | Resource::Ram) {
        let title = if resource == Resource::Cpu { "CPU usage unavailable" } else { "Memory usage unavailable" };
        return info(title, "No readable processes for the current user");
    }
    rows
}

fn build_rows(
    resource: Resource,
    apps: &[AppEntry],
    procs: &[kill::ProcessStats],
    before: &HashMap<u32, Counters>,
    after: &HashMap<u32, Counters>,
    rss: &HashMap<u32, u64>,
    net: &HashMap<u32, (f64, f64)>,
    seconds: f64,
    hz: f64,
) -> Vec<Row> {
    let mut ranked = Vec::new();
    let paths: HashMap<_, _> = procs.iter().filter_map(|p| p.exe.as_ref().map(|path| (p.pid, path.to_string_lossy().into_owned()))).collect();
    let mut disk_readable = false;
    for app in kill::group_running_apps(procs, apps) {
        let mut one = 0.0;
        let mut two = 0.0;
        let mut identities = Vec::new();
        let mut executable_paths = Vec::new();
        let mut disk_parts = 0;
        for pid in &app.pids {
            let Some(b) = after.get(pid) else { continue };
            let a = if resource == Resource::Ram { b } else {
                let Some(a) = before.get(pid).filter(|a| a.start == b.start) else { continue };
                a
            };
            identities.push((*pid, b.start));
            if let Some(path) = paths.get(pid) { executable_paths.push(path.clone()); }
            match resource {
                Resource::Cpu => one += delta(a.ticks, b.ticks, seconds) * 100.0 / hz,
                Resource::Ram => one += *rss.get(pid).unwrap_or(&0) as f64,
                Resource::Disk => {
                    if let (Some(ar), Some(br), Some(aw), Some(bw)) =
                        (a.read, b.read, a.write, b.write)
                    {
                        disk_readable = true;
                        disk_parts += 1;
                        one += delta(ar, br, seconds);
                        two += delta(aw, bw, seconds);
                    }
                }
                Resource::Net => {
                    if let Some((up, down)) = net.get(pid) {
                        one += up;
                        two += down;
                    }
                }
            }
        }
        if identities.is_empty() || (resource == Resource::Disk && disk_parts == 0) {
            continue;
        }
        let subtitle = match resource {
            Resource::Cpu => format!("CPU: {:.1}%", one),
            Resource::Ram => format!("RAM: {}", kill::format_ram(one as u64)),
            Resource::Disk => format!(
                "Read: {} · Write: {}{}",
                rate(one),
                rate(two),
                if disk_parts < identities.len() {
                    " · partial"
                } else {
                    ""
                }
            ),
            Resource::Net => format!("Up: {} · Down: {}", rate(one), rate(two)),
        };
        executable_paths.sort();
        executable_paths.dedup();
        let title = app.name;
        let row = Row {
            kind: "resource".into(),
            title: title.clone(),
            subtitle: format!("{subtitle} · {} processes{}", identities.len(),
                if can_terminate() { " · Enter terminates" } else { "" }),
            icon: app.icon,
            action: if can_terminate() {
                Action::TerminateProcesses { processes: identities, name: title, executable_paths }
            } else {
                Action::InspectProcesses { processes: identities, executable_paths, network: None }
            },
            score: 0.0,
        };
        ranked.push((one + two, row));
    }
    if resource == Resource::Disk && !disk_readable {
        return info(
            "Disk usage unavailable",
            "Cannot read per-process disk counters",
        );
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
    ranked
        .into_iter()
        .take(5)
        .enumerate()
        .map(|(i, (_, mut row))| {
            row.score = 1000.0 - i as f64;
            row
        })
        .collect()
}

fn can_terminate() -> bool {
    cfg!(target_os = "linux")
}

/// Verify the process identity after opening its pidfd, so PID reuse cannot target another process.
#[cfg(target_os = "linux")]
pub fn terminate(processes: &[(u32, u64)]) -> anyhow::Result<usize> {
    let mut count = 0;
    let mut errors = Vec::new();
    for &(pid, start) in processes {
        if pid <= 1 || pid == std::process::id() {
            continue;
        }
        if fs::metadata(format!("/proc/{pid}")).map(|m| m.uid()).ok()
            != Some(unsafe { libc::getuid() })
        {
            continue;
        }
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
        if fd < 0 {
            errors.push(std::io::Error::last_os_error().to_string());
            continue;
        }
        if counters(pid).is_some_and(|c| c.start == start) {
            let result = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd,
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
            if result == 0 {
                count += 1;
            } else {
                errors.push(std::io::Error::last_os_error().to_string());
            }
        }
        unsafe {
            libc::close(fd);
        }
    }
    if errors.is_empty() && count > 0 {
        Ok(count)
    } else {
        anyhow::bail!(
            "{} process(es) signaled; {}",
            count,
            if errors.is_empty() {
                "processes have exited or changed".into()
            } else {
                errors.join(", ")
            }
        )
    }
}

/// macOS process identity needs `proc_pidinfo`/`NSRunningApplication`; until that adapter lands,
/// refuse the action rather than signal a PID that may have been reused.
#[cfg(not(target_os = "linux"))]
pub fn terminate(_processes: &[(u32, u64)]) -> anyhow::Result<usize> {
    anyhow::bail!("process termination is not implemented on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_preview_metrics_extract_values_and_partial_disk_status() {
        assert_eq!(preview_metrics(Resource::Cpu, "CPU: 124.2% · 2 processes · Enter terminates"), vec![("CPU usage", "124.2%".into())]);
        assert_eq!(preview_metrics(Resource::Ram, "RAM: 1.5 GB · 2 processes"), vec![("Memory usage", "1.5 GB".into())]);
        assert_eq!(preview_metrics(Resource::Disk, "Read: 2 MB/s · Write: 3 KB/s · partial · 2 processes"),
            vec![("Read speed", "2 MB/s (partial)".into()), ("Write speed", "3 KB/s (partial)".into())]);
        assert_eq!(preview_metrics(Resource::Net, "Up: 7 KB/s · Down: 2 MB/s · 1 processes"),
            vec![("↓ Download", "2 MB/s".into()), ("↑ Upload", "7 KB/s".into())]);
        assert_eq!(preview_metrics(Resource::Cpu, "Sampling")[0].1, "Unavailable");
    }
    #[test]
    fn kill_preview_handles_both_rankings_and_missing_values() {
        let expected = vec![("CPU average", "12.3%".into()), ("Memory usage", "1.5 GB (4.2%)".into())];
        assert_eq!(kill_preview_metrics("RAM: 1.5 GB (4.2%) · CPU: 12.3% · 3 processes"), expected);
        assert_eq!(kill_preview_metrics("CPU: 12.3% · RAM: 1.5 GB (4.2%) · 3 processes"), expected);
        assert_eq!(kill_preview_metrics("No result")[0].1, "Unavailable");
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn process_preview_ignores_missing_and_duplicate_processes() {
        let pid = std::process::id();
        let (identities, paths) = process_preview_details(&[pid, u32::MAX, pid]);
        assert_eq!(identities.len(), 1);
        assert_eq!(identities[0].0, pid);
        assert!(oldest_uptime(&identities).is_some());
        let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(paths, vec![executable.to_string_lossy().into_owned()]);
        assert_eq!(process_preview_details(&[u32::MAX]), (vec![], vec![]));
    }
    #[test]
    fn uptime_uses_oldest_process_and_formats_elapsed_time() {
        assert_eq!(elapsed_uptime(&[(1, 3000), (2, 1000)], 100.0, 100.0), Some(90));
        assert_eq!(elapsed_uptime(&[], 100.0, 100.0), None);
        assert_eq!(elapsed_uptime(&[(1, 20000)], 100.0, 100.0), None);
        assert_eq!(elapsed_uptime(&[(1, 1)], f64::NAN, 100.0), None);
        assert_eq!(elapsed_uptime(&[(1, 1)], 100.0, 0.0), None);
        for (seconds, expected) in [(0, "0s"), (65, "1m 5s"), (3662, "1h 1m 2s"), (90061, "1d 1h 1m")] {
            assert_eq!(format_uptime(seconds), expected);
        }
    }
    #[test]
    fn exact_shortcuts() {
        assert_eq!(parse_query(" CPU: "), Some(Resource::Cpu));
        assert_eq!(parse_query("net: foo"), None);
        assert_eq!(parse_query("ram"), None);
    }
    #[test]
    fn network_rates_use_last_counter_delta_and_actual_interval() {
        let start = Instant::now();
        let mut samples = NetworkSamples::default();
        for (line, ms) in [
            ("noise", 0), ("Refreshing:", 0), ("foo/42/1000\t10\t20", 0),
            ("Refreshing:", 1000), ("foo/42/1000\t100\t200", 1000),
            ("bar/42/1000\t10\t20", 1000), ("unknown TCP/0/0\t999\t999", 1000),
            ("Refreshing:", 3000), ("foo with spaces/42/1000\t3e2\t600", 3000),
            ("bar/42/1000\t30\t40", 3000), ("new/43/1000\t20\t40", 3000),
        ] { samples.push_line(line, start + Duration::from_millis(ms)); }
        let rates = samples.rates().unwrap();
        assert_eq!(rates[&42], (110.0, 210.0));
        assert_eq!(rates[&43], (10.0, 20.0));
        assert!(!rates.contains_key(&0));
    }
    #[test]
    fn network_rates_reject_bad_samples_and_ignore_counter_resets() {
        let start = Instant::now();
        assert!(NetworkSamples::default().rates().is_err());
        let mut one = NetworkSamples::default();
        one.push_line("Refreshing:", start);
        assert!(one.rates().is_err());
        let mut bad_time = NetworkSamples::default();
        bad_time.push_line("Refreshing:", start);
        bad_time.push_line("Refreshing:", start + Duration::from_millis(2));
        assert!(bad_time.rates().is_err());
        let mut samples = NetworkSamples::default();
        for (line, ms) in [
            ("Refreshing:", 0), ("app/42/1000\t100\t100", 0),
            ("Refreshing:", 1000), ("app/42/1000\t99\t200", 1000),
            ("bad/43/1000\tNaN\t1", 1000), ("bad/44/1000\t1\t-1", 1000),
        ] { samples.push_line(line, start + Duration::from_millis(ms)); }
        assert!(samples.rates().unwrap().is_empty());
    }
    /// This exercises the real netHogs subprocess and needs Linux loopback capture
    /// permissions and Python. Run explicitly; ordinary tests need neither.
    #[test]
    #[ignore = "requires netHogs with packet-capture permissions"]
    fn network_sampler_measures_live_loopback_transfer() {
        use std::io::Read;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let receiver = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = vec![0; 256 * 1024];
            while stream.read(&mut buf).unwrap_or(0) != 0 {}
        });
        let script = r#"import socket,sys,time
s=socket.create_connection(('127.0.0.1',int(sys.argv[1])))
p=b'x'*65536
n=0
start=time.monotonic()
while time.monotonic()-start < 5:
 s.sendall(p); n+=len(p)
 delay=n/(120*1048576)-(time.monotonic()-start)
 if delay>0: time.sleep(delay)
s.close()
"#;
        let mut sender = Command::new("python3").args(["-c", script, &address.port().to_string()]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let mut command = Command::new("timeout");
        command.args(["6s", "nethogs", "-t", "-C", "-a", "-v", "2", "-d", "1", "-c", "3", "lo"]);
        let result = sample_network_command(&mut command);
        let status = sender.wait().unwrap();
        receiver.join().unwrap();
        assert!(status.success());
        let rates = result.unwrap();
        let upload = rates.get(&sender.id()).expect("sender was not attributed").0 / 1_048_576.0;
        assert!((70.0..=150.0).contains(&upload), "expected approximately 120 MiB/s, got {upload:.1} MiB/s");
    }
    #[test]
    fn sorts_top_five_and_uses_recent_counters() {
        let mut procs = Vec::new();
        let mut before = HashMap::new();
        let mut after = HashMap::new();
        let mut rss = HashMap::new();
        for pid in 10..17 {
            procs.push(kill::ProcessStats {
                pid,
                ppid: 1,
                comm: format!("app{pid}"),
                cmdline: format!("app{pid}"),
                exe: Some(format!("/usr/bin/app{pid}").into()),
                rss_bytes: (pid * 1024) as u64,
                cpu_percent: 0.0,
                ram_percent: 0.0,
                uid: 1000,
            });
            before.insert(
                pid,
                Counters {
                    start: 7,
                    ticks: 100,
                    read: Some(100),
                    write: Some(100),
                },
            );
            after.insert(
                pid,
                Counters {
                    start: 7,
                    ticks: 100 + pid as u64,
                    read: Some(100 + pid as u64),
                    write: Some(100 + 2 * pid as u64),
                },
            );
            rss.insert(pid, (pid * 1024) as u64);
        }
        for resource in [Resource::Cpu, Resource::Ram, Resource::Disk] {
            let rows = build_rows(
                resource,
                &[],
                &procs,
                &before,
                &after,
                &rss,
                &HashMap::new(),
                1.0,
                100.0,
            );
            assert_eq!(rows.len(), 5);
            assert_eq!(
                rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
                ["app16", "app15", "app14", "app13", "app12"]
            );
            assert!(
                rows[0].action.process_details().is_some_and(|(processes, _)| processes == [(16, 7)])
            );
        }
        let net = HashMap::from([(10, (100.0, 200.0)), (16, (0.0, 1000.0))]);
        let rows = build_rows(
            Resource::Net,
            &[],
            &procs,
            &before,
            &after,
            &rss,
            &net,
            1.0,
            100.0,
        );
        assert_eq!(rows[0].title, "app16");
        assert!(rows[0].action.process_details().is_some_and(|(_, paths)| paths == ["/usr/bin/app16"]));
        assert_eq!(rows[1].title, "app10");
        assert!(rows[0].subtitle.contains("Up: 0 B/s · Down: 1000 B/s"));
        after.get_mut(&16).unwrap().start = 8;
        let rows = build_rows(
            Resource::Cpu,
            &[],
            &procs,
            &before,
            &after,
            &rss,
            &HashMap::new(),
            1.0,
            100.0,
        );
        assert_eq!(rows[0].title, "app15");
    }
    #[test]
    fn network_rows_keep_unrelated_processes_and_termination_targets_separate() {
        let apps = vec![AppEntry { id: "X".into(), name: "X".into(), generic: String::new(),
            comment: String::new(), keywords: vec![], exec: "omarchy-launch-webapp https://x.com/".into(),
            icon: "x-icon".into(), path: "X.desktop".into(), settings_topics: Vec::new(), terminal: false }];
        let procs: Vec<_> = [(10, "codex"), (11, "Xwayland"), (12, "extension-host"), (13, "X")]
            .into_iter().map(|(pid, name)| kill::ProcessStats { pid, ppid: 1, comm: name.into(),
                cmdline: format!("/usr/bin/{name}"), exe: Some(format!("/usr/bin/{name}").into()),
                rss_bytes: 100, cpu_percent: 0.0, ram_percent: 0.0, uid: 1000 }).collect();
        let counters: HashMap<_, _> = procs.iter().map(|p| (p.pid, Counters { start: 42, read: Some(0), write: Some(0), ..Default::default() })).collect();
        let net = HashMap::from([(10, (100.0, 200.0)), (11, (10.0, 20.0)), (12, (1.0, 2.0)), (13, (3.0, 4.0))]);
        for resource in [Resource::Cpu, Resource::Ram, Resource::Disk, Resource::Net] {
            let rows = build_rows(resource, &apps, &procs, &counters, &counters, &HashMap::new(), &net, 1.0, 100.0);
            assert_eq!(rows.len(), 4);
            for (name, pid) in [("codex", 10), ("Xwayland", 11), ("extension-host", 12), ("X", 13)] {
                let row = rows.iter().find(|r| r.title == name).unwrap();
                assert!(row.action.process_details().is_some_and(|(processes, paths)|
                    processes == [(pid, 42)] && paths == [format!("/usr/bin/{name}")]));
            }
            if resource == Resource::Net {
                let codex = rows.iter().find(|r| r.title == "codex").unwrap();
                assert!(codex.subtitle.contains("Up: 100 B/s · Down: 200 B/s"));
                let x = rows.iter().find(|r| r.title == "X").unwrap();
                assert!(x.subtitle.contains("Up: 3 B/s · Down: 4 B/s"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_preview_lists_the_outer_bundle_and_deduplicates_helpers() {
        let paths = [
            "/Applications/Test App.app/Contents/MacOS/Test App",
            "/Applications/Test App.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper",
            "/tmp/test-tool",
        ].map(str::to_owned);
        assert_eq!(application_bundles(&paths), ["/Applications/Test App.app"]);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn identity_mismatch_never_signals() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let start = counters(pid).unwrap().start;
        assert!(terminate(&[(pid, start.wrapping_add(1))]).is_err());
        assert!(child.try_wait().unwrap().is_none());
        let result = terminate(&[(pid, start)]);
        if result.is_err() { let _ = child.kill(); }
        let status = child.wait().unwrap();
        assert_eq!(result.unwrap(), 1);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }
}
