//! Portable configuration shared by the engine, launcher, CLI and GTK shell.
//!
//! This crate must stay free of GTK, D-Bus, `/proc`, clipboard and process-spawn code.

pub mod cache;
pub mod clipboard;
pub mod embedding;
pub mod folder_settings;
pub mod local_url;
pub mod macos_sources;
pub mod mcp;
pub mod note_settings;
pub mod paths;
pub mod protocol;
pub mod settings;
pub mod settings_store;
pub mod setup;
