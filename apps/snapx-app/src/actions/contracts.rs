use super::*;
use crate::quick::{apps::AppEntry, launcher::Launcher, snippets::Snippets};
use serde_json::{json, Value};
use std::collections::HashMap;

fn actions() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../../tests/contracts/actions_legacy.json")).unwrap()
}
fn fixture() -> (tempfile::TempDir, Launcher) {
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
#[test]
fn all_35_legacy_json_shapes_and_three_client_routes_are_explicit() {
    let values = actions();
    assert_eq!(values.len(), 35);
    let rejected = [
        "open_file_buffer",
        "restore_backup",
        "edit_quicklinks",
        "start_timer",
        "cancel_timer",
        "delete_event",
        "reopen_history",
    ];
    let effects = HashMap::from([
        ("open_file_buffer", UiEffect::FileBuffer),
        ("restore_backup", UiEffect::BackupReview),
        ("edit_quicklinks", UiEffect::Quicklinks),
        ("start_timer", UiEffect::StartTimer),
        ("cancel_timer", UiEffect::CancelTimer),
        ("delete_event", UiEffect::DeleteEvent),
        ("reopen_history", UiEffect::History),
        ("agent", UiEffect::Agent),
        ("omarchy_menu", UiEffect::Omarchy),
        ("set_clipboard_capture", UiEffect::ClipboardCapture),
        ("system", UiEffect::System),
        ("edit_snippets", UiEffect::Snippets),
        ("open_note", UiEffect::Note),
        ("export_backup", UiEffect::BackupExport),
        ("set_search", UiEffect::Search),
        ("container", UiEffect::Container),
        ("terminate_processes", UiEffect::TerminateProcesses),
        ("kill_app", UiEffect::KillApp),
    ]);
    for expected in values {
        let action: Action = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(&action).unwrap(), expected);
        let kind = expected["type"].as_str().unwrap();
        for context in [ClientContext::cli(), ClientContext::serve()] {
            match decide(&action, &context) {
                ActionDecision::Rejected(error) => {
                    assert!(rejected.contains(&kind), "{kind}");
                    assert_eq!(error.kind, ErrorKind::RequiresUi);
                }
                ActionDecision::Ready(prepared) => {
                    assert!(!rejected.contains(&kind), "{kind}");
                    assert_eq!(serde_json::to_value(prepared.action()).unwrap(), expected);
                }
                _ => panic!("direct client unexpectedly needs UI for {kind}"),
            }
        }
        match decide(&action, &ClientContext::gtk(42)) {
            ActionDecision::Ready(_) => assert!(!effects.contains_key(kind), "{kind}"),
            ActionDecision::UiRequired(request) => {
                assert_eq!(Some(&request.effect()), effects.get(kind), "{kind}")
            }
            ActionDecision::ConfirmationRequired(request) => {
                assert!(["delete_event", "omarchy_menu", "system"].contains(&kind));
                assert_eq!(Some(&request.effect()), effects.get(kind));
            }
            ActionDecision::Rejected(error) => panic!("GTK rejected {kind}: {error}"),
        }
    }
}
#[derive(Default)]
struct FakePorts {
    calls: Vec<Value>,
    fail: bool,
    settings: Value,
    paths: Option<ActionPaths>,
}
impl FakePorts {
    fn call(&mut self, value: Value) -> anyhow::Result<()> {
        self.calls.push(value);
        if self.fail {
            anyhow::bail!("fixture unavailable");
        }
        Ok(())
    }
}
impl ActionPorts for FakePorts {
    fn paths(&self) -> ActionPaths {
        self.paths.clone().unwrap_or_default()
    }
    fn export_backup(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        self.call(json!(["backup", path]))
    }
    fn restore_image(&mut self, mime: &str, data: Vec<u8>) -> anyhow::Result<()> {
        self.call(json!(["restore_image", mime, data.len()]))
    }
    fn restore_files(&mut self, files: Vec<String>) -> anyhow::Result<()> {
        self.call(json!(["restore_files", files]))
    }
    fn clipboard_open(&mut self) -> anyhow::Result<()> {
        self.call(json!(["clipboard_open"]))
    }
    fn clipboard_read(&mut self) -> anyhow::Result<String> {
        self.call(json!(["clipboard_read"]))?;
        Ok("نص $HOME".into())
    }
    fn clipboard_write(&mut self, text: String, snippet: bool) -> anyhow::Result<()> {
        self.call(json!(["clipboard_write", text, snippet]))
    }
    fn open(&mut self, target: &std::path::Path, context: &str) -> anyhow::Result<()> {
        self.call(json!(["open", target.to_string_lossy(), context]))
    }
    fn launch_app(&mut self, entry: &AppEntry, files: &[std::path::PathBuf]) -> anyhow::Result<()> {
        self.call(json!(["launch", entry.id, entry.exec, files]))
    }
    fn system(&mut self, id: &str) -> anyhow::Result<()> {
        self.call(json!(["system", id]))
    }
    fn shell(&mut self, command: &str) -> anyhow::Result<()> {
        self.call(json!(["shell", command]))
    }
    fn agent(&mut self, prompt: &str) -> anyhow::Result<()> {
        self.call(json!(["agent", prompt]))
    }
    fn omarchy(&mut self, id: &str, fingerprint: &str) -> anyhow::Result<()> {
        self.call(json!(["omarchy", id, fingerprint]))
    }
    fn install(
        &mut self,
        source: &crate::quick::catalog::Source,
        package: &str,
        remote: &str,
    ) -> anyhow::Result<()> {
        self.call(json!(["install", source, package, remote]))
    }
    fn settings(&mut self) -> Value {
        self.settings.clone()
    }
    fn container(
        &mut self,
        engine: crate::quick::containers::Engine,
        id: &str,
        operation: crate::quick::containers::Operation,
        shell: &str,
    ) -> anyhow::Result<()> {
        self.call(json!(["container", engine, id, operation, shell]))
    }
    fn kill(&mut self, pids: &[u32]) -> anyhow::Result<usize> {
        self.call(json!(["kill", pids]))?;
        Ok(pids.len())
    }
    fn terminate(&mut self, processes: &[(u32, u64)]) -> anyhow::Result<usize> {
        self.call(json!(["terminate", processes]))?;
        Ok(processes.len())
    }
}
#[test]
fn copy_and_snippet_effects_preserve_literal_text_and_read_only_when_needed() {
    let (_temp, launcher) = fixture();
    let mut ports = FakePorts::default();
    for text in [
        "مرحبا $HOME;`literal`",
        "{newline}plain",
        "{clipboard} suffix",
    ] {
        execute(
            &Action::CopySnippet { text: text.into() },
            &ClientContext::cli(),
            &launcher,
            &mut ports,
        )
        .unwrap();
    }
    assert_eq!(
        ports.calls,
        vec![
            json!(["clipboard_open"]),
            json!(["clipboard_write", "مرحبا $HOME;`literal`", true]),
            json!(["clipboard_open"]),
            json!(["clipboard_write", "\nplain", true]),
            json!(["clipboard_open"]),
            json!(["clipboard_read"]),
            json!(["clipboard_write", "نص $HOME suffix", true])
        ]
    );
    ports.fail = true;
    assert!(execute(
        &Action::Copy {
            text: "unchanged".into()
        },
        &ClientContext::serve(),
        &launcher,
        &mut ports
    )
    .is_err());
    assert_eq!(ports.calls.last().unwrap(), &json!(["clipboard_open"]));
}
#[test]
fn opening_revalidates_target_and_preserves_unicode_spaces_and_shell_characters() {
    let (temp, launcher) = fixture();
    let mut ports = FakePorts::default();
    let path = temp.path().join("النيل $HOME;`literal` file.txt");
    std::fs::write(&path, "fixture").unwrap();
    let action = Action::OpenPath {
        path: path.to_string_lossy().into_owned(),
        directory: false,
    };
    assert!(matches!(
        execute(&action, &ClientContext::cli(), &launcher, &mut ports).unwrap(),
        ActionCompletion::Scheduled(_)
    ));
    assert_eq!(ports.calls[0], json!(["open", path, "opening quicklink"]));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(
        execute(&action, &ClientContext::cli(), &launcher, &mut ports)
            .unwrap_err()
            .to_string(),
        "quicklink target has the wrong type"
    );
    assert_eq!(ports.calls.len(), 1);
    assert_eq!(
        execute(
            &Action::OpenPath {
                path: "relative".into(),
                directory: false
            },
            &ClientContext::cli(),
            &launcher,
            &mut ports
        )
        .unwrap_err()
        .to_string(),
        "quicklink path must be absolute"
    );
    assert_eq!(
        execute(
            &Action::OpenUrl { url: "  ".into() },
            &ClientContext::cli(),
            &launcher,
            &mut ports
        )
        .unwrap_err()
        .to_string(),
        "empty URL"
    );
}
#[test]
fn usage_is_recorded_only_after_successful_launch_and_scheduling_is_distinct() {
    let (temp, launcher) = fixture();
    let mut ports = FakePorts {
        fail: true,
        ..Default::default()
    };
    let action = Action::LaunchApp {
        id: "fixture".into(),
        files: Vec::new(),
    };
    assert!(execute(&action, &ClientContext::cli(), &launcher, &mut ports).is_err());
    assert!(!temp.path().join("usage.json").exists());
    ports.fail = false;
    let completion = execute(&action, &ClientContext::serve(), &launcher, &mut ports).unwrap();
    let ActionCompletion::Scheduled(ticket) = completion else {
        panic!("spawn is scheduled, not completed")
    };
    assert!(ticket.complete(&ClientContext::serve()));
    assert!(!ticket.clone().complete(&ClientContext::serve()));
    assert_eq!(
        ports.calls.last().unwrap(),
        &json!(["launch", "fixture", "literal $HOME ; %U", []])
    );
    let usage: Value =
        serde_json::from_slice(&std::fs::read(temp.path().join("usage.json")).unwrap()).unwrap();
    assert_eq!(usage["fixture"]["count"], 1);
    assert!(matches!(
        execute(
            &Action::SetSearch {
                text: "ignored".into()
            },
            &ClientContext::cli(),
            &launcher,
            &mut ports
        )
        .unwrap(),
        ActionCompletion::Completed(_)
    ));
    assert!(execute(
        &Action::LaunchApp {
            id: "missing".into(),
            files: Vec::new(),
        },
        &ClientContext::cli(),
        &launcher,
        &mut ports
    )
    .unwrap_err()
    .to_string()
    .contains("no installed application missing"));
}
#[test]
fn launch_documents_reach_the_adapter_literally() {
    let (_temp, launcher) = fixture();
    let mut ports = FakePorts::default();
    let files = vec![
        std::path::PathBuf::from("/tmp/النيل $HOME; report.pdf"),
        std::path::PathBuf::from("/tmp/-leading space.txt"),
    ];
    let action = Action::LaunchApp {
        id: "fixture".into(),
        files: files.clone(),
    };
    let wire = serde_json::to_value(&action).unwrap();
    assert_eq!(wire["files"], json!(files.clone()));
    execute(&action, &ClientContext::serve(), &launcher, &mut ports).unwrap();
    assert_eq!(
        ports.calls.last().unwrap(),
        &json!(["launch", "fixture", "literal $HOME ; %U", files])
    );
}

