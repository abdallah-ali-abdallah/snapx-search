//! No-overwrite backup and restore of local settings, notes and events. The index is excluded.
use std::ffi::{CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path};
use anyhow::{bail, Context, Result};

const CONFIG: &[&str] = &["settings.json", "snippets.json", "quicklinks.json", "clipboard.json", "shortcuts.json", "aliases.json"];
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const MAX_NOTES: usize = 10_000;
fn cstr(s: &OsStr) -> Result<CString> { Ok(CString::new(s.as_bytes())?) }

// Open each directory component relative to an already opened parent, never following links.
fn open_directory(path: &Path) -> Result<Option<File>> {
    if !path.is_absolute() { bail!("path must be absolute"); }
    // macOS `/var` is a symlink to `/private/var`; resolve the directory before walking its
    // components with O_NOFOLLOW. The resolved path is only used for traversal; reads still go
    // through the held file descriptor.
    let path = snapx::fs_ops::resolve_system_prefix(path);
    let mut dir = File::open("/")?;
    for part in path.components() {
        let name = match part { Component::RootDir => continue, Component::Normal(name) => name, _ => bail!("path contains traversal") };
        let name = cstr(name)?;
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::NotFound { return Ok(None); }
            return Err(e.into());
        }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    Ok(Some(dir))
}
fn read_file(dir: &File, name: &OsStr, total: &mut u64) -> Result<Option<Vec<u8>>> {
    let name = cstr(name)?;
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::NotFound { return Ok(None); }
        return Err(e.into());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    if !file.metadata()?.is_file() { bail!("backup source is not a regular file"); }
    let mut data = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut data)?;
    *total = total.checked_add(data.len() as u64).context("backup too large")?;
    if data.len() as u64 > MAX_FILE || *total > MAX_TOTAL { bail!("backup exceeds size limit"); }
    Ok(Some(data))
}
fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

