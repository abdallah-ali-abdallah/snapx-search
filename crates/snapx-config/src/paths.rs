//! Where Snapx keeps its files.
//!
//! Linux follows the XDG base directory spec (as before): `$XDG_DATA_HOME/snapx`, `~/.local/share/snapx`.
//! macOS uses the Library folders. `SNAPX_ROOT` relocates every path under one directory for tests.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The platform whose layout [`resolve`] and [`resolve_with`] produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOs {
    Linux,
    MacOs,
}

/// Every folder Snapx uses, as resolved for the running platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    /// Index, history, notes, clipboard and models.
    pub support: PathBuf,
    /// Previews and disposable caches.
    pub cache: PathBuf,
    /// Locks, restore markers and runtime state.
    pub state: PathBuf,
    /// `settings.json` and other configuration.
    pub config: PathBuf,
    /// Diagnostic logs.
    pub logs: PathBuf,
    /// Owner-only control socket.
    pub runtime: PathBuf,
}

/// Resolve the paths for the running platform from the process environment.
pub fn resolve() -> AppPaths {
    let os = if cfg!(target_os = "macos") { TargetOs::MacOs } else { TargetOs::Linux };
    resolve_with(|key| env::var_os(key), os, unsafe { libc::getuid() })
}

/// Resolve the paths from `env` without touching the process environment, so tests can assert
/// both layouts on one machine.
///
/// Precedence:
/// 1. `SNAPX_ROOT` — every path under `root/{data,cache,state,config,logs,run}`. Relative values
///    are ignored, exactly like the XDG values below.
/// 2. Linux: `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME` when absolute,
///    else `$HOME/.local/share`, `$HOME/.cache`, `$HOME/.local/state`, `$HOME/.config`. Each gets
///    `snapx` appended; logs live under the state folder.
/// 3. macOS: `$HOME/Library/{Application Support,Caches,Logs}/Snapx`; state and config are folders
///    under Application Support, and the runtime folder is `$TMPDIR/Snapx-$UID`.
pub fn resolve_with(env: impl Fn(&str) -> Option<OsString>, os: TargetOs, uid: u32) -> AppPaths {
    if let Some(root) = absolute_path(env("SNAPX_ROOT")) {
        return AppPaths {
            support: root.join("data"),
            cache: root.join("cache"),
            state: root.join("state"),
            config: root.join("config"),
            logs: root.join("logs"),
            runtime: root.join("run"),
        };
    }
    let home = env("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    match os {
        TargetOs::Linux => {
            let support = xdg(&env, "XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")).join("snapx");
            let cache = xdg(&env, "XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")).join("snapx");
            let state = xdg(&env, "XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state")).join("snapx");
            let config = xdg(&env, "XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("snapx");
            let logs = state.join("logs");
            let runtime = state.join("run");
            AppPaths { support, cache, state, config, logs, runtime }
        }
        TargetOs::MacOs => {
            let support = home.join("Library/Application Support/Snapx");
            let cache = home.join("Library/Caches/Snapx");
            let logs = home.join("Library/Logs/Snapx");
            let state = support.join("state");
            let config = support.join("config");
            let runtime = temp_dir(&env).join(format!("Snapx-{uid}"));
            AppPaths { support, cache, state, config, logs, runtime }
        }
    }
}

/// An absolute environment value, or `None` when unset, empty or relative.
fn absolute_path(value: Option<OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(value?);
    (path.is_absolute() && !path.as_os_str().is_empty()).then_some(path)
}

fn xdg(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    absolute_path(env(key))
}