#[test]
fn process_identity_container_scope_and_explicit_platform_routes_reach_ports_unchanged() {
    let (_temp, launcher) = fixture();
    let mut ports = FakePorts::default();
    for value in actions().into_iter().filter(|a| {
        [
            "system",
            "shell",
            "agent",
            "omarchy_menu",
            "install_app",
            "kill_app",
            "terminate_processes",
        ]
        .contains(&a["type"].as_str().unwrap())
    }) {
        let action = serde_json::from_value(value).unwrap();
        execute(&action, &ClientContext::serve(), &launcher, &mut ports).unwrap();
    }
    assert!(ports.calls.contains(&json!(["terminate", [[11, 22]]])));
    assert!(ports.calls.contains(&json!(["kill", [11, 12]])));
    assert!(ports
        .calls
        .contains(&json!(["omarchy", "system.shutdown", "fingerprint"])));
    let action: Action = serde_json::from_value(
        actions()
            .into_iter()
            .find(|a| a["type"] == "container")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        execute(&action, &ClientContext::cli(), &launcher, &mut ports)
            .unwrap_err()
            .to_string(),
        "Docker integration is disabled"
    );
    ports.settings = json!({"containers_docker_enabled":true,"containers_shell":"bash"});
    execute(&action, &ClientContext::cli(), &launcher, &mut ports).unwrap();
    assert_eq!(
        ports.calls.last().unwrap(),
        &json!(["container", "docker", "abc123", "logs", "bash"])
    );
}
#[test]
fn confirmation_is_bound_to_action_and_generation_and_completion_is_once_only() {
    let action = Action::System {
        id: "shutdown".into(),
    };
    let ActionDecision::ConfirmationRequired(request) = decide(&action, &ClientContext::gtk(7))
    else {
        panic!()
    };
    assert_eq!(
        request.approve(&ClientContext::gtk(8)).unwrap_err().kind,
        ErrorKind::StaleContext
    );
    let ActionDecision::ConfirmationRequired(request) = decide(&action, &ClientContext::gtk(7))
    else {
        panic!()
    };
    let request = request.approve(&ClientContext::gtk(7)).unwrap();
    assert_eq!(
        serde_json::to_value(request.action()).unwrap(),
        json!({"type":"system","id":"shutdown"})
    );
    let ticket = request.ticket();
    assert!(!ticket.complete(&ClientContext::gtk(8)));
    assert!(ticket.complete(&ClientContext::gtk(7)));
    assert!(!ticket.complete(&ClientContext::gtk(7)));
    for value in [
        json!({"type":"restore_backup","source":"/tmp/archive","approved":true}),
        json!({"type":"delete_event","id":"id","date":"2026-01-01","title":"Nile","approved":true}),
    ] {
        let action = serde_json::from_value(value).unwrap();
        assert!(matches!(
            decide(&action, &ClientContext::serve()),
            ActionDecision::Rejected(_)
        ));
    }
}

