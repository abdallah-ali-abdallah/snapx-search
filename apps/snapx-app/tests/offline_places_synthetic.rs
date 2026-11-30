//! End-to-end offline location searches over actual JPEG EXIF and an isolated index.
//! The tiny OSM polygon is deliberately synthetic: it exercises geometry handling,
//! not the real administrative boundary of Madinat Nasr.
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::AtomicBool;

use serde_json::{json, Value};
use snapx::file_metadata;
use snapx::geo_location::{describe_coordinates, Coordinates};
use snapx::indexer::Indexer;
use snapx::model::IndexOptions;
use snapx::place_search::{import_pbf, resolve_exact};
use snapx::searcher::{SearchEligibility, Searcher};
use snapx::store::{Store, MAIN_FILE};

const CHILD: &str = "SNAPX_SYNTHETIC_LOCATIONS_CHILD";

// JPEG APP1 / little-endian TIFF, with genuine EXIF GPS rational DMS fields.
// `bad_ref` and `zero_denominator` deliberately produce invalid metadata.
fn gps_exif(lat: f64, lon: f64, bad_ref: bool, zero_denominator: bool) -> Vec<u8> {
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x8825u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&26u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    let north_south = if lat < 0.0 { b'S' } else { b'N' };
    let east_west = if bad_ref { b'X' } else if lon < 0.0 { b'W' } else { b'E' };
    for (tag, ty, count, value) in [
        (1u16, 2u16, 2u32, u32::from_le_bytes([north_south, 0, 0, 0])),
        (2, 5, 3, 80),
        (3, 2, 2, u32::from_le_bytes([east_west, 0, 0, 0])),
        (4, 5, 3, 104),
    ] {
        tiff.extend_from_slice(&tag.to_le_bytes());
        tiff.extend_from_slice(&ty.to_le_bytes());
        tiff.extend_from_slice(&count.to_le_bytes());
        tiff.extend_from_slice(&value.to_le_bytes());
    }
    tiff.extend_from_slice(&0u32.to_le_bytes());
    for (axis, coordinate) in [lat, lon].into_iter().enumerate() {
        let total = (coordinate.abs() * 3_600_000_000.0).round() as u64;
        let degrees = total / 3_600_000_000;
        let minutes = total % 3_600_000_000 / 60_000_000;
        let seconds_millionths = total % 60_000_000;
        for (numerator, denominator) in [
            (degrees as u32, if axis == 0 && zero_denominator { 0u32 } else { 1 }),
            (minutes as u32, 1),
            (seconds_millionths as u32, 1_000_000),
        ] {
            tiff.extend_from_slice(&numerator.to_le_bytes());
            tiff.extend_from_slice(&denominator.to_le_bytes());
        }
    }
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff);
    app1
}

fn jpeg(seed: u8, width: u32, gps: Option<Vec<u8>>) -> Vec<u8> {
    let height = 24;
    let pixels: Vec<u8> = (0..width * height).flat_map(|i| {
        [seed.wrapping_add(i as u8), (i * 3) as u8, seed.wrapping_mul(11)]
    }).collect();
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut encoded)
        .encode(&pixels, width, height, image::ExtendedColorType::Rgb8).unwrap();
    if let Some(exif) = gps {
        assert_eq!(&encoded[..2], &[0xff, 0xd8]);
        let mut with_exif = encoded[..2].to_vec();
        with_exif.extend_from_slice(&[0xff, 0xe1]);
        with_exif.extend_from_slice(&u16::try_from(exif.len() + 2).unwrap().to_be_bytes());
        with_exif.extend_from_slice(&exif);
        with_exif.extend_from_slice(&encoded[2..]);
        with_exif
    } else {
        encoded
    }
}

