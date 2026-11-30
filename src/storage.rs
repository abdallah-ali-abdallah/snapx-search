//! Storage usage and byte formatting shared by the settings pages, the backup CLI and the backup engine.

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::offline_maps::{self, MapUsage};
use crate::store;

/// Bytes of one regular file; missing paths and folders are zero.
pub fn file_bytes(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

/// A SQLite store and every sidecar a backup moves with it.
pub fn database_bytes(path: &Path) -> u64 {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            file_bytes(Path::new(&name))
        })
        .sum()
}

/// Free bytes on the filesystem containing `path`, walking up to the nearest existing folder.
pub fn available_bytes(path: &Path) -> Option<u64> {
    let mut current = path;
    while !current.exists() {
        current = current.parent()?;
    }
    let path = CString::new(current.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

/// Binary units, as storage managers use them: 1024 MiB becomes `1.0 GB`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// What Settings → Backup & Restore shows before a backup is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageSizes {
    pub settings_bytes: u64,
    pub main_bytes: u64,
    pub code_bytes: u64,
    pub faces_bytes: u64,
    pub maps: MapUsage,
}

impl StorageSizes {
    pub fn index_bytes(&self) -> u64 {
        self.main_bytes
            .saturating_add(self.code_bytes)
            .saturating_add(self.faces_bytes)
    }

    /// Settings, index stores and country packs; the map area cache is excluded.
    pub fn backup_bytes(&self) -> u64 {
        self.settings_bytes
            .saturating_add(self.index_bytes())
            .saturating_add(self.maps.pack_bytes)
    }
}

/// Read every managed size without opening a database for writing.
pub fn sizes(index_directory: &Path, settings_file: &Path, maps_directory: &Path) -> anyhow::Result<StorageSizes> {
    let main = index_directory.join(store::MAIN_FILE);
    let code = index_directory.join(store::CODE_FILE);
    let faces = index_directory.join("faces.sqlite");
    Ok(StorageSizes {
        settings_bytes: file_bytes(settings_file),
        main_bytes: database_bytes(&main),
        code_bytes: database_bytes(&code),
        faces_bytes: database_bytes(&faces),
        maps: offline_maps::usage(maps_directory)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_units_switch_at_1024() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024 - 1), "1024.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(1023 * 1024 * 1024), "1023.0 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024 + 512 * 1024 * 1024), "3.5 GB");
    }

    #[test]
    fn database_bytes_sum_the_store_and_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("index.sqlite");
        std::fs::write(&db, [1u8; 10]).unwrap();
        std::fs::write(root.path().join("index.sqlite-wal"), [1u8; 20]).unwrap();
        std::fs::write(root.path().join("index.sqlite-shm"), [1u8; 30]).unwrap();
        std::fs::write(root.path().join("index.sqlite-journal"), [1u8; 40]).unwrap();
        assert_eq!(database_bytes(&db), 100);
    }

    #[test]
    fn sizes_include_country_packs_but_not_the_area_cache() {
        let root = tempfile::tempdir().unwrap();
        let index = root.path().join("index");
        std::fs::create_dir_all(&index).unwrap();
        std::fs::write(index.join(crate::store::MAIN_FILE), [1u8; 10]).unwrap();
        std::fs::write(index.join(format!("{}-wal", crate::store::MAIN_FILE)), [1u8; 5]).unwrap();
        let maps = root.path().join("maps");
        std::fs::create_dir_all(maps.join("areas")).unwrap();
        std::fs::write(maps.join("EG.mbtiles"), [1u8; 100]).unwrap();
        std::fs::write(maps.join("DE.mbtiles"), [1u8; 50]).unwrap();
        std::fs::write(maps.join("areas/area-0000000000000001.mbtiles"), [1u8; 70]).unwrap();
        let sizes = sizes(&index, &root.path().join("settings.json"), &maps).unwrap();
        assert_eq!(sizes.main_bytes, 15);
        assert_eq!(sizes.index_bytes(), 15);
        assert_eq!(sizes.maps.pack_count, 2);
        assert_eq!(sizes.maps.pack_bytes, 150);
        assert_eq!(sizes.maps.area_count, 0, "an area without its sidecar is not published");
        assert_eq!(sizes.backup_bytes(), 165);
    }
}
