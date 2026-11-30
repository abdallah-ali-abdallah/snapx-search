//! Portable backup and restore of the settings, the index databases and the installed offline maps.
//!
//! A backup is one zip file: `snapx-backup.json` (format, versions, per-store schema and SHA-256), the settings as
//! they were, a consistent snapshot of each index store, and every installed country map. Snapshots use SQLite's
//! `VACUUM INTO`, so the write-ahead log is included, the copy is compacted, and the live index is never modified.
//! Map members are hashed while they are streamed into the archive; everything uses maximum Deflate compression.
//!
//! Restore never trusts the archive's layout: only known member names are read, every member is bounded and hashed,
//! each database is `quick_check`ed, and a database made by another schema version is refused instead of being
//! silently rebuilt. A staged restore can be previewed (paths that no longer exist, with mappings) before anything
//! is published. Publication keeps the previous stores and map packs in sibling backup directories, swaps the
//! selected stores and maps, and updates settings last; a failure rolls both back.
//!
//! Paths are stored as absolute text in `files.path` (and `face_files.path`). A restored index from another home
//! folder or machine is corrected with prefix mappings (`/home/user1` → `/home/user2`), matched on path component
//! boundaries with the longest prefix first. Settings path fields get the same treatment.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::offline_maps;
use crate::paths;
use crate::store::{self, Store};

pub const FORMAT: &str = "snapx-backup";
pub const FORMAT_VERSION: u32 = 2;
/// v1 archives predate offline maps and remain readable.
const MIN_FORMAT_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "snapx-backup.json";
pub const SETTINGS_MEMBER: &str = "settings.json";
pub const MAPS_MEMBER_PREFIX: &str = "maps/";
pub const RESTORE_MARKER: &str = "restore-pending.json";

/// Store keys in backup order. The faces database keeps its own schema, so it has no `PRAGMA user_version`.
pub const STORES: [(&str, &str); 3] = [("main", store::MAIN_FILE), ("code", store::CODE_FILE), ("faces", "faces.sqlite")];

const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const MAX_SETTINGS_BYTES: u64 = 8 << 20;
/// A whole backup may not expand past this; each member is also compared with its manifest size.
const MAX_TOTAL_BYTES: u64 = 512 << 30;
const MAX_MAP_BYTES: u64 = 64 << 30;
const MAX_MEMBERS: usize = 512;
const VIRTUAL_NOTE_PREFIX: &str = "joplin://";
/// Maximum Deflate level supported by the archive writer.
const COMPRESSION_LEVEL: i64 = 9;

pub fn store_file(key: &str) -> Option<&'static str> {
    STORES.iter().find(|(candidate, _)| *candidate == key).map(|(_, file)| *file)
}

// MARK: Manifest

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub format_version: u32,
    pub app_version: String,
    pub created_at: String,
    /// The home folder at backup time; the default prefix mapping replaces it on restore.
    pub source_home: String,
    pub index_directory: String,
    /// The map folder at backup time. Informational: restore keeps this machine's folder.
    #[serde(default)]
    pub maps_directory: String,
    #[serde(default)]
    pub settings_included: bool,
    /// Configured source folders from the backed-up settings (for the restore wizard).
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub stores: Vec<StoreSummary>,
    /// Installed country packs. Map areas are a regenerable cache and are not included.
    #[serde(default)]
    pub maps: Vec<MapSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MapSummary {
    pub code: String,
    /// Archive member name, always `maps/<CODE>.mbtiles`.
    pub file: String,
    /// Uncompressed MBTiles bytes.
    pub bytes: u64,
    /// Lower-case hex SHA-256 of the MBTiles bytes.
    pub sha256: String,
}

impl MapSummary {
    pub fn member(code: &str) -> String {
        format!("{MAPS_MEMBER_PREFIX}{code}.mbtiles")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StoreSummary {
    pub key: String,
    pub file: String,
    /// `PRAGMA user_version` (0 for the faces store).
    pub schema: i64,
    /// Uncompressed database bytes.
    pub bytes: u64,
    /// Rows in `files` (or `face_files`).
    pub rows: u64,
    /// Lower-case hex SHA-256 of the database bytes.
    pub sha256: String,
}

impl Manifest {
    pub fn store(&self, key: &str) -> Option<&StoreSummary> {
        self.stores.iter().find(|summary| summary.key == key)
    }

    pub fn map(&self, code: &str) -> Option<&MapSummary> {
        self.maps.iter().find(|summary| summary.code == code)
    }
}

#[derive(Clone, Debug)]
pub struct ExportRequest {
    pub destination: PathBuf,
    pub index_directory: PathBuf,
    pub settings_file: PathBuf,
    /// Store keys to include. Empty with `include_settings = false` and no maps is rejected.
    pub stores: Vec<String>,
    pub include_settings: bool,
    /// Back up installed country packs from this folder.
    pub include_maps: bool,
    pub maps_directory: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Inspection {
    pub manifest: Manifest,
    pub settings: Option<Value>,
    pub archive_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub manifest: Manifest,
    pub bytes: u64,
}

/// Export with a callback for user-visible phases. The callback runs on the calling thread.
pub fn export_with(request: &ExportRequest, progress: &mut dyn FnMut(&str)) -> Result<ExportOutcome> {
    let maps_directory = if request.include_maps {
        let directory = request.maps_directory.as_ref().context("choose the map folder to back up")?;
        if !directory.is_absolute() {
            bail!("the map folder must be an absolute path");
        }
        Some(directory.as_path())
    } else {
        None
    };
    let destination = validate_destination(&request.destination, &request.index_directory, maps_directory)?;
    let parent = destination.parent().context("backup destination has no parent")?;
    let selected = selected_stores(&request.stores)?;

    progress("Reading settings");
    let settings = if request.include_settings {
        let text = match fs::read(&request.settings_file) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", request.settings_file.display())),
        };
        text.map(|bytes| {
            if bytes.len() as u64 > MAX_SETTINGS_BYTES {
                bail!("settings file is too large to back up");
            }
            let value: Value = serde_json::from_slice(&bytes)
                .with_context(|| format!("invalid settings file {}", request.settings_file.display()))?;
            if !value.is_object() {
                bail!("settings must contain a JSON object");
            }
            Ok::<_, anyhow::Error>((bytes, value))
        }).transpose()?
    } else {
        None
    };

    let scratch = Scratch::new(parent, "backup")?;
    let mut snapshots: Vec<(&str, &str, PathBuf, i64, u64)> = Vec::new();
    for key in &selected {
        let key = *key;
        let file = store_file(key).expect("validated store key");
        let source = request.index_directory.join(file);
        if !source.try_exists().with_context(|| format!("cannot inspect {}", source.display()))? {
            continue;
        }
        progress(&format!("Snapshotting {file}"));
        let snapshot = scratch.path().join(format!("{key}-{file}"));
        snapshot_database(&source, &snapshot)?;
        let (schema, rows) = inspect_store(&snapshot, key)?;
        if matches!(key, "main" | "code") && schema > store::SCHEMA_VERSION {
            bail!("{file} was made by a newer Snapx (schema {schema}); update Snapx before backing it up");
        }
        snapshots.push((key, file, snapshot, schema, rows));
    }

    let maps = if let Some(directory) = maps_directory {
        let maps = offline_maps::installed_in(directory)?;
        if maps.is_empty() {
            bail!("no country map packs are installed to back up");
        }
        for map in &maps {
            offline_maps::validate_pack_header(&map.path)
                .with_context(|| format!("cannot back up {}", map.path.display()))?;
            if map.bytes > MAX_MAP_BYTES {
                bail!("{} is too large to back up", map.path.display());
            }
        }
        maps
    } else {
        Vec::new()
    };
    let map_bytes: u64 = maps.iter().map(|map| map.bytes).sum();
    if map_bytes > MAX_TOTAL_BYTES {
        bail!("the selected maps are too large for one backup");
    }
    if maps.len().saturating_add(snapshots.len()).saturating_add(2) > MAX_MEMBERS {
        bail!("too many map packs and index stores for one backup");
    }

    if snapshots.is_empty() && settings.is_none() && maps.is_empty() {
        bail!("nothing to back up: the selected index stores, settings and maps are all missing");
    }

    let roots = settings.as_ref().map(|(_, value)| settings_roots(value)).unwrap_or_default();
    let source_maps = maps_directory.map(|directory| directory.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = parent.join(format!(".{}.{}.tmp", destination.file_name().unwrap().to_string_lossy(), uuid::Uuid::new_v4()));
    let result = (|| -> Result<Manifest> {
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        let mut zip = zip::ZipWriter::new(file).set_auto_large_file();
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(COMPRESSION_LEVEL))
            .unix_permissions(0o600);
        let mut stores = Vec::new();
        let mut map_summaries = Vec::new();
        if let Some((bytes, _)) = &settings {
            progress("Writing settings");
            zip.start_file(SETTINGS_MEMBER, options)?;
            zip.write_all(bytes)?;
        }
        for (key, file, snapshot, schema, rows) in &snapshots {
            progress(&format!("Writing {file}"));
            let (bytes, sha256) = write_zip_member(&mut zip, file, snapshot, options)?;
            stores.push(StoreSummary { key: (*key).to_owned(), file: (*file).to_owned(), schema: *schema, bytes, rows: *rows, sha256 });
        }
        for map in &maps {
            let member = MapSummary::member(&map.country_code);
            progress(&format!("Writing {member}"));
            let (bytes, sha256) = write_zip_member(&mut zip, &member, &map.path, options)?;
            map_summaries.push(MapSummary { code: map.country_code.clone(), file: member, bytes, sha256 });
        }
        let manifest = Manifest {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            source_home: paths::home().to_str().context("the home folder is not UTF-8")?.to_owned(),
            index_directory: request.index_directory.to_str().context("the index folder is not UTF-8")?.to_owned(),
            maps_directory: source_maps,
            settings_included: settings.is_some(),
            roots,
            stores,
            maps: map_summaries,
        };
        progress("Writing manifest");
        zip.start_file(MANIFEST_FILE, options)?;
        zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        progress("Finishing archive");
        let file = zip.finish()?;
        file.sync_all()?;
        Ok(manifest)
    })();
    let manifest = match result {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
    };
    publish_new_file(&temp, &destination)?;
    sync_directory(parent)?;
    let bytes = fs::metadata(&destination)?.len();
    drop(scratch);
    Ok(ExportOutcome { manifest, bytes })
}

/// Stream one member into the archive while hashing it, so large maps are read once.
fn write_zip_member(
    zip: &mut zip::ZipWriter<File>,
    name: &str,
    source: &Path,
    options: zip::write::SimpleFileOptions,
) -> Result<(u64, String)> {
    let mut input = File::open(source).with_context(|| format!("cannot read {}", source.display()))?;
    let bytes = input.metadata()?.len();
    zip.start_file(name, options.large_file(bytes > u32::MAX as u64))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut written = 0_u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        written = written.saturating_add(read as u64);
        if written > bytes {
            bail!("{} changed while it was being backed up", source.display());
        }
        hasher.update(&buffer[..read]);
        zip.write_all(&buffer[..read])?;
    }
    if written != bytes {
        bail!("{} changed while it was being backed up", source.display());
    }
    Ok((written, hex(&hasher.finalize())))
}

pub fn export(request: &ExportRequest) -> Result<ExportOutcome> {
    export_with(request, &mut |_| {})
}

fn selected_stores(requested: &[String]) -> Result<Vec<&'static str>> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for key in requested {
        if store_file(key).is_none() {
            bail!("unknown index store {key}");
        }
        if seen.insert(key.as_str()) {
            selected.push(STORES.iter().find(|(candidate, _)| candidate == key).unwrap().0);
        }
    }
    Ok(selected)
}

