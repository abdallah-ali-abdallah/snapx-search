use super::*;
use std::io::{BufRead, BufReader, Read, Write};

/// A one-request loopback server. Both accept and I/O are bounded so failures cannot hang the suite.
fn endpoint(status: &str, response: String) -> (String, std::thread::JoinHandle<Value>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
    let status = status.to_string();
    let thread = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // BSD/macOS accepted sockets inherit the listener's nonblocking flag.
                    stream.set_nonblocking(false).unwrap();
                    break stream;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("embedding fixture did not receive a request: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
        }
        let mut body = vec![0; length.expect("request content length")];
        reader.read_exact(&mut body).unwrap();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        serde_json::from_slice(&body).unwrap()
    });
    (url, thread)
}

fn valid_reply() -> Value {
    let mut vector = vec![0.0; DIMENSION];
    vector[0] = 3.0;
    vector[1] = 4.0;
    json!({"data": [{"embedding": vector}]})
}

#[test]
fn blank_prompts_become_a_space_without_changing_nonblank_unicode() {
    let reply = json!({"data": [valid_reply()["data"][0].clone(), valid_reply()["data"][0].clone(), valid_reply()["data"][0].clone()]});
    let (url, server) = endpoint("200 OK", reply.to_string());
    let mut embedder = HttpEmbedder::new(url, "private-model".into(), true);
    embedder.parallelism = 1;
    let rows = embedder
        .embed_texts(&["".into(), "\n\t  ".into(), " مرحبا ".into()])
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!((rows[0][0] - 0.6).abs() < 1e-6);
    assert!((rows[0][1] - 0.8).abs() < 1e-6);
    assert_eq!(
        server.join().unwrap(),
        json!({"model": "private-model", "input": [" ", " ", " مرحبا "]})
    );
    assert!(embedder.info().text_only);
}

#[test]
fn empty_batches_do_not_contact_the_endpoint() {
    let mut embedder = HttpEmbedder::new("invalid://no-network".into(), "fixture".into(), false);
    assert!(embedder.embed_texts(&[]).unwrap().is_empty());
    assert!(embedder.embed_images(&[], 280).unwrap().is_empty());
    assert!(embedder.embed_audio(&[]).unwrap().is_empty());
    embedder.close();
    embedder.close();
}

#[test]
fn audio_request_encodes_exact_file_bytes_and_the_media_marker() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), [0, 255, 1, 128]).unwrap();
    let (url, server) = endpoint("200 OK", valid_reply().to_string());
    let mut embedder = HttpEmbedder::new(url, "audio-model".into(), false);
    let result = embedder
        .embed_audio(&[file.path().to_str().unwrap().into()])
        .unwrap();
    assert_eq!(result.len(), 1);
    assert!(result[0].error.is_none());
    assert_eq!(
        server.join().unwrap(),
        json!({"model": "audio-model", "input": [{
        "prompt_string": MEDIA_MARKER, "multimodal_data": ["AP8BgA=="]}]})
    );
}

#[test]
fn invalid_response_shapes_and_vector_counts_never_count_as_completed_inputs() {
    for (reply, expected) in [
        ("not json".to_string(), "unreadable reply"),
        (json!({"error": "missing data"}).to_string(), "no data"),
        (
            json!({"data": [{"embedding": "not a vector"}]}).to_string(),
            "bad embedding",
        ),
        (
            json!({"data": [{"embedding": [0.0, 1.0]}]}).to_string(),
            "dimensions",
        ),
        (
            json!({"data": []}).to_string(),
            "asked for 1 embeddings, got 0",
        ),
        (
            json!({"data": [valid_reply()["data"][0].clone(), valid_reply()["data"][0].clone()]})
                .to_string(),
            "asked for 1 embeddings, got 2",
        ),
    ] {
        let (url, server) = endpoint("200 OK", reply);
        let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
        let captured = events.clone();
        let activity = RequestActivity::new(1, move |event| captured.lock().unwrap().push(event));
        let mut embedder = HttpEmbedder::new(url, "fixture".into(), false).with_activity(activity);
        let error = embedder.embed_texts(&["one".into()]).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        server.join().unwrap();
        let events = events.lock().unwrap();
        assert_eq!(
            events.iter().map(|event| event.active).collect::<Vec<_>>(),
            [1, 0]
        );
        assert!(events.iter().all(|event| event.completed_inputs == 0));
    }
}

#[test]
fn redirects_are_reported_without_following_the_location() {
    let (url, server) = endpoint(
        "302 Found\r\nLocation: http://127.0.0.1:1/should-not-be-followed",
        "{}".into(),
    );
    let error = HttpEmbedder::new(url, "fixture".into(), false)
        .embed_texts(&["one".into()])
        .unwrap_err();
    assert!(matches!(error, WorkerError::Failed(_)));
    assert!(error.to_string().contains("no data"), "{error}");
    server.join().unwrap();
}

