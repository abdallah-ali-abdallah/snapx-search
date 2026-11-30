//! Omarchy activation runs the selected menu action, with guards checked at activation.
#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader, Write};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::Duration;
#[cfg(target_os = "linux")]
use serde_json::{json, Value};

#[test]
#[cfg(target_os = "linux")]
fn selected_action_runs_directly_and_honors_current_guards() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let menu_path = home.join("omarchy/default/omarchy/omarchy-menu.jsonc");
    std::fs::create_dir_all(menu_path.parent().unwrap()).unwrap();
    let menu = r#"{"appearance":{"label":"Appearance"},"appearance.background":{"label":"Background","icon":"","aliases":["wallpaper"],"when":"test -f \"$HOME/allowed\"","action":"printf done > \"$HOME/activated\""}}"#;
    std::fs::write(&menu_path, menu).unwrap();
    let entries = snapx_app::quick::omarchy::catalog(menu, None).unwrap();
    let found = snapx_app::quick::omarchy::search(&entries, "change wallpaper").remove(0);
    let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["serve", "--index"]).arg(home.join("index"))
        .env("HOME", home).env("XDG_CONFIG_HOME", home.join(".config")).env("OMARCHY_PATH", home.join("omarchy"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let action = json!({"type":"omarchy_menu", "id":found.id, "fingerprint":found.fingerprint});
    let mut run = |id| -> Value {
        writeln!(input, "{}", json!({"id":id,"op":"launcher_execute","action":action})).unwrap();
        input.flush().unwrap();
        let mut line = String::new(); output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    assert!(run(1).get("error").is_some());
    assert!(!home.join("activated").exists());
    std::fs::write(home.join("allowed"), "").unwrap();
    assert_eq!(run(2)["ok"], true);
    for _ in 0..100 {
        if home.join("activated").exists() { break; }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(home.join("activated")).unwrap(), "done");
    std::fs::write(&menu_path, menu.replace("printf done", "printf changed")).unwrap();
    assert!(run(3).get("error").is_some());
    drop(input);
    child.wait().unwrap();
}

#[test]
fn installed_omarchy_menu_can_be_searched_when_present() {
    let path = std::path::Path::new("/usr/share/omarchy/default/omarchy/omarchy-menu.jsonc");
    if !path.exists() { return; }
    let menu = std::fs::read_to_string(path).unwrap();
    let entries = snapx_app::quick::omarchy::catalog(&menu, None).unwrap();
    let found = snapx_app::quick::omarchy::search(&entries, "change wallpaper");
    assert!(found.iter().any(|entry| entry.id == "appearance.background" && !entry.icon.is_empty()));
}
