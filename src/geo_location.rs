//! Offline coordinate parsing, Natural Earth country boundaries and GeoNames cities.
//!
//! The bundled Natural Earth 1:10m boundaries are generalized, and are not a
//! survey or an assertion about disputed territories. See assets/geography/NOTICE.txt.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coordinates {
    pub latitude: f64,
    pub longitude: f64,
}

impl Coordinates {
    fn valid(self) -> bool {
        self.latitude.is_finite() && self.longitude.is_finite()
            && (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
    }
}

/// An inclusive WGS84 rectangle. Antimeridian-crossing coverage is split.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub min_lon: f64,
    pub min_lat: f64,
    pub max_lon: f64,
    pub max_lat: f64,
}

impl Bounds {
    fn contains(self, p: Coordinates) -> bool {
        p.latitude >= self.min_lat && p.latitude <= self.max_lat
            && p.longitude >= self.min_lon && p.longitude <= self.max_lon
    }

    fn include(&mut self, other: Self) {
        self.min_lon = self.min_lon.min(other.min_lon);
        self.min_lat = self.min_lat.min(other.min_lat);
        self.max_lon = self.max_lon.max(other.max_lon);
        self.max_lat = self.max_lat.max(other.max_lat);
    }
}

#[derive(Clone, Debug)]
pub struct Country {
    pub code: String,
    pub name: String,
    /// Conservative, non-wrapping download extents, not the country's boundary.
    pub bounds: Vec<Bounds>,
}

#[derive(Clone, Debug)]
pub struct LocationDescription {
    pub country: Option<&'static Country>,
    /// Closest bundled populated place, which can be in a neighboring country.
    pub city: Option<String>,
    pub city_distance_km: Option<f64>,
}

const NUMBER: &str = r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)";
static SCALAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^{NUMBER}$")).unwrap());
static DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^\s*({NUMBER})(?:\s*,\s*|\s+)({NUMBER})\s*$")).unwrap()
});
// Coordinates are always latitude first, longitude second; hemisphere letters
// are required for DMS and must refer to the correct axis.
static DMS: LazyLock<Regex> = LazyLock::new(|| {
    let unsigned = r"(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)";
    let axis = |hemisphere: &str| format!(
        r#"({NUMBER})\s*(?:[°º]\s*)?(?:({unsigned})\s*(?:['′’]\s*)?(?:({unsigned})\s*(?:["″]\s*)?)?)?([{hemisphere}])"#
    );
    Regex::new(&format!(r"^\s*{}\s*,?\s*{}\s*$", axis("NSns"), axis("EWew"))).unwrap()
});

// Keep the ASCII fast path allocation-free. Only numeric characters and the
// Arabic decimal/list separators are normalized; signs, hemisphere letters,
// and other punctuation still have to match the strict coordinate grammar.
fn normalize_coordinate_digits(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|c| matches!(c, '٠'..='٩' | '۰'..='۹' | '٫' | '،')) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().map(|c| match c {
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        '٫' => '.',
        '،' => ',',
        _ => c,
    }).collect())
}

fn numeric_coordinate(lat: &str, lon: &str) -> Option<Coordinates> {
    let value = Coordinates { latitude: lat.parse().ok()?, longitude: lon.parse().ok()? };
    value.valid().then_some(value)
}

fn dms_axis(degrees: &str, minutes: Option<&str>, seconds: Option<&str>, hemisphere: &str, max: f64) -> Option<f64> {
    // A sign may agree with the hemisphere but must not contradict it.
    let negative = hemisphere.eq_ignore_ascii_case("S") || hemisphere.eq_ignore_ascii_case("W");
    if (degrees.starts_with('-') && !negative) || (degrees.starts_with('+') && negative) {
        return None;
    }
    if minutes.is_some() && degrees.contains('.') || seconds.is_some() && minutes?.contains('.') {
        return None;
    }
    let deg = degrees.parse::<f64>().ok()?.abs();
    let min = minutes.unwrap_or("0").parse::<f64>().ok()?;
    let sec = seconds.unwrap_or("0").parse::<f64>().ok()?;
    if !deg.is_finite() || !min.is_finite() || !sec.is_finite()
        || min >= 60.0 || sec >= 60.0 || deg > max || (deg == max && (min != 0.0 || sec != 0.0)) {
        return None;
    }
    let value = deg + min / 60.0 + sec / 3600.0;
    Some(if negative { -value } else { value })
}

