//! Synthetic native-router contracts. No model, corpus judgments or user files.
use serde_json::{json, Value};
use snapx::decision::{plan_query, router, Config};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread,
};

fn config(strategy: &str) -> Config {
    Config {
        url: "http://127.0.0.1:1".into(),
        model: "stub".into(),
        strategy: strategy.into(),
        threshold: 0.7,
        timeout_ms: 500,
    }
}
fn clock() -> Value {
    json!({"reference_now":"2026-11-17T12:00:00+02:00","timezone":"Africa/Cairo","week_start":"monday","secret":"never send"})
}
fn stub(response: Value) -> (String, thread::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(4)))
            .unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
        }
        let header = String::from_utf8(header).unwrap();
        assert!(header.starts_with("POST /v1/systemone "));
        let length: usize = header
            .lines()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("content-length: ")
                    .map(|s| s.parse().unwrap())
            })
            .unwrap();
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).unwrap();
        let sent = serde_json::from_slice(&bytes).unwrap();
        let response = serde_json::to_vec(&response).unwrap();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",response.len()).unwrap();
        stream.write_all(&response).unwrap();
        sent
    });
    (url, handle)
}
fn compact(query: &str, route: &str, confidence: f64) -> (snapx::decision::Plan, Value) {
    let (url, worker) = stub(
        json!({"answers":{"route":{"type":"choice","choice":route,"confidence":confidence}},"usage":{"input_tokens":42}}),
    );
    let mut cfg = config("preplan_compact_rules_status");
    cfg.url = url;
    let plan = plan_query(&cfg, query, &clock()).unwrap();
    (plan, worker.join().unwrap())
}
#[test]
fn bilingual_status_polarity_matches_python_v2() {
    for (query, required, excluded) in [
        ("final not draft", vec!["final"], vec!["draft"]),
        ("draft not final", vec!["draft"], vec!["final"]),
        ("final, not the draft", vec!["final"], vec!["draft"]),
        (
            "هات النسخة النهائية، مش المسودة",
            vec!["final"],
            vec!["draft"],
        ),
        ("هات المسودة مش النهائية", vec!["draft"], vec!["final"]),
        (
            "هات النسخه النهائيه ومشالمسودة",
            vec!["final"],
            vec!["draft"],
        ),
        (
            "هات المسودة، مش النسخة النهائيه",
            vec!["draft"],
            vec!["final"],
        ),
        ("هات النهائيه من غير المسودة", vec!["final"], vec!["draft"]),
    ] {
        let constraints = router::status_constraints(query);
        assert_eq!(constraints.required, required, "{query}");
        assert_eq!(constraints.excluded, excluded, "{query}");
    }
    let s = router::status_constraints("هات النسخة النهائية والمسودة");
    assert_eq!(s.required, vec!["draft", "final"]);
    assert!(s.excluded.is_empty());
}
#[test]
fn focus_is_source_deletion_and_preserves_quotes_topic_negation_and_ids() {
    let query =
        "Find final report 5521 \"budget  ledger\" not draft but without GPS edited last week";
    let plan = plan_query(&config("rules_focus_status"), query, &clock()).unwrap();
    assert_eq!(
        plan.search_text,
        "Find final report 5521 \"budget  ledger\" but without GPS"
    );
    assert_eq!(
        plan.trace["constraints"]["excluded_status"],
        json!(["draft"])
    );
    assert_eq!(plan.trace["request_count"], 0);
    assert_eq!(plan.trace["router_version"], 4);
    assert!(plan.request.get("filters").is_some());
    for q in [
        "Find document not draft",
        "Find final report without GPS",
        "Find \"final not draft\" report 5521",
        "Find \"final 'not draft'\" report 5521",
    ] {
        assert_eq!(
            plan_query(&config("rules_focus_status"), q, &clock())
                .unwrap()
                .search_text,
            q
        );
    }
    for (q, expected) in [
        ("Find draft report not final", "Find draft report"),
        ("هات النسخة النهائية، مش المسودة", "هات النسخة النهائية"),
        ("هات المسودة مش النهائية", "هات المسودة"),
    ] {
        assert_eq!(
            plan_query(&config("rules_focus_status"), q, &clock())
                .unwrap()
                .search_text,
            expected
        );
    }
}
#[test]
fn compact_is_one_original_query_choice_and_has_no_evidence_or_clock_leak() {
    let query = "Find approved document edited last week";
    let (plan, sent) = compact(query, "modified_time", 0.95);
    assert_eq!(plan.search_text, "approved document");
    assert!(plan.request.get("filters").is_some());
    assert_eq!(plan.trace["request_count"], 1);
    assert_eq!(sent["state"], query);
    assert_eq!(sent["questions"].as_object().unwrap().len(), 1);
    assert!(sent["questions"].get("route").is_some());
    assert!(sent.get("context").is_none());
    assert!(!sent.to_string().contains("never send"));
    let sorted = router::sort_status(query, &[json!({"excerpt":"Status approved"})]);
    assert_eq!(sorted.trace["request_count"], 0);
    let (uncertain, _) = compact(query, "modified_time", 0.6);
    assert_eq!(uncertain.search_text, query);
    assert!(uncertain.request.get("filters").is_some());
    for route in ["content_date", "unsupported_creation", "exact_lookup"] {
        let (veto, _) = compact(query, route, 0.95);
        assert!(veto.request.get("filters").is_none());
        assert_eq!(veto.search_text, query);
    }
}
#[test]
fn compact_focus_only_runs_for_confident_supported_route() {
    let query = "Find final budget 5521 report not draft";
    for (route, confidence, expected) in [
        ("version_status", 0.95, "Find final budget 5521 report"),
        ("version_status", 0.6, query),
        ("default_semantic", 0.95, query),
        ("exact_lookup", 0.95, query),
    ] {
        let (url, worker) =
            stub(json!({"answers":{"route":{"choice":route,"confidence":confidence}}}));
        let mut cfg = config("preplan_compact_focus");
        cfg.url = url;
        assert_eq!(
            plan_query(&cfg, query, &clock()).unwrap().search_text,
            expected
        );
        worker.join().unwrap();
    }
}
#[test]
fn failure_or_malformed_compact_answer_keeps_safe_deterministic_plan() {
    let query = "Find document modified last week";
    let failed = plan_query(&config("preplan_compact_rules_status"), query, &clock()).unwrap();
    assert_eq!(failed.search_text, query);
    assert!(failed.request.get("filters").is_some());
    assert_eq!(failed.trace["request_count"], 1);
    assert!(!failed.trace["unresolved"].as_array().unwrap().is_empty());
    for reply in [
        json!({"wrong":"response"}),
        json!({"answers":{"route":{"choice":"invented rewrite","confidence":0.99}}}),
        json!({"answers":{"route":{"choice":"modified_time","confidence":1.5}}}),
    ] {
        let (url, worker) = stub(reply);
        let mut cfg = config("preplan_compact_rules_status");
        cfg.url = url;
        let plan = plan_query(&cfg, query, &clock()).unwrap();
        worker.join().unwrap();
        assert_eq!(plan.search_text, query);
        assert!(plan.request.get("filters").is_some());
    }
}
#[test]
fn temporal_guards_prevent_false_positive_filters_even_if_model_says_modified() {
    for query in [
        "Find document created last week",
        "Find document not modified last week",
        "Find document that wasn't modified last week",
        "Find document that hasn't been modified last week",
        "Find document that didn't change last week",
        "Find document 'edited last week'",
        "Find modified report about events last week",
        "هات المستند اللي مش اتعدل الأسبوع اللي فات",
    ] {
        let (plan, _) = compact(query, "modified_time", 0.95);
        assert!(
            plan.request.get("filters").is_none(),
            "{query}: {}",
            plan.request
        );
    }
    for query in [
        "Find report about budget modified last week",
        "Find document modified last week, not approved",
    ] {
        let plan = plan_query(&config("rules_status"), query, &clock()).unwrap();
        assert!(plan.request.get("filters").is_some(), "{query}");
    }
}