#[test]
fn clipboard_storage_and_helper_failures_preserve_pin_delete_and_restore_semantics() {
    let (temp, mut launcher) = fixture();
    let mut store =
        crate::quick::clipboard::ClipboardStore::open(&temp.path().join("clipboard.sqlite"), 500)
            .unwrap();
    store.record("saved text").unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    store.record_image(png.get_ref(), "image/png").unwrap();
    store
        .record_files(b"file:///tmp/Nile%20file.txt\r\n")
        .unwrap();
    let entries = store.entries(10).unwrap();
    let text = entries.iter().find(|e| e.kind == "text").unwrap();
    let image = entries.iter().find(|e| e.kind == "image").unwrap();
    let files = entries.iter().find(|e| e.kind == "files").unwrap();
    launcher.clipboard = Some(store);
    let mut ports = FakePorts::default();
    let run = |action: &Action, ports: &mut FakePorts| {
        execute(action, &ClientContext::cli(), &launcher, ports)
    };
    run(
        &Action::PinClipboard {
            id: text.id,
            pinned: true,
        },
        &mut ports,
    )
    .unwrap();
    run(
        &Action::RestoreClipboardImage {
            id: image.id,
            text: image.text.clone(),
            pinned: false,
        },
        &mut ports,
    )
    .unwrap();
    run(
        &Action::RestoreClipboardFiles {
            id: files.id,
            text: files.text.clone(),
            pinned: false,
        },
        &mut ports,
    )
    .unwrap();
    assert!(ports
        .calls
        .contains(&json!(["restore_image", "image/png", png.get_ref().len()])));
    assert!(ports
        .calls
        .contains(&json!(["restore_files", ["file:///tmp/Nile%20file.txt"]])));
    assert!(run(
        &Action::DeleteClipboard {
            id: text.id,
            text: "stale text".into()
        },
        &mut ports
    )
    .is_err());
    run(&Action::ClearClipboard, &mut ports).unwrap();
    assert_eq!(
        launcher
            .clipboard
            .as_ref()
            .unwrap()
            .entries(10)
            .unwrap()
            .len(),
        1
    );
    run(
        &Action::DeleteClipboard {
            id: text.id,
            text: text.text.clone(),
        },
        &mut ports,
    )
    .unwrap();
    assert!(launcher
        .clipboard
        .as_ref()
        .unwrap()
        .entries(10)
        .unwrap()
        .is_empty());
    ports.fail = true;
    assert!(run(
        &Action::RestoreClipboardImage {
            id: image.id,
            text: image.text.clone(),
            pinned: false
        },
        &mut ports
    )
    .is_err());
    let (_temp, missing) = fixture();
    for action in [
        Action::PinClipboard {
            id: 1,
            pinned: false,
        },
        Action::DeleteClipboard {
            id: 1,
            text: "x".into(),
        },
        Action::ClearClipboard,
        Action::RestoreClipboardFiles {
            id: 1,
            text: "x".into(),
            pinned: false,
        },
        Action::RestoreClipboardImage {
            id: 1,
            text: "x".into(),
            pinned: false,
        },
    ] {
        assert_eq!(
            execute(&action, &ClientContext::serve(), &missing, &mut ports)
                .unwrap_err()
                .to_string(),
            "clipboard history unavailable"
        );
    }
}
#[test]
fn data_writes_use_client_paths_and_ui_only_actions_cannot_be_executed_directly() {
    let (temp, launcher) = fixture();
    let paths = ActionPaths {
        clipboard_config: temp.path().join("clipboard.json"),
        notes: temp.path().join("notes"),
        events: temp.path().join("events"),
        reminders: temp.path().join("reminders"),
    };
    let mut ports = FakePorts {
        paths: Some(paths.clone()),
        ..Default::default()
    };
    for action in [
        Action::SetClipboardCapture { enabled: false },
        Action::CreateNote {
            text: "النيل".into(),
        },
        Action::CreateEvent {
            date: "2026-12-01".into(),
            title: "Nile".into(),
            recurrence: None,
        },
        Action::EditSnippets,
        Action::ExportBackup {
            destination: "/tmp/fixture.zip".into(),
        },
    ] {
        execute(&action, &ClientContext::cli(), &launcher, &mut ports).unwrap();
    }
    assert!(
        !crate::quick::clipboard::ClipboardConfig::load_checked(&paths.clipboard_config)
            .unwrap()
            .enabled
    );
    assert_eq!(
        crate::quick::events::list(&paths.events, None)
            .unwrap()
            .len(),
        1
    );
    let notes = crate::quick::notes::search(&paths.notes, "النيل", 10);
    assert_eq!(notes.len(), 1);
    execute(
        &Action::OpenNote {
            id: notes[0].id.clone(),
        },
        &ClientContext::cli(),
        &launcher,
        &mut ports,
    )
    .unwrap();
    assert!(ports
        .calls
        .iter()
        .any(|call| call[0] == "open" && call[2] == "opening note"));
    assert!(execute(
        &Action::CompleteReminder {
            id: "missing".into()
        },
        &ClientContext::cli(),
        &launcher,
        &mut ports
    )
    .is_err());
    assert!(execute(
        &Action::DeleteEvent {
            id: "event".into(),
            date: "2026-12-01".into(),
            title: "Nile".into()
        },
        &ClientContext::cli(),
        &launcher,
        &mut ports
    )
    .unwrap_err()
    .to_string()
    .contains("confirmation in the launcher"));
}

