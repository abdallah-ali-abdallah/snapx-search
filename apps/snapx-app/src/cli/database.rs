//! Offline index relocation and reset. A cooperative lifetime lock excludes Snapx clients.
//! Linux file leases additionally refuse currently open external SQLite users. Other programs,
//! older Snapx versions, and processes using another HOME do not participate in the lock.
use std::{collections::HashSet, fs::{self, File, OpenOptions}, io::{self, Seek, SeekFrom, Write},
    os::{fd::AsRawFd, unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt}},
    path::{Path, PathBuf}, sync::atomic::{AtomicBool, Ordering}};
use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use snapx::{paths, settings::SearchSettings};
use super::Arguments;

const STORES: [(&str, &str); 3] = [("main", "index.sqlite"), ("code", "code.sqlite"), ("faces", "faces.sqlite")];
static LEASE_BREAK: AtomicBool = AtomicBool::new(false);
extern "C" fn lease_break(_: libc::c_int) { LEASE_BREAK.store(true, Ordering::SeqCst); }

struct LeasedFile { path: PathBuf, file: File, dev: u64, ino: u64 }
impl LeasedFile {
    fn open(path: PathBuf) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let flags = libc::O_NOFOLLOW | libc::O_NOATIME;
        #[cfg(not(target_os = "linux"))]
        let flags = libc::O_NOFOLLOW;
        let file = OpenOptions::new().read(true).write(true).custom_flags(flags).open(&path)
            .with_context(|| format!("cannot open {} for exclusive leasing", path.display()))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() { bail!("{} is not a regular file", path.display()); }
        #[cfg(target_os = "linux")]
        {
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETOWN, libc::getpid()) } == -1
                || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) } == -1 {
                bail!("cannot exclusively lease {}: {}. Stop every Snapx and external SQLite user; the filesystem must support leases", path.display(), io::Error::last_os_error());
            }
        }
        // macOS has no equivalent of F_SETLEASE: the identity check in `check()` still
        // notices a replaced or truncated store, but external readers are not refused.
        Ok(Self { path, file, dev: metadata.dev(), ino: metadata.ino() })
    }
    fn check(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        if unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_GETLEASE) } != libc::F_WRLCK {
            bail!("an external process requested access to {}; operation cancelled", self.path.display());
        }
        let metadata = fs::symlink_metadata(&self.path)?;
        if !metadata.is_file() || metadata.dev() != self.dev || metadata.ino() != self.ino {
            bail!("{} changed during the operation", self.path.display());
        }
        Ok(())
    }
}

