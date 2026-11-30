//! `snapx mcp`: what a Model Context Protocol client sees, over the server's own stdin and stdout.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

/// The server as a client talks to it: one request, one reply.
struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
    /// What the server wrote to stderr, kept in case it dies.
    complaints: Arc<Mutex<String>>,
}

impl Server {
    /// A server over an index of its own: no settings beside it, and no encoder to reach (the index is empty, so the
    /// answer is by words alone and says so).
    fn start(index: &Path) -> Self { Self::start_with_args(index, &[]) }

    fn start_with_args(index: &Path, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
            .arg("mcp")
            .args(extra)
            .arg("--index")
            .arg(index)
            .env_clear()
            .env("HOME", index)
            .env("SNAPX_ROOT", index.join("profile"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("snapx mcp starts");
        let input = child.stdin.take().expect("piped");
        let output = BufReader::new(child.stdout.take().expect("piped"));
        // Kept for the failure message: a server that dies says why on stderr, and a silent pipe is not a diagnosis.
        let complaints = Arc::new(Mutex::new(String::new()));
        let mut errors = BufReader::new(child.stderr.take().expect("piped"));
        let recorded = complaints.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            while errors.read_line(&mut line).is_ok_and(|read| read > 0) {
                if let Ok(mut text) = recorded.lock() { text.push_str(&line); }
                line.clear();
            }
        });
        Self { child, input, output, next: 0, complaints }
    }

    fn write(&mut self, message: &Value) {
        self.write_raw(&message.to_string());
    }

    /// One line, whatever it holds: a client's bad line must be survivable too.
    fn write_raw(&mut self, line: &str) {
        writeln!(self.input, "{line}").expect("write to the server");
        self.input.flush().expect("flush");
    }

    /// One request and the reply that goes with it (the ids are this side's business).
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        let read = self.output.read_line(&mut line).expect("read the reply");
        assert_ne!(read, 0, "the server stopped; stderr:\n{}", self.complaints.lock().unwrap());
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"));
        assert_eq!(reply["id"], json!(id), "the reply to {method}: {reply}");
        reply
    }

    fn result(&mut self, method: &str, params: Value) -> Value {
        let reply = self.ask(method, params);
        assert!(reply.get("error").is_none(), "{method} was refused: {reply}");
        reply["result"].clone()
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.result("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    fn handshake(&mut self) {
        self.result("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {},
                                         "clientInfo": {"name": "test", "version": "1"}}));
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

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no text in {result}"))
}

#[test]
fn the_handshake_names_the_server_and_its_tools() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    let result = server.result("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {},
                                                     "clientInfo": {"name": "test", "version": "1"}}));
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "snapx");
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    assert!(result["instructions"].as_str().is_some_and(|text| text.contains("search")), "{result}");

    // An unsupported revision is answered with the revision this server actually supports.
    let result = server.result("initialize", json!({"protocolVersion": "2030-01-01"}));
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(server.close());
}

#[test]
fn the_tools_are_search_read_passage_and_indexed_folders() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    server.handshake();
    let tools = server.result("tools/list", json!({}))["tools"].clone();
    let list = tools.as_array().expect("a list of tools");
    let names: Vec<&str> = list.iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names, ["search", "read_passage", "indexed_folders"]);
    for tool in list {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].as_str().is_some_and(|text| text.len() > 40), "{tool}");
    }
    assert!(list[0]["inputSchema"].get("required").is_none(), "a picture can be the whole query");
    assert_eq!(list[0]["inputSchema"]["properties"]["query"]["type"], json!("string"));
    assert_eq!(list[0]["inputSchema"]["properties"]["image"]["type"], json!("string"));
    assert_eq!(list[0]["inputSchema"]["properties"]["kinds"]["items"]["enum"],
               json!(["screenshot", "image", "pdf", "doc", "audio", "video", "note"]));

    // Nothing else is offered, and a client that asks anyway is told so rather than left waiting.
    assert_eq!(server.ask("resources/list", json!({}))["error"]["code"], -32601);
    assert!(server.close());
}