fn validate_destination(destination: &Path, index_directory: &Path, maps_directory: Option<&Path>) -> Result<PathBuf> {
    if !destination.is_absolute() || destination.file_name().is_none() {
        bail!("the backup destination must be an absolute file path");
    }
    let parent = destination.parent().context("backup destination has no parent")?;
    if !parent.is_dir() {
        bail!("the backup destination folder does not exist: {}", parent.display());
    }
    let index = paths::standardize(index_directory);
    let target = paths::standardize(destination);
    if target.starts_with(&index) {
        bail!("keep backups outside the index folder so index maintenance never moves them");
    }
    if let Some(maps) = maps_directory {
        if target.starts_with(paths::standardize(maps)) {
            bail!("keep backups outside the map folder so map maintenance never moves them");
        }
    }
    match fs::symlink_metadata(&target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
        Ok(_) => bail!("{} already exists; choose a new backup file", target.display()),
        Err(error) => Err(error.into()),
    }
}

fn snapshot_database(source: &Path, destination: &Path) -> Result<()> {
    let destination = destination.to_str().context("backup paths must be UTF-8")?;
    let connection = Connection::open(source).with_context(|| format!("cannot open {}", source.display()))?;
    connection.busy_timeout(Duration::from_secs(30))?;
    connection.execute("VACUUM INTO ?1", [destination])
        .with_context(|| format!("cannot snapshot {}", source.display()))?;
    Ok(())
}

/// Read-only when possible. A WAL database without its `-shm` sidecar (`SQLite` deletes it on the last close) needs a
/// writable open just to read; Snapx already owns these files.
fn open_database(path: &Path) -> Result<Connection> {
    let db = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) {
        Ok(db) => db,
        Err(_) => Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?,
    };
    db.busy_timeout(Duration::from_secs(10))?;
    Ok(db)
}

/// `PRAGMA quick_check`, schema version and row count of a database that belongs in a backup.
fn inspect_store(path: &Path, key: &str) -> Result<(i64, u64)> {
    let db = open_database(path).with_context(|| format!("cannot open {}", path.display()))?;
    let check: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        bail!("{} failed SQLite quick_check: {check}", path.display());
    }
    let schema: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let table = if key == "faces" { "face_files" } else { "files" };
    let exists: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    let rows = if exists == 1 {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0))? as u64
    } else {
        0
    };
    Ok((schema, rows))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// MARK: Inspect and extract

pub fn inspect(archive: &Path) -> Result<Inspection> {
    let (mut zip, members) = open_archive(archive)?;
    if !members.iter().any(|name| name == MANIFEST_FILE) {
        bail!("this file is not a Snapx backup (no {MANIFEST_FILE})");
    }
    let bytes = read_member(&mut zip, MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let manifest: Manifest = serde_json::from_slice(&bytes).context("invalid backup manifest")?;
    validate_manifest(&manifest)?;
    validate_members(&members, &manifest)?;
    for summary in &manifest.stores {
        if !members.iter().any(|name| name == &summary.file) {
            bail!("backup is missing {}", summary.file);
        }
    }
    for summary in &manifest.maps {
        if !members.iter().any(|name| name == &summary.file) {
            bail!("backup is missing {}", summary.file);
        }
    }
    if !manifest.settings_included && members.iter().any(|name| name == SETTINGS_MEMBER) {
        bail!("backup has settings but its manifest says it does not");
    }
    let settings = if manifest.settings_included {
        let bytes = read_member(&mut zip, SETTINGS_MEMBER, MAX_SETTINGS_BYTES)?;
        let value: Value = serde_json::from_slice(&bytes).context("invalid settings in backup")?;
        if !value.is_object() {
            bail!("settings in the backup must be a JSON object");
        }
        Some(value)
    } else {
        None
    };
    let archive_bytes = fs::metadata(archive)?.len();
    Ok(Inspection { manifest, settings, archive_bytes })
}

fn open_archive(path: &Path) -> Result<(zip::ZipArchive<File>, Vec<String>)> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let zip = zip::ZipArchive::new(file).with_context(|| format!("{} is not a zip archive", path.display()))?;
    let members: Vec<String> = zip
        .file_names()
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .map(|name| name.into_owned())
        .collect();
    if members.len() > MAX_MEMBERS {
        bail!("backup has too many members");
    }
    let mut seen = HashSet::new();
    for name in &members {
        if !seen.insert(name.clone()) {
            bail!("backup contains {name} twice");
        }
    }
    Ok((zip, members))
}