#[test]
fn an_event_date_does_not_filter_file_modification_when_the_query_allows_a_different_date() {
    for (query, event_period) in [
        ("Get the invoice whose payment was due yesterday; its file modification date can be different.", "yesterday"),
        ("Find the agenda for the review held last week, regardless of when the file was edited.", "last week"),
        ("دورلي على فيديو الورشة اللي ميعادها الأسبوع اللي فات، مش مهم الملف اتعدل إمتى.", "الأسبوع اللي فات"),
        ("هات المستند اللي الجلسة فيه امبارح؛ تاريخ تعديل الملف ممكن يكون مختلف.", "امبارح"),
    ] {
        let (plan, _) = compact(query, "modified_time", 0.99);
        assert!(plan.request.get("filters").is_none(), "{query}");
        assert!(plan.search_text.contains(event_period), "{query}");
    }

    let query = r#"Find the invoice modified last week containing "the modification date can be different""#;
    let (plan, _) = compact(query, "modified_time", 0.99);
    assert!(plan.request.get("filters").is_some());
}

#[test]
fn compact_route_keeps_the_model_when_the_caller_does_not_apply_type_rewrites() {
    let query = "Find the document about the workshop";
    let (url, worker) = stub(json!({
        "answers": {"route": {"type": "choice", "choice": "version_status", "confidence": 0.95}}
    }));
    let mut cfg = config("preplan_compact_rules_status");
    cfg.url = url;
    let plan = router::plan_search_query(&cfg, query, &clock(), false).unwrap();
    assert_eq!(worker.join().unwrap()["state"], query);
    assert_eq!(plan.search_text, "document about the workshop");
    assert_eq!(plan.trace["request_count"], 1);
}
#[test]
fn calendar_policy_handles_iana_dst_and_distinguishes_rolling_from_week() {
    for (kind, from, before) in [
        (
            "previous_calendar_week",
            "2026-11-08T22:00:00Z",
            "2026-11-15T22:00:00Z",
        ),
        (
            "rolling_7_days",
            "2026-11-10T10:00:00Z",
            "2026-11-17T10:00:00Z",
        ),
        (
            "previous_calendar_month",
            "2026-09-30T21:00:00Z",
            "2026-10-31T22:00:00Z",
        ),
        (
            "previous_calendar_year",
            "2024-12-31T22:00:00Z",
            "2025-12-31T22:00:00Z",
        ),
        ("yesterday", "2026-11-15T22:00:00Z", "2026-11-16T22:00:00Z"),
        ("today", "2026-11-16T22:00:00Z", "2026-11-17T10:00:00Z"),
    ] {
        assert_eq!(
            router::calendar_bounds(&clock(), kind).unwrap(),
            json!({"from":from,"before":before}),
            "{kind}"
        );
    }
    for q in [
        "هات المستند اللي عدّلته الشهر اللي فات",
        "Find document modified last month",
        "هات المستند اللي عدّلته السنة اللي فاتت",
        "Find document modified yesterday",
        "هات المستند اللي اتعدل امبارح",
    ] {
        let plan = plan_query(&config("rules_status"), q, &clock()).unwrap();
        assert!(plan.request.get("filters").is_some(), "{q}");
    }
    let missing = plan_query(
        &config("rules_status"),
        "Find document modified last week",
        &json!({}),
    )
    .unwrap();
    assert!(missing.request.get("filters").is_none());
}
#[test]
fn status_sort_is_bounded_stable_soft_and_never_infers_from_absence() {
    let hits = vec![
        json!({"excerpt":"Status draft"}),
        json!({"excerpt":"Budget only"}),
        json!({"excerpt":"Status final"}),
        json!({"excerpt":"final not draft"}),
        json!({"excerpt":"final not final"}),
        json!({"excerpt":"Status final"}),
        json!({"excerpt":"Status draft"}),
    ];
    let sorted = router::sort_status("final not draft", &hits);
    assert_eq!(sorted.order, vec![2, 3, 1, 5, 6, 0, 4]);
    assert_eq!(sorted.order.len(), hits.len());
    assert_eq!(sorted.trace["status_evidence"][5], "unknown");
    let only_exclusion = router::sort_status(
        "not draft",
        &[
            json!({"excerpt":"Budget only"}),
            json!({"excerpt":"Status final"}),
            json!({"excerpt":"Status draft"}),
        ],
    );
    assert_eq!(
        only_exclusion.trace["status_evidence"],
        json!(["unknown", "unknown", "contradicts"])
    );
}

