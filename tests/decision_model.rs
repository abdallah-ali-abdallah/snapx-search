use serde_json::{json, Value};
use snapx::decision::{plan_query, refine_hits, Config};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

fn server(response: Value) -> (String, thread::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let end = loop {
            let mut b = [0u8; 1];
            stream.read_exact(&mut b).unwrap();
            buf.push(b[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break buf.len();
            }
        };
        let header = String::from_utf8(buf).unwrap();
        let len = header
            .lines()
            .find_map(|s| {
                s.to_lowercase()
                    .strip_prefix("content-length: ")
                    .map(|v| v.parse::<usize>().unwrap())
            })
            .unwrap();
        let mut body = vec![0; len];
        stream.read_exact(&mut body).unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let bytes = serde_json::to_vec(&response).unwrap();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",bytes.len()).unwrap();
        stream.write_all(&bytes).unwrap();
        assert!(header.starts_with("POST /v1/systemone "));
        assert!(end > 0);
        value
    });
    (url, handle)
}
fn config(url: String, strategy: &str) -> Config {
    Config {
        url,
        model: "stub".into(),
        strategy: strategy.into(),
        threshold: 0.9,
        timeout_ms: 3000,
    }
}
fn answer(choice: &str) -> Value {
    json!({"type":"choice","choice":choice,"confidence":0.95})
}
fn answers(field: &str) -> Value {
    json!({"answers":{
    "target_type":answer("doc"), "date_field":answer(field),"period":answer("previous_calendar_week"),
    "status":answer("unspecified"),"project":{"type":"noul","noul":0.2},"negation":{"type":"noul","noul":0.1}},
    "usage":{"input_tokens":30,"output_tokens":0}})
}
fn context() -> Value {
    json!({"reference_now":"2024-05-15T12:00:00+03:00","timezone":"Africa/Cairo","week_start":"monday"})
}

#[test]
fn semantic_dates_are_local_and_no_hidden_context_is_sent() {
    let (url, worker) = server(answers("modified"));
    let plan = plan_query(
        &config(url, "semantic"),
        "هات المستند اللي عدّلته الأسبوع اللي فات",
        &context(),
    )
    .unwrap();
    assert_eq!(plan.request["kinds"], json!(["doc"]));
    assert_eq!(
        plan.request["filters"]["modified"]["from"],
        "2024-05-05T21:00:00Z"
    );
    assert_eq!(
        plan.request["filters"]["modified"]["before"],
        "2024-05-12T21:00:00Z"
    );
    let sent = worker.join().unwrap();
    assert!(sent["state"].is_string());
    assert!(sent.get("context").is_none());
}
#[test]
fn content_date_never_becomes_mtime_without_model_confirmation() {
    let (url, worker) = server(answers("unspecified"));
    let plan = plan_query(
        &config(url, "semantic"),
        "Find document modified report on last week",
        &context(),
    )
    .unwrap();
    assert!(plan.request.get("filters").is_none());
    worker.join().unwrap();
}
#[test]
fn selection_is_bounded_and_rejects_unexpected_label() {
    let (url, worker) = server(json!({"answers":{"selection":answer("c1")}}));
    let hits: Vec<_> = (0..9)
        .map(|i| json!({"path":format!("/file{i}"),"excerpt":"evidence","secret":"never send"}))
        .collect();
    let r = refine_hits(&config(url, "select"), "report", &json!({}), &hits).unwrap();
    assert_eq!(r.selected_indices, vec![1]);
    assert!(!r.abstained);
    let sent = worker.join().unwrap();
    assert_eq!(sent["state"]["candidates"].as_array().unwrap().len(), 5);
    assert!(sent["state"]["candidates"][0].get("secret").is_none());
    let (url, worker) = server(json!({"answers":{"selection":answer("c99")}}));
    assert!(refine_hits(&config(url, "select"), "report", &json!({}), &hits).is_err());
    worker.join().unwrap();
}
#[test]
fn remote_endpoint_validation_and_rules_need_no_model_call() {
    assert!(plan_query(&config("http://8.8.8.8".into(), "rules"), "x", &context()).is_ok());
    let plan = plan_query(
        &config("http://127.0.0.1".into(), "rules"),
        "Find document modified last week",
        &context(),
    )
    .unwrap();
    assert_eq!(plan.trace["request_count"], 0);
    assert!(plan.request.get("filters").is_some());
}
#[test]
fn verification_preserves_uncertain_hits_and_rejects_invalid_probability() {
    let reply = json!({"answers":{"candidate_0":{"type":"noul","noul":0.95},"candidate_1":{"type":"noul","noul":0.4}}});
    let (url, worker) = server(reply);
    let hits = vec![
        json!({"path":"/a","excerpt":"a"}),
        json!({"path":"/b","excerpt":"b"}),
    ];
    let r = refine_hits(&config(url, "verify"), "document", &json!({}), &hits).unwrap();
    assert_eq!(r.selected_indices, vec![0]);
    assert!(!r.abstained);
    worker.join().unwrap();
    let (url, worker) = server(
        json!({"answers":{"candidate_0":{"type":"noul","noul":1.1},"candidate_1":{"type":"noul","noul":0.4}}}),
    );
    assert!(refine_hits(&config(url, "verify"), "document", &json!({}), &hits).is_err());
    worker.join().unwrap();
}

#[test]
fn calibrated_selection_abstains_below_threshold_for_none_and_candidate() {
    for label in ["none", "c0"] {
        let (url, worker) = server(
            json!({"answers":{"selection":{"type":"choice","choice":label,"confidence":0.49}}}),
        );
        let mut cfg = config(url, "rules_select_calibrated");
        cfg.threshold = 0.5;
        let r = refine_hits(
            &cfg,
            "report",
            &json!({}),
            &[json!({"excerpt":"indexed evidence"})],
        )
        .unwrap();
        assert!(r.abstained);
        assert!(!r.none_selected);
        assert!(r.selected_indices.is_empty());
        worker.join().unwrap();
    }
    let (url, worker) =
        server(json!({"answers":{"selection":{"type":"choice","choice":"none","confidence":0.5}}}));
    let mut cfg = config(url, "rules_select_calibrated");
    cfg.threshold = 0.5;
    let r = refine_hits(
        &cfg,
        "report",
        &json!({}),
        &[json!({"excerpt":"indexed evidence"})],
    )
    .unwrap();
    assert!(r.none_selected);
    worker.join().unwrap();
}

#[test]
fn rules_handle_mixed_creation_and_modification_without_false_mtime() {
    let cfg = config("http://127.0.0.1".into(), "rules");
    let p = plan_query(
        &cfg,
        "Find documents made and modified last week",
        &context(),
    )
    .unwrap();
    assert_eq!(p.request["kinds"], json!(["doc"]));
    assert!(p.request.get("filters").is_none());
}
#[test]
fn missing_confidence_abstains_for_calibrated_selection() {
    let (url, worker) =
        server(json!({"answers":{"selection":{"choice":"none","probabilities":{"none":0.7}}}}));
    let mut cfg = config(url, "rules_select_calibrated");
    cfg.threshold = 0.5;
    let r = refine_hits(
        &cfg,
        "report",
        &json!({}),
        &[json!({"excerpt":"indexed evidence"})],
    )
    .unwrap();
    assert!(r.abstained);
    assert!(!r.none_selected);
    worker.join().unwrap();
}