/// Only the manifest and the members it declares may appear in the archive.
fn validate_members(members: &[String], manifest: &Manifest) -> Result<()> {
    let mut allowed: HashSet<&str> = HashSet::new();
    allowed.insert(MANIFEST_FILE);
    allowed.insert(SETTINGS_MEMBER);
    for store in &manifest.stores {
        allowed.insert(store.file.as_str());
    }
    for map in &manifest.maps {
        allowed.insert(map.file.as_str());
    }
    for name in members {
        if !allowed.contains(name.as_str()) {
            bail!("backup contains an unexpected member: {name}");
        }
    }
    Ok(())
}

fn read_member(zip: &mut zip::ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let options = zip::read::ZipReadOptions::new().enforce_header_consistency(true);
    let mut entry = zip.by_name_with_options(name, options).with_context(|| format!("backup is missing {name}"))?;
    if entry.size() > limit {
        bail!("{name} in the backup is too large");
    }
    let mut bytes = Vec::with_capacity(entry.size().min(limit) as usize);
    (&mut entry).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("{name} in the backup is too large");
    }
    Ok(bytes)
}

fn validate_manifest(manifest: &Manifest) -> Result<()> {
    if manifest.format != FORMAT {
        bail!("this file is not a Snapx backup");
    }
    if !(MIN_FORMAT_VERSION..=FORMAT_VERSION).contains(&manifest.format_version) {
        bail!(
            "backup format {} is not supported; this Snapx reads formats {MIN_FORMAT_VERSION} through {FORMAT_VERSION}",
            manifest.format_version
        );
    }
    if manifest.format_version < 2 && !manifest.maps.is_empty() {
        bail!("backup format {} cannot contain offline maps", manifest.format_version);
    }
    let mut seen = HashSet::new();
    let mut total = 0_u64;
    for summary in &manifest.stores {
        let Some(expected) = store_file(&summary.key) else {
            bail!("backup names an unknown index store: {}", summary.key);
        };
        if summary.file != expected {
            bail!("backup store {} has an unexpected file name", summary.key);
        }
        if !seen.insert(summary.key.as_str()) {
            bail!("backup names {} twice", summary.key);
        }
        if summary.bytes > MAX_TOTAL_BYTES {
            bail!("backup store {} is too large", summary.key);
        }
        total = total.saturating_add(summary.bytes);
        if total > MAX_TOTAL_BYTES {
            bail!("backup is too large");
        }
        if summary.sha256.len() != 64 || !summary.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("backup store {} has an invalid checksum", summary.key);
        }
    }
    let mut map_codes = HashSet::new();
    for summary in &manifest.maps {
        if summary.code.len() != 2
            || !summary.code.bytes().all(|b| b.is_ascii_uppercase())
            || crate::geo_location::country_by_code(&summary.code).is_none()
        {
            bail!("backup names an unknown map country: {}", summary.code);
        }
        if summary.file != MapSummary::member(&summary.code) {
            bail!("backup map {} has an unexpected file name", summary.code);
        }
        if !map_codes.insert(summary.code.as_str()) {
            bail!("backup names map {} twice", summary.code);
        }
        if summary.bytes > MAX_MAP_BYTES {
            bail!("backup map {} is too large", summary.code);
        }
        total = total.saturating_add(summary.bytes);
        if total > MAX_TOTAL_BYTES {
            bail!("backup is too large");
        }
        if summary.sha256.len() != 64 || !summary.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("backup map {} has an invalid checksum", summary.code);
        }
    }
    Ok(())
}

/// Extract a backup into a new private directory, verifying every hash and checking every database.
/// The stage is removed if anything fails.
pub fn extract(archive: &Path, stage: &Path) -> Result<Manifest> {
    extract_with(archive, stage, true)
}

/// Extract index stores, settings and optionally maps. Skipping maps avoids
/// staging multi-gigabyte files when only the index is restored.
pub fn extract_with(archive: &Path, stage: &Path, include_maps: bool) -> Result<Manifest> {
    let inspection = inspect(archive)?;
    match fs::symlink_metadata(stage) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => bail!("restore staging folder already exists: {}", stage.display()),
        Err(error) => return Err(error.into()),
    }
    fs::DirBuilder::new().mode(0o700).create(stage)?;
    let result = (|| -> Result<()> {
        let needed = inspection.manifest.stores.iter().map(|store| store.bytes).sum::<u64>()
            .saturating_add(if include_maps { inspection.manifest.maps.iter().map(|map| map.bytes).sum() } else { 0 });
        if let Some(free) = crate::storage::available_bytes(stage) {
            if free < needed {
                bail!(
                    "not enough free space to stage this backup: need {}, {} available",
                    crate::storage::format_bytes(needed),
                    crate::storage::format_bytes(free)
                );
            }
        }
        extract_into(archive, stage, &inspection, include_maps)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    result.map(|_| inspection.manifest)
}

/// Add the archive's maps to a stage that was extracted with `include_maps = false`.
/// Existing, verified map files are left alone, so retrying after an interruption is safe.
pub fn extract_maps(archive: &Path, stage: &Path) -> Result<()> {
    let inspection = inspect(archive)?;
    if inspection.manifest.maps.is_empty() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(stage)
        .with_context(|| format!("restore stage {} is missing", stage.display()))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        bail!("restore stage must be a real folder");
    }
    let stage_manifest: Manifest = serde_json::from_slice(
        &fs::read(stage.join(MANIFEST_FILE)).context("restore stage has no manifest")?,
    ).context("invalid restore manifest")?;
    if stage_manifest.maps != inspection.manifest.maps {
        bail!("the staged restore does not belong to this backup; choose the backup again");
    }
    let maps_dir = stage.join("maps");
    if !maps_dir.exists() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&maps_dir)?;
    }
    let missing = inspection.manifest.maps.iter().try_fold(0_u64, |total, map| {
        let path = stage.join(&map.file);
        Ok::<_, anyhow::Error>(if path.exists() { total } else { total.saturating_add(map.bytes) })
    })?;
    if let Some(free) = crate::storage::available_bytes(&maps_dir) {
        if free < missing {
            bail!(
                "not enough free space to stage the maps: need {}, {} available",
                crate::storage::format_bytes(missing),
                crate::storage::format_bytes(free)
            );
        }
    }
    let (mut zip, _) = open_archive(archive)?;
    for summary in &inspection.manifest.maps {
        let path = stage.join(&summary.file);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.is_file() && metadata.len() == summary.bytes && sha256_file(&path)? == summary.sha256 {
                    continue;
                }
                bail!("{0} in the restore stage changed; discard the stage and choose the backup again", summary.file);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let path = extract_member(&mut zip, stage, &summary.file, summary.bytes, &summary.sha256)?;
        offline_maps::validate_pack_header(&path)
            .with_context(|| format!("{} in the backup is not a usable map", summary.file))?;
    }
    sync_directory(&maps_dir)?;
    Ok(())
}

fn extract_into(archive: &Path, stage: &Path, inspection: &Inspection, include_maps: bool) -> Result<()> {
    let (mut zip, _) = open_archive(archive)?;
    let mut total = 0_u64;
    for summary in &inspection.manifest.stores {
        total = total.saturating_add(summary.bytes);
        if total > MAX_TOTAL_BYTES {
            bail!("backup expands past the allowed size");
        }
        let path = extract_member(&mut zip, stage, &summary.file, summary.bytes, &summary.sha256)?;
        let (actual_schema, _) = inspect_store(&path, &summary.key)?;
        if actual_schema != summary.schema {
            bail!("{} in the backup has schema {actual_schema}, but the manifest says {}", summary.file, summary.schema);
        }
    }
    if include_maps {
        if !inspection.manifest.maps.is_empty() {
            fs::DirBuilder::new().mode(0o700).create(stage.join("maps"))?;
        }
        for summary in &inspection.manifest.maps {
            total = total.saturating_add(summary.bytes);
            if total > MAX_TOTAL_BYTES {
                bail!("backup expands past the allowed size");
            }
            let path = extract_member(&mut zip, stage, &summary.file, summary.bytes, &summary.sha256)?;
            offline_maps::validate_pack_header(&path)
                .with_context(|| format!("{} in the backup is not a usable map", summary.file))?;
        }
    }
    if inspection.manifest.settings_included {
        let bytes = read_member(&mut zip, SETTINGS_MEMBER, MAX_SETTINGS_BYTES)?;
        let path = stage.join(SETTINGS_MEMBER);
        let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        output.write_all(&bytes)?;
        output.sync_all()?;
    }
    let path = stage.join(MANIFEST_FILE);
    let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    output.write_all(&serde_json::to_vec_pretty(&inspection.manifest)?)?;
    output.sync_all()?;
    sync_directory(stage)?;
    Ok(())
}

