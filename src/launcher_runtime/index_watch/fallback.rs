//! Bounded periodic rescans for platforms without an event stream yet.
use super::FALLBACK;
use std::{io, path::PathBuf, time::Instant};

/// Rescan-only watcher: it has no event stream, so every root is incomplete
/// and the supervisor is asked for a bounded rescan every 300 seconds.
pub struct Watcher {
    fallback_at: Instant,
}
impl Watcher {
    pub fn new(_roots: Vec<PathBuf>, _excluded: Vec<PathBuf>, now: Instant) -> io::Result<Self> {
        Ok(Self { fallback_at: now + FALLBACK })
    }
    /// Returns true once per fallback interval, never more often.
    pub fn poll(&mut self, now: Instant) -> io::Result<bool> {
        if now < self.fallback_at { return Ok(false); }
        self.fallback_at = now + FALLBACK;
        Ok(true)
    }
    /// There is no event stream yet, so paths always need periodic rescans.
    pub fn incomplete(&self) -> bool { true }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rescans_only_at_the_fallback_interval() {
        let now = Instant::now();
        let mut watcher = Watcher::new(vec![PathBuf::from("/")], vec![], now).unwrap();
        assert!(watcher.incomplete());
        assert!(!watcher.poll(now).unwrap());
        assert!(!watcher.poll(now + (FALLBACK - Duration::from_millis(1))).unwrap());
        assert!(watcher.poll(now + FALLBACK).unwrap());
        assert!(!watcher.poll(now + FALLBACK + Duration::from_secs(1)).unwrap());
        assert!(watcher.poll(now + 2 * FALLBACK).unwrap());
    }
}