struct SearchServer {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl SearchServer {
    fn start(index: &std::path::Path, strategy: &str) -> Self {
        let mut child = Command::new(
            std::env::var_os("SNAPX_TEST_ROUTER_BINARY")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_snapx").into()),
        )
        .args(["serve", "--index"])
        .arg(index)
        .env_clear()
        .env("HOME", index)
        .env("SNAPX_DECISION_URL", "http://127.0.0.1:1")
        .env("SNAPX_DECISION_MODEL", "stub")
        .env("SNAPX_DECISION_STRATEGY", strategy)
        .env("SNAPX_DECISION_THRESHOLD", "0.7")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }
    fn ask(&mut self, mut request: Value) -> Value {
        request["id"] = json!(1);
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply
    }
}
impl Drop for SearchServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let store =
        snapx::store::Store::open(&dir.path().join("index"), snapx::store::MAIN_FILE).unwrap();
    for (id, status, mtime) in [(1, "draft", 1794643200.), (2, "final", 1794470400.)] {
        let path = dir.path().join(format!("file{id}.txt"));
        std::fs::write(&path, "synthetic indexed fixture").unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,'doc',100,?3,0,0,'done')",rusqlite::params![id,path.to_str().unwrap(),mtime]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,loc,loc_end,excerpt) VALUES(?1,?1,'chunk','none',2,3,'synthetic search snippet')",[id]).unwrap();
        store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','Find final report document modified last week',?2)",rusqlite::params![id,format!("Status: {status}")]).unwrap();
    }
    dir
}
#[test]
fn serve_uses_actual_fts_evidence_for_status_sort_without_network_or_hit_removal() {
    let dir = fixture();
    let mut server = SearchServer::start(&dir.path().join("index"), "rules_focus_status");
    let reply=server.ask(json!({"op":"search","query":"Find final report not draft","meaning":false,"limit":10,"decision_context":clock()}));
    let hits = reply["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{reply}");
    assert!(
        hits[0]["path"].as_str().unwrap().ends_with("file2.txt"),
        "{reply}"
    );
    assert_eq!(reply["decision_trace"]["refinement"]["request_count"], 0);
    assert_eq!(
        reply["decision_trace"]["plan"]["trace"]["router_version"],
        4
    );
    assert!(hits
        .iter()
        .all(|h| h.get("segment_id").is_some() && h.get("loc").is_some()));
}
#[test]
fn serve_intersects_explicit_dates_and_disjoint_constraints_return_no_hits() {
    let dir = fixture();
    let mut server = SearchServer::start(&dir.path().join("index"), "rules_status");
    let query = json!({"op":"search","query":"Find document modified last week","meaning":false,"limit":10,"decision_context":clock(),"filters":{"version":1,"modified":{"from":"2026-11-09T00:00:00Z","before":"2026-11-14T00:00:00Z"}}});
    let reply = server.ask(query.clone());
    let hits = reply["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{reply}");
    assert!(hits[0]["path"].as_str().unwrap().ends_with("file2.txt"));
    let mut disjoint = query;
    disjoint["filters"]["modified"] =
        json!({"from":"2026-11-20T00:00:00Z","before":"2026-11-21T00:00:00Z"});
    assert!(server.ask(disjoint)["hits"].as_array().unwrap().is_empty());
}

