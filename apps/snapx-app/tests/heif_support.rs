#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use snapx::embed::{Embedder, Embedding, WorkerError, WorkerInfo};
use snapx::image::{self, HEIF_REFERENCE_LIMITS};
use snapx::indexer::Indexer;
use snapx::model::IndexOptions;
use snapx::query_image;
use snapx::searcher::Searcher;
use snapx::store::{Store, MAIN_FILE};
use snapx::vectors::DIMENSION;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rotated.heic")
}

fn available() -> bool {
    match image::prepare_heif(&fixture(), 1600, HEIF_REFERENCE_LIMITS, &AtomicBool::new(false)) {
        Ok(_) => true,
        Err(error) if std::env::var_os("SNAPX_REQUIRE_HEIF").is_none() => {
            eprintln!("skipped HEIF test: {error}");
            false
        }
        Err(error) => panic!("HEIF support is required for this test: {error}"),
    }
}

#[test]
fn rotated_and_mirrored_heif_is_bounded_private_and_cleaned_up() {
    if !available() { return; }
    let before = std::fs::read(fixture()).unwrap();
    let decoded = image::prepare_heif(&fixture(), 1600, HEIF_REFERENCE_LIMITS, &AtomicBool::new(false)).unwrap();
    assert_eq!((decoded.width, decoded.height), (768, 1024));
    let bitmap = ::image::open(&decoded.path).unwrap().to_rgb8();
    assert_eq!(bitmap.dimensions(), (768, 1024));
    // The container rotates and mirrors the fixture: the yellow sun is at the lower left.
    let sun = bitmap.get_pixel(180, 780).0;
    let sky = bitmap.get_pixel(180, 200).0;
    assert!(sun[0] > 190 && sun[1] > 170 && sun[2] < 180, "{sun:?}");
    assert!(sky[2] > sky[0], "{sky:?}");
    let temporary = decoded.path.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(temporary.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }
    drop(decoded);
    assert!(!temporary.exists());
    assert_eq!(std::fs::read(fixture()).unwrap(), before);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("photo[not-options].HEIF");
    std::fs::copy(fixture(), &path).unwrap();
    assert!(image::prepare_heif(&path, 100, HEIF_REFERENCE_LIMITS, &AtomicBool::new(false)).is_ok());
    let strict = image::HeifLimits { pixels: 500_000, ..HEIF_REFERENCE_LIMITS };
    assert!(image::prepare_heif(&path, 100, strict, &AtomicBool::new(false)).unwrap_err().to_string().contains("dimensions"));
    let broken = directory.path().join("broken.heic");
    std::fs::write(&broken, b"broken").unwrap();
    assert!(image::prepare_heif(&broken, 100, HEIF_REFERENCE_LIMITS, &AtomicBool::new(false)).is_err());
    let huge = directory.path().join("large.heic");
    std::fs::File::create(&huge).unwrap().set_len(HEIF_REFERENCE_LIMITS.bytes + 1).unwrap();
    assert!(image::prepare_heif(&huge, 100, HEIF_REFERENCE_LIMITS, &AtomicBool::new(false)).is_err());
    assert!(image::prepare_heif(&path, 100, HEIF_REFERENCE_LIMITS, &AtomicBool::new(true)).is_err());
}

struct Fake(WorkerInfo);
impl Fake {
    fn new() -> Self {
        Self(WorkerInfo { model: "fake".into(), revision: "test".into(), runtime: "test".into(),
            dtype: "f32".into(), dim: DIMENSION, text_only: false, load_seconds: None })
    }
}
impl Embedder for Fake {
    fn info(&self) -> &WorkerInfo { &self.0 }
    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        Ok(texts.iter().map(|_| vec![0.; DIMENSION]).collect())
    }
    fn embed_images(&mut self, paths: &[String], _: u32) -> Result<Vec<Embedding>, WorkerError> {
        for path in paths {
            let bytes = std::fs::read(path).unwrap();
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "HEIF must reach the model as PNG");
        }
        let mut vector = vec![0.; DIMENSION];
        vector[0] = 1.;
        Ok(paths.iter().map(|_| Embedding { vector: Some(vector.clone()), error: None }).collect())
    }
    fn embed_audio(&mut self, _: &[String]) -> Result<Vec<Embedding>, WorkerError> { Ok(vec![]) }
    fn close(&mut self) {}
}

#[test]
fn heif_search_indexes_the_original_and_recovers_a_prior_decoder_failure() {
    if !available() { return; }
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos");
    let index = dir.path().join("index");
    std::fs::create_dir(&photos).unwrap();
    let photo = photos.join("phone.HEIC");
    let bad = photos.join("damaged.heif");
    let embedding_failure = photos.join("embedding-failed.heic");
    std::fs::copy(fixture(), &photo).unwrap();
    std::fs::write(&bad, b"invalid HEIF").unwrap();
    std::fs::copy(fixture(), &embedding_failure).unwrap();
    let original = std::fs::read(&photo).unwrap();
    let store = Store::open(&index, MAIN_FILE).unwrap();
    let mut indexer = Indexer::new(store, IndexOptions::default(), Box::new(|| Ok(Box::new(Fake::new())))).unwrap();
    assert_eq!(indexer.sync(&[photos.clone()]).unwrap().added, 3);
    for row in indexer.store.pending(None, None).unwrap() {
        let detail = if row.path == embedding_failure.to_str().unwrap() { "embedding server failed" }
                     else { "unreadable: not an image" };
        indexer.store.finish(row.id, "failed", Some(detail), &Default::default()).unwrap();
    }
    assert_eq!(indexer.sync(&[photos.clone()]).unwrap().changed, 1);
    let pending = indexer.store.pending(None, None).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].path, photo.to_str().unwrap());
    indexer.run(None, None, &mut || false, &mut |_| {}).unwrap();
    let vector = query_image::embed(&mut Fake::new(), &photo).unwrap();
    let mut searcher = Searcher::new(Store::open(&index, MAIN_FILE).unwrap(), true).unwrap();
    let hits = searcher.search_visual("", &vector, None, 10, -2., false).unwrap();
    assert_eq!(hits.first().unwrap().path, photo.to_str().unwrap());
    assert_eq!(std::fs::read(&photo).unwrap(), original);
    let (_, width, height) = query_image::thumbnail(&photo).unwrap();
    assert_eq!((width, height), (768, 1024));
}

