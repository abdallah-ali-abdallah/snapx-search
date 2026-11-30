//! Synthetic HTTP protocol contracts. No model, personal files or index access.
use serde_json::{json, Value};
use snapx::decision::backend::{self, Credential, Protocol, Transport};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct Seen {
    method: String,
    path: String,
    headers: String,
    body: Value,
}
struct Stub {
    status: u16,
    body: String,
    delay_ms: u64,
    extra_headers: String,
}
impl Stub {
    fn json(value: Value) -> Self {
        Self {
            status: 200,
            body: value.to_string(),
            delay_ms: 0,
            extra_headers: String::new(),
        }
    }
    fn status(status: u16) -> Self {
        Self {
            status,
            body: "{\"error\":\"not logged\"}".into(),
            delay_ms: 0,
            extra_headers: String::new(),
        }
    }
}
fn read_request(s: &mut TcpStream) -> Seen {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut b = [0];
        s.read_exact(&mut b).unwrap();
        bytes.push(b[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let headers = String::from_utf8(bytes).unwrap();
    let mut first = headers.lines().next().unwrap().split_whitespace();
    let method = first.next().unwrap().into();
    let path = first.next().unwrap().into();
    let length = headers
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    s.read_exact(&mut body).unwrap();
    Seen {
        method,
        path,
        headers,
        body: if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        },
    }
}
fn server(responses: Vec<Stub>) -> (String, thread::JoinHandle<Vec<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in responses {
            let (mut stream, _) = listener.accept().unwrap();
            seen.push(read_request(&mut stream));
            if reply.delay_ms > 0 {
                thread::sleep(Duration::from_millis(reply.delay_ms));
            }
            let headers=format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",reply.status,reply.body.len(),reply.extra_headers);
            let _ = stream.write_all(headers.as_bytes());
            let _ = stream.write_all(reply.body.as_bytes());
        }
        seen
    });
    (url, worker)
}
fn config(url: String, p: Protocol) -> Transport {
    let mut t = Transport::new(p, url, "stub");
    t.timeout_ms = 3000;
    t
}
fn q() -> Value {
    json!({"pick":{"type":"choice","instructions":"Choose the known finite label.","criteria":{"yes":"Yes","no":"No"}}})
}
fn native(label: &str) -> Value {
    json!({"answers":{"pick":{"type":"choice","choice":label,"confidence":0.9,"probabilities":{"yes":0.9,"no":0.1}}},"model":"stub","usage":{"input_tokens":4,"output_tokens":0}})
}
fn openai(label: Value) -> Value {
    json!({"answers":[{"name":"pick","type":"choice","choice":label,"confidence":0.9,"probabilities":[{"value":"yes","probability":0.9},{"value":"no","probability":0.1}]}],"model":"stub","usage":{"input_tokens":4,"output_tokens":0}})
}
fn catalog(native: bool) -> Value {
    json!({"data":[{"id":"stub","architecture":{"input_modalities":["text"],"output_modalities":if native {vec!["decisions"]}else{vec!["text"]}}}]})
}
fn probe_native() -> Value {
    json!({"answers":{"snapx_probe":{"type":"choice","choice":"ready","confidence":0.99}},"model":"stub"})
}
fn probe_openai() -> Value {
    json!({"answers":[{"name":"snapx_probe","type":"choice","choice":"ready","confidence":0.99}],"model":"stub"})
}
fn chat(answer: Value) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}],"usage":{"prompt_tokens":5,"completion_tokens":8}})
}