fn extract_member(
    zip: &mut zip::ZipArchive<File>,
    stage: &Path,
    name: &str,
    bytes: u64,
    sha256: &str,
) -> Result<PathBuf> {
    let options = zip::read::ZipReadOptions::new().enforce_header_consistency(true);
    let mut entry = zip.by_name_with_options(name, options)?;
    if entry.size() != bytes {
        bail!("{name} in the backup has an unexpected size");
    }
    let path = stage.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    let mut hasher = Sha256::new();
    let mut limited = (&mut entry).take(bytes + 1);
    let mut buffer = vec![0_u8; 1 << 20];
    let mut written = 0_u64;
    loop {
        let read = limited.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        written = written.saturating_add(read as u64);
        if written > bytes {
            bail!("{name} in the backup is larger than its manifest says");
        }
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    output.sync_all()?;
    if written != bytes {
        bail!("{name} in the backup is truncated");
    }
    if hex(&hasher.finalize()) != sha256 {
        bail!("{name} failed its checksum; the backup is damaged");
    }
    Ok(path)
}

// MARK: Path mappings

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathMapping {
    pub from: String,
    pub to: String,
}

/// Normalize and order mappings: absolute, no `..`, longest prefix first.
pub fn normalize_mappings(mappings: &[PathMapping]) -> Result<Vec<PathMapping>> {
    let mut seen: HashMap<String, String> = HashMap::new();
    for mapping in mappings {
        let from = absolute_mapping_path(&mapping.from, true)?;
        let to = absolute_mapping_path(&mapping.to, false)?;
        if from == to {
            continue;
        }
        if let Some(previous) = seen.insert(from.clone(), to.clone()) {
            if previous != to {
                bail!("the folder {} is mapped to two different places", from);
            }
        }
    }
    let mut normalized: Vec<PathMapping> =
        seen.into_iter().map(|(from, to)| PathMapping { from, to }).collect();
    normalized.sort_by(|a, b| b.from.len().cmp(&a.from.len()).then_with(|| a.from.cmp(&b.from)));
    Ok(normalized)
}

fn absolute_mapping_path(raw: &str, source: bool) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("path corrections cannot be empty");
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        bail!("path corrections must be absolute: {trimmed}");
    }
    if path.components().any(|part| matches!(part, Component::ParentDir)) {
        bail!("path corrections cannot contain ..: {trimmed}");
    }
    let path = paths::standardize(path);
    let text = path.to_str().context("path corrections must be UTF-8")?;
    if source && text == "/" {
        bail!("a backup cannot remap the whole filesystem");
    }
    Ok(if text == "/" { "/".to_owned() } else { text.trim_end_matches('/').to_owned() })
}

/// The mapped path for the longest matching prefix, respecting path component boundaries.
/// `mappings` must be normalized (longest first).
pub fn map_path(path: &str, mappings: &[PathMapping]) -> Option<String> {
    for mapping in mappings {
        if path == mapping.from {
            return Some(mapping.to.clone());
        }
        if let Some(rest) = path.strip_prefix(&mapping.from) {
            if rest.starts_with('/') {
                return Some(if mapping.to == "/" { rest.to_owned() } else { format!("{}{rest}", mapping.to) });
            }
        }
    }
    None
}

fn mapped(path: &str, mappings: &[PathMapping]) -> String {
    map_path(path, mappings).unwrap_or_else(|| path.to_owned())
}

// MARK: Settings

/// Configured folders that contain indexed content, from the backup's settings.
pub fn settings_roots(settings: &Value) -> Vec<String> {
    let mut roots = Vec::new();
    let mut add = |value: Option<&Value>| {
        if let Some(items) = value.and_then(Value::as_array) {
            for item in items {
                if let Some(path) = item.as_str() {
                    if path.starts_with('/') && !roots.iter().any(|seen: &String| seen == path) {
                        roots.push(path.to_owned());
                    }
                }
            }
        }
    };
    add(settings.get("roots"));
    add(settings.get("code_roots"));
    add(settings.pointer("/notes/obsidian_vaults"));
    add(settings.pointer("/remote_cloud/onedrive/folders"));
    if let Some(sources) = settings.pointer("/faces/sources").and_then(Value::as_array) {
        for source in sources {
            if let Some(path) = source.get("path").and_then(Value::as_str) {
                if path.starts_with('/') && !roots.iter().any(|seen| seen == path) {
                    roots.push(path.to_owned());
                }
            }
        }
    }
    roots
}

/// Rewrite known path fields so a backup made under another home or mount still works. Returns how many values changed.
pub fn remap_settings(settings: &mut Value, mappings: &[PathMapping]) -> Result<usize> {
    let mappings = normalize_mappings(mappings)?;
    let mut changed = 0;
    let mut remap = |value: &mut Value| {
        let Some(text) = value.as_str() else { return };
        let Some(next) = map_path(text, &mappings) else { return };
        if next != text {
            *value = Value::String(next);
            changed += 1;
        }
    };
    for key in ["index_directory", "models_directory", "embedding_model_directory"] {
        if let Some(value) = settings.get_mut(key) {
            remap(value);
        }
    }
    for key in ["roots", "code_roots", "excluded_folders"] {
        if let Some(items) = settings.get_mut(key).and_then(Value::as_array_mut) {
            for item in items {
                remap(item);
            }
        }
    }
    for field in ["/notes/obsidian_vaults", "/remote_cloud/onedrive/folders"] {
        if let Some(items) = settings.pointer_mut(field).and_then(Value::as_array_mut) {
            for item in items { remap(item); }
        }
    }
    if let Some(value) = settings.pointer_mut("/notes/joplin/database") {
        remap(value);
    }
    if let Some(sources) = settings.pointer_mut("/faces/sources").and_then(Value::as_array_mut) {
        for source in sources {
            if let Some(value) = source.get_mut("path") {
                remap(value);
            }
        }
    }
    for pointer in ["/ocr/helper_path", "/ocr/ebook_convert", "/ocr/arabic_tessdata"] {
        if let Some(value) = settings.pointer_mut(pointer) {
            remap(value);
        }
    }
    Ok(changed)
}

/// Deep merge: objects recurse, anything else is replaced by the backup. Used so a restore does not drop settings
/// that only the current machine has.
pub fn merge_json(target: &mut Value, incoming: Value) {
    match (target, incoming) {
        (Value::Object(current), Value::Object(next)) => {
            for (key, value) in next {
                merge_json(current.entry(key).or_insert(Value::Null), value);
            }
        }
        (target, incoming) => *target = incoming,
    }
}

