//! On-disk, bounded-memory PBF import and regional pack management.
use super::{Geometry, Place, Point, CITIES, in_ring, matches_qualifiers, nearby_city, normalize};
use anyhow::{bail, Context, Result};
use osmpbfreader::{fileformat::{Blob, BlobHeader}, OsmId, OsmObj, Tags};
use protobuf::Message;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const VERSION: i64 = 1;
const ATTRIBUTION: &str = "© OpenStreetMap contributors, ODbL 1.0; https://www.openstreetmap.org/copyright";
#[derive(Clone, Debug)]
pub struct RegionPack {
    pub id: String,
    pub source: String,
    pub sha256: String,
    pub imported_at: String,
    pub city_count: u64,
    pub street_count: u64,
}
#[derive(Clone, Debug)]
pub struct ImportProgress { pub phase: &'static str, pub completed: u64, pub total: Option<u64> }
struct Reporter<'a> { callback: &'a mut dyn FnMut(ImportProgress), phase: Option<&'static str>, last: Instant }
impl<'a> Reporter<'a> {
    fn new(callback: &'a mut dyn FnMut(ImportProgress)) -> Self { Self { callback, phase: None, last: Instant::now() } }
}
fn report(f: &mut Reporter<'_>, phase: &'static str, completed: u64, total: Option<u64>) {
    if f.phase != Some(phase) || total == Some(completed) || f.last.elapsed() >= Duration::from_millis(100) {
        (f.callback)(ImportProgress{phase,completed,total});
        f.phase=Some(phase); f.last=Instant::now();
    }
}
fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { return Err(crate::geo_download::Cancelled.into()); }
    Ok(())
}
const MAX_PBF_BLOB: u64 = 32 * 1024 * 1024;

/// Bound each framed block before protobuf or zlib can allocate from untrusted lengths.
fn next_blob(input: &mut impl Read, cancel: &AtomicBool) -> Result<Option<Blob>> {
    loop {
        check_cancel(cancel)?;
        let mut size = [0; 4];
        if input.read(&mut size[..1])? == 0 { return Ok(None); }
        input.read_exact(&mut size[1..]).context("Truncated PBF header size")?;
        let header_size = u32::from_be_bytes(size) as usize;
        if header_size == 0 || header_size > 64 * 1024 { bail!("Invalid PBF header size"); }
        let mut header = vec![0; header_size];
        input.read_exact(&mut header).context("Truncated PBF header")?;
        let header = BlobHeader::parse_from_bytes(&header).context("Invalid PBF header")?;
        let size = u64::try_from(header.datasize()).unwrap_or(u64::MAX);
        if size == 0 || size > MAX_PBF_BLOB { bail!("PBF blob exceeds the 32 MiB limit"); }
        let mut data = vec![0; size as usize];
        input.read_exact(&mut data).context("Truncated PBF blob")?;
        if header.type_() != "OSMData" { continue; }
        let mut blob = Blob::parse_from_bytes(&data).context("Invalid PBF blob")?;
        drop(data);
        if blob.has_raw() && !blob.has_zlib_data() {
            if blob.raw().len() as u64 > MAX_PBF_BLOB { bail!("PBF data exceeds the 32 MiB limit"); }
        } else if blob.has_zlib_data() && !blob.has_raw() {
            let expected = u64::try_from(blob.raw_size()).unwrap_or(u64::MAX);
            if !blob.has_raw_size() || expected > MAX_PBF_BLOB { bail!("PBF data exceeds the 32 MiB limit"); }
            let mut raw = Vec::with_capacity(expected as usize);
            flate2::read::ZlibDecoder::new(blob.zlib_data()).take(MAX_PBF_BLOB + 1).read_to_end(&mut raw)
                .context("Invalid compressed PBF blob")?;
            if raw.len() as u64 != expected || raw.len() as u64 > MAX_PBF_BLOB {
                bail!("Invalid or oversized decompressed PBF data");
            }
            blob.clear_zlib_data();
            blob.set_raw(raw);
        } else {
            bail!("Unsupported PBF blob compression");
        }
        return Ok(Some(blob));
    }
}
fn dir() -> PathBuf { crate::paths::support().join("place-regions") }
// All writers, including removal, lock the location-data directory itself.
// This leaves no lock artifact among the installed packs. The OS releases the
// advisory lock when this handle closes or the process exits.
fn lock_directory(directory: &Path) -> Result<File> {
    fs::create_dir_all(directory).context("Cannot create location data directory")?;
    let file = File::open(directory).context("Cannot open location data directory for locking")?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                bail!("Another Snapx process is managing location search data");
            }
            return Err(error).context("Cannot lock location search data");
        }
    }
    Ok(file)
}
fn process_lock() -> Result<File> { lock_directory(&dir()) }
fn valid_id(id: &str) -> bool { !id.is_empty() && id.len()<=100 && id.bytes().all(|c|c.is_ascii_alphanumeric() || c==b'-' || c==b'_') }
fn region_url(region: &str) -> Result<String> {
    if region.is_empty() || region.len()>200 || region.split('/').any(|p|p.is_empty() || !p.bytes().all(|c|c.is_ascii_lowercase() || c.is_ascii_digit() || c==b'-' || c==b'_')) { bail!("Invalid Geofabrik region; use a path such as africa/egypt"); }
    Ok(format!("https://download.geofabrik.de/{region}-latest.osm.pbf"))
}
fn download_id(region: &str) -> String {
    let hash = format!("{:x}", Sha256::digest(region.as_bytes()));
    // Valid region components are ASCII. Leave room for the hash and separator
    // within the pack ID's 100-byte limit, including for manual region paths.
    let name = region.rsplit('/').next().unwrap_or("region");
    format!("{}-{}", &name[..name.len().min(87)], &hash[..12])
}
/// The stable installed pack ID for a validated Geofabrik region path.
pub fn region_pack_id(region: &str) -> Option<String> {
    region_url(region).ok()?;
    Some(download_id(region))
}
/// Preflight the compressed download size. None means the server did not report one.
pub fn region_download_size(region: &str) -> Result<Option<u64>> {
    let url=region_url(region)?;
    let response=ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(20))
        .build().head(&url).call().context("Geofabrik size request failed")?;
    Ok(response.header("Content-Length").and_then(|s|s.parse().ok()))
}
struct Temp(PathBuf);
impl Drop for Temp { fn drop(&mut self) { let _=fs::remove_file(&self.0); } }
fn temp_in(directory: &Path, suffix: &str) -> Result<Temp> {
    fs::create_dir_all(directory)?;
    Ok(Temp(directory.join(format!(".{}.{suffix}",uuid::Uuid::new_v4()))))
}
fn temp(suffix: &str) -> Result<Temp> { temp_in(&dir(), suffix) }
/// Download an official Geofabrik extract and install it atomically.
pub fn install_geofabrik(region: &str, cancel: &AtomicBool, mut progress: impl FnMut(ImportProgress)) -> Result<RegionPack> {
    let url=region_url(region)?; check_cancel(cancel)?;
    let _lock=process_lock()?; check_cancel(cancel)?;
    let mut reporter=Reporter::new(&mut progress);
    let response=ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(20))
        .build().get(&url).call().context("Geofabrik download failed")?;
    check_cancel(cancel)?;
    let total=response.header("Content-Length").and_then(|s|s.parse().ok());
    let download=temp("pbf")?; let mut file=File::create(&download.0)?; let mut input=response.into_reader(); let mut buf=[0;128*1024]; let mut done=0;
    report(&mut reporter,"download",0,total);
    loop { check_cancel(cancel)?; let n=input.read(&mut buf)?; if n==0 { break; } file.write_all(&buf[..n])?; done+=n as u64; report(&mut reporter,"download",done,total); }
    if total.is_some_and(|size|size!=done) { bail!("Incomplete Geofabrik download"); }
    file.sync_all()?; drop(file);
    import_impl(&dir(),&download.0,&download_id(region),&url,cancel,&mut reporter)
}
/// Import a local OSM PBF without changing the original file.
pub fn import_pbf(path: &Path, id: &str, cancel: &AtomicBool, mut progress: impl FnMut(ImportProgress)) -> Result<RegionPack> {
    let id = if valid_id(id) { id.to_owned() } else { region_url(id)?; download_id(id) };
    check_cancel(cancel)?;
    let _lock=process_lock()?; check_cancel(cancel)?;
    import_impl(&dir(),path,&id,&format!("local:{}",path.display()),cancel,&mut Reporter::new(&mut progress))
}
fn pack_meta(conn: &Connection) -> Result<RegionPack> {
    let version: i64=conn.query_row("SELECT version FROM metadata",[],|r|r.get(0))?;
    if version!=VERSION { bail!("Unsupported location pack version {version}"); }
    let pack=conn.query_row("SELECT id,source,sha256,imported_at,city_count,street_count FROM metadata",[],|r| Ok(RegionPack{id:r.get(0)?,source:r.get(1)?,sha256:r.get(2)?,imported_at:r.get(3)?,city_count:r.get(4)?,street_count:r.get(5)?}))?;
    Ok(pack)
}
fn open_pack(path: &Path) -> Result<(Connection,RegionPack)> {
    let c=Connection::open_with_flags(path,OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let p=pack_meta(&c)?; if !valid_id(&p.id) { bail!("Invalid location pack ID"); } Ok((c,p))
}
fn pack_paths_in(directory: &Path) -> Vec<PathBuf> {
    let mut paths:Vec<_>=fs::read_dir(directory).into_iter().flatten().flatten().map(|e|e.path()).filter(|p|p.extension().is_some_and(|x|x=="sqlite") && !p.file_name().is_some_and(|x|x.to_string_lossy().starts_with('.'))).collect(); paths.sort(); paths
}
fn pack_paths() -> Vec<PathBuf> { pack_paths_in(&dir()) }
/// Installed pack metadata. Invalid or incomplete packs are not treated as coverage.
pub fn list_regions() -> Result<Vec<RegionPack>> {
    let mut packs=Vec::new(); for p in pack_paths() { let (_,meta)=open_pack(&p).with_context(||format!("Invalid regional pack {}",p.display()))?; packs.push(meta); }
    packs.sort_by(|a,b|a.id.cmp(&b.id)); Ok(packs)
}
/// Remove only the named installed pack, leaving all other data untouched.
pub fn remove_region(id: &str) -> Result<()> {
    let _lock=process_lock()?;
    let mut ids = Vec::new();
    if valid_id(id) { ids.push(id.to_owned()); }
    if region_url(id).is_ok() { ids.push(download_id(id)); }
    if ids.is_empty() { bail!("Invalid location pack ID"); }
    let paths = pack_paths();
    for id in ids {
        let mut found = false;
        for path in &paths {
            if let Ok((_,pack))=open_pack(path) {
                if pack.id==id { fs::remove_file(path)?; found = true; }
            }
        }
        if found { return Ok(()); }
    }
    bail!("Location pack not installed: {id}")
}
fn names(tags: &Tags) -> Vec<String> {
    let mut result=Vec::new();
    if let Some(n)=tags.get("name") { if !n.trim().is_empty() { result.push(n.trim().to_owned()); } }
    for (k,v) in tags.iter() {
        if k.starts_with("name:") || ["alt_name","official_name","loc_name","short_name","old_name"].iter().any(|prefix| k.as_str()==*prefix || k.strip_prefix(*prefix).is_some_and(|suffix|suffix.starts_with(':'))) {
            for s in v.split(';') { if !s.trim().is_empty() { result.push(s.trim().to_owned()); } }
        }
    }
    result
}
fn neighborhood_place(tags: &Tags) -> bool {
    tags.get("place").is_some_and(|v|matches!(v.as_str(),"suburb"|"neighbourhood"|"neighborhood"|"quarter"|"city_district"|"district"|"borough"))
}
fn neighborhood_boundary(tags: &Tags) -> bool {
    neighborhood_place(tags) ||
        (tags.get("boundary").is_some_and(|v|v=="administrative") && !tags.get("place").is_some_and(|v|matches!(v.as_str(),"city"|"town"|"village"|"municipality")) &&
         (tags.get("border_type").is_some_and(|v|matches!(v.as_str(),"district"|"city_district"|"borough"|"suburb"|"neighbourhood"|"quarter")) ||
          tags.get("admin_level").and_then(|v|v.parse::<u8>().ok()).is_some_and(|v|(9..=10).contains(&v))))
}
fn city_boundary(tags: &Tags) -> bool {
    !neighborhood_boundary(tags) && tags.get("boundary").is_some_and(|v|v=="administrative") &&
        (tags.get("place").is_some_and(|v|matches!(v.as_str(),"city"|"town"|"village"|"municipality")) ||
         tags.get("admin_level").and_then(|v|v.parse::<u8>().ok()).is_some_and(|v|(6..=10).contains(&v)))
}
fn coords(conn: &Connection, ids: &[i64]) -> Result<Option<Vec<Point>>> {
    let mut stmt=conn.prepare_cached("SELECT lat,lon FROM nodes WHERE id=?1")?; let mut out=Vec::with_capacity(ids.len());
    for id in ids {
        let point: Option<Point> = stmt.query_row([id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        match point {
            Some(p) if p.0.is_finite() && p.1.is_finite() && (-90.0..=90.0).contains(&p.0) && (-180.0..=180.0).contains(&p.1) => out.push(p),
            _ => return Ok(None),
        }
    }
    Ok(Some(out))
}
fn insert_feature(conn: &Connection, kind: &str, aliases: &[String], geometry: &Geometry, osm_type: &str, osm_id: i64) -> Result<()> {
    let Some(name)=aliases.first() else { return Ok(()); };
    conn.prepare_cached("INSERT INTO features(kind,name,geometry,osm_type,osm_id) VALUES(?1,?2,?3,?4,?5)")?.execute(params![kind,name,serde_json::to_vec(geometry)?,osm_type,osm_id])?;
    let id=conn.last_insert_rowid();
    let mut insert=conn.prepare_cached("INSERT OR IGNORE INTO names(name,feature_id) VALUES(?1,?2)")?;
    for alias in aliases { let key=normalize(alias); if !key.is_empty() { insert.execute(params![key,id])?; } }
    let index=if kind=="city" { Some(("city_bounds","city_bound_refs")) }
        else if kind=="neighborhood" && matches!(geometry,Geometry::Polygons(_)) { Some(("neighborhood_bounds","neighborhood_bound_refs")) }
        else { None };
    if let Some((bounds,refs))=index {
        let area=Place{name:String::new(),region:String::new(),country:String::new(),timezone:None,kind:kind.into(),approximate:false,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry:geometry.clone()};
        for (min_lat,max_lat,min_lon,max_lon) in area.bounds() {
            conn.execute(&format!("INSERT INTO {bounds} VALUES(NULL,?1,?2,?3,?4)"),params![min_lat,max_lat,min_lon,max_lon])?;
            let bound=conn.last_insert_rowid();
            conn.execute(&format!("INSERT INTO {refs} VALUES(?1,?2)"),params![bound,id])?;
        }
    }
    Ok(())
}
// Join ways at their node IDs. Incomplete/ambiguous rings are omitted, never invented.
fn rings(mut pieces: Vec<Vec<i64>>) -> Option<Vec<Vec<i64>>> {
    let mut out=Vec::new();
    while let Some(mut ring)=pieces.pop() {
        if ring.len()<2 { return None; }
        while ring.first()!=ring.last() {
            let end=*ring.last()?;
            let candidates:Vec<_>=pieces.iter().enumerate().filter(|(_,p)|p.first()==Some(&end) || p.last()==Some(&end)).map(|(i,_)|i).collect();
            if candidates.len()!=1 { return None; }
            let mut next=pieces.swap_remove(candidates[0]);
            if next.last()==Some(&end) { next.reverse(); }
            ring.extend(next.into_iter().skip(1));
        }
        if ring.len()<4 { return None; }
        out.push(ring);
    }
    Some(out)
}
fn relation_geometry(stage: &Connection, refs: &[(String,i64)]) -> Result<Option<Geometry>> {
    let mut outer=Vec::new(); let mut inner=Vec::new();
    let mut stmt=stage.prepare_cached("SELECT nodes FROM ways WHERE id=?1")?;
    for (role,id) in refs {
        if role!="outer" && role!="inner" && !role.is_empty() { return Ok(None); }
        let json:Option<String>=stmt.query_row([id],|r|r.get(0)).optional()?;
        let Some(json)=json else { return Ok(None); }; let ids:Vec<i64>=serde_json::from_str(&json)?;
        if role=="inner" { inner.push(ids); } else { outer.push(ids); }
    }
    let (Some(outer),Some(inner))=(rings(outer),rings(inner)) else { return Ok(None); };
    if outer.is_empty() { return Ok(None); }
    let mut polygons=Vec::new();
    for ids in outer { let Some(points)=coords(stage,&ids)? else { return Ok(None); }; polygons.push(vec![points]); }
    for ids in inner { let Some(points)=coords(stage,&ids)? else { return Ok(None); };
        let Some(poly)=polygons.iter_mut().find(|poly| in_ring(points[0],&poly[0])) else { return Ok(None); }; poly.push(points);
    }
    Ok(Some(Geometry::Polygons(polygons)))
}
fn import_impl(directory: &Path,path: &Path,id: &str,source: &str,cancel: &AtomicBool,progress: &mut Reporter<'_>) -> Result<RegionPack> {
    if !valid_id(id) { bail!("Invalid location pack ID; use letters, digits, hyphens or underscores"); }
    check_cancel(cancel)?;
    let total=fs::metadata(path)?.len(); let mut file=File::open(path)?; let mut digest=Sha256::new(); let mut bytes=0; let mut buffer=[0;128*1024];
    report(progress,"checksum",0,Some(total));
    loop { check_cancel(cancel)?; let n=file.read(&mut buffer)?; if n==0 { break; } digest.update(&buffer[..n]); bytes+=n as u64; report(progress,"checksum",bytes,Some(total)); }
    let sha256=format!("{:x}",digest.finalize());
    let staging=temp_in(directory,"stage")?; let output=temp_in(directory,"pack")?;
    let stage=Connection::open(&staging.0)?; let pack=Connection::open(&output.0)?;
    stage.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA temp_store=FILE; PRAGMA cache_size=-32768; CREATE TABLE nodes(id INTEGER PRIMARY KEY, lat REAL NOT NULL, lon REAL NOT NULL); CREATE TABLE ways(id INTEGER PRIMARY KEY, nodes TEXT NOT NULL, aliases TEXT, street INTEGER NOT NULL, city INTEGER NOT NULL, neighborhood INTEGER NOT NULL); CREATE TABLE relations(id INTEGER PRIMARY KEY, refs TEXT NOT NULL, aliases TEXT NOT NULL, kind TEXT NOT NULL); BEGIN;")?;
    pack.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA temp_store=FILE; CREATE TABLE metadata(version INTEGER NOT NULL,id TEXT NOT NULL,source TEXT NOT NULL,sha256 TEXT NOT NULL,imported_at TEXT NOT NULL,city_count INTEGER NOT NULL,street_count INTEGER NOT NULL,attribution TEXT NOT NULL); CREATE TABLE features(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,name TEXT NOT NULL,geometry BLOB NOT NULL,osm_type TEXT NOT NULL,osm_id INTEGER NOT NULL); CREATE TABLE names(name TEXT NOT NULL,feature_id INTEGER NOT NULL,PRIMARY KEY(name,feature_id)) WITHOUT ROWID; CREATE VIRTUAL TABLE city_bounds USING rtree(id,min_lat,max_lat,min_lon,max_lon); CREATE TABLE city_bound_refs(id INTEGER PRIMARY KEY,feature_id INTEGER NOT NULL); CREATE VIRTUAL TABLE neighborhood_bounds USING rtree(id,min_lat,max_lat,min_lon,max_lon); CREATE TABLE neighborhood_bound_refs(id INTEGER PRIMARY KEY,feature_id INTEGER NOT NULL); BEGIN;")?;
    pack.execute_batch("CREATE INDEX names_by_feature ON names(feature_id);")?;
    file.rewind()?;
    let mut pbf=BufReader::new(file); let mut count=0_u64;
    let mut insert_node=stage.prepare("INSERT INTO nodes VALUES(?1,?2,?3)")?;
    let mut insert_way=stage.prepare("INSERT INTO ways VALUES(?1,?2,?3,?4,?5,?6)")?;
    let mut insert_relation=stage.prepare("INSERT INTO relations VALUES(?1,?2,?3,?4)")?;
    let scanned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
    while let Some(blob) = next_blob(&mut pbf, cancel)? {
    for obj in osmpbfreader::blobs::result_blob_into_iter(Ok(blob)) {
        if count%8192==0 { check_cancel(cancel)?; report(progress,"scan",count,None); } count+=1;
        match obj.context("Invalid OSM PBF")? {
            OsmObj::Node(n) => {
                let point=(n.lat(),n.lon());
                insert_node.execute(params![n.id.0,point.0,point.1])?;
                if neighborhood_place(&n.tags) && point.0.is_finite() && point.1.is_finite() && (-90.0..=90.0).contains(&point.0) && (-180.0..=180.0).contains(&point.1) {
                    insert_feature(&pack,"neighborhood",&names(&n.tags),&Geometry::Circle(point),"node",n.id.0)?;
                }
            }
            OsmObj::Way(w) => {
                let aliases=names(&w.tags); let street=!aliases.is_empty() && w.tags.contains_key("highway"); let city=!aliases.is_empty() && city_boundary(&w.tags) && w.is_closed();
                let neighborhood=!aliases.is_empty() && neighborhood_boundary(&w.tags) && w.is_closed();
                let ids:Vec<i64>=w.nodes.iter().map(|n|n.0).collect();
                insert_way.execute(params![w.id.0,serde_json::to_string(&ids)?,serde_json::to_string(&aliases)?,street,city,neighborhood])?;
            }
            OsmObj::Relation(r) => {
                let aliases=names(&r.tags);
                let kind=if neighborhood_boundary(&r.tags) { "neighborhood" } else if city_boundary(&r.tags) { "city" } else { "" };
                if !aliases.is_empty() && !kind.is_empty() && r.tags.get("type").is_some_and(|v|v=="boundary" || v=="multipolygon") {
                    let mut refs=Vec::new(); let mut supported=true;
                    for reference in r.refs { match reference.member { OsmId::Way(id)=>refs.push((reference.role.to_string(),id.0)), _=>{ if reference.role=="outer" || reference.role=="inner" { supported=false; } } } }
                    if supported && !refs.is_empty() { insert_relation.execute(params![r.id.0,serde_json::to_string(&refs)?,serde_json::to_string(&aliases)?,kind])?; }
                }
            }
        }
    }
    }
    Ok(())
    }));
    scanned.map_err(|_| anyhow::anyhow!("Invalid or truncated OSM PBF"))??;
    if count==0 { bail!("OSM PBF contains no objects"); }
    drop(insert_node); drop(insert_way); drop(insert_relation);
    stage.execute_batch("COMMIT;")?;
    let mut city_count=0_u64; let mut street_count=0_u64;
    {
        let mut stmt=stage.prepare("SELECT id,nodes,aliases,street,city,neighborhood FROM ways WHERE street OR city OR neighborhood")?;
        let mut rows=stmt.query([])?; let mut seen=0_u64;
        while let Some(row)=rows.next()? {
            if seen%2048==0 { check_cancel(cancel)?; report(progress,"streets",seen,None); } seen+=1;
            let osm_id:i64=row.get(0)?;
            let ids:Vec<i64>=serde_json::from_str(&row.get::<_,String>(1)?)?;
            let aliases:Vec<String>=serde_json::from_str(&row.get::<_,String>(2)?)?;
            let Some(points)=coords(&stage,&ids)? else { continue; };
            let city=row.get::<_,bool>(4)? && points.len()>=4;
            let neighborhood=row.get::<_,bool>(5)? && points.len()>=4;
            if row.get::<_,bool>(3)? && points.len()>=2 {
                if city || neighborhood { insert_feature(&pack,"street",&aliases,&Geometry::Lines(vec![points.clone()]),"way",osm_id)?; }
                else { insert_feature(&pack,"street",&aliases,&Geometry::Lines(vec![points]),"way",osm_id)?; street_count+=1; continue; }
                street_count+=1;
            }
            if city { insert_feature(&pack,"city",&aliases,&Geometry::Polygons(vec![vec![points]]),"way",osm_id)?; city_count+=1; }
            else if neighborhood { insert_feature(&pack,"neighborhood",&aliases,&Geometry::Polygons(vec![vec![points]]),"way",osm_id)?; }
        }
    }
    {
        let mut stmt=stage.prepare("SELECT id,refs,aliases,kind FROM relations")?; let mut rows=stmt.query([])?; let mut seen=0;
        while let Some(row)=rows.next()? {
            if seen%512==0 { check_cancel(cancel)?; report(progress,"boundaries",seen,None); } seen+=1;
            let osm_id:i64=row.get(0)?;
            let refs:Vec<(String,i64)>=serde_json::from_str(&row.get::<_,String>(1)?)?;
            let aliases:Vec<String>=serde_json::from_str(&row.get::<_,String>(2)?)?;
            let kind:String=row.get(3)?;
            if let Some(geometry)=relation_geometry(&stage,&refs)? { insert_feature(&pack,&kind,&aliases,&geometry,"relation",osm_id)?; if kind=="city" { city_count+=1; } }
        }
    }
    check_cancel(cancel)?; report(progress,"finalize",0,None);
    let imported_at=chrono::Utc::now().to_rfc3339();
    pack.execute("INSERT INTO metadata VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![VERSION,id,source,sha256,imported_at,city_count,street_count,ATTRIBUTION])?;
    pack.execute_batch("COMMIT; PRAGMA synchronous=FULL;")?;
    let check:String=pack.query_row("PRAGMA integrity_check",[],|r|r.get(0))?; if check!="ok" { bail!("Regional pack integrity check failed: {check}"); }
    drop(pack); drop(stage); check_cancel(cancel)?;
    // A unique file becomes visible by one rename. Old versions are removed only
    // after the new complete pack is in place, including on Windows.
    let dest=directory.join(format!("{}-{}.sqlite",id,uuid::Uuid::new_v4()));
    fs::rename(&output.0,&dest)?;
    for old in pack_paths_in(directory) { if old!=dest { if let Ok((_,meta))=open_pack(&old) { if meta.id==id { let _=fs::remove_file(old); } } } }
    report(progress,"finalize",1,Some(1));
    Ok(RegionPack{id:id.to_owned(),source:source.to_owned(),sha256,imported_at,city_count,street_count})
}

// Query each pack afresh: installs/removals become visible without restarting.
#[derive(Clone)]
struct BoundaryLocality { area: Place, region: String, country: String, code: String, timezone: Option<String> }
fn street_boundary(point: Point, packs: &[Connection], cache: &mut HashMap<(usize,i64),Option<BoundaryLocality>>) -> Option<(usize,i64)> {
    for (pack_index,db) in packs.iter().enumerate() {
        let Ok(mut stmt)=db.prepare_cached("SELECT r.feature_id FROM city_bounds b JOIN city_bound_refs r ON r.id=b.id WHERE b.min_lat<=?1 AND b.max_lat>=?1 AND b.min_lon<=?2 AND b.max_lon>=?2 ORDER BY (b.max_lat-b.min_lat)*(b.max_lon-b.min_lon),r.feature_id") else { continue; };
        let Ok(rows)=stmt.query_map(params![point.0,point.1],|r|r.get::<_,i64>(0)) else { continue; };
        for id in rows.flatten() {
            let locality=cache.entry((pack_index,id)).or_insert_with(|| {
                let (name,bytes):(String,Vec<u8>)=db.query_row("SELECT name,geometry FROM features WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?))).ok()?;
                let geometry:Geometry=serde_json::from_slice(&bytes).ok()?;
                let area=Place{name:name.clone(),region:String::new(),country:String::new(),timezone:None,kind:"city".into(),approximate:false,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry};
                let city=CITIES.names.get(&normalize(&name)).into_iter().flatten().map(|id|&CITIES.entries[*id])
                    .filter(|c|c.place.kind=="city" && match c.place.geometry { Geometry::Circle(p)=>area.contains(p.0,p.1),_=>false })
                    .max_by_key(|c|c.population);
                let (region,country,code,timezone)=if let Some(c)=city {
                    (if c.place.region.is_empty(){c.place.name.clone()}else{format!("{}, {}",c.place.name,c.place.region)},c.place.country.clone(),c.code.clone(),c.place.timezone.clone())
                } else { (name,String::new(),String::new(),None) };
                Some(BoundaryLocality{area,region,country,code,timezone})
            });
            if let Some(locality)=locality { if locality.area.contains(point.0,point.1) { return Some((pack_index,id)); } }
        }
    }
    None
}

// A GeoNames alias need not occur in the OSM tags. Match the boundary's own
// name to the same city and its centroid, rather than only the typed alias.
fn upgrade_cities(out: &mut [Place], packs: &[Connection]) {
    for city in out.iter_mut().filter(|p|p.kind=="city" && p.approximate) {
        let Geometry::Circle(point)=city.geometry else { continue; };
        for db in packs {
            let Ok(mut stmt)=db.prepare_cached("SELECT f.name,f.geometry FROM city_bounds b JOIN city_bound_refs r ON r.id=b.id JOIN features f ON f.id=r.feature_id WHERE b.min_lat<=?1 AND b.max_lat>=?1 AND b.min_lon<=?2 AND b.max_lon>=?2") else { continue; };
            let Ok(rows)=stmt.query_map(params![point.0,point.1],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Vec<u8>>(1)?))) else { continue; };
            let mut found=None;
            for (name,bytes) in rows.flatten() {
                let same=CITIES.names.get(&normalize(&name)).into_iter().flatten().any(|id| {
                    let c=&CITIES.entries[*id].place;
                    c.name==city.name && c.region==city.region && c.country==city.country && matches!(c.geometry,Geometry::Circle(p) if p==point)
                });
                if !same { continue; }
                let Ok(geometry)=serde_json::from_slice::<Geometry>(&bytes) else { continue; };
                let candidate=Place{geometry,approximate:false,..city.clone()};
                if candidate.contains(point.0,point.1) { found=Some(candidate); break; }
            }
            if let Some(exact)=found { *city=exact; break; }
        }
    }
}

