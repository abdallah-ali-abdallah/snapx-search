//! Launcher use cases and action dispatch shared by the CLI and GTK shell.
//!
//! The engine stays below this crate; this crate and its adapters are above it.

pub mod actions;
pub mod location_query;
pub mod mcp_setup;
pub mod quick;

pub use snapx::{embed, folders, geo_location, intent, launcher_runtime, model, notes, rules, search_filters, text};
pub use snapx_config::{mcp as mcp_policy, paths, protocol, settings, settings_store};
pub use snapx_platform_api::platform;
