//! Native, offline Shortbread vector map for GPS previews.
//!
//! SQLite and decompression run on a bounded worker, never on GTK's main loop.
//! The style contains only a non-network file URL: libshumate requires a URL
//! when parsing a style, but its temporary downloader is replaced before use.
use base64::Engine as _;
use flate2::read::GzDecoder;
use futures_channel::oneshot;
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use gtk4 as gtk;
use libshumate as shumate;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use shumate::{prelude::*, subclass::prelude::*};
use snapx::geo_location::{Bounds, Coordinates};
use snapx::offline_maps::{self, CachedArea, DownloadPhase, DownloadStatus, AREA_MAX_SPAN};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use super::launcher_text as tr;

const WORLD: &str = include_str!("../../../../../assets/maps/world.mbtiles.b64");
const STYLE: &str = include_str!("../../../../../assets/maps/shortbread.json");
const WORLD_MAX_ZOOM: u32 = 4;
const PACK_MAX_ZOOM: u32 = 14;
const PREVIEW_ZOOM: i32 = 12;
const MERCATOR_LIMIT: f64 = 85.051_128_779_806_6;
const MAX_COMPRESSED: usize = 16 * 1024 * 1024;
const MAX_DECOMPRESSED: u64 = 64 * 1024 * 1024;
const CACHE_BYTES: usize = 32 * 1024 * 1024;
const CACHE_TILES: usize = 256;

fn mercator_valid(coords: Coordinates) -> bool {
    coords.latitude.is_finite() && coords.longitude.is_finite()
        && coords.latitude.abs() <= MERCATOR_LIMIT && coords.longitude.abs() <= 180.0
}

fn tms_row(x: i32, y: i32, zoom: i32) -> Option<i64> {
    if !(0..=30).contains(&zoom) || x < 0 || y < 0 { return None; }
    let side = 1_i64 << zoom;
    if i64::from(x) >= side || i64::from(y) >= side { return None; }
    Some(side - 1 - i64::from(y))
}

fn tile_coords(coords: Coordinates, zoom: i32) -> Option<(i32, i32)> {
    if !mercator_valid(coords) || !(0..=30).contains(&zoom) { return None; }
    let side = 1_i64 << zoom;
    let x = (((coords.longitude + 180.0) / 360.0 * side as f64).floor() as i64).clamp(0, side - 1) as i32;
    let lat = coords.latitude.to_radians();
    let y = (((1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0 * side as f64).floor() as i64)
        .clamp(0, side - 1) as i32;
    Some((x, y))
}

fn preview_tile(coords: Coordinates) -> Option<(i32, i32, i64)> {
    let (x, y) = tile_coords(coords, PREVIEW_ZOOM)?;
    Some((x, y, tms_row(x, y, PREVIEW_ZOOM)?))
}

// An imported country file can cover only part of that country. Test the
// actual detailed tile at the GPS point, rather than trusting its filename.
fn has_detail_tile(path: &Path, coords: Coordinates) -> Result<bool, String> {
    let (x, _, row) = preview_tile(coords).ok_or("Coordinates cannot be projected")?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tiles WHERE zoom_level=?1 AND tile_column=?2 AND tile_row=?3)",
        params![PREVIEW_ZOOM, x, row], |r| r.get(0),
    ).map_err(|e| format!("Cannot check map coverage in {}: {e}", path.display()))
}

/// True when any pack (country or downloaded detail area) has this tile.
fn has_tile(paths: &[PathBuf], zoom: i32, x: i32, y: i32) -> Result<bool, String> {
    let row = tms_row(x, y, zoom).ok_or("Invalid map tile coordinates")?;
    let mut first_error = None;
    for path in paths {
        let db = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) {
            Ok(db) => db,
            Err(error) => {
                first_error.get_or_insert_with(|| format!("Cannot open {}: {error}", path.display()));
                continue;
            }
        };
        let exists: i64 = match db.query_row(
            "SELECT EXISTS(SELECT 1 FROM tiles WHERE zoom_level=?1 AND tile_column=?2 AND tile_row=?3)",
            params![zoom, x, row], |r| r.get(0),
        ) {
            Ok(exists) => exists,
            Err(error) => {
                first_error.get_or_insert_with(|| format!("Cannot check map coverage in {}: {error}", path.display()));
                continue;
            }
        };
        if exists != 0 { return Ok(true); }
    }
    match first_error { Some(error) => Err(error), None => Ok(false) }
}

/// Whether the detail tile under the viewport center is missing while the
/// requested zoom could contain Shortbread detail. Overzoom beyond the pack
/// maximum is not a gap: no newer data exists to download.
fn missing_detail(paths: &[PathBuf], viewport: &shumate::Viewport) -> Result<bool, String> {
    let zoom = viewport.zoom_level();
    if !zoom.is_finite() || zoom <= f64::from(WORLD_MAX_ZOOM) + 0.5 || zoom > f64::from(PACK_MAX_ZOOM) + 0.5 {
        return Ok(false);
    }
    let coords = Coordinates { latitude: viewport.latitude(), longitude: viewport.longitude() };
    let tile_zoom = zoom.floor().clamp(f64::from(WORLD_MAX_ZOOM + 1), f64::from(PACK_MAX_ZOOM)) as i32;
    let Some((x, y)) = tile_coords(coords, tile_zoom) else { return Ok(false) };
    Ok(!has_tile(paths, tile_zoom, x, y)?)
}

