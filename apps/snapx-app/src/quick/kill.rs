//! Process killer lane for quick launcher: search and kill running applications and processes,
//! view top resource consumers sorted by RAM or CPU.

use std::collections::HashMap;
#[cfg(not(target_os = "macos"))]
use std::{fs, os::unix::fs::MetadataExt, process::{Command, Stdio}};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::quick::apps::AppEntry;
use crate::quick::launcher::{Action, Row};

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessStats {
    pub pid: u32,
    pub ppid: u32,
    pub comm: String,
    pub cmdline: String,
    pub exe: Option<PathBuf>,
    pub rss_bytes: u64,
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub uid: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunningApp {
    pub app_id: Option<String>,
    pub name: String,
    pub icon: String,
    pub pids: Vec<u32>,
    pub main_pid: u32,
    pub total_rss_bytes: u64,
    pub total_cpu_percent: f32,
    pub ram_percent: f32,
    pub process_count: usize,
    pub cmd_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillQuery {
    TopRam,
    TopCpu,
    Search(String),
}

/// Parse query into KillQuery.
/// - "kill", "kill ", "kill ram", "kill --ram", "kill:ram" -> TopRam
/// - "kill cpu", "kill --cpu", "kill:cpu" -> TopCpu
/// - "kill chr", "kill chrome", "kill 1234" -> Search(...)
pub fn parse_query(query: &str) -> Option<KillQuery> {
    let trimmed = query.trim();
    if trimmed.eq_ignore_ascii_case("kill") {
        return Some(KillQuery::TopRam);
    }
    let lower = trimmed.to_lowercase();
    let rest = if lower.starts_with("kill ") {
        &trimmed[5..]
    } else if lower.starts_with("kill:") {
        &trimmed[5..]
    } else {
        return None;
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return Some(KillQuery::TopRam);
    }
    if rest.eq_ignore_ascii_case("ram") || rest.eq_ignore_ascii_case("--ram") || rest.eq_ignore_ascii_case("-r") {
        return Some(KillQuery::TopRam);
    }
    if rest.eq_ignore_ascii_case("cpu") || rest.eq_ignore_ascii_case("--cpu") || rest.eq_ignore_ascii_case("-c") {
        return Some(KillQuery::TopCpu);
    }
    Some(KillQuery::Search(rest.to_string()))
}

/// Format RAM bytes into a human-readable string (e.g. "1.2 GB", "450 MB", "24 KB").
pub fn format_ram(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;

    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{} KB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format CPU percentage (e.g. "12.3%", "<0.1%", "0.0%").
pub fn format_cpu(percent: f32) -> String {
    if percent > 0.0 && percent < 0.1 {
        "<0.1%".to_string()
    } else {
        format!("{percent:.1}%")
    }
}

/// Scan running processes for the current launcher user.
#[cfg(target_os = "macos")]
pub fn scan_processes() -> Vec<ProcessStats> {
    super::process_macos::snapshot(false).into_iter().map(|sample| sample.process).collect()
}

/// Prefer `/proc`, falling back to `ps` when `/proc` is unavailable.
#[cfg(not(target_os = "macos"))]
pub fn scan_processes() -> Vec<ProcessStats> {
    let procs = scan_proc_dir();
    if !procs.is_empty() {
        return procs;
    }
    scan_ps_command()
}

#[cfg(not(target_os = "macos"))]
fn scan_proc_dir() -> Vec<ProcessStats> {
    let mut procs = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return procs;
    };

    let total_ram = read_mem_total().unwrap_or(0);
    let uptime = read_uptime().unwrap_or(0.0);
    let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let clk_tck = if clk_tck > 0 { clk_tck as f64 } else { 100.0 };
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page_size = if page_size > 0 { page_size as u64 } else { 4096 };
    let current_uid = unsafe { libc::getuid() };
    let own_pid = std::process::id();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        let Ok(pid) = name_str.parse::<u32>() else { continue };
        if pid <= 1 || pid == own_pid {
            continue;
        }

        let proc_path = entry.path();
        if current_uid != 0 {
            if let Ok(meta) = proc_path.metadata() {
                if meta.uid() != current_uid {
                    continue;
                }
            }
        }

        let Ok(stat_content) = fs::read_to_string(proc_path.join("stat")) else {
            continue;
        };

        let Some(lparen) = stat_content.find('(') else { continue };
        let Some(rparen) = stat_content.rfind(')') else { continue };
        if lparen >= rparen {
            continue;
        }
        let comm = stat_content[lparen + 1..rparen].to_string();
        let rest = &stat_content[rparen + 1..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // fields[0] = state
        // fields[1] = ppid
        // ...
        // fields[11] = utime
        // fields[12] = stime
        // ...
        // fields[19] = starttime
        // fields[21] = rss
        if fields.len() < 22 {
            continue;
        }

        let ppid = fields.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let utime = fields.get(11).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let stime = fields.get(12).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let starttime = fields.get(19).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let rss_pages = fields.get(21).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);

        // Filter out kernel threads (ppid 2 or 0 rss and 0 cpu ticks with empty cmdline)
        let cmdline = fs::read(proc_path.join("cmdline"))
            .ok()
            .map(|bytes| {
                bytes
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();

        if rss_pages == 0 && utime == 0 && stime == 0 && cmdline.is_empty() {
            continue;
        }

        let exe = fs::read_link(proc_path.join("exe")).ok();
        let rss_bytes = rss_pages.saturating_mul(page_size);
        let ram_percent = if total_ram > 0 {
            (rss_bytes as f64 / total_ram as f64 * 100.0) as f32
        } else {
            0.0
        };

        let process_ticks = utime.saturating_add(stime);
        let starttime_secs = starttime as f64 / clk_tck;
        let process_seconds = uptime - starttime_secs;
        let cpu_percent = if process_seconds > 0.05 {
            ((process_ticks as f64 / clk_tck) / process_seconds * 100.0) as f32
        } else {
            0.0
        };

        procs.push(ProcessStats {
            pid,
            ppid,
            comm,
            cmdline,
            exe,
            rss_bytes,
            cpu_percent,
            ram_percent,
            uid: current_uid,
        });
    }

    procs
}

#[cfg(not(target_os = "macos"))]
fn scan_ps_command() -> Vec<ProcessStats> {
    let mut procs = Vec::new();
    let Ok(output) = Command::new("ps")
        .args(["-ewwo", "pid,ppid,%cpu,%mem,rss,comm,args"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return procs;
    };

    let text = String::from_utf8_lossy(&output.stdout);
    let own_pid = std::process::id();

    for line in text.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 7 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u32>() else { continue };
        if pid <= 1 || pid == own_pid {
            continue;
        }
        let ppid = parts[1].parse::<u32>().unwrap_or(0);
        let cpu_percent = parts[2].parse::<f32>().unwrap_or(0.0);
        let ram_percent = parts[3].parse::<f32>().unwrap_or(0.0);
        let rss_kb = parts[4].parse::<u64>().unwrap_or(0);
        let comm = parts[5].to_string();
        let cmdline = parts[6..].join(" ");

        procs.push(ProcessStats {
            pid,
            ppid,
            comm,
            cmdline,
            exe: None,
            rss_bytes: rss_kb * 1024,
            cpu_percent,
            ram_percent,
            uid: 0,
        });
    }

    procs
}

#[cfg(not(target_os = "macos"))]
fn read_mem_total() -> Option<u64> {
    let content = fs::read_to_string("/proc/meminfo").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb_str = rest.split_whitespace().next()?;
            let kb = kb_str.parse::<u64>().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[cfg(not(target_os = "macos"))]
fn read_uptime() -> Option<f64> {
    let content = fs::read_to_string("/proc/uptime").ok()?;
    content.split_whitespace().next().and_then(|s| s.parse::<f64>().ok())
}

/// Matches a running process to an installed AppEntry if possible.
fn match_app<'a>(process: &ProcessStats, apps: &'a [AppEntry]) -> Option<&'a AppEntry> {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = process.exe.as_deref().and_then(super::process_macos::bundle_path) {
        return apps.iter().find(|app| Path::new(&app.path) == bundle);
    }
    let candidates_for_match = apps.iter().filter(|app| {
        !cfg!(target_os = "macos") || !app.id.starts_with("macos-bundle:")
    });
    let comm_lower = process.comm.to_lowercase();
    let exe_name = process
        .exe
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(|s| s.to_lowercase());
    let cmd0 = process.cmdline.split_whitespace().next().map(|s| {
        let clean = s.trim_matches('"').trim_matches('\'');
        Path::new(clean)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(clean)
            .to_lowercase()
    });

    let candidates = [Some(comm_lower.as_str()), exe_name.as_deref(), cmd0.as_deref()];
    // An executable shared by multiple desktop entries (such as a web-app launcher)
    // is not enough to identify which app owns a process.
    let mut exact = None;
    for app in candidates_for_match.clone() {
        let app_id = app.id.to_lowercase();
        let app_id = app_id.strip_suffix(".desktop").unwrap_or(&app_id);
        let exec_bin = app.exec.split_whitespace().next().and_then(|s| {
            let clean = s.trim_matches('"').trim_matches('\'');
            Path::new(clean).file_name().and_then(|n| n.to_str()).map(str::to_lowercase)
        });
        if candidates.iter().flatten().any(|candidate| {
            !candidate.is_empty() && (*candidate == app_id || exec_bin.as_deref() == Some(*candidate))
        }) {
            if exact.is_some() { return None; }
            exact = Some(app);
        }
    }
    if exact.is_some() { return exact; }

    // A whole process name may match a word in the desktop ID or app name, e.g.
    // chrome in google-chrome. Do not match short names or pieces of a process
    // name: the X web app must not claim codex, Xwayland or extension-host.
    let mut fuzzy = None;
    for app in candidates_for_match {
        let app_id = app.id.to_lowercase();
        let app_id = app_id.strip_suffix(".desktop").unwrap_or(&app_id);
        let app_name = app.name.to_lowercase();
        let matched = candidates.iter().flatten().any(|candidate| {
            candidate.chars().count() >= 3
                && app_id.split(|c: char| !c.is_alphanumeric())
                    .chain(app_name.split(|c: char| !c.is_alphanumeric()))
                    .any(|word| word == *candidate)
        });
        if matched {
            if fuzzy.is_some() { return None; }
            fuzzy = Some(app);
        }
    }
    fuzzy
}

/// Aggregate processes into running applications.
pub fn group_running_apps(procs: &[ProcessStats], apps: &[AppEntry]) -> Vec<RunningApp> {
    let mut groups: HashMap<String, RunningApp> = HashMap::new();

    for proc in procs {
        let matched = match_app(proc, apps);
        #[cfg(target_os = "macos")]
        let bundle = proc.exe.as_deref().and_then(super::process_macos::bundle_path);
        #[cfg(not(target_os = "macos"))]
        let bundle: Option<&Path> = None;
        let key = if let Some(bundle) = bundle {
            format!("bundle:{bundle:?}")
        } else if let Some(app) = matched {
            format!("app:{}", app.id)
        } else if cfg!(target_os = "macos") {
            match &proc.exe {
                Some(exe) => format!("exe:{exe:?}"),
                None => format!("pid:{}", proc.pid),
            }
        } else {
            let clean = if !proc.comm.is_empty() {
                proc.comm.clone()
            } else if let Some(ref exe) = proc.exe {
                exe.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown")
                    .to_string()
            } else {
                "unknown".to_string()
            };
            format!("proc:{clean}")
        };

        let entry = groups.entry(key).or_insert_with(|| {
            let (name, icon, app_id) = if let Some(app) = matched {
                (app.name.clone(), app.icon.clone(), Some(app.id.clone()))
            } else {
                let name = if let Some(bundle_name) = bundle.and_then(Path::file_stem) {
                    bundle_name.to_string_lossy().into_owned()
                } else if let Some(first_arg) = proc.cmdline.split_whitespace().next() {
                    Path::new(first_arg)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&proc.comm)
                        .to_string()
                } else {
                    proc.comm.clone()
                };
                let icon = if proc.comm.contains("term") || proc.cmdline.contains("bash") || proc.cmdline.contains("zsh") {
                    "utilities-terminal-symbolic".to_string()
                } else {
                    "application-x-executable".to_string()
                };
                (name, icon, None)
            };

            RunningApp {
                app_id,
                name,
                icon,
                pids: Vec::new(),
                main_pid: proc.pid,
                total_rss_bytes: 0,
                total_cpu_percent: 0.0,
                ram_percent: 0.0,
                process_count: 0,
                cmd_preview: if proc.cmdline.is_empty() {
                    proc.comm.clone()
                } else {
                    proc.cmdline.clone()
                },
            }
        });

        entry.pids.push(proc.pid);
        entry.main_pid = entry.main_pid.min(proc.pid);
        entry.total_rss_bytes = entry.total_rss_bytes.saturating_add(proc.rss_bytes);
        entry.total_cpu_percent += proc.cpu_percent;
        entry.ram_percent += proc.ram_percent;
        entry.process_count += 1;
    }

    groups.into_values().collect()
}