fn command(profile: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_snapx"));
    command.env("SNAPX_ROOT", profile)
        .env("SNAPX_FACE_PYTHON", profile.join("fake-worker"));
    command
}

fn run(profile: &Path, args: &[&str]) -> serde_json::Value {
    let output = command(profile).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn match_photo(mut command: std::process::Command, index: &Path, photo: &Path) -> serde_json::Value {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::time::Duration;
    let mut child = command.args(["serve", "--index"]).arg(index)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(output).read_line(&mut line).map(|_| line);
        let _ = send.send(result);
    });
    writeln!(input, "{}", serde_json::json!({"id":1,"op":"face_matches","image":photo})).unwrap();
    input.flush().unwrap();
    let reply = receive.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
    drop(input);
    let _ = child.kill();
    let _ = child.wait();
    serde_json::from_str(&reply).unwrap()
}

#[test]
fn face_scan_match_name_search_and_preview_use_the_original_heic() {
    use std::os::unix::fs::PermissionsExt;
    if !available() { return; }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let photos = root.join("photos");
    let index = root.join("index");
    std::fs::create_dir_all(photos.join("private")).unwrap();
    std::fs::create_dir_all(root.join("config")).unwrap();
    let path = photos.join("phone.HEIC");
    std::fs::copy(fixture(), &path).unwrap();
    std::fs::copy(fixture(), photos.join("private/hidden.heif")).unwrap();
    let original = std::fs::read(&path).unwrap();
    std::fs::write(root.join("config/settings.json"), serde_json::json!({
        "faces": {"enabled":true,"sources":[{"path":photos}],"excluded":[photos.join("private")]}
    }).to_string()).unwrap();
    let worker = root.join("fake-worker");
    std::fs::write(&worker, r#"#!/usr/bin/python3
import json, struct, sys
print('{"ready":true}', flush=True)
for line in sys.stdin:
    try:
        request = json.loads(line)
        with open(request["path"], "rb") as f:
            header = f.read(24)
        if not header.startswith(b'\x89PNG\r\n\x1a\n') or struct.unpack(">II", header[16:24]) != (768, 1024):
            raise ValueError("worker did not receive oriented PNG")
        print(json.dumps({"faces":[{"box":[0.15,0.70,0.17,0.12],"score":0.95,"vector":[1.0]+[0.0]*127}]}), flush=True)
    except Exception as e:
        print(json.dumps({"error":str(e)}), flush=True)
"#).unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    let index_s = index.to_str().unwrap();
    let scan = run(root, &["faces", "scan", "--index", index_s]);
    assert_eq!(scan["faces"], 1);
    assert_eq!(scan["failed"], 0);
    let matched = match_photo(command(root), &index, &path);
    assert_eq!(matched["face_matches"][0]["candidates"][0]["id"], 1);
    let name = command(root).args(["faces", "name", "1", "Alice", "--index", index_s]).output().unwrap();
    assert!(name.status.success(), "{}", String::from_utf8_lossy(&name.stderr));
    let found = run(root, &["search", "person: Alice", "--json", "--index", index_s]);
    assert_eq!(found["hits"][0]["path"], path.to_str().unwrap());
    let settings = snapx::faces::Settings::from_value(&serde_json::json!({
        "faces": {"enabled":true,"sources":[{"path":photos}],"excluded":[photos.join("private")]}
    }));
    let people = snapx::faces::Index::read_only(&index).unwrap().unwrap().people(&settings).unwrap();
    let preview = people[0].sample.as_ref().unwrap().preview(42).unwrap();
    let image = ::image::load_from_memory(&preview).unwrap().to_rgb8();
    let center = image.get_pixel(image.width()/2, image.height()/2).0;
    assert!(center[0] > 190 && center[1] > 170 && center[2] < 180, "{center:?}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn missing_heif_decoder_is_reported_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config/settings.json"),
        r#"{"faces":{"enabled":true,"sources":[]}}"#).unwrap();
    let decoder = bin.join("vipsheader");
    std::fs::write(&decoder, "#!/bin/sh\nprintf 'HEVC decoder unavailable\\n' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(decoder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let mut host = command(root);
    host.env("PATH", std::env::join_paths(paths).unwrap());
    let reply = match_photo(host, &root.join("index"), &fixture());
    let error = reply["error"].as_str().unwrap();
    assert!(error.contains("HEIC/HEIF") && error.contains("HEVC decoder"), "{error}");
}