/// The visible rectangle, bounded to what a preview area download may request.
/// The antimeridian is split because MBTiles stores one rectangle per file.
fn viewport_bounds(viewport: &shumate::Viewport, widget: &impl IsA<gtk::Widget>) -> Option<Vec<Bounds>> {
    let (width, height) = (widget.width(), widget.height());
    if width <= 0 || height <= 0 { return None; }
    let (lat_a, lon_a) = viewport.widget_coords_to_location(widget, 0.0, 0.0);
    let (lat_b, lon_b) = viewport.widget_coords_to_location(widget, f64::from(width), f64::from(height));
    let center = Coordinates { latitude: viewport.latitude(), longitude: viewport.longitude() };
    if ![lat_a, lon_a, lat_b, lon_b].iter().all(|value| value.is_finite()) || !mercator_valid(center) { return None; }
    let half_lon = ((lon_b - lon_a).abs() / 2.0).min(AREA_MAX_SPAN / 2.0);
    let half_lat = ((lat_b - lat_a).abs() / 2.0).min(AREA_MAX_SPAN / 2.0);
    if !(half_lon > 0.0) || !(half_lat > 0.0) { return None; }
    let south = (center.latitude - half_lat).max(-MERCATOR_LIMIT);
    let north = (center.latitude + half_lat).min(MERCATOR_LIMIT);
    if south >= north { return None; }
    let (west, east) = (center.longitude - half_lon, center.longitude + half_lon);
    let spans = if west < -180.0 {
        vec![(west + 360.0, 180.0), (-180.0, east)]
    } else if east > 180.0 {
        vec![(west, 180.0), (-180.0, east - 360.0)]
    } else {
        vec![(west, east)]
    };
    let bounds: Vec<Bounds> = spans.into_iter()
        .filter(|(min_lon, max_lon)| min_lon < max_lon)
        .map(|(min_lon, max_lon)| Bounds { min_lon, min_lat: south, max_lon, max_lat: north })
        .collect();
    (!bounds.is_empty() && bounds.len() <= 2).then_some(bounds)
}

/// One immutable list per source; a replacement/removal creates a new id so
/// old in-flight work and decoded cache entries can never mask the new pack.
struct TileSet {
    id: u64,
    paths: Vec<PathBuf>,
    error: Mutex<Option<String>>,
    // A full-HD export waits for these to settle before it snapshots the map.
    started: AtomicUsize,
    active: AtomicUsize,
}
impl TileSet {
    fn new(paths: Vec<PathBuf>) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            paths,
            error: Mutex::new(None),
            started: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
        })
    }
}

