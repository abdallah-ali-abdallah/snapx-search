//! Reusable launcher services with no GTK dependency.
//!
//! UI adapters supply process logging and consume settings, watch, and activity data.

pub use snapx_config::{embedding as embedding_settings, folder_settings, note_settings, setup, settings_store};
pub use snapx_config::macos_sources;
pub mod decision_runtime;
pub mod decision_settings;
pub mod index_watch;
pub mod index_activity;
pub mod index_supervisor;
pub mod helper_setup;
pub mod model_catalog;
pub mod provisioning;
pub mod setup_scope;