#[test]
fn systemone_is_real_typed_wire_and_preserves_native_values() {
    let (url, w) = server(vec![Stub::json(native("yes"))]);
    let t = config(url, Protocol::SystemOneTyped);
    let reply = backend::request(
        &t,
        &json!({"text":"synthetic","n":4}),
        &q(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(reply.body["answers"]["pick"]["confidence"], 0.9);
    assert!(reply.capabilities.native_probabilities);
    assert_eq!(reply.trace["request_count"], 1);
    assert_eq!(reply.trace["usage"]["input_tokens"], 4);
    let seen = w.join().unwrap();
    assert_eq!(seen[0].path, "/v1/systemone");
    assert_eq!(seen[0].body["state"]["n"], 4);
    assert!(seen[0].body["questions"].is_object());
    assert!(seen[0].body.get("input").is_none());
}

#[test]
fn openai_maps_named_arrays_predicates_and_scores_without_string_coercion() {
    let questions = json!({"pick":{"type":"choice","instructions":"Pick","criteria":{"yes":"Yes","no":"No"}},"flag":{"type":"noul","instructions":"True?"},"level":{"type":"score","instructions":"Level?","criteria":["low","high"]}});
    let answer = json!({"answers":[{"name":"flag","type":"predicate","probability":0.25},{"name":"level","type":"score","score":0.8,"confidence":0.8,"probabilities":[{"label":"0","value":0,"probability":0.2},{"label":"1","value":1,"probability":0.8}]},{"name":"pick","type":"choice","choice":"yes","confidence":0.9,"probabilities":[{"value":"no","probability":0.1},{"value":"yes","probability":0.9}]}]});
    let (url, w) = server(vec![Stub::json(answer)]);
    let t = config(url + "/proxy/v1/", Protocol::OpenAIDecisions);
    let reply = backend::request(
        &t,
        &json!({"example":"synthetic"}),
        &questions,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        reply.body["answers"]["flag"],
        json!({"type":"noul","noul":0.25})
    );
    assert_eq!(reply.body["answers"]["level"]["score"], 0.8);
    let sent = w.join().unwrap();
    assert_eq!(sent[0].path, "/proxy/v1/decisions");
    assert!(sent[0].body["input"].is_string());
    let qs = sent[0].body["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 3);
    assert_eq!(
        qs.iter().find(|x| x["name"] == "flag").unwrap()["type"],
        "predicate"
    );
    assert_eq!(
        qs.iter().find(|x| x["name"] == "level").unwrap()["levels"][1]["label"],
        "1"
    );
    let (url, w) = server(vec![Stub::json(openai(json!(true)))]);
    assert!(backend::request(
        &config(url, Protocol::OpenAIDecisions),
        &json!("x"),
        &q(),
        &AtomicBool::new(false)
    )
    .is_err());
    w.join().unwrap();
}

#[test]
fn finite_structured_chat_never_claims_native_confidence_or_probabilities() {
    let questions = json!({"pick":{"type":"choice","instructions":"Pick","criteria":{"yes":"yes","no":"no"}},"flag":{"type":"noul","instructions":"Flag?"}});
    let (url, w) = server(vec![Stub::json(chat(
        json!({"answers":{"pick":{"choice":"yes"},"flag":{"value":true}}}),
    ))]);
    let mut t = config(url, Protocol::ChatStructuredFallback);
    t.allow_chat_fallback = true;
    let reply =
        backend::request(&t, &json!("synthetic"), &questions, &AtomicBool::new(false)).unwrap();
    assert!(!reply.capabilities.native_probabilities);
    assert!(reply.capabilities.structured_chat);
    assert!(reply.body["answers"]["pick"].get("confidence").is_none());
    assert_eq!(reply.body["answers"]["flag"]["type"], "predicate_boolean");
    assert!(reply.body["answers"]["flag"].get("noul").is_none());
    let sent = w.join().unwrap();
    assert_eq!(sent[0].path, "/v1/chat/completions");
    assert_eq!(
        sent[0].body["response_format"]["json_schema"]["strict"],
        true
    );
    assert!(sent[0].body["response_format"]["json_schema"]["schema"]
        .to_string()
        .find("confidence")
        .is_none());
    let t = config(
        "http://127.0.0.1:1".into(),
        Protocol::ChatStructuredFallback,
    );
    assert!(t.validate().is_err());
}

#[test]
fn malformed_names_labels_probabilities_and_refusals_fail_open() {
    let invalid = vec![
        json!({"answers":{"wrong":{"type":"choice","choice":"yes","confidence":0.9}}}),
        json!({"answers":{"pick":{"type":"choice","choice":"unknown","confidence":0.9}}}),
        json!({"answers":{"pick":{"type":"choice","choice":"yes","confidence":1.1}}}),
        json!({"answers":{"pick":{"type":"choice","choice":"yes","confidence":"NaN"}}}),
        json!({"answers":{"pick":{"type":"choice","choice":"yes","confidence":0.9,"probabilities":{"yes":0.9,"other":0.1}}}}),
        json!({"answers":{"pick":{"type":"choice","choice":"yes","confidence":0.9,"probabilities":{"yes":0.9,"no":0.9}}}}),
        json!({"answers":{"pick":{"type":"refusal"}}}),
    ];
    for body in invalid {
        let (url, w) = server(vec![Stub::json(body)]);
        assert!(backend::request(
            &config(url, Protocol::SystemOneTyped),
            &json!("x"),
            &q(),
            &AtomicBool::new(false)
        )
        .is_err());
        w.join().unwrap();
    }
    for body in [
        json!({"answers":[{"name":"pick","type":"refusal"}]}),
        json!({"answers":[{"name":"wrong","type":"predicate","probability":0.9}]}),
        json!({"answers":[{"name":"pick","type":"choice","choice":"yes","confidence":0.9},{"name":"pick","type":"choice","choice":"yes","confidence":0.9}]}),
    ] {
        let (url, w) = server(vec![Stub::json(body)]);
        assert!(backend::request(
            &config(url, Protocol::OpenAIDecisions),
            &json!("x"),
            &q(),
            &AtomicBool::new(false)
        )
        .is_err());
        w.join().unwrap();
    }
    for content in [
        json!({"answers":{"pick":{"choice":"yes","confidence":1.0}}}),
        json!({"answers":{"pick":{"choice":"unknown"}}}),
        json!({"answers":{"wrong":{"choice":"yes"}}}),
    ] {
        let (url, w) = server(vec![Stub::json(chat(content))]);
        let mut t = config(url, Protocol::ChatStructuredFallback);
        t.allow_chat_fallback = true;
        assert!(backend::request(&t, &json!("x"), &q(), &AtomicBool::new(false)).is_err());
        w.join().unwrap();
    }
}

#[test]
fn body_bounds_http_failures_and_redirects_do_not_expose_server_text() {
    for status in [401, 404, 503, 302] {
        let mut s = Stub::status(status);
        s.extra_headers = "Location: http://127.0.0.1:1/leak\r\n".into();
        s.body = "SECRET reflected credential".into();
        let (url, w) = server(vec![s]);
        let error = backend::request(
            &config(url, Protocol::SystemOneTyped),
            &json!("x"),
            &q(),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(&status.to_string()));
        assert!(!error.contains("SECRET"));
        assert!(!error.contains("http"));
        w.join().unwrap();
    }
    let (url, w) = server(vec![Stub::json(json!({"data":"x".repeat(2000)}))]);
    let mut t = config(url, Protocol::SystemOneTyped);
    t.max_response_bytes = 1024;
    assert!(
        backend::request(&t, &json!("x"), &q(), &AtomicBool::new(false))
            .unwrap_err()
            .to_string()
            .contains("limit")
    );
    w.join().unwrap();
    let (url, w) = server(vec![Stub {
        status: 200,
        body: "{\"answers\": NaN}".into(),
        delay_ms: 0,
        extra_headers: String::new(),
    }]);
    assert!(backend::request(
        &config(url, Protocol::SystemOneTyped),
        &json!("x"),
        &q(),
        &AtomicBool::new(false)
    )
    .is_err());
    w.join().unwrap();
    let (url,w)=server(vec![Stub {status:200,body:r#"{"answers":{"pick":{"choice":"yes","confidence":0.9},"pick":{"choice":"no","confidence":0.9}}}"#.into(),delay_ms:0,extra_headers:String::new()}]);
    assert!(backend::request(
        &config(url, Protocol::SystemOneTyped),
        &json!("x"),
        &q(),
        &AtomicBool::new(false)
    )
    .is_err());
    w.join().unwrap();
}

#[test]
fn invalid_or_oversized_input_has_zero_network_effect_even_with_auto() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let t = config(
        format!("http://{}", listener.local_addr().unwrap()),
        Protocol::Auto,
    );
    assert!(backend::request(
        &t,
        &json!("x".repeat(140_000)),
        &q(),
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(backend::request(
        &t,
        &json!("x"),
        &json!({"q":{"type":"choice","instructions":"x","criteria":{"one":"only"}}}),
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(listener.accept().is_err());
}

#[test]
fn compact_route_cache_recomputes_calendar_bounds_for_a_new_clock() {
    let reply =
        json!({"answers":{"route":{"type":"choice","choice":"modified_time","confidence":0.95}}});
    let (url, w) = server(vec![Stub::json(reply)]);
    let config = snapx::decision::Config {
        url,
        model: "stub".into(),
        strategy: "preplan_compact_rules_status".into(),
        threshold: 0.7,
        timeout_ms: 3000,
    };
    let first=snapx::decision::plan_query(&config,"Find document report modified last week",&json!({"reference_now":"2026-11-17T12:00:00+02:00","timezone":"Africa/Cairo","week_start":"monday"})).unwrap();
    let second=snapx::decision::plan_query(&config,"Find document report modified last week",&json!({"reference_now":"2026-11-24T12:00:00+02:00","timezone":"Africa/Cairo","week_start":"monday"})).unwrap();
    assert_eq!(first.trace["request_count"], 1);
    assert_eq!(second.trace["request_count"], 0);
    assert_eq!(second.trace["model"]["cache_hit"], true);
    assert_eq!(second.trace["cache_hit"], true);
    assert_eq!(
        first.request["filters"]["modified"]["from"],
        "2026-11-08T22:00:00Z"
    );
    assert_eq!(
        second.request["filters"]["modified"]["from"],
        "2026-11-15T22:00:00Z"
    );
    assert_ne!(
        first.request["filters"]["modified"],
        second.request["filters"]["modified"]
    );
    assert_eq!(w.join().unwrap().len(), 1);
}

#[test]
fn saved_settings_cache_identity_subprocess_child() {
    if std::env::var("SNAPX_TEST_CACHE_IDENTITY_CHILD").as_deref() != Ok("1") {
        return;
    }
    let config = snapx::decision::Config {
        url: "http://127.0.0.1:1".into(),
        model: "stub".into(),
        strategy: "preplan_compact_rules_status".into(),
        threshold: 0.7,
        timeout_ms: 2000,
    };
    let identity = snapx::decision::classification_cache::Identity::for_config(&config, 2).unwrap();
    assert_eq!(identity.protocol, "chat_structured_fallback");
    assert!(identity.credential_reference_id.contains("env:JSON_TOKEN:"));
    assert!(!identity.credential_reference_id.contains("LEGACY_TOKEN"));
    assert!(identity
        .credential_reference_id
        .contains("remote=true;chat=true"));
    assert!(!identity
        .credential_reference_id
        .contains("only-in-child-secret"));
    let state = json!("synthetic query");
    let questions = q();
    let first = snapx::decision::classification_cache::key(&identity, &state, &questions).unwrap();
    let mut legacy = identity.clone();
    legacy.protocol = "systemone_typed".into();
    assert_ne!(
        first,
        snapx::decision::classification_cache::key(&legacy, &state, &questions).unwrap()
    );
}

#[test]
fn saved_settings_protocol_and_credential_identity_override_legacy_environment() {
    let settings = json!({"enabled":true,"source":"api","search_profile":"balanced","api":{"provider":"custom","base_url":"http://127.0.0.1:1","protocol":"chat_structured_fallback","model":"stub","credential_ref":{"kind":"env","variable":"JSON_TOKEN"},"allow_remote_https":true,"allow_chat_fallback":true}});
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "saved_settings_cache_identity_subprocess_child",
            "--nocapture",
        ])
        .env("SNAPX_TEST_CACHE_IDENTITY_CHILD", "1")
        .env("SNAPX_DECISION_SETTINGS", settings.to_string())
        .env("SNAPX_DECISION_PROTOCOL", "systemone_typed")
        .env("SNAPX_DECISION_AUTH_ENV", "LEGACY_TOKEN")
        .env("SNAPX_DECISION_ALLOW_REMOTE_HTTPS", "0")
        .env("SNAPX_DECISION_ALLOW_CHAT_FALLBACK", "0")
        .env("JSON_TOKEN", "only-in-child-secret")
        .env("LEGACY_TOKEN", "ignored-child-secret")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "subprocess identity contract failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn endpoint_prefixes_remote_scope_and_protocol_aliases_are_exact() {
    for (base, expected) in [
        ("http://localhost:7", "http://127.0.0.1:7/v1/decisions"),
        (
            "http://127.0.0.1:7/prefix/v1/",
            "http://127.0.0.1:7/prefix/v1/decisions",
        ),
        (
            "http://127.0.0.1:7/prefix/v1/systemone",
            "http://127.0.0.1:7/prefix/v1/decisions",
        ),
        (
            "http://127.0.0.1:7/tenant",
            "http://127.0.0.1:7/tenant/v1/decisions",
        ),
    ] {
        assert_eq!(
            backend::endpoint(
                &config(base.into(), Protocol::OpenAIDecisions),
                Protocol::OpenAIDecisions
            )
            .unwrap(),
            expected
        );
    }
    for url in ["https://api.example.test/v1", "http://8.8.8.8", "http://api.example.test/v1"] {
        assert!(config(url.into(), Protocol::SystemOneTyped).validate().is_ok());
    }
    for url in [
        "http://user:secret@127.0.0.1",
        "http://127.0.0.1?q=secret",
        "http://127.0.0.1/#fragment",
    ] {
        assert!(config(url.into(), Protocol::SystemOneTyped)
            .validate()
            .is_err());
    }
    let t = config(
        "https://api.example.test/prefix/v1".into(),
        Protocol::OpenAIDecisions,
    );
    assert!(t.validate().is_ok());
    assert!(snapx::local_url::local_url("https://api.example.test/v1").is_err());
    for name in ["systemone_typed", "system_one_typed"] {
        assert_eq!(name.parse::<Protocol>().unwrap(), Protocol::SystemOneTyped);
    }
    for name in ["openai_decisions", "open_ai_decisions"] {
        assert_eq!(name.parse::<Protocol>().unwrap(), Protocol::OpenAIDecisions);
    }
}

#[test]
fn credential_refs_are_resolved_only_at_call_and_never_copied_to_trace() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("credential");
    std::fs::write(&key, "test-secret-value\n").unwrap();
    let mut response = native("yes");
    response["usage"]["debug"] = json!("test-secret-value");
    response["model"] = json!("test-secret-value");
    let (url, w) = server(vec![Stub::json(response)]);
    let mut t = config(url, Protocol::SystemOneTyped);
    t.credential = Some(Credential::KeyFile(key));
    let reply = backend::request(&t, &json!("x"), &q(), &AtomicBool::new(false)).unwrap();
    assert!(!serde_json::to_string(&reply)
        .unwrap()
        .contains("test-secret-value"));
    let sent = w.join().unwrap();
    assert!(sent[0]
        .headers
        .to_ascii_lowercase()
        .contains("authorization: bearer test-secret-value"));
    assert!(!sent[0].body.to_string().contains("test-secret-value"));
    t.credential = Some(Credential::Environment(
        "SNAPX_TEST_NEVER_DEFINED_CREDENTIAL_482193".into(),
    ));
    assert!(
        backend::request(&t, &json!("x"), &q(), &AtomicBool::new(false))
            .unwrap_err()
            .to_string()
            .contains("unavailable")
    );
    t.auth_header = Some("Host".into());
    assert!(t.validate().is_err());
}

#[test]
fn auto_prefers_native_protocols_caches_readiness_and_never_reinterprets_native_as_chat() {
    let (url, w) = server(vec![
        Stub::json(catalog(true)),
        Stub::status(404),
        Stub::json(probe_openai()),
        Stub::json(openai(json!("yes"))),
        Stub::json(openai(json!("yes"))),
    ]);
    let t = config(url, Protocol::Auto);
    let c = AtomicBool::new(false);
    assert!(
        backend::request(&t, &json!("x"), &q(), &c)
            .unwrap()
            .capabilities
            .native_probabilities
    );
    backend::request(&t, &json!("x"), &q(), &c).unwrap();
    let seen = w.join().unwrap();
    assert_eq!(seen.len(), 5);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].path, "/v1/models");
    assert_eq!(seen[1].path, "/v1/systemone");
    assert_eq!(seen[2].path, "/v1/decisions");
    assert_eq!(seen[3].path, "/v1/decisions");
    let (url, w) = server(vec![
        Stub::json(catalog(true)),
        Stub::status(404),
        Stub::status(404),
    ]);
    let mut t = config(url, Protocol::Auto);
    t.allow_chat_fallback = true;
    assert!(backend::request(&t, &json!("x"), &q(), &c).is_err());
    let seen = w.join().unwrap();
    assert!(!seen.iter().any(|s| s.path.contains("chat")));
    let (url, w) = server(vec![Stub::json(catalog(true)), Stub::status(401)]);
    assert!(backend::probe(&config(url, Protocol::Auto), &c).is_err());
    assert_eq!(w.join().unwrap().len(), 2);
}

#[test]
fn synthetic_probe_checks_known_answer_and_cancel_sends_no_personal_state() {
    let mut wrong = probe_native();
    wrong["answers"]["snapx_probe"]["choice"] = json!("other");
    let (url, w) = server(vec![Stub::json(catalog(true)), Stub::json(wrong)]);
    assert!(backend::probe(
        &config(url, Protocol::SystemOneTyped),
        &AtomicBool::new(false)
    )
    .is_err());
    w.join().unwrap();
    let (url, w) = server(vec![Stub {
        delay_ms: 80,
        ..Stub::json(catalog(true))
    }]);
    let t = config(url, Protocol::Auto);
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let worker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        signal.store(true, Ordering::Relaxed);
    });
    assert!(backend::request(&t, &json!("PERSONAL_STATE_NEVER_SEND"), &q(), &cancel).is_err());
    worker.join().unwrap();
    let seen = w.join().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].body.to_string().contains("PERSONAL_STATE"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let t = config(
        format!("http://{}", listener.local_addr().unwrap()),
        Protocol::Auto,
    );
    assert!(backend::probe(&t, &AtomicBool::new(true)).is_err());
    assert!(listener.accept().is_err());
}

#[test]
fn auto_probe_and_request_share_one_total_timeout_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let w = thread::spawn(move || {
        let start = Instant::now();
        let mut seen = Vec::new();
        while seen.len() < 3 && start.elapsed() < Duration::from_millis(350) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            seen.push(read_request(&mut stream));
            thread::sleep(Duration::from_millis(70));
            let body = match seen.len() {
                1 => catalog(true),
                2 => probe_native(),
                _ => native("yes"),
            }
            .to_string();
            let header=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        }
        seen
    });
    let mut t = config(url, Protocol::Auto);
    t.timeout_ms = 110;
    let start = Instant::now();
    assert!(backend::request(
        &t,
        &json!("must not be sent"),
        &q(),
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(start.elapsed() < Duration::from_millis(220));
    let seen = w.join().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].body["state"], "Synthetic readiness marker: READY");
}