#[test]
fn compact_timeout_keeps_source_and_safe_rules_without_fabricated_model_decision() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
    });
    let mut cfg = config("preplan_compact_rules_status");
    cfg.url = url;
    cfg.timeout_ms = 25;
    let query = "Find document modified last week";
    let plan = plan_query(&cfg, query, &clock()).unwrap();
    worker.join().unwrap();
    assert_eq!(plan.search_text, query);
    assert!(plan.request.get("filters").is_some());
    assert!(plan.trace["route"].is_null());
    assert_eq!(plan.trace["model_failed"], true);
}

#[test]
fn selector_gate_child() {
    let Ok(label) = std::env::var("SNAPX_TEST_SELECTOR_GATE_CHILD") else {
        return;
    };
    let (url, worker) =
        stub(json!({"answers":{"selection":{"type":"choice","choice":label,"confidence":0.95}}}));
    let mut cfg = config("rules_select_calibrated");
    cfg.url = url;
    let refined = snapx::decision::refine_hits(
        &cfg,
        "report",
        &clock(),
        &[json!({"excerpt":"indexed synthetic evidence"})],
    )
    .unwrap();
    worker.join().unwrap();
    if label == "none" {
        assert!(refined.abstained);
        assert!(!refined.none_selected);
        assert_eq!(refined.trace["selection_gate"]["threshold"], 0.99);
    } else {
        assert_eq!(refined.selected_indices, vec![0]);
        assert!(!refined.abstained);
        assert_eq!(refined.trace["selection_gate"]["threshold"], 0.9);
    }
}

#[test]
fn selector_promotion_and_abstention_env_gates_are_independent_and_process_scoped() {
    for label in ["c0", "none"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "selector_gate_child", "--nocapture"])
            .env("SNAPX_TEST_SELECTOR_GATE_CHILD", label)
            .env("SNAPX_DECISION_PROMOTION_THRESHOLD", "0.9")
            .env("SNAPX_DECISION_ABSTENTION_THRESHOLD", "0.99")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
