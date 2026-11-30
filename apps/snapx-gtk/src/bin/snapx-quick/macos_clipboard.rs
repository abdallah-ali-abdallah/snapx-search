//! Eager native file URLs survive panel dismissal and work in Finder and AppKit apps.
use gtk4::{gdk, prelude::*};
use std::ffi::{c_char, CString};

unsafe extern "C" {
    fn snapx_macos_copy_files(paths: *const *const c_char, count: usize, png: *const u8, png_length: usize) -> i32;
}

pub(super) fn copy_files(paths: &[String], image: Option<&gdk::Texture>) -> Result<(), String> {
    let strings = paths.iter().map(|path| CString::new(path.as_str()))
        .collect::<Result<Vec<_>, _>>().map_err(|_| "Invalid file path".to_string())?;
    let pointers: Vec<_> = strings.iter().map(|path| path.as_ptr()).collect();
    let png = image.map(|texture| texture.save_to_png_bytes());
    let bytes = png.as_ref().map(|bytes| bytes.as_ref()).unwrap_or(&[]);
    // All referenced strings and image bytes stay alive until AppKit has copied them.
    let copied = unsafe { snapx_macos_copy_files(pointers.as_ptr(), pointers.len(), bytes.as_ptr(), bytes.len()) };
    if copied == 1 { Ok(()) } else { Err("Could not copy files to the macOS clipboard".into()) }
}
