//! `snapx serve` as the launcher drives it: JSON lines in, JSON lines out. Every quick answer here is decided from the query alone, so no index content, model or network is involved, and the server is started over an empty index of its own.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

/// The search host as the app talks to it: one request, one reply.
struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    /// A server over an index of its own: no settings beside it, and nothing to reach (the index is empty, and the
    /// quick answers never open it).
    fn start(index: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
            .arg("serve")
            .arg("--index")
            .arg(index)
            .env_clear()
            .env("HOME", index)
            // Desktop commands are capability-gated; pin the session so window/workspace naming is testable.
            .env("HYPRLAND_INSTANCE_SIGNATURE", "test")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("snapx serve starts");
        let input = child.stdin.take().expect("piped");
        let output = BufReader::new(child.stdout.take().expect("piped"));
        Self { child, input, output, next: 0 }
    }

    /// One request and the reply that goes with it (the ids are this side's business).
    fn ask(&mut self, mut request: Value) -> Value {
        self.next += 1;
        let id = self.next;
        request["id"] = json!(id);
        writeln!(self.input, "{request}").expect("write to the server");
        self.input.flush().expect("flush");
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).expect("read the reply"), 0, "the server stopped");
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"));
        assert_eq!(reply["id"], json!(id), "the reply to {request}: {reply}");
        assert!(reply.get("error").is_none(), "{request} was refused: {reply}");
        reply
    }

    fn quick(&mut self, query: &str) -> Value {
        self.ask(json!({"op": "quick", "query": query}))
    }

    /// Closing the pipe is how a client says goodbye: the server must leave on its own.
    fn close(mut self) -> bool {
        drop(self.input);
        for _ in 0..100 {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        false
    }
}

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary folder")
}

#[test]
fn the_calculator_owns_the_reply_and_copies_its_value() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("3+3");

    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions.len(), 1, "{reply}");
    assert_eq!(suggestions[0]["kind"], json!("calc"), "{reply}");
    assert_eq!(suggestions[0]["title"], json!("6"), "{reply}");
    assert_eq!(suggestions[0]["action"], json!({"type": "copy", "text": "6"}), "{reply}");
    assert!(server.close());
}

#[test]
fn prose_with_an_x_is_not_treated_as_an_equation() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("what is hunter x hunter");

    assert_eq!(reply["exclusive"], json!(false), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert!(suggestions.iter().all(|suggestion| suggestion["kind"] != json!("equation")), "{reply}");
    assert!(server.close());
}

#[test]
fn a_surface_query_answers_with_a_3d_row() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("z = sin(x)*cos(y)");

    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions[0]["kind"], json!("equation"), "{reply}");
    assert_eq!(suggestions[0]["title"], json!("z = sin(x)*cos(y)"), "{reply}");
    assert!(suggestions[0]["subtitle"].as_str().unwrap_or_default().contains("3D surface"), "{reply}");
    assert_eq!(suggestions[0]["action"], json!({"type": "copy", "text": "sin(x)*cos(y)"}), "{reply}");
    assert!(server.close());
}

#[test]
fn an_explicit_graph_request_still_explains_a_bad_expression() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("graph x + unknown");

    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions[0]["kind"], json!("equation"), "{reply}");
    assert_eq!(suggestions[0]["title"], json!("Unable to graph expression"), "{reply}");
    assert!(server.close());
}

#[test]
fn the_rates_are_the_ones_the_request_carries() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.ask(json!({"op": "quick", "query": "100 usd to egp",
                                  "rates": {"USD": 1, "EGP": 50}}));

    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions.len(), 1, "{reply}");
    assert_eq!(suggestions[0]["kind"], json!("convert"), "{reply}");
    assert_eq!(suggestions[0]["title"], json!("5,000.00 EGP"), "{reply}");
    assert_eq!(suggestions[0]["action"], json!({"type": "copy", "text": "5,000.00 EGP"}), "{reply}");
    assert!(server.close());
}

#[test]
fn a_shortcut_prefix_becomes_a_url_to_open() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("g rust book");

    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions[0]["kind"], json!("web"), "{reply}");
    assert_eq!(suggestions[0]["action"]["type"], json!("open_url"), "{reply}");
    assert_eq!(suggestions[0]["action"]["url"], json!("https://www.google.com/search?q=rust%20book"), "{reply}");
    assert!(server.close());
}

