//! Wire types shared by Snapx's desktop, CLI and MCP clients.
//!
//! The server still accepts JSON values at its ingress so older clients can omit fields or send mixed arrays.
//! These types are the outbound contract and the versioned handshake.
use std::{collections::HashSet, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Bumped when a request or reply shape changes incompatibly. Clients refuse a newer server instead of guessing.
pub const PROTOCOL_VERSION: u64 = 2;

/// `snapx serve` accepts `launcher_execute` with `"mode":"effects"` when this feature is advertised.
pub const LAUNCHER_EFFECTS_FEATURE: &str = "launcher_effects_v1";

/// The launcher can return typed settings actions and the Linux `launch_setting` effect.
pub const DESKTOP_SETTINGS_FEATURE: &str = "desktop_settings_v1";

/// The two additive `launcher_execute` modes. The default stays the v2 engine behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherExecuteMode {
    Engine,
    Effects,
}

impl LauncherExecuteMode {
    pub fn parse(value: Option<&str>) -> Option<Self> {
        match value.unwrap_or("engine") {
            "engine" => Some(Self::Engine),
            "effects" => Some(Self::Effects),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Engine => "engine",
            Self::Effects => "effects",
        }
    }
}

/// `{"id":15,"op":"launcher_confirm","token":"…","accept":true}`.
///
/// The token comes from an `Effect::Confirm` reply. It is opaque, single-use and expires after
/// 60 seconds. `accept` is required; there is no way to mark an action confirmed in the
/// `launcher_execute` payload.
#[derive(Clone, Debug, Serialize)]
pub struct LauncherConfirmRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub op: &'static str,
    pub token: String,
    pub accept: bool,
}

impl LauncherConfirmRequest {
    pub fn new(id: Option<Value>, token: impl Into<String>, accept: bool) -> Self {
        Self {
            id,
            op: "launcher_confirm",
            token: token.into(),
            accept,
        }
    }

    pub fn into_value(self) -> Value {
        serde_json::to_value(self).expect("launcher confirmation contains only JSON values")
    }
}

/// The reply to `launcher_confirm`. `effects` is empty when `accept` is false.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LauncherConfirmReply {
    pub ok: bool,
    pub confirmed: bool,
    #[serde(default)]
    pub effects: Vec<Value>,
}

impl LauncherConfirmReply {
    pub fn approved(effects: Vec<Value>) -> Self {
        Self {
            ok: true,
            confirmed: true,
            effects,
        }
    }

    pub fn rejected() -> Self {
        Self {
            ok: true,
            confirmed: false,
            effects: Vec::new(),
        }
    }
}

/// The versioned handshake. Older replies without `protocol` are treated as protocol 1.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub schema_version: u64,
    pub protocol: u64,
    pub features: Vec<String>,
}

impl Hello {
    pub fn from_value(value: &Value) -> Option<Self> {
        let features = value
            .get("features")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        Some(Self {
            schema_version: value.get("schema_version").and_then(Value::as_u64).unwrap_or(0),
            protocol: value.get("protocol").and_then(Value::as_u64).unwrap_or(1),
            features,
        })
    }

    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|value| value == feature)
    }
}

/// The handshake reply. Extra fields are intentionally backward-compatible with older clients.
pub fn capabilities() -> Value {
    serde_json::to_value(Hello {
        schema_version: 1,
        protocol: PROTOCOL_VERSION,
        features: [
            "metadata_filters_v1",
            "metadata_browse_v1",
            "indexed_extension_facets_v1",
            LAUNCHER_EFFECTS_FEATURE,
            DESKTOP_SETTINGS_FEATURE,
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
    })
    .expect("capabilities contain only JSON values")
}

/// The folders and exclusions a configured search host applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SearchScope {
    pub roots: Vec<String>,
    pub skipped: Vec<String>,
    pub types: Vec<String>,
    pub code_roots: Vec<String>,
    pub code_skipped: Vec<String>,
}