/// Counts a tile request until the future completes or is dropped.
struct TileActivity(Arc<TileSet>);
impl TileActivity {
    fn new(set: Arc<TileSet>) -> Self {
        set.started.fetch_add(1, Ordering::Relaxed);
        set.active.fetch_add(1, Ordering::Relaxed);
        Self(set)
    }
}
impl Drop for TileActivity {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

type TileBytes = Arc<[u8]>;
struct TileJob {
    set: Arc<TileSet>,
    x: i32,
    y: i32,
    zoom: i32,
    done: oneshot::Sender<Result<TileBytes, String>>,
}

fn tile_worker() -> &'static mpsc::SyncSender<TileJob> {
    static WORKER: LazyLock<mpsc::SyncSender<TileJob>> = LazyLock::new(|| {
        let (sender, receiver) = mpsc::sync_channel::<TileJob>(128);
        std::thread::Builder::new().name("offline-map-tiles".into()).spawn(move || {
            let mut connections: HashMap<(u64, PathBuf), (std::sync::Weak<TileSet>, Connection)> = HashMap::new();
            let mut cache: VecDeque<((u64, i32, i32, i32), TileBytes)> = VecDeque::new();
            let mut cache_size = 0usize;
            loop {
                connections.retain(|_, (owner, _)| owner.strong_count() > 0);
                let job = match receiver.recv_timeout(Duration::from_secs(5)) {
                    Ok(job) => job,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if job.done.is_canceled() { continue; }
                let key = (job.set.id, job.x, job.y, job.zoom);
                let result = if let Some(index) = cache.iter().position(|(k, _)| *k == key) {
                    let entry = cache.remove(index).expect("cache index exists");
                    let bytes = entry.1.clone();
                    cache.push_back(entry);
                    Ok(bytes)
                } else {
                    read_tile(&job.set, job.x, job.y, job.zoom, &mut connections).map(|bytes| {
                        if !bytes.is_empty() && bytes.len() <= CACHE_BYTES {
                            cache_size += bytes.len();
                            cache.push_back((key, bytes.clone()));
                            while cache_size > CACHE_BYTES || cache.len() > CACHE_TILES {
                                if let Some((_, old)) = cache.pop_front() { cache_size -= old.len(); }
                            }
                        }
                        bytes
                    })
                };
                if let Err(error) = &result {
                    *job.set.error.lock().unwrap() = Some(error.clone());
                }
                let _ = job.done.send(result);
            }
        }).expect("could not start offline map worker");
        sender
    });
    &WORKER
}

fn read_tile(
    set: &Arc<TileSet>, x: i32, y: i32, zoom: i32,
    connections: &mut HashMap<(u64, PathBuf), (std::sync::Weak<TileSet>, Connection)>,
) -> Result<TileBytes, String> {
    let row = tms_row(x, y, zoom).ok_or_else(|| "Invalid map tile coordinates".to_string())?;
    for path in &set.paths {
        let key = (set.id, path.clone());
        if !connections.contains_key(&key) {
            // Bound open file descriptors even after repeatedly refreshing packs.
            if connections.len() >= 32 { connections.clear(); }
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
            connections.insert(key.clone(), (Arc::downgrade(set), db));
        }
        let db = &connections.get(&key).expect("connection inserted").1;
        let result: Option<(i64, Option<Vec<u8>>)> = db.query_row(
            "SELECT length(tile_data), CASE WHEN length(tile_data) <= ?4 THEN tile_data END FROM tiles WHERE zoom_level=?1 AND tile_column=?2 AND tile_row=?3 LIMIT 1",
            params![zoom, x, row, MAX_COMPRESSED as i64], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional().map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let Some((size, data)) = result else { continue };
        let data = data.ok_or_else(|| format!("Map tile is too large ({size} bytes) in {}", path.display()))?;
        let bytes = if data.starts_with(&[0x1f, 0x8b]) {
            let mut output = Vec::new();
            GzDecoder::new(data.as_slice()).take(MAX_DECOMPRESSED + 1).read_to_end(&mut output)
                .map_err(|e| format!("Cannot decompress tile in {}: {e}", path.display()))?;
            if output.len() as u64 > MAX_DECOMPRESSED { return Err("Decompressed map tile is too large".into()); }
            output
        } else { data };
        return Ok(bytes.into());
    }
    // An empty protobuf is a valid empty vector tile; outside a downloaded
    // region this draws the style's background rather than attempting network.
    Ok(Arc::from([]))
}

fn request_tile(set: Arc<TileSet>, x: i32, y: i32, zoom: i32)
    -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>>
{
    let activity = TileActivity::new(set.clone());
    let (done, response) = oneshot::channel();
    let sent = tile_worker().try_send(TileJob { set, x, y, zoom, done });
    Box::pin(async move {
        let _activity = activity;
        if sent.is_err() { return Err(glib::Error::new(gio::IOErrorEnum::Busy, "Offline map is busy")); }
        match response.await {
            Ok(Ok(bytes)) => Ok(glib::Bytes::from_owned(bytes)),
            Ok(Err(error)) => Err(glib::Error::new(gio::IOErrorEnum::Failed, &error)),
            Err(_) => Err(glib::Error::new(gio::IOErrorEnum::Cancelled, "Map request cancelled")),
        }
    })
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct OfflineSource { pub(super) tiles: RefCell<Option<Arc<TileSet>>> }

    #[glib::object_subclass]
    impl ObjectSubclass for OfflineSource {
        const NAME: &'static str = "SnapxOfflineMapSource";
        type Type = super::OfflineSource;
        type ParentType = shumate::DataSource;
    }
    impl ObjectImpl for OfflineSource {}
    impl DataSourceImpl for OfflineSource {
        fn tile_data_future(&self, x: i32, y: i32, zoom: i32)
            -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>>
        {
            request_tile(self.tiles.borrow().as_ref().expect("source initialized").clone(), x, y, zoom)
        }

        fn start_request(&self, x: i32, y: i32, zoom: i32, cancellable: Option<gio::Cancellable>)
            -> Option<shumate::DataSourceRequest>
        {
            // Override the default bridge: libshumate-rs 0.8.1 creates a
            // LocalTask without a source object, which its parent's bridge
            // expects to be non-null. Emitting directly also respects request
            // destruction without retaining the map or widget.
            let request = shumate::DataSourceRequest::new(x, y, zoom);
            let weak = request.downgrade();
            let future = self.tile_data_future(x, y, zoom);
            glib::MainContext::default().spawn_local(async move {
                let result = future.await;
                let Some(request) = weak.upgrade() else { return };
                if cancellable.as_ref().is_some_and(|c| c.is_cancelled()) {
                    request.emit_error(&glib::Error::new(gio::IOErrorEnum::Cancelled, "Map request cancelled"));
                } else {
                    match result {
                        Ok(bytes) => request.emit_data(&bytes, true),
                        Err(error) => request.emit_error(&error),
                    }
                }
            });
            Some(request)
        }
    }
}
glib::wrapper! { pub struct OfflineSource(ObjectSubclass<imp::OfflineSource>) @extends shumate::DataSource; }
impl OfflineSource {
    fn new(tiles: Arc<TileSet>, max_zoom: u32) -> Self {
        let source: Self = glib::Object::new();
        *source.imp().tiles.borrow_mut() = Some(tiles);
        source.set_max_zoom_level(max_zoom);
        source
    }
}

fn world_path() -> Result<PathBuf, String> {
    static WORLD_FILE: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
    let mut cached = WORLD_FILE.lock().unwrap();
    if let Some(path) = cached.as_ref().filter(|p| p.is_file()) { return Ok(path.clone()); }
    let encoded: Vec<u8> = WORLD.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|e| format!("Invalid bundled world map: {e}"))?;
    let hash = Sha256::digest(&bytes);
    let digest = format!("{hash:x}");
    let directory = snapx::paths::cache().join("maps");
    std::fs::create_dir_all(&directory).map_err(|e| format!("Cannot create map cache: {e}"))?;
    let path = directory.join(format!("world-{digest}.mbtiles"));
    let valid_cache = (|| -> std::io::Result<bool> {
        let mut file = std::fs::File::open(&path)?;
        if file.metadata()?.len() != bytes.len() as u64 { return Ok(false); }
        let mut hasher = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 { break; }
            hasher.update(&buffer[..read]);
        }
        Ok(hasher.finalize() == hash)
    })().unwrap_or(false);
    if !valid_cache {
        let temporary = directory.join(format!(".world-{}.tmp", uuid::Uuid::new_v4()));
        let write = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, &path)
        })();
        if write.is_err() { let _ = std::fs::remove_file(&temporary); }
        write.map_err(|e| format!("Cannot unpack bundled world map: {e}"))?;
    }
    *cached = Some(path.clone());
    Ok(path)
}

#[derive(Clone, PartialEq, Eq)]
struct Pack {
    code: String,
    path: PathBuf,
    bytes: u64,
    modified: Option<std::time::SystemTime>,
    coverage: Result<bool, String>,
}
struct Update {
    world: Result<PathBuf, String>,
    packs: Result<Vec<Pack>, String>,
    areas: Result<Vec<CachedArea>, String>,
    status: DownloadStatus,
}

