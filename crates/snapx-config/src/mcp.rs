//! Per-profile access policy shared by Settings and the stdio server.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Policy {
    pub paused: bool,
    // Changing this on every transition also invalidates calls that span pause and resume.
    revision: Option<String>,
}

impl Policy {
    pub fn load_from(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let value = serde_json::from_slice(&bytes).context("invalid Snapx settings")?;
                Self::from_settings(&value).context("invalid MCP access settings")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).context("could not read MCP access settings"),
        }
    }

    fn from_settings(value: &Value) -> Result<Self> {
        let object = value
            .as_object()
            .context("settings must be a JSON object")?;
        let policy = object.get("mcp").map(Self::deserialize).transpose()?;
        Ok(policy.unwrap_or_default())
    }

    pub fn set_paused(path: &Path, paused: bool) -> Result<Self> {
        super::settings_store::update_nested_with(
            path,
            &["mcp"],
            |current| {
                let policy = Self::from_settings(current)?;
                Ok((policy.paused != paused).then(|| {
                    json!({"mcp": {"paused": paused, "revision": Uuid::new_v4().to_string()}})
                        .as_object()
                        .expect("policy patch is an object")
                        .clone()
                }))
            },
            |updated| Self::from_settings(updated).map_err(Into::into),
        )
        .map_err(|error| anyhow!("could not save MCP access: {error}"))
    }
}