// Match all OSM aliases against the same GeoNames record, not just the typed
// alias. Both the shared name and containment of its point are required.
fn upgrade_neighborhoods(out: &mut [Place], packs: &[Connection]) {
    for place in out.iter_mut().filter(|p|p.kind=="neighborhood" && p.approximate) {
        let Geometry::Circle(point)=place.geometry else { continue; };
        for db in packs {
            // Version 1 packs created before neighborhood indexing have no
            // such tables; they remain usable for cities and streets.
            let Ok(mut stmt)=db.prepare_cached("SELECT n.name,f.geometry FROM neighborhood_bounds b JOIN neighborhood_bound_refs r ON r.id=b.id JOIN features f ON f.id=r.feature_id JOIN names n ON n.feature_id=f.id WHERE b.min_lat<=?1 AND b.max_lat>=?1 AND b.min_lon<=?2 AND b.max_lon>=?2") else { continue; };
            let mut found=None;
            for lookup in [Some(point), place.alternative_center].into_iter().flatten() {
                let Ok(rows)=stmt.query_map(params![lookup.0,lookup.1],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Vec<u8>>(1)?))) else { continue; };
                for (alias,bytes) in rows.flatten() {
                    let same=CITIES.names.get(&alias).into_iter().flatten().any(|id| {
                        let c=&CITIES.entries[*id].place;
                        c.kind=="neighborhood" && c.name==place.name && c.region==place.region && c.country==place.country && matches!(c.geometry,Geometry::Circle(p) if p==point)
                    });
                    if !same { continue; }
                    let Ok(geometry)=serde_json::from_slice::<Geometry>(&bytes) else { continue; };
                    if !matches!(geometry,Geometry::Polygons(_)) { continue; }
                    let candidate=Place{geometry,approximate:false,..place.clone()};
                    if candidate.contains(lookup.0,lookup.1) { found=Some(candidate); break; }
                }
                if found.is_some() { break; }
            }
            if let Some(exact)=found { *place=exact; break; }
        }
    }
}

