//! Configured quicklinks. Targets are data, never shell commands.
use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::fd::AsRawFd;
use std::fs::{self, OpenOptions};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use serde::{Deserialize, Serialize};

const MAX_BYTES: u64 = 128 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link { pub name: String, pub kind: Kind, pub target: String }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { File, Folder, App, Url }
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config { quicklinks: Vec<Link> }

pub struct Quicklinks { path: PathBuf, cache: RefCell<(Option<(SystemTime, u64)>, Vec<Link>)> }
impl Quicklinks {
    pub fn new(path: PathBuf) -> Self { Self { path, cache: RefCell::new((None, Vec::new())) } }
    pub fn search(&self, query: &str) -> Vec<Link> {
        let stamp = std::fs::metadata(&self.path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut cache = self.cache.borrow_mut();
        if cache.0 != stamp { *cache = (stamp, read(&self.path)); }
        let query = query.to_lowercase();
        cache.1.iter().filter(|link| link.name.to_lowercase().contains(&query)).take(20).cloned().collect()
    }
}
/// Create a starter file only on explicit edit, leaving existing data untouched.
pub fn prepare_editor(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
        Ok(mut file) => file.write_all(b"{\n  \"quicklinks\": []\n}\n")?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub fn valid(link: &Link) -> bool {
    if link.name.trim().is_empty() || link.name.len() > 256 || link.target.len() > 8192 || link.name.chars().any(char::is_control) || link.target.chars().any(char::is_control) { return false; }
    match link.kind {
        Kind::File | Kind::Folder => Path::new(&link.target).is_absolute(),
        Kind::App => !link.target.is_empty() && !link.target.contains('/') && !link.target.contains('\\'),
        Kind::Url => url::Url::parse(&link.target).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some()),
    }
}
fn read(path: &Path) -> Vec<Link> {
    let Ok(file) = std::fs::File::open(path) else { return Vec::new() };
    let mut bytes = Vec::new();
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BYTES { return Vec::new(); }
    serde_json::from_slice::<Config>(&bytes).map(|c| c.quicklinks.into_iter().filter(valid).collect()).unwrap_or_default()
}

/// Strict read used by the editor: malformed or unsafe data must never be silently replaced.
pub fn read_for_edit(path: &Path) -> Result<Vec<Link>> {
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
        Ok(file) => file, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]), Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() { bail!("Quicklinks file is not a regular file"); }
    let mut bytes = Vec::new(); file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES { bail!("Quicklinks file is too large"); }
    let config: Config = serde_json::from_slice(&bytes).context("Invalid quicklinks configuration")?;
    if config.quicklinks.iter().any(|link| !valid(link)) { bail!("Quicklinks contain invalid entries; fix the file before editing"); }
    Ok(config.quicklinks)
}

pub enum Change { Create(Link), Update { original: Link, replacement: Link }, Delete(Link) }
/// Merge one checked operation against the latest locked file; stale edits fail rather than overwrite.
pub fn change(path: &Path, change: Change) -> Result<()> {
    let parent = path.parent().context("Quicklinks path has no parent")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error().into()); }
    let mut links = read_for_edit(path)?;
    let (old, new) = match change { Change::Create(link) => (None, Some(link)), Change::Update { original, replacement } => (Some(original), Some(replacement)), Change::Delete(original) => (Some(original), None) };
    let old_index = match old { Some(old) => Some(links.iter().position(|link| *link == old).context("Quicklink changed since it was opened; reload and try again")?), None => None };
    if let Some(ref link) = new {
        if !valid(link) { bail!("Enter a name and a valid target for the selected type"); }
        if links.iter().enumerate().any(|(i, other)| Some(i) != old_index && other.name.trim().eq_ignore_ascii_case(link.name.trim())) { bail!("A quicklink with that name already exists"); }
    }
    match (old_index, new) { (Some(i), Some(link)) => links[i] = link, (Some(i), None) => { links.remove(i); }, (None, Some(link)) => links.push(link), (None, None) => unreachable!() }
    let data = serde_json::to_vec_pretty(&Config { quicklinks: links })?;
    if data.len() as u64 > MAX_BYTES { bail!("Quicklinks file would exceed size limit"); }
    let temp = parent.join(format!(".quicklinks-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&temp)?;
        file.write_all(&data)?; file.sync_all()?;
        fs::rename(&temp, path)?; Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(temp); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_initializes_without_overwriting_and_search_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/quicklinks.json");
        let links = Quicklinks::new(path.clone());
        assert!(!path.exists());
        prepare_editor(&path).unwrap();
        assert!(links.search("").is_empty());
        let contents = r#"{"quicklinks":[{"name":"Docs","kind":"folder","target":"/tmp"}]}"#;
        std::fs::write(&path, contents).unwrap();
        prepare_editor(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        assert_eq!(links.search("docs").len(), 1);
    }

    #[test]
    fn validates_and_reloads_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quicklinks.json");
        let links = Quicklinks::new(path.clone());
        assert!(links.search("").is_empty());
        std::fs::write(&path, r#"{"quicklinks":[{"name":"Docs","kind":"folder","target":"/tmp"},{"name":"Bad","kind":"file","target":"../escape"},{"name":"Bad URL","kind":"url","target":"javascript:alert(1)"},{"name":"Mail","kind":"app","target":"mail"}]}"#).unwrap();
        assert_eq!(links.search("").len(), 2);
        assert_eq!(links.search("DOC")[0].target, "/tmp");
        std::fs::write(&path, "not json").unwrap();
        assert!(links.search("").is_empty());
    }
    fn link(name: &str, target: &str) -> Link { Link { name: name.into(), kind: Kind::Url, target: target.into() } }
    #[test]
    fn editor_merges_changes_and_rejects_stale_or_duplicate_names() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("quicklinks.json");
        let a = link("A", "https://example.com"); let b = link("B", "https://example.org");
        change(&path, Change::Create(a.clone())).unwrap();
        change(&path, Change::Create(b.clone())).unwrap();
        let replacement = link("A2", "https://example.net");
        change(&path, Change::Update { original: a.clone(), replacement: replacement.clone() }).unwrap();
        assert!(change(&path, Change::Delete(a)).is_err());
        assert!(change(&path, Change::Create(link(" b ", "https://example.net"))).is_err());
        assert!(change(&path, Change::Create(link("C", "javascript:alert(1)"))).is_err());
        assert_eq!(read_for_edit(&path).unwrap(), vec![replacement.clone(), b.clone()]);
        change(&path, Change::Delete(replacement)).unwrap();
        assert_eq!(read_for_edit(&path).unwrap(), vec![b]);
    }
    #[test]
    fn malformed_and_symlink_files_are_never_replaced() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("quicklinks.json");
        fs::write(&path, "{bad").unwrap();
        assert!(change(&path, Change::Create(link("A", "https://example.com"))).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{bad");
        fs::remove_file(&path).unwrap();
        let external = dir.path().join("external"); fs::write(&external, "keep").unwrap();
        std::os::unix::fs::symlink(&external, &path).unwrap();
        assert!(change(&path, Change::Create(link("A", "https://example.com"))).is_err());
        assert_eq!(fs::read_to_string(external).unwrap(), "keep");
    }
    #[test]
    fn concurrent_creates_do_not_lose_updates() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("quicklinks.json");
        let threads: Vec<_> = (0..8).map(|i| { let path = path.clone(); std::thread::spawn(move || change(&path, Change::Create(link(&format!("name{i}"), "https://example.com"))).unwrap()) }).collect();
        for thread in threads { thread.join().unwrap(); }
        assert_eq!(read_for_edit(&path).unwrap().len(), 8);
    }

}
