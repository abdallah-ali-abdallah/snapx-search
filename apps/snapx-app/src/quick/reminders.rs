//! Explicit local reminders. Notifications are attempted at most once while Snapx runs.
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use super::events::Event;

const MAX_ENTRIES: usize = 1000;
const MAX_BYTES: u64 = 8192;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reminder {
    pub id: String, pub event_id: String, pub title: String, pub due_utc: DateTime<Utc>,
    #[serde(default)] pub completed: bool,
    #[serde(default)] pub notified: bool,
}
pub fn directory() -> PathBuf { crate::paths::support().join("reminders") }
fn valid_id(id: &str) -> bool { Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id) }
fn filename(id: &str, extension: &str) -> Result<String> {
    if !valid_id(id) { bail!("Invalid reminder identifier"); }
    Ok(format!("{id}.{extension}"))
}
/// Resolve the specified wall time once; ambiguous and skipped times are rejected.
pub fn resolve<Tz: TimeZone>(zone: &Tz, date: &str, time: &str) -> Result<DateTime<Utc>> {
    let text = format!("{date} {time}");
    let local = NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M").context("Use YYYY-MM-DD and HH:MM")?;
    if local.format("%Y-%m-%d %H:%M").to_string() != text { bail!("Use YYYY-MM-DD and HH:MM"); }
    match zone.from_local_datetime(&local) {
        LocalResult::Single(t) => Ok(t.with_timezone(&Utc)),
        LocalResult::Ambiguous(_, _) => bail!("Local time occurs twice during a clock change"),
        LocalResult::None => bail!("Local time does not exist during a clock change"),
    }
}
pub fn create(dir: &Path, event: &Event, time: &str, now: DateTime<Utc>) -> Result<Reminder> {
    let due = resolve(&Local, &event.date, time)?;
    create_at(dir, event, due, now)
}
pub fn create_at(dir: &Path, event: &Event, due: DateTime<Utc>, now: DateTime<Utc>) -> Result<Reminder> {
    if !valid_id(&event.id) || event.title.trim().is_empty() || event.title.len() > 1024 || event.title.chars().any(char::is_control) { bail!("Invalid event"); }
    if due <= now { bail!("Reminder must be in the future"); }
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(dir.join(".reminders.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error().into()); }
    if list(dir)?.iter().any(|r| r.event_id == event.id && r.due_utc == due && !r.completed && !is_done(dir, &r.id)) { bail!("A reminder for this event and time already exists"); }
    let reminder = Reminder { id: Uuid::new_v4().to_string(), event_id: event.id.clone(), title: event.title.clone(), due_utc: due, completed: false, notified: false };
    let data = serde_json::to_vec(&reminder)?;
    let temp = dir.join(format!(".tmp-{}", Uuid::new_v4()));
    let target = dir.join(filename(&reminder.id, "json")?);
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&temp)?;
    let result = file.write_all(&data).and_then(|_| file.sync_all()).and_then(|_| fs::hard_link(&temp, target));
    let _ = fs::remove_file(temp);
    result?;
    Ok(reminder)
}
fn marker(dir: &Path, id: &str, extension: &str) -> Result<bool> {
    let path = dir.join(filename(id, extension)?);
    match OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path) {
        Ok(file) => { file.sync_all()?; Ok(true) },
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub fn complete(dir: &Path, id: &str) -> Result<()> {
    let reminders = list(dir)?;
    if !reminders.iter().any(|r| r.id == id) { bail!("Reminder no longer exists"); }
    marker(dir, id, "done")?; Ok(())
}
pub fn is_done(dir: &Path, id: &str) -> bool { filename(id, "done").ok().is_some_and(|name| fs::symlink_metadata(dir.join(name)).is_ok()) }
pub fn list(dir: &Path) -> Result<Vec<Reminder>> {
    let entries = match fs::read_dir(dir) { Ok(x) => x, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]), Err(e) => return Err(e.into()) };
    let mut result = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= MAX_ENTRIES * 4 { bail!("Too many reminder files"); }
        let entry = entry?; let name = entry.file_name(); let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_suffix(".json") else { continue };
        if !valid_id(id) { continue; }
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(entry.path())?;
        if !file.metadata()?.is_file() { bail!("Reminder is not a regular file"); }
        let mut bytes = Vec::new(); file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES { bail!("Reminder too large"); }
        let reminder: Reminder = serde_json::from_slice(&bytes)?;
        if reminder.id != id || !valid_id(&reminder.event_id) || reminder.title.trim().is_empty() || reminder.title.len() > 1024 || reminder.title.chars().any(char::is_control) { bail!("Invalid reminder record"); }
        result.push(reminder);
        if result.len() > MAX_ENTRIES { bail!("Too many reminders"); }
    }
    result.sort_by(|a,b| a.due_utc.cmp(&b.due_utc).then_with(|| a.id.cmp(&b.id)));
    Ok(result)
}
/// Build a single self-contained restored record so no notification can race state restoration.
pub fn restore_record(data: &[u8], expected_id: &str, done: bool, notified: bool, now: DateTime<Utc>) -> Result<Vec<u8>> {
    let mut record: Reminder = serde_json::from_slice(data)?;
    if record.id != expected_id || !valid_id(&record.id) || !valid_id(&record.event_id)
        || record.title.trim().is_empty() || record.title.len() > 1024 || record.title.chars().any(char::is_control) {
        bail!("Invalid reminder record");
    }
    record.completed |= done;
    record.notified |= notified || record.due_utc <= now;
    Ok(serde_json::to_vec(&record)?)
}

