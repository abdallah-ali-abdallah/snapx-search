//! One asynchronous capability handshake per child; unsupported filters never reach old engines.
use super::*;
use std::time::Instant;
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) enum Capabilities {
    #[default]
    Unknown,
    Waiting {
        id: u64,
        started: Instant,
    },
    Ready {
        filters: bool,
        browse: bool,
        facets: bool,
    },
    Unavailable(String),
}

pub(super) enum Support {
    Ready,
    Waiting,
    Error(String),
}

impl Capabilities {
    #[cfg(test)]
    pub fn support(&self, metadata: bool) -> Support {
        match self {
            Self::Unknown | Self::Waiting { .. } => Support::Waiting,
            Self::Ready {
                filters, browse, ..
            } if *filters && (!metadata || *browse) => Support::Ready,
            Self::Ready { .. } => Support::Error(
                if metadata {
                    "This search engine does not support filtered metadata browsing."
                } else {
                    "This search engine does not support file metadata filters."
                }
                .into(),
            ),
            Self::Unavailable(error) => Support::Error(error.clone()),
        }
    }
    pub fn requirements(&self, filters: bool, browse: bool, facets: bool) -> Support {
        match self {
            Self::Unknown | Self::Waiting { .. } => Support::Waiting,
            Self::Unavailable(error) => Support::Error(error.clone()),
            Self::Ready {
                filters: has_filters,
                browse: has_browse,
                facets: has_facets,
            } => {
                if filters && !has_filters {
                    return Support::Error(
                        "This search engine does not support file metadata filters.".into(),
                    );
                }
                if browse && !has_browse {
                    return Support::Error(
                        "This search engine does not support filtered metadata browsing.".into(),
                    );
                }
                if facets && !has_facets {
                    return Support::Error(
                        "This search engine does not support indexed extension filters.".into(),
                    );
                }
                Support::Ready
            }
        }
    }
    pub fn start(&mut self, id: u64) -> Option<Value> {
        if !matches!(self, Self::Unknown) {
            return None;
        }
        *self = Self::Waiting {
            id,
            started: Instant::now(),
        };
        Some(serde_json::json!({"id":id,"op":"capabilities","protocol":snapx::protocol::PROTOCOL_VERSION}))
    }
    pub fn accept(&mut self, value: &Value) -> bool {
        let Self::Waiting { id, .. } = self else {
            return false;
        };
        if value.get("id").and_then(Value::as_u64) != Some(*id) {
            return false;
        }
        // Missing means an older server; a newer number means the launcher would misread its replies.
        let protocol = value.get("protocol").and_then(Value::as_u64).unwrap_or(1);
        if protocol > snapx::protocol::PROTOCOL_VERSION {
            *self = Self::Unavailable(
                "The search engine uses a newer protocol. Restart Snapx from the same build.".into(),
            );
            return true;
        }
        let features = value.get("features").and_then(Value::as_array);
        if value.get("error").is_some() || features.is_none() {
            *self=Self::Unavailable("The search engine could not confirm metadata filter support. Filters were not sent.".into());
        } else {
            let features = features.unwrap();
            let has = |name: &str| features.iter().any(|value| value.as_str() == Some(name));
            *self = Self::Ready {
                filters: has("metadata_filters_v1"),
                browse: has("metadata_browse_v1"),
                facets: has("indexed_extension_facets_v1"),
            };
        }
        true
    }
    pub fn expire(&mut self, now: Instant) -> bool {
        if matches!(self,Self::Waiting{started,..} if now.saturating_duration_since(*started)>=TIMEOUT)
        {
            *self=Self::Unavailable("The search engine did not confirm metadata filter support in time. Filters were not sent.".into());
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_negotiates_once_and_separates_filter_and_browse_support() {
        let mut caps = Capabilities::default();
        assert!(caps.start(4).is_some());
        assert!(caps.start(5).is_none());
        assert!(!caps.accept(&serde_json::json!({"id":3,"features":["metadata_filters_v1"]})));
        assert!(caps.accept(&serde_json::json!({"id":4,"features":["metadata_filters_v1"]})));
        assert!(matches!(caps.support(false), Support::Ready));
        assert!(matches!(caps.support(true), Support::Error(_)));
        assert!(caps.start(5).is_none());
        let mut new = Capabilities::default();
        new.start(1);
        new.accept(
            &serde_json::json!({"id":1,"features":["metadata_filters_v1","metadata_browse_v1"]}),
        );
        assert!(matches!(new.support(true), Support::Ready));
    }
    #[test]
    fn a_newer_engine_protocol_fails_closed_but_an_older_server_still_negotiates() {
        let mut newer = Capabilities::default();
        newer.start(1);
        assert!(newer.accept(&serde_json::json!({
            "id": 1,
            "protocol": snapx::protocol::PROTOCOL_VERSION + 1,
            "features": ["metadata_filters_v1", "metadata_browse_v1", "indexed_extension_facets_v1"],
        })));
        assert!(matches!(newer.support(true), Support::Error(_)));

        let mut older = Capabilities::default();
        older.start(2);
        assert!(older.accept(&serde_json::json!({
            "id": 2,
            "features": ["metadata_filters_v1", "metadata_browse_v1", "indexed_extension_facets_v1"],
        })));
        assert!(matches!(older.support(true), Support::Ready));
    }

    #[test]
    fn old_malformed_cancelled_and_timed_out_engines_fail_closed() {
        for reply in [
            serde_json::json!({"id":1}),
            serde_json::json!({"id":1,"error":"unknown op"}),
            serde_json::json!({"id":1,"features":[]}),
        ] {
            let mut caps = Capabilities::default();
            caps.start(1);
            assert!(caps.accept(&reply));
            assert!(matches!(caps.support(false), Support::Error(_)));
        }
        let mut caps = Capabilities::default();
        caps.start(7);
        assert!(caps.expire(Instant::now() + TIMEOUT));
        assert!(!caps.accept(&serde_json::json!({"id":7,"features":["metadata_filters_v1"]})));
        assert!(matches!(caps.support(false), Support::Error(_)));
    }
}
