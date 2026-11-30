//! Metadata-only check before reading macOS File Provider placeholders.
use std::path::Path;

pub fn online_only(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // SF_DATALESS, from Darwin sys/stat.h. Never infer this from allocated blocks:
        // sparse files and empty local files can also have no blocks.
        std::fs::symlink_metadata(path).is_ok_and(|info| dataless_file(info.is_file(), info.st_flags()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(target_os = "macos", test))]
fn dataless_file(is_file: bool, flags: u32) -> bool {
    // A File Provider directory can be dataless while containing downloaded files.
    // Enumerating its metadata must remain possible without opening file contents.
    is_file && flags & 0x4000_0000 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dataless_directories_do_not_hide_downloaded_descendants() {
        assert!(dataless_file(true, 0x4000_0000));
        assert!(!dataless_file(false, 0x4000_0000));
        assert!(!dataless_file(true, 0));
        assert!(!dataless_file(true, 0x20));
    }
    #[test]
    fn local_empty_and_sparse_files_are_not_cloud_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.txt");
        let file = std::fs::File::create(&path).unwrap();
        assert!(!online_only(&path));
        file.set_len(1_000_000).unwrap();
        assert!(!online_only(&path));
        assert!(!online_only(&dir.path().join("missing")));
    }
}
