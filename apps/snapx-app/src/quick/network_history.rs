//! Device-wide traffic recorded while Snapx is running (and between runs in the same boot).
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, sync::{Mutex, OnceLock}, time::Duration};
#[cfg(any(not(target_os = "macos"), test))]
use std::path::Path;

#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Bytes { down: u64, up: u64 }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct History {
    date: String,
    boot: String,
    total: Bytes,
    interfaces: HashMap<String, Bytes>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Today { pub download: u64, pub upload: u64 }
static TODAY: OnceLock<Mutex<Option<Today>>> = OnceLock::new();

/// Extract the per-app rates from a resource row, falling back when sampling is unavailable.
pub fn app_rates(subtitle: &str) -> (&str, &str) {
    let mut parts = subtitle.split(" · ");
    let upload = parts.next().and_then(|s| s.strip_prefix("Up: ")).unwrap_or("Unavailable");
    let download = parts.next().and_then(|s| s.strip_prefix("Down: ")).unwrap_or("Unavailable");
    (download, upload)
}

pub fn today() -> Option<Today> {
    *TODAY.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner())
}

fn update(history: &mut History, date: &str, boot: &str, current: HashMap<String, Bytes>) {
    if history.date != date {
        *history = History { date: date.into(), boot: boot.into(), total: Bytes::default(), interfaces: current };
        return;
    }
    if history.boot == boot {
        for (name, now) in &current {
            if let Some(old) = history.interfaces.get(name) {
                history.total.down = history.total.down.saturating_add(now.down.saturating_sub(old.down));
                history.total.up = history.total.up.saturating_add(now.up.saturating_sub(old.up));
            }
        }
    }
    history.boot = boot.into();
    history.interfaces = current;
}

#[cfg(any(not(target_os = "macos"), test))]
fn read_interfaces(root: &Path) -> std::io::Result<HashMap<String, Bytes>> {
    let mut result = HashMap::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        // Physical interfaces avoid counting loopback and virtual/VPN traffic twice.
        if !path.join("device").exists() { continue; }
        let read = |name: &str| fs::read_to_string(path.join("statistics").join(name)).ok()?.trim().parse().ok();
        if let (Some(down), Some(up)) = (read("rx_bytes"), read("tx_bytes")) {
            result.insert(entry.file_name().to_string_lossy().into_owned(), Bytes { down, up });
        }
    }
    Ok(result)
}

#[cfg(not(target_os = "macos"))]
fn snapshot() -> std::io::Result<(HashMap<String, Bytes>, String)> {
    Ok((read_interfaces(Path::new("/sys/class/net"))?, fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim().into()))
}

#[cfg(target_os = "macos")]
use macos::snapshot;

/// Start once in the primary launcher process, including when its window is hidden.
pub fn spawn() {
    std::thread::spawn(|| {
        let path = crate::paths::support().join("network-history.json");
        let mut history: History = fs::read(&path).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default();
        loop {
            if let Ok((current, boot)) = snapshot() {
                update(&mut history, &Local::now().format("%Y-%m-%d").to_string(), boot.trim(), current);
                *TODAY.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()) = Some(Today { download: history.total.down, upload: history.total.up });
                if let Some(parent) = path.parent() { let _ = fs::create_dir_all(parent); }
                if let Ok(data) = serde_json::to_vec(&history) {
                    let tmp = path.with_extension("json.tmp");
                    if fs::write(&tmp, data).is_ok() { let _ = fs::rename(tmp, &path); }
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(down: u64, up: u64) -> HashMap<String, Bytes> { HashMap::from([("eth0".into(), Bytes { down, up })]) }
    #[test]
    fn counts_deltas_and_resets_baselines_on_new_day_and_boot() {
        let mut h = History::default();
        update(&mut h, "2026-11-17", "boot1", sample(100, 50));
        update(&mut h, "2026-11-17", "boot1", sample(150, 70));
        assert_eq!((h.total.down, h.total.up), (50, 20));
        update(&mut h, "2026-11-17", "boot2", sample(10, 5));
        update(&mut h, "2026-11-17", "boot2", sample(20, 8));
        assert_eq!((h.total.down, h.total.up), (60, 23));
        update(&mut h, "2026-11-18", "boot2", sample(30, 15));
        assert_eq!((h.total.down, h.total.up), (0, 0));
    }
    #[test]
    fn serialized_history_resumes_in_same_boot_without_double_counting() {
        let mut h = History::default();
        update(&mut h, "2026-11-17", "boot", sample(100, 10));
        update(&mut h, "2026-11-17", "boot", sample(150, 20));
        let saved = serde_json::to_vec(&h).unwrap();
        let mut restored: History = serde_json::from_slice(&saved).unwrap();
        update(&mut restored, "2026-11-17", "boot", sample(180, 25));
        assert_eq!((restored.total.down, restored.total.up), (80, 15));
        update(&mut restored, "2026-11-17", "boot", sample(180, 25));
        assert_eq!((restored.total.down, restored.total.up), (80, 15));
    }
    #[test]
    fn handles_reset_and_new_or_disappearing_interfaces_without_spikes() {
        let mut h = History::default();
        update(&mut h, "day", "boot", sample(100, 50));
        update(&mut h, "day", "boot", sample(10, 5));
        assert_eq!((h.total.down, h.total.up), (0, 0));
        update(&mut h, "day", "boot", sample(20, 8));
        assert_eq!((h.total.down, h.total.up), (10, 3));
        update(&mut h, "day", "boot", HashMap::new());
        update(&mut h, "day", "boot", sample(500, 200));
        assert_eq!((h.total.down, h.total.up), (10, 3));
        update(&mut h, "day", "boot", sample(510, 201));
        assert_eq!((h.total.down, h.total.up), (20, 4));
    }
    #[test]
    fn reads_only_physical_interfaces_with_valid_counters() {
        let dir = tempfile::tempdir().unwrap();
        let physical = dir.path().join("eth0");
        fs::create_dir_all(physical.join("device")).unwrap();
        fs::create_dir_all(physical.join("statistics")).unwrap();
        fs::write(physical.join("statistics/rx_bytes"), "2048\n").unwrap();
        fs::write(physical.join("statistics/tx_bytes"), "1024\n").unwrap();
        let virtual_if = dir.path().join("lo");
        fs::create_dir_all(virtual_if.join("statistics")).unwrap();
        fs::write(virtual_if.join("statistics/rx_bytes"), "9999").unwrap();
        fs::write(virtual_if.join("statistics/tx_bytes"), "9999").unwrap();
        let broken = dir.path().join("broken");
        fs::create_dir_all(broken.join("device")).unwrap();
        let found = read_interfaces(dir.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found["eth0"].down, found["eth0"].up), (2048, 1024));
        assert!(read_interfaces(&dir.path().join("missing")).is_err());
    }
    #[test]
    fn presentation_extracts_speeds_and_scales_totals() {
        assert_eq!(app_rates("Up: 1 KB/s · Down: 2 MB/s · 3 processes · Enter terminates"), ("2 MB/s", "1 KB/s"));
        assert_eq!(app_rates("netHogs unavailable"), ("Unavailable", "Unavailable"));
        assert_eq!(crate::quick::kill::format_ram(512), "512 B");
        assert_eq!(crate::quick::kill::format_ram(1024 * 1024), "1.0 MB");
        assert_eq!(crate::quick::kill::format_ram(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

}