pub(super) fn augment(name: &str, qualifiers: &[String], out: &mut Vec<Place>) {
    let city_ids:HashSet<usize>=CITIES.names.get(name).into_iter().flatten().copied().collect();
    let mut streets:HashMap<(String,String,String,bool,Option<(usize,i64)>),usize>=out.iter().enumerate().filter(|(_,p)|p.kind=="street")
        .map(|(i,p)|((normalize(&p.name),p.region.clone(),p.country.clone(),p.locality_approximate,p.locality_key),i)).collect();
    let packs:Vec<Connection>=pack_paths().into_iter().filter_map(|path|open_pack(&path).ok().map(|(db,_)|db)).collect();
    upgrade_cities(out,&packs);
    upgrade_neighborhoods(out,&packs);
    let mut neighborhoods=Vec::new();
    let mut boundaries=HashMap::new();
    for db in &packs {
        let Ok(mut stmt)=db.prepare("SELECT f.kind,f.name,f.geometry FROM names n JOIN features f ON f.id=n.feature_id WHERE n.name=?1") else { continue; };
        let Ok(rows)=stmt.query_map([name],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Vec<u8>>(2)?))) else { continue; };
        for row in rows.flatten() {
            let Ok(geometry)=serde_json::from_slice::<Geometry>(&row.2) else { continue; };
            if row.0=="city" {
                let mut represented=false;
                for id in &city_ids {
                    let city=&CITIES.entries[*id];
                    if city.place.kind!="city" { continue; }
                    let Geometry::Circle(point)=city.place.geometry else { continue; };
                    let candidate=Place{geometry:geometry.clone(),approximate:false,..city.place.clone()};
                    if candidate.contains(point.0,point.1) && matches_qualifiers(&candidate,&city.code,qualifiers) {
                        represented=true;
                        if let Some(existing)=out.iter_mut().find(|p|p.name==city.place.name && p.region==city.place.region && p.country==city.place.country && p.timezone==city.place.timezone && matches!(&p.geometry,Geometry::Circle(center) if *center==point)) { *existing=candidate; }
                        else if !out.iter().any(|p|p.name==city.place.name && p.region==city.place.region && p.country==city.place.country && !p.approximate && p.contains(point.0,point.1)) { out.push(candidate); }
                    }
                }
                if !represented && qualifiers.is_empty() {
                    out.push(Place{name:row.1.clone(),region:String::new(),country:String::new(),timezone:None,
                        kind:"city".into(),approximate:false,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry});
                }
            } else if row.0=="neighborhood" {
                let point=match &geometry {
                    Geometry::Circle(p)=>*p,
                    Geometry::Polygons(polys)=>match polys.first().and_then(|p|p.first()).and_then(|r|r.first()) { Some(p)=>*p, None=>continue },
                    _=>continue,
                };
                let approximate=matches!(geometry,Geometry::Circle(_));
                let mut represented=false;
                for id in &city_ids {
                    let city=&CITIES.entries[*id];
                    if city.place.kind!="neighborhood" { continue; }
                    let Geometry::Circle(center)=city.place.geometry else { continue; };
                    let same=if approximate {
                        super::distance(point,center)<=100.0
                            || city.place.alternative_center.is_some_and(|other| super::distance(point,other)<=100.0)
                    } else {
                        let candidate=Place{geometry:geometry.clone(),approximate:false,..city.place.clone()};
                        candidate.contains(center.0,center.1)
                            || city.place.alternative_center.is_some_and(|other| candidate.contains(other.0,other.1))
                    };
                    if !same || !matches_qualifiers(&city.place,&city.code,qualifiers) { continue; }
                    represented=true;
                    if !approximate && !out.iter().any(|p|p.kind=="neighborhood" && p.name==city.place.name && p.region==city.place.region && p.country==city.place.country && !p.approximate && (p.contains(center.0,center.1) || city.place.alternative_center.is_some_and(|other| p.contains(other.0,other.1)))) {
                        let candidate=Place{geometry:geometry.clone(),approximate:false,..city.place.clone()};
                        if let Some(existing)=out.iter_mut().find(|p|p.kind=="neighborhood" && p.name==city.place.name && p.region==city.place.region && p.country==city.place.country && matches!(p.geometry,Geometry::Circle(p) if p==center)) { *existing=candidate; }
                        else { out.push(candidate); }
                    }
                }
                if represented { continue; }
                let boundary_id=street_boundary(point,&packs,&mut boundaries);
                let boundary=boundary_id.and_then(|id|boundaries.get(&id)).and_then(Option::as_ref);
                let locality_approximate=boundary.is_none();
                let (region,country,code,timezone)=if let Some(c)=boundary { (c.region.clone(),c.country.clone(),c.code.clone(),c.timezone.clone()) }
                    else if let Some(c)=nearby_city(point) { (if c.place.region.is_empty(){c.place.name.clone()}else{format!("{}, {}",c.place.name,c.place.region)},c.place.country.clone(),c.code.clone(),c.place.timezone.clone()) }
                    else { (String::new(),String::new(),String::new(),None) };
                let place=Place{name:row.1.clone(),region,country,timezone,kind:"neighborhood".into(),approximate,locality_approximate,locality_key:boundary_id,constraint:None,alternative_center:None,geometry};
                if !qualifiers.is_empty() && (locality_approximate || !matches_qualifiers(&place,&code,qualifiers)) { continue; }
                neighborhoods.push(place);
            } else if row.0=="street" {
                let Geometry::Lines(lines)=&geometry else { continue; };
                let mut seen=HashSet::new();
                for point in lines.iter().flatten().copied() {
                    let boundary_id=street_boundary(point,&packs,&mut boundaries);
                    let boundary=boundary_id.and_then(|id|boundaries.get(&id)).and_then(Option::as_ref);
                    let locality_approximate=boundary.is_none();
                    let (region,country,code,timezone)=if let Some(c)=boundary { (c.region.clone(),c.country.clone(),c.code.clone(),c.timezone.clone()) }
                        else if let Some(c)=nearby_city(point) { (if c.place.region.is_empty(){c.place.name.clone()}else{format!("{}, {}",c.place.name,c.place.region)},c.place.country.clone(),c.code.clone(),c.place.timezone.clone()) }
                        else { (String::new(),String::new(),String::new(),None) };
                    let locality_key=boundary_id;
                    let key=(normalize(&row.1),region.clone(),country.clone(),locality_approximate,locality_key);
                    if !seen.insert(key.clone()) { continue; }
                    let mut place=Place{name:row.1.clone(),region,country,timezone,kind:"street".into(),approximate:false,locality_approximate,locality_key,constraint:None,alternative_center:None,geometry:geometry.clone()};
                    if !qualifiers.is_empty() && (locality_approximate || !matches_qualifiers(&place,&code,qualifiers)) { continue; }
                    if let Some(idx)=streets.get(&key).copied() {
                        if let (Geometry::Lines(existing),Geometry::Lines(add))=(&mut out[idx].geometry,&geometry) { existing.extend(add.iter().cloned()); }
                    } else {
                        if let Some(city)=boundary { place.constraint=Some(Box::new(city.area.geometry.clone())); }
                        streets.insert(key,out.len()); out.push(place);
                    }
                }
            }
        }
    }
    // A named place node and a boundary sharing this alias describe the same
    // place only when the node is actually inside that boundary.
    let keep:Vec<_>=neighborhoods.iter().map(|place| {
        let Geometry::Circle(point)=place.geometry else { return true; };
        !neighborhoods.iter().chain(out.iter()).any(|area| area.kind=="neighborhood" && !area.approximate
            && (place.locality_key.is_none() || area.locality_key.is_none() || place.locality_key==area.locality_key)
            && area.contains(point.0,point.1))
    }).collect();
    out.extend(neighborhoods.into_iter().zip(keep).filter_map(|(p,keep)|keep.then_some(p)));
}

