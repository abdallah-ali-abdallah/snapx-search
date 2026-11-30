//! Filesystem watch adapters for opt-in background indexing.
//!
//! Linux uses bounded inotify tree watches; macOS uses an FSEvents
//! invalidation stream with the same debounce. Other platforms use a bounded
//! periodic rescan.
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Watcher;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::Watcher;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod fallback;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use fallback::Watcher;

/// Upper bound between forced rescans when no event stream is available.
pub(crate) const FALLBACK: Duration = Duration::from_secs(300);

/// Missing power signals fail closed when the corresponding restriction applies.
pub fn power_allowed(index_on_battery: bool, index_on_power_saver: bool, on_battery: Option<bool>, power_saver: Option<bool>) -> bool {
    (index_on_battery || on_battery == Some(false)) && (index_on_power_saver || power_saver == Some(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn power_unknown_fails_closed_when_restricted() {
        assert!(!power_allowed(false, false, None, Some(false)));
        assert!(!power_allowed(true, false, Some(false), Some(true)));
        assert!(power_allowed(false, false, Some(false), Some(false)));
        assert!(power_allowed(true, true, None, None));
    }
}