fn monitor(coords: Coordinates) -> mpsc::Receiver<Update> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("offline-map-status".into()).spawn(move || {
        let mut coverage_cache: HashMap<PathBuf, (u64, Option<std::time::SystemTime>, Result<bool, String>)> = HashMap::new();
        loop {
            let world = world_path();
            let packs = offline_maps::list_installed().map(|maps| {
                let mut packs = Vec::with_capacity(maps.len());
                for map in maps {
                    let modified = std::fs::metadata(&map.path).and_then(|m| m.modified()).ok();
                    let coverage = match coverage_cache.get(&map.path) {
                        Some((bytes, timestamp, result)) if *bytes == map.bytes && *timestamp == modified => result.clone(),
                        _ => {
                            let result = has_detail_tile(&map.path, coords);
                            coverage_cache.insert(map.path.clone(), (map.bytes, modified, result.clone()));
                            result
                        }
                    };
                    packs.push(Pack { modified, code: map.country_code, path: map.path, bytes: map.bytes, coverage });
                }
                coverage_cache.retain(|path, _| packs.iter().any(|pack| &pack.path == path));
                packs
            }).map_err(|e| format!("Cannot list offline maps: {e:#}"));
            let areas = offline_maps::list_cached_areas().map_err(|e| format!("Cannot list map areas: {e:#}"));
            let status = offline_maps::manager().snapshot();
            match sender.try_send(Update { world, packs, areas, status }) {
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => (),
                Err(mpsc::TrySendError::Disconnected(_)) => break,
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }).expect("could not start offline map monitor");
    receiver
}

fn style(dark: bool, language: &str) -> String {
    let colors = if dark {
        ["#202b30", "#263d34", "#39403b", "#173c52", "#74828a", "#54534d", "#a09e91", "#e9e7d9"]
    } else {
        ["#f2efe6", "#cfe0c5", "#dedbcf", "#a9d0e5", "#a8a3a1", "#d7cfc5", "#ffffff", "#333e43"]
    };
    let themed = ["@background@", "@land@", "@landuse@", "@water@", "@boundary@", "@building@", "@road@", "@text@"]
        .iter().zip(colors).fold(STYLE.to_string(), |s, (key, color)| s.replace(key, color));
    let label = serde_json::json!(["coalesce", ["get", format!("name_{language}")], ["get", "name"]]).to_string();
    themed.replace("[\"get\", \"name\"]", &label)
}

/// A transparent detail layer over the overzoomed world layer keeps geography
/// visible when panning beyond the installed pack coverage.
fn detail_style(base: &str) -> Result<String, String> {
    let mut document: serde_json::Value = serde_json::from_str(base).map_err(|e| e.to_string())?;
    let layers = document["layers"].as_array_mut().ok_or("Invalid map style layers")?;
    layers.retain(|layer| layer["type"] != "background");
    for layer in layers {
        let min_zoom = layer["minzoom"].as_u64().unwrap_or(0).max(u64::from(WORLD_MAX_ZOOM + 1));
        layer["minzoom"] = min_zoom.into();
    }
    Ok(document.to_string())
}

/// Labels are sized for an on-screen preview; enlarge them for a 1920-pixel print.
fn printable_style(base: &str) -> Result<String, String> {
    let mut document: serde_json::Value = serde_json::from_str(base).map_err(|e| e.to_string())?;
    let layers = document["layers"].as_array_mut().ok_or("Invalid map style layers")?;
    for layer in layers {
        if let Some(size) = layer["layout"]["text-size"].as_f64() {
            layer["layout"]["text-size"] = serde_json::json!((size * 1.6).round());
        }
    }
    Ok(document.to_string())
}

/// A rendered tile grid waits until no request is in flight and the request
/// count has stopped growing, then gives the vector renderer a moment to paint.
async fn wait_for_tiles(sets: &[Arc<TileSet>]) {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut previous = usize::MAX;
    let mut quiet = 0u8;
    loop {
        let started: usize = sets.iter().map(|set| set.started.load(Ordering::Relaxed)).sum();
        let active: usize = sets.iter().map(|set| set.active.load(Ordering::Relaxed)).sum();
        if active == 0 && started > 0 && started == previous {
            quiet += 1;
        } else {
            quiet = 0;
        }
        previous = started;
        if quiet >= 3 || Instant::now() >= deadline { break; }
        glib::timeout_future(Duration::from_millis(80)).await;
    }
    glib::timeout_future(Duration::from_millis(260)).await;
}

/// Render the same offline map offscreen at Full HD. No window is shown.
async fn capture_node(
    world: PathBuf,
    paths: Vec<PathBuf>,
    dark: bool,
    coords: Coordinates,
    zoom: f64,
) -> Result<gtk::gsk::RenderNode, String> {
    if !shumate::VectorRenderer::is_supported() {
        return Err("This libshumate installation has no vector map support".into());
    }
    let base_style = printable_style(&style(dark, super::localization::LANGUAGES[super::localization::current()].0))?;
    let world_set = TileSet::new(vec![world]);
    let base = renderer("snapx-capture-world", &base_style, world_set.clone(), WORLD_MAX_ZOOM)?;
    let mut sets = vec![world_set];
    let detail = if paths.is_empty() {
        None
    } else {
        let detail_set = TileSet::new(paths);
        let renderer = renderer("snapx-capture-detail", &detail_style(&base_style)?, detail_set.clone(), PACK_MAX_ZOOM)?;
        sets.push(detail_set);
        Some(renderer)
    };
    let viewport = shumate::Viewport::new();
    viewport.set_reference_map_source(Some(&base));
    viewport.set_location(coords.latitude, coords.longitude);
    viewport.set_zoom_level(zoom);
    let base_layer = shumate::MapLayer::new(&base, &viewport);
    let detail_layer = detail.as_ref().map(|source| shumate::MapLayer::new(source, &viewport));
    let parent = gtk::Fixed::new();
    parent.put(&base_layer, 0.0, 0.0);
    parent.set_visible(true);
    base_layer.set_visible(true);
    if let Some(layer) = &detail_layer {
        parent.put(layer, 0.0, 0.0);
        layer.set_visible(true);
    }
    let (width, height) = (crate::map_capture::WIDTH, crate::map_capture::MAP_HEIGHT as i32);
    let allocation = || gtk::Allocation::new(0, 0, width, height);
    parent.size_allocate(&allocation(), -1);
    base_layer.size_allocate(&allocation(), -1);
    if let Some(layer) = &detail_layer { layer.size_allocate(&allocation(), -1); }
    base_layer.map();
    if let Some(layer) = &detail_layer { layer.map(); }
    wait_for_tiles(&sets).await;
    // Tiles paint and add labels asynchronously; remap so labels that arrived
    // after the first map() are mapped and visible to the snapshot.
    for _ in 0..2 {
        base_layer.unmap();
        base_layer.map();
        if let Some(layer) = &detail_layer {
            layer.unmap();
            layer.map();
        }
        parent.size_allocate(&allocation(), -1);
        base_layer.size_allocate(&allocation(), -1);
        if let Some(layer) = &detail_layer { layer.size_allocate(&allocation(), -1); }
        glib::timeout_future(Duration::from_millis(90)).await;
    }
    parent.size_allocate(&allocation(), -1);
    base_layer.size_allocate(&allocation(), -1);
    if let Some(layer) = &detail_layer { layer.size_allocate(&allocation(), -1); }
    let snapshot = gtk::Snapshot::new();
    snapshot.push_clip(&gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32));
    parent.snapshot_child(&base_layer, &snapshot);
    if let Some(layer) = &detail_layer { parent.snapshot_child(layer, &snapshot); }
    snapshot.pop();
    snapshot.to_node().ok_or_else(|| "The offline map produced no drawable content".to_string())
}