// Only a bounded set of names is suggested; each selected name is then loaded
// without a row limit so all of its street segments remain searchable.
pub(super) fn suggest(name: &str, qualifiers: &[String], out: &mut Vec<Place>) {
    let mut candidates=std::collections::BTreeSet::new();
    for path in pack_paths() {
        let Ok((db,_))=open_pack(&path) else { continue; };
        let upper=format!("{name}\u{10ffff}");
        if let Ok(mut stmt)=db.prepare("SELECT DISTINCT name FROM names WHERE name>=?1 AND name<?2 LIMIT 20") {
            if let Ok(rows)=stmt.query_map(params![name,upper],|r|r.get::<_,String>(0)) {
                candidates.extend(rows.flatten());
            };
        }
        if candidates.len()<20 {
            let first=name.chars().next().unwrap_or_default().to_string();
            let upper=format!("{first}\u{10ffff}");
            if let Ok(mut stmt)=db.prepare("SELECT DISTINCT name FROM names WHERE name>=?1 AND name<?2 LIMIT 10000") {
                if let Ok(rows)=stmt.query_map(params![first,upper],|r|r.get::<_,String>(0)) {
                    for alias in rows.flatten() {
                        if super::edits_one(name,&alias) { candidates.insert(alias); if candidates.len()>=20 { break; } }
                    }
                };
            }
        }
    }
    for candidate in candidates.into_iter().take(20) { augment(&candidate,qualifiers,out); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while value >= 128 { out.push((value as u8) | 0x80); value >>= 7; }
        out.push(value as u8);
        out
    }

    fn number(field: u64, value: u64) -> Vec<u8> {
        let mut out = varint(field << 3);
        out.extend(varint(value));
        out
    }

    fn bytes(field: u64, value: &[u8]) -> Vec<u8> {
        let mut out = varint((field << 3) | 2);
        out.extend(varint(value.len() as u64));
        out.extend(value);
        out
    }

    // One untagged OSM node is enough to produce a real regional pack.
    fn tiny_pbf() -> Vec<u8> {
        let mut node = number(1, 2); // zigzag-encoded node ID 1
        node.extend(number(8, 0));
        node.extend(number(9, 0));
        let mut primitive = bytes(1, &bytes(1, b""));
        primitive.extend(bytes(2, &bytes(1, &node)));
        let blob = bytes(1, &primitive);
        let mut header = bytes(1, b"OSMData");
        header.extend(number(3, blob.len() as u64));
        let mut frame = (header.len() as u32).to_be_bytes().to_vec();
        frame.extend(header);
        frame.extend(blob);
        frame
    }

    #[test]
    fn failed_or_cancelled_replacement_keeps_installed_pack() {
        let directory = tempfile::tempdir().unwrap();
        let pbf = directory.path().join("fixture.pbf");
        fs::write(&pbf, tiny_pbf()).unwrap();
        let id = region_pack_id("africa/egypt").unwrap();
        let cancel = AtomicBool::new(false);
        let mut ignore = |_| {};
        let installed = import_impl(directory.path(), &pbf, &id, "original", &cancel, &mut Reporter::new(&mut ignore)).unwrap();
        assert_eq!(installed.id, id);
        let old = pack_paths_in(directory.path());
        assert_eq!(old.len(), 1);

        let invalid = directory.path().join("invalid.pbf");
        fs::write(&invalid, b"bad PBF").unwrap();
        assert!(import_impl(directory.path(), &invalid, &id, "replacement", &cancel, &mut Reporter::new(&mut ignore)).is_err());
        assert_eq!(pack_paths_in(directory.path()), old);
        assert_eq!(open_pack(&old[0]).unwrap().1.source, "original");

        let mut stop_at_commit = |progress: ImportProgress| {
            if progress.phase == "finalize" && progress.completed == 0 {
                cancel.store(true, Ordering::Release);
            }
        };
        let error = import_impl(directory.path(), &pbf, &id, "replacement", &cancel, &mut Reporter::new(&mut stop_at_commit)).unwrap_err();
        assert!(error.downcast_ref::<crate::geo_download::Cancelled>().is_some());
        assert_eq!(pack_paths_in(directory.path()), old);
        assert_eq!(open_pack(&old[0]).unwrap().1.source, "original");
        assert!(fs::read_dir(directory.path()).unwrap().all(|entry|
            !entry.unwrap().file_name().to_string_lossy().starts_with('.')));
    }

    #[test]
    fn region_pack_ids_are_validated_and_stable() {
        assert_eq!(region_pack_id("africa/egypt").as_deref(), Some("egypt-08ca3ca5549c"));
        assert_eq!(region_pack_id("egypt").as_deref(), Some("egypt-b116c99a2c11"));
        assert_eq!(region_pack_id("europe/germany/berlin").as_deref(), Some("berlin-26c56022f0b9"));
        for invalid in ["", "/egypt", "egypt/", "africa//egypt", "../egypt",
            "Africa/egypt", "africa/egypt?x=1", "africa/مصر", "africa\\egypt"] {
            assert_eq!(region_pack_id(invalid), None, "{invalid}");
        }
        assert_eq!(region_pack_id(&"a".repeat(201)), None);
        let long = "a".repeat(200);
        let id = region_pack_id(&long).unwrap();
        assert_eq!(id.len(), 100);
        assert!(valid_id(&id));
    }

    #[cfg(unix)]
    #[test]
    fn location_data_lock_excludes_other_writers() {
        let directory = tempfile::tempdir().unwrap();
        let first = lock_directory(directory.path()).unwrap();
        assert!(lock_directory(directory.path()).is_err());
        drop(first);
        assert!(lock_directory(directory.path()).is_ok());
    }
}
