//! Search-host contracts: a slow decision must never own the keyword lane.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

struct Host {
    child: Child,
    input: ChildStdin,
    replies: Receiver<Value>,
}
impl Host {
    fn start(index: &std::path::Path, url: &str, profile: &str, enabled: bool) -> Self {
        Self::start_settings(index, url, profile, enabled, None)
    }
    fn start_settings(
        index: &std::path::Path,
        url: &str,
        profile: &str,
        enabled: bool,
        saved: Option<Value>,
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_snapx"));
        command
            .args(["serve", "--index"])
            .arg(index)
            .env_clear()
            .env("HOME", index)
            .env("SNAPX_DECISION_URL", url)
            .env("SNAPX_DECISION_MODEL", "stub")
            .env("SNAPX_DECISION_PROTOCOL", "systemone_typed")
            .env("SNAPX_DECISION_STRATEGY", "preplan_compact_rules_status")
            .env("SNAPX_DECISION_THRESHOLD", "0.7")
            .env("SNAPX_DECISION_TIMEOUT_MS", "4000")
            .env("SNAPX_DECISION_ENABLED", if enabled { "1" } else { "0" })
            .env("SNAPX_SEARCH_PROFILE", profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(saved) = saved {
            command.env("SNAPX_DECISION_SETTINGS", saved.to_string());
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if sender.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            replies,
        }
    }
    fn send(&mut self, value: Value) {
        writeln!(self.input, "{value}").unwrap();
        self.input.flush().unwrap();
    }
    fn receive(&self) -> Value {
        self.replies
            .recv_timeout(Duration::from_secs(6))
            .expect("search host stalled")
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Model {
    url: String,
    seen: Receiver<Value>,
    release: Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Model {
    fn new(requests: usize) -> Self {
        Self::responding(requests, |_| {
            json!({"answers":{"route":{"type":"choice","choice":"modified_time","confidence":0.98}}})
        })
    }

    fn responding(requests: usize, respond: impl Fn(&Value) -> Value + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sent, seen) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let worker = thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    stream.read_exact(&mut b).unwrap();
                    header.push(b[0]);
                }
                let header = String::from_utf8(header).unwrap();
                assert!(header.starts_with("POST /v1/systemone "));
                let size: usize = header
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|s| s.parse().unwrap())
                    })
                    .unwrap();
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                sent.send(body.clone()).unwrap();
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
                let response = respond(&body).to_string();
                let _=write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response);
            }
        });
        Self {
            url,
            seen,
            release,
            worker: Some(worker),
        }
    }
    fn request(&self) -> Value {
        self.seen.recv_timeout(Duration::from_secs(5)).unwrap()
    }
    fn finish(mut self) {
        self.worker.take().unwrap().join().unwrap();
    }
}
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let store =
        snapx::store::Store::open(&dir.path().join("index"), snapx::store::MAIN_FILE).unwrap();
    for (id, mtime) in [(1, 1767225600.), (2, 1794441600.)] {
        let path = dir.path().join(format!("file{id}.txt"));
        std::fs::write(&path, "synthetic fixture").unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,'doc',100,?3,0,0,'done')",rusqlite::params![id,path.to_str().unwrap(),mtime]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none','needle report document')",[id]).unwrap();
        store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','needle report document modified last week','needle report document')",[id]).unwrap();
    }
    dir
}
fn query(id: u64, text: &str, meaning: bool) -> Value {
    json!({"id":id,"op":"search","query":text,"meaning":meaning,"decision_async":true,
    "decision_context":{"reference_now":"2026-11-17T12:00:00+02:00","timezone":"Africa/Cairo","week_start":"monday"}})
}

#[test]
fn rescue_verification_reorders_with_evidence_and_releases_stale_work() {
    let dir = fixture();
    let model = Model::responding(2, |_| {
        json!({"answers":{"selection":{"type":"choice","choice":"c1","confidence":0.98}}})
    });
    let mut host = Host::start(&dir.path().join("index"), &model.url, "first_hit", true);
    let mut request = query(1, "needle final", true);
    request["rescue"] = json!("verify");
    request["rescue_progress"] = json!(true);
    host.send(request.clone());
    let seen = model.request();
    assert!(seen["state"]["candidates"].is_array());
    assert!(!seen["state"].to_string().contains(dir.path().to_str().unwrap()));
    let provisional = host.receive();
    assert_eq!(provisional["id"], 1);
    assert_eq!(provisional["provisional"], true);
    assert_eq!(provisional["hits"].as_array().unwrap().len(), 2);
    model.release.send(()).unwrap();
    let verified = host.receive();
    assert_eq!(verified["decision_trace"]["rescue"]["verification"]["selected_index"], 1);

    request["id"] = json!(2);
    host.send(request);
    model.request();
    assert_eq!(host.receive()["provisional"], true);
    host.send(query(3, "report", false));
    let words = host.receive();
    assert_eq!(words["id"], 3);
    assert!(!words["hits"].as_array().unwrap().is_empty());
    model.release.send(()).unwrap();
    let stale = host.receive();
    assert_eq!(stale["id"], 2);
    assert_eq!(stale["skipped"], true);
    model.finish();
}

