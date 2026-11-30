//! A picture as the query, with the real model: the same picture comes first, and text vectors never join a
//! picture-only search. Skipped when the model files aren't installed.

#![cfg(feature = "native")]

use std::path::Path;

use snapx::crawler::Candidate;
use snapx::embed::Embedder;
use snapx::llama::{LlamaEmbedder, LlamaModels};
use snapx::model::{FileKind, Modality, SegmentKind};
use snapx::query_image;
use snapx::searcher::Searcher;
use snapx::store::{Store, MAIN_FILE};

fn candidate(path: &str, kind: FileKind, inode: u64) -> Candidate {
    Candidate { path: path.into(), kind, size: 10, mtime: 1.0, inode, device: 1 }
}

#[test]
fn a_pasted_picture_finds_the_same_picture_and_never_a_text_vector() {
    let Ok(models) = LlamaModels::locate() else { return eprintln!("skipped: no model files") };
    if models.media.is_none() {
        return eprintln!("skipped: no media model");
    }
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    let red = dir.path().join("red.png");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference/photo.jpg"), &photo).unwrap();
    image::RgbImage::from_pixel(512, 512, image::Rgb([220, 30, 40])).save(&red).unwrap();

    let mut embedder = LlamaEmbedder::new(&models, false, None).expect("the model loads");
    let photo_vector = query_image::embed(&mut embedder, &photo).expect("the photo embeds");
    let red_vector = query_image::embed(&mut embedder, &red).expect("the red picture embeds");
    embedder.close();

    let store = Store::open(dir.path(), MAIN_FILE).unwrap();
    let photo_path = photo.to_string_lossy().into_owned();
    let red_path = red.to_string_lossy().into_owned();
    let photo_file = store.insert(&candidate(&photo_path, FileKind::Image, 1)).unwrap();
    store
        .add_segment(photo_file, SegmentKind::Image, Modality::Image, None, None, None, None, Some(&photo_vector))
        .unwrap();
    let red_file = store.insert(&candidate(&red_path, FileKind::Image, 2)).unwrap();
    store.add_segment(red_file, SegmentKind::Image, Modality::Image, None, None, None, None, Some(&red_vector)).unwrap();
    // A text segment with exactly the picture's vector: ordinary meaning search ranks it, picture search must not.
    let text_file = store.insert(&candidate("/text-that-mirrors-the-picture.txt", FileKind::Doc, 3)).unwrap();
    store
        .add_segment(text_file, SegmentKind::Chunk, Modality::Text, Some(1.0), None, Some("mirror"),
                     Some("mirror of the picture"), Some(&photo_vector))
        .unwrap();

    let mut searcher = Searcher::new(store, true).unwrap();
    // The gate is negative so the weaker picture is visible too; production passes 1.0.
    let visual = searcher.search_visual("", &photo_vector, None, 5, -2.0, false).unwrap();
    assert_eq!(visual.first().map(|hit| hit.path.as_str()), Some(photo_path.as_str()), "{visual:?}");
    assert!(visual[0].cosine.is_some_and(|cosine| cosine > 0.99), "{visual:?}");
    assert!(visual.iter().all(|hit| hit.path != "/text-that-mirrors-the-picture.txt"), "{visual:?}");
    assert!(visual.iter().any(|hit| hit.path == red_path), "the other picture is still listed: {visual:?}");

    let all = searcher.search("", Some(&photo_vector), None, 5, 0.0, None, false).unwrap();
    assert!(all.iter().any(|hit| hit.path == "/text-that-mirrors-the-picture.txt"),
            "ordinary meaning search does consider the text vector: {all:?}");

    // The strong/weak split is honest about pictures that don't resemble the query.
    let cosines: Vec<f64> = visual.iter().map(|hit| hit.cosine.unwrap_or(0.0)).collect();
    assert_eq!(
        query_image::strong_matches(&cosines, query_image::StrongPolicy::EMBEDDINGGEMMA_2),
        1,
        "{cosines:?}"
    );
    assert!(Path::new(&photo_path).exists());
}
