//! Effects-mode, confirmation and v2-compatibility tests for `snapx serve`.
//!
//! Every test is headless and uses temp dirs. Fake desktop tools on `PATH` write a marker if
//! the engine ever executes a platform effect in effects mode.
use super::*;
use serde_json::json;
use snapx_app::actions::{
    decide, execute, ActionDecision, ActionPorts, ClientContext as ActionContext,
};
use snapx_app::quick::{apps::AppEntry, launcher::Launcher, snippets::Snippets};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

fn launcher_fixture() -> (tempfile::TempDir, Launcher) {
    let temp = tempfile::tempdir().unwrap();
    let app = AppEntry {
        id: "fixture".into(),
        name: "Fixture".into(),
        generic: String::new(),
        comment: String::new(),
        keywords: Vec::new(),
        exec: "literal $HOME ; %U".into(),
        icon: String::new(),
        path: String::new(),
        settings_topics: Vec::new(),
        terminal: false,
    };
    let launcher = Launcher::new(
        vec![app],
        None,
        Snippets::load(&temp.path().join("snippets.json")),
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .with_app_usage_path(temp.path().join("usage.json"));
    (temp, launcher)
}

fn prepared(action: &Action, context: ActionContext) -> PreparedAction {
    match decide(action, &context) {
        ActionDecision::Ready(prepared) => prepared,
        other => panic!("expected a ready action, got {other:?}"),
    }
}

/// Fake desktop tools that record every invocation. Nothing should call them in effects mode.
fn fake_tools(directory: &Path) -> PathBuf {
    let marker = directory.join("called.txt");
    for name in ["xdg-open", "gtk-launch", "loginctl", "systemctl", "hyprctl"] {
        let path = directory.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s %s\\n' '{name}' \"$*\" >> '{}'\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    marker
}

fn env_lock() -> &'static Mutex<()> {
    static LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
    &LOCK
}

fn with_environment<T>(tools: &Path, root: &Path, run: impl FnOnce() -> T) -> T {
    let _guard = env_lock().lock().unwrap();
    let old_path = std::env::var_os("PATH");
    let old_root = std::env::var_os("SNAPX_ROOT");
    let mut path = tools.as_os_str().to_owned();
    if let Some(existing) = &old_path {
        path.push(":");
        path.push(existing);
    }
    std::env::set_var("PATH", path);
    std::env::set_var("SNAPX_ROOT", root);
    let result = run();
    match old_path {
        Some(value) => std::env::set_var("PATH", value),
        None => std::env::remove_var("PATH"),
    }
    match old_root {
        Some(value) => std::env::set_var("SNAPX_ROOT", value),
        None => std::env::remove_var("SNAPX_ROOT"),
    }
    result
}

#[derive(Default)]
struct Recorder {
    calls: Vec<String>,
}
impl ActionPorts for Recorder {
    fn clipboard_open(&mut self) -> anyhow::Result<()> {
        self.calls.push("clipboard_open".into());
        Ok(())
    }
    fn clipboard_write(&mut self, text: String, _snippet: bool) -> anyhow::Result<()> {
        self.calls.push(format!("clipboard_write:{text}"));
        Ok(())
    }
    fn open(&mut self, target: &Path, context: &str) -> anyhow::Result<()> {
        self.calls
            .push(format!("open:{}:{context}", target.display()));
        Ok(())
    }
    fn system(&mut self, id: &str) -> anyhow::Result<()> {
        self.calls.push(format!("system:{id}"));
        Ok(())
    }
}

#[test]
fn plan_is_pure_and_execute_uses_the_same_plan() {
    let (_temp, launcher) = launcher_fixture();
    let action = Action::Copy {
        text: "لا تشغّل شيئاً".into(),
    };
    let prepared = prepared(&action, ActionContext::shell());
    let mut ports = Recorder::default();
    let plan = snapx_app::actions::plan(&prepared, &launcher, &mut ports).unwrap();
    assert!(ports.calls.is_empty(), "planning must not execute effects");
    assert_eq!(plan.effects[0].kind(), "clipboard_write");

    let mut ports = Recorder::default();
    execute(&action, &ActionContext::cli(), &launcher, &mut ports).unwrap();
    assert_eq!(
        ports.calls,
        vec!["clipboard_open", "clipboard_write:لا تشغّل شيئاً"]
    );
}

#[test]
fn effects_mode_returns_typed_effects_and_leaves_fake_tools_unused() {
    let temp = tempfile::tempdir().unwrap();
    let tools = temp.path().join("bin");
    let root = temp.path().join("root");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let marker = fake_tools(&tools);
    let (_fixture, launcher) = launcher_fixture();
    let file = temp.path().join("report.txt");
    std::fs::write(&file, "fixture").unwrap();

    let result = with_environment(&tools, &root, || {
        let mut confirmations = Confirmations::default();
        let opened = shell_effects_with(
            Action::OpenPath {
                path: file.to_string_lossy().into_owned(),
                directory: false,
            },
            &mut confirmations,
            &launcher,
        )
        .unwrap();
        assert_eq!(opened[0].kind(), "open");
        let document = temp.path().join("النيل $HOME; report.pdf");
        std::fs::write(&document, "fixture").unwrap();
        let launched = shell_effects_with(
            Action::LaunchApp {
                id: "fixture".into(),
                files: vec![document.clone()],
            },
            &mut confirmations,
            &launcher,
        )
        .unwrap();
        assert_eq!(launched[0].kind(), "launch_app");
        assert_eq!(
            serde_json::to_value(&launched[0]).unwrap(),
            json!({
                "kind": "launch_app",
                "app_id": "fixture",
                "files": [document]
            })
        );
        let confirm = shell_effects_with(
            Action::System {
                id: "shutdown".into(),
            },
            &mut confirmations,
            &launcher,
        )
        .unwrap();
        assert_eq!(confirm[0].kind(), "confirm");
        opened
    });
    assert_eq!(result[0].kind(), "open");
    assert!(!marker.exists(), "effects mode spawned a fake desktop tool");
}

#[test]
fn shell_policy_rejects_ui_only_actions() {
    let (_temp, launcher) = launcher_fixture();
    let mut confirmations = Confirmations::default();
    let error = shell_effects_with(
        Action::ReopenHistory {
            query: "invoice".into(),
            mode: "all".into(),
            id: None,
        },
        &mut confirmations,
        &launcher,
    )
    .unwrap_err();
    assert!(error.to_string().contains("running launcher"), "{error}");
}

#[test]
fn confirmation_approve_reject_expire_and_replay() {
    let (_temp, launcher) = launcher_fixture();
    let action = Action::System {
        id: "shutdown".into(),
    };
    let mut confirmations = Confirmations::default();

    let effects = shell_effects_with(action.clone(), &mut confirmations, &launcher).unwrap();
    let Effect::Confirm { token, .. } = &effects[0] else {
        panic!("expected a confirmation effect");
    };
    assert_eq!(token.len(), 32, "unguessable token is 128 bits of hex");
    let approved = confirm_action_with(
        &json!({"token": token, "accept": true}),
        &mut confirmations,
        &launcher,
    )
    .unwrap();
    assert_eq!(approved["confirmed"], json!(true));
    assert_eq!(approved["effects"][0]["kind"], "system");
    assert_eq!(approved["effects"][0]["action"]["kind"], "shutdown");
    assert!(confirm_action_with(
        &json!({"token": token, "accept": true}),
        &mut confirmations,
        &launcher
    )
    .is_err());

    let effects = shell_effects_with(action.clone(), &mut confirmations, &launcher).unwrap();
    let Effect::Confirm { token, .. } = &effects[0] else {
        panic!("expected a confirmation effect");
    };
    let rejected = confirm_action_with(
        &json!({"token": token, "accept": false}),
        &mut confirmations,
        &launcher,
    )
    .unwrap();
    assert_eq!(
        rejected,
        json!({"ok": true, "confirmed": false, "effects": []})
    );
    assert!(confirm_action_with(
        &json!({"token": token, "accept": true}),
        &mut confirmations,
        &launcher
    )
    .is_err());

    let expired = confirmations.issue_at(
        action,
        Instant::now() - Duration::from_secs(61),
    );
    let error = confirm_action_with(
        &json!({"token": expired, "accept": true}),
        &mut confirmations,
        &launcher,
    )
    .unwrap_err();
    assert!(error.to_string().contains("expired"), "{error}");
}

#[test]
fn json_cannot_self_confirm_an_action() {
    let (_temp, launcher) = launcher_fixture();
    let action: Action = serde_json::from_value(json!({
        "type": "system",
        "id": "shutdown",
        "confirmed": true,
        "token": "fabricated"
    }))
    .unwrap();
    let mut confirmations = Confirmations::default();
    let effects = shell_effects_with(action, &mut confirmations, &launcher).unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].kind(), "confirm");
}

