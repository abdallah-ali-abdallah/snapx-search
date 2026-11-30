//! Offline all-day calendar events. No background scheduling or account integration.
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use anyhow::{bail, Context, Result};
use chrono::{Datelike, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_TEXT: usize = 1024;
const MAX_ENTRIES: usize = 1000;
const MAX_EVENT_BYTES: u64 = 8192;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event { pub id: String, pub date: String, pub title: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub recurrence: Option<Recurrence> }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Recurrence { Daily, Weekly, Monthly }
impl Recurrence {
    pub fn label(self) -> &'static str { match self { Self::Daily => "Daily", Self::Weekly => "Weekly", Self::Monthly => "Monthly" } }
}
/// Pure, constant-time occurrence check: monthly dates clamp to the last day, anchored to the original day.
pub fn occurs(event: &Event, date: NaiveDate) -> bool {
    let Ok(start) = NaiveDate::parse_from_str(&event.date, "%Y-%m-%d") else { return false };
    if date < start { return false; }
    match event.recurrence {
        None => date == start,
        Some(Recurrence::Daily) => true,
        Some(Recurrence::Weekly) => date.signed_duration_since(start).num_days() % 7 == 0,
        Some(Recurrence::Monthly) => {
            let months = (i64::from(date.year()) - i64::from(start.year())) * 12 + i64::from(date.month()) - i64::from(start.month());
            u32::try_from(months).ok().and_then(|months| start.checked_add_months(Months::new(months))) == Some(date)
        }
    }
}
pub fn directory() -> PathBuf { crate::paths::support().join("events") }
fn valid_date(date: &str) -> bool {
    date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok_and(|d| d.format("%Y-%m-%d").to_string() == date)
}
fn valid_id(id: &str) -> bool { Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) }
fn valid_title(text: &str) -> bool { !text.trim().is_empty() && text.len() <= MAX_TEXT && !text.chars().any(char::is_control) }
pub fn valid_input(date: &str, title: &str) -> bool { valid_date(date) && valid_title(title) }
pub fn create(dir: &Path, date: &str, title: &str) -> Result<Event> { create_recurring(dir, date, title, None) }
pub fn create_recurring(dir: &Path, date: &str, title: &str, recurrence: Option<Recurrence>) -> Result<Event> {
    if !valid_input(date, title) { bail!("Invalid event date or title"); }
    fs::create_dir_all(dir)?;
    let event = Event { id: Uuid::new_v4().to_string(), date: date.into(), title: title.trim().into(), recurrence };
    let path = dir.join(format!("{}.json", event.id));
    let data = serde_json::to_vec(&event)?;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
    if let Err(error) = file.write_all(&data).and_then(|_| file.sync_all()) { let _ = fs::remove_file(path); return Err(error.into()); }
    Ok(event)
}
pub fn list(dir: &Path, date: Option<&str>) -> Result<Vec<Event>> {
    if date.is_some_and(|d| !valid_date(d)) { bail!("Invalid event date"); }
    let entries = match fs::read_dir(dir) { Ok(entries) => entries, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]), Err(e) => return Err(e.into()) };
    let mut result = Vec::new();
    for entry in entries.take(MAX_ENTRIES) {
        let entry = entry?; let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_suffix(".json") else { continue };
        if !valid_id(id) { continue; }
        let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(entry.path()) { Ok(file) => file, Err(_) => continue };
        if !file.metadata()?.is_file() { continue; }
        let mut data = Vec::new(); file.take(MAX_EVENT_BYTES + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_EVENT_BYTES { continue; }
        let Ok(mut event) = serde_json::from_slice::<Event>(&data) else { continue };
        if event.id != id || !valid_input(&event.date, &event.title) { continue; }
        if let Some(date) = date {
            let occurrence = NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
            if !occurs(&event, occurrence) { continue; }
            event.date = date.to_string();
        }
        result.push(event);
    }
    result.sort_by(|a,b| a.date.cmp(&b.date).then_with(|| a.title.cmp(&b.title)).then_with(|| a.id.cmp(&b.id)));
    result.truncate(50);
    Ok(result)
}
pub fn delete(dir: &Path, id: &str) -> Result<()> {
    if !valid_id(id) { bail!("Invalid event identifier"); }
    let path = dir.join(format!("{id}.json"));
    if !fs::symlink_metadata(&path).context("Event no longer exists")?.file_type().is_file() { bail!("Event is not a regular file"); }
    fs::remove_file(path).context("Deleting event")?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creates_lists_and_deletes_explicit_all_day_events() {
        let dir = tempfile::tempdir().unwrap();
        let a = create(dir.path(), "2024-02-29", "Leap day").unwrap();
        create(dir.path(), "2024-03-01", "Meeting").unwrap();
        assert_eq!(list(dir.path(), None).unwrap()[0].title, "Leap day");
        assert_eq!(list(dir.path(), Some("2024-03-01")).unwrap().len(), 1);
        assert!(create(dir.path(), "2025-02-29", "Bad").is_err());
        assert!(create(dir.path(), "2024-01-01", "  ").is_err());
        assert!(delete(dir.path(), "../outside").is_err());
        delete(dir.path(), &a.id).unwrap();
        assert_eq!(list(dir.path(), None).unwrap().len(), 1);
    }
    #[test]
    fn symlink_entries_are_never_read_or_deleted() {
        let dir = tempfile::tempdir().unwrap(); let external = tempfile::NamedTempFile::new().unwrap();
        let id = Uuid::new_v4().to_string();
        std::os::unix::fs::symlink(external.path(), dir.path().join(format!("{id}.json"))).unwrap();
        assert!(list(dir.path(), None).unwrap().is_empty());
        assert!(delete(dir.path(), &id).is_err());
    }
    #[test]
    fn recurring_occurrences_are_bounded_and_months_clamp_from_anchor() {
        let dir = tempfile::tempdir().unwrap();
        create_recurring(dir.path(), "2024-01-31", "Monthly", Some(Recurrence::Monthly)).unwrap();
        create_recurring(dir.path(), "2024-01-31", "Weekly", Some(Recurrence::Weekly)).unwrap();
        create_recurring(dir.path(), "2024-01-31", "Daily", Some(Recurrence::Daily)).unwrap();
        let names = |day| list(dir.path(), Some(day)).unwrap().into_iter().map(|event| event.title).collect::<Vec<_>>();
        assert_eq!(names("2024-01-30"), Vec::<String>::new());
        assert_eq!(names("2024-02-07"), vec!["Daily", "Weekly"]);
        assert_eq!(names("2024-02-29"), vec!["Daily", "Monthly"]);
        assert_eq!(names("2024-03-31"), vec!["Daily", "Monthly"]);
        assert_eq!(names("2024-03-29"), vec!["Daily"]);
        assert_eq!(names("2025-02-28"), vec!["Daily", "Monthly"]);
        assert_eq!(list(dir.path(), None).unwrap().len(), 3, "unfiltered lists definitions, not infinite occurrences");
    }
    #[test]
    fn legacy_records_without_recurrence_are_one_time() {
        let dir = tempfile::tempdir().unwrap(); let event = create(dir.path(), "2026-01-01", "Legacy").unwrap();
        let path = dir.path().join(format!("{}.json", event.id));
        let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(value.get("recurrence").is_none());
        assert_eq!(list(dir.path(), Some("2026-01-01")).unwrap().len(), 1);
        assert!(list(dir.path(), Some("2026-01-02")).unwrap().is_empty());
    }

}
