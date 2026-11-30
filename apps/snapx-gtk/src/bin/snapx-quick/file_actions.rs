//! Text representations of a file for clipboard actions.
use gtk4::prelude::*;
use std::path::Path;

#[derive(Clone, Copy)]
pub enum CopyFileAs { Path, Name, Uri }

pub fn text(path: &str, format: CopyFileAs) -> String {
    match format {
        CopyFileAs::Path => path.to_string(),
        CopyFileAs::Name => Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path).to_string(),
        CopyFileAs::Uri => gtk4::gio::File::for_path(path).uri().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copies_exact_path_name_and_escaped_uri() {
        let path = "/tmp/price #1 & café.txt";
        assert_eq!(text(path, CopyFileAs::Path), path);
        assert_eq!(text(path, CopyFileAs::Name), "price #1 & café.txt");
        assert_eq!(text(path, CopyFileAs::Uri), "file:///tmp/price%20%231%20&%20caf%C3%A9.txt");
    }
}