fn read_settings_file(path: &Path) -> Result<Option<Value>> {
    match fs::read(path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .with_context(|| format!("invalid settings file {}", path.display()))?;
            if !value.is_object() {
                bail!("settings must contain a JSON object");
            }
            Ok(Some(value))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write_settings_file(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().context("settings file has no parent")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).mode(0o600).open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("settings are being changed; close all Snapx windows and try again");
    }
    let temp = parent.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & 0o777))?;
        }
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        sync_directory(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

// MARK: Missing-data report

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OrphanReport {
    pub checked: u64,
    pub found: u64,
    pub missing: u64,
    pub missing_bytes: u64,
    pub inaccessible: u64,
    pub virtual_files: u64,
    /// Configured folders: whether they exist and how their indexed files fared.
    pub roots: Vec<RootStatus>,
    /// Missing content grouped under the first folder that does not exist, biggest first.
    pub missing_folders: Vec<FolderOrphans>,
    pub samples: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RootStatus {
    pub path: String,
    pub present: bool,
    pub files: u64,
    pub missing: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderOrphans {
    pub path: String,
    pub files: u64,
    pub bytes: u64,
}

/// Check the live index against what is on disk. Read-only and safe while Snapx runs.
pub fn check_orphans(index_directory: &Path, roots: &[String]) -> Result<OrphanReport> {
    scan_orphans(&index_directory.join(store::MAIN_FILE), roots, &[])
}

/// Check the stores a restore actually published; unrelated current stores are not blamed on the backup.
pub fn check_stores(index_directory: &Path, roots: &[String], stores: &[String]) -> Result<OrphanReport> {
    scan_stores(index_directory, roots, &[], stores)
}

fn scan_stores(index_directory: &Path, roots: &[String], mappings: &[PathMapping], stores: &[String]) -> Result<OrphanReport> {
    let mut report = OrphanReport::default();
    for key in stores {
        let (file, table) = match key.as_str() {
            "main" => (store::MAIN_FILE, "files"),
            "code" => (store::CODE_FILE, "files"),
            "faces" => ("faces.sqlite", "face_files"),
            _ => continue,
        };
        let path = index_directory.join(file);
        if !path.try_exists()? {
            continue;
        }
        let roots = if key == "main" { roots } else { &[] };
        let extra = scan_table_orphans(&path, table, roots, mappings)?;
        if report.roots.is_empty() { report.roots = extra.roots.clone(); }
        merge_orphans(&mut report, extra);
    }
    Ok(report)
}

/// Check every index store Snapx keeps: the main index (with configured roots), the code index and the face index.
pub fn check_all_orphans(index_directory: &Path, roots: &[String]) -> Result<OrphanReport> {
    check_stores(index_directory, roots, &["main".into(), "code".into(), "faces".into()])
}

fn merge_orphans(report: &mut OrphanReport, extra: OrphanReport) {
    report.checked += extra.checked;
    report.found += extra.found;
    report.missing += extra.missing;
    report.missing_bytes += extra.missing_bytes;
    report.inaccessible += extra.inaccessible;
    report.virtual_files += extra.virtual_files;
    for folder in extra.missing_folders {
        if let Some(existing) = report.missing_folders.iter_mut().find(|current| current.path == folder.path) {
            existing.files += folder.files;
            existing.bytes += folder.bytes;
        } else {
            report.missing_folders.push(folder);
        }
    }
    report.missing_folders.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.path.cmp(&b.path)));
    report.missing_folders.truncate(50);
    for sample in extra.samples {
        if report.samples.len() >= 10 { break; }
        if !report.samples.iter().any(|current| current == &sample) {
            report.samples.push(sample);
        }
    }
}

/// Preview a staged restore: map each indexed path through the corrections, then check the disk.
pub fn preview_restore(stage: &Path, roots: &[String], mappings: &[PathMapping]) -> Result<OrphanReport> {
    let mappings = normalize_mappings(mappings)?;
    scan_orphans(&stage.join(store::MAIN_FILE), roots, &mappings)
}

/// Preview every store present in a staged backup, including code and faces.
pub fn preview_restore_all(stage: &Path, roots: &[String], mappings: &[PathMapping]) -> Result<OrphanReport> {
    let mappings = normalize_mappings(mappings)?;
    scan_stores(stage, roots, &mappings, &["main".into(), "code".into(), "faces".into()])
}

fn scan_orphans(database: &Path, roots: &[String], mappings: &[PathMapping]) -> Result<OrphanReport> {
    scan_table_orphans(database, "files", roots, mappings)
}

fn scan_table_orphans(database: &Path, table: &str, roots: &[String], mappings: &[PathMapping]) -> Result<OrphanReport> {
    let mut report = OrphanReport::default();
    let root_paths: Vec<String> = roots.iter().map(|root| mapped(root, mappings)).collect();
    for mapped_root in &root_paths {
        let present = fs::metadata(mapped_root).map(|metadata| metadata.is_dir()).unwrap_or(false);
        report.roots.push(RootStatus { path: mapped_root.clone(), present, files: 0, missing: 0 });
    }
    if !database.try_exists()? {
        for root in &mut report.roots {
            root.present = fs::metadata(&root.path).map(|metadata| metadata.is_dir()).unwrap_or(false);
        }
        return Ok(report);
    }
    let db = open_database(database).with_context(|| format!("cannot read {}", database.display()))?;
    let mut statement = db.prepare(&format!("SELECT path, size FROM {table} ORDER BY path"))?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
    let mut folders: HashMap<PathBuf, (u64, u64)> = HashMap::new();
    let mut directory_cache: HashMap<PathBuf, bool> = HashMap::new();
    for row in rows {
        let (path, size) = row?;
        if table == "files" && path.starts_with(VIRTUAL_NOTE_PREFIX) {
            report.virtual_files += 1;
            continue;
        }
        report.checked += 1;
        let target = mapped(&path, mappings);
        let root_index = root_paths.iter().position(|root| path_is_under(&target, root));
        if let Some(index) = root_index {
            report.roots[index].files += 1;
        }
        let exists = fs::metadata(&target);
        let is_missing = match &exists {
            Ok(metadata) if metadata.is_file() => { report.found += 1; false }
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(_) => { report.inaccessible += 1; false }
        };
        if is_missing {
            count_missing(&mut report, &mut folders, &mut directory_cache, &path, size, root_index);
            if report.samples.len() < 10 {
                report.samples.push(target);
            }
        }
    }
    drop(statement);
    let mut missing_folders: Vec<FolderOrphans> = folders
        .into_iter()
        .map(|(path, (files, bytes))| FolderOrphans { path: path.to_string_lossy().into_owned(), files, bytes })
        .collect();
    missing_folders.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.path.cmp(&b.path)));
    missing_folders.truncate(50);
    report.missing_folders = missing_folders;
    Ok(report)
}

fn count_missing(
    report: &mut OrphanReport,
    folders: &mut HashMap<PathBuf, (u64, u64)>,
    cache: &mut HashMap<PathBuf, bool>,
    path: &str,
    size: i64,
    root_index: Option<usize>,
) {
    report.missing += 1;
    report.missing_bytes += size.max(0) as u64;
    if let Some(index) = root_index {
        report.roots[index].missing += 1;
    }
    let folder = first_missing_ancestor(Path::new(path), cache);
    let entry = folders.entry(folder).or_insert((0, 0));
    entry.0 += 1;
    entry.1 += size.max(0) as u64;
}

fn first_missing_ancestor(path: &Path, cache: &mut HashMap<PathBuf, bool>) -> PathBuf {
    let mut current = path.parent().unwrap_or(path).to_path_buf();
    while let Some(parent) = current.parent() {
        if parent.as_os_str().is_empty() {
            break;
        }
        let exists = *cache.entry(parent.to_path_buf()).or_insert_with(|| fs::metadata(parent).is_ok());
        if exists {
            break;
        }
        current = parent.to_path_buf();
    }
    current
}