#[test]
fn an_empty_index_answers_with_nothing_found_and_says_why() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    server.handshake();
    let result = server.call("search", json!({"query": "a photo with a tree in it"}));
    assert!(result.get("isError").is_none(), "{result}");
    assert_eq!(result["structuredContent"]["results"], json!([]));
    // Nothing was indexed, so there are no vectors to compare meaning against: the answer could only come from
    // words, and it says so (with the switch warmed, the empty index never wakes an encoder at all).
    assert_eq!(result["structuredContent"]["meaning"], false);
    assert!(text(&result).contains("No folders are selected"), "{result}");

    // An empty `kinds` list means every kind of file, not none of them.
    let result = server.call("search", json!({"query": "anything", "kinds": []}));
    assert_eq!(result["structuredContent"]["results"], json!([]));
    assert!(result.get("isError").is_none(), "{result}");

    let result = server.call("indexed_folders", json!({}));
    assert_eq!(result["structuredContent"]["folders"], json!([]));
    assert!(text(&result).contains("No file or note folders"), "{result}");
    assert!(server.close());
}

#[test]
fn a_picture_is_a_query_of_its_own_and_a_missing_one_is_explained() {
    let dir = temp();
    settings(dir.path(), &[dir.path()], &[]);
    let mut server = Server::start(dir.path());
    server.handshake();
    let result = server.call("search", json!({"image": "/does/not/exist-snapx.png"}));
    assert!(result.get("isError").is_none(), "the tool did its work: {result}");
    assert_eq!(result["structuredContent"]["image"], false, "{result}");
    assert!(result["structuredContent"]["image_error"].as_str().unwrap_or_default().contains("can't read"), "{result}");
    assert!(text(&result).contains("picture couldn't be searched"), "{result}");
    assert!(server.close());
}

#[test]
fn a_call_that_cannot_work_says_what_it_needs() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    server.handshake();
    let result = server.call("search", json!({}));
    assert_eq!(result["isError"], true, "{result}");
    assert!(text(&result).contains("needs a query"), "{result}");

    let result = server.call("read_passage", json!({}));
    assert_eq!(result["isError"], true, "{result}");
    assert!(text(&result).contains("needs a segment_id"), "{result}");
    assert!(server.close());
}

#[test]
fn an_unknown_tool_is_a_protocol_error_and_a_bad_line_does_not_end_the_session() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    server.handshake();
    let reply = server.ask("tools/call", json!({"name": "nosuchtool", "arguments": {}}));
    assert_eq!(reply["error"]["code"], -32602);
    assert!(reply["error"]["message"].as_str().unwrap().contains("nosuchtool"), "{reply}");

    let reply = server.ask("nothing/at/all", json!({}));
    assert_eq!(reply["error"]["code"], -32601);

    // A notification is not answered; a line that isn't a message at all is skipped, and the session goes on.
    server.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    server.write_raw("this is not JSON");
    assert_eq!(server.result("ping", json!({})), json!({}));
    assert!(server.close());
}