#[test]
fn old_optional_payload_fields_and_nonconfirming_desktop_actions_remain_compatible() {
    let history: Action =
        serde_json::from_value(json!({"type":"reopen_history","query":"Nile","mode":"all"}))
            .unwrap();
    assert_eq!(serde_json::to_value(history).unwrap()["id"], Value::Null);
    let container: Action = serde_json::from_value(
        json!({"type":"container","engine":"podman","id":"abc","operation":"logs"}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(container).unwrap()["details"],
        json!({"image":"","status":"","ports":"","cpu":"","memory":"","memory_percent":""})
    );
    let process: Action = serde_json::from_value(
        json!({"type":"terminate_processes","processes":[[1,2]],"name":"fixture"}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(process).unwrap()["executable_paths"],
        json!([])
    );
    for action in [
        Action::System {
            id: "window_left".into(),
        },
        Action::OmarchyMenu {
            id: "appearance.theme".into(),
            fingerprint: "unchanged".into(),
        },
    ] {
        assert!(matches!(
            decide(&action, &ClientContext::gtk(1)),
            ActionDecision::UiRequired(_)
        ));
        assert!(matches!(
            decide(&action, &ClientContext::cli()),
            ActionDecision::Ready(_)
        ));
    }
    let error = ActionPorts::system(&mut NativePorts::default(), "__unknown_fixture__")
        .unwrap_err()
        .to_string();
    #[cfg(target_os = "linux")]
    assert!(error.contains("no system command"), "{error}");
    #[cfg(not(target_os = "linux"))]
    assert!(error.contains("system integration unavailable"), "{error}");
}
