//! Native EPUB extraction: bounded package, reading-order and markup parsing.
#[path = "epub_native_archive.rs"] mod archive;
#[path = "epub_native_markup.rs"] mod markup;
#[path = "epub_native_reader.rs"] pub mod reader;