fn settings(home: &Path, roots: &[&Path], excluded: &[&Path]) {
    let file = home.join("profile/config/settings.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, json!({"roots": roots, "excluded_folders": excluded}).to_string()).unwrap();
}

#[test]
fn search_and_passages_respect_live_folder_scope_and_reject_guessed_ids() {
    use snapx::crawler::Candidate;
    use snapx::model::{FileKind, Modality, SegmentKind};
    use snapx::store::{Store, MAIN_FILE};

    let dir = temp();
    let alias = dir.path().join("alias");
    let real_root = dir.path().join("files");
    std::fs::create_dir_all(&real_root).unwrap();
    std::os::unix::fs::symlink(&real_root, &alias).unwrap();
    let root = alias;
    let secret = root.join("private");
    std::fs::create_dir_all(&secret).unwrap();
    let public_file = root.join("drawing.pdf");
    let secret_file = secret.join("hidden.pdf");
    std::fs::write(&public_file, b"test fixture").unwrap();
    std::fs::write(&secret_file, b"test fixture").unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    let add = |path: &Path, content: &str| {
        let file = store.insert(&Candidate { path: path.to_str().unwrap().into(), kind: FileKind::Pdf,
            size: 12, mtime: 1.0, inode: 1, device: 1 }).unwrap();
        store.add_segment(file, SegmentKind::Page, Modality::Text, Some(7.0), None,
                          Some(content), Some(content), None).unwrap();
        store.db.query_row("SELECT max(id) FROM segments", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    let _public_id = add(&public_file, "tree drawing tutorial pencil");
    let _secret_id = add(&secret_file, "tree drawing private secret");
    drop(store);
    settings(dir.path(), &[&root], &[&secret]);
    let mut server = Server::start(dir.path());
    server.handshake();
    assert_eq!(server.call("read_passage", json!({"segment_id": 999999}))["isError"], true);
    let result = server.call("search", json!({"query": "tree drawing", "kinds": ["pdf"]}));
    let rows = result["structuredContent"]["results"].as_array().unwrap();
    let handle = rows.iter().find(|row| row["path"] == public_file.to_str().unwrap() && row["place"] == "page 7").unwrap()["segment_id"].as_i64().unwrap();
    assert!(!rows.iter().any(|row| row["path"] == secret_file.to_str().unwrap()), "{result}");
    assert!(text(&server.call("read_passage", json!({"segment_id": handle}))).contains("tree drawing tutorial"));
    let policy_path = dir.path().join("profile/config/settings.json");
    let mut second = Server::start(dir.path());
    second.handshake();
    assert!(second.call("indexed_folders", json!({})).get("isError").is_none());
    snapx_config::mcp::Policy::set_paused(&policy_path, true).unwrap();
    wait_for_lock(dir.path(), true);
    for (tool, args) in [
        ("search", json!({"query":"tree drawing"})),
        ("read_passage", json!({"segment_id":handle})),
        ("indexed_folders", json!({})),
    ] {
        let paused = server.call(tool, args.clone());
        assert_eq!(paused["isError"], true);
        assert!(text(&paused).contains("paused"));
        assert_eq!(second.call(tool, args)["isError"], true);
    }
    assert!(second.close());
    let mut fresh = Server::start(dir.path());
    fresh.handshake();
    assert_eq!(fresh.call("indexed_folders", json!({}))["isError"], true);
    assert!(fresh.close());
    snapx_config::mcp::Policy::set_paused(&policy_path, false).unwrap();
    assert_eq!(server.call("read_passage", json!({"segment_id":handle}))["isError"], true);
    let new = server.call("search", json!({"query":"tree drawing","kinds":["pdf"]}));
    let after_resume = new["structuredContent"]["results"][0]["segment_id"].as_i64().unwrap();
    assert!(after_resume > handle);
    // A real index update invalidates previously issued ids even if the row id could be reused.
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    store.set_meta("test_update", Some("changed")).unwrap();
    drop(store);
    assert_eq!(server.call("read_passage", json!({"segment_id": after_resume}))["isError"], true);
    let result = server.call("search", json!({"query": "tree drawing", "kinds": ["pdf"]}));
    let new_handle = result["structuredContent"]["results"].as_array().unwrap().iter().find(|r| r["path"] == public_file.to_str().unwrap()).unwrap()["segment_id"].as_i64().unwrap();
    settings(dir.path(), &[&root], &[&secret_file, &public_file]);
    assert_eq!(server.call("read_passage", json!({"segment_id": new_handle}))["isError"], true);
    settings(dir.path(), &[], &[]);
    let result = server.call("search", json!({"query": "tree drawing"}));
    assert_eq!(result["structuredContent"]["results"], json!([]));
    assert!(text(&result).contains("No folders are selected"));
    assert!(server.close());
}

#[test]
fn code_and_file_results_with_overlapping_ids_read_the_correct_index() {
    use snapx::crawler::Candidate;
    use snapx::model::{FileKind, Modality, SegmentKind};
    use snapx::store::{Store, CODE_FILE, MAIN_FILE};

    let dir = temp();
    let files = dir.path().join("files");
    let code = dir.path().join("project");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::create_dir_all(&code).unwrap();
    let doc = files.join("notes.txt");
    let source = code.join("retry.rs");
    std::fs::write(&doc, "ordinary retrypolicy document").unwrap();
    std::fs::write(&source, "fn retrypolicy() { /* exponential backoff */ }").unwrap();
    let add = |database, path: &Path, kind, segment, content: &str| {
        let store = Store::open(dir.path(), database).unwrap();
        let file = store.insert(&Candidate { path: path.to_str().unwrap().into(), kind,
            size: 12, mtime: 1.0, inode: 1, device: 1 }).unwrap();
        store.add_segment(file, segment, Modality::Text, Some(1.0), None,
                          Some(content), Some(content), None).unwrap();
    };
    add(MAIN_FILE, &doc, FileKind::Doc, SegmentKind::Chunk, "ordinary retrypolicy document");
    add(CODE_FILE, &source, FileKind::Code, SegmentKind::Lines, "fn retrypolicy() { exponential backoff }");
    let settings_file = dir.path().join("profile/config/settings.json");
    std::fs::create_dir_all(settings_file.parent().unwrap()).unwrap();
    std::fs::write(&settings_file, json!({"roots": [files], "code_roots": [code]}).to_string()).unwrap();
    let mut server = Server::start(dir.path());
    server.handshake();
    let doc_result = server.call("search", json!({"query": "retrypolicy"}));
    let doc_id = doc_result["structuredContent"]["results"][0]["segment_id"].as_i64().expect("document result");
    let code_result = server.call("search", json!({"query": "code: retrypolicy"}));
    let code_id = code_result["structuredContent"]["results"][0]["segment_id"].as_i64().expect("code result");
    assert_ne!(doc_id, code_id);
    let doc_passage = server.call("read_passage", json!({"segment_id": doc_id}));
    assert!(text(&doc_passage).contains("ordinary"), "{doc_passage}");
    assert!(text(&server.call("read_passage", json!({"segment_id": code_id}))).contains("exponential backoff"));
    assert_eq!(server.call("indexed_folders", json!({}))["structuredContent"]["code_folders"][0]["path"], code.to_str().unwrap());
    let code_store = Store::open(dir.path(), CODE_FILE).unwrap();
    code_store.set_meta("test_update", Some("changed")).unwrap();
    drop(code_store);
    assert_eq!(server.call("read_passage", json!({"segment_id": code_id}))["isError"], true);
    let updated = server.call("search", json!({"query": "code: retrypolicy"}));
    let updated_id = updated["structuredContent"]["results"][0]["segment_id"].as_i64().unwrap();
    std::fs::write(&settings_file, json!({"roots": [files], "code_roots": [code], "code_excluded": [source]}).to_string()).unwrap();
    assert_eq!(server.call("read_passage", json!({"segment_id": updated_id}))["isError"], true);
    std::fs::write(&settings_file, json!({"code_roots": [code]}).to_string()).unwrap();
    let code_only = server.call("search", json!({"query": "code: retrypolicy"}));
    assert_eq!(code_only["structuredContent"]["results"][0]["path"], source.to_str().unwrap(), "{code_only}");
    assert!(server.close());
}

#[test]
fn configured_notes_are_searchable_with_the_note_filter() {
    use snapx::crawler::Candidate;
    use snapx::model::{FileKind, Modality, SegmentKind};
    use snapx::store::{Store, MAIN_FILE};

    let dir = temp();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    let note = vault.join("meeting.md");
    std::fs::write(&note, "the meeting decided to freeze hiring").unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    let file = store.insert(&Candidate { path: note.to_str().unwrap().into(), kind: FileKind::Note,
        size: 35, mtime: 1.0, inode: 1, device: 1 }).unwrap();
    store.add_segment(file, SegmentKind::Chunk, Modality::Text, Some(1.0), None,
                      Some("the meeting decided to freeze hiring"), Some("the meeting decided to freeze hiring"), None).unwrap();
    drop(store);
    let settings_file = dir.path().join("profile/config/settings.json");
    std::fs::create_dir_all(settings_file.parent().unwrap()).unwrap();
    std::fs::write(&settings_file, json!({"notes": {"obsidian_vaults": [vault]}}).to_string()).unwrap();
    let mut server = Server::start(dir.path());
    server.handshake();
    let result = server.call("search", json!({"query": "freeze hiring", "kinds": ["note"]}));
    let row = &result["structuredContent"]["results"][0];
    assert_eq!(row["path"], note.to_str().unwrap(), "{result}");
    let handle = row["segment_id"].as_i64().unwrap();
    assert!(text(&server.call("read_passage", json!({"segment_id": handle}))).contains("freeze hiring"));
    assert!(server.close());
}

#[test]
fn invalid_arguments_and_invalid_settings_fail_closed() {
    let dir = temp();
    settings(dir.path(), &[dir.path()], &[]);
    let mut server = Server::start(dir.path());
    server.handshake();
    for args in [json!({"query": "x", "limit": 0}), json!({"query": "x", "limit": "8"}),
        json!({"query": "x", "kinds": ["not-a-kind"]}), json!({"query": "x", "extra": true}),
        json!({"query": "x", "kinds": "pdf"})] {
        assert_eq!(server.call("search", args)["isError"], true);
    }
    std::fs::write(dir.path().join("profile/config/settings.json"), "{broken").unwrap();
    let result = server.call("search", json!({"query": "tree"}));
    assert_eq!(result["isError"], true);
    assert!(text(&result).contains("invalid Snapx settings"));
    let profile = dir.path().join("profile");
    std::fs::write(profile.join("config/settings.json"), r#"{"mcp":{"paused":"invalid"}}"#).unwrap();
    assert_eq!(server.call("indexed_folders", json!({}))["isError"], true);
    drop(snapx::store::Store::open(dir.path(), snapx::store::MAIN_FILE).unwrap());
    let ordinary = Command::new(env!("CARGO_BIN_EXE_snapx"))
        .args(["search", "--index"])
        .arg(dir.path())
        .args(["sample", "--json"])
        .env_clear()
        .env("HOME", dir.path())
        .env("SNAPX_ROOT", profile)
        .output()
        .unwrap();
    assert!(ordinary.status.success(), "{:?}", ordinary);
    assert!(server.close());
}

#[test]
fn metadata_filters_and_browse_preserve_scope_and_issue_only_real_passage_handles() {
    use snapx::{crawler::Candidate,model::{FileKind,Modality,SegmentKind},store::{Store,MAIN_FILE}};
    let dir=temp();let root=dir.path().join("files");let secret=root.join("private");std::fs::create_dir_all(&secret).unwrap();
    let store=Store::open(dir.path(),MAIN_FILE).unwrap();
    for (path,size) in [(root.join("small.pdf"),10),(root.join("large.pdf"),20),(secret.join("secret.pdf"),20)] {
        std::fs::write(&path,"needle").unwrap();
        let file=store.insert(&Candidate{path:path.to_string_lossy().into_owned(),kind:FileKind::Pdf,size,mtime:1.,inode:0,device:0}).unwrap();
        store.add_segment(file,SegmentKind::Page,Modality::Text,Some(1.),None,Some("needle passage"),Some("needle passage"),None).unwrap();
    }
    drop(store);settings(dir.path(),&[&root],&[&secret]);let mut server=Server::start(dir.path());server.handshake();
    let filters=json!({"version":1,"folders":[dir.path()],"size":{"min_bytes":20}});
    let result=server.call("search",json!({"query":"needle","filters":filters}));
    let rows=result["structuredContent"]["results"].as_array().unwrap();assert_eq!(rows.len(),1,"{result}");assert!(rows[0]["path"].as_str().unwrap().ends_with("large.pdf"));
    let handle=rows[0]["segment_id"].as_i64().unwrap();assert!(text(&server.call("read_passage",json!({"segment_id":handle}))).contains("needle passage"));
    let result=server.call("search",json!({"mode":"metadata","filters":filters}));
    let rows=result["structuredContent"]["results"].as_array().unwrap();assert_eq!(rows.len(),1);assert!(rows[0].get("segment_id").is_none());assert!(text(&result).contains("Metadata only"));assert!(!text(&result).contains("encoder"));
    let result=server.call("search",json!({"query":"needle","filters":{"version":1,"folders":[]}}));assert_eq!(result["structuredContent"]["results"],json!([]));
    for filters in [json!(null),json!({"version":99}),json!({"version":1,"size":{"min_bytes":null}})] {assert_eq!(server.call("search",json!({"query":"needle","filters":filters}))["isError"],true);}
    for (extensions,expected) in [(json!([".PDF"]),2),(json!(["png"]),0),(json!([]),0)] {
        let result=server.call("search",json!({"mode":"metadata","extensions":extensions}));
        assert_eq!(result["structuredContent"]["results"].as_array().unwrap().len(),expected,"{result}");
    }
    for extensions in [json!(null),json!([3]),json!([""]),json!(["../pdf"])] {assert_eq!(server.call("search",json!({"query":"needle","extensions":extensions}))["isError"],true);}
    settings(dir.path(),&[],&[]);let result=server.call("search",json!({"mode":"metadata","filters":filters}));assert_eq!(result["structuredContent"]["results"],json!([]));assert!(server.close());
}

#[test]
fn natural_formats_share_eligibility_with_cli_manual_filters_and_metadata_browse() {
    use snapx::{crawler::Candidate, model::{FileKind, Modality, SegmentKind}, store::{Store, MAIN_FILE}};
    use std::collections::BTreeSet;

    let dir = temp();
    let root = dir.path().join("files");
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    let content = "orchid budget 租房合同";
    for (name, size) in [
        ("Downloads/a.pdf", 19), ("Downloads/b.pdf", 20), ("Archive/c.pdf", 10),
        ("a.djvu", 10), ("a.docx", 10), ("a.pptx", 10), ("a.odp", 10), ("a.xlsx", 10),
        ("private/Downloads/private.pdf", 10),
    ] {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = if name == "a.pptx" { format!("{content} — PDF printing instructions") } else { content.to_owned() };
        std::fs::write(&path, &body).unwrap();
        let kind = if name.ends_with(".pdf") || name.ends_with(".djvu") { FileKind::Pdf } else { FileKind::Doc };
        let file = store.insert(&Candidate { path: path.to_str().unwrap().into(), kind, size, mtime: 1., inode: 0, device: 0 }).unwrap();
        store.add_segment(file, SegmentKind::Chunk, Modality::Text, Some(1.), None, Some(&body), Some(&body), None).unwrap();
    }
    drop(store);
    settings(dir.path(), &[&root], &[&root.join("private")]);
    let mut server = Server::start(dir.path());
    server.handshake();
    let cases: &[(&str, &[&str])] = &[
        ("PDF of orchid budget", &["a.pdf","b.pdf","c.pdf"]),
        ("Word of orchid budget", &["a.docx"]),
        ("presentation of orchid budget", &["a.odp","a.pptx"]),
        ("presentation about PDF", &["a.pptx"]),
        ("租房合同的PDF版", &["a.pdf","b.pdf","c.pdf"]),
        ("die Folien zum orchid budget", &["a.odp","a.pptx"]),
        ("PDFs under 20 bytes in Downloads", &["a.pdf"]),
    ];
    for (query, expected) in cases {
        let result = server.call("search", json!({"query":query}));
        let rows = result["structuredContent"]["results"].as_array().unwrap();
        let names: BTreeSet<_> = rows.iter().map(|row| Path::new(row["path"].as_str().unwrap()).file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, expected.iter().copied().collect(), "{query}: {result}");
        if query.starts_with("PDFs under") {
            assert_eq!(result["structuredContent"]["mode"], "metadata");
            assert!(rows.iter().all(|row| row.get("segment_id").is_none()));
        }
    }
    let result = server.call("search", json!({"query":"PDF of orchid budget","extensions":["xlsx"]}));
    assert_eq!(result["structuredContent"]["results"].as_array().unwrap().len(), 1);
    assert!(result["structuredContent"]["results"][0]["path"].as_str().unwrap().ends_with(".xlsx"));
    let unclear = server.call("search", json!({"query":"PDF of orchid budget in folder Missing"}));
    assert_eq!(unclear["structuredContent"]["results"], json!([]));
    assert!(unclear["structuredContent"]["clarification"]["message"].as_str().unwrap().contains("folder"));
    let manual = server.call("search", json!({"query":"PDF of orchid budget in folder Missing",
        "filters":{"version":1,"folders":[root.join("Archive")]}}));
    assert_eq!(manual["structuredContent"]["results"].as_array().unwrap().len(), 1);
    assert_eq!(manual["structuredContent"]["interpretation"]["subject"], "orchid budget");
    assert!(server.close());

    let profile = dir.path().join("profile");
    let settings_path = profile.join("config/settings.json");
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    config["index_directory"] = json!(dir.path());
    std::fs::write(settings_path, config.to_string()).unwrap();
    let scoped = Command::new(env!("CARGO_BIN_EXE_snapx")).env_clear().env("HOME", dir.path()).env("SNAPX_ROOT", &profile)
        .args(["search", "PDF", "--json"]).output().unwrap();
    assert!(scoped.status.success(), "{}", String::from_utf8_lossy(&scoped.stderr));
    let scoped: Vec<Value> = serde_json::from_slice(&scoped.stdout).unwrap();
    assert_eq!(scoped.len(), 3);
    assert!(scoped.iter().all(|r| !r["path"].as_str().unwrap().contains("/private/")));
    let output = Command::new(env!("CARGO_BIN_EXE_snapx")).env_clear().env("HOME", dir.path())
        .args(["search","presentation of orchid budget","--json","--index"]).arg(dir.path()).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let hits: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|row| matches!(Path::new(row["path"].as_str().unwrap()).extension().and_then(|x| x.to_str()), Some("pptx" | "odp"))));
}

fn wait_for_lock(profile: &Path, expected: bool) {
    use std::os::fd::AsRawFd;

    let path = profile.join("profile/state/index-access.lock");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let available = std::fs::File::open(&path).map_or(true, |file| {
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
        });
        if available == expected { return; }
        assert!(std::time::Instant::now() < deadline, "index availability should be {expected}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn discovery_does_not_open_the_index_and_local_checker_reads_the_tools() {
    let dir = temp();
    let mut server = Server::start(dir.path());
    server.handshake();
    assert_eq!(server.result("tools/list", json!({}))["tools"].as_array().unwrap().len(), 3);
    assert!(!dir.path().join("profile/state/index-access.lock").exists());
    assert!(server.close());
    snapx_app::mcp_setup::check(Path::new(env!("CARGO_BIN_EXE_snapx"))).unwrap();
}

#[test]
fn pausing_cancels_a_tool_waiting_on_the_database() {
    use snapx::store::{Store, MAIN_FILE};

    let dir = temp();
    settings(dir.path(), &[dir.path()], &[]);
    let code = Store::open(dir.path(), snapx::store::CODE_FILE).unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    store.db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;").unwrap();
    let mut server = Server::start(dir.path());
    server.handshake();
    server.write(&json!({"jsonrpc":"2.0","id":100,"method":"tools/call",
                         "params":{"name":"search","arguments":{"query":"sample"}}}));
    wait_for_lock(dir.path(), false);
    snapx_config::mcp::Policy::set_paused(&dir.path().join("profile/config/settings.json"), true).unwrap();
    use std::os::fd::AsRawFd;
    let mut poll = libc::pollfd { fd: server.output.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    assert_eq!(unsafe { libc::poll(&mut poll, 1, 2000) }, 1, "paused call still waiting on index");
    let mut line = String::new();
    server.output.read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["id"], 100);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply["result"].get("structuredContent").is_none());
    wait_for_lock(dir.path(), true);
    assert!(server.close());
    drop(code);
}

fn ready_reply(server: &mut Server, milliseconds: i32) -> Value {
    use std::os::fd::AsRawFd;
    let mut poll = libc::pollfd { fd: server.output.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    assert_eq!(unsafe { libc::poll(&mut poll, 1, milliseconds) }, 1, "MCP did not respond in time");
    let mut line = String::new();
    assert!(server.output.read_line(&mut line).unwrap() > 0);
    serde_json::from_str(&line).unwrap()
}

#[test]
fn cancellation_keeps_ping_responsive_and_the_next_call_works() {
    use snapx::store::{Store, MAIN_FILE, CODE_FILE};
    let dir = temp(); settings(dir.path(), &[dir.path()], &[]);
    let _code = Store::open(dir.path(), CODE_FILE).unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    store.db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;").unwrap();
    let mut server = Server::start(dir.path()); server.handshake();
    server.write(&json!({"jsonrpc":"2.0","id":"blocked","method":"tools/call","params":{"name":"search","arguments":{"query":"sample"}}}));
    wait_for_lock(dir.path(), false);
    server.write(&json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"blocked"}}));
    server.write(&json!({"jsonrpc":"2.0","id":"ping","method":"ping"}));
    assert_eq!(ready_reply(&mut server, 750)["id"], "ping");
    wait_for_lock(dir.path(), true);
    store.db.execute_batch("ROLLBACK").unwrap();
    assert!(server.call("indexed_folders", json!({})).get("isError").is_none());
    assert!(server.close());
}

