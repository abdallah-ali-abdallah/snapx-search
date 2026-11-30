use snapx::place_search::{import_pbf, list_regions, region_download_size, remove_region, resolve, resolve_exact};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;

// A tiny, uncompressed OSM PBF with two outer rings, a hole and two named
// street segments. This is a test fixture, not a distributed location pack.
fn varint(mut n: u64) -> Vec<u8> { let mut b=Vec::new(); while n>=128 { b.push((n as u8)|128); n>>=7; } b.push(n as u8); b }
fn number(field:u64,n:u64) -> Vec<u8> { let mut b=varint(field<<3); b.extend(varint(n)); b }
fn bytes(field:u64,data:&[u8]) -> Vec<u8> { let mut b=varint((field<<3)|2); b.extend(varint(data.len() as u64)); b.extend(data); b }
fn zigzag(n:i64)->u64 { ((n<<1) ^ (n>>63)) as u64 }
fn packed(values:impl IntoIterator<Item=u64>) -> Vec<u8> { values.into_iter().flat_map(varint).collect() }
fn node(id:i64,lat:f64,lon:f64) -> Vec<u8> {
    let mut b=number(1,zigzag(id)); b.extend(number(8,zigzag((lat*1e7_f64).round() as i64))); b.extend(number(9,zigzag((lon*1e7_f64).round() as i64))); b
}
fn tags(b:&mut Vec<u8>, keys:&[u64],vals:&[u64]) { b.extend(bytes(2,&packed(keys.iter().copied()))); b.extend(bytes(3,&packed(vals.iter().copied()))); }
fn way(id:u64,refs:&[i64], keys:&[u64],vals:&[u64]) -> Vec<u8> {
    let mut b=number(1,id); tags(&mut b,keys,vals); let mut previous=0;
    b.extend(bytes(8,&packed(refs.iter().map(|id| { let d=*id-previous; previous=*id; zigzag(d) })))); b
}
fn frame(kind:&str, blob:&[u8]) -> Vec<u8> {
    let mut header=bytes(1,kind.as_bytes()); header.extend(number(3,blob.len() as u64));
    let mut out=(header.len() as u32).to_be_bytes().to_vec(); out.extend(header); out.extend(blob); out
}
fn block(kind:&str, data:&[u8]) -> Vec<u8> { frame(kind, &bytes(1,data)) }
fn fixture() -> Vec<u8> {
    let strings=["","type","multipolygon","boundary","administrative","admin_level","8","name","Cairo","highway","residential","Test Street","name:ar","طريق الاختبار","outer","inner","Fixture Quay","Outlying Path",
        "place","suburb","Fixture District","حي التجربة","alt_name:ar","حي بديل","neighbourhood","Point Borough","quarter","Way Quarter","9","Boulaq","حي النقطة","Garden City","Unrelated Boundary"];
    let mut table=Vec::new(); for s in strings { table.extend(bytes(1,s.as_bytes())); }
    let mut nodes=Vec::new();
    for (id,lat,lon) in [
        (1,30.04,31.23),(2,30.04,31.27),(3,30.09,31.27),(4,30.09,31.23),
        (5,30.07,31.24),(6,30.07,31.25),(7,30.08,31.25),(8,30.08,31.24),
        (9,30.062,31.24),(10,30.062,31.25),(11,30.062,31.26),
        (12,30.10,31.23),(13,30.10,31.24),(14,30.11,31.24),(15,30.11,31.23),
        (16,30.062,31.28),(17,30.2,31.25),(18,30.2,31.26),
        (22,30.045,31.233),(23,30.045,31.258),(24,30.059,31.258),(25,30.059,31.233),
        (26,30.052,31.243),(27,30.052,31.247),(28,30.055,31.247),(29,30.055,31.243),
        (30,30.082,31.254),(31,30.082,31.266),(32,30.088,31.266),(33,30.088,31.254),
        (34,30.059,31.230),(35,30.059,31.233),(36,30.063,31.233),(37,30.063,31.230),
        (38,30.12,31.15),(39,30.12,31.16),(40,30.13,31.16),(41,30.13,31.15),
        (42,30.04,31.44),(43,30.04,31.45),(44,30.045,31.45),(45,30.045,31.44),
    ] { nodes.extend(bytes(1,&node(id,lat,lon))); }
    for (id,lat,lon,kind,name) in [(19,30.05,31.24,19,20),(20,30.105,31.235,24,20),(21,30.063,31.255,26,25)] {
        let mut n=node(id,lat,lon);
        if id==21 { tags(&mut n,&[18,7,12],&[kind,name,30]); } else { tags(&mut n,&[18,7],&[kind,name]); }
        nodes.extend(bytes(1,&n));
    }
    let mut ways=Vec::new();
    for w in [way(101,&[1,2,3],&[],&[]),way(102,&[3,4,1],&[],&[]),way(103,&[5,6,7,8,5],&[],&[]),way(104,&[12,13,14,15,12],&[],&[]),way(105,&[9,10],&[9,7,12],&[10,11,13]),way(106,&[10,11],&[9,7,12],&[10,11,13]),way(107,&[11,16],&[9,7,12],&[10,11,13]),way(108,&[17,18],&[9,7],&[10,17]),way(109,&[30,31,32,33,30],&[18,7],&[26,27]),way(110,&[22,23,24,25,22],&[],&[]),way(111,&[26,27,28,29,26],&[],&[]),way(112,&[34,35,36,37,34],&[18,7],&[19,29]),way(113,&[38,39,40,41,38],&[18,7],&[19,31]),way(114,&[42,43,44,45,42],&[18,7],&[19,32])] { ways.extend(bytes(3,&w)); }
    let mut rel=number(1,201); tags(&mut rel,&[1,3,5,7],&[2,4,6,8]);
    rel.extend(bytes(8,&packed([14,14,15]))); rel.extend(bytes(9,&packed([zigzag(101),zigzag(1),zigzag(1)]))); rel.extend(bytes(10,&packed([1,1,1])));
    let mut relations=Vec::new(); relations.extend(bytes(4,&rel));
    let mut second=number(1,202); tags(&mut second,&[1,3,5,7],&[2,4,6,16]);
    second.extend(bytes(8,&packed([14]))); second.extend(bytes(9,&packed([zigzag(104)]))); second.extend(bytes(10,&packed([1])));
    relations.extend(bytes(4,&second));
    let mut district=number(1,203); tags(&mut district,&[1,3,5,7,12,22],&[2,4,28,20,21,23]);
    district.extend(bytes(8,&packed([14,15]))); district.extend(bytes(9,&packed([zigzag(110),zigzag(1)]))); district.extend(bytes(10,&packed([1,1])));
    relations.extend(bytes(4,&district));
    let mut primitive=bytes(1,&table); primitive.extend(bytes(2,&nodes)); primitive.extend(bytes(2,&ways)); primitive.extend(bytes(2,&relations));
    block("OSMData",&primitive)
}

