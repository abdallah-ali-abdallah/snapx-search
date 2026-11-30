#![cfg(any(target_os = "linux", target_os = "macos"))]

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_snapx"));
    command.env("SNAPX_ROOT", root).env("LC_ALL", "en_US.UTF-8");
    command
}

fn json_output(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn serve(mut command: Command, root: &Path, request: Value) -> Value {
    let mut child = command
        .arg("serve")
        .arg("--index")
        .arg(root.join("index"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", request).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn config(root: &Path, apps: bool, settings: bool) {
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config/settings.json"), json!({
        "launcher": {"providers": {"apps": {"enabled": apps}, "settings": {"enabled": settings}}}
    }).to_string()).unwrap();
}

fn row_action(reply: &Value, kind: &str, id: &str) -> Option<Value> {
    reply["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == kind && row["action"]["id"] == id)
        .map(|row| row["action"].clone())
}

#[test]
fn file_intent_excludes_desktop_catalogs_in_cli_and_serve() {
    let root = tempfile::tempdir().unwrap();
    config(root.path(), true, true);
    for query in ["video agent control gps", "فيديو control", "vidéo control"] {
        let direct = json_output(cli(root.path()).args(["launcher", "--json", query]));
        let ipc = serve(cli(root.path()), root.path(), json!({"id":1,"op":"launcher","query":query}));
        for reply in [direct, ipc] {
            assert!(reply["rows"].as_array().unwrap().iter().all(|row|
                !matches!(row["kind"].as_str(), Some("setting" | "omarchy" | "app"))),
                "{query}: {reply}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn native_panes_have_the_same_action_in_cli_and_serve_and_use_the_settings_gate() {
    if !Path::new("/System/Applications/System Settings.app/Contents/Resources/Sidebar.plist")
        .is_file()
    {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    config(path, false, true);
    let id = "com.apple.wifi-settings-extension";
    let expected = json!({"type":"open_setting","source":"macos","id":id});
    for query in ["wifi", "wi-fi", "wi‑fi", "wi fi"] {
        let direct = json_output(cli(path).args(["launcher", "--json", query]));
        let ipc = serve(
            cli(path),
            path,
            json!({"id":1,"op":"launcher","query":query}),
        );
        assert_eq!(
            row_action(&direct, "setting", id),
            Some(expected.clone()),
            "{direct}"
        );
        assert_eq!(
            row_action(&ipc, "setting", id),
            Some(expected.clone()),
            "{ipc}"
        );
    }
    for (query, id) in [
        ("display", "com.apple.Displays-Settings.extension"),
        (
            "software update",
            "com.apple.Software-Update-Settings.extension",
        ),
        ("storage", "com.apple.settings.Storage"),
    ] {
        let reply = json_output(cli(path).args(["launcher", "--json", query]));
        assert_eq!(
            row_action(&reply, "setting", id).unwrap()["source"],
            "macos"
        );
        if query == "storage" {
            assert!(reply["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["title"] == "Storage"));
        }
    }
    let request = |action| json!({"id":1,"op":"launcher_execute","mode":"effects","action":action});
    let expected_url = "x-apple.systempreferences:com.apple.wifi-settings-extension";
    let legacy = json!({"type":"open_url","url":expected_url});
    for (apps, settings) in [(false, true), (true, false), (true, true), (false, false)] {
        config(path, apps, settings);
        for action in [&expected, &legacy] {
            let reply = serve(cli(path), path, request(action));
            if settings {
                assert_eq!(
                    reply["effects"],
                    json!([{"kind":"open_url","url":expected_url}])
                );
            } else {
                assert!(
                    reply["error"].as_str().unwrap_or("").contains("disabled"),
                    "{reply}"
                );
            }
        }
    }
    let disabled = json_output(cli(path).args(["launcher", "--json", "wifi"]));
    assert!(row_action(&disabled, "setting", id).is_none(), "{disabled}");
    let exclusive = serve(
        cli(path),
        path,
        json!({"id":1,"op":"launcher","query":"3+3"}),
    );
    assert_eq!(exclusive["exclusive"], true);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn session(root: &Path, desktop: &str) -> Command {
        let mut command = cli(root);
        command
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env_remove("SWAYSOCK")
            .env_remove("KDE_SESSION_VERSION")
            .env("HOME", root)
            .env("XDG_CURRENT_DESKTOP", desktop)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_DATA_HOME", root.join("share"))
            .env("XDG_DATA_DIRS", root.join("empty"))
            .env(
                "PATH",
                std::env::join_paths([root.join("bin"), "/usr/bin".into(), "/bin".into()]).unwrap(),
            );
        command
    }

    fn fixture(root: &Path, relative: &str, contents: &str, executable: bool) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        if executable {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn gnome_results_resolve_as_settings_and_open_the_catalog_command() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        fixture(
            path,
            "bin/gnome-control-center",
            "#!/bin/sh\nprintf '%s' \"$1\" > \"$SNAPX_ROOT/launched\"\n",
            true,
        );
        fixture(path, "share/applications/gnome-fixture-panel.desktop",
            "[Desktop Entry]\nType=Application\nName=Fixture Panel\nCategories=X-GNOME-Settings-Panel;\nNoDisplay=true\nOnlyShowIn=GNOME;\nExec=gnome-control-center display\n", false);
        config(path, false, true);
        let command = || {
            let mut cmd = session(path, "custom");
            cmd.env("XDG_SESSION_DESKTOP", "GNOME");
            cmd
        };
        let reply = json_output(command().args(["launcher", "--json", "--run", "fixture panel"]));
        let action = row_action(&reply, "setting", "gnome-fixture-panel").unwrap();
        assert_eq!(action["source"], "gnome");
        let deadline = Instant::now() + Duration::from_secs(3);
        while std::fs::read_to_string(path.join("launched"))
            .as_deref()
            .ok()
            != Some("display")
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let ipc = serve(
            command(),
            path,
            json!({"id":1,"op":"launcher","query":"fixture panel"}),
        );
        assert_eq!(
            row_action(&ipc, "setting", "gnome-fixture-panel"),
            Some(action.clone()),
            "{ipc}"
        );
        config(path, true, false);
        for action in [
            action,
            json!({"type":"launch_app","id":"gnome-fixture-panel"}),
        ] {
            let blocked = serve(
                command(),
                path,
                json!({"id":1,"op":"launcher_execute","mode":"effects","action":action}),
            );
            assert!(
                blocked["error"].as_str().unwrap_or("").contains("disabled"),
                "{blocked}"
            );
        }
    }

    #[test]
    fn plasma_lists_plugin_only_modules_and_uses_the_active_generation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        for generation in ["5", "6"] {
            fixture(path, &format!("bin/kcmshell{generation}"),
                "#!/bin/sh\n[ \"$1\" = --list ] && printf '%s\\n' 'kcm_kwinscreenedges - Configure active screen corners and edges'\n", true);
        }
        let mut command = session(path, "KDE");
        command.env("KDE_SESSION_VERSION", "5");
        let result = serve(
            command,
            path,
            json!({"id":1,"op":"launcher","query":"Screen Edges"}),
        );
        let action = row_action(&result, "setting", "kcm_kwinscreenedges").unwrap();
        let mut command = session(path, "KDE");
        command.env("KDE_SESSION_VERSION", "5");
        let result = serve(
            command,
            path,
            json!({"id":1,"op":"launcher_execute","mode":"effects","action":action}),
        );
        assert_eq!(
            result["effects"],
            json!([{"kind":"launch_setting","argv":["kcmshell5","kcm_kwinscreenedges"]}])
        );
    }

    #[test]
    fn omarchy_search_is_available_through_cli_and_serve_and_obeys_provider_state() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        fixture(
            path,
            "omarchy/default/omarchy/omarchy-menu.jsonc",
            r#"{"appearance":{"label":"Appearance"},"appearance.background":{"label":"Background","aliases":["wallpaper"],"action":"true"}}"#,
            false,
        );
        let command = || {
            let mut cmd = session(path, "Hyprland");
            cmd.env("OMARCHY_PATH", path.join("omarchy"));
            cmd
        };
        let reply = json_output(command().args(["launcher", "--json", "change wallpaper"]));
        let action = row_action(&reply, "omarchy", "appearance.background").unwrap();
        let ipc = serve(
            command(),
            path,
            json!({"id":1,"op":"launcher","query":"change wallpaper"}),
        );
        assert_eq!(
            row_action(&ipc, "omarchy", "appearance.background"),
            Some(action),
            "{ipc}"
        );
        config(path, true, false);
        let ipc = serve(
            command(),
            path,
            json!({"id":1,"op":"launcher","query":"change wallpaper"}),
        );
        assert!(
            row_action(&ipc, "omarchy", "appearance.background").is_none(),
            "{ipc}"
        );
    }
}
