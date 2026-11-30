//! Versioned metadata constraints shared by the engine, desktop, CLI and MCP.
mod normalize;
pub use normalize::{default_timezone, normalize_datetime, parse_bytes};

use chrono::DateTime;
use serde::{Deserialize, Deserializer, Serialize};

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterSpec {
    pub version: u32,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub folders: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified: Option<DateRange>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub size: Option<SizeRange>,
}
impl Default for FilterSpec {
    fn default() -> Self {
        Self {
            version: 1,
            folders: None,
            modified: None,
            size: None,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DateRange {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub from: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub before: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizeRange {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub min_bytes: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_bytes: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct ValidatedFilters {
    pub folders: Option<Vec<String>>,
    pub modified_from: Option<f64>,
    pub modified_before: Option<f64>,
    pub min_bytes: Option<i64>,
    pub max_bytes: Option<i64>,
}
impl FilterSpec {
    pub fn has_constraints(&self) -> bool {
        self.folders.is_some()
            || self
                .modified
                .as_ref()
                .is_some_and(|r| r.from.is_some() || r.before.is_some())
            || self
                .size
                .as_ref()
                .is_some_and(|r| r.min_bytes.is_some() || r.max_bytes.is_some())
    }
    pub fn validate(&self) -> Result<ValidatedFilters, String> {
        if self.version != 1 {
            return Err(format!(
                "unsupported metadata filter version {}",
                self.version
            ));
        }
        let folders = self
            .folders
            .as_ref()
            .map(|folders| -> Result<Vec<String>, String> {
                if folders.len() > 256 {
                    return Err("at most 256 filter folders are supported".into());
                }
                let mut out = Vec::new();
                for folder in folders {
                    if folder.trim().is_empty() || folder.len() > 4096 || folder.contains('\0') {
                        return Err(
                            "filter folders must be nonempty paths of at most 4096 bytes".into(),
                        );
                    }
                    let path = crate::paths::standardize(&crate::paths::expand(folder));
                    let path = crate::folders::real_path(&path.to_string_lossy());
                    if !out.contains(&path) {
                        out.push(path);
                    }
                }
                Ok(out)
            })
            .transpose()?;
        let date = |value: Option<&String>| -> Result<Option<f64>, String> {
            value
                .map(|s| {
                    if s.len() > 128 {
                        return Err("date values must be at most 128 bytes".into());
                    }
                    DateTime::parse_from_rfc3339(s)
                        .map(|d| d.timestamp() as f64 + f64::from(d.timestamp_subsec_nanos()) / 1e9)
                        .map_err(|_| "wire dates must be RFC3339 with an explicit offset".into())
                })
                .transpose()
        };
        let modified_from = date(self.modified.as_ref().and_then(|r| r.from.as_ref()))?;
        let modified_before = date(self.modified.as_ref().and_then(|r| r.before.as_ref()))?;
        if modified_from
            .zip(modified_before)
            .is_some_and(|(a, b)| a >= b)
        {
            return Err("modified from must precede before".into());
        }
        let size = |v: Option<u64>| {
            v.map(|n| {
                i64::try_from(n).map_err(|_| "size exceeds SQLite's signed byte range".to_string())
            })
            .transpose()
        };
        let min_bytes = size(self.size.as_ref().and_then(|r| r.min_bytes))?;
        let max_bytes = size(self.size.as_ref().and_then(|r| r.max_bytes))?;
        if min_bytes.zip(max_bytes).is_some_and(|(a, b)| a > b) {
            return Err("minimum size exceeds maximum size".into());
        }
        Ok(ValidatedFilters {
            folders,
            modified_from,
            modified_before,
            min_bytes,
            max_bytes,
        })
    }
}
impl ValidatedFilters {
    pub fn matches(&self, path: &str, size: i64, modified: f64) -> bool {
        self.folders
            .as_ref()
            .is_none_or(|folders| {
                // Filter folders are canonicalized by `validate`; the index may hold the
                // user's `/var/...` spelling on macOS, so compare through the real path.
                let real = crate::folders::real_path(path);
                crate::folders::is_searched(&real, folders, &[])
            })
            && self.min_bytes.is_none_or(|n| size >= n)
            && self.max_bytes.is_none_or(|n| size <= n)
            && self.modified_from.is_none_or(|t| modified >= t)
            && self.modified_before.is_none_or(|t| modified < t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn strict_new_wire_and_explicit_empty_folder_constraint() {
        for value in [
            json!(null),
            json!({}),
            json!({"version":2}),
            json!({"version":1,"folders":null}),
            json!({"version":1,"size":{"min_bytes":null}}),
            json!({"version":1,"typo":1}),
        ] {
            assert!(serde_json::from_value::<FilterSpec>(value)
                .and_then(|v| v.validate().map_err(serde::de::Error::custom))
                .is_err());
        }
        let empty = FilterSpec {
            folders: Some(vec![]),
            ..Default::default()
        };
        assert!(empty.has_constraints());
        assert!(!empty.validate().unwrap().matches("/Work/x", 1, 0.));
        assert!(FilterSpec::default()
            .validate()
            .unwrap()
            .matches("/Work/x", 1, 0.));
    }
    #[test]
    fn families_intersect_and_boundaries_are_exact() {
        let f = FilterSpec {
            folders: Some(vec!["/Work".into(), "/Other".into()]),
            modified: Some(DateRange {
                from: Some("2026-01-01T00:00:00Z".into()),
                before: Some("2026-01-02T00:00:00Z".into()),
            }),
            size: Some(SizeRange {
                min_bytes: Some(10),
                max_bytes: Some(20),
            }),
            ..Default::default()
        }
        .validate()
        .unwrap();
        let t = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .timestamp() as f64;
        assert!(f.matches("/Work/x", 10, t));
        assert!(f.matches("/Other/y", 20, t + 1.));
        assert!(!f.matches("/Workshop/x", 15, t));
        assert!(!f.matches("/Work/x", 9, t));
        assert!(!f.matches("/Work/x", 21, t));
        assert!(!f.matches("/Work/x", 10, t + 86400.));
    }
    #[test]
    fn invalid_ranges_and_overflow_fail_closed() {
        let mut f = FilterSpec {
            size: Some(SizeRange {
                min_bytes: Some(2),
                max_bytes: Some(1),
            }),
            ..Default::default()
        };
        assert!(f.validate().is_err());
        f.size.as_mut().unwrap().max_bytes = Some(u64::MAX);
        assert!(f.validate().is_err());
        f.size = None;
        f.modified = Some(DateRange {
            from: Some("2026-01-01".into()),
            before: None,
        });
        assert!(f.validate().is_err());
        f.modified = Some(DateRange {
            from: Some("2026-01-02T00:00:00Z".into()),
            before: Some("2026-01-01T00:00:00Z".into()),
        });
        assert!(f.validate().is_err());
    }
}

/// The same explicit versioned object accepted by the JSON-lines host and MCP tool.
pub fn json_schema() -> serde_json::Value {
    serde_json::json!({"type":"object","required":["version"],"additionalProperties":false,"properties":{
        "version":{"type":"integer","const":1},
        "folders":{"type":"array","maxItems":256,"items":{"type":"string","minLength":1},"description":"OR of folder subtrees; empty array matches no files. Always intersects configured scope."},
        "modified":{"type":"object","additionalProperties":false,"properties":{
            "from":{"type":"string","format":"date-time","description":"Inclusive RFC3339 instant with offset."},
            "before":{"type":"string","format":"date-time","description":"Exclusive RFC3339 instant with offset."}}},
        "size":{"type":"object","additionalProperties":false,"properties":{
            "min_bytes":{"type":"integer","minimum":0,"maximum":i64::MAX},
            "max_bytes":{"type":"integer","minimum":0,"maximum":i64::MAX}}}
    }})
}