// Minimal uncompressed OSM PBF containing one closed, synthetic district way.
fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while n >= 128 { out.push((n as u8) | 128); n >>= 7; }
    out.push(n as u8);
    out
}
fn number(field: u64, n: u64) -> Vec<u8> {
    let mut out = varint(field << 3); out.extend(varint(n)); out
}
fn bytes(field: u64, data: &[u8]) -> Vec<u8> {
    let mut out = varint((field << 3) | 2); out.extend(varint(data.len() as u64)); out.extend(data); out
}
fn zigzag(n: i64) -> u64 { ((n << 1) ^ (n >> 63)) as u64 }
fn packed(values: impl IntoIterator<Item = u64>) -> Vec<u8> {
    values.into_iter().flat_map(varint).collect()
}
fn district_pbf((south, west, north, east): (f64, f64, f64, f64)) -> Vec<u8> {
    let strings = ["", "boundary", "administrative", "admin_level", "9", "name",
        "Madinat an Nasr", "name:ar", "مدينة نصر", "name:en", "Nasr City", "alt_name", "Madinat Nasr"];
    let mut table = Vec::new();
    for s in strings { table.extend(bytes(1, s.as_bytes())); }
    // A synthetic rectangle, not a claim about any real administrative boundary.
    let mut nodes = Vec::new();
    for (id, lat, lon) in [(1, south, west), (2, south, east),
                           (3, north, east), (4, north, west)] {
        let mut node = number(1, zigzag(id));
        node.extend(number(8, zigzag((lat * 1e7_f64).round() as i64)));
        node.extend(number(9, zigzag((lon * 1e7_f64).round() as i64)));
        nodes.extend(bytes(1, &node));
    }
    let mut way = number(1, 101);
    way.extend(bytes(2, &packed([1, 3, 5, 7, 9, 11])));
    way.extend(bytes(3, &packed([2, 4, 6, 8, 10, 12])));
    way.extend(bytes(8, &packed([zigzag(1), zigzag(1), zigzag(1), zigzag(1), zigzag(-3)])));
    let mut ways = Vec::new(); ways.extend(bytes(3, &way));
    let mut primitive = bytes(1, &table);
    primitive.extend(bytes(2, &nodes)); primitive.extend(bytes(2, &ways));
    let blob = bytes(1, &primitive);
    let mut header = bytes(1, b"OSMData"); header.extend(number(3, blob.len() as u64));
    let mut result = (header.len() as u32).to_be_bytes().to_vec();
    result.extend(header); result.extend(blob); result
}

