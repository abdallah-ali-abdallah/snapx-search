//! Isolated semantic emoji worker. Its expensive first catalog build cannot stall file search.
use std::io::BufRead;
use serde_json::{json, Value};
use snapx::embed::Embedder;
use snapx_app::quick::emoji_semantic::Engine;
use super::{emit, make_worker_embedder};

pub fn serve() -> i32 {
    snapx::launcher_runtime::embedding_settings::select_search_device();
    let mut encoder: Option<Box<dyn Embedder>> = None;
    let mut engine = Engine::default();
    let source = format!("{}|{}", std::env::var("SNAPX_EMBED_URL").unwrap_or_default(), std::env::var("SNAPX_EMBED_MODEL").unwrap_or_default());
    let cache = snapx::paths::cache().join("emoji-vectors.bin");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() { break; }
        }
    });
    while let Ok(line) = receiver.recv_timeout(std::time::Duration::from_secs(120)) {
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        if request["op"] == "quit" { break; }
        let result = (|| -> anyhow::Result<_> {
            if encoder.is_none() { encoder = Some(make_worker_embedder(true)?); }
            engine.search(request["query"].as_str().unwrap_or(""), encoder.as_mut().unwrap().as_mut(), &source, &cache)
        })();
        match result {
            Ok(rows) => emit(json!({"rows": rows})),
            Err(error) => { encoder = None; emit(json!({"error": error.to_string()})); }
        }
    }
    0
}