/// Existing JSON-lines clients may omit a list or include non-string items. They have always been ignored.
pub fn string_values(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|values| values.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

impl SearchScope {
    pub fn from_request(request: &Value) -> Self {
        Self {
            roots: string_values(&request["roots"]),
            skipped: string_values(&request["skipped"]),
            types: string_values(&request["types"]),
            code_roots: string_values(&request["code_roots"]),
            code_skipped: string_values(&request["code_skipped"]),
        }
    }
}

/// A search request. Optional filters stay absent when no constraint was selected; an empty list is a constraint.
#[derive(Clone, Debug, Serialize)]
pub struct SearchRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    op: &'static str,
    pub query: String,
    pub meaning: bool,
    /// Desktop scheduling hint; old clients keep their original wire contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_async: Option<bool>,
    pub prefix_last: bool,
    pub limit: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub document_scope: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extension_facets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z_gate: Option<f64>,
    /// The filter tree stays a JSON value here so this crate does not depend on the engine's filter implementation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl SearchRequest {
    pub fn new(query: &str, limit: u64) -> Self {
        Self {
            id: None,
            op: "search",
            query: query.into(),
            meaning: true,
            decision_async: None,
            prefix_last: true,
            limit,
            image: None,
            kinds: None,
            extensions: None,
            document_scope: false,
            extension_facets: false,
            z_gate: None,
            filters: None,
            mode: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn panel(
        id: u64,
        query: &str,
        limit: u64,
        meaning: bool,
        image: Option<&Path>,
        kinds: Option<&[&str]>,
        extensions: Option<&HashSet<String>>,
        document_scope: bool,
    ) -> Self {
        Self {
            id: Some(json!(id)),
            meaning,
            image: image.map(|path| path.to_string_lossy().into_owned()),
            kinds: kinds.map(|items| items.iter().map(|kind| kind.to_string()).collect()),
            extensions: extensions.map(|items| items.iter().cloned().collect()),
            document_scope,
            extension_facets: document_scope,
            ..Self::new(query, limit)
        }
    }

    pub fn into_value(self) -> Value {
        serde_json::to_value(self).expect("search request contains only JSON values")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_round_trips_and_old_replies_default_to_protocol_one() {
        let hello = Hello::from_value(&capabilities()).unwrap();
        assert_eq!(hello.protocol, PROTOCOL_VERSION);
        assert!(hello.supports("metadata_filters_v1"));
        assert!(hello.supports("launcher_effects_v1"));
        let old = Hello::from_value(&json!({"schema_version": 1, "features": ["metadata_filters_v1"]})).unwrap();
        assert_eq!(old.protocol, 1);
        assert_eq!(Hello::from_value(&json!({"schema_version": 1})), None);
    }

    #[test]
    fn launcher_confirmation_and_modes_have_documented_wire_shapes() {
        assert_eq!(
            LauncherConfirmRequest::new(Some(json!(15)), "token", true).into_value(),
            json!({"id":15,"op":"launcher_confirm","token":"token","accept":true})
        );
        assert_eq!(
            serde_json::to_value(LauncherConfirmReply::rejected()).unwrap(),
            json!({"ok":true,"confirmed":false,"effects":[]})
        );
        assert_eq!(
            serde_json::to_value(LauncherConfirmReply::approved(vec![json!({"kind":"system"})]))
                .unwrap(),
            json!({"ok":true,"confirmed":true,"effects":[{"kind":"system"}]})
        );
        assert_eq!(
            LauncherExecuteMode::parse(None),
            Some(LauncherExecuteMode::Engine)
        );
        assert_eq!(
            LauncherExecuteMode::parse(Some("effects")),
            Some(LauncherExecuteMode::Effects)
        );
        assert_eq!(LauncherExecuteMode::parse(Some("v3")), None);
    }

    #[test]
    fn panel_request_keeps_the_existing_wire_contract() {
        let request = SearchRequest::panel(7, "invoice", 30, false, None, None, None, false).into_value();
        assert_eq!(
            request,
            json!({"id":7,"op":"search","query":"invoice","meaning":false,"prefix_last":true,"limit":30})
        );
        let extensions = HashSet::from(["pdf".to_string()]);
        let request = SearchRequest::panel(
            8,
            "",
            30,
            true,
            Some(Path::new("/pictures/receipt.png")),
            Some(&["pdf", "doc"]),
            Some(&extensions),
            true,
        )
        .into_value();
        assert_eq!(
            request,
            json!({"id":8,"op":"search","query":"","meaning":true,"prefix_last":true,"limit":30,
                   "image":"/pictures/receipt.png","kinds":["pdf","doc"],"extensions":["pdf"],
                   "document_scope":true,"extension_facets":true})
        );
    }

    #[test]
    fn empty_filters_and_missing_filters_remain_distinct() {
        let absent = SearchRequest::new("a tree", 8).into_value();
        assert!(absent.get("id").is_none());
        assert!(absent.get("kinds").is_none());
        let empty = HashSet::new();
        let constrained = SearchRequest::panel(1, "a tree", 30, true, None, Some(&[]), Some(&empty), false).into_value();
        assert_eq!(constrained["kinds"], json!([]));
        assert_eq!(constrained["extensions"], json!([]));
    }

    #[test]
    fn mcp_search_can_include_image_and_fallback_gate_without_a_client_id() {
        let mut request = SearchRequest::new("sea", 8);
        request.image = Some("/tmp/photo.png".into());
        request.kinds = Some(vec!["image".into()]);
        request.z_gate = Some(0.0);
        let value = request.into_value();
        assert_eq!(value["image"], "/tmp/photo.png");
        assert_eq!(value["kinds"], json!(["image"]));
        assert_eq!(value["z_gate"], 0.0);
        assert!(value.get("id").is_none());
    }

    #[test]
    fn filters_are_serialized_only_when_present() {
        let mut request = SearchRequest::new("a tree", 8);
        request.filters = Some(json!({"version":1,"folders":["/tmp"]}));
        let value = request.into_value();
        assert_eq!(value["filters"], json!({"version":1,"folders":["/tmp"]}));
        assert!(SearchRequest::new("a tree", 8).into_value().get("filters").is_none());
    }
}