/// Root coordinates the GPU slot and supplies a deliberately selected local
/// D3/D1 model. This test never reads or indexes personal content.
#[test]
#[ignore = "requires explicit GPU coordination and SNAPX_DECISION_LIVE_TEST=1"]
fn actual_self_hosted_adapter_probe_and_synthetic_request() {
    assert_eq!(
        std::env::var("SNAPX_DECISION_LIVE_TEST").as_deref(),
        Ok("1"),
        "live inference must be explicitly enabled"
    );
    let url =
        std::env::var("SNAPX_DECISION_LIVE_URL").expect("set the selected self-hosted endpoint");
    let model =
        std::env::var("SNAPX_DECISION_LIVE_MODEL").expect("set the selected D3/D1 model alias");
    let protocol = std::env::var("SNAPX_DECISION_LIVE_PROTOCOL")
        .unwrap_or_else(|_| "systemone_typed".into())
        .parse::<Protocol>()
        .unwrap();
    let mut t = Transport::new(protocol, url, model);
    t.timeout_ms = 60_000;
    t.allow_chat_fallback = protocol == Protocol::ChatStructuredFallback;
    if let Ok(name) = std::env::var("SNAPX_DECISION_LIVE_AUTH_ENV") {
        t.credential = Some(Credential::Environment(name));
    }
    let ready = backend::probe(&t, &AtomicBool::new(false))
        .expect("actual self-hosted synthetic readiness probe");
    assert!(ready.ready);
    assert!(ready.capabilities.choice);
    assert_eq!(ready.trace["synthetic"], true);
    t.protocol = ready.protocol;
    let questions = json!({"route":{"type":"choice","instructions":"The input marker is BLUE. Choose blue, never red.","criteria":{"blue":"The marker is BLUE","red":"The marker is RED"}}});
    let reply = backend::request(
        &t,
        &json!("Synthetic adapter check: marker BLUE"),
        &questions,
        &AtomicBool::new(false),
    )
    .expect("actual adapter classification");
    assert_eq!(reply.body["answers"]["route"]["choice"], "blue");
    if protocol == Protocol::ChatStructuredFallback {
        assert!(!reply.capabilities.native_probabilities);
        assert!(reply.body["answers"]["route"].get("confidence").is_none());
    } else {
        assert!(reply.capabilities.native_probabilities);
    }
    eprintln!(
        "synthetic self-hosted probe passed: protocol={}, native_probabilities={}, request_ms={}",
        ready.protocol, reply.capabilities.native_probabilities, reply.trace["client_ms"]
    );
}