/// Search or rank running apps based on query.
pub fn search_running_apps(
    query: &KillQuery,
    procs: &[ProcessStats],
    apps: &[AppEntry],
) -> Vec<RunningApp> {
    let mut running = group_running_apps(procs, apps);

    match query {
        KillQuery::TopRam => {
            running.sort_by(|a, b| {
                b.total_rss_bytes
                    .cmp(&a.total_rss_bytes)
                    .then_with(|| b.total_cpu_percent.partial_cmp(&a.total_cpu_percent).unwrap_or(std::cmp::Ordering::Equal))
            });
        }
        KillQuery::TopCpu => {
            running.sort_by(|a, b| {
                b.total_cpu_percent
                    .partial_cmp(&a.total_cpu_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.total_rss_bytes.cmp(&a.total_rss_bytes))
            });
        }
        KillQuery::Search(term) => {
            let term_lower = term.trim().to_lowercase();
            let pid_filter = term.trim().parse::<u32>().ok();

            let mut scored: Vec<(f64, RunningApp)> = running
                .into_iter()
                .filter_map(|app| {
                    let name_lower = app.name.to_lowercase();
                    let id_lower = app.app_id.as_deref().unwrap_or("").to_lowercase();
                    let cmd_lower = app.cmd_preview.to_lowercase();

                    let mut score = 0.0;
                    if let Some(pid) = pid_filter {
                        if app.pids.contains(&pid) {
                            score = 1500.0;
                        }
                    }

                    if score == 0.0 {
                        if name_lower == term_lower || id_lower == term_lower {
                            score = 1200.0;
                        } else if name_lower.starts_with(&term_lower) || id_lower.starts_with(&term_lower) {
                            score = 1000.0;
                        } else if name_lower.split_whitespace().any(|word| word.starts_with(&term_lower)) {
                            score = 900.0;
                        } else if name_lower.contains(&term_lower) || id_lower.contains(&term_lower) {
                            score = 800.0;
                        } else if cmd_lower.contains(&term_lower) {
                            score = 600.0;
                        }
                    }

                    if score > 0.0 {
                        // Tie breaker: add small bonus for higher memory/cpu consumption
                        score += (app.ram_percent * 2.0 + app.total_cpu_percent) as f64 * 0.01;
                        Some((score, app))
                    } else {
                        None
                    }
                })
                .collect();

            scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            return scored.into_iter().map(|(_, app)| app).collect();
        }
    }

    running
}