/// Export a snapshot from explicit roots. The destination must not already exist.
pub fn export(config: &Path, notes: &Path, destination: &Path) -> Result<()> {
    export_with_events(config, notes, None, destination)
}
pub fn export_with_events(config: &Path, notes: &Path, events: Option<&Path>, destination: &Path) -> Result<()> {
    export_with_reminders(config, notes, events, None, destination)
}
pub fn export_with_reminders(config: &Path, notes: &Path, events: Option<&Path>, reminders: Option<&Path>, destination: &Path) -> Result<()> {
    if reminders.is_some() && events.is_none() { bail!("events path required with reminders"); }
    if !destination.is_absolute() || destination.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) { bail!("destination must be an absolute path without traversal"); }
    let parent = destination.parent().context("destination has no parent")?;
    let target = destination.file_name().context("destination has no name")?;
    let parent_fd = open_directory(parent)?.context("destination parent does not exist")?;
    let config_fd = open_directory(config)?;
    let notes_fd = open_directory(notes)?;
    let events_fd = events.map(open_directory).transpose()?.flatten();
    let reminders_fd = reminders.map(open_directory).transpose()?.flatten();
    let staging_name = format!(".snapx-backup-{}", uuid::Uuid::new_v4());
    let parent_path = snapx::fs_ops::dir_path(parent_fd.as_raw_fd())?;
    let staging = parent_path.join(&staging_name);
    let mut created = false;
    let result = (|| -> Result<()> {
        fs::DirBuilder::new().mode(0o700).create(&staging)?;
        created = true;
        fs::DirBuilder::new().mode(0o700).create(staging.join("config"))?;
        fs::DirBuilder::new().mode(0o700).create(staging.join("notes"))?;
        if events.is_some() { fs::DirBuilder::new().mode(0o700).create(staging.join("events"))?; }
        if reminders.is_some() { fs::DirBuilder::new().mode(0o700).create(staging.join("reminders"))?; }
        let mut total = 0;
        let mut entries: Vec<String> = Vec::new();
        if let Some(dir) = config_fd.as_ref() {
            for name in CONFIG {
                if let Some(data) = read_file(dir, OsStr::new(name), &mut total)? {
                    write_file(&staging.join("config").join(name), &data)?;
                    entries.push(format!("config/{name}"));
                }
            }
        }
        if let Some(dir) = notes_fd.as_ref() {
            let note_dir = snapx::fs_ops::dir_path(dir.as_raw_fd())?;
            let mut count = 0;
            for entry in fs::read_dir(note_dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else { continue };
                let Some(stem) = name_str.strip_suffix(".txt") else { continue };
                if !uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem) { continue; }
                count += 1;
                if count > MAX_NOTES { bail!("too many notes"); }
                let data = read_file(dir, &name, &mut total)?.context("note disappeared during export")?;
                write_file(&staging.join("notes").join(&name), &data)?;
                entries.push(format!("notes/{name_str}"));
            }
        }
        if let Some(dir) = events_fd.as_ref() {
            let mut count = 0;
            for entry in fs::read_dir(snapx::fs_ops::dir_path(dir.as_raw_fd())?)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else { continue };
                let Some(stem) = name_str.strip_suffix(".json") else { continue };
                if !uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem) { continue; }
                count += 1;
                if count > MAX_NOTES { bail!("too many events"); }
                let data = read_file(dir, &name, &mut total)?.context("event disappeared during export")?;
                write_file(&staging.join("events").join(&name), &data)?;
                entries.push(format!("events/{name_str}"));
            }
        }
        if let Some(dir) = reminders_fd.as_ref() {
            let mut count = 0;
            for entry in fs::read_dir(snapx::fs_ops::dir_path(dir.as_raw_fd())?)? {
                let name = entry?.file_name();
                let Some(name_str) = name.to_str() else { continue };
                if !valid_backup_name(&format!("reminders/{name_str}")) { continue; }
                count += 1;
                if count > MAX_NOTES * 3 { bail!("too many reminder files"); }
                let data = read_file(dir, &name, &mut total)?.context("reminder disappeared during export")?;
                if !name_str.ends_with(".json") && !data.is_empty() { bail!("invalid reminder marker"); }
                write_file(&staging.join("reminders").join(&name), &data)?;
                entries.push(format!("reminders/{name_str}"));
            }
        }
        // Never publish a backup with orphan markers or invalid reminder records.
        if reminders.is_some() {
            let names: std::collections::HashSet<_> = entries.iter().collect();
            for name in entries.iter().filter(|n| n.starts_with("reminders/")) {
                if name.ends_with(".done") || name.ends_with(".notified") {
                    let stem = name.rsplit_once('.').unwrap().0;
                    if !names.contains(&format!("{stem}.json")) { bail!("orphan reminder marker"); }
                } else {
                    let id = name.trim_start_matches("reminders/").trim_end_matches(".json");
                    crate::quick::reminders::restore_record(&fs::read(staging.join(name))?, id, false, false, chrono::DateTime::<chrono::Utc>::MIN_UTC)?;
                }
            }
        }
        entries.sort();
        let version = if reminders.is_some() { 3 } else if events.is_some() { 2 } else { 1 };
        write_file(&staging.join("manifest.json"), &serde_json::to_vec_pretty(&serde_json::json!({"format":"snapx-backup", "version":version, "index_included":false, "files":entries}))?)?;
        let from = cstr(OsStr::new(&staging_name))?;
        let to = cstr(target)?;
        snapx::fs_ops::rename_noreplace_at(parent_fd.as_raw_fd(), &from, &to)
            .context("publishing backup without overwriting")?;
        Ok(())
    })();
    if created && result.is_err() { let _ = fs::remove_dir_all(&staging); }
    result
}