/// `env::temp_dir()`'s choice, read from `env` so resolution stays pure. On unix that is
/// `$TMPDIR`, else `/tmp`; a relative `TMPDIR` is ignored rather than producing a relative app path.
fn temp_dir(env: &impl Fn(&str) -> Option<OsString>) -> PathBuf {
    absolute_path(env("TMPDIR")).unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn support() -> PathBuf {
    resolve().support
}

/// The cache folder (`~/.cache/snapx` on Linux).
pub fn cache() -> PathBuf {
    resolve().cache
}

/// Per-user state: logs, locks and restore markers (`~/.local/state/snapx` on Linux).
pub fn state() -> PathBuf {
    resolve().state
}

/// The configuration folder holding `settings.json`.
pub fn config() -> PathBuf {
    resolve().config
}

/// The log folder.
pub fn logs() -> PathBuf {
    resolve().logs
}

/// The owner-only runtime folder.
pub fn runtime() -> PathBuf {
    resolve().runtime
}

/// The index folder.
pub fn default_index() -> PathBuf {
    resolve().support.join("index")
}

/// The app's settings file: which folders are searched, and what is left out of them.
pub fn settings_file() -> PathBuf {
    resolve().config.join("settings.json")
}

/// A path with `~` for the home folder, for messages.
pub fn tilde(path: &Path) -> String {
    let home = home();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// `~/…` as the home folder.
pub fn expand(path: &str) -> PathBuf {
    if path == "~" {
        home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// A path made absolute and tidied (".", "..", doubled slashes), without resolving symlinks.
pub fn standardize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { env::current_dir().unwrap_or_default().join(path) };
    let mut out = PathBuf::from("/");
    for part in absolute.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(name) => out.push(name),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn paths(vars: &[(&str, &str)], os: TargetOs) -> AppPaths {
        let vars: HashMap<String, OsString> =
            vars.iter().map(|(key, value)| (key.to_string(), OsString::from(value))).collect();
        resolve_with(|key| vars.get(key).cloned(), os, 501)
    }

    #[test]
    fn linux_xdg_layout_is_unchanged() {
        let resolved = paths(
            &[
                ("HOME", "/home/ada"),
                ("XDG_DATA_HOME", "/data"),
                ("XDG_CACHE_HOME", "/cache"),
                ("XDG_STATE_HOME", "/state"),
                ("XDG_CONFIG_HOME", "/config"),
            ],
            TargetOs::Linux,
        );
        assert_eq!(resolved.support, PathBuf::from("/data/snapx"));
        assert_eq!(resolved.cache, PathBuf::from("/cache/snapx"));
        assert_eq!(resolved.state, PathBuf::from("/state/snapx"));
        assert_eq!(resolved.config, PathBuf::from("/config/snapx"));
        assert_eq!(resolved.logs, PathBuf::from("/state/snapx/logs"));
        assert_eq!(resolved.runtime, PathBuf::from("/state/snapx/run"));
        assert_eq!(resolved.config.join("settings.json"), PathBuf::from("/config/snapx/settings.json"));
    }

    #[test]
    fn linux_falls_back_to_home() {
        let resolved = paths(&[("HOME", "/home/ada")], TargetOs::Linux);
        assert_eq!(resolved.support, PathBuf::from("/home/ada/.local/share/snapx"));
        assert_eq!(resolved.cache, PathBuf::from("/home/ada/.cache/snapx"));
        assert_eq!(resolved.state, PathBuf::from("/home/ada/.local/state/snapx"));
        assert_eq!(resolved.config, PathBuf::from("/home/ada/.config/snapx"));
        assert_eq!(resolved.logs, PathBuf::from("/home/ada/.local/state/snapx/logs"));
    }

    #[test]
    fn relative_xdg_values_are_ignored_on_linux() {
        let resolved = paths(
            &[
                ("HOME", "/home/ada"),
                ("XDG_DATA_HOME", "relative/data"),
                ("XDG_CACHE_HOME", "relative/cache"),
                ("XDG_STATE_HOME", "relative/state"),
                ("XDG_CONFIG_HOME", "relative/config"),
            ],
            TargetOs::Linux,
        );
        assert_eq!(resolved.support, PathBuf::from("/home/ada/.local/share/snapx"));
        assert_eq!(resolved.cache, PathBuf::from("/home/ada/.cache/snapx"));
        assert_eq!(resolved.state, PathBuf::from("/home/ada/.local/state/snapx"));
        assert_eq!(resolved.config, PathBuf::from("/home/ada/.config/snapx"));
    }

    #[test]
    fn macos_uses_the_library_layout() {
        let resolved = paths(&[("HOME", "/Users/ada"), ("TMPDIR", "/var/folders/xy/T/")], TargetOs::MacOs);
        assert_eq!(resolved.support, PathBuf::from("/Users/ada/Library/Application Support/Snapx"));
        assert_eq!(resolved.cache, PathBuf::from("/Users/ada/Library/Caches/Snapx"));
        assert_eq!(resolved.state, PathBuf::from("/Users/ada/Library/Application Support/Snapx/state"));
        assert_eq!(resolved.config, PathBuf::from("/Users/ada/Library/Application Support/Snapx/config"));
        assert_eq!(resolved.logs, PathBuf::from("/Users/ada/Library/Logs/Snapx"));
        assert_eq!(resolved.runtime, PathBuf::from("/var/folders/xy/T/Snapx-501"));
        assert_eq!(resolved.config.join("settings.json"), PathBuf::from("/Users/ada/Library/Application Support/Snapx/config/settings.json"));
    }

    #[test]
    fn macos_ignores_xdg_and_falls_back_to_slash_tmp() {
        let resolved = paths(&[("HOME", "/Users/ada"), ("XDG_DATA_HOME", "/data")], TargetOs::MacOs);
        assert_eq!(resolved.support, PathBuf::from("/Users/ada/Library/Application Support/Snapx"));
        assert_eq!(resolved.runtime, PathBuf::from("/tmp/Snapx-501"));
    }

    #[test]
    fn snapx_root_overrides_every_path_on_both_platforms() {
        for os in [TargetOs::Linux, TargetOs::MacOs] {
            let resolved = paths(
                &[
                    ("HOME", "/home/ada"),
                    ("XDG_DATA_HOME", "/data"),
                    ("XDG_CONFIG_HOME", "/config"),
                    ("TMPDIR", "/tmp/dir"),
                    ("SNAPX_ROOT", "/tmp/snapx-test"),
                ],
                os,
            );
            assert_eq!(resolved.support, PathBuf::from("/tmp/snapx-test/data"));
            assert_eq!(resolved.cache, PathBuf::from("/tmp/snapx-test/cache"));
            assert_eq!(resolved.state, PathBuf::from("/tmp/snapx-test/state"));
            assert_eq!(resolved.config, PathBuf::from("/tmp/snapx-test/config"));
            assert_eq!(resolved.logs, PathBuf::from("/tmp/snapx-test/logs"));
            assert_eq!(resolved.runtime, PathBuf::from("/tmp/snapx-test/run"));
        }
    }

    #[test]
    fn relative_snapx_root_is_rejected() {
        for root in ["relative/root", ""] {
            let resolved = paths(&[("HOME", "/home/ada"), ("SNAPX_ROOT", root)], TargetOs::Linux);
            assert_eq!(resolved.support, PathBuf::from("/home/ada/.local/share/snapx"));
        }
    }

    #[test]
    fn wrappers_match_the_resolver() {
        let resolved = resolve();
        assert_eq!(support(), resolved.support);
        assert_eq!(cache(), resolved.cache);
        assert_eq!(state(), resolved.state);
        assert_eq!(config(), resolved.config);
        assert_eq!(logs(), resolved.logs);
        assert_eq!(runtime(), resolved.runtime);
        assert_eq!(settings_file(), resolved.config.join("settings.json"));
        assert_eq!(default_index(), resolved.support.join("index"));
    }
}