/// Parse latitude, longitude in decimal, RFC 5870 `geo:` URI, or DMS form.
/// Arabic-Indic and Eastern Arabic digits and decimal/list separators are accepted.
/// Altitude and standard URI uncertainty are validated but do not affect the point.
pub fn parse_coordinates(input: &str) -> Option<Coordinates> {
    let normalized = normalize_coordinate_digits(input.trim());
    let text = normalized.as_ref();
    if text.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("geo:")) {
        let mut parts = text[4..].split(';');
        let mut coords = parts.next()?.split(',');
        let (lat, lon) = (coords.next()?, coords.next()?);
        if !SCALAR.is_match(lat) || !SCALAR.is_match(lon) { return None; }
        let result = numeric_coordinate(lat, lon)?;
        if let Some(altitude) = coords.next() {
            if !SCALAR.is_match(altitude) || !altitude.parse::<f64>().ok()?.is_finite() { return None; }
        }
        if coords.next().is_some() { return None; }
        let mut seen_crs = false;
        let mut seen_u = false;
        for param in parts {
            let (name, value) = param.split_once('=')?;
            if name.eq_ignore_ascii_case("crs") && !seen_crs && value.eq_ignore_ascii_case("wgs84") {
                seen_crs = true;
            } else if name.eq_ignore_ascii_case("u") && !seen_u {
                if !SCALAR.is_match(value) { return None; }
                let uncertainty = value.parse::<f64>().ok()?;
                if !uncertainty.is_finite() || uncertainty < 0.0 { return None; }
                seen_u = true;
            } else {
                return None;
            }
        }
        return Some(result);
    }
    if let Some(c) = DECIMAL.captures(text) {
        return numeric_coordinate(&c[1], &c[2]);
    }
    let c = DMS.captures(text)?;
    let value = Coordinates {
        latitude: dms_axis(&c[1], c.get(2).map(|m| m.as_str()), c.get(3).map(|m| m.as_str()), &c[4], 90.0)?,
        longitude: dms_axis(&c[5], c.get(6).map(|m| m.as_str()), c.get(7).map(|m| m.as_str()), &c[8], 180.0)?,
    };
    value.valid().then_some(value)
}

#[derive(Debug)]
struct Ring {
    bounds: Bounds,
    // Natural Earth shapefile points are longitude, latitude. Its polygons are
    // already cut at the antimeridian, so planar winding is appropriate.
    points: Vec<(f64, f64)>,
}

struct Shape { rings: Vec<Ring> }
struct CountryGeometry { shapes: Vec<Shape> }
struct World {
    countries: Vec<Country>,
    geometry: Vec<CountryGeometry>,
    translations: Vec<BTreeMap<String, String>>,
}
static WORLD: LazyLock<World> = LazyLock::new(load_world);

fn le_u16(bytes: &[u8], i: usize) -> usize {
    u16::from_le_bytes(bytes[i..i + 2].try_into().unwrap()) as usize
}
fn le_u32(bytes: &[u8], i: usize) -> usize {
    u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize
}
fn be_u32(bytes: &[u8], i: usize) -> usize {
    u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()) as usize
}
fn le_f64(bytes: &[u8], i: usize) -> f64 {
    f64::from_le_bytes(bytes[i..i + 8].try_into().unwrap())
}

fn archive_file(zip: &mut zip::ZipArchive<Cursor<&'static [u8]>>, name: &str) -> Vec<u8> {
    let mut result = Vec::new();
    zip.by_name(name).expect("bundled geography member").read_to_end(&mut result).expect("bundled geography data");
    result
}

