//! Requests shared by the desktop and MCP clients of `snapx serve`.
//!
//! The wire types live in the `snapx-ipc` workspace crate. This module keeps the engine-side configuration
//! projection that knows about Snapx's note sources. The server deliberately continues to accept JSON values
//! at its ingress, including older clients' omitted fields and mixed arrays; `SearchScope::from_request`
//! normalizes those values.

pub use snapx_ipc::{
    capabilities, string_values, Hello, SearchRequest, SearchScope, PROTOCOL_VERSION,
};

use serde::Serialize;
use serde_json::{json, Value};

/// An explicit configuration, including an empty scope (which must search nothing).
#[derive(Clone, Debug, Serialize)]
pub struct ConfigureRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
    op: &'static str,
    roots: Vec<String>,
    // Preserve the desktop's existing on-wire values even for malformed settings. The host normalizes them.
    skipped: Value,
    types: Value,
    code_roots: Value,
    code_skipped: Value,
}

impl ConfigureRequest {
    pub fn from_scope(scope: SearchScope) -> Self {
        Self {
            id: None,
            op: "configure",
            roots: scope.roots,
            skipped: json!(scope.skipped),
            types: json!(scope.types),
            code_roots: json!(scope.code_roots),
            code_skipped: json!(scope.code_skipped),
        }
    }

    /// The desktop's tolerant read: retain exclusions as supplied, add enabled note sources, and deduplicate roots.
    pub fn from_settings(id: Value, settings: &Value) -> Self {
        let mut roots = string_values(&settings["roots"]);
        for root in crate::note_settings::search_roots(settings).into_iter().chain(crate::macos_sources::onedrive_roots(settings)) {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        let field = |name: &str| settings.get(name).cloned().unwrap_or_else(|| json!([]));
        Self {
            id: Some(id),
            op: "configure",
            roots,
            skipped: field("excluded_folders"),
            types: field("excluded_types"),
            code_roots: field("code_roots"),
            code_skipped: field("code_excluded"),
        }
    }

    pub fn into_value(self) -> Value {
        serde_json::to_value(self).expect("configuration contains only JSON values")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_keeps_string_ids_and_explicit_empty_scope() {
        let empty = ConfigureRequest::from_settings(json!("config-1"), &json!({})).into_value();
        assert_eq!(
            empty,
            json!({"id":"config-1","op":"configure","roots":[],"skipped":[],"types":[],"code_roots":[],"code_skipped":[]})
        );
        assert_eq!(SearchScope::from_request(&empty), SearchScope::default());
        let no_id = ConfigureRequest::from_scope(SearchScope::default()).into_value();
        assert!(no_id.get("id").is_none());
        let null_id = ConfigureRequest::from_settings(Value::Null, &json!({})).into_value();
        assert!(null_id.get("id").is_some_and(Value::is_null));
    }

    #[test]
    fn configure_deduplicates_notes_but_retains_legacy_field_values() {
        let settings = json!({"roots":["/docs","/vault",3],"excluded_folders":null,"excluded_types":["PDF",3],
            "code_roots":"legacy-invalid","code_excluded":["/code/vendor"],
            "notes":{"obsidian_vaults":["/vault","/other",false],"joplin":{"enabled":true,"database":" /db "}}});
        let value = ConfigureRequest::from_settings(json!(0), &settings).into_value();
        assert_eq!(value["roots"], json!(["/docs","/vault","/other",crate::note_settings::ROOT]));
        assert!(value["skipped"].is_null());
        assert_eq!(value["types"], json!(["PDF",3]));
        assert_eq!(value["code_roots"], "legacy-invalid");
        let normalized = SearchScope::from_request(&value);
        assert_eq!(normalized.types, ["PDF"]);
        assert_eq!(normalized.code_skipped, ["/code/vendor"]);
        assert!(normalized.code_roots.is_empty());
        assert!(normalized.skipped.is_empty());
    }

    #[test]
    fn capabilities_advertise_the_protocol_version_and_keep_old_fields() {
        let caps = capabilities();
        assert_eq!(caps["protocol"], json!(PROTOCOL_VERSION));
        assert_eq!(caps["schema_version"], 1);
        assert!(caps["features"].as_array().is_some_and(|features| features.contains(&json!("metadata_filters_v1"))));
    }

    #[test]
    fn wire_scope_normalization_is_tolerant_and_preserves_order() {
        let scope = SearchScope::from_request(&json!({"roots":["/b",null,"/a","/a"],"skipped":["/tmp"],
            "types":false,"code_roots":["/code"],"future":true}));
        assert_eq!(scope.roots, ["/b","/a","/a"]);
        assert_eq!(scope.skipped, ["/tmp"]);
        assert_eq!(scope.code_roots, ["/code"]);
        assert!(scope.types.is_empty());
        assert!(scope.code_skipped.is_empty());
    }
}