fn path_is_under(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    path == root || path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

// MARK: Cleaning missing entries

#[derive(Clone, Debug, Default, Serialize)]
pub struct CleanReport {
    pub removed_files: u64,
    pub removed_bytes: u64,
    pub stores: Vec<CleanStore>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CleanStore {
    pub key: String,
    pub removed: u64,
    pub bytes: u64,
}

/// Delete index rows whose files or folders no longer exist. Source files are never touched.
/// Any configured folder still present keeps being indexed; an unplugged folder's rows are recreated on the next sync.
pub fn clean_missing(index_directory: &Path) -> Result<CleanReport> {
    clean_stores(index_directory, &["main".into(), "code".into(), "faces".into()])
}

/// Clean only the selected stores, so a post-restore prompt never edits unrelated current stores.
pub fn clean_stores(index_directory: &Path, stores: &[String]) -> Result<CleanReport> {
    let mut selected: Vec<&'static str> = Vec::new();
    for key in stores {
        let Some(found) = STORES.iter().find(|(candidate, _)| *candidate == key.as_str()).map(|(candidate, _)| *candidate) else {
            bail!("unknown index store {key}");
        };
        if !selected.contains(&found) {
            selected.push(found);
        }
    }
    // Validate every selected store before deleting anything, so a damaged code or face index cannot leave a
    // half-clean set.
    for key in selected.iter().copied() {
        let path = index_directory.join(store_file(key).unwrap());
        if path.try_exists()? {
            if matches!(key, "main" | "code") {
                ensure_current_schema(&path)?;
            }
            check_database(&path)?;
        }
    }
    let mut report = CleanReport::default();
    for key in selected.iter().copied() {
        if !matches!(key, "main" | "code") {
            continue;
        }
        let file = store_file(key).unwrap();
        let path = index_directory.join(file);
        if !path.try_exists()? {
            continue;
        }
        ensure_current_schema(&path)?;
        let store = Store::open(index_directory, file)?;
        let mut removed = 0_u64;
        let mut bytes = 0_u64;
        let mut missing = Vec::new();
        {
            let mut statement = store.db.prepare("SELECT id, path, size FROM files ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
            })?;
            for row in rows {
                let (id, path, size) = row?;
                if path.starts_with(VIRTUAL_NOTE_PREFIX) {
                    continue;
                }
                if indexed_path_missing(&path) {
                    missing.push((id, size));
                }
            }
        }
        if !missing.is_empty() {
            store.transaction(|| {
                for (id, _) in &missing {
                    store.delete(*id)?;
                }
                Ok(())
            })?;
            removed = missing.len() as u64;
            bytes = missing.iter().map(|(_, size)| (*size).max(0) as u64).sum();
        }
        report.stores.push(CleanStore { key: key.to_owned(), removed, bytes });
        report.removed_files += removed;
        report.removed_bytes += bytes;
    }
    if selected.contains(&"faces") && index_directory.join("faces.sqlite").try_exists()? {
        let (removed, bytes) = clean_faces(&index_directory.join("faces.sqlite"))?;
        report.stores.push(CleanStore { key: "faces".into(), removed, bytes });
        report.removed_files += removed;
        report.removed_bytes += bytes;
    }
    Ok(report)
}

fn indexed_path_missing(path: &str) -> bool {
    match fs::metadata(path) {
        Ok(metadata) => !metadata.is_file(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

fn check_database(path: &Path) -> Result<()> {
    let db = open_database(path)?;
    let check: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        bail!("{} failed SQLite quick_check: {check}", path.display());
    }
    Ok(())
}

fn ensure_current_schema(path: &Path) -> Result<()> {
    let db = open_database(path)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < store::MIN_SCHEMA_VERSION || version > store::SCHEMA_VERSION {
        bail!(
            "{} uses schema {version}, this Snapx supports {} through {}; cleaning is refused so the old index is not discarded. Rebuild it from Database settings, or use the Snapx version that made it",
            path.display(),
            store::MIN_SCHEMA_VERSION,
            store::SCHEMA_VERSION
        );
    }
    Ok(())
}

fn clean_faces(path: &Path) -> Result<(u64, u64)> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    let exists: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'face_files'",
        [],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Ok((0, 0));
    }
    let mut missing = Vec::new();
    {
        let mut statement = db.prepare("SELECT path, size FROM face_files ORDER BY path")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        for row in rows {
            let (path, size) = row?;
            if indexed_path_missing(&path) {
                missing.push((path, size));
            }
        }
    }
    if missing.is_empty() {
        return Ok((0, 0));
    }
    let tx = db.unchecked_transaction()?;
    for (path, _) in &missing {
        tx.execute("DELETE FROM face_files WHERE path = ?1", [path])?;
    }
    tx.commit()?;
    Ok((missing.len() as u64, missing.iter().map(|(_, size)| (*size).max(0) as u64).sum()))
}

// MARK: Restore

#[derive(Clone, Debug)]
pub struct RestoreRequest {
    pub stage: PathBuf,
    pub index_directory: PathBuf,
    pub settings_file: PathBuf,
    pub mappings: Vec<PathMapping>,
    /// Store keys to publish; must exist in the stage manifest.
    pub stores: Vec<String>,
    pub restore_settings: bool,
    /// Keep current settings the backup does not contain. `false` replaces the object.
    pub merge_settings: bool,
    pub restore_maps: bool,
    /// Current map folder. The backup never redirects it.
    pub maps_directory: Option<PathBuf>,
    /// Where to record the completed restore for the app's post-restore check.
    pub marker: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RestoreOutcome {
    pub stores: Vec<String>,
    pub backup_directory: Option<String>,
    pub maps: Vec<String>,
    pub map_backup_directory: Option<String>,
    pub settings_restored: bool,
    pub mappings: usize,
    pub warnings: Vec<String>,
}

/// Publish a staged restore. The caller must hold the exclusive index-access lock.
/// The stage is removed on success; on failure it is kept for retrying.
pub fn apply(request: &RestoreRequest) -> Result<RestoreOutcome> {
    let stage_metadata = fs::symlink_metadata(&request.stage)
        .with_context(|| format!("cannot open restore stage {}", request.stage.display()))?;
    if !stage_metadata.is_dir() || stage_metadata.file_type().is_symlink() {
        bail!("restore stage must be a real folder");
    }
    if !request.index_directory.is_absolute() || !request.settings_file.is_absolute() {
        bail!("restore destinations must be absolute paths");
    }
    let manifest_bytes = fs::read(request.stage.join(MANIFEST_FILE)).context("restore stage has no manifest")?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes).context("invalid restore manifest")?;
    validate_manifest(&manifest)?;
    let selected = selected_stores(&request.stores)?;
    for key in &selected {
        let summary = manifest.store(key).with_context(|| format!("the backup does not contain the {key} index"))?;
        let path = request.stage.join(&summary.file);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("restore stage is missing {}", summary.file))?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("restore stage {} is not a regular file", summary.file);
        }
        if sha256_file(&path)? != summary.sha256 {
            bail!("{} changed after it was extracted; choose the backup again", summary.file);
        }
        let (schema, _) = inspect_store(&path, key)?;
        if *key == "faces" {
            continue;
        }
        if schema > store::SCHEMA_VERSION {
            bail!("the backup's {key} index was made by a newer Snapx (schema {schema})");
        }
        if schema < store::MIN_SCHEMA_VERSION {
            bail!(
                "the backup's {key} index uses schema {schema}; this Snapx can migrate schema {} and newer. \
                 Restore settings only, or restore it with the Snapx version that made the backup.",
                store::MIN_SCHEMA_VERSION
            );
        }
    }
    let mappings = normalize_mappings(&request.mappings)?;

    let maps = if request.restore_maps { manifest.maps.clone() } else { Vec::new() };
    if !maps.is_empty() {
        let directory = request.maps_directory.as_ref().context("choose the map folder to restore into")?;
        if !directory.is_absolute() {
            bail!("the map folder must be an absolute path");
        }
        if directory.exists() && !directory.is_dir() {
            bail!("{} is not a folder", directory.display());
        }
        for summary in &maps {
            let path = request.stage.join(&summary.file);
            let metadata = fs::symlink_metadata(&path)
                .with_context(|| format!("restore stage is missing {}", summary.file))?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                bail!("restore stage {} is not a regular file", summary.file);
            }
            if metadata.len() != summary.bytes {
                bail!("{} has an unexpected size", summary.file);
            }
            if sha256_file(&path)? != summary.sha256 {
                bail!("{} changed after it was extracted; choose the backup again", summary.file);
            }
            offline_maps::validate_pack_header(&path)
                .with_context(|| format!("{} is not a usable map", summary.file))?;
        }
    }

    let settings = if request.restore_settings && manifest.settings_included {
        let path = request.stage.join(SETTINGS_MEMBER);
        match read_settings_file(&path)? {
            Some(mut value) => {
                remap_settings(&mut value, &mappings)?;
                // The restored index lives where this machine keeps its index; never redirect it to the old home.
                if let Some(object) = value.as_object_mut() {
                    object.remove("index_directory");
                }
                Some(value)
            }
            None if manifest.settings_included => bail!("restore stage is missing its settings"),
            None => None,
        }
    } else {
        None
    };

    for key in &selected {
        let file = store_file(key).unwrap();
        match *key {
            "faces" => { apply_face_mappings(&request.stage.join(file), &mappings)?; }
            _ => { apply_index_mappings(&request.stage.join(file), file, &mappings)?; }
        }
    }

    let mut outcome = RestoreOutcome {
        stores: selected.iter().map(|key| (*key).to_owned()).collect(),
        backup_directory: None,
        maps: maps.iter().map(|map| map.code.clone()).collect(),
        map_backup_directory: None,
        settings_restored: settings.is_some(),
        mappings: mappings.len(),
        warnings: Vec::new(),
    };

    let published_maps = if maps.is_empty() {
        None
    } else {
        let directory = request.maps_directory.as_ref().expect("validated map folder");
        let state = publish_maps(&request.stage, directory, &maps)?;
        outcome.map_backup_directory = state.backup_directory.as_ref().map(|path| path.to_string_lossy().into_owned());
        Some(state)
    };

    if !selected.is_empty() {
        if let Err(error) = publish_stores(&request.stage, &request.index_directory, &selected, &mut outcome) {
            let maps_rollback = published_maps.as_ref().map(rollback_maps).transpose();
            if let Err(rollback) = maps_rollback {
                return Err(error.context(format!("the index restore failed, and the map rollback failed: {rollback:#}")));
            }
            return Err(error);
        }
    }
    if let Some(backup) = &outcome.backup_directory {
        if let Err(error) = sync_directory(Path::new(backup)) {
            outcome.warnings.push(format!("could not sync the index backup folder: {error}"));
        }
    }
    if let Some(backup) = &settings {
        let current = read_settings_file(&request.settings_file)?.unwrap_or_else(|| Value::Object(Map::new()));
        let mut final_settings = current;
        if request.merge_settings {
            merge_json(&mut final_settings, backup.clone());
        } else {
            let previous_index = final_settings.get("index_directory").cloned();
            final_settings = backup.clone();
            if let Some(previous_index) = previous_index {
                if let Some(object) = final_settings.as_object_mut() {
                    object.insert("index_directory".into(), previous_index);
                }
            }
        }
        if let Some(object) = final_settings.as_object_mut() {
            // The restored stores live here on this machine, even when the backup came from another home.
            object.insert("index_directory".into(), Value::String(request.index_directory.to_string_lossy().into_owned()));
        }
        if let Err(error) = write_settings_file(&request.settings_file, &final_settings) {
            let store_rollback = if selected.is_empty() {
                Ok(())
            } else {
                restore_previous_stores(&request.index_directory, &outcome.backup_directory, &selected, &request.stage)
            };
            let maps_rollback = match published_maps.as_ref() {
                Some(state) => rollback_maps(state),
                None => Ok(()),
            };
            match (store_rollback, maps_rollback) {
                (Ok(()), Ok(())) => return Err(error.context("settings failed to save; the previous index stores and maps were restored")),
                (Err(stores), Ok(())) => return Err(error.context(format!("settings failed to save; the map rollback succeeded but the index rollback failed: {stores:#}"))),
                (Ok(()), Err(maps)) => return Err(error.context(format!("settings failed to save; the index rollback succeeded but the map rollback failed: {maps:#}"))),
                (Err(stores), Err(maps)) => return Err(error.context(format!("settings failed to save; both rollbacks failed. Index: {stores:#}. Maps: {maps:#}"))),
            }
        }
    }
    if let Some(marker) = &request.marker {
        if let Err(error) = write_marker(marker, &outcome) {
            outcome.warnings.push(format!("could not record the restore for the startup check: {error}"));
        }
    }
    if let Err(error) = fs::remove_dir_all(&request.stage) {
        outcome.warnings.push(format!("could not remove the restore staging folder {}: {error}", request.stage.display()));
    }
    Ok(outcome)
}

