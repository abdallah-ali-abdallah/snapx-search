//! Portable desktop/session contracts.
//!
//! This crate stays free of GTK, D-Bus, process spawning and OS file-system probes.

pub mod capabilities;
pub mod effects;
pub mod integration;
pub mod platform;

pub use capabilities::{Availability, CapabilityState, Capabilities, Feature};
pub use integration::{ActionSource, AppSource, IntegrationPlan, IntegrationProbe, SettingsSource};
pub use effects::{
    ClipboardImage, ClipboardPayload, Effect, Location, SystemAction,
    MAX_INLINE_CLIPBOARD_BYTES,
};