#[cfg(target_os = "linux")]
#[test]
fn a_window_command_is_named_by_its_id() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("window left");

    assert_eq!(reply["exclusive"], json!(true), "{reply}");
    let suggestions = reply["suggestions"].as_array().unwrap_or_else(|| panic!("no suggestions in {reply}"));
    assert_eq!(suggestions[0]["kind"], json!("system"), "{reply}");
    assert_eq!(suggestions[0]["action"], json!({"type": "system", "id": "window_left"}), "{reply}");
    assert!(server.close());
}

#[test]
fn a_plain_words_query_answers_with_the_lane_alone() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("photo of sea");

    assert_eq!(reply["exclusive"], json!(false), "{reply}");
    assert_eq!(reply["suggestions"], json!([]), "{reply}");
    assert_eq!(reply["intent"]["kinds"], json!(["image", "screenshot"]), "{reply}");
    assert!(server.close());
}

#[test]
fn a_picture_that_cannot_be_read_is_reported_without_failing_the_search() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.ask(json!({"op": "search", "query": "", "meaning": true,
                                   "image": "/does/not/exist-snapx.png", "limit": 5}));

    assert_eq!(reply["hits"], json!([]), "{reply}");
    assert_eq!(reply["image"], json!(false), "{reply}");
    assert!(reply["image_error"].as_str().unwrap_or_default().contains("can't read"), "{reply}");
    assert!(server.close());
}

#[test]
fn quit_is_answered_and_ends_the_session() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.ask(json!({"op": "quit"}));
    assert_eq!(reply["ok"], json!(true), "{reply}");
    assert!(server.close());
}

#[test]
fn shell_shortcut_returns_an_explicit_action() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let reply = server.quick("sh: sudo pacman -S curl");
    assert_eq!(reply["exclusive"], json!(true));
    assert_eq!(reply["suggestions"][0]["action"], json!({"type": "shell", "command": "sudo pacman -S curl"}));
    assert!(server.close());
}

#[test]
fn agent_shortcuts_return_a_literal_prompt_action() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    for prefix in ["ag:", "agent:"] {
        let reply = server.quick(&format!("{prefix} --inline"));
        assert_eq!(reply["exclusive"], json!(true));
        assert_eq!(reply["suggestions"][0]["action"], json!({"type":"agent", "prompt":"--inline"}));
        let empty = server.quick(prefix);
        assert_eq!(empty["suggestions"][0]["action"], json!({"type":"none"}));
    }
    assert!(server.close());
}

#[test]
fn search_document_extensions_filter_multiple_types_without_affecting_later_queries() {
    use snapx::model::{FileKind, Modality, SegmentKind};
    use snapx::crawler::Candidate;
    use snapx::store::{Store, MAIN_FILE};
    let dir = temp();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    for (name, kind) in [("report.PDF", FileKind::Pdf), ("slides.pptx", FileKind::Doc), ("budget.xlsx", FileKind::Doc)] {
        let path = dir.path().join(name);
        std::fs::write(&path, b"fixture").unwrap();
        let id = store.insert(&Candidate { path: path.to_string_lossy().into_owned(), kind, size: 7, mtime: 1.0, inode: 1, device: 1 }).unwrap();
        store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, Some("project needle"), Some("project needle"), None).unwrap();
    }
    drop(store);
    let mut server = Server::start(dir.path());
    let filtered = server.ask(json!({"op":"search", "query":"needle", "meaning":false, "kinds":["pdf","doc"], "extensions":[".PDF","xlsx"], "extension_facets":true, "document_scope":true}));
    let hits = filtered["hits"].as_array().unwrap();
    let paths: Vec<_> = hits.iter().filter_map(|hit| hit["path"].as_str()).collect();
    assert_eq!(paths.len(), 2, "{filtered}");
    assert_eq!(filtered["available_extensions"], json!(["pdf", "pptx", "xlsx"]));
    assert!(paths.iter().any(|path| path.ends_with("report.PDF")));
    assert!(paths.iter().any(|path| path.ends_with("budget.xlsx")));
    let all = server.ask(json!({"op":"search", "query":"needle", "meaning":false, "kinds":["pdf","doc"]}));
    assert_eq!(all["hits"].as_array().unwrap().len(), 3, "{all}");
    let scoped = server.ask(json!({"op":"search", "query":"code: needle", "meaning":false, "kinds":["pdf","doc"], "extension_facets":true, "document_scope":true}));
    assert_eq!(scoped["hits"].as_array().unwrap().len(), 3, "{scoped}");
    assert_eq!(scoped["code"], false);
    assert!(server.close());
}