#[test]
fn bundle_keeps_payment_missing_when_only_an_unrelated_reference_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index");
    let store = snapx::store::Store::open(&index, snapx::store::MAIN_FILE).unwrap();
    for (offset, (name, body)) in [
        ("contract", "Acme. Signed contract executed by both parties."),
        ("bill", "Acme. Invoice No. INV-123 with invoice date 2026-10-19."),
        ("receipt", "Acme. Proof of payment completed. Invoice No. INV-999."),
    ].into_iter().enumerate() {
        let id = offset + 1;
        let path = dir.path().join(format!("{name}.txt"));
        std::fs::write(&path, body).unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,'doc',100,0,0,0,'done')",
            rusqlite::params![id,path.to_str().unwrap()]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none',?2)", rusqlite::params![id, body]).unwrap();
        store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?1,'',?2,?2)", rusqlite::params![id, body]).unwrap();
    }
    drop(store);
    let model = Model::responding(1, |request| {
        let mut answers = serde_json::Map::new();
        for name in request["questions"].as_object().unwrap().keys() {
            let text = match name.as_str() {
                "contract" => "Signed contract",
                "invoice" => "INV-123",
                _ => "",
            };
            let selected = request["state"]["lists"][name].as_array().unwrap().iter()
                .find(|row| !text.is_empty() && row["excerpt"].as_str().unwrap_or_default().contains(text))
                .and_then(|row| row["id"].as_str()).unwrap_or("unknown");
            answers.insert(name.clone(), json!({"type":"choice","choice":selected,"confidence":0.99}));
        }
        json!({"answers":answers})
    });
    let mut host = Host::start(&index, &model.url, "first_hit", true);
    host.send(query(1, "bundle: Acme", true));
    model.request();
    model.release.send(()).unwrap();
    let reply = host.receive();
    let bundle = &reply["bundle"];
    assert_eq!(bundle["status"], "checked", "{reply}");
    assert_eq!(bundle["complete"], false);
    assert!(bundle["slots"][0]["match"]["path"].as_str().unwrap().ends_with("contract.txt"));
    assert!(bundle["slots"][1]["match"]["path"].as_str().unwrap().ends_with("bill.txt"));
    assert!(bundle["slots"][2]["match"].is_null());
    model.finish();
}

#[test]
fn in_flight_model_does_not_block_words_and_old_query_is_cancelled() {
    let dir = fixture();
    let model = Model::new(1);
    let mut host = Host::start(&dir.path().join("index"), &model.url, "balanced", true);
    host.send(query(1, "needle", true));
    assert_eq!(model.request()["state"], "needle");
    let started = Instant::now();
    host.send(query(2, "report", false));
    let words = host.receive();
    assert_eq!(words["id"], 2);
    assert_eq!(words["decision_trace"]["plan"]["trace"]["request_count"].as_u64().unwrap_or(0), 0,
        "Keyword results may explain local filters but must never wait for a model");
    assert!(!words["hits"].as_array().unwrap().is_empty());
    assert!(started.elapsed() < Duration::from_millis(750));
    // Keep the server genuinely blocked for two seconds while words have already arrived.
    thread::sleep(Duration::from_secs(2));
    model.release.send(()).unwrap();
    let stale = host.receive();
    assert_eq!(stale["id"], 1);
    assert_eq!(stale["skipped"], true);
    model.finish();
}
#[test]
fn only_latest_pending_model_query_is_sent() {
    let dir = fixture();
    let model = Model::new(2);
    let mut host = Host::start(&dir.path().join("index"), &model.url, "balanced", true);
    host.send(query(1, "needle", true));
    model.request();
    host.send(query(2, "report", true));
    host.send(query(3, "document", true));
    // A non-search acknowledgement proves both requests reached the main actor.
    host.send(json!({"id":4,"op":"capabilities"}));
    let mut replies = Vec::new();
    loop {
        let reply = host.receive();
        let ack = reply["id"] == 4;
        replies.push(reply);
        if ack {
            break;
        }
    }
    model.release.send(()).unwrap();
    assert_eq!(model.request()["state"], "document");
    model.release.send(()).unwrap();
    while !replies.iter().any(|r| r["id"] == 3) {
        replies.push(host.receive())
    }
    assert!(replies.iter().any(|r| r["id"] == 2 && r["skipped"] == true));
    assert!(replies.iter().any(|r| r["id"] == 1 && r["skipped"] == true));
    assert!(replies
        .iter()
        .find(|r| r["id"] == 3)
        .unwrap()
        .get("skipped")
        .is_none());
    model.finish();
}
#[test]
fn scope_change_invalidates_pending_decision_before_retrieval() {
    let dir = fixture();
    let model = Model::new(1);
    let mut host = Host::start(&dir.path().join("index"), &model.url, "first_hit", true);
    host.send(query(1, "needle modified last week", true));
    model.request();
    host.send(json!({"id":2,"op":"configure","roots":[]}));
    assert_eq!(host.receive()["id"], 2);
    model.release.send(()).unwrap();
    let old = host.receive();
    assert_eq!(old["id"], 1);
    assert_eq!(old["skipped"], true);
    host.send(query(3, "needle", false));
    assert_eq!(host.receive()["hits"], json!([]));
    model.finish();
}