#[test]
fn a_tool_deadline_releases_the_engine_and_preserves_the_connection() {
    use snapx::store::{Store, MAIN_FILE, CODE_FILE};
    let dir = temp(); settings(dir.path(), &[dir.path()], &[]);
    let _code = Store::open(dir.path(), CODE_FILE).unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    store.db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;").unwrap();
    let mut server = Server::start_with_args(dir.path(), &["--timeout-ms", "500"]); server.handshake();
    server.write(&json!({"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":"search","arguments":{"query":"sample"}}}));
    let reply = ready_reply(&mut server, 2500);
    assert_eq!(reply["id"], 100);
    assert_eq!(reply["result"]["isError"], true);
    assert!(text(&reply["result"]).contains("timed out"), "{reply}");
    wait_for_lock(dir.path(), true);
    store.db.execute_batch("ROLLBACK").unwrap();
    assert!(server.call("indexed_folders", json!({})).get("isError").is_none());
    assert!(server.close());
}

#[test]
fn abnormal_parent_exit_releases_a_child_blocked_in_sqlite() {
    use snapx::store::{Store, MAIN_FILE, CODE_FILE};
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGKILL] {
        let dir = temp(); settings(dir.path(), &[dir.path()], &[]);
        let _code = Store::open(dir.path(), CODE_FILE).unwrap();
        let store = Store::open(dir.path(), MAIN_FILE).unwrap();
        store.db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;").unwrap();
        let mut server = Server::start(dir.path()); server.handshake();
        server.write(&json!({"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":"search","arguments":{"query":"sample"}}}));
        wait_for_lock(dir.path(), false);
        assert_eq!(unsafe { libc::kill(server.child.id() as i32, signal) }, 0);
        server.child.wait().unwrap();
        wait_for_lock(dir.path(), true);
    }
}

#[test]
fn eof_cancels_a_blocked_tool_without_waiting_for_sqlite() {
    use snapx::store::{Store, MAIN_FILE, CODE_FILE};
    let dir = temp(); settings(dir.path(), &[dir.path()], &[]);
    let _code = Store::open(dir.path(), CODE_FILE).unwrap();
    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    store.db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;").unwrap();
    let mut server = Server::start(dir.path()); server.handshake();
    server.write(&json!({"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":"search","arguments":{"query":"sample"}}}));
    wait_for_lock(dir.path(), false);
    drop(server.input);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while server.child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline { let _ = server.child.kill(); panic!("EOF did not stop MCP"); }
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_for_lock(dir.path(), true);
}