// The Natural Earth DBF fields are looked up by name rather than by offset so
// updating the bundled upstream dataset does not depend on column order.
fn dbf_field(bytes: &[u8], name: &str) -> (usize, usize) {
    let header = le_u16(bytes, 8);
    let mut offset = 1;
    for field in bytes[32..header - 1].chunks_exact(32) {
        let end = field[..11].iter().position(|&c| c == 0).unwrap_or(11);
        let len = field[16] as usize;
        if &field[..end] == name.as_bytes() { return (offset, len); }
        offset += len;
    }
    panic!("missing Natural Earth field {name}")
}
fn dbf_value(record: &[u8], field: (usize, usize)) -> &str {
    let raw = &record[field.0..field.0 + field.1];
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    std::str::from_utf8(&raw[..end]).expect("Natural Earth UTF-8").trim()
}

fn shape_at(shp: &[u8], start: usize) -> Shape {
    let body = start + 8;
    assert_eq!(le_u32(shp, body), 5, "Natural Earth polygons");
    let part_count = le_u32(shp, body + 36);
    let point_count = le_u32(shp, body + 40);
    let point_start = body + 44 + part_count * 4;
    let mut rings = Vec::with_capacity(part_count);
    for part in 0..part_count {
        let first = le_u32(shp, body + 44 + part * 4);
        let end = if part + 1 < part_count { le_u32(shp, body + 44 + (part + 1) * 4) } else { point_count };
        if end <= first { continue; }
        let mut points = Vec::with_capacity(end - first);
        let mut bounds = Bounds { min_lon: 180.0, min_lat: 90.0, max_lon: -180.0, max_lat: -90.0 };
        for i in first..end {
            let lon = le_f64(shp, point_start + i * 16);
            let lat = le_f64(shp, point_start + i * 16 + 8);
            bounds.include(Bounds { min_lon: lon, max_lon: lon, min_lat: lat, max_lat: lat });
            points.push((lon, lat));
        }
        rings.push(Ring { bounds, points });
    }
    Shape { rings }
}

// Approximate separation in degrees of latitude. Longitude is scaled by the
// cosine at the nearest latitude, so nearby high-latitude islands can cluster.
// Deliberately do not wrap longitude: an extent may never cross the dateline.
fn bounds_gap_squared(a: Bounds, b: Bounds) -> f64 {
    let width = a.max_lon.max(b.max_lon) - a.min_lon.min(b.min_lon);
    // Near a pole the cosine tends to zero, but that must not merge the two
    // sides of the dateline into a world-spanning download rectangle.
    if width > 180.0 && width > (a.max_lon - a.min_lon).max(b.max_lon - b.min_lon) {
        return f64::INFINITY;
    }
    let lon_gap = (a.min_lon - b.max_lon).max(b.min_lon - a.max_lon).max(0.0);
    let lat_gap = (a.min_lat - b.max_lat).max(b.min_lat - a.max_lat).max(0.0);
    let latitude = (a.min_lat.max(b.min_lat) + a.max_lat.min(b.max_lat)) / 2.0;
    let lon_gap = lon_gap * latitude.to_radians().cos().abs();
    lon_gap * lon_gap + lat_gap * lat_gap
}

