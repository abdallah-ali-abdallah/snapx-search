//! Snapx's engine: finds the files in the chosen folders, reads them (text, pages, pictures, sound, video, code),
//! embeds them with EmbeddingGemma 2 on llama.cpp, keeps them in one SQLite index, and searches it by meaning and by
//! words.

pub mod code;
pub mod comic;
pub mod crawler;
pub mod cloud_files;
pub mod docs;
pub mod djvu;
pub mod embed;
pub mod embedded;
pub mod epub;
mod epub_native;
pub mod estimator;
pub mod file_metadata;
pub mod fs_ops;
pub mod geo_download;
pub mod geo_location;
pub mod geo_regions;
pub mod faces;
pub mod folders;
pub mod http_embed;
mod heif_process;
pub mod image;
pub mod intent;
pub mod index_access;
pub mod indexer;
#[cfg(feature = "native")]
pub mod llama;
pub mod media;
pub use snapx_config::local_url;
pub mod location_index;
pub mod map_sizes;
pub mod launcher_runtime;
pub mod lexicon;
pub mod model;
pub mod model_files;
pub mod natural_query;
pub mod notes;
pub mod offline_maps;
pub mod ocr;
pub use snapx_config::paths;
pub mod pdf;
mod pdf_regions;
mod pdf_sentences;
pub mod place_query;
pub mod place_search;
pub mod query_image;
pub use snapx_config::{protocol, settings};
pub mod query_target;
pub mod rules;
pub mod searcher;
pub mod spawn_guard;
pub mod storage;
pub mod store;
pub mod text;
pub mod tools;
pub mod vectors;

pub mod backup;
pub mod diagnostics;
pub mod decision;
pub mod search_filters;