fn renderer(id: &str, style: &str, set: Arc<TileSet>, max_zoom: u32) -> Result<shumate::VectorRenderer, String> {
    let renderer = shumate::VectorRenderer::new(id, style)
        .map_err(|e| format!("Cannot load offline map style: {e}"))?;
    renderer.set_data_source("offline", &OfflineSource::new(set, max_zoom));
    Ok(renderer)
}

fn install_sources(
    map: &shumate::SimpleMap,
    viewport: &shumate::Viewport,
    marker_layer: &shumate::MarkerLayer,
    previous_detail: &mut Option<shumate::MapLayer>,
    world: PathBuf,
    paths: Vec<PathBuf>,
    dark: bool,
) -> Result<Vec<Arc<TileSet>>, String> {
    if !shumate::VectorRenderer::is_supported() { return Err("This libshumate installation has no vector map support".into()); }
    let base_style = style(dark, super::localization::LANGUAGES[super::localization::current()].0);
    let world_set = TileSet::new(vec![world]);
    let base = renderer("snapx-world", &base_style, world_set.clone(), WORLD_MAX_ZOOM)?;
    let mut sets = vec![world_set];
    let detail = if paths.is_empty() {
        None
    } else {
        let detail_set = TileSet::new(paths);
        let detail_renderer = renderer("snapx-detail", &detail_style(&base_style)?, detail_set.clone(), PACK_MAX_ZOOM)?;
        sets.push(detail_set);
        Some(shumate::MapLayer::new(&detail_renderer, viewport))
    };
    if let Some(old) = previous_detail.take() { map.remove_overlay_layer(&old); }
    if marker_layer.parent().is_some() { map.remove_overlay_layer(marker_layer); }
    map.set_map_source(Some(&base));
    if let Some(layer) = &detail { map.add_overlay_layer(layer); }
    map.add_overlay_layer(marker_layer);
    *previous_detail = detail;
    Ok(sets)
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("preview-meta");
    label
}

/// Text printed above an exported map. Strings are already localized.
#[derive(Clone, Default)]
pub(super) struct Caption {
    pub(super) city: Option<String>,
    pub(super) country: Option<String>,
    pub(super) name: Option<String>,
}

/// The map widget and, when the projection is usable, its export handle.
pub(super) struct View {
    pub(super) root: gtk::Box,
    pub(super) export: Option<Export>,
}

#[derive(Clone)]
pub(super) struct Export(Rc<RefCell<ExportState>>);

struct ExportState {
    viewport: glib::WeakRef<shumate::Viewport>,
    frame: glib::WeakRef<gtk::Box>,
    notice: Rc<RefCell<Option<(String, Instant)>>>,
    coords: Coordinates,
    caption: Caption,
    world: Option<PathBuf>,
    paths: Vec<PathBuf>,
    busy: bool,
}

fn set_notice(notice: &Rc<RefCell<Option<(String, Instant)>>>, text: impl Into<String>, seconds: u64) {
    *notice.borrow_mut() = Some((text.into(), Instant::now() + Duration::from_secs(seconds)));
}

impl Export {
    pub(super) fn save(&self) { self.start(true); }
    pub(super) fn copy(&self) { self.start(false); }

    fn start(&self, save: bool) {
        let (world, paths, coords, caption, zoom, dark, notice, frame, window) = {
            let mut state = self.0.borrow_mut();
            if state.busy { return; }
            let Some(world) = state.world.clone() else {
                set_notice(&state.notice, tr("The offline map is still loading. Try again in a moment.", "لا تزال الخريطة دون اتصال قيد التحميل. حاول بعد لحظة."), 4);
                return;
            };
            let Some(viewport) = state.viewport.upgrade() else { return };
            let Some(frame) = state.frame.upgrade() else { return };
            let Some(window) = frame.root().and_then(|root| root.downcast::<gtk::Window>().ok()) else { return };
            state.busy = true;
            (world, state.paths.clone(), state.coords, state.caption.clone(),
             viewport.zoom_level(), super::theme::dark_appearance(&frame, true), state.notice.clone(), frame, window)
        };
        let preview_width = if frame.width() > 0 { frame.width() } else { 600 };
        let target_zoom = crate::map_capture::capture_zoom(zoom, preview_width);
        let pango_context = frame.create_pango_context();
        set_notice(&notice, tr("Rendering the Full HD map…", "جارٍ إنشاء خريطة بدقة كاملة…"), 30);
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = async {
                let node = capture_node(world, paths, dark, coords, target_zoom).await?;
                let meta = crate::map_capture::Meta {
                    coordinates: coords,
                    zoom: target_zoom,
                    dark,
                    city: caption.city.clone(),
                    country: caption.country.clone(),
                };
                crate::map_capture::compose(&node, &meta, &pango_context).map_err(|error| error.message())
            }.await;
            match result {
                Ok(texture) => {
                    if save {
                        *notice.borrow_mut() = None;
                        let suggested = caption.name.clone().unwrap_or_else(|| "snapx-map.png".into());
                        crate::map_capture::save(&texture, &window, &suggested);
                    } else {
                        match crate::map_capture::copy(&texture) {
                            Ok(()) => set_notice(&notice, tr("Map image copied to the clipboard.", "تم نسخ صورة الخريطة إلى الحافظة."), 5),
                            Err(error) => set_notice(&notice, &error, 8),
                        }
                    }
                }
                Err(error) => {
                    set_notice(&notice, &error, 8);
                    if save { crate::map_capture::report_failure(&window, &error); }
                }
            }
            this.0.borrow_mut().busy = false;
        });
    }
}