fn country_bounds(shapes: &[Shape]) -> Vec<Bounds> {
    // Process the largest components first, so nearby islands are absorbed
    // into mainland envelopes before merging smaller clusters. Hole bounds are
    // harmless: their containing outer component covers them as well.
    let mut components: Vec<Bounds> = shapes.iter().flat_map(|s| s.rings.iter().map(|r| r.bounds)).collect();
    let area = |b: &Bounds| (b.max_lon - b.min_lon) * (b.max_lat - b.min_lat);
    components.sort_by(|a, b| area(b).total_cmp(&area(a))
        .then_with(|| a.min_lon.total_cmp(&b.min_lon))
        .then_with(|| a.min_lat.total_cmp(&b.min_lat)));

    let mut clusters: Vec<Bounds> = Vec::new();
    for mut component in components {
        // Recheck after each union because a component can connect two
        // existing nearby clusters. One degree is approximately 111 km.
        loop {
            let closest = clusters.iter().enumerate()
                .map(|(i, other)| (i, bounds_gap_squared(component, *other)))
                .filter(|(_, gap)| *gap <= 1.0)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            match closest {
                Some((i, _)) => component.include(clusters.swap_remove(i)),
                None => { clusters.push(component); break; }
            }
        }
    }

    // Prefer a modest number of extraction requests, but never merge distant
    // territories merely to satisfy a hard count. Truly remote islands retain
    // their own extents. The relaxed merge limit is two degrees (~222 km).
    const SOFT_EXTENT_LIMIT: usize = 24;
    while clusters.len() > SOFT_EXTENT_LIMIT {
        let mut closest: Option<(usize, usize, f64)> = None;
        for i in 0..clusters.len() {
            for j in i + 1..clusters.len() {
                let gap = bounds_gap_squared(clusters[i], clusters[j]);
                if gap <= 4.0 && closest.is_none_or(|(_, _, best)| gap < best) {
                    closest = Some((i, j, gap));
                }
            }
        }
        let Some((i, j, _)) = closest else { break };
        let other = clusters.swap_remove(j);
        clusters[i].include(other);
    }
    clusters.sort_by(|a, b| a.min_lon.total_cmp(&b.min_lon)
        .then_with(|| a.min_lat.total_cmp(&b.min_lat))
        .then_with(|| a.max_lon.total_cmp(&b.max_lon))
        .then_with(|| a.max_lat.total_cmp(&b.max_lat)));
    clusters
}

fn load_world() -> World {
    let mut zip = zip::ZipArchive::new(Cursor::new(include_bytes!("../assets/geography/ne_10m_admin_0_countries.zip").as_slice())).expect("bundled Natural Earth archive");
    let dbf = archive_file(&mut zip, "ne_10m_admin_0_countries.dbf");
    let shp = archive_file(&mut zip, "ne_10m_admin_0_countries.shp");
    let header = le_u16(&dbf, 8);
    let record_len = le_u16(&dbf, 10);
    let count = le_u32(&dbf, 4);
    let iso = dbf_field(&dbf, "ISO_A2");
    let iso_eh = dbf_field(&dbf, "ISO_A2_EH");
    let name = dbf_field(&dbf, "NAME_EN");
    let languages = ["AR", "BN", "DE", "EN", "ES", "FA", "FR", "EL", "HE", "HI", "HU", "ID", "IT", "JA", "KO", "NL", "PL", "PT", "RU", "SV", "TR", "UK", "UR", "VI", "ZH"];
    let translation_fields: Vec<_> = languages.iter().map(|language| (*language, dbf_field(&dbf, &format!("NAME_{language}")))).collect();
    // Prefer the ISO-assigned code; ISO_A2_EH provides Natural Earth's
    // de-facto alternatives for records such as France and Kosovo (XK).
    // Entries without a usable code remain unassigned rather than being guessed.
    let mut grouped: BTreeMap<String, (String, Vec<Shape>, BTreeMap<String, String>)> = BTreeMap::new();
    let mut shape_offset = 100;
    for index in 0..count {
        let record = &dbf[header + index * record_len..header + (index + 1) * record_len];
        let a = dbf_value(record, iso);
        let b = dbf_value(record, iso_eh);
        let code = if a.len() == 2 && a.bytes().all(|c| c.is_ascii_uppercase()) { a } else { b };
        if code.len() == 2 && code.bytes().all(|c| c.is_ascii_uppercase()) && record[0] != b'*' {
            let label = dbf_value(record, name);
            let translations = || translation_fields.iter().filter_map(|(language, field)| {
                let value = dbf_value(record, *field);
                (!value.is_empty()).then(|| ((*language).to_owned(), value.to_owned()))
            }).collect();
            let entry = grouped.entry(code.to_owned()).or_insert_with(|| (label.to_owned(), Vec::new(), translations()));
            // Prefer the actual country label over a dependency which shares it.
            if b == code && a == code {
                entry.0 = label.to_owned();
                entry.2 = translations();
            }
            entry.1.push(shape_at(&shp, shape_offset));
        }
        shape_offset += 8 + be_u32(&shp, shape_offset + 4) * 2;
    }
    let mut world = World {
        countries: Vec::with_capacity(grouped.len()),
        geometry: Vec::with_capacity(grouped.len()),
        translations: Vec::with_capacity(grouped.len()),
    };
    for (code, (name, shapes, translations)) in grouped {
        let bounds = country_bounds(&shapes);
        world.countries.push(Country { code, name, bounds });
        world.geometry.push(CountryGeometry { shapes });
        world.translations.push(translations);
    }
    world
}

