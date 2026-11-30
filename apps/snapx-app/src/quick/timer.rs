//! Independent monotonic, in-memory timers. Restarting the launcher cancels them.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub enum Command { Start { seconds: u64, name: String }, Status, Cancel { name: String } }

pub fn parse(query: &str) -> Option<Command> {
    let mut words = query.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("timer") { return None; }
    let argument = words.next()?;
    let name = words.collect::<Vec<_>>().join(" ").to_lowercase();
    if name.len() > 64 || name.chars().any(char::is_control) { return None; }
    let name = if name.is_empty() { "default".to_string() } else { name };
    if argument.eq_ignore_ascii_case("status") {
        return (name == "default" && query.split_whitespace().count() == 2).then_some(Command::Status);
    }
    if argument.eq_ignore_ascii_case("cancel") { return Some(Command::Cancel { name }); }
    let number_end = argument.find(|c: char| !c.is_ascii_digit())?;
    let number = argument[..number_end].parse::<u64>().ok()?;
    let unit = argument[number_end..].to_ascii_lowercase();
    let seconds = number.checked_mul(match unit.as_str() { "s" => 1, "m" => 60, "h" => 3600, _ => return None })?;
    (seconds > 0 && seconds <= 7 * 24 * 3600).then_some(Command::Start { seconds, name })
}

#[derive(Default)]
pub struct Timer { entries: BTreeMap<String, (Instant, u64)>, generation: u64 }
impl Timer {
    pub fn start(&mut self, name: &str, seconds: u64, now: Instant) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        if let Some(deadline) = now.checked_add(Duration::from_secs(seconds)) {
            self.entries.insert(name.to_string(), (deadline, self.generation));
        }
        self.generation
    }
    pub fn cancel(&mut self, name: &str) { self.entries.remove(name); }
    pub fn remaining(&self, name: &str, now: Instant) -> Option<Duration> {
        self.entries.get(name).map(|(deadline, _)| deadline.saturating_duration_since(now))
    }
    pub fn all(&self, now: Instant) -> Vec<(String, Duration)> {
        self.entries.iter().map(|(name, (deadline, _))| (name.clone(), deadline.saturating_duration_since(now))).collect()
    }
    pub fn finish(&mut self, name: &str, generation: u64, now: Instant) -> bool {
        if self.entries.get(name).is_some_and(|(deadline, id)| *id == generation && now >= *deadline) {
            self.entries.remove(name); true
        } else { false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parser_and_independent_lifecycle() {
        assert_eq!(parse("timer 5m Tea"), Some(Command::Start { seconds: 300, name: "tea".into() }));
        assert_eq!(parse("timer 2H"), Some(Command::Start { seconds: 7200, name: "default".into() }));
        assert_eq!(parse("timer cancel tea"), Some(Command::Cancel { name: "tea".into() }));
        assert_eq!(parse("timer status"), Some(Command::Status));
        for q in ["timer 0s", "timer 99999999999999999999h", "timer 8d", "timer 169h", "timer status extra"] { assert!(parse(q).is_none(), "{q}"); }
        let now = Instant::now();
        let mut timer = Timer::default();
        let tea = timer.start("tea", 60, now);
        let eggs = timer.start("eggs", 1, now);
        assert_eq!(timer.all(now).len(), 2);
        assert!(timer.finish("eggs", eggs, now + Duration::from_secs(1)));
        assert_eq!(timer.remaining("tea", now), Some(Duration::from_secs(60)));
        let replacement = timer.start("tea", 30, now);
        assert!(!timer.finish("tea", tea, now + Duration::from_secs(60)));
        timer.cancel("tea");
        assert!(!timer.finish("tea", replacement, now + Duration::from_secs(60)));
        assert!(timer.all(now).is_empty());
    }
}
