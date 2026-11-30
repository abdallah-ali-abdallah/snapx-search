//! `snapx quick`: the launcher's decision layer through the command line, one reply as JSON.

use std::process::Command;

use serde_json::{json, Value};

/// One `snapx quick … --json`, parsed. No index, model or network is involved: the reply comes from the words
/// alone.
fn quick(arguments: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .arg("quick")
        .args(arguments)
        .arg("--json")
        .env_clear()
        .output()
        .expect("snapx quick runs");
    assert!(output.status.success(), "snapx quick {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr));
    let line = String::from_utf8(output.stdout).expect("UTF-8");
    serde_json::from_str(line.trim()).unwrap_or_else(|_| panic!("not JSON: {line}"))
}

fn suggestion(reply: &Value) -> &Value {
    reply["suggestions"].as_array().and_then(|rows| rows.first())
        .unwrap_or_else(|| panic!("no suggestion in {reply}"))
}

#[test]
fn the_calculator_is_printed_as_its_own_value() {
    let reply = quick(&["3+3"]);

    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    assert_eq!(reply["suggestions"].as_array().map(|rows| rows.len()), Some(1), "{reply}");
    let row = suggestion(&reply);
    assert_eq!(row["kind"], json!("calc"), "{reply}");
    assert_eq!(row["title"], json!("6"), "{reply}");
    assert_eq!(row["action"], json!({"type": "copy", "text": "6"}), "{reply}");
}

#[test]
fn a_media_request_keeps_the_search_lanes_and_names_what_it_wants() {
    let reply = quick(&["photo of sea"]);

    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(reply["exclusive"], json!(false), "{reply}");
    assert_eq!(reply["suggestions"], json!([]), "{reply}");
    let intent = &reply["intent"];
    assert_eq!(intent["kinds"], json!(["image", "screenshot"]), "{reply}");
    assert_eq!(intent["media"], json!(true), "{reply}");
    assert_eq!(intent["subject"], json!("sea"), "{reply}");
}