/// Generates launcher rows for a KillQuery.
pub fn suggest_rows(query: &KillQuery, apps: &[AppEntry]) -> Vec<Row> {
    suggest_rows_from(query, apps, &scan_processes())
}

/// Pure projection over a captured process snapshot, shared by live discovery and provider fixtures.
pub fn suggest_rows_from(query: &KillQuery, apps: &[AppEntry], procs: &[ProcessStats]) -> Vec<Row> {
    let matches = search_running_apps(query, procs, apps);
    let mut rows = Vec::new();

    match query {
        KillQuery::TopRam => {
            // Menu switcher row to switch to Top CPU consumption
            rows.push(Row {
                kind: "kill_menu".into(),
                title: "Top CPU consumption".into(),
                subtitle: "Switch to CPU sorted view (kill cpu) · Enter switches".into(),
                icon: "preferences-system-performance-symbolic".into(),
                action: Action::SetSearch {
                    text: "kill cpu".into(),
                },
                score: 10000.0,
            });

            for (index, app) in matches.into_iter().take(30).enumerate() {
                let process_detail = if app.process_count > 1 {
                    format!("{} processes", app.process_count)
                } else {
                    format!("PID {}", app.main_pid)
                };
                let subtitle = format!(
                    "RAM: {} ({:.1}%) · CPU: {} · {} · Enter kills app",
                    format_ram(app.total_rss_bytes),
                    app.ram_percent,
                    format_cpu(app.total_cpu_percent),
                    process_detail
                );

                rows.push(Row {
                    kind: "kill".into(),
                    title: app.name.clone(),
                    subtitle,
                    icon: app.icon.clone(),
                    action: Action::KillApp {
                        pids: app.pids.clone(),
                        name: app.name,
                    },
                    score: 9000.0 - index as f64,
                });
            }
        }
        KillQuery::TopCpu => {
            // Menu switcher row to switch to Top RAM consumption
            rows.push(Row {
                kind: "kill_menu".into(),
                title: "Top RAM consumption".into(),
                subtitle: "Switch to RAM sorted view (kill) · Enter switches".into(),
                icon: "drive-harddisk-symbolic".into(),
                action: Action::SetSearch {
                    text: "kill".into(),
                },
                score: 10000.0,
            });

            for (index, app) in matches.into_iter().take(30).enumerate() {
                let process_detail = if app.process_count > 1 {
                    format!("{} processes", app.process_count)
                } else {
                    format!("PID {}", app.main_pid)
                };
                let subtitle = format!(
                    "CPU: {} · RAM: {} ({:.1}%) · {} · Enter kills app",
                    format_cpu(app.total_cpu_percent),
                    format_ram(app.total_rss_bytes),
                    app.ram_percent,
                    process_detail
                );

                rows.push(Row {
                    kind: "kill".into(),
                    title: app.name.clone(),
                    subtitle,
                    icon: app.icon.clone(),
                    action: Action::KillApp {
                        pids: app.pids.clone(),
                        name: app.name,
                    },
                    score: 9000.0 - index as f64,
                });
            }
        }
        KillQuery::Search(term) => {
            if matches.is_empty() {
                rows.push(Row {
                    kind: "kill".into(),
                    title: format!("No running apps matching '{term}'"),
                    subtitle: "Type 'kill' to view top apps by RAM or 'kill cpu' for CPU".into(),
                    icon: "dialog-information-symbolic".into(),
                    action: Action::None,
                    score: 1000.0,
                });
            } else {
                for (index, app) in matches.into_iter().take(30).enumerate() {
                    let process_detail = if app.process_count > 1 {
                        format!("{} processes", app.process_count)
                    } else {
                        format!("PID {}", app.main_pid)
                    };
                    let subtitle = format!(
                        "RAM: {} ({:.1}%) · CPU: {} · {} · Enter kills app",
                        format_ram(app.total_rss_bytes),
                        app.ram_percent,
                        format_cpu(app.total_cpu_percent),
                        process_detail
                    );

                    rows.push(Row {
                        kind: "kill".into(),
                        title: app.name.clone(),
                        subtitle,
                        icon: app.icon.clone(),
                        action: Action::KillApp {
                            pids: app.pids.clone(),
                            name: app.name,
                        },
                        score: 1000.0 - index as f64,
                    });
                }
            }
        }
    }

    rows
}