/// Countries and territories with Natural Earth geometries and usable two-letter codes.
pub fn countries() -> &'static [Country] { &WORLD.countries }

pub fn country_by_code(code: &str) -> Option<&'static Country> {
    countries().iter().find(|country| country.code.eq_ignore_ascii_case(code.trim()))
}

/// Localized Natural Earth country name, falling back to English when the
/// requested ISO 639-1 language is not available. Locale suffixes are ignored.
pub fn country_name(code: &str, language: &str) -> Option<&'static str> {
    let lang = language.split(['-', '_']).next().unwrap_or(language);
    let index = WORLD.countries.iter().position(|country| country.code.eq_ignore_ascii_case(code.trim()))?;
    Some(WORLD.translations[index].iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(lang))
        .map_or(WORLD.countries[index].name.as_str(), |(_, value)| value.as_str()))
}

// 0: outside, 1: interior, 2: boundary. Boundary points are included.
fn ring_position(ring: &Ring, p: Coordinates) -> u8 {
    if !ring.bounds.contains(p) { return 0; }
    let mut inside = false;
    for edge in ring.points.windows(2) {
        let (a, b) = (edge[0], edge[1]);
        let (ax, ay) = (a.0 - p.longitude, a.1 - p.latitude);
        let (bx, by) = (b.0 - p.longitude, b.1 - p.latitude);
        let cross = ax * by - bx * ay;
        if cross.abs() <= 1e-12 && ax.min(bx) <= 0.0 && ax.max(bx) >= 0.0
            && ay.min(by) <= 0.0 && ay.max(by) >= 0.0 { return 2; }
        if (ay > 0.0) != (by > 0.0) && ax + (bx - ax) * (-ay) / (by - ay) > 0.0 {
            inside = !inside;
        }
    }
    u8::from(inside)
}

fn shape_contains(shape: &Shape, point: Coordinates) -> bool {
    let mut inside = false;
    for ring in &shape.rings {
        match ring_position(ring, point) {
            2 => return true,
            1 => inside = !inside,
            _ => {}
        }
    }
    inside
}

fn country_at(point: Coordinates) -> Option<&'static Country> {
    for (country, geometry) in WORLD.countries.iter().zip(&WORLD.geometry) {
        // The two representations of 180° are equivalent on the dateline.
        let other = if point.longitude == 180.0 { Some(-180.0) } else if point.longitude == -180.0 { Some(180.0) } else { None };
        for p in std::iter::once(point).chain(other.map(|longitude| Coordinates { longitude, ..point })) {
            if !country.bounds.iter().any(|b| b.contains(p)) { continue; }
            if geometry.shapes.iter().any(|shape| shape_contains(shape, p)) { return Some(country); }
        }
    }
    None
}

struct City { name: String, unit: [f64; 3] }
static CITIES: LazyLock<Vec<City>> = LazyLock::new(|| {
    let mut zip = zip::ZipArchive::new(Cursor::new(include_bytes!("../assets/geography/cities500.zip").as_slice())).expect("bundled GeoNames archive");
    let mut text = String::new();
    zip.by_name("cities500.txt").expect("GeoNames cities").read_to_string(&mut text).expect("GeoNames UTF-8");
    let mut cities = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let _id = fields.next();
        let Some(name) = fields.next() else { continue };
        let _ascii = fields.next();
        let _aliases = fields.next();
        let (Some(lat), Some(lon), Some(class), Some(kind)) = (fields.next(), fields.next(), fields.next(), fields.next()) else { continue };
        // Exclude neighborhoods, abandoned and historical places from city labels.
        if class != "P" || !(kind == "PPL" || kind == "PPLC" || kind == "PPLG" || kind.starts_with("PPLA")) { continue; }
        let Some(point) = numeric_coordinate(lat, lon) else { continue };
        cities.push(City { name: name.to_owned(), unit: unit(point) });
    }
    cities
});