#[test]
fn confirmation_map_is_bounded() {
    let mut confirmations = Confirmations::default();
    for _ in 0..(MAX_PENDING_CONFIRMATIONS + 5) {
        confirmations.issue(Action::System {
            id: "shutdown".into(),
        });
    }
    assert_eq!(confirmations.pending.len(), MAX_PENDING_CONFIRMATIONS);
}

#[test]
fn effects_wire_reply_matches_the_documented_shape() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let tools = temp.path().join("bin");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = fake_tools(&tools);
    let service = Service::new(
        temp.path().join("index"),
        600.0,
        Arc::new((Mutex::new(Inbox::default()), Condvar::new())),
    );
    let mut service = service;
    let reply = with_environment(&tools, &root, || {
        service
            .handle(&json!({
                "op": "launcher_execute",
                "mode": "effects",
                "action": {"type": "open_url", "url": "https://example.com"}
            }))
            .unwrap()
    });
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(reply["effects"][0]["kind"], "open_url");
    assert_eq!(reply["effects"][0]["url"], "https://example.com");
    assert!(!marker.exists());
}

#[test]
fn launcher_confirm_wire_approves_once_and_rejects_replay() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let tools = temp.path().join("bin");
    std::fs::create_dir_all(&tools).unwrap();
    let mut service = Service::new(
        temp.path().join("index"),
        600.0,
        Arc::new((Mutex::new(Inbox::default()), Condvar::new())),
    );
    with_environment(&tools, &root, || {
        let first = service
            .handle(&json!({
                "id": 15,
                "op": "launcher_execute",
                "mode": "effects",
                "action": {"type": "system", "id": "shutdown"}
            }))
            .unwrap();
        assert_eq!(first["effects"][0]["kind"], "confirm");
        let token = first["effects"][0]["token"].as_str().unwrap().to_string();
        let approved = service
            .handle(&json!({"id": 16, "op": "launcher_confirm", "token": token, "accept": true}))
            .unwrap();
        assert_eq!(approved["confirmed"], json!(true));
        assert_eq!(approved["effects"][0]["kind"], "system");
        let replay = service
            .handle(&json!({"id": 17, "op": "launcher_confirm", "token": token, "accept": true}))
            .unwrap_err();
        assert!(replay.to_string().contains("expired"), "{replay}");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn default_mode_keeps_v2_in_process_execution() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let tools = temp.path().join("bin");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = fake_tools(&tools);
    let file = temp.path().join("legacy.txt");
    std::fs::write(&file, "fixture").unwrap();
    let service = Service::new(
        temp.path().join("index"),
        600.0,
        Arc::new((Mutex::new(Inbox::default()), Condvar::new())),
    );
    let mut service = service;
    let reply = with_environment(&tools, &root, || {
        service
            .handle(&json!({
                "op": "launcher_execute",
                "action": {"type": "open_path", "path": file.to_string_lossy(), "directory": false}
            }))
            .unwrap()
    });
    assert_eq!(reply, json!({"ok": true}));
    for _ in 0..200 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let calls = std::fs::read_to_string(&marker).unwrap_or_default();
    assert!(calls.starts_with("xdg-open "), "v2 default did not spawn xdg-open: {calls:?}");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn engine_mode_reports_a_platform_error_instead_of_spawning_linux_tools() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let tools = temp.path().join("bin");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = fake_tools(&tools);
    let mut service = Service::new(
        temp.path().join("index"),
        600.0,
        Arc::new((Mutex::new(Inbox::default()), Condvar::new())),
    );
    let error = with_environment(&tools, &root, || {
        service
            .handle(&json!({
                "op": "launcher_execute",
                "action": {"type": "open_url", "url": "https://example.com"}
            }))
            .unwrap_err()
    });
    assert!(
        error.to_string().contains("unavailable on this platform"),
        "{error}"
    );
    assert!(!marker.exists(), "engine mode spawned a Linux tool");
}
