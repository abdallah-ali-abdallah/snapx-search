//! Bounded, session-local passage identities. Eviction never reuses an issued number.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const CAPACITY: usize = 4096;
const IDLE: Duration = Duration::from_secs(30 * 60);
type Passage = (i64, String, bool);

pub(super) struct Handles {
    entries: HashMap<i64, (Passage, Instant)>,
    reverse: HashMap<Passage, i64>,
    next: i64,
}
impl Handles {
    pub fn new(last: i64) -> Self {
        Self {
            entries: HashMap::new(),
            reverse: HashMap::new(),
            next: last,
        }
    }
    pub fn last_handle(&self) -> i64 {
        self.next
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.reverse.clear();
    }
    fn remove(&mut self, handle: i64) {
        if let Some((passage, _)) = self.entries.remove(&handle) {
            self.reverse.remove(&passage);
        }
    }
    fn expire(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, (_, used))| now.saturating_duration_since(*used) >= IDLE)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.remove(id);
        }
    }
    pub fn issue(&mut self, segment: i64, path: &str, code: bool) -> i64 {
        self.issue_at((segment, path.into(), code), Instant::now())
    }
    fn issue_at(&mut self, passage: Passage, now: Instant) -> i64 {
        if let Some(id) = self.reverse.get(&passage).copied() {
            if let Some((_, used)) = self.entries.get_mut(&id) {
                if now.saturating_duration_since(*used) < IDLE {
                    *used = now;
                    return id;
                }
            }
            self.remove(id);
        }
        if self.entries.len() >= CAPACITY {
            self.expire(now);
            if self.entries.len() >= CAPACITY {
                if let Some(id) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (_, used))| *used)
                    .map(|(id, _)| *id)
                {
                    self.remove(id);
                }
            }
        }
        self.next = self
            .next
            .checked_add(1)
            .expect("passage handle space exhausted");
        self.reverse.insert(passage.clone(), self.next);
        self.entries.insert(self.next, (passage, now));
        self.next
    }
    pub fn get(&mut self, id: i64) -> Option<Passage> {
        self.get_at(id, Instant::now())
    }
    fn get_at(&mut self, id: i64, now: Instant) -> Option<Passage> {
        let (passage, used) = self.entries.get_mut(&id)?;
        if now.saturating_duration_since(*used) >= IDLE {
            self.remove(id);
            return None;
        }
        *used = now;
        Some(passage.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeats_reuse_handles_and_eviction_never_retargets_old_ids() {
        let mut handles = Handles::new(100);
        let now = Instant::now();
        let first = handles.issue_at((1, "/a".into(), false), now);
        for _ in 0..50_000 {
            assert_eq!(handles.issue_at((1, "/a".into(), false), now), first);
        }
        assert_eq!(handles.entries.len(), 1);
        for i in 2..=CAPACITY as i64 + 1 {
            handles.issue_at((i, format!("/{i}"), false), now + Duration::from_secs(1));
        }
        assert_eq!(handles.entries.len(), CAPACITY);
        assert!(handles
            .get_at(first, now + Duration::from_secs(2))
            .is_none());
        let renewed = handles.issue_at((1, "/a".into(), false), now + Duration::from_secs(3));
        assert!(renewed > first);
        handles.clear();
        assert!(handles.get(renewed).is_none());
        assert!(handles.issue(1, "/a", false) > renewed);
    }
    #[test]
    fn reading_renews_idle_expiry_and_code_indices_are_distinct() {
        let mut handles = Handles::new(0);
        let now = Instant::now();
        let id = handles.issue_at((7, "/a".into(), false), now);
        let code = handles.issue_at((7, "/a".into(), true), now);
        assert_ne!(id, code);
        assert!(handles.get_at(id, now + IDLE / 2).is_some());
        assert!(handles.get_at(id, now + IDLE).is_some());
        assert!(handles.get_at(code, now + IDLE).is_none());
        assert!(handles.get_at(id, now + IDLE * 2).is_none());
    }
}