#[test]
fn first_hit_skips_model_when_compact_routing_cannot_change_the_search() {
    let dir = fixture();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut host = Host::start(
        &dir.path().join("index"),
        &format!("http://{}", listener.local_addr().unwrap()),
        "first_hit",
        true,
    );

    for (id, asynchronous, text) in [
        (1, true, "needle"),
        (2, false, "Find the document about needle"),
    ] {
        let mut request = query(id, text, true);
        request["decision_async"] = json!(asynchronous);
        host.send(request);
        let reply = host.receive();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["hits"].as_array().unwrap().len(), 2, "{reply}");
        let trace = &reply["decision_trace"]["plan"]["trace"];
        assert_eq!(trace["request_count"], 0, "{reply}");
        assert_eq!(trace["model_skipped"], true, "{reply}");
    }
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
#[test]
fn balanced_retains_candidates_first_hit_filters_and_explicit_filters_always_win() {
    for (profile, expected) in [("balanced", 2), ("first_hit", 1)] {
        let dir = fixture();
        let model = Model::new(1);
        let mut host = Host::start(&dir.path().join("index"), &model.url, profile, true);
        host.send(query(1, "needle document modified last week", true));
        model.request();
        model.release.send(()).unwrap();
        let reply = host.receive();
        assert_eq!(reply["hits"].as_array().unwrap().len(), expected, "{reply}");
        assert_eq!(
            reply["decision_trace"]["execution"]["mode"],
            "bounded_async"
        );
        model.finish();
        let mut explicit = query(2, "needle", false);
        explicit["filters"] = json!({"version":1,"modified":{"before":"2000-01-01T00:00:00Z"}});
        host.send(explicit);
        assert_eq!(host.receive()["hits"], json!([]));
    }
}
#[test]
fn saved_off_ignores_inherited_model_and_endpoint() {
    let dir = fixture();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut host = Host::start(
        &dir.path().join("index"),
        &format!("http://{}", listener.local_addr().unwrap()),
        "balanced",
        false,
    );
    host.send(query(1, "needle", true));
    let reply = host.receive();
    assert_eq!(reply["hits"].as_array().unwrap().len(), 2);
    assert!(reply.get("decision_trace").is_none());
    assert!(listener.accept().is_err());
}

#[test]
fn serialized_api_settings_override_legacy_environment_and_keep_balanced_policy() {
    let dir = fixture();
    let model = Model::new(1);
    let saved = json!({"enabled":true,"source":"api","search_profile":"balanced",
        "api":{"base_url":model.url,"model":"saved-model","protocol":"systemone_typed"},"policy":{"deadline_ms":4000}});
    // Conflicting legacy endpoint and First hit must not override the settings snapshot.
    let mut host = Host::start_settings(
        &dir.path().join("index"),
        "http://127.0.0.1:1",
        "first_hit",
        false,
        Some(saved),
    );
    host.send(query(1, "needle document modified last week", true));
    assert_eq!(model.request()["model"], "saved-model");
    model.release.send(()).unwrap();
    let reply = host.receive();
    assert_eq!(reply["hits"].as_array().unwrap().len(), 2, "{reply}");
    assert_eq!(
        reply["decision_trace"]["plan"]["trace"]["policy"]["profile"],
        "balanced"
    );
    model.finish();
}

