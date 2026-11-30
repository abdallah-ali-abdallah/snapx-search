//! Read-only source statistics. File types and source ownership are independent dimensions.
use serde_json::Value;
use snapx_config::{macos_sources, protocol::string_values};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileCounts {
    pub indexed: u64,
    pub pending: u64,
    pub failed: u64,
    pub skipped: u64,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudStats {
    pub files: FileCounts,
    pub folders: usize,
    pub online_only: usize,
    pub downloaded: usize,
    pub inaccessible: usize,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MicrosoftSources {
    pub supported: bool,
    pub onedrive_enabled: bool,
    pub onedrive: Option<CloudStats>,
    pub onedrive_error: Option<String>,
}

pub fn read(index: &Path, settings: &Value) -> MicrosoftSources {
    let mut stats = MicrosoftSources {
        supported: cfg!(target_os = "macos"),
        ..Default::default()
    };
    if !stats.supported {
        return stats;
    }
    stats.onedrive_enabled = settings
        .pointer("/remote_cloud/onedrive/enabled")
        .and_then(Value::as_bool)
        == Some(true);
    if stats.onedrive_enabled {
        match cloud_stats(index, settings) {
            Ok(cloud) => stats.onedrive = Some(cloud),
            Err(error) => stats.onedrive_error = Some(error),
        }
    }
    stats
}

fn cloud_stats(index: &Path, settings: &Value) -> Result<CloudStats, String> {
    let roots: Vec<PathBuf> = macos_sources::onedrive_roots(settings)
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if roots.is_empty() {
        return Err("Choose OneDrive folders in Remote cloud server settings.".into());
    }
    let skipped: Vec<_> = string_values(&settings["excluded_folders"])
        .iter()
        .map(|p| crate::paths::expand(p))
        .collect();
    let types = string_values(&settings["excluded_types"]);
    let mut aliases = roots.clone();
    for root in &roots {
        if let Ok(real) = root.canonicalize() {
            if !aliases.contains(&real) {
                aliases.push(real);
            }
        }
    }
    let files = file_counts(&index.join("index.sqlite"), &aliases, &skipped, &types)
        .map_err(|e| e.to_string())?;
    let options = snapx::model::IndexOptions {
        excluded_folders: skipped
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        excluded_extensions: types.into_iter().collect(),
        ..Default::default()
    };
    // Metadata only for placeholders; crawler classification never opens a dataless file.
    let scan = snapx::crawler::crawl(&roots, &options);
    Ok(CloudStats {
        files,
        folders: roots.len(),
        online_only: scan.online_only.len(),
        downloaded: scan.candidates.len(),
        inaccessible: scan.inaccessible.len(),
    })
}

fn file_counts(
    file: &Path,
    roots: &[PathBuf],
    skipped: &[PathBuf],
    types: &[String],
) -> rusqlite::Result<FileCounts> {
    let mut counts = FileCounts::default();
    if !file.is_file() {
        return Ok(counts);
    }
    let db = snapx::store::open_read_only_connection(file, Duration::from_secs(2))?;
    let mut query = db.prepare("SELECT path,state FROM files")?;
    for row in query.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (path, state) = row?;
        let path = Path::new(&path);
        if !roots.iter().any(|root| path.starts_with(root))
            || skipped.iter().any(|root| path.starts_with(root))
        {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                types
                    .iter()
                    .any(|t| t.trim_start_matches('.').eq_ignore_ascii_case(ext))
            })
        {
            continue;
        }
        match state.as_str() {
            "done" | "partial" => counts.indexed += 1,
            "pending" => counts.pending += 1,
            "failed" => counts.failed += 1,
            _ => counts.skipped += 1,
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "macos")]
    fn enabled_onedrive_snapshot_combines_read_only_database_counts_and_local_availability() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("OneDrive-Work"); std::fs::create_dir(&folder).unwrap();
        let path = folder.join("invoice.txt"); std::fs::write(&path, "downloaded invoice fixture").unwrap();
        let file = dir.path().join("index.sqlite"); let db = rusqlite::Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT,state TEXT)").unwrap();
        db.execute("INSERT INTO files VALUES(?,'done')",[path.to_string_lossy().as_ref()]).unwrap(); drop(db);
        let before = std::fs::read(&file).unwrap();
        let stats = read(dir.path(), &serde_json::json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":[folder]}}}));
        let cloud = stats.onedrive.unwrap();
        assert_eq!(cloud.files.indexed,1); assert_eq!(cloud.downloaded,1);
        assert_eq!((cloud.online_only,cloud.inaccessible),(0,0));
        assert!(stats.onedrive_error.is_none());
        assert_eq!(std::fs::read(file).unwrap(),before,"opening the source dashboard must not write the database");
    }
    #[test]
    fn source_counts_respect_boundaries_overlaps_exclusions_and_literal_path_characters() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.sqlite");
        let db = rusqlite::Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE files(path TEXT,state TEXT); INSERT INTO files VALUES
            ('/cloud/OneDrive_%/one.pdf','done'),('/cloud/OneDrive_%/nested/two.txt','partial'),
            ('/cloud/OneDrive_%/waiting.docx','pending'),('/cloud/OneDrive_%/bad.pdf','failed'),
            ('/cloud/OneDrive_%/skip.png','skipped'),('/cloud/OneDrive_%/excluded/hidden.pdf','done'),
            ('/cloud/OneDrive_%/filtered.zip','done'),('/cloud/OneDrive_%other/sibling.pdf','done'),
            ('/cloud/OneDrive-ab/other.pdf','done');").unwrap();
        drop(db);
        let counts = file_counts(
            &file,
            &[
                "/cloud/OneDrive_%".into(),
                "/cloud/OneDrive_%/nested".into(),
            ],
            &["/cloud/OneDrive_%/excluded".into()],
            &["ZIP".into()],
        )
        .unwrap();
        assert_eq!(
            counts,
            FileCounts {
                indexed: 2,
                pending: 1,
                failed: 1,
                skipped: 1
            }
        );
        assert_eq!(
            file_counts(&dir.path().join("missing"), &[], &[], &[]).unwrap(),
            FileCounts::default()
        );
        assert!(!dir.path().join("missing").exists());
    }
    #[test]
    fn disabled_sources_do_not_probe_files() {
        let dir = tempfile::tempdir().unwrap();
        let stats = read(dir.path(), &serde_json::json!({}));
        assert!(!stats.onedrive_enabled);
        assert!(stats.onedrive.is_none());
        assert!(stats.onedrive_error.is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