#[test]
fn invalid_request_shape_is_rejected_before_network_activity() {
    let embedder = HttpEmbedder::new("http://127.0.0.1:1".into(), "fixture".into(), false);
    let error = embedder.rows(json!({"input": "not an array"})).unwrap_err();
    assert!(error.to_string().contains("input must be an array"));
}

#[test]
fn activity_limits_are_clamped_and_local_url_failures_release_the_guard() {
    for (limit, expected) in [(0, 1), (99, 99), (1000, 1000), (1001, 1000)] {
        let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
        let captured = events.clone();
        let activity =
            RequestActivity::new(limit, move |event| captured.lock().unwrap().push(event));
        activity.report();
        let mut embedder = HttpEmbedder::new(
            "https://example.com/embeddings".into(),
            "fixture".into(),
            false,
        )
        .with_activity(activity);
        assert!(embedder.embed_texts(&["one".into()]).is_err());
        let events = events.lock().unwrap();
        assert_eq!(
            events.iter().map(|event| event.active).collect::<Vec<_>>(),
            [0, 1, 0]
        );
        assert!(events
            .iter()
            .all(|event| event.limit == expected && event.completed_inputs == 0));
    }
}

#[test]
fn diagnostic_reply_truncation_is_unicode_safe() {
    let value = json!({"message": "مرحبا".repeat(200)});
    assert_eq!(short(&value).chars().count(), 200);
    assert!(short(&value).starts_with("{\"message\":\"مرحبا"));
}

/// Record each retry's body and arrival time; the script bounds the server even on failure.
fn retry_endpoint(statuses: Vec<&'static str>) -> (String, std::thread::JoinHandle<Vec<(Instant, Value)>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut requests = Vec::new();
        for status in statuses {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        break stream;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                        std::thread::sleep(Duration::from_millis(1)),
                    Err(error) => panic!("retry endpoint: {error}"),
                }
            };
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let mut length = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() { break; }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            requests.push((Instant::now(), serde_json::from_slice(&body).unwrap()));
            let reply = if status.starts_with("200 ") { valid_reply().to_string() } else { "{}".into() };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
        requests
    });
    (url, server)
}

#[test]
fn transient_requests_retry_with_increasing_backoff_and_preserve_input() {
    let (url, server) = retry_endpoint(vec!["429 Too Many Requests\r\nRetry-After: 0", "503 Service Unavailable", "200 OK"]);
    let events = Arc::new(Mutex::new(Vec::<RequestSnapshot>::new()));
    let captured = events.clone();
    let activity = RequestActivity::new(1, move |event| captured.lock().unwrap().push(event));
    let mut embedder = HttpEmbedder::new(url, "fixture".into(), false).with_activity(activity);
    embedder.retry = Some(RetryPolicy { retries: 3, initial: Duration::from_millis(40), maximum: Duration::from_millis(200) });
    let rows = embedder.embed_texts(&["retry this input".into()]).unwrap();
    assert_eq!(rows[0][0], 0.6);
    let requests = server.join().unwrap();
    assert_eq!(requests[0].1, requests[1].1);
    assert_eq!(requests[1].1, requests[2].1);
    assert!(requests[1].0.duration_since(requests[0].0) >= Duration::from_millis(30));
    assert!(requests[2].0.duration_since(requests[1].0) >= Duration::from_millis(60));
    let events = events.lock().unwrap();
    assert_eq!(events.iter().map(|event| event.active).collect::<Vec<_>>(), [1, 0, 1, 0, 1, 0]);
    assert_eq!(events.last().unwrap().completed_inputs, 1);
}

#[test]
fn retry_after_is_honored_and_retries_are_bounded() {
    let (url, server) = retry_endpoint(vec!["429 Too Many Requests\r\nRetry-After: 1", "200 OK"]);
    let mut embedder = HttpEmbedder::new(url, "fixture".into(), false);
    embedder.retry = Some(RetryPolicy { retries: 2, initial: Duration::from_millis(5), maximum: Duration::from_millis(20) });
    assert!(embedder.embed_texts(&["one".into()]).is_ok());
    let requests = server.join().unwrap();
    assert!(requests[1].0.duration_since(requests[0].0) >= Duration::from_secs(1));

    let (url, server) = retry_endpoint(vec!["503 Service Unavailable", "503 Service Unavailable", "503 Service Unavailable"]);
    let mut embedder = HttpEmbedder::new(url, "fixture".into(), false);
    embedder.retry = Some(RetryPolicy { retries: 2, initial: Duration::from_millis(5), maximum: Duration::from_millis(20) });
    let error = embedder.embed_texts(&["one".into()]).unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(server.join().unwrap().len(), 3);
}