/// Offline map with an exact location marker. The downloader belongs to the
/// process-wide manager, not this widget; closing a preview does not stop it.
pub(super) fn widget(coords: Coordinates, country_code: Option<String>, caption: Caption, large: bool) -> View {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.set_hexpand(true);
    if !mercator_valid(coords) {
        root.append(&label(if coords.latitude.is_finite() && coords.longitude.is_finite()
            && coords.latitude.abs() <= 90.0 && coords.longitude.abs() <= 180.0 {
            tr("Map projection unavailable at this latitude (outside Web Mercator).", "تعذر عرض الخريطة عند خط العرض هذا (خارج إسقاط Web Mercator).")
        } else { tr("Map unavailable: invalid GPS coordinates.", "الخريطة غير متاحة: إحداثيات GPS غير صالحة.") }));
        return View { root, export: None };
    }
    let map = shumate::SimpleMap::new();
    map.set_hexpand(true);
    map.set_vexpand(false);
    map.set_size_request(-1, if large { 250 } else { 120 });
    map.set_show_zoom_buttons(true);
    // libshumate's map already handles wheel, smooth-scroll and pinch zoom.
    map.set_tooltip_text(Some(tr("Offline map. Drag to pan; use the zoom buttons or scroll to zoom.", "خريطة دون اتصال. اسحب للتحريك واستخدم الأزرار أو التمرير للتكبير.")));
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 2);
    frame.add_css_class("map-image");
    frame.append(&map);
    root.append(&frame);
    let Some(viewport) = map.viewport() else {
        root.append(&label("Offline map viewport is unavailable."));
        return View { root, export: None };
    };
    let layer = shumate::MarkerLayer::new_full(&viewport, gtk::SelectionMode::None);
    let marker = shumate::Marker::new();
    marker.set_halign(gtk::Align::Center);
    marker.set_valign(gtk::Align::Center);
    marker.set_location(coords.latitude, coords.longitude);
    marker.set_tooltip_text(Some(&format!("{}: {:.6}, {:.6}", tr("GPS location", "موقع GPS"), coords.latitude, coords.longitude)));
    let dot = gtk::DrawingArea::new();
    dot.set_content_width(22);
    dot.set_content_height(22);
    dot.set_draw_func(|_, cr, width, height| {
        let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.arc(x, y, 9.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_source_rgb(0.08, 0.36, 0.87);
        cr.arc(x, y, 6.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    });
    marker.set_child(Some(&dot));
    layer.add_marker(&marker);
    let status = label(tr("Loading offline map…", "جارٍ تحميل الخريطة دون اتصال…"));
    root.append(&status);
    let notice: Rc<RefCell<Option<(String, Instant)>>> = Rc::new(RefCell::new(None));
    let export = Export(Rc::new(RefCell::new(ExportState {
        viewport: {
            let weak = glib::WeakRef::new();
            weak.set(Some(&viewport));
            weak
        },
        frame: {
            let weak = glib::WeakRef::new();
            weak.set(Some(&frame));
            weak
        },
        notice: notice.clone(),
        coords,
        caption,
        world: None,
        paths: Vec::new(),
        busy: false,
    })));
    let actions = super::shortcuts::action_flow();
    let download = gtk::Button::with_label(tr("Download country map", "تنزيل خريطة البلد"));
    download.set_widget_name("map-download-country");
    download.set_tooltip_text(Some(tr("Download this country's offline map from VersaTiles", "تنزيل خريطة هذا البلد دون اتصال من VersaTiles")));
    download.set_visible(false);
    let area_download = gtk::Button::with_label(tr("Download this map area", "تنزيل هذه المنطقة من الخريطة"));
    area_download.set_widget_name("map-download-area");
    area_download.set_tooltip_text(Some(tr(
        "Download the visible detail area for offline use. Country maps remain unchanged.",
        "نزّل المنطقة التفصيلية الظاهرة لاستخدامها دون اتصال. لا تتغير خرائط البلدان.")));
    area_download.set_visible(false);
    for button in [&download, &area_download] { actions.insert(button, -1); }
    root.append(&actions);
    let local_error: RcError = std::rc::Rc::new(RefCell::new(None));
    {
        // The viewport determines the extents at click time, so a pan or zoom
        // after the button appeared downloads the area actually shown.
        let error = local_error.clone();
        let weak_status = status.downgrade();
        let weak_area = area_download.downgrade();
        let weak_viewport = viewport.downgrade();
        let weak_map = map.downgrade();
        area_download.connect_clicked(move |button| {
            *error.borrow_mut() = None;
            let (Some(viewport), Some(map)) = (weak_viewport.upgrade(), weak_map.upgrade()) else { return };
            let Some(bounds) = viewport_bounds(&viewport, &map) else {
                if let Some(status) = weak_status.upgrade() {
                    status.set_text(tr("Zoom in on the map before downloading this area.", "كبّر الخريطة قبل تنزيل هذه المنطقة."));
                }
                return;
            };
            button.set_sensitive(false);
            if let Some(status) = weak_status.upgrade() { status.set_text(tr("Starting area download…", "جارٍ بدء تنزيل المنطقة…")); }
            let (send, receive) = oneshot::channel();
            std::thread::spawn(move || {
                let _ = send.send(offline_maps::manager().start_area(bounds).map_err(|e| format!("Cannot start area download: {e:#}")));
            });
            let error = error.clone();
            let weak_status = weak_status.clone();
            let weak_area = weak_area.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok(Err(message)) = receive.await {
                    *error.borrow_mut() = Some(message.clone());
                    if let Some(status) = weak_status.upgrade() { status.set_text(&message); }
                    if let Some(button) = weak_area.upgrade() { button.set_sensitive(true); }
                }
            });
        });
    }
    if let Some(code) = country_code.clone() {
        let error = local_error.clone();
        let weak_status = status.downgrade();
        download.connect_clicked(move |_| {
            *error.borrow_mut() = None;
            if let Some(status) = weak_status.upgrade() { status.set_text(tr("Starting download…", "جارٍ بدء التنزيل…")); }
            let (send, receive) = oneshot::channel();
            let code = code.clone();
            std::thread::spawn(move || { let _ = send.send(offline_maps::manager().start(&code).map_err(|e| format!("Cannot start map download: {e:#}"))); });
            let error = error.clone();
            let weak_status = weak_status.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok(Err(message)) = receive.await {
                    *error.borrow_mut() = Some(message.clone());
                    if let Some(status) = weak_status.upgrade() { status.set_text(&message); }
                }
            });
        });
    }
    let receiver = monitor(coords);
    let weak_root = root.downgrade();
    let mut previous_packs: Option<Vec<Pack>> = None;
    let mut previous_paths: Option<Vec<PathBuf>> = None;
    let mut previous_dark: Option<bool> = None;
    let mut coverage: Option<((i32, i32, i32), bool)> = None;
    let mut current_sets: Vec<Arc<TileSet>> = Vec::new();
    let mut detail_layer: Option<shumate::MapLayer> = None;
    let first_map = Cell::new(true);
    let export_state = export.0.clone();
    let notice = notice.clone();
    glib::timeout_add_local(Duration::from_millis(300), move || {
        let Some(root) = weak_root.upgrade() else { return glib::ControlFlow::Break };
        let Ok(update) = receiver.try_recv() else { return glib::ControlFlow::Continue };
        let dark = super::theme::dark_appearance(&root, true);
        let world = match update.world {
            Ok(path) => path,
            Err(error) => { status.set_text(&error); return glib::ControlFlow::Continue; }
        };
        let packs = match update.packs {
            Ok(packs) => packs,
            Err(error) => { status.set_text(&error); return glib::ControlFlow::Continue; }
        };
        let areas = match update.areas {
            Ok(areas) => areas,
            Err(error) => { status.set_text(&error); return glib::ControlFlow::Continue; }
        };
        let covered = packs.iter().any(|pack| matches!(pack.coverage, Ok(true)));
        let installed = country_code.as_ref().is_some_and(|code| packs.iter().any(|p| p.code.eq_ignore_ascii_case(code)));
        let mut paths = Vec::with_capacity(packs.len() + areas.len());
        // The selected country wins shared edge tiles, then neighbouring packs,
        // then the small detail areas downloaded from other previews.
        if let Some(code) = &country_code {
            paths.extend(packs.iter().filter(|p| p.code.eq_ignore_ascii_case(code)).map(|p| p.path.clone()));
        }
        paths.extend(packs.iter().filter(|p| country_code.as_ref().is_none_or(|c| !p.code.eq_ignore_ascii_case(c))).map(|p| p.path.clone()));
        paths.extend(areas.iter().map(|area| area.path.clone()));
        {
            let mut state = export_state.borrow_mut();
            state.world = Some(world.clone());
            state.paths = paths.clone();
        }
        let paths_changed = previous_paths.as_ref() != Some(&paths);
        if paths_changed || previous_dark != Some(dark) {
            let previously_covered = previous_packs.as_ref().is_some_and(|old| old.iter().any(|pack| matches!(pack.coverage, Ok(true))));
            match install_sources(&map, &viewport, &layer, &mut detail_layer, world, paths.clone(), dark) {
                Ok(sets) => {
                    current_sets = sets;
                    if first_map.replace(false) {
                        viewport.set_location(coords.latitude, coords.longitude);
                        viewport.set_zoom_level(if covered { 12.0 } else { 4.0 });
                    }
                    else if covered && !previously_covered && viewport.zoom_level() <= 4.5
                        && (viewport.latitude() - coords.latitude).abs() < 0.01
                        && (viewport.longitude() - coords.longitude).abs() < 0.01 {
                        viewport.set_zoom_level(12.0);
                    }
                    previous_packs = Some(packs.clone());
                    previous_paths = Some(paths.clone());
                    previous_dark = Some(dark);
                }
                Err(error) => { status.set_text(&error); return glib::ControlFlow::Continue; }
            }
        }
        let active = matches!(update.status.phase, DownloadPhase::Preparing | DownloadPhase::Downloading | DownloadPhase::Importing | DownloadPhase::Paused | DownloadPhase::Validating | DownloadPhase::Cancelling);
        let same_job = if update.status.area {
            update.status.area_key.as_ref().is_some_and(|key| {
                viewport_bounds(&viewport, &map).as_deref().is_some_and(|bounds| offline_maps::area_key(bounds) == *key)
            })
        } else {
            country_code.as_ref().is_some_and(|c| update.status.country_code.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(c)))
        };
        // Checking several SQLite packs is only repeated after a pan/zoom or
        // when an installed pack changed, never on every monitor tick.
        let zoom = viewport.zoom_level();
        let tile_zoom = zoom.floor().clamp(f64::from(WORLD_MAX_ZOOM + 1), f64::from(PACK_MAX_ZOOM)) as i32;
        let center = Coordinates { latitude: viewport.latitude(), longitude: viewport.longitude() };
        let coverage_key = tile_coords(center, tile_zoom).map(|(x, y)| (tile_zoom, x, y));
        let missing = match (paths_changed, coverage_key, coverage) {
            (false, Some(key), Some((cached, missing))) if cached == key => missing,
            _ => {
                let missing = missing_detail(&paths, &viewport).unwrap_or(true);
                if let Some(key) = coverage_key { coverage = Some((key, missing)); }
                missing
            }
        };
        area_download.set_visible(missing && !active);
        area_download.set_sensitive(!active);
        download.set_visible(country_code.is_some() && !covered);
        download.set_label(if installed {
            tr("Download complete country map", "تنزيل خريطة البلد كاملة")
        } else {
            tr("Download country map", "تنزيل خريطة البلد")
        });
        download.set_sensitive(!active);
        let problem = current_sets.iter().find_map(|set| set.error.lock().unwrap().clone()).or_else(|| {
            country_code.as_ref().and_then(|code| packs.iter()
                .find(|pack| pack.code.eq_ignore_ascii_case(code))
                .and_then(|pack| pack.coverage.as_ref().err().cloned()))
        });
        let message = if let Some(error) = local_error.borrow().as_ref() { error.clone() }
            else if let Some(error) = problem { error }
            else if same_job && (active || update.status.phase == DownloadPhase::Failed) {
                if update.status.bytes > 0 { format!("{} ({:.1} MB saved)", update.status.message, update.status.bytes as f64 / 1_000_000.0) }
                else { update.status.message.clone() }
            } else if active { tr("Another offline map job is active; manage it in Settings.", "توجد عملية خرائط أخرى قيد التشغيل؛ أدرها من الإعدادات.").into() }
            else if missing { tr("This zoom level is not cached. Download this map area to browse it offline.", "مستوى التكبير هذا غير محفوظ. نزّل هذه المنطقة لتصفحها دون اتصال.").into() }
            else if covered { tr("Detailed offline map installed. Drag to pan and zoom.", "الخريطة التفصيلية مثبتة. اسحب للتحريك والتكبير.").into() }
            else if installed { tr("No detailed offline tiles cover this point. Download the complete country map.", "لا توجد خرائط تفصيلية محفوظة لهذه النقطة. نزّل خريطة البلد كاملة.").into() }
            else if let Some(code) = &country_code { format!("{code}: {}", tr("map not installed. Showing the offline world overview.", "الخريطة غير مثبتة. تظهر النظرة العامة دون اتصال.")) }
            else { tr("Showing the offline world overview. Detailed maps are available in Settings.", "تظهر النظرة العامة دون اتصال. الخرائط التفصيلية متاحة في الإعدادات.").into() };
        let notice = notice.borrow();
        let pending = notice.as_ref().filter(|(_, until)| Instant::now() < *until).map(|(text, _)| text.as_str());
        status.set_text(pending.unwrap_or(&message));
        glib::ControlFlow::Continue
    });
    View { root, export: Some(export) }
}

