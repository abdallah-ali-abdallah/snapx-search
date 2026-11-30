//! Search and foreground scheduling, invalidation, and request intake.
use super::*;

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) queue: VecDeque<Value>,
    pub(super) foreground: VecDeque<Value>,
    pub(super) decisions: VecDeque<decision_async::Completion>,
    pub(super) pending_decisions: usize,
    pub(super) epoch: u64,
    pub(super) scope_epoch: u64,
    pub(super) search_key: Option<Value>,
    pub(super) cancel: Option<Arc<AtomicBool>>,
    pub(super) preview_generation: Option<u64>,
    pub(super) geo_assist: Option<Arc<geo_assist::Executor>>,
    pub(super) geo_query: Option<String>,
    pub(super) closed: bool,
    pub(super) confirmations: Confirmations,
}

pub(super) type Shared = Arc<(Mutex<Inbox>, Condvar)>;

pub(super) enum Work {
    Request(Value),
    Decision(decision_async::Completion),
}

pub(super) fn read_requests(inbox: Shared) {
    let (lock, condition) = &*inbox;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !request.is_object() {
            continue;
        }
        let quit = request["op"] == "quit";
        let mut state = lock.lock().unwrap();
        if !observe(&mut state, &request) {
            continue;
        }
        if shared_state(&request) {
            state.foreground.push_back(request.clone());
            state.queue.push_back(request);
        } else if foreground_request(&request) {
            state.foreground.push_back(request);
        } else {
            state.queue.push_back(request);
        }
        condition.notify_all();
        if quit {
            break;
        }
    }
    lock.lock().unwrap().closed = true;
    condition.notify_all();
}

#[cfg(test)]
pub(super) fn enqueue(state: &mut Inbox, request: Value) {
    if observe(state, &request) {
        state.queue.push_back(request);
    }
}

pub(super) fn shared_state(request: &Value) -> bool {
    matches!(request["op"].as_str(), Some("configure" | "reload"))
}

pub(super) fn foreground_request(request: &Value) -> bool {
    match request["op"].as_str() {
        Some("capabilities" | "extensions" | "roots" | "text") => true,
        Some("geo_photos") => request["meaning"] != true,
        Some("search") => {
            request["query"]
                .as_str()
                .and_then(snapx::faces::query)
                .is_some()
                || request["mode"] == "metadata"
                || (request["meaning"] == false
                    && request["image"]
                        .as_str()
                        .is_none_or(|path| path.trim().is_empty()))
        }
        _ => false,
    }
}

/// The keyword pass for the same search survives a later semantic pass.
pub(super) fn overtaken(request: &Value, queue: &VecDeque<Value>) -> bool {
    let meaning = |request: &Value| request["meaning"].as_bool().unwrap_or(true);
    request["op"] == "search"
        && queue.iter().any(|newer| {
            newer["op"] == "search"
                && ([
                    "query",
                    "image",
                    "kinds",
                    "extensions",
                    "document_scope",
                    "filters",
                    "mode",
                ]
                .iter()
                .any(|field| newer[*field] != request[*field])
                    || meaning(newer) == meaning(request))
        })
}

pub(super) fn stale_preview(state: &Inbox, request: &Value) -> bool {
    request["op"] == "rank"
        && request["preview_generation"]
            .as_u64()
            .is_some_and(|generation| Some(generation) < state.preview_generation)
}

pub(super) fn observe(state: &mut Inbox, request: &Value) -> bool {
    let op = request["op"].as_str();
    if matches!(op, Some("search" | "geo_photos")) {
        let query = request["query"].as_str().unwrap_or("");
        if state.geo_query.as_deref() != Some(query) {
            if let Some(assistant) = &state.geo_assist {
                assistant.invalidate();
            }
            state.geo_query = Some(query.to_owned());
        }
    } else if matches!(op, Some("configure" | "reload" | "release" | "quit")) {
        if let Some(assistant) = &state.geo_assist {
            assistant.invalidate();
        }
        state.geo_query = None;
    }
    if matches!(op, Some("rank" | "invalidate_preview")) {
        if let Some(generation) = request["preview_generation"].as_u64() {
            state.preview_generation = state.preview_generation.max(Some(generation));
            // Invalidation is a one-way notification so it can take effect while inference is running.
            if op == Some("invalidate_preview") {
                return false;
            }
        }
    }
    if request["op"] == "search" {
        let key = decision_async::key(&request);
        if state.search_key.as_ref() != Some(&key) {
            state.epoch = state.epoch.wrapping_add(1);
            state.search_key = Some(key);
            if let Some(cancel) = state.cancel.take() {
                cancel.store(true, Ordering::Release);
            }
        } else if request["decision_async"] == true && request["meaning"] != false {
            if let Some(cancel) = state.cancel.take() {
                cancel.store(true, Ordering::Release);
            }
        }
    } else if matches!(
        request["op"].as_str(),
        Some("configure" | "reload" | "release" | "quit")
    ) {
        state.scope_epoch = state.scope_epoch.wrapping_add(1);
        if let Some(cancel) = state.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }
    true
}

impl Service {
    /// The next request; while none comes, the encoder is stopped once it's been idle long enough.
    pub(super) fn next(&mut self) -> Option<Work> {
        let inbox = self.inbox.clone();
        let (lock, condition) = &*inbox;
        loop {
            let mut state = lock.lock().unwrap();
            while state.queue.is_empty()
                && state.decisions.is_empty()
                && (!state.closed || state.pending_decisions > 0)
            {
                // The encoder asked for by "prewarm" starts once nothing's waiting, so searches by words never wait
                // for it.
                if self.want_encoder {
                    self.want_encoder = false;
                    drop(state);
                    let _ = self.query_encoder();
                    state = lock.lock().unwrap();
                    continue;
                }
                if self.has_warm_state()
                    && self.last_use.elapsed().as_secs_f64() > self.idle_seconds
                {
                    drop(state);
                    self.release_all();
                    state = lock.lock().unwrap();
                    continue;
                }
                let wait = Duration::from_secs(if self.has_warm_state() { 5 } else { 3600 });
                state = condition.wait_timeout(state, wait).unwrap().0;
            }
            let Some(request) = state.queue.pop_front() else {
                return state.decisions.pop_front().map(Work::Decision);
            };
            if overtaken(&request, &state.queue) || stale_preview(&state, &request) {
                drop(state);
                emit(
                    json!({"id": request.get("id").cloned().unwrap_or(json!(0)), "skipped": true}),
                );
                continue;
            }
            return Some(Work::Request(request));
        }
    }
}