struct Source {
    directory: PathBuf, identity: Option<(u64, u64)>,
    files: Vec<LeasedFile>, absent: Vec<PathBuf>, _indexer_lock: Option<File>,
}
impl Source {
    fn acquire(dir: &Path) -> Result<Self> {
        LEASE_BREAK.store(false, Ordering::SeqCst);
        // A lease-break signal must not terminate this process before it can leave settings untouched.
        unsafe { libc::signal(libc::SIGIO, lease_break as *const () as libc::sighandler_t); }
        let identity = match fs::symlink_metadata(dir) {
            Ok(metadata) if metadata.is_dir() => Some((metadata.dev(), metadata.ino())),
            Ok(_) => bail!("selected index location is not a directory"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let lock_path = dir.join(".index-service.lock");
        let indexer_lock = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(&lock_path) {
            Ok(file) => {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                    bail!("an indexer is active; stop it before continuing");
                }
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        // Do not create missing stores in the source. Existing stores and sidecars
        // are leased; the shared lifetime protocol covers missing stores for Snapx.
        for (_, name) in STORES {
            if !dir.join(name).exists() && ["-wal", "-journal"].iter().any(|suffix| dir.join(format!("{name}{suffix}")).exists()) {
                bail!("{} has an orphaned SQLite sidecar; source was left untouched", dir.join(name).display());
            }
        }
        let mut files = Vec::new();
        let mut absent = Vec::new();
        for (_, name) in STORES {
            for suffix in ["", "-wal", "-journal", "-shm"] {
                let path = dir.join(format!("{name}{suffix}"));
                match fs::symlink_metadata(&path) {
                    Ok(_) => files.push(LeasedFile::open(path)?),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => absent.push(path),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let source = Self { directory: dir.to_path_buf(), identity, files, absent, _indexer_lock: indexer_lock };
        source.check()?;
        Ok(source)
    }
    fn check(&self) -> Result<()> {
        if LEASE_BREAK.load(Ordering::SeqCst) { bail!("another process requested index access; operation cancelled"); }
        match (self.identity, fs::symlink_metadata(&self.directory)) {
            (Some((dev, ino)), Ok(metadata)) if metadata.is_dir() && metadata.dev() == dev && metadata.ino() == ino => (),
            (None, Err(e)) if e.kind() == io::ErrorKind::NotFound => (),
            _ => bail!("selected index directory changed during the operation"),
        }
        for file in &self.files { file.check()?; }
        for path in &self.absent {
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Ok(_) => bail!("{} appeared during the operation", path.display()),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn copy(&self, stage: &Path, cleared: &HashSet<&str>) -> Result<()> {
        for source in &self.files {
            let name = source.path.file_name().unwrap().to_string_lossy();
            if name.ends_with("-shm") || STORES.iter().any(|(key, db)| cleared.contains(key)
                && (name.as_ref() == *db || name.strip_prefix(*db).is_some_and(|suffix| suffix.starts_with('-')))) { continue; }
            let mut input = source.file.try_clone()?;
            input.seek(SeekFrom::Start(0))?;
            let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(stage.join(name.as_ref()))?;
            io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        }
        Ok(())
    }
}

struct Stage(Option<PathBuf>);
impl Drop for Stage { fn drop(&mut self) { if let Some(path) = self.0.take() { let _ = fs::remove_dir_all(path); } } }


fn source_path(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(resolved) => return Ok(resolved),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e).context("cannot resolve selected index directory"),
    }
    // Collapsing `..` lexically before resolving a symlink can select a different directory.
    if path.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
        bail!("selected index path with .. cannot be resolved safely");
    }
    let path = paths::standardize(path);
    let mut current = path.as_path();
    let mut missing = Vec::new();
    loop {
        match current.canonicalize() {
            Ok(mut resolved) => {
                for name in missing.into_iter().rev() { resolved.push(name); }
                return Ok(resolved);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                missing.push(current.file_name().context("invalid selected index directory")?.to_os_string());
                current = current.parent().context("invalid selected index directory")?;
            }
            Err(e) => return Err(e).context("cannot resolve selected index directory"),
        }
    }
}
fn destination(source: &Path, raw: &str) -> Result<PathBuf> {
    let path = paths::expand(raw);
    if !path.is_absolute() || path.file_name().is_none() { bail!("destination must be an absolute path or ~/ path for a new directory"); }
    let parent = path.parent().unwrap().canonicalize().context("destination parent must already exist")?;
    let dest = parent.join(path.file_name().unwrap());
    let source = source.canonicalize().unwrap_or_else(|_| source.to_path_buf());
    if dest.starts_with(&source) || source.starts_with(&dest) { bail!("destination cannot be the source or inside it"); }
    match fs::symlink_metadata(&dest) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(dest),
        Ok(_) => bail!("destination already exists; choose a new directory"),
        Err(e) => Err(e.into()),
    }
}

fn check_staged(stage: &Path, cleared: &HashSet<&str>) -> Result<()> {
    for (key, name) in STORES {
        if cleared.contains(key) { continue; }
        if !stage.join(name).is_file() { continue; }
        let db = rusqlite::Connection::open(stage.join(name))?;
        let result: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if result != "ok" { bail!("copied {name} failed SQLite quick_check: {result}"); }
    }
    Ok(())
}

fn publish(stage: &Path, dest: &Path) -> Result<()> {
    snapx::fs_ops::rename_noreplace(stage, dest)
        .context("cannot publish destination without replacing an existing directory")?;
    Ok(())
}

fn locked_settings(path: &Path) -> Result<(File, Map<String, Value>)> {
    let parent = path.parent().context("settings has no parent")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600).open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 { bail!("settings are being changed; try again after closing Snapx"); }
    let object = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)?.as_object().cloned().context("settings must be an object")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e.into()),
    };
    Ok((lock, object))
}

fn save_settings(path: &Path, object: &Map<String, Value>) -> Result<()> {
    let parent = path.parent().unwrap();
    let temp = parent.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        if let Ok(metadata) = fs::metadata(path) { file.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & 0o777))?; }
        file.write_all(&serde_json::to_vec_pretty(object)?)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(temp); }
    result
}