#[test]
fn serialized_off_and_serverless_first_hit_do_not_need_any_endpoint() {
    let dir = fixture();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let saved = json!({"enabled":false,"search_profile":"first_hit"});
    let mut host = Host::start_settings(
        &dir.path().join("index"),
        &format!("http://{}", listener.local_addr().unwrap()),
        "balanced",
        true,
        Some(saved),
    );
    host.send(query(1, "needle document modified last week", true));
    let reply = host.receive();
    assert_eq!(reply["hits"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(reply["decision_trace"]["plan"]["trace"]["request_count"], 0);
    assert!(listener.accept().is_err());
}

fn media_fixture() -> tempfile::TempDir {
    let dir=tempfile::tempdir().unwrap();
    let store=snapx::store::Store::open(&dir.path().join("index"),snapx::store::MAIN_FILE).unwrap();
    for (i,(kind,name)) in [("image","rice.png"),("screenshot","rice-screen.png"),("pdf","rice.pdf"),
        ("video","rice.mp4"),("audio","rice.wav"),("doc","rice.txt")].iter().enumerate() {
        let id=(i+1) as i64;let path=dir.path().join(name);std::fs::write(&path,"synthetic indexed media").unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,?3,100,1794441600,0,0,'done')",rusqlite::params![id,path.to_str().unwrap(),kind]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none','rice invoice')",[id]).unwrap();
        store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','rice invoice photo image printing report فاتورة رز 米饭发票 Reisrechnung','rice invoice')",[id]).unwrap();
    }
    dir
}

#[test]
fn explicit_media_types_apply_to_both_passes_across_languages_with_model_off_or_unavailable() {
    for enabled in [false,true] {
        let dir=media_fixture();let mut host=Host::start(&dir.path().join("index"),"http://127.0.0.1:1","first_hit",enabled);
        let cases: &[(&str,&[&str])] = &[
            ("photo of rice invoice",&["image"]),("PDF of rice invoice",&["pdf"]),("video of rice invoice",&["video"]),
            ("images of rice invoice",&["image","screenshot"]),
            ("صورة فاتورة رز",&["image","screenshot"]),("فيديو فاتورة رز",&["video"]),
            ("米饭发票的照片",&["image"]),("Foto von der Reisrechnung",&["image"]),
        ];
        for (query_text,allowed_kinds) in cases {
            for meaning in [false,true] {
                host.send(query(1,query_text,meaning));let reply=host.receive();
                let hits=reply["hits"].as_array().unwrap();
                assert!(!hits.is_empty(),"{query_text} enabled={enabled} meaning={meaning}: {reply}");
                assert!(hits.iter().all(|hit|hit["kind"].as_str().is_some_and(|kind|allowed_kinds.contains(&kind))),"{query_text}: wrong media kind: {reply}");
                assert_eq!(reply["decision_trace"]["explicit_target"]["filter_applied"],true);
            }
        }
    }
}

#[test]
fn manual_type_overrides_inference_for_this_request_and_clearing_it_restores_inference() {
    let dir=media_fixture();let mut host=Host::start(&dir.path().join("index"),"http://127.0.0.1:1","first_hit",false);
    for meaning in [false,true] {
        let mut manual=query(1,"photo of rice invoice",meaning);manual["extensions"]=json!(["pdf"]);
        host.send(manual);let reply=host.receive();
        assert_eq!(reply["hits"].as_array().unwrap().len(),1,"{reply}");
        assert_eq!(reply["hits"][0]["kind"],"pdf","{reply}");
        assert_eq!(reply["decision_trace"]["manual_overrides"]["type"],true);
        assert_eq!(reply["decision_trace"]["explicit_target"]["filter_applied"],false);
        let mut chip=query(2,"photo of rice invoice",meaning);chip["kinds"]=json!(["pdf"]);
        host.send(chip);assert_eq!(host.receive()["hits"][0]["kind"],"pdf");
        host.send(query(3,"photo of rice invoice",meaning));let restored=host.receive();
        assert_eq!(restored["hits"].as_array().unwrap().len(),1,"{restored}");
        assert_eq!(restored["hits"][0]["kind"],"image");
    }
}

#[test]
fn manual_date_overrides_inferred_period_while_other_compatible_constraints_remain_active() {
    let dir=fixture();let mut host=Host::start(&dir.path().join("index"),"http://127.0.0.1:1","first_hit",false);
    let mut request=query(1,"needle document modified last week",true);
    request["filters"]=json!({"version":1,"modified":{"from":"2026-01-01T00:00:00Z","before":"2026-02-01T00:00:00Z"}});
    host.send(request);let reply=host.receive();
    assert_eq!(reply["hits"].as_array().unwrap().len(),1,"{reply}");
    assert!(reply["hits"][0]["path"].as_str().unwrap().ends_with("file1.txt"),"{reply}");
    assert_eq!(reply["decision_trace"]["manual_overrides"]["modified"],true);
    host.send(query(2,"needle document modified last week",true));let restored=host.receive();
    assert!(restored["hits"][0]["path"].as_str().unwrap().ends_with("file2.txt"),"{restored}");
}