/// Scheduler owns its startup boundary; older reminders are listed as missed, never emitted on startup.
pub struct Scheduler { started: DateTime<Utc>, seen: HashSet<String> }
impl Scheduler {
    pub fn new(now: DateTime<Utc>) -> Self { Self { started: now, seen: HashSet::new() } }
    /// Claims before calling notify. Failure/crash can lose a notification, but never replays it.
    pub fn poll(&mut self, dir: &Path, now: DateTime<Utc>, mut notify: impl FnMut(&Reminder) -> Result<()>) -> Result<()> {
        for item in list(dir)? {
            if item.due_utc <= self.started || item.due_utc > now || item.completed || item.notified || is_done(dir, &item.id) || self.seen.contains(&item.id) { continue; }
            self.seen.insert(item.id.clone());
            // Skip stale reminders after sleep or a paused process; no notification flood.
            if now.signed_duration_since(item.due_utc).num_seconds() > 60 { continue; }
            if marker(dir, &item.id, "notified")? { notify(&item)?; }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    #[test]
    fn rejects_dst_gaps_and_ambiguities() {
        let zone = chrono_tz::America::New_York;
        assert!(resolve(&zone, "2026-03-08", "02:30").is_err());
        assert!(resolve(&zone, "2026-11-01", "01:30").is_err());
        assert!(resolve(&zone, "2026-07-01", "12:00").is_ok());
    }
    #[test]
    fn startup_missed_completion_and_at_most_once() {
        let dir = tempfile::tempdir().unwrap();
        let start = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let event = Event { id: Uuid::new_v4().to_string(), date: "2026-01-01".into(), title: "Meeting".into(), recurrence: None };
        let due = create_at(dir.path(), &event, start + Duration::seconds(10), start).unwrap();
        let cancelled = create_at(dir.path(), &event, start + Duration::seconds(11), start).unwrap();
        complete(dir.path(), &cancelled.id).unwrap();
        let mut scheduler = Scheduler::new(start); let mut sent = Vec::new();
        scheduler.poll(dir.path(), start + Duration::seconds(12), |r| { sent.push(r.id.clone()); Ok(()) }).unwrap();
        scheduler.poll(dir.path(), start + Duration::seconds(13), |r| { sent.push(r.id.clone()); Ok(()) }).unwrap();
        assert_eq!(sent, vec![due.id]);
        let mut restarted = Scheduler::new(start + Duration::seconds(14));
        restarted.poll(dir.path(), start + Duration::seconds(15), |_| panic!("past reminder replayed")).unwrap();
        assert_eq!(list(dir.path()).unwrap().len(), 2);
    }
    #[test]
    fn multiple_schedulers_claim_once_and_stale_reminders_are_not_notified() {
        let dir = tempfile::tempdir().unwrap();
        let start = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let event = Event { id: Uuid::new_v4().to_string(), date: "2026-01-01".into(), title: "Test".into(), recurrence: None };
        let first = create_at(dir.path(), &event, start + Duration::seconds(1), start).unwrap();
        let mut a = Scheduler::new(start); let mut b = Scheduler::new(start);
        let mut notifications = Vec::new();
        a.poll(dir.path(), start + Duration::seconds(2), |r| { notifications.push(r.id.clone()); Ok(()) }).unwrap();
        b.poll(dir.path(), start + Duration::seconds(2), |r| { notifications.push(r.id.clone()); Ok(()) }).unwrap();
        assert_eq!(notifications, vec![first.id]);
        let stale = create_at(dir.path(), &event, start + Duration::seconds(5), start).unwrap();
        a.poll(dir.path(), start + Duration::seconds(100), |_| panic!("stale reminder notified")).unwrap();
        assert!(!is_done(dir.path(), &stale.id));
        assert!(!dir.path().join(format!("{}.notified", stale.id)).exists());
    }
    #[test]
    fn failed_notification_does_not_retry_and_symlink_record_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let start = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let event = Event { id: Uuid::new_v4().to_string(), date: "2026-01-01".into(), title: "Test".into(), recurrence: None };
        let item = create_at(dir.path(), &event, start + Duration::seconds(1), start).unwrap();
        let mut a = Scheduler::new(start);
        assert!(a.poll(dir.path(), start + Duration::seconds(2), |_| anyhow::bail!("mock failure")).is_err());
        let mut b = Scheduler::new(start);
        b.poll(dir.path(), start + Duration::seconds(3), |_| panic!("failed notification retried")).unwrap();
        assert!(dir.path().join(format!("{}.notified", item.id)).exists());
        let id = Uuid::new_v4();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join(format!("{id}.json"))).unwrap();
        assert!(list(dir.path()).is_err());
    }

    #[test]
    fn duplicate_occurrence_reminders_are_rejected_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let event = Event { id: Uuid::new_v4().to_string(), date: "2026-01-01".into(), title: "Recurring".into(), recurrence: Some(crate::quick::events::Recurrence::Daily) };
        let first = create_at(dir.path(), &event, now + Duration::hours(1), now).unwrap();
        assert!(create_at(dir.path(), &event, now + Duration::hours(1), now).is_err());
        assert!(create_at(dir.path(), &event, now + Duration::days(1), now).is_ok());
        complete(dir.path(), &first.id).unwrap();
        assert!(create_at(dir.path(), &event, now + Duration::hours(1), now).is_ok());
    }

    #[test]
    fn concurrent_reminder_creation_allows_only_one() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let event = Event { id: Uuid::new_v4().to_string(), date: "2026-01-01".into(), title: "Meeting".into(), recurrence: None };
        let threads: Vec<_> = (0..4).map(|_| { let path = dir.path().to_path_buf(); let event = event.clone(); std::thread::spawn(move || create_at(&path, &event, now + Duration::hours(1), now).is_ok()) }).collect();
        assert_eq!(threads.into_iter().map(|t| t.join().unwrap()).filter(|success| *success).count(), 1);
        assert_eq!(list(dir.path()).unwrap().len(), 1);
    }

}