fn compressed_fixture() -> Vec<u8> {
    use protobuf::Message;
    let source = fixture();
    let header = u32::from_be_bytes(source[..4].try_into().unwrap()) as usize;
    let blob = osmpbfreader::fileformat::Blob::parse_from_bytes(&source[4+header..]).unwrap();
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(blob.raw()).unwrap();
    let mut compressed = number(2, blob.raw().len() as u64);
    compressed.extend(bytes(3, &encoder.finish().unwrap()));
    frame("OSMData", &compressed)
}

#[test]
fn offline_cities_and_install_remove_pbf() {
    const PROFILE: &str = "SNAPX_TEST_PLACE_PROFILE";
    let Some(home) = std::env::var_os(PROFILE).map(PathBuf::from) else {
        let home = tempfile::tempdir().unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "offline_cities_and_install_remove_pbf"])
            .env(PROFILE, home.path())
            .env("SNAPX_ROOT", home.path())
            .output().unwrap();
        assert!(child.status.success(), "isolated place test failed:\n{}\n{}",
            String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        return;
    };
    // A non-ASCII exact alias keeps the user's localized spelling in `name`; the
    // linked GeoNames record is identified by its country and timezone.
    let cairo=resolve_exact("القَاهِرَة, Egypt").into_iter()
        .find(|p|p.country=="Egypt" && p.timezone.as_deref()==Some("Africa/Cairo")).unwrap();
    assert_eq!(cairo.timezone.as_deref(),Some("Africa/Cairo")); assert!(cairo.approximate);
    assert!(cairo.contains(30.06263,31.24967)); assert!(!cairo.contains(31.0,31.24967));
    assert!(resolve_exact("BERLÍN, Germany").iter().any(|p|p.timezone.as_deref()==Some("Europe/Berlin")));
    assert!(!resolve_exact("London, United Kingdom").is_empty());
    assert!(resolve_exact("London, United Kingdom").iter().all(|p|p.country=="United Kingdom"));
    assert!(resolve_exact("please find my beautiful images").is_empty());
    assert!(resolve("Cair").iter().any(|p|p.name=="Cairo"));
    assert!(resolve("Caior").iter().any(|p|p.name=="Cairo"));
    assert!(region_download_size("../bad").is_err());

    let path=home.join("fixture.pbf"); let source=fixture(); std::fs::write(&path,&source).unwrap();
    let cancel=AtomicBool::new(false);
    let pack=import_pbf(&path,"test-cairo",&cancel,|_|{}).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(),source); assert_eq!(pack.city_count,2); assert_eq!(pack.street_count,4);
    assert_eq!(list_regions().unwrap()[0].id,"test-cairo");
    let region_dir=home.join("data/place-regions");
    let pack_path=std::fs::read_dir(&region_dir).unwrap().next().unwrap().unwrap().path();
    let db=rusqlite::Connection::open(pack_path).unwrap();
    for (source,id) in [("node",19_i64),("way",109),("relation",203)] {
        let found:i64=db.query_row("SELECT COUNT(*) FROM features WHERE kind='neighborhood' AND osm_type=?1 AND osm_id=?2",rusqlite::params![source,id],|r|r.get(0)).unwrap();
        assert_eq!(found,1);
    }
    drop(db);
    let cairo=resolve_exact("Cairo, Egypt").into_iter().find(|p|p.name=="Cairo").unwrap();
    assert!(!cairo.approximate); assert!(cairo.contains(30.06263,31.24967));
    assert!(!cairo.contains(30.075,31.245)); assert!(!cairo.contains(30.105,31.235));
    assert!(!cairo.contains(30.2,31.25));
    let alias=resolve_exact("El Cairo, Egypt").into_iter().find(|p|p.name=="Cairo").unwrap();
    assert!(!alias.approximate && !alias.contains(30.2,31.25));
    assert!(resolve_exact("Fixture Quay").iter().any(|p|p.kind=="city" && p.contains(30.105,31.235)));
    let street=resolve_exact("طريق الاختبار").into_iter().find(|p|p.kind=="street").unwrap();
    assert!(street.label().contains("nearby")); assert!(street.contains(30.062,31.255)); assert!(!street.contains(30.064,31.255));
    let qualified=resolve_exact("Test Street, Cairo");
    assert!(qualified.iter().any(|p|p.kind=="street" && p.contains(30.062,31.255)));
    assert!(qualified.iter().filter(|p|p.kind=="street").all(|p|!p.contains(30.062,31.275)));
    assert!(resolve_exact("Test Street").iter().any(|p|p.kind=="street" && p.contains(30.062,31.275)));
    assert!(resolve_exact("Outlying Path").iter().any(|p|p.label().contains("approximate locality")));
    assert!(resolve_exact("Outlying Path, Cairo").is_empty());
    assert!(resolve("Test Str").iter().any(|p|p.kind=="street" && p.name=="Test Street"));
    let district=resolve_exact("حي بديل, Cairo").into_iter().find(|p|p.kind=="neighborhood").unwrap();
    assert!(!district.approximate && district.contains(30.05,31.24));
    assert!(!district.contains(30.053,31.245)); // relation hole
    assert!(!district.contains(30.065,31.24));
    assert!(resolve_exact("حي التجربة, Cairo").iter().any(|p|p.kind=="neighborhood" && !p.approximate));
    let scoped=resolve_exact("Fixture District, Cairo");
    assert_eq!(scoped.iter().filter(|p|p.kind=="neighborhood").count(),1);
    assert!(scoped.iter().any(|p|!p.approximate && p.contains(30.05,31.24)));
    assert!(resolve_exact("Fixture District, Fixture Quay").iter().any(|p|p.kind=="neighborhood" && p.approximate && p.contains(30.105,31.235)));
    assert!(resolve_exact("Fixture District, Berlin").is_empty());
    let point=resolve_exact("Point Borough, Cairo").into_iter().find(|p|p.kind=="neighborhood").unwrap();
    assert!(point.approximate && point.label().contains("3 km"));
    assert!(point.contains(30.063,31.255) && !point.contains(30.1,31.255));
    assert!(resolve_exact("حي النقطة, Cairo").iter().any(|p|p.kind=="neighborhood" && p.approximate));
    assert!(resolve_exact("Way Quarter, Cairo").iter().any(|p|p.kind=="neighborhood" && !p.approximate && p.contains(30.085,31.26)));
    // The queried GeoNames alias differs from the OSM name; both point and
    // another alias are grounded in the boundary, so it is upgraded.
    let boulaq=resolve_exact("بولاق, Egypt").into_iter().find(|p|p.kind=="neighborhood" && p.contains(30.06041,31.23147)).unwrap();
    assert!(!boulaq.approximate && !boulaq.contains(30.066,31.231));
    // Sharing just a name, or just an overlapping location, is insufficient.
    assert!(resolve_exact("حدائق القبة, Egypt").iter().any(|p|p.kind=="neighborhood" && p.approximate && p.contains(30.08843,31.28351)));
    assert!(resolve_exact("New Cairo, Egypt").iter().any(|p|p.kind=="neighborhood" && p.approximate && p.contains(30.04214,31.44446)));
    let broken=home.join("broken.pbf"); std::fs::write(&broken,[0,0,0,5,1]).unwrap();
    assert!(import_pbf(&broken,"test-cairo",&cancel,|_|{}).is_err());
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::copy(&mut std::io::repeat(0).take(33 * 1024 * 1024), &mut encoder).unwrap();
    let mut blob = number(2, 1);
    blob.extend(bytes(3, &encoder.finish().unwrap()));
    let oversized = home.join("oversized.pbf");
    std::fs::write(&oversized, frame("OSMData", &blob)).unwrap();
    let error = import_pbf(&oversized, "test-cairo", &cancel, |_| {}).unwrap_err();
    assert!(format!("{error:#}").contains("oversized"));
    assert!(!resolve_exact("Cairo, Egypt").into_iter().find(|p|p.name=="Cairo").unwrap().approximate);
    remove_region("test-cairo").unwrap(); assert!(list_regions().unwrap().is_empty());
    assert!(resolve_exact("Cairo, Egypt").into_iter().find(|p|p.name=="Cairo").unwrap().approximate);
    assert!(resolve_exact("طريق الاختبار").is_empty());
    let named=import_pbf(&path,"africa/egypt",&cancel,|_|{}).unwrap();
    assert!(named.id.starts_with("egypt-"));
    remove_region("africa/egypt").unwrap();
    assert!(list_regions().unwrap().is_empty());
    let compressed = home.join("compressed.pbf");
    std::fs::write(&compressed, compressed_fixture()).unwrap();
    let pack = import_pbf(&compressed, "compressed", &cancel, |_| {}).unwrap();
    assert_eq!((pack.city_count, pack.street_count), (2, 4));
    assert!(resolve_exact("Test Street").iter().any(|p| p.kind == "street" && p.contains(30.062, 31.255)));
    remove_region("compressed").unwrap();
    // Original version-1 packs have neither OSM identity columns nor a
    // neighborhood spatial index. Existing city and street lookup still works.
    let db=rusqlite::Connection::open(region_dir.join("legacy.sqlite")).unwrap();
    db.execute_batch(r#"
        CREATE TABLE metadata(version INTEGER,id TEXT,source TEXT,sha256 TEXT,imported_at TEXT,city_count INTEGER,street_count INTEGER,attribution TEXT);
        INSERT INTO metadata VALUES(1,'legacy','local:fixture','hash','date',1,1,'OSM');
        CREATE TABLE features(id INTEGER PRIMARY KEY,kind TEXT,name TEXT,geometry BLOB);
        CREATE TABLE names(name TEXT,feature_id INTEGER,PRIMARY KEY(name,feature_id)) WITHOUT ROWID;
        CREATE VIRTUAL TABLE city_bounds USING rtree(id,min_lat,max_lat,min_lon,max_lon);
        CREATE TABLE city_bound_refs(id INTEGER PRIMARY KEY,feature_id INTEGER);
        INSERT INTO features VALUES(1,'city','Cairo',CAST('{"Polygons":[[[[30.04,31.23],[30.04,31.27],[30.09,31.27],[30.09,31.23],[30.04,31.23]]]]}' AS BLOB));
        INSERT INTO features VALUES(2,'street','Legacy Street',CAST('{"Lines":[[[30.062,31.24],[30.062,31.25]]]}' AS BLOB));
        INSERT INTO names VALUES('cairo',1),('legacy street',2);
        INSERT INTO city_bounds VALUES(1,30.04,30.09,31.23,31.27);
        INSERT INTO city_bound_refs VALUES(1,1);
    "#).unwrap();
    drop(db);
    assert_eq!(list_regions().unwrap()[0].id,"legacy");
    assert!(resolve_exact("Cairo, Egypt").iter().any(|p|p.kind=="city" && !p.approximate));
    assert!(resolve_exact("Legacy Street, Cairo").iter().any(|p|p.kind=="street" && p.contains(30.062,31.245)));
    assert!(resolve_exact("بولاق, Egypt").iter().any(|p|p.kind=="neighborhood" && p.approximate));
    remove_region("legacy").unwrap();

    cancel.store(true,std::sync::atomic::Ordering::Relaxed);
    assert!(import_pbf(&path,"cancelled",&cancel,|_|{}).is_err());
    assert!(list_regions().unwrap().is_empty());
}