type RcError = std::rc::Rc<RefCell<Option<String>>>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xyz_to_tms_checks_bounds() {
        assert_eq!(tms_row(0, 0, 0), Some(0));
        assert_eq!(tms_row(3, 1, 2), Some(2));
        assert_eq!(tms_row(4, 1, 2), None);
        assert_eq!(tms_row(0, -1, 2), None);
        assert_eq!(tms_row(0, 0, 31), None);
    }
    #[test]
    fn mercator_rejects_poles_and_bad_coordinates() {
        assert!(mercator_valid(Coordinates { latitude: 30.0, longitude: 31.0 }));
        assert!(!mercator_valid(Coordinates { latitude: 90.0, longitude: 0.0 }));
        assert!(!mercator_valid(Coordinates { latitude: f64::NAN, longitude: 0.0 }));
        assert!(!mercator_valid(Coordinates { latitude: 0.0, longitude: 181.0 }));
    }

    #[test]
    fn country_file_must_cover_the_selected_gps_point() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("partial.mbtiles");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE tiles (zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB)").unwrap();
        let cairo = Coordinates { latitude: 30.05409, longitude: 31.34358 };
        let aswan = Coordinates { latitude: 24.0889, longitude: 32.8998 };
        let (x, _, row) = preview_tile(cairo).unwrap();
        db.execute("INSERT INTO tiles VALUES (?1, ?2, ?3, X'00')", params![PREVIEW_ZOOM, x, row]).unwrap();
        assert!(has_detail_tile(&path, cairo).unwrap());
        assert!(!has_detail_tile(&path, aswan).unwrap());
        assert!(preview_tile(Coordinates { latitude: 90.0, longitude: 0.0 }).is_none());
    }
    #[test]
    #[ignore = "requires a GTK display; writes the composed map to SNAPX_UI_CAPTURE_DIR or /tmp"]
    fn full_hd_export_renders_and_composes() {
        gtk::init().unwrap();
        let world = world_path().unwrap();
        let installed = offline_maps::list_installed().unwrap();
        let paths: Vec<PathBuf> = installed.iter()
            .filter(|map| map.country_code.eq_ignore_ascii_case("EG"))
            .map(|map| map.path.clone())
            .collect();
        let coordinates = Coordinates { latitude: 30.05409, longitude: 31.34358 };
        let zoom = 13.7;
        let window = gtk::Window::new();
        let pango_context = window.create_pango_context();
        let (sender, receiver) = mpsc::channel();
        glib::MainContext::default().spawn_local(async move {
            let result = async {
                let node = capture_node(world, paths, false, coordinates, zoom).await?;
                let meta = crate::map_capture::Meta {
                    coordinates, zoom, dark: false,
                    city: Some("Cairo".into()), country: Some("Egypt".into()),
                };
                crate::map_capture::compose(&node, &meta, &pango_context).map_err(|error| error.message())
            }.await;
            let _ = sender.send(result);
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let context = glib::MainContext::default();
        loop {
            context.iteration(false);
            if let Ok(result) = receiver.try_recv() {
                let texture = result.expect("map export");
                assert_eq!(texture.intrinsic_width(), crate::map_capture::WIDTH);
                assert_eq!(texture.intrinsic_height(), crate::map_capture::HEIGHT);
                let target = std::env::var_os("SNAPX_UI_CAPTURE_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| std::env::temp_dir());
                std::fs::create_dir_all(&target).unwrap();
                texture.save_to_png(&target.join("map-export.png")).unwrap();
                return;
            }
            assert!(Instant::now() < deadline, "map export timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn reads_tms_gzip_and_tries_next_pack() {
        use flate2::{write::GzEncoder, Compression};
        let directory = tempfile::tempdir().unwrap();
        let paths: Vec<_> = ["first.mbtiles", "second.mbtiles"].iter().map(|name| directory.path().join(name)).collect();
        for path in &paths {
            let db = Connection::open(path).unwrap();
            db.execute_batch("CREATE TABLE tiles (zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB)").unwrap();
        }
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(b"vector tile").unwrap();
        let compressed = gzip.finish().unwrap();
        Connection::open(&paths[1]).unwrap().execute(
            "INSERT INTO tiles VALUES (2, 3, 2, ?1)", params![compressed],
        ).unwrap();
        let set = TileSet::new(paths);
        let mut connections = HashMap::new();
        assert_eq!(&*read_tile(&set, 3, 1, 2, &mut connections).unwrap(), b"vector tile");
        assert!(read_tile(&set, 3, 2, 2, &mut connections).unwrap().is_empty());
    }

}