pub fn run(args: &Arguments) -> Result<()> {
    let Some(restart) = args.values.get("--restart") else {
        let message = perform(args)?;
        println!("{message}");
        return Ok(());
    };
    let outcome = perform(args);
    let message = match &outcome {
        Ok(message) => format!("Database maintenance completed.\n{message}"),
        Err(error) => format!("Database maintenance failed: {error:#}\nThe original index was retained."),
    };
    if let Err(error) = snapx::index_access::write_result(&message) {
        eprintln!("Could not save maintenance result: {error:#}\n{message}");
    }
    if let Err(error) = std::process::Command::new(restart).arg("background").spawn() {
        let message = format!("{message}\nCould not restart Snapx: {error}. Please reopen it manually.");
        if let Err(write_error) = snapx::index_access::write_result(&message) { eprintln!("Could not save result: {write_error:#}"); }
        bail!("{message}");
    }
    outcome.map(|_| ())
}

fn perform(args: &Arguments) -> Result<String> {
    if !args.flag("--confirm") { bail!("confirmation required: quit Snapx and other index users, then pass --confirm"); }
    if args.values.keys().any(|x| x != "--restart") || !args.lists.is_empty()
        || args.flags.iter().any(|x| x != "--confirm" && x != "--pause-indexing" && x != "--wait") {
        bail!("invalid database arguments");
    }
    if args.flag("--wait") != args.values.contains_key("--restart") { bail!("--wait and --restart must be used together"); }
    let action = args.positional.first().map(String::as_str).unwrap_or("");
    if !["move", "clear", "rebuild", "clean-missing"].contains(&action) { bail!("usage: snapx database move DEST --confirm | clear [main code faces] --confirm [--pause-indexing] | rebuild --confirm | clean-missing --confirm"); }
    if args.flag("--pause-indexing") && action != "clear" { bail!("--pause-indexing is only valid for clear"); }
    let _access = if args.flag("--wait") {
        snapx::index_access::exclusive_wait(std::time::Duration::from_secs(45))?
    } else { snapx::index_access::exclusive()? };
    let settings_file = paths::settings_file();
    let (_settings_lock, mut settings) = locked_settings(&settings_file)?;
    let selected: SearchSettings = serde_json::from_value(Value::Object(settings.clone()))?;
    let source = source_path(&selected.index())?;
    let mut cleared = HashSet::new();
    if action == "clean-missing" {
        if args.positional.len() > 4 { bail!("clean-missing takes optional store names: main, code, faces"); }
        let mut stores: Vec<String> = args.positional.iter().skip(1).cloned().collect();
        if stores.is_empty() { stores = vec!["main".into(), "code".into(), "faces".into()]; }
        for key in &stores {
            if !STORES.iter().any(|(candidate, _)| *candidate == key.as_str()) { bail!("unknown store {key}"); }
        }
        let report = snapx::backup::clean_stores(&source, &stores)?;
        let stores = report.stores.iter().map(|store| format!("{}: {} removed", store.key, store.removed)).collect::<Vec<_>>().join(", ");
        return Ok(format!(
            "Removed {} missing file(s) ({} bytes) from the index.\n{stores}\nSource files and configured folders were not changed.",
            report.removed_files, report.removed_bytes
        ));
    }
    if action == "clear" {
        if args.positional.len() == 1 { bail!("choose at least one store: main, code or faces"); }
        for name in &args.positional[1..] {
            if !STORES.iter().any(|(key, _)| *key == name.as_str()) { bail!("unknown store {name}"); }
            cleared.insert(name.as_str());
        }
    } else if action == "rebuild" {
        if args.positional.len() != 1 { bail!("rebuild takes no positional arguments"); }
        cleared.extend(["main", "code", "faces"]);
    } else if args.positional.len() != 2 { bail!("move requires one destination"); }
    let target = if action == "move" { args.positional[1].clone() } else {
        source.parent().context("index has no parent")?.join(format!("snapx-index-{}", uuid::Uuid::new_v4())).to_string_lossy().into_owned()
    };
    let dest = destination(&source, &target)?;
    let dest_text = dest.to_str().context("destination must be UTF-8")?.to_owned();
    let source_guard = Source::acquire(&source)?;
    let temp = dest.parent().unwrap().join(format!(".snapx-index-{}.tmp", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&temp)?;
    let mut stage = Stage(Some(temp.clone()));
    source_guard.copy(&temp, &cleared)?;
    check_staged(&temp, &cleared)?;
    source_guard.check()?;
    File::open(&temp)?.sync_all()?;
    publish(&temp, &dest)?;
    File::open(dest.parent().unwrap())?.sync_all().context("destination was staged, but settings were not changed")?;
    stage.0 = None;
    source_guard.check().context("destination was staged but settings were not changed")?;
    let previous_settings = settings.clone();
    settings.insert("index_directory".into(), Value::String(dest_text));
    if action == "rebuild" { settings.insert("launcher_auto_index".into(), Value::Bool(true)); }
    if args.flag("--pause-indexing") { settings.insert("launcher_auto_index".into(), Value::Bool(false)); }
    save_settings(&settings_file, &settings).context("destination was staged, but settings were not changed")?;
    if let Err(error) = source_guard.check() {
        if let Err(rollback) = save_settings(&settings_file, &previous_settings) {
            bail!("external index access interrupted the operation; settings could not be restored: {rollback:#}. Original files remain at {}", source.display());
        }
        return Err(error).context("external index access interrupted the operation; settings were restored");
    }
    let mut message = format!("Index selected: {}\nOriginal retained untouched: {}", dest.display(), source.display());
    if action == "clear" && !args.flag("--pause-indexing") { message.push_str("\nAutomatic indexing, if enabled, may recreate cleared data."); }
    if action == "rebuild" { message.push_str("\nAutomatic indexing was enabled; configured folders and notes will rebuild. Face scans must be started separately."); }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn destination_never_replaces_existing_or_source() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source"); fs::create_dir(&source).unwrap();
        let nested = source.join("new");
        assert!(destination(&source, nested.to_str().unwrap()).is_err());
        assert!(destination(&source, source.to_str().unwrap()).is_err());
        assert!(destination(&source, root.path().to_str().unwrap()).is_err());
        assert!(destination(&source, "relative").is_err());
        assert_eq!(
            destination(&source, root.path().join("new").to_str().unwrap()).unwrap(),
            root.path().canonicalize().unwrap().join("new")
        );
    }
    #[test]
    fn missing_source_resolves_existing_symlink_parent_without_creating_files() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real"); fs::create_dir(&real).unwrap();
        let link = root.path().join("link"); std::os::unix::fs::symlink(&real, &link).unwrap();
        let missing = link.join("missing/index");
        assert_eq!(source_path(&missing).unwrap(), real.canonicalize().unwrap().join("missing/index"));
        assert!(!real.join("missing").exists());
        assert!(source_path(&link.join("../absent")).is_err());
    }
    #[test]
    fn abandoned_stage_is_removed_without_touching_source() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source"); let stage = root.path().join("stage");
        fs::create_dir(&source).unwrap(); fs::create_dir(&stage).unwrap();
        fs::write(source.join("index.sqlite"), b"source").unwrap();
        fs::write(stage.join("partial"), b"partial").unwrap();
        drop(Stage(Some(stage.clone())));
        assert!(!stage.exists());
        assert_eq!(fs::read(source.join("index.sqlite")).unwrap(), b"source");
    }
    #[test]
    fn invalid_copied_database_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        for (_, name) in STORES { fs::write(root.path().join(name), b"not sqlite").unwrap(); }
        assert!(check_staged(root.path(), &HashSet::new()).is_err());
    }
    #[test]
    fn committed_wal_rows_survive_staging_validation() {
        let source = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let path = source.path().join("index.sqlite");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE sample(value INTEGER); INSERT INTO sample VALUES(42);").unwrap();
        fs::copy(&path, stage.path().join("index.sqlite")).unwrap();
        fs::copy(source.path().join("index.sqlite-wal"), stage.path().join("index.sqlite-wal")).unwrap();
        check_staged(stage.path(), &HashSet::new()).unwrap();
        let copy = rusqlite::Connection::open(stage.path().join("index.sqlite")).unwrap();
        assert_eq!(copy.query_row("SELECT value FROM sample", [], |row| row.get::<_, i64>(0)).unwrap(), 42);
    }
    #[test]
    fn publication_never_replaces_existing_destination() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage"); let destination = root.path().join("destination");
        fs::create_dir(&stage).unwrap(); fs::create_dir(&destination).unwrap();
        fs::write(destination.join("keep"), b"unrelated").unwrap();
        assert!(publish(&stage, &destination).is_err());
        assert_eq!(fs::read(destination.join("keep")).unwrap(), b"unrelated");
        assert!(stage.exists());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn active_external_file_user_prevents_lease() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("index.sqlite");
        fs::write(&file, b"unchanged").unwrap();
        let path = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        let mut ready = [0; 2]; let mut done = [0; 2];
        assert_eq!(unsafe { libc::pipe(ready.as_mut_ptr()) }, 0);
        assert_eq!(unsafe { libc::pipe(done.as_mut_ptr()) }, 0);
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            unsafe {
                libc::close(ready[0]); libc::close(done[1]);
                let fd = libc::open(path.as_ptr(), libc::O_RDONLY);
                let byte: u8 = if fd < 0 { 0 } else { 1 };
                libc::write(ready[1], (&byte as *const u8).cast(), 1);
                let mut byte = 0_u8;
                libc::read(done[0], (&mut byte as *mut u8).cast(), 1);
                libc::_exit(if fd < 0 { 1 } else { 0 });
            }
        }
        unsafe { libc::close(ready[1]); libc::close(done[0]); }
        let mut byte = 0_u8;
        assert_eq!(unsafe { libc::read(ready[0], (&mut byte as *mut u8).cast(), 1) }, 1);
        let result = LeasedFile::open(file.clone());
        unsafe { libc::write(done[1], (&byte as *const u8).cast(), 1); libc::close(done[1]); libc::close(ready[0]); }
        let mut status = 0;
        unsafe { libc::waitpid(child, &mut status, 0); }
        assert_eq!(byte, 1);
        assert!(result.is_err());
        assert_eq!(fs::read(file).unwrap(), b"unchanged");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn lease_break_request_cancels_before_publication() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("index.sqlite");
        fs::write(&file, b"unchanged").unwrap();
        // Keep the process-wide handler installed: restoring SIG_DFL would let a late
        // lease break terminate the whole parallel test process.
        unsafe { libc::signal(libc::SIGIO, lease_break as *const () as libc::sighandler_t); }
        let source = match Source::acquire(root.path()) {
            Ok(source) => source,
            Err(error) => {
                // Unsupported leases must fail closed rather than permit an unguarded copy.
                assert!(format!("{error:#}").contains("exclusive"));
                assert_eq!(fs::read(file).unwrap(), b"unchanged");
                return;
            }
        };
        let path = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        let mut ready = [0; 2];
        assert_eq!(unsafe { libc::pipe(ready.as_mut_ptr()) }, 0);
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            unsafe {
                libc::close(ready[0]);
                // A fork inherits the lease's open file description; close it so
                // dropping the parent's guard can actually release the lease.
                for leased in &source.files { libc::close(leased.file.as_raw_fd()); }
                let byte = 1_u8;
                libc::write(ready[1], (&byte as *const u8).cast(), 1);
                // This blocks until the source lease is released.
                let fd = libc::open(path.as_ptr(), libc::O_RDONLY);
                if fd >= 0 { libc::close(fd); }
                libc::_exit(if fd < 0 { 1 } else { 0 });
            }
        }
        unsafe { libc::close(ready[1]); }
        let mut byte = 0_u8;
        assert_eq!(unsafe { libc::read(ready[0], (&mut byte as *mut u8).cast(), 1) }, 1);
        unsafe { libc::close(ready[0]); }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let interrupted = loop {
            if source.check().is_err() { break true; }
            if std::time::Instant::now() >= deadline { break false; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        drop(source);
        let mut status = 0;
        unsafe { libc::waitpid(child, &mut status, 0); }
        assert_eq!(byte, 1);
        assert!(interrupted, "the lease break must prevent publication");
        assert_eq!(fs::read(file).unwrap(), b"unchanged");
    }
    #[test]
    fn settings_lock_rejects_bad_json_without_replacing_it() {
        let root = tempfile::tempdir().unwrap(); let path = root.path().join("settings.json");
        fs::write(&path, b"bad json").unwrap();
        assert!(locked_settings(&path).is_err());
        let mut text = String::new(); File::open(path).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "bad json");
    }
}
