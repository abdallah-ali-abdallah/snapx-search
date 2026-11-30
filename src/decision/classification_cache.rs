//! Bounded RAM cache for the single compact query classification only.
//! No evidence, hit selection, parsed calendar bounds or rewritten query is cached.
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const MAX_ENTRIES: usize = 128;
pub const TTL: Duration = Duration::from_secs(300);
pub const MAX_ENTRY_BYTES: usize = 16 * 1024;

#[derive(Clone, Serialize)]
pub struct Identity {
    pub endpoint: String,
    pub model: String,
    pub protocol: String,
    pub credential_reference_id: String,
    pub threshold: f64,
    pub schema_version: u64,
    pub policy: String,
}
impl Identity {
    pub fn for_config(config: &super::Config, schema_version: u64) -> Result<Self> {
        // Use the same authoritative transport as the actual call. Serialized
        // settings never inherit legacy protocol/auth/privacy policy overlays.
        let transport = super::transport(config)?;
        let credential =
            if let Some(super::backend::Credential::Environment(name)) = &transport.credential {
                // Ref identity plus a digest prevents stale reuse after key rotation.
                let digest = std::env::var(name)
                    .ok()
                    .map(|s| format!("{:x}", Sha256::digest(s.as_bytes())))
                    .unwrap_or_default();
                format!("env:{name}:{digest}")
            } else if let Some(super::backend::Credential::KeyFile(path)) = &transport.credential {
                let stamp = std::fs::metadata(path)
                    .ok()
                    .map(|m| format!("{}:{:?}", m.len(), m.modified().ok()))
                    .unwrap_or_default();
                format!("file:{}:{stamp}", path.display())
            } else {
                "none".into()
            };
        let flags = format!(
            "remote={};chat={};header={:?};bearer={}",
            transport.allow_remote_https,
            transport.allow_chat_fallback,
            transport.auth_header,
            transport.bearer
        );
        Ok(Self {
            endpoint: transport.url,
            model: transport.model,
            protocol: transport.protocol.to_string(),
            credential_reference_id: format!("{credential};{flags}"),
            threshold: config.threshold,
            schema_version,
            policy: config.strategy.clone(),
        })
    }
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Key([u8; 32]);
pub fn key(identity: &Identity, state: &Value, questions: &Value) -> Result<Key> {
    if !identity.threshold.is_finite() || !(0.0..=1.0).contains(&identity.threshold) {
        bail!("invalid classification cache threshold");
    }
    Ok(Key(Sha256::digest(serde_json::to_vec(&(
        identity, state, questions,
    ))?)
    .into()))
}

#[derive(Clone)]
struct Entry {
    body: Value,
    metadata: Value,
    created: Instant,
    used: u64,
}
struct Cache {
    entries: HashMap<Key, Entry>,
    capacity: usize,
    sequence: u64,
}
impl Cache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity: capacity.min(MAX_ENTRIES),
            sequence: 0,
        }
    }
    fn get(&mut self, key: &Key, now: Instant) -> Option<Entry> {
        self.entries
            .retain(|_, v| now.saturating_duration_since(v.created) < TTL);
        self.sequence = self.sequence.saturating_add(1);
        self.entries.get_mut(key).map(|v| {
            v.used = self.sequence;
            v.clone()
        })
    }
    fn put(&mut self, key: Key, body: Value, metadata: Value, now: Instant) -> bool {
        if self.capacity == 0
            || serde_json::to_vec(&(&body, &metadata))
                .map(|s| s.len() > MAX_ENTRY_BYTES)
                .unwrap_or(true)
        {
            return false;
        }
        self.entries
            .retain(|_, v| now.saturating_duration_since(v.created) < TTL);
        if !self.entries.contains_key(&key) && self.entries.len() >= self.capacity {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.used)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&oldest);
            }
        }
        self.sequence = self.sequence.saturating_add(1);
        self.entries.insert(
            key,
            Entry {
                body,
                metadata,
                created: now,
                used: self.sequence,
            },
        );
        true
    }
}
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
fn eligible(state: &Value, questions: &Value) -> bool {
    state.as_str().is_some_and(|s| s.chars().count() <= 4096)
        && questions
            .as_object()
            .is_some_and(|q| q.len() == 1 && q.contains_key("route"))
        && questions["route"]["type"] == "choice"
        && questions["route"]["criteria"].is_object()
}
fn valid_answer(body: &Value, questions: &Value) -> bool {
    let a = &body["answers"]["route"];
    let Some(label) = a["choice"].as_str() else {
        return false;
    };
    if !questions["route"]["criteria"]
        .as_object()
        .is_some_and(|q| q.contains_key(label))
    {
        return false;
    }
    if let Some(c) = a.get("confidence") {
        return c
            .as_f64()
            .is_some_and(|n| n.is_finite() && (0.0..=1.0).contains(&n));
    }
    body.pointer("/_snapx_transport/structured_chat") == Some(&Value::Bool(true))
        && body.pointer("/_snapx_transport/native_probabilities") == Some(&Value::Bool(false))
}
fn metadata(trace: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in [
        "protocol",
        "native_probabilities",
        "confidence_policy",
        "response_model",
    ] {
        if let Some(v) = trace.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    Value::Object(out)
}

/// The callback is the ordinary transport call; it runs outside the cache lock.
/// Cancellation is checked again immediately before a cached result is applied.
pub fn cached_call<F, C>(
    identity: &Identity,
    state: Value,
    questions: Value,
    is_cancelled: C,
    callback: F,
) -> Result<(Value, Value)>
where
    F: FnOnce(Value, Value) -> Result<(Value, Value)>,
    C: Fn() -> bool,
{
    if is_cancelled() {
        bail!("decision classification cancelled");
    }
    let enabled = !std::env::var("SNAPX_DECISION_CLASSIFICATION_CACHE")
        .ok()
        .is_some_and(|s| matches!(s.as_str(), "0" | "false" | "off"));
    if !enabled || !eligible(&state, &questions) {
        let (body, mut trace) = callback(state, questions)?;
        trace["cache_hit"] = json!(false);
        trace["classification_cache_enabled"] = json!(enabled);
        return Ok((body, trace));
    }
    let key = key(identity, &state, &questions)?;
    let start = Instant::now();
    let cache = CACHE.get_or_init(|| Mutex::new(Cache::new(MAX_ENTRIES)));
    let hit = cache
        .lock()
        .map_err(|_| anyhow!("classification cache unavailable"))?
        .get(&key, Instant::now());
    if let Some(entry) = hit {
        if is_cancelled() {
            bail!("decision classification cancelled");
        }
        let mut trace = entry.metadata;
        trace["cache_hit"] = json!(true);
        trace["request_count"] = json!(0);
        trace["client_ms"] = json!(0.0);
        trace["usage"] = Value::Null;
        trace["classification_cache_lookup_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
        trace["classification_cache_ttl_seconds"] = json!(TTL.as_secs());
        return Ok((entry.body, trace));
    }
    let questions_copy = questions.clone();
    let (body, mut trace) = callback(state, questions)?;
    if is_cancelled() {
        bail!("decision classification cancelled");
    }
    if valid_answer(&body, &questions_copy) {
        cache
            .lock()
            .map_err(|_| anyhow!("classification cache unavailable"))?
            .put(key, body.clone(), metadata(&trace), Instant::now());
    }
    trace["cache_hit"] = json!(false);
    trace["classification_cache_enabled"] = json!(true);
    Ok((body, trace))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity() -> Identity {
        Identity {
            endpoint: "http://127.0.0.1:1".into(),
            model: uuid::Uuid::new_v4().to_string(),
            protocol: "systemone_typed".into(),
            credential_reference_id: "none".into(),
            threshold: 0.7,
            schema_version: 1,
            policy: "compact".into(),
        }
    }
    fn questions() -> Value {
        json!({"route":{"type":"choice","instructions":"pick","criteria":{"a":"a","b":"b"}}})
    }
    #[test]
    fn identity_includes_threshold_model_protocol_credential_and_schema() {
        let i = identity();
        let state = json!("same query");
        let q = questions();
        let first = key(&i, &state, &q).unwrap();
        let mut changed = i.clone();
        changed.threshold = 0.6;
        assert_ne!(first, key(&changed, &state, &q).unwrap());
        changed = i.clone();
        changed.model = "other".into();
        assert_ne!(first, key(&changed, &state, &q).unwrap());
        changed = i.clone();
        changed.protocol = "chat_structured_fallback".into();
        assert_ne!(first, key(&changed, &state, &q).unwrap());
        changed = i.clone();
        changed.credential_reference_id = "env:OTHER".into();
        assert_ne!(first, key(&changed, &state, &q).unwrap());
        changed = i.clone();
        changed.schema_version = 2;
        assert_ne!(first, key(&changed, &state, &q).unwrap());
        let mut changed_q = q.clone();
        changed_q["route"]["instructions"] = json!("new schema");
        assert_ne!(first, key(&i, &state, &changed_q).unwrap());
    }
    #[test]
    fn lru_ttl_capacity_and_byte_bounds_are_enforced_without_sleeps() {
        let now = Instant::now();
        let i = identity();
        let q = questions();
        let a = key(&i, &json!("a"), &q).unwrap();
        let b = key(&i, &json!("b"), &q).unwrap();
        let c = key(&i, &json!("c"), &q).unwrap();
        let mut cache = Cache::new(2);
        assert!(cache.put(a, json!({}), json!({}), now));
        assert!(cache.put(b, json!({}), json!({}), now));
        assert!(cache.get(&a, now).is_some());
        cache.put(c, json!({}), json!({}), now);
        assert!(cache.get(&b, now).is_none());
        assert_eq!(cache.entries.len(), 2);
        assert!(!cache.put(b, json!("x".repeat(MAX_ENTRY_BYTES)), json!({}), now));
        assert!(cache.get(&a, now + TTL).is_none());
        assert!(cache.entries.is_empty());
        let mut capped = Cache::new(1000);
        for n in 0..200 {
            capped.put(key(&i, &json!(n), &q).unwrap(), json!({}), json!({}), now);
        }
        assert_eq!(capped.entries.len(), MAX_ENTRIES);
    }
    #[test]
    fn cache_hit_has_zero_inference_usage_and_cancel_prevents_application() {
        let i = identity();
        let state = json!("same");
        let q = questions();
        let body = json!({"answers":{"route":{"choice":"a","confidence":0.8}},"_snapx_transport":{"native_probabilities":true}});
        let (first,trace)=cached_call(&i,state.clone(),q.clone(),||false,|_,_|Ok((body.clone(),json!({"request_count":1,"usage":{"input_tokens":20},"protocol":"systemone_typed"})))).unwrap();
        assert_eq!(trace["cache_hit"], false);
        let (second, trace) = cached_call(
            &i,
            state.clone(),
            q.clone(),
            || false,
            |_, _| panic!("cache hit must not call transport"),
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(trace["request_count"], 0);
        assert!(trace["usage"].is_null());
        assert_eq!(trace["cache_hit"], true);
        let checks = std::cell::Cell::new(0);
        assert!(cached_call(
            &i,
            state,
            q,
            || {
                checks.set(checks.get() + 1);
                checks.get() > 1
            },
            |_, _| panic!("cancelled cache must not call transport")
        )
        .is_err());
    }
    #[test]
    fn evidence_and_selector_questions_are_never_cache_eligible() {
        assert!(!eligible(
            &json!({"candidates":[{"excerpt":"evidence"}]}),
            &questions()
        ));
        assert!(!eligible(
            &json!("query"),
            &json!({"selection":{"type":"choice","criteria":{"c0":"candidate","none":"none"}}})
        ));
    }
}