fn unit(point: Coordinates) -> [f64; 3] {
    let (sin_lat, cos_lat) = point.latitude.to_radians().sin_cos();
    let (sin_lon, cos_lon) = point.longitude.to_radians().sin_cos();
    [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
}

/// Identify land using polygons, independently of the nearest populated place.
/// City distance is great-circle distance, not a claim that the point is in that city.
pub fn describe_coordinates(point: Coordinates) -> LocationDescription {
    if !point.valid() { return LocationDescription { country: None, city: None, city_distance_km: None }; }
    let p = unit(point);
    let mut nearest: Option<(&City, f64)> = None;
    for city in CITIES.iter() {
        // Squared chord distance preserves angular ordering and is stable near zero.
        let delta = [p[0] - city.unit[0], p[1] - city.unit[1], p[2] - city.unit[2]];
        let chord2 = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
        if nearest.as_ref().is_none_or(|(_, best)| chord2 < *best) { nearest = Some((city, chord2)); }
    }
    let (city, city_distance_km) = match nearest {
        Some((city, chord2)) => (Some(city.name.clone()), Some(2.0 * (chord2.sqrt() / 2.0).min(1.0).asin() * 6_371.0088)),
        None => (None, None),
    };
    LocationDescription { country: country_at(point), city, city_distance_km }
}

/// Explicit external map links. No network access occurs until a user opens one.
pub fn map_links(point: Coordinates) -> Vec<(&'static str, String)> {
    if !point.valid() { return Vec::new(); }
    let lat = point.latitude;
    let lon = point.longitude;
    vec![
        ("OpenStreetMap", format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=15/{lat}/{lon}")),
        ("Google Maps", format!("https://www.google.com/maps/search/?api=1&query={lat}%2C{lon}")),
        ("Bing Maps", format!("https://www.bing.com/maps?cp={lat}~{lon}&lvl=15")),
        ("HERE WeGo", format!("https://wego.here.com/?map={lat}%2C{lon}%2C15%2Cnormal")),
        ("Waze", format!("https://www.waze.com/ul?ll={lat}%2C{lon}&navigate=no")),
        ("Apple Maps", format!("https://maps.apple.com/?ll={lat}%2C{lon}")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(min: f64, max: f64) -> Ring {
        Ring {
            bounds: Bounds { min_lon: min, min_lat: min, max_lon: max, max_lat: max },
            points: vec![(min, min), (max, min), (max, max), (min, max), (min, min)],
        }
    }

    #[test]
    fn coordinate_formats_are_strict_and_multilingual() {
        for (input, lat, lon) in [
            ("30.05409, 31.34358", 30.05409, 31.34358),
            ("٠٫٠، ٠", 0.0, 0.0),
            ("۳۰٫۰۵، ۳۱٫۲۵", 30.05, 31.25),
            ("geo:30.05,31.25,20;u=3;crs=WGS84", 30.05, 31.25),
            ("30°3'0\"N 31°15'0\"E", 30.05, 31.25),
            ("33°30'0\"S, 151°15'0\"E", -33.5, 151.25),
            ("90, -180", 90.0, -180.0),
        ] {
            let result = parse_coordinates(input).unwrap_or_else(|| panic!("valid coordinates rejected: {input}"));
            assert!((result.latitude - lat).abs() < 1e-9 && (result.longitude - lon).abs() < 1e-9, "{input}: {result:?}");
        }
        for input in [
            "91, 0", "0, 181", "NaN, 1", "1, 2, 3", "Cairo 30, 31",
            "geo:1,2;u=-1", "geo:1,2;crs=mars", "geo:1,2,NaN",
            "geo:1,2;u=1;u=2", "-33 N 151 E", "90°1'N 0°E",
            "30°60'N 31°E", "30°N 31°N", "30.5°3'N 31°E",
        ] {
            assert!(parse_coordinates(input).is_none(), "invalid coordinates accepted: {input}");
        }
    }

    #[test]
    fn external_map_links_preserve_the_selected_point() {
        let links = map_links(Coordinates { latitude: 30.05, longitude: 31.25 });
        assert!(links.iter().any(|(name, url)| *name == "OpenStreetMap" && url.contains("mlat=30.05&mlon=31.25")));
        assert!(links.iter().any(|(name, url)| *name == "Google Maps" && url.contains("query=30.05%2C31.25")));
        for name in ["Bing Maps", "Waze", "Apple Maps"] {
            assert!(links.iter().any(|(service, url)| *service == name && url.starts_with("https://")), "{name}");
        }
    }

    #[test]
    fn holes_are_excluded_but_their_boundaries_are_included() {
        let shape = Shape { rings: vec![rectangle(0.0, 10.0), rectangle(3.0, 7.0)] };
        let point = |x, y| Coordinates { latitude: y, longitude: x };
        assert!(shape_contains(&shape, point(1.0, 1.0)));
        assert!(!shape_contains(&shape, point(5.0, 5.0)));
        assert!(shape_contains(&shape, point(3.0, 5.0)));
        assert!(shape_contains(&shape, point(0.0, 5.0)));
        assert!(!shape_contains(&shape, point(-1.0, 1.0)));
    }

    #[test]
    fn component_clusters_preserve_bounds_without_joining_distant_islands() {
        let shape = Shape { rings: vec![rectangle(0.0, 10.0), rectangle(10.5, 10.6), rectangle(50.0, 51.0)] };
        let bounds = country_bounds(&[shape]);
        assert_eq!(bounds.len(), 2);
        assert_eq!(bounds[0], Bounds { min_lon: 0.0, min_lat: 0.0, max_lon: 10.6, max_lat: 10.6 });
        assert_eq!(bounds[1], Bounds { min_lon: 50.0, min_lat: 50.0, max_lon: 51.0, max_lat: 51.0 });
        // Cosine scaling at the pole must not make opposite dateline sides
        // collapse into a 360-degree rectangle.
        let west = Bounds { min_lon: -180.0, min_lat: 89.9, max_lon: -179.0, max_lat: 89.95 };
        let east = Bounds { min_lon: 179.0, min_lat: 89.9, max_lon: 180.0, max_lat: 89.95 };
        assert!(bounds_gap_squared(west, east).is_infinite());
    }

    #[test]
    fn every_natural_earth_component_has_a_download_extent() {
        for (country, geometry) in WORLD.countries.iter().zip(&WORLD.geometry) {
            for ring in geometry.shapes.iter().flat_map(|shape| &shape.rings) {
                let b = ring.bounds;
                assert!(country.bounds.iter().any(|extent|
                    extent.min_lon <= b.min_lon && extent.max_lon >= b.max_lon
                        && extent.min_lat <= b.min_lat && extent.max_lat >= b.max_lat),
                    "{}: missing component {:?}", country.code, b);
            }
        }
    }

    #[test]
    fn dateline_has_equivalent_coordinate_representations() {
        let latitude = WORLD.geometry.iter().flat_map(|g| &g.shapes)
            .flat_map(|s| &s.rings).flat_map(|r| &r.points)
            .find_map(|&(lon, lat)| (lon == 180.0 && lat > -89.0 && lat < 89.0).then_some(lat))
            .expect("Natural Earth dateline vertices");
        let east = country_at(Coordinates { latitude, longitude: 180.0 }).map(|c| c.code.as_str());
        let west = country_at(Coordinates { latitude, longitude: -180.0 }).map(|c| c.code.as_str());
        assert!(east.is_some());
        assert_eq!(east, west);
    }
}