/// Send SIGTERM to the given processes.
pub fn kill_pids(pids: &[u32]) -> Result<usize> {
    let mut killed = 0;
    let mut last_error = None;
    let own_pid = std::process::id();

    for &pid in pids {
        if pid <= 1 || pid == own_pid {
            continue;
        }
        let res = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if res == 0 {
            killed += 1;
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                // Process already exited, count as successfully ended
                killed += 1;
            } else {
                last_error = Some(err);
            }
        }
    }

    if killed > 0 || pids.is_empty() {
        Ok(killed)
    } else if let Some(err) = last_error {
        bail!("Failed to terminate process: {err}")
    } else {
        bail!("No processes killed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, exec: &str) -> AppEntry {
        AppEntry { id: id.into(), name: name.into(), generic: String::new(), comment: String::new(),
            keywords: vec![], exec: exec.into(), icon: format!("{id}-icon"), path: "test.desktop".into(), settings_topics: Vec::new(), terminal: false }
    }
    fn process(pid: u32, name: &str) -> ProcessStats {
        ProcessStats { pid, ppid: 1, comm: name.into(), cmdline: format!("/usr/bin/{name}"),
            exe: Some(format!("/usr/bin/{name}").into()), rss_bytes: 0, cpu_percent: 0.0,
            ram_percent: 0.0, uid: 1000 }
    }

    #[test]
    fn x_app_does_not_claim_unrelated_processes() {
        let apps = vec![app("X", "X", "omarchy-launch-webapp https://x.com/")];
        let procs = [process(10, "codex"), process(11, "Xwayland"), process(12, "extension-host"), process(13, "X")];
        let groups = group_running_apps(&procs, &apps);
        for (name, pid) in [("codex", 10), ("Xwayland", 11), ("extension-host", 12)] {
            let group = groups.iter().find(|g| g.name == name).unwrap();
            assert_eq!(group.pids, vec![pid]);
            assert_eq!(group.app_id, None);
            assert_ne!(group.icon, "X-icon");
        }
        let x = groups.iter().find(|g| g.name == "X").unwrap();
        assert_eq!(x.pids, vec![13]);
        assert_eq!(x.app_id.as_deref(), Some("X"));
        let rows = suggest_rows_from(&KillQuery::TopRam, &apps, &procs);
        let x = rows.iter().find(|row| row.title == "X").unwrap();
        assert!(matches!(&x.action, Action::KillApp { pids, .. } if pids == &vec![13]));
    }

    #[test]
    fn ambiguous_matches_do_not_depend_on_desktop_entry_order() {
        let chrome = process(20, "chrome");
        let app1 = app("google-chrome", "Google Chrome", "google-chrome");
        let app2 = app("chromium-chrome", "Chromium Chrome", "chromium");
        for apps in [vec![app1.clone(), app2.clone()], vec![app2, app1]] {
            assert!(match_app(&chrome, &apps).is_none());
            let group = group_running_apps(&[chrome.clone()], &apps).pop().unwrap();
            assert_eq!(group.name, "chrome");
            assert_eq!(group.app_id, None);
        }
        let shared = process(21, "launcher");
        let apps = [app("one", "One", "launcher first"), app("two", "Two", "launcher second")];
        assert!(match_app(&shared, &apps).is_none());
    }

    #[test]
    fn exact_match_takes_precedence_over_word_match() {
        let apps = [app("google-chrome", "Google Chrome", "google-chrome"), app("chrome", "Chrome", "chrome")];
        assert_eq!(match_app(&process(1, "chrome"), &apps).unwrap().id, "chrome");
        // A process name is never matched merely because it contains an app name.
        assert!(match_app(&process(2, "chromedriver"), &apps).is_none());
    }

    #[test]
    fn parses_kill_queries() {
        assert_eq!(parse_query("kill"), Some(KillQuery::TopRam));
        assert_eq!(parse_query("kill "), Some(KillQuery::TopRam));
        assert_eq!(parse_query("Kill"), Some(KillQuery::TopRam));
        assert_eq!(parse_query("kill ram"), Some(KillQuery::TopRam));
        assert_eq!(parse_query("kill --ram"), Some(KillQuery::TopRam));
        assert_eq!(parse_query("kill -r"), Some(KillQuery::TopRam));
        assert_eq!(parse_query("kill:ram"), Some(KillQuery::TopRam));

        assert_eq!(parse_query("kill cpu"), Some(KillQuery::TopCpu));
        assert_eq!(parse_query("kill --cpu"), Some(KillQuery::TopCpu));
        assert_eq!(parse_query("kill -c"), Some(KillQuery::TopCpu));
        assert_eq!(parse_query("kill:cpu"), Some(KillQuery::TopCpu));
        assert_eq!(parse_query("KILL CPU"), Some(KillQuery::TopCpu));

        assert_eq!(parse_query("kill chr"), Some(KillQuery::Search("chr".into())));
        assert_eq!(parse_query("kill google chrome"), Some(KillQuery::Search("google chrome".into())));
        assert_eq!(parse_query("kill 4567"), Some(KillQuery::Search("4567".into())));

        assert_eq!(parse_query("killing"), None);
        assert_eq!(parse_query("skill"), None);
        assert_eq!(parse_query("notes kill"), None);
    }

    #[test]
    fn formats_ram_and_cpu() {
        assert_eq!(format_ram(500), "500 B");
        assert_eq!(format_ram(1024 * 50), "50 KB");
        assert_eq!(format_ram(1024 * 1024 * 500), "500.0 MB");
        assert_eq!(format_ram(1024 * 1024 * 1024 * 2), "2.0 GB");

        assert_eq!(format_cpu(0.0), "0.0%");
        assert_eq!(format_cpu(0.05), "<0.1%");
        assert_eq!(format_cpu(12.34), "12.3%");
        assert_eq!(format_cpu(99.9), "99.9%");
    }

    #[test]
    fn groups_and_matches_chrome_processes() {
        let fake_app = AppEntry {
            id: "google-chrome".into(),
            name: "Google Chrome".into(),
            generic: "Web Browser".into(),
            comment: "".into(),
            keywords: vec![],
            exec: "/usr/bin/google-chrome-stable %U".into(),
            icon: "google-chrome".into(),
            path: "/usr/share/applications/google-chrome.desktop".into(),
            settings_topics: Vec::new(),
            terminal: false,
        };
        let apps = vec![fake_app];

        let procs = vec![
            ProcessStats {
                pid: 100,
                ppid: 1,
                comm: "chrome".into(),
                cmdline: "/opt/google/chrome/chrome".into(),
                exe: Some(PathBuf::from("/opt/google/chrome/chrome")),
                rss_bytes: 500 * 1024 * 1024,
                cpu_percent: 5.5,
                ram_percent: 3.0,
                uid: 1000,
            },
            ProcessStats {
                pid: 105,
                ppid: 100,
                comm: "chrome".into(),
                cmdline: "/opt/google/chrome/chrome --type=renderer".into(),
                exe: Some(PathBuf::from("/opt/google/chrome/chrome")),
                rss_bytes: 300 * 1024 * 1024,
                cpu_percent: 2.5,
                ram_percent: 1.8,
                uid: 1000,
            },
        ];

        let groups = group_running_apps(&procs, &apps);
        assert_eq!(groups.len(), 1);
        let chrome = &groups[0];
        assert_eq!(chrome.name, "Google Chrome");
        assert_eq!(chrome.icon, "google-chrome");
        assert_eq!(chrome.pids, vec![100, 105]);
        assert_eq!(chrome.process_count, 2);
        assert_eq!(chrome.total_rss_bytes, 800 * 1024 * 1024);
        assert!((chrome.total_cpu_percent - 8.0).abs() < 0.01);

        // Search "chr"
        let found = search_running_apps(&KillQuery::Search("chr".into()), &procs, &apps);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Google Chrome");

        // Top RAM
        let top_ram = search_running_apps(&KillQuery::TopRam, &procs, &apps);
        assert_eq!(top_ram.len(), 1);
        assert_eq!(top_ram[0].name, "Google Chrome");

        // Top CPU
        let top_cpu = search_running_apps(&KillQuery::TopCpu, &procs, &apps);
        assert_eq!(top_cpu.len(), 1);
        assert_eq!(top_cpu[0].name, "Google Chrome");
    }

    #[test]
    fn suggest_rows_produces_menu_switcher_and_app_rows() {
        let fake_app = AppEntry {
            id: "firefox".into(),
            name: "Firefox".into(),
            generic: "Web Browser".into(),
            comment: "".into(),
            keywords: vec![],
            exec: "firefox %u".into(),
            icon: "firefox".into(),
            path: "/usr/share/applications/firefox.desktop".into(),
            settings_topics: Vec::new(),
            terminal: false,
        };
        let apps = vec![fake_app];

        // Top RAM rows contain CPU switcher at row 0
        let rows_ram = suggest_rows(&KillQuery::TopRam, &apps);
        assert!(!rows_ram.is_empty());
        assert_eq!(rows_ram[0].title, "Top CPU consumption");
        assert!(matches!(rows_ram[0].action, Action::SetSearch { ref text } if text == "kill cpu"));

        // Top CPU rows contain RAM switcher at row 0
        let rows_cpu = suggest_rows(&KillQuery::TopCpu, &apps);
        assert!(!rows_cpu.is_empty());
        assert_eq!(rows_cpu[0].title, "Top RAM consumption");
        assert!(matches!(rows_cpu[0].action, Action::SetSearch { ref text } if text == "kill"));
    }
}
