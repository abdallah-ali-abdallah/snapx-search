use std::{
    fs,
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

fn run(root: &Path, args: &[&str], http: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_snapx"));
    command
        .arg("doctor")
        .args(args)
        .env_clear()
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("SNAPX_MODELS", root.join("missing-models"));
    if http {
        command
            .env("SNAPX_EMBED_URL", "http://127.0.0.1:1/v1/embeddings")
            .env("SNAPX_EMBED_MODEL", "fixture");
    }
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("doctor exceeded CLI deadline");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "doctor did not emit JSON: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
fn check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == id)
        .unwrap()
}

fn settings_path(root: &Path) -> std::path::PathBuf {
    root.join(if cfg!(target_os = "macos") {
        "Library/Application Support/Snapx/config/settings.json"
    } else {
        "config/snapx/settings.json"
    })
}

#[test]
fn default_doctor_works_without_display_dbus_or_profile_and_never_contacts_server() {
    let root = tempfile::tempdir().unwrap();
    let output = run(root.path(), &["--json"], true);
    assert_eq!(output.status.code(), Some(0));
    let report = report(&output);
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["context"], "cli");
    assert_eq!(check(&report, "embedding.runtime")["status"], "not_checked");
    assert_eq!(
        check(&report, "embedding.local_models")["status"],
        "not_applicable"
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let human = run(root.path(), &[], true);
    assert_eq!(human.status.code(), Some(0));
    let human = String::from_utf8(human.stdout).unwrap();
    for check in report["checks"].as_array().unwrap() {
        assert!(human.contains(check["id"].as_str().unwrap()));
    }
}

#[test]
fn invalid_arguments_always_exit_two_and_json_remains_schema_one() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        vec!["--json", "--timeout-ms", "0"],
        vec!["--json", "--timeout-ms", "no"],
        vec!["--json", "--timeout-ms", "120001"],
        vec!["--json", "--unknown"],
        vec!["--json", "unexpected"],
        vec!["--json", "--index"],
        vec!["--index", "--json"],
        vec!["--timeout-ms", "--json"],
    ] {
        let output = run(root.path(), &args, true);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let report = report(&output);
        assert_eq!(report["schema_version"], 1);
        assert_eq!(check(&report, "arguments")["status"], "error");
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let help = run(root.path(), &["--help"], true);
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8(help.stdout)
        .unwrap()
        .contains("Exit codes"));
}

#[test]
fn settings_selected_index_is_diagnosed_and_explicit_index_has_priority() {
    let root = tempfile::tempdir().unwrap();
    let settings = settings_path(root.path());
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let saved = root.path().join("saved-index");
    fs::create_dir(&saved).unwrap();
    fs::write(saved.join("index.sqlite"), vec![b'x'; 100]).unwrap();
    let value =
        json!({"index_directory":saved,"roots":[],"unknown_client_owned":{"secret":"preserve"}});
    let bytes = serde_json::to_vec_pretty(&value).unwrap();
    fs::write(&settings, &bytes).unwrap();
    let output = run(root.path(), &["--json"], true);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(check(&report(&output), "index.main")["status"], "error");
    let explicit = root.path().join("explicit-index");
    let output = run(
        root.path(),
        &["--json", "--index", explicit.to_str().unwrap()],
        true,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(check(&report(&output), "index.main")["status"], "warning");
    assert!(!explicit.exists());
    assert_eq!(fs::read(&settings).unwrap(), bytes);
}

#[test]
fn caller_runtime_policy_prefers_explicit_environment_then_settings_then_feature_default() {
    let root = tempfile::tempdir().unwrap();
    let settings = settings_path(root.path());
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let output = run(root.path(), &["--json"], false);
    let snapshot = report(&output);
    if cfg!(feature = "native") {
        assert_eq!(output.status.code(), Some(1));
        assert!(check(&snapshot, "embedding.configuration")["message"]
            .as_str()
            .unwrap()
            .contains("Native"));
        assert_eq!(check(&snapshot, "embedding.model.text")["status"], "error");
    } else {
        assert_eq!(output.status.code(), Some(0));
        assert!(check(&snapshot, "embedding.configuration")["message"]
            .as_str()
            .unwrap()
            .contains("8080"));
    }
    fs::write(&settings,br#"{"embedding_source":"server","embedding_endpoint":"http://127.0.0.1:9/v1/embeddings","embedding_model":"saved-fixture"}"#).unwrap();
    let output = run(root.path(), &["--json"], false);
    assert_eq!(output.status.code(), Some(0));
    assert!(check(&report(&output), "embedding.configuration")["message"]
        .as_str().unwrap().contains("127.0.0.1:9"));
    let output = run(root.path(), &["--json"], true);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        check(&report(&output), "embedding.configuration")["message"]
            .as_str()
            .unwrap()
            .contains("127.0.0.1:1")
    );
}
