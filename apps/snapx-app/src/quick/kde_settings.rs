//! Discover KCMs using KDE's catalog, including modules installed only as Qt plugins.
use std::collections::HashMap;
use std::ffi::OsString;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::apps::AppEntry;

type CatalogCache = HashMap<(String, Option<OsString>), (Instant, Vec<AppEntry>)>;

pub(super) fn discover(program: &str) -> Vec<AppEntry> {
    static CACHE: OnceLock<Mutex<CatalogCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    let key = (program.to_string(), std::env::var_os("PATH"));
    if let Some((at, entries)) = cache.get(&key) {
        if at.elapsed() < Duration::from_secs(30) {
            return entries.clone();
        }
    }
    let entries = Command::new("timeout")
        .args(["--kill-after=1s", "2s", program, "--list"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| parse(program, &String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default();
    cache.insert(key, (Instant::now(), entries.clone()));
    entries
}

fn parse(program: &str, text: &str) -> Vec<AppEntry> {
    text.lines()
        .filter_map(|line| {
            let (id, description) = line.split_once(" - ")?;
            let id = id.trim();
            if !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
            {
                return None;
            }
            let name = match id {
                "kcm_kwinscreenedges" => "Screen Edges".to_string(),
                "kcm_kwintouchscreen" => "Touchscreen Gestures".to_string(),
                _ => id
                    .strip_prefix("kcm_")
                    .unwrap_or(id)
                    .replace(['_', '-'], " "),
            };
            let description = description.trim();
            Some(AppEntry {
                id: id.into(),
                name: if description.is_empty()
                    || matches!(id, "kcm_kwinscreenedges" | "kcm_kwintouchscreen")
                {
                    name
                } else {
                    description.into()
                },
                generic: String::new(),
                comment: description.into(),
                keywords: Vec::new(),
                exec: format!("{program} {id}"),
                icon: String::new(),
                path: String::new(),
                settings_topics: Vec::new(),
                terminal: false,
            })
        })
        .collect()
}

pub(super) fn merge(desktop: &mut Vec<AppEntry>, modules: Vec<AppEntry>) {
    for module in modules {
        if let Some(entry) = desktop.iter_mut().find(|entry| {
            entry.id == module.id || super::desktop_settings::argv(entry).get(1) == Some(&module.id)
        }) {
            // Keep the metadata of the desktop entry, but use the launcher that enumerated it.
            entry.exec = module.exec;
        } else {
            desktop.push(module);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kde_list_output_and_keeps_legacy_command_generation() {
        let output = "The following modules are available:\n\
            kcm_kwinscreenedges          - Configure active screen corners and edges\n\
            kcm_app-permissions          - Configure Application Permissions\n\
            kwincompositing              - Desktop Effects\n\
            --invalid                    - Ignore\n\
            a b                          - Ignore\n";
        let rows = parse("kcmshell6", output);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "Screen Edges");
        assert_eq!(rows[0].exec, "kcmshell6 kcm_kwinscreenedges");
        assert_eq!(rows[1].name, "Configure Application Permissions");
        assert_eq!(
            parse("kcmshell5", output)[2].exec,
            "kcmshell5 kwincompositing"
        );
        let mut desktop = parse("kcmshell5", "kcm_kwinscreenedges - Original title");
        merge(&mut desktop, rows);
        assert_eq!(desktop.len(), 3);
        assert_eq!(desktop[0].exec, "kcmshell6 kcm_kwinscreenedges");
    }
}