fn apply_index_mappings(database: &Path, file: &str, mappings: &[PathMapping]) -> Result<usize> {
    if mappings.is_empty() {
        return Ok(0);
    }
    let directory = database.parent().context("index database has no folder")?;
    let store = Store::open(directory, file)?;
    let mut existing = Vec::new();
    let mut rows = Vec::new();
    {
        let mut statement = store.db.prepare("SELECT id, path FROM files ORDER BY id")?;
        let result = statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        for row in result {
            let (id, path) = row?;
            if let Some(next) = map_path(&path, mappings) {
                if next != path {
                    rows.push((id, next.clone(), path.clone()));
                }
            }
            existing.push(path);
        }
    }
    let updates: Vec<(String, String)> = rows.iter().map(|(_, next, old)| (old.clone(), next.clone())).collect();
    detect_conflicts(&existing, &updates)?;
    if !rows.is_empty() {
        store.transaction(|| {
            for (id, path, _) in &rows {
                store.move_to(*id, path)?;
            }
            Ok(())
        })?;
    }
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    drop(store);
    remove_sidecars(database);
    Ok(rows.len())
}

fn detect_conflicts(existing: &[String], updates: &[(String, String)]) -> Result<()> {
    let moving: HashSet<&str> = updates.iter().map(|(old, _)| old.as_str()).collect();
    let mut targets = HashSet::new();
    let mut duplicates = Vec::new();
    for (_, path) in updates {
        if !targets.insert(path.as_str()) {
            duplicates.push(path.clone());
        }
        if existing.iter().any(|current| current == path) && !moving.contains(path.as_str()) {
            duplicates.push(path.clone());
        }
    }
    if !duplicates.is_empty() {
        duplicates.sort();
        duplicates.dedup();
        let examples = duplicates.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        bail!("path corrections collide with existing indexed files: {examples}");
    }
    Ok(())
}

fn apply_face_mappings(database: &Path, mappings: &[PathMapping]) -> Result<usize> {
    if mappings.is_empty() || !database.try_exists()? {
        return Ok(0);
    }
    let db = Connection::open(database)?;
    db.busy_timeout(Duration::from_secs(10))?;
    let exists: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'face_files'",
        [],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Ok(0);
    }
    let mut updates: Vec<(String, String)> = Vec::new();
    {
        let mut statement = db.prepare("SELECT path FROM face_files ORDER BY path")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            let path = row?;
            if let Some(next) = map_path(&path, mappings) {
                if next != path {
                    updates.push((path, next));
                }
            }
        }
    }
    if updates.is_empty() {
        return Ok(0);
    }
    let existing = db.prepare("SELECT path FROM face_files")?.query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    detect_conflicts(&existing, &updates)?;
    // Foreign keys are disabled so a path can be renamed in both tables; temporary names avoid primary-key swaps.
    db.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let tx = db.unchecked_transaction()?;
    let mut temporaries = Vec::new();
    for (index, (old, _)) in updates.iter().enumerate() {
        let temporary = format!("snapx-remap-{}-{index}", uuid::Uuid::new_v4());
        tx.execute("UPDATE face_appearances SET file = ?1 WHERE file = ?2", [&temporary, old])?;
        tx.execute("UPDATE face_files SET path = ?1 WHERE path = ?2", [&temporary, old])?;
        temporaries.push(temporary);
    }
    for (temporary, (_, new)) in temporaries.iter().zip(&updates) {
        tx.execute("UPDATE face_appearances SET file = ?1 WHERE file = ?2", [new, temporary])?;
        tx.execute("UPDATE face_files SET path = ?1 WHERE path = ?2", [new, temporary])?;
    }
    tx.commit()?;
    Ok(updates.len())
}