pub fn export_default(destination: &Path) -> Result<()> {
    let config_file = crate::paths::settings_file();
    export_with_reminders(config_file.parent().context("settings path has no parent")?, &crate::quick::notes::directory(), Some(&crate::quick::events::directory()), Some(&crate::quick::reminders::directory()), destination)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest { format: String, version: u32, index_included: bool, files: Vec<String> }
struct RestoreFile { name: String, data: Vec<u8> }
pub struct RestorePreview { pub missing: Vec<String>, pub conflicts: Vec<String>, fingerprint: [u8; 32] }
pub struct RestoreResult { pub restored: usize, pub conflicts: usize }

fn valid_backup_name(name: &str) -> bool {
    if let Some(file) = name.strip_prefix("config/") { return CONFIG.contains(&file); }
    if let Some(file) = name.strip_prefix("notes/") {
        return file.strip_suffix(".txt").is_some_and(|stem| uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem));
    }
    if let Some(file) = name.strip_prefix("events/") {
        return file.strip_suffix(".json").is_some_and(|stem| uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem));
    }
    if let Some(file) = name.strip_prefix("reminders/") {
        return [".json", ".done", ".notified"].iter().any(|suffix| file.strip_suffix(suffix).is_some_and(|stem| uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem)));
    }
    false
}
fn backup_files(source: &Path) -> Result<Vec<RestoreFile>> {
    let root = open_directory(source)?.context("backup directory does not exist")?;
    let root_path = snapx::fs_ops::dir_path(root.as_raw_fd())?;
    let mut budget = 0;
    let manifest_data = read_file(&root, OsStr::new("manifest.json"), &mut budget)?.context("backup manifest is missing")?;
    let manifest: Manifest = serde_json::from_slice(&manifest_data).context("invalid backup manifest")?;
    if manifest.format != "snapx-backup" || !matches!(manifest.version, 1 | 2 | 3) || manifest.index_included || manifest.files.len() > MAX_NOTES * 5 + CONFIG.len() {
        bail!("unsupported backup manifest");
    }
    let mut expected = std::collections::BTreeSet::new();
    for name in manifest.files {
        if !valid_backup_name(&name) || (manifest.version == 1 && name.starts_with("events/")) || (manifest.version < 3 && name.starts_with("reminders/")) || !expected.insert(name) { bail!("invalid or duplicate backup entry"); }
    }
    let root_names = fs::read_dir(&root_path)?.map(|e| e.map(|e| e.file_name())).collect::<std::io::Result<std::collections::BTreeSet<_>>>()?;
    let expected_root: std::collections::BTreeSet<_> = if manifest.version == 3 { vec!["config", "notes", "events", "reminders", "manifest.json"] } else if manifest.version == 2 { vec!["config", "notes", "events", "manifest.json"] } else { vec!["config", "notes", "manifest.json"] }.into_iter().map(std::ffi::OsString::from).collect();
    if root_names != expected_root { bail!("unexpected backup root entries"); }
    let mut files = Vec::new();
    let mut actual = std::collections::BTreeSet::new();
    let directories = if manifest.version == 3 { vec!["config", "notes", "events", "reminders"] } else if manifest.version == 2 { vec!["config", "notes", "events"] } else { vec!["config", "notes"] };
    for dir_name in directories {
        let name = cstr(OsStr::new(dir_name))?;
        let fd = unsafe { libc::openat(root.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if fd < 0 { return Err(std::io::Error::last_os_error()).context("invalid backup directory"); }
        let dir = unsafe { File::from_raw_fd(fd) };
        for entry in fs::read_dir(snapx::fs_ops::dir_path(dir.as_raw_fd())?)? {
            let entry = entry?;
            let file_name = entry.file_name();
            let name = format!("{dir_name}/{}", file_name.to_str().context("non-UTF-8 backup entry")?);
            if !expected.contains(&name) || !actual.insert(name.clone()) { bail!("unexpected backup entry: {name}"); }
            let data = read_file(&dir, &file_name, &mut budget)?.context("backup file disappeared")?;
            files.push(RestoreFile { name, data });
        }
    }
    if expected != actual { bail!("backup files do not match manifest"); }
    for file in files.iter().filter(|f| f.name.starts_with("reminders/")) {
        if file.name.ends_with(".done") || file.name.ends_with(".notified") {
            let stem = file.name.rsplit_once('.').unwrap().0;
            if !file.data.is_empty() || !expected.contains(&format!("{stem}.json")) { bail!("invalid or orphan reminder marker"); }
        } else {
            let id = file.name.trim_start_matches("reminders/").trim_end_matches(".json");
            crate::quick::reminders::restore_record(&file.data, id, false, false, chrono::DateTime::<chrono::Utc>::MIN_UTC)?;
        }
    }
    files.sort_by(|a,b| a.name.cmp(&b.name));
    Ok(files)
}
fn file_exists(dir: Option<&File>, name: &OsStr) -> Result<bool> {
    let Some(dir) = dir else { return Ok(false) };
    let name = cstr(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe { libc::fstatat(dir.as_raw_fd(), name.as_ptr(), stat.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    if rc == 0 { return Ok(true); }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::NotFound { Ok(false) } else { Err(error.into()) }
}
fn split_restore_name(name: &str) -> (&str, &str) { name.split_once('/').expect("validated backup name") }
fn preview_files(files: &[RestoreFile], config: &Path, notes: &Path, events: Option<&Path>, reminders: Option<&Path>) -> Result<RestorePreview> {
    let config = open_directory(config)?; let notes = open_directory(notes)?;
    let events = events.map(open_directory).transpose()?.flatten();
    let reminders = reminders.map(open_directory).transpose()?.flatten();
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for file in files { hash.update((file.name.len() as u64).to_le_bytes()); hash.update(file.name.as_bytes()); hash.update((file.data.len() as u64).to_le_bytes()); hash.update(&file.data); }
    let mut preview = RestorePreview { missing: Vec::new(), conflicts: Vec::new(), fingerprint: hash.finalize().into() };
    for file in files {
        let (folder, name) = split_restore_name(&file.name);
        if folder == "reminders" && !name.ends_with(".json") { continue; }
        let dir = match folder { "config" => config.as_ref(), "notes" => notes.as_ref(), "events" => events.as_ref(), "reminders" => reminders.as_ref(), _ => unreachable!() };
        if file_exists(dir, OsStr::new(name))? { preview.conflicts.push(file.name.clone()); } else { preview.missing.push(file.name.clone()); }
    }
    Ok(preview)
}
pub fn preview_restore(source: &Path, config: &Path, notes: &Path) -> Result<RestorePreview> {
    preview_files(&backup_files(source)?, config, notes, None, None)
}
pub fn preview_restore_default(source: &Path) -> Result<RestorePreview> {
    let path = crate::paths::settings_file();
    preview_files(&backup_files(source)?, path.parent().context("settings path has no parent")?, &crate::quick::notes::directory(), Some(&crate::quick::events::directory()), Some(&crate::quick::reminders::directory()))
}
fn create_directory(path: &Path) -> Result<File> {
    if !path.is_absolute() { bail!("path must be absolute"); }
    let path = snapx::fs_ops::resolve_system_prefix(path);
    let mut dir = File::open("/")?;
    for part in path.components() {
        let name = match part { Component::RootDir => continue, Component::Normal(name) => cstr(name)?, _ => bail!("path contains traversal") };
        let mut fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if fd < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound {
            let rc = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) };
            if rc != 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists { return Err(std::io::Error::last_os_error().into()); }
            fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        }
        if fd < 0 { return Err(std::io::Error::last_os_error().into()); }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    Ok(dir)
}
/// Validate again and publish only missing files; a failure can leave earlier files restored.
pub fn restore(source: &Path, config: &Path, notes: &Path, reviewed: &RestorePreview) -> Result<RestoreResult> {
    restore_with_events(source, config, notes, None, reviewed)
}
pub fn restore_with_events(source: &Path, config: &Path, notes: &Path, events: Option<&Path>, reviewed: &RestorePreview) -> Result<RestoreResult> {
    restore_with_reminders(source, config, notes, events, None, reviewed)
}
pub fn restore_with_reminders(source: &Path, config: &Path, notes: &Path, events: Option<&Path>, reminders: Option<&Path>, reviewed: &RestorePreview) -> Result<RestoreResult> {
    let mut files = backup_files(source)?;
    if events.is_none() && files.iter().any(|file| file.name.starts_with("events/")) { bail!("events destination required"); }
    if reminders.is_none() && files.iter().any(|file| file.name.starts_with("reminders/")) { bail!("reminders destination required"); }
    let current = preview_files(&files, config, notes, events, reminders)?;
    if current.fingerprint != reviewed.fingerprint { bail!("backup changed since review; inspect it again"); }
    // Fold state markers and past-due suppression into each restored record before publication.
    let names: std::collections::HashSet<String> = files.iter().map(|file| file.name.clone()).collect();
    let now = chrono::Utc::now();
    for file in files.iter_mut().filter(|file| file.name.starts_with("reminders/") && file.name.ends_with(".json")) {
        let stem = file.name.strip_suffix(".json").unwrap();
        let id = stem.trim_start_matches("reminders/");
        file.data = crate::quick::reminders::restore_record(&file.data, id, names.contains(&format!("{stem}.done")), names.contains(&format!("{stem}.notified")), now)?;
    }
    let config = create_directory(config)?; let notes = create_directory(notes)?;
    let events = if files.iter().any(|file| file.name.starts_with("events/") && reviewed.missing.contains(&file.name)) { Some(create_directory(events.context("events destination required")?)?) } else { None };
    let reminders = if files.iter().any(|file| file.name.starts_with("reminders/") && file.name.ends_with(".json") && reviewed.missing.contains(&file.name)) { Some(create_directory(reminders.context("reminders destination required")?)?) } else { None };
    let allowed: std::collections::BTreeSet<_> = reviewed.missing.iter().collect();
    let mut result = RestoreResult { restored: 0, conflicts: reviewed.conflicts.len() };
    for file in files {
        if !allowed.contains(&file.name) { continue; }
        let (folder, name) = split_restore_name(&file.name);
        let dir = match folder { "config" => &config, "notes" => &notes, "events" => events.as_ref().context("events destination required")?, "reminders" => reminders.as_ref().context("reminders destination required")?, _ => unreachable!() };
        let temp = format!(".snapx-restore-{}", uuid::Uuid::new_v4());
        let temp_c = cstr(OsStr::new(&temp))?;
        let target_c = cstr(OsStr::new(name))?;
        let fd = unsafe { libc::openat(dir.as_raw_fd(), temp_c.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600) };
        if fd < 0 { return Err(std::io::Error::last_os_error()).context(format!("restore stopped after {} files; earlier files remain", result.restored)); }
        let mut output = unsafe { File::from_raw_fd(fd) };
        let write = output.write_all(&file.data).and_then(|_| output.sync_all());
        let link = if write.is_ok() { unsafe { libc::linkat(dir.as_raw_fd(), temp_c.as_ptr(), dir.as_raw_fd(), target_c.as_ptr(), 0) } } else { -1 };
        let error = if write.is_ok() && link != 0 { Some(std::io::Error::last_os_error()) } else { None };
        unsafe { libc::unlinkat(dir.as_raw_fd(), temp_c.as_ptr(), 0); }
        if let Err(error) = write { return Err(error).context(format!("restore stopped after {} files; earlier files remain", result.restored)); }
        match error {
            None => result.restored += 1,
            Some(e) if e.kind() == std::io::ErrorKind::AlreadyExists => result.conflicts += 1,
            Some(e) => return Err(e).context(format!("restore stopped after {} files; earlier files remain", result.restored)),
        }
    }
    Ok(result)
}
pub fn restore_default(source: &Path, reviewed: &RestorePreview) -> Result<RestoreResult> {
    let path = crate::paths::settings_file();
    restore_with_reminders(source, path.parent().context("settings path has no parent")?, &crate::quick::notes::directory(), Some(&crate::quick::events::directory()), Some(&crate::quick::reminders::directory()), reviewed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn exports_allowlist_and_notes_without_index_or_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let notes = root.path().join("notes");
        fs::create_dir(&config).unwrap();
        fs::create_dir(&notes).unwrap();
        fs::write(config.join("settings.json"), "settings").unwrap();
        fs::write(config.join("quicklinks.json"), "links").unwrap();
        fs::write(config.join("clipboard.json"), "privacy settings").unwrap();
        fs::write(config.join("clipboard.sqlite"), "history").unwrap();
        fs::write(config.join("unrelated"), "secret").unwrap();
        let note = "00000000-0000-4000-8000-000000000001.txt";
        fs::write(notes.join(note), "hello").unwrap();
        let dest = root.path().join("export");
        export(&config, &notes, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("config/settings.json")).unwrap(), "settings");
        assert_eq!(fs::read_to_string(dest.join("notes").join(note)).unwrap(), "hello");
        assert!(!dest.join("config/unrelated").exists());
        assert_eq!(fs::read_to_string(dest.join("config/clipboard.json")).unwrap(), "privacy settings");
        assert!(!dest.join("config/clipboard.sqlite").exists());
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(dest.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["index_included"], false);
        fs::write(dest.join("keep"), "unchanged").unwrap();
        assert!(export(&config, &notes, &dest).is_err());
        assert_eq!(fs::read_to_string(dest.join("keep")).unwrap(), "unchanged");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
    }
    #[test]
    fn rejects_symlink_sources_parents_and_traversal_without_publishing() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let notes = root.path().join("notes");
        fs::create_dir(&config).unwrap(); fs::create_dir(&notes).unwrap();
        let outside = root.path().join("outside"); fs::write(&outside, "secret").unwrap();
        let dest = root.path().join("export");
        symlink(&outside, config.join("settings.json")).unwrap();
        assert!(export(&config, &notes, &dest).is_err()); assert!(!dest.exists());
        fs::remove_file(config.join("settings.json")).unwrap();
        symlink(&outside, notes.join("00000000-0000-4000-8000-000000000001.txt")).unwrap();
        assert!(export(&config, &notes, &dest).is_err()); assert!(!dest.exists());
        fs::remove_file(notes.join("00000000-0000-4000-8000-000000000001.txt")).unwrap();
        symlink(&config, root.path().join("linked")).unwrap();
        assert!(export(&root.path().join("linked"), &notes, &dest).is_err());
        assert!(export(&config, &notes, &root.path().join("linked/export")).is_err());
        assert!(export(&config, &notes, &root.path().join("a/../escape")).is_err());
    }
    #[test]
    fn rejects_large_files_and_existing_symlink_destinations() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config"); let notes = root.path().join("notes");
        fs::create_dir(&config).unwrap(); fs::create_dir(&notes).unwrap();
        let dest = root.path().join("export");
        fs::write(config.join("settings.json"), vec![0; MAX_FILE as usize + 1]).unwrap();
        assert!(export(&config, &notes, &dest).is_err());
        assert!(!dest.exists());
        fs::remove_file(config.join("settings.json")).unwrap();
        symlink(root.path().join("missing"), &dest).unwrap();
        assert!(export(&config, &notes, &dest).is_err());
        assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink());
    }

    #[test]
    fn restore_previews_conflicts_and_never_overwrites_even_after_review() {
        let root = tempfile::tempdir().unwrap();
        let source_config = root.path().join("source-config"); let source_notes = root.path().join("source-notes");
        fs::create_dir(&source_config).unwrap(); fs::create_dir(&source_notes).unwrap();
        fs::write(source_config.join("settings.json"), "backup settings").unwrap();
        fs::write(source_config.join("snippets.json"), "backup snippets").unwrap();
        let note = "00000000-0000-4000-8000-000000000001.txt";
        fs::write(source_notes.join(note), "backup note").unwrap();
        let backup = root.path().join("backup"); export(&source_config, &source_notes, &backup).unwrap();
        let config = root.path().join("target-config"); let notes = root.path().join("target-notes");
        fs::create_dir(&config).unwrap(); fs::create_dir(&notes).unwrap();
        fs::write(config.join("settings.json"), "keep existing").unwrap();
        let preview = preview_restore(&backup, &config, &notes).unwrap();
        assert_eq!(preview.conflicts, vec!["config/settings.json"]);
        assert_eq!(preview.missing.len(), 2);
        fs::write(config.join("snippets.json"), "appeared after review").unwrap();
        let result = restore(&backup, &config, &notes, &preview).unwrap();
        assert_eq!((result.restored, result.conflicts), (1, 2));
        assert_eq!(fs::read_to_string(config.join("settings.json")).unwrap(), "keep existing");
        assert_eq!(fs::read_to_string(config.join("snippets.json")).unwrap(), "appeared after review");
        assert_eq!(fs::read_to_string(notes.join(note)).unwrap(), "backup note");
    }
    #[test]
    fn restore_rejects_modified_or_malformed_backups_without_writes() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config"); let notes = root.path().join("notes");
        fs::create_dir(&config).unwrap(); fs::create_dir(&notes).unwrap();
        fs::write(config.join("settings.json"), "original").unwrap();
        let backup = root.path().join("backup"); export(&config, &notes, &backup).unwrap();
        let target_config = root.path().join("target-config"); let target_notes = root.path().join("target-notes");
        let preview = preview_restore(&backup, &target_config, &target_notes).unwrap();
        fs::write(backup.join("config/settings.json"), "changed").unwrap();
        assert!(restore(&backup, &target_config, &target_notes, &preview).is_err());
        assert!(!target_config.exists());
        fs::write(backup.join("config/unexpected"), "x").unwrap();
        assert!(preview_restore(&backup, &target_config, &target_notes).is_err());
        fs::remove_file(backup.join("config/unexpected")).unwrap();
        fs::remove_file(backup.join("config/settings.json")).unwrap();
        symlink(config.join("settings.json"), backup.join("config/settings.json")).unwrap();
        assert!(preview_restore(&backup, &target_config, &target_notes).is_err());
        fs::write(backup.join("manifest.json"), r#"{"format":"snapx-backup","version":1,"index_included":false,"files":["config/../escape"]}"#).unwrap();
        assert!(preview_restore(&backup, &target_config, &target_notes).is_err());
    }

    #[test]
    fn exports_and_restores_events_with_conflict_and_symlink_protection() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config"); let notes = root.path().join("notes"); let events = root.path().join("events");
        fs::create_dir(&config).unwrap(); fs::create_dir(&notes).unwrap(); fs::create_dir(&events).unwrap();
        let first = "00000000-0000-4000-8000-000000000001.json";
        let second = "00000000-0000-4000-8000-000000000002.json";
        fs::write(events.join(first), "first").unwrap(); fs::write(events.join(second), "second").unwrap();
        let backup = root.path().join("backup"); export_with_events(&config, &notes, Some(&events), &backup).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(backup.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["version"], 2);
        assert_eq!(fs::read_to_string(backup.join("events").join(first)).unwrap(), "first");
        let new_config = root.path().join("new-config"); let new_notes = root.path().join("new-notes"); let new_events = root.path().join("new-events");
        fs::create_dir(&new_events).unwrap(); fs::write(new_events.join(first), "preserve").unwrap();
        let preview = preview_files(&backup_files(&backup).unwrap(), &new_config, &new_notes, Some(&new_events), None).unwrap();
        assert!(preview.conflicts.contains(&format!("events/{first}")));
        assert!(preview.missing.contains(&format!("events/{second}")));
        let result = restore_with_events(&backup, &new_config, &new_notes, Some(&new_events), &preview).unwrap();
        assert_eq!((result.restored, result.conflicts), (1, 1));
        assert_eq!(fs::read_to_string(new_events.join(first)).unwrap(), "preserve");
        assert_eq!(fs::read_to_string(new_events.join(second)).unwrap(), "second");
        fs::remove_file(events.join(first)).unwrap(); symlink(root.path().join("outside"), events.join(first)).unwrap();
        let bad_export = root.path().join("bad-export");
        assert!(export_with_events(&config, &notes, Some(&events), &bad_export).is_err());
        assert!(!bad_export.exists());
        fs::remove_file(backup.join("events").join(first)).unwrap(); symlink(new_events.join(first), backup.join("events").join(first)).unwrap();
        assert!(backup_files(&backup).is_err());
    }

    #[test]
    fn reminder_v3_restores_state_atomically_and_never_replays_past() {
        use chrono::Duration;
        use crate::quick::reminders::{Reminder, Scheduler};
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config"); let notes = root.path().join("notes");
        let events = root.path().join("events"); let reminders = root.path().join("reminders");
        for dir in [&config, &notes, &events, &reminders] { fs::create_dir(dir).unwrap(); }
        let now = chrono::Utc::now();
        let event_id = uuid::Uuid::new_v4().to_string();
        let make = |due| Reminder { id: uuid::Uuid::new_v4().to_string(), event_id: event_id.clone(), title: "Meeting".into(), due_utc: due, completed: false, notified: false };
        let past = make(now - Duration::seconds(5));
        let done = make(now + Duration::hours(2));
        let sent = make(now + Duration::hours(3));
        let collision = make(now + Duration::hours(4));
        for record in [&past, &done, &sent, &collision] { fs::write(reminders.join(format!("{}.json", record.id)), serde_json::to_vec(record).unwrap()).unwrap(); }
        fs::write(reminders.join(format!("{}.done", done.id)), "").unwrap();
        fs::write(reminders.join(format!("{}.notified", sent.id)), "").unwrap();
        let backup = root.path().join("backup");
        export_with_reminders(&config, &notes, Some(&events), Some(&reminders), &backup).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(backup.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["version"], 3);
        let new_config = root.path().join("new-config"); let new_notes = root.path().join("new-notes"); let new_events = root.path().join("new-events"); let new_reminders = root.path().join("new-reminders");
        fs::create_dir(&new_reminders).unwrap();
        let collision_path = new_reminders.join(format!("{}.json", collision.id));
        fs::write(&collision_path, "preserve").unwrap();
        let preview = preview_files(&backup_files(&backup).unwrap(), &new_config, &new_notes, Some(&new_events), Some(&new_reminders)).unwrap();
        assert_eq!(preview.conflicts.len(), 1);
        assert_eq!(preview.missing.len(), 3);
        let restored = restore_with_reminders(&backup, &new_config, &new_notes, Some(&new_events), Some(&new_reminders), &preview).unwrap();
        assert_eq!((restored.restored, restored.conflicts), (3, 1));
        assert_eq!(fs::read_to_string(&collision_path).unwrap(), "preserve");
        fs::remove_file(collision_path).unwrap();
        let loaded = crate::quick::reminders::list(&new_reminders).unwrap();
        assert!(loaded.iter().find(|r| r.id == past.id).unwrap().notified);
        assert!(loaded.iter().find(|r| r.id == done.id).unwrap().completed);
        assert!(loaded.iter().find(|r| r.id == sent.id).unwrap().notified);
        let mut scheduler = Scheduler::new(now - Duration::seconds(10));
        scheduler.poll(&new_reminders, now, |_| panic!("past reminder replayed")).unwrap();
    }
    #[test]
    fn reminder_backup_rejects_orphan_and_symlink_markers() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config"); let notes = root.path().join("notes"); let events = root.path().join("events"); let reminders = root.path().join("reminders");
        for dir in [&config, &notes, &events, &reminders] { fs::create_dir(dir).unwrap(); }
        let id = uuid::Uuid::new_v4();
        fs::write(reminders.join(format!("{id}.done")), "").unwrap();
        assert!(export_with_reminders(&config, &notes, Some(&events), Some(&reminders), &root.path().join("out")).is_err());
        fs::remove_file(reminders.join(format!("{id}.done"))).unwrap();
        symlink("/etc/passwd", reminders.join(format!("{id}.json"))).unwrap();
        assert!(export_with_reminders(&config, &notes, Some(&events), Some(&reminders), &root.path().join("out")).is_err());
    }

}
