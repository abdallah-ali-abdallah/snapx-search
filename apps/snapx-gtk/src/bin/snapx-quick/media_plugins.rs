//! Optional per-user codecs. Run before GTK or GStreamer creates worker threads.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

fn plugin_paths(dir: &Path, existing: Option<OsString>) -> Option<OsString> {
    if !dir.is_dir() {
        return None;
    }
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = existing {
        paths.extend(std::env::split_paths(&existing).filter(|path| path != dir));
    }
    std::env::join_paths(paths).ok()
}

pub fn configure() {
    #[cfg(target_os = "macos")]
    if configure_bundle() { return; }
    let path: PathBuf = snapx::paths::support().join("media-plugins/gstreamer-1.28.8");
    let existing =
        std::env::var_os("GST_PLUGIN_PATH_1_0").or_else(|| std::env::var_os("GST_PLUGIN_PATH"));
    if let Some(paths) = plugin_paths(&path, existing) {
        std::env::set_var("GST_PLUGIN_PATH_1_0", paths);
    }
}

#[cfg(target_os = "macos")]
fn configure_bundle() -> bool {
    let Some(contents) = std::env::current_exe().ok()
        .and_then(|exe| exe.parent().and_then(Path::parent).map(Path::to_path_buf)) else { return false; };
    let plugins = contents.join("Resources/lib/gstreamer-1.0");
    let scanner = contents.join("MacOS/gst-plugin-scanner");
    if !plugins.is_dir() || !scanner.is_file() { return false; }
    // Configure before GTK/GStreamer starts threads. Never combine the shipped
    // ABI with a Homebrew or previous per-user codec installation.
    std::env::set_var("GTK_MEDIA", "gstreamer");
    std::env::set_var("GST_PLUGIN_PATH_1_0", &plugins);
    std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", &plugins);
    std::env::set_var("GST_PLUGIN_SCANNER_1_0", scanner);
    let cache = snapx::paths::cache().join("gstreamer-1.28.8-arm64");
    if std::fs::create_dir_all(&cache).is_ok() {
        std::env::set_var("GST_REGISTRY_1_0", cache.join("registry.bin"));
    }
    let gio = contents.join("Resources/lib/gio/modules");
    if gio.is_dir() { std::env::set_var("GIO_EXTRA_MODULES", gio); }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_existing_paths_and_skips_missing_plugin_directory() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("plugins");
        assert!(plugin_paths(&dir, None).is_none());
        std::fs::create_dir(&dir).unwrap();
        let existing = std::env::join_paths([dir.clone(), PathBuf::from("/other")]).unwrap();
        let actual = plugin_paths(&dir, Some(existing)).unwrap();
        assert_eq!(
            std::env::split_paths(&actual).collect::<Vec<_>>(),
            [dir, PathBuf::from("/other")]
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MissingPlugin {
    pub description: String,
    pub detail: String,
}

impl MissingPlugin {
    pub fn arch_package(&self) -> Option<&'static str> {
        if self.detail.starts_with("decoder-video/quicktime")
            || self.detail.starts_with("decoder-video/x-matroska")
        {
            Some("gst-plugins-good")
        } else if self.detail.starts_with("decoder-video/x-h264")
            || self.detail.starts_with("decoder-video/x-h265")
            || (self.detail.starts_with("decoder-audio/mpeg,")
                && self.detail.contains("mpegversion=(int)4"))
        {
            Some("gst-libav")
        } else {
            None
        }
    }
}

/// The discoverer uses the same plugin registry as GTK. Its installer details are
/// emitted even when the command exits successfully with missing streams.
pub(super) fn discover_missing(uri: &str) -> Option<Vec<MissingPlugin>> {
    let tool = snapx::tools::path("gst-discoverer-1.0")?;
    // GNU timeout is not part of macOS. Use the shared bounded process runner,
    // which drains output and always kills/reaps a stalled discoverer.
    let (_, output) = snapx::comic::bounded_command_output(tool.to_str()?, &["--timeout=4", uri], 256 * 1024, std::time::Duration::from_secs(6)).ok()?;
    Some(parse_missing(&String::from_utf8_lossy(&output)))
}

fn parse_missing(output: &str) -> Vec<MissingPlugin> {
    const INSTALLER_PREFIX: &str = "(gstreamer|1.0|gst-discoverer-1.0|";
    let mut missing = Vec::new();
    for line in output.lines() {
        let Some(fields) = line
            .trim()
            .strip_prefix(INSTALLER_PREFIX)
            .and_then(|s| s.strip_suffix(')'))
        else {
            continue;
        };
        let Some((description, detail)) = fields.split_once('|') else {
            continue;
        };
        if !description.is_empty()
            && !detail.is_empty()
            && !missing
                .iter()
                .any(|plugin: &MissingPlugin| plugin.detail == detail)
        {
            missing.push(MissingPlugin {
                description: description.into(),
                detail: detail.into(),
            });
        }
    }
    missing
}

pub(super) fn arch_based(os_release: &str) -> bool {
    os_release
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(key, value)| {
            matches!(key, "ID" | "ID_LIKE")
                && value
                    .trim_matches(['"', '\''])
                    .split_whitespace()
                    .any(|id| id == "arch")
        })
}

#[cfg(test)]
mod diagnostics_tests {
    use super::*;

    #[test]
    fn reports_the_missing_container_and_codecs_including_partial_decode() {
        let output = r#"
Missing plugins
 (gstreamer|1.0|gst-discoverer-1.0|Quicktime demuxer|decoder-video/quicktime, variant=(string)iso)
 (gstreamer|1.0|gst-discoverer-1.0|MPEG-4 AAC decoder|decoder-audio/mpeg, mpegversion=(int)4)
 (gstreamer|1.0|gst-discoverer-1.0|H.264 decoder|decoder-video/x-h264)
 (gstreamer|1.0|gst-discoverer-1.0|H.264 decoder|decoder-video/x-h264)
"#;
        let missing = parse_missing(output);
        assert_eq!(missing.len(), 3);
        assert_eq!(missing[0].description, "Quicktime demuxer");
        assert_eq!(missing[0].arch_package(), Some("gst-plugins-good"));
        assert_eq!(missing[1].arch_package(), Some("gst-libav"));
        assert_eq!(missing[2].arch_package(), Some("gst-libav"));
        assert!(
            parse_missing("An error was encountered: Could not determine type of stream.")
                .is_empty()
        );
        assert!(arch_based("ID=omarchy\nID_LIKE=\"arch\""));
        assert!(!arch_based("ID=ubuntu\nID_LIKE=debian"));
    }
}