fn publish_stores(stage: &Path, index_directory: &Path, selected: &[&str], outcome: &mut RestoreOutcome) -> Result<()> {
    let parent = index_directory.parent().context("index folder has no parent")?;
    fs::create_dir_all(parent)?;
    if index_directory.exists() && !index_directory.is_dir() {
        bail!("{} is not a folder", index_directory.display());
    }
    let backup_directory = parent.join(format!(
        "snapx-index-backup-{}-{}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut published: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| -> Result<()> {
        for key in selected {
            let file = store_file(key).unwrap();
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let source = index_directory.join(format!("{file}{suffix}"));
                if !source.try_exists()? {
                    continue;
                }
                if !backup_directory.exists() {
                    fs::DirBuilder::new().mode(0o700).create(&backup_directory)?;
                }
                let destination = backup_directory.join(format!("{file}{suffix}"));
                move_file(&source, &destination)?;
                moved.push((source, destination));
            }
        }
        fs::create_dir_all(index_directory)?;
        for key in selected {
            let file = store_file(key).unwrap();
            let source = stage.join(file);
            let destination = index_directory.join(file);
            move_file(&source, &destination)?;
            published.push((destination, source));
        }
        sync_directory(index_directory)?;
        Ok(())
    })();
    if let Err(error) = result {
        for (destination, source) in published.iter().rev() {
            let _ = fs::rename(destination, source);
        }
        for (source, destination) in moved.iter().rev() {
            let _ = fs::rename(destination, source);
        }
        return Err(error.context("the index was not changed; the previous stores were rolled back"));
    }
    outcome.backup_directory = backup_directory.exists().then(|| backup_directory.to_string_lossy().into_owned());
    Ok(())
}

/// Previous files and newly published files for one map restore. Both lists
/// are kept so a later index or settings failure can restore the map folder.
struct MapPublish {
    maps_directory: PathBuf,
    backup_directory: Option<PathBuf>,
    published: Vec<(PathBuf, PathBuf)>,
    previous: Vec<(PathBuf, PathBuf)>,
}

fn publish_maps(stage: &Path, maps_directory: &Path, maps: &[MapSummary]) -> Result<MapPublish> {
    if !maps_directory.is_absolute() {
        bail!("the map folder must be an absolute path");
    }
    if maps_directory.exists() && !maps_directory.is_dir() {
        bail!("{} is not a folder", maps_directory.display());
    }
    if !maps_directory.exists() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(maps_directory)?;
    }
    let parent = maps_directory.parent().context("map folder has no parent")?;
    let backup_directory = parent.join(format!(
        "snapx-maps-backup-{}-{}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    let mut state = MapPublish {
        maps_directory: maps_directory.to_path_buf(),
        backup_directory: None,
        published: Vec::new(),
        previous: Vec::new(),
    };
    let result = (|| -> Result<()> {
        for summary in maps {
            let source = stage.join(&summary.file);
            let destination = maps_directory.join(format!("{}.mbtiles", summary.code));
            match fs::symlink_metadata(&destination) {
                Ok(metadata) => {
                    if metadata.is_dir() {
                        bail!("{} is a folder; move it away before restoring that map", destination.display());
                    }
                    if !backup_directory.exists() {
                        fs::DirBuilder::new().mode(0o700).create(&backup_directory)?;
                    }
                    state.backup_directory = Some(backup_directory.clone());
                    let previous = backup_directory.join(format!("{}.mbtiles", summary.code));
                    move_file(&destination, &previous)?;
                    state.previous.push((destination.clone(), previous));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            move_file(&source, &destination)?;
            state.published.push((destination, source));
        }
        sync_directory(maps_directory)?;
        if let Some(backup) = &state.backup_directory {
            sync_directory(backup)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let rollback = rollback_maps(&state);
        return match rollback {
            Ok(()) => Err(error.context("the maps were not changed; the previous packs were restored")),
            Err(rollback) => Err(error.context(format!("the maps could not be published, and the rollback failed: {rollback:#}"))),
        };
    }
    Ok(state)
}

fn rollback_maps(state: &MapPublish) -> Result<()> {
    let mut first_error: Option<anyhow::Error> = None;
    for (destination, source) in state.published.iter().rev() {
        if fs::symlink_metadata(destination).is_ok() {
            if let Err(error) = move_file(destination, source) {
                first_error.get_or_insert(error);
            }
        }
    }
    for (destination, previous) in state.previous.iter().rev() {
        if fs::symlink_metadata(previous).is_ok() {
            if let Err(error) = move_file(previous, destination) {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(backup) = &state.backup_directory {
        let empty = fs::read_dir(backup).map(|mut entries| entries.next().is_none()).unwrap_or(false);
        if empty {
            let _ = fs::remove_dir(backup);
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    sync_directory(&state.maps_directory)?;
    Ok(())
}

fn restore_previous_stores(
    index_directory: &Path,
    backup_directory: &Option<String>,
    selected: &[&str],
    stage: &Path,
) -> Result<()> {
    let backup_directory = backup_directory.as_ref().map(PathBuf::from);
    for key in selected {
        let file = store_file(key).unwrap();
        let live = index_directory.join(file);
        if live.try_exists()? {
            fs::rename(&live, stage.join(file))?;
        }
        if let Some(backup_directory) = &backup_directory {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let previous = backup_directory.join(format!("{file}{suffix}"));
                if previous.try_exists()? {
                    fs::rename(&previous, index_directory.join(format!("{file}{suffix}")))?;
                }
            }
        }
    }
    sync_directory(index_directory)?;
    Ok(())
}

fn move_file(source: &Path, destination: &Path) -> Result<()> {
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            let parent = destination.parent().context("destination has no parent")?;
            let temp = parent.join(format!(".snapx-restore-{}.tmp", uuid::Uuid::new_v4()));
            let result = (|| -> Result<()> {
                let mut input = File::open(source)?;
                let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
                io::copy(&mut input, &mut output)?;
                output.sync_all()?;
                fs::rename(&temp, destination)?;
                fs::remove_file(source)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temp);
            }
            result
        }
        Err(error) => Err(error.into()),
    }
}

fn remove_sidecars(database: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = database.as_os_str().to_os_string();
        name.push(suffix);
        let _ = fs::remove_file(PathBuf::from(name));
    }
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

// MARK: Restore marker

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RestoreMarker {
    pub restored_at: String,
    pub stores: Vec<String>,
    pub backup_directory: Option<String>,
    #[serde(default)]
    pub maps: Vec<String>,
    #[serde(default)]
    pub map_backup_directory: Option<String>,
    pub settings_restored: bool,
}

pub fn restore_marker_path() -> PathBuf {
    paths::state().join(RESTORE_MARKER)
}

pub fn write_marker(path: &Path, outcome: &RestoreOutcome) -> Result<()> {
    let parent = path.parent().context("restore marker has no parent")?;
    fs::create_dir_all(parent)?;
    let value = RestoreMarker {
        restored_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        stores: outcome.stores.clone(),
        backup_directory: outcome.backup_directory.clone(),
        maps: outcome.maps.clone(),
        map_backup_directory: outcome.map_backup_directory.clone(),
        settings_restored: outcome.settings_restored,
    };
    let temp = parent.join(format!(".restore-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(&serde_json::to_vec_pretty(&value)?)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        sync_directory(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn pending_restore() -> Result<Option<RestoreMarker>> {
    match fs::read(restore_marker_path()) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).context("invalid restore marker")?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn clear_restore_marker() -> Result<()> {
    match fs::remove_file(restore_marker_path()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

// MARK: Filesystem helpers

struct Scratch(Option<PathBuf>);
impl Scratch {
    fn new(parent: &Path, tag: &str) -> Result<Self> {
        let path = parent.join(format!(".snapx-{tag}-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(Some(path)))
    }
    fn path(&self) -> &Path {
        self.0.as_deref().expect("scratch is present")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn publish_new_file(source: &Path, destination: &Path) -> Result<()> {
    crate::fs_ops::rename_noreplace(source, destination)
        .context("cannot publish the backup without replacing an existing file")
}

#[cfg(test)]
#[path = "../tests/unit/backup.rs"]
mod tests;