// A subprocess isolates the place-pack API's application data directory.
// Never mutate the test runner's process environment, even temporarily.
#[test]
fn synthetic_offline_places_end_to_end() {
    if let Some(home) = std::env::var_os(CHILD) {
        run_suite(Path::new(&home));
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "synthetic_offline_places_end_to_end", "--nocapture"])
        .env(CHILD, home.path())
        .env("HOME", home.path());
    // Do not inherit model/service overrides from the user's environment.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("SNAPX_") && key.to_string_lossy() != CHILD { command.env_remove(key); }
    }
    command.env("SNAPX_ROOT", home.path().join("profile"));
    let output = command.output().expect("spawn isolated location test");
    assert!(output.status.success(), "isolated location test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

struct Host {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}
impl Host {
    fn new(index: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_snapx"))
            .arg("serve").arg("--index").arg(index)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit())
            .spawn().expect("spawn private search host");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout, id: 0 }
    }
    fn request(&mut self, mut request: Value) -> Value {
        self.id += 1;
        request["id"] = json!(self.id);
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "host exited before reply {request}");
            let reply: Value = serde_json::from_str(&line).expect("JSON-line host reply");
            if reply["id"] == self.id {
                assert!(reply.get("error").is_none(), "host rejected {request}: {reply}");
                return reply;
            }
            assert!(reply.get("event").is_some(), "unexpected host response: {reply}");
        }
    }
    fn geo(&mut self, query: &str) -> Value {
        self.request(json!({"op":"geo_photos", "query":query, "limit":100}))
    }
    fn finish(mut self) {
        assert_eq!(self.request(json!({"op":"quit"}))["ok"], true);
        assert!(self.child.wait().unwrap().success(), "private host failed");
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        // Also reap the host when an assertion above panics.
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn hit_names(reply: &Value) -> BTreeSet<String> {
    reply["hits"].as_array().expect("geo hits array").iter().map(|hit| {
        Path::new(hit["path"].as_str().expect("hit path")).file_name().unwrap().to_string_lossy().into_owned()
    }).collect()
}
fn expected(names: &[&str]) -> BTreeSet<String> { names.iter().map(|s| (*s).to_owned()).collect() }
fn search_names(searcher: &mut Searcher, query: &str) -> BTreeSet<String> {
    let places = resolve_exact(query);
    let (hits, more) = searcher.search_places(&places, None, None, 0, 100, &SearchEligibility::default()).unwrap();
    assert!(!more);
    hits.into_iter().map(|(hit, _)| Path::new(&hit.path).file_name().unwrap().to_string_lossy().into_owned()).collect()
}
fn backfill(indexer: &Indexer) {
    let mut after = 0;
    while indexer.backfill_locations(&mut after, 4, None, &mut || false).unwrap() != 0 {}
}

fn run_suite(home: &Path) {
    let root = home.join("photos");
    let nasr = root.join("nasr");
    std::fs::create_dir_all(&nasr).unwrap();
    let index = home.join("index");
    // Real GeoNames city centers and independent Natural Earth border points;
    // EXIF seconds are encoded to microsecond precision.
    let photos: &[(&str, f64, f64)] = &[
        ("nasr/one.jpg", 30.06667, 31.30000),
        ("nasr/two.jpg", 30.07000, 31.30500),
        ("nasr/screenshot.jpg", 30.05409, 31.34358),
        ("downtown.jpg", 30.06263, 31.24967),
        ("heliopolis.jpg", 30.09100, 31.32600),
        ("berlin.jpg", 52.52437, 13.41053),
        ("tokyo.jpg", 35.68950, 139.69171),
        ("sao-paulo.jpg", -23.54750, -46.63611),
        ("ushuaia.jpg", -54.81084, -68.31591),
        ("strasbourg.jpg", 48.58160, 7.75210),
        ("kehl.jpg", 48.57500, 7.85000),
        ("zero.jpg", 0.0, 0.0),
    ];
    for (i, &(name, lat, lon)) in photos.iter().enumerate() {
        let path = root.join(name);
        std::fs::write(&path, jpeg(i as u8 + 1, 24, Some(gps_exif(lat, lon, false, false)))).unwrap();
        let (got_lat, got_lon) = file_metadata::read_location(&path, "image").unwrap();
        assert!((got_lat.unwrap_or_else(|| panic!("missing latitude for {name}")) - lat).abs() < 1e-8, "latitude for {name}");
        assert!((got_lon.unwrap_or_else(|| panic!("missing longitude for {name}")) - lon).abs() < 1e-8, "longitude for {name}");
    }
    for (name, exif) in [
        ("no-gps.jpg", None),
        ("invalid-reference.jpg", Some(gps_exif(30.06667, 31.3, true, false))),
        ("invalid-latitude.jpg", Some(gps_exif(91.0, 31.3, false, false))),
        ("invalid-rational.jpg", Some(gps_exif(30.06667, 31.3, false, true))),
    ] {
        let path = root.join(name);
        std::fs::write(&path, jpeg(90, 24, exif)).unwrap();
        assert_eq!(file_metadata::read_location(&path, "image").unwrap(), (None, None), "invalid or absent GPS in {name}");
    }
    let mut indexer = Indexer::new(Store::open(&index, MAIN_FILE).unwrap(), IndexOptions::default(),
        Box::new(|| unreachable!("GPS indexing must not load an embedding model"))).unwrap();
    indexer.sync(&[root.clone()]).unwrap();
    backfill(&indexer);
    let indexed: i64 = indexer.store.db.query_row("SELECT count(*) FROM file_gps WHERE status='ok'", [], |r| r.get(0)).unwrap();
    assert_eq!(indexed, photos.len() as i64, "all and only valid GPS pairs must be indexed, including 0,0");
    for &(name, lat, lon) in photos {
        let path = root.join(name).to_string_lossy().into_owned();
        let (stored_lat, stored_lon): (f64, f64) = indexer.store.db.query_row(
            "SELECT g.latitude,g.longitude FROM file_gps g JOIN files f ON f.id=g.file_id WHERE f.path=? AND g.status='ok'",
            [path], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert!((stored_lat - lat).abs() < 1e-8 && (stored_lon - lon).abs() < 1e-8,
            "indexed GPS for {name}: expected {lat},{lon}, got {stored_lat},{stored_lon}");
    }
    let zero = root.join("zero.jpg").to_string_lossy().into_owned();
    let stored_zero: (f64, f64) = indexer.store.db.query_row(
        "SELECT g.latitude,g.longitude FROM file_gps g JOIN files f ON f.id=g.file_id WHERE f.path=? AND g.status='ok'",
        [zero], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(stored_zero, (0.0, 0.0), "0,0 is a valid GPS coordinate, not a missing value");
    let mut searcher = Searcher::new(Store::open(&index, MAIN_FILE).unwrap(), false).unwrap();
    for (query, names) in [
        ("Cairo, Egypt", &["one.jpg", "two.jpg", "screenshot.jpg", "downtown.jpg", "heliopolis.jpg"][..]),
        ("Berlin, Germany", &["berlin.jpg"][..]),
        ("東京, Japan", &["tokyo.jpg"][..]),
        ("São Paulo, Brazil", &["sao-paulo.jpg"][..]),
        ("Ushuaia, Argentina", &["ushuaia.jpg"][..]),
    ] {
        assert_eq!(search_names(&mut searcher, query), expected(names), "wrong cross-city matches for {query}");
    }
    assert!(search_names(&mut searcher, "please find my beautiful pictures").is_empty());
    for (name, code) in [("strasbourg.jpg", Some("FR")), ("kehl.jpg", Some("DE")), ("zero.jpg", None)] {
        let (lat, lon) = file_metadata::read_location(&root.join(name), "image").unwrap();
        let description = describe_coordinates(Coordinates { latitude: lat.unwrap(), longitude: lon.unwrap() });
        assert_eq!(description.country.map(|c| c.code.as_str()), code, "country polygon for {name}");
    }

    let mut host = Host::new(&index);
    let bare = host.geo("مدينة نصر");
    assert_eq!(hit_names(&bare), expected(&["one.jpg", "two.jpg", "screenshot.jpg"]), "Arabic district must include both approximate centers but not central Cairo: {bare}");
    assert!(bare["places"].as_array().unwrap().iter().any(|place| place["approximate"] == true && place["label"].as_str().unwrap_or("").contains("approximate")),
        "the offline point-based fallback must disclose approximate coverage: {bare}");
    for query in ["Madinat an Nasr", "Nasr City", "my photos from مدينة نصر", "صور التقطتها في مدينة نصر"] {
        let reply = host.geo(query);
        assert_eq!(hit_names(&reply), expected(&["one.jpg", "two.jpg", "screenshot.jpg"]), "natural-language location {query}: {reply}");
    }
    for query in ["東京, Japan", "São Paulo, Brazil", "Berlin, Germany"] {
        let reply = host.geo(query);
        let names = match query { "東京, Japan" => &["tokyo.jpg"][..], "São Paulo, Brazil" => &["sao-paulo.jpg"][..], _ => &["berlin.jpg"][..] };
        assert_eq!(hit_names(&reply), expected(names), "localized city query {query}: {reply}");
    }
    for query in ["please find my beautiful pictures", "time: Cairo", "code: Berlin"] {
        let reply = host.geo(query);
        assert!(hit_names(&reply).is_empty(), "unrelated query must not acquire location hits: {query}: {reply}");
    }

    let pbf = home.join("synthetic-district.pbf");
    std::fs::write(&pbf, district_pbf((30.060, 31.295, 30.075, 31.312))).unwrap();
    import_pbf(&pbf, "synthetic-district", &AtomicBool::new(false), |_| {}).unwrap();
    for query in ["مدينة نصر", "Madinat an Nasr", "Nasr City", "Madinat Nasr"] {
        let reply = host.geo(query);
        assert_eq!(hit_names(&reply), expected(&["one.jpg", "two.jpg"]), "district polygon isolation for {query}: {reply}");
        assert!(reply["places"].as_array().unwrap().iter().any(|p| p["approximate"] == false), "installed polygon should be identified as geometry: {reply}");
        for hit in reply["hits"].as_array().unwrap() {
            assert!(hit["locations"].as_array().unwrap().iter().any(|location| location["relation"] == "inside"), "fixture polygon must supply an exact inside match: {hit}");
        }
    }
    let filter = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "filters":{"version":1,"folders":[nasr]}}));
    assert_eq!(hit_names(&filter), expected(&["one.jpg", "two.jpg", "screenshot.jpg"]), "folder filter must precede location pagination");
    let wrong_kind = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "kinds":["pdf"]}));
    assert!(hit_names(&wrong_kind).is_empty());
    let wrong_extension = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "extensions":["png"]}));
    assert!(hit_names(&wrong_extension).is_empty());
    let first = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "offset":0, "limit":2}));
    let second = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "offset":2, "limit":2}));
    let third = host.request(json!({"op":"geo_photos", "query":"Cairo, Egypt", "offset":4, "limit":2}));
    assert_eq!(first["more_available"], true);
    assert_eq!(second["more_available"], true);
    assert_eq!(third["more_available"], false);
    let first_names = hit_names(&first); let second_names = hit_names(&second); let third_names = hit_names(&third);
    assert!(first_names.is_disjoint(&second_names) && first_names.is_disjoint(&third_names) && second_names.is_disjoint(&third_names));
    let combined = first_names.union(&second_names).cloned().collect::<BTreeSet<_>>();
    assert_eq!(combined.union(&third_names).cloned().collect::<BTreeSet<_>>(), expected(&["one.jpg", "two.jpg", "screenshot.jpg", "downtown.jpg", "heliopolis.jpg"]));

    // No stale result may be served even before the crawler has observed a changed file.
    let moved = nasr.join("one.jpg");
    std::fs::write(&moved, jpeg(203, 37, Some(gps_exif(52.52437, 13.41053, false, false)))).unwrap();
    assert_eq!(hit_names(&host.geo("مدينة نصر")), expected(&["two.jpg"]), "changed file must disappear before reindexing");
    indexer.sync(&[root.clone()]).unwrap();
    backfill(&indexer);
    assert_eq!(hit_names(&host.geo("مدينة نصر")), expected(&["two.jpg"]));
    assert_eq!(hit_names(&host.geo("Berlin, Germany")), expected(&["berlin.jpg", "one.jpg"]), "reindexed coordinates must replace stale GPS");
    std::fs::remove_file(&moved).unwrap();
    assert_eq!(hit_names(&host.geo("Berlin, Germany")), expected(&["berlin.jpg"]), "deleted file must be immediately absent");
    indexer.sync(&[root]).unwrap();
    assert_eq!(hit_names(&host.geo("Berlin, Germany")), expected(&["berlin.jpg"]));
    // The other independently sourced center can ground an exact OSM polygon
    // even when the older GeoNames center lies outside that polygon.
    std::fs::write(&pbf, district_pbf((30.045, 31.340, 30.065, 31.370))).unwrap();
    import_pbf(&pbf, "synthetic-district", &AtomicBool::new(false), |_| {}).unwrap();
    let alternate = host.geo("مدينة نصر");
    assert_eq!(hit_names(&alternate), expected(&["screenshot.jpg"]), "secondary-center polygon must replace the approximation: {alternate}");
    assert!(alternate["places"].as_array().unwrap().iter().any(|place| place["approximate"] == false));
    host.finish();
}
