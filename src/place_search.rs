//! Offline GeoNames places and optional OpenStreetMap regional geometry.
//!
//! GeoNames city points are deliberately labelled approximate (25 km). Installing
//! an OSM region adds administrative boundaries and nearby named streets; an
//! installed extract is not a claim of complete OSM coverage.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::sync::LazyLock;
use serde::{Deserialize, Serialize};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[path = "place_search_import.rs"]
mod import;
pub use import::{import_pbf, install_geofabrik, list_regions, region_download_size, region_pack_id, remove_region, ImportProgress, RegionPack};

const EARTH: f64 = 6_371_008.8;
const CITY_RADIUS: f64 = 25_000.0;
const NEIGHBORHOOD_RADIUS: f64 = 3_000.0;
const STREET_RADIUS: f64 = 100.0;

type Point = (f64, f64); // latitude, longitude
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Geometry {
    Circle(Point),
    // Each polygon consists of an outer ring followed by its holes.
    Polygons(Vec<Vec<Vec<Point>>>),
    Lines(Vec<Vec<Point>>),
}

#[derive(Clone, Debug)]
pub struct Place {
    pub name: String,
    pub region: String,
    pub country: String,
    pub timezone: Option<String>,
    pub kind: String,
    pub approximate: bool,
    locality_approximate: bool,
    locality_key: Option<(usize,i64)>,
    constraint: Option<Box<Geometry>>,
    // Independent source centers are proximity estimates, never boundaries.
    alternative_center: Option<Point>,
    geometry: Geometry,
}

impl Place {
    pub fn label(&self) -> String {
        let mut parts = vec![self.name.as_str()];
        let nearby_region = (matches!(self.kind.as_str(), "street" | "neighborhood") && self.locality_approximate && !self.region.is_empty()).then(|| format!("near {} (approximate locality)", self.region));
        if !self.region.is_empty() { parts.push(nearby_region.as_deref().unwrap_or(&self.region)); }
        if !self.country.is_empty() && !parts.iter().any(|p| normalize(p) == normalize(&self.country)) { parts.push(&self.country); }
        let suffix = if self.kind == "street" { " (nearby, 100 m)" }
            else if self.approximate && self.kind == "neighborhood" && self.alternative_center.is_some() { " (near approximate GeoNames/Wikidata centers, 3 km each; boundary unavailable)" }
            else if self.approximate && self.kind == "neighborhood" { " (near approximate neighborhood center, 3 km; boundary unavailable)" }
            else if self.approximate { " (approximate, 25 km)" } else { "" };
        format!("{}{}", parts.join(", "), suffix)
    }

    /// A point-based place is a proximity estimate, not a containment boundary.
    pub fn approximate_radius_km(&self) -> Option<f64> {
        (self.approximate && matches!(self.geometry, Geometry::Circle(_))).then_some(self.circle_radius() / 1000.0)
    }

    fn circle_radius(&self) -> f64 {
        if self.kind == "neighborhood" { NEIGHBORHOOD_RADIUS } else { CITY_RADIUS }
    }

    /// Inclusive latitude/longitude bounding boxes; antimeridian crossings split in two.
    pub fn bounds(&self) -> Vec<(f64, f64, f64, f64)> {
        match &self.geometry {
            Geometry::Circle(p) => {
                let mut bounds = expanded_bounds(&[*p], self.circle_radius());
                if let Some(other) = self.alternative_center { bounds.extend(expanded_bounds(&[other], self.circle_radius())); }
                bounds
            }
            Geometry::Lines(lines) => lines.iter().flat_map(|line| {
                // Every point on a great-circle segment is at most half its
                // length from an endpoint; padding by that amount conservatively
                // includes poleward bows as well as the street corridor.
                let bend = line.windows(2).map(|edge| distance(edge[0],edge[1]) / 2.0).fold(0.0, f64::max);
                expanded_bounds(line, STREET_RADIUS + bend)
            }).collect(),
            Geometry::Polygons(polys) => polys.iter().filter_map(|p| p.first()).flat_map(|ring| expanded_bounds(ring, 0.0)).collect(),
        }
    }

    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) { return false; }
        let p = (lat, lon);
        if let Some(Geometry::Polygons(polys)) = self.constraint.as_deref() {
            if !polys.iter().any(|rings| rings.first().is_some_and(|outer| in_ring(p,outer)) && !rings.iter().skip(1).any(|hole| in_ring(p,hole))) { return false; }
        }
        match &self.geometry {
            Geometry::Circle(c) => distance(*c, p) <= self.circle_radius()
                || self.alternative_center.is_some_and(|other| distance(other, p) <= self.circle_radius()),
            Geometry::Lines(lines) => lines.iter().any(|line| line.windows(2).any(|s| segment_distance(p, s[0], s[1]) <= STREET_RADIUS)),
            Geometry::Polygons(polys) => polys.iter().any(|rings| rings.first().is_some_and(|outer| in_ring(p, outer)) && !rings.iter().skip(1).any(|hole| in_ring(p, hole))),
        }
    }
}

fn normalize(s: &str) -> String {
    let mut out = String::new();
    for c in s.nfkd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        if c.is_alphanumeric() { out.push(c); }
        else if (c.is_whitespace() || "-'_’".contains(c)) && !out.is_empty() && !out.ends_with(' ') { out.push(' '); }
    }
    out.trim().to_owned()
}

fn delta_lon(lon: f64, origin: f64) -> f64 { (lon - origin + 180.0).rem_euclid(360.0) - 180.0 }
fn unit(p: Point) -> [f64; 3] {
    let (lat, lon) = (p.0.to_radians(), p.1.to_radians());
    [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 { a[0]*b[0] + a[1]*b[1] + a[2]*b[2] }
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]] }
fn angle(a: [f64; 3], b: [f64; 3]) -> f64 { dot(cross(a,b), cross(a,b)).sqrt().atan2(dot(a,b)) }
fn distance(a: Point, b: Point) -> f64 { angle(unit(a), unit(b)) * EARTH }
fn segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let (p,a,b) = (unit(p),unit(a),unit(b));
    let n = cross(a,b); let norm = dot(n,n).sqrt();
    if norm < 1e-15 { return angle(p,a).min(angle(p,b))*EARTH; }
    let n = [n[0]/norm,n[1]/norm,n[2]/norm];
    let d = dot(p,n); let q = [p[0]-d*n[0],p[1]-d*n[1],p[2]-d*n[2]];
    let qn = dot(q,q).sqrt();
    if qn < 1e-15 { return angle(p,a).min(angle(p,b))*EARTH; }
    let q = [q[0]/qn,q[1]/qn,q[2]/qn];
    if (angle(a,q)+angle(q,b)-angle(a,b)).abs() < 1e-8 { angle(p,q)*EARTH }
    else { angle(p,a).min(angle(p,b))*EARTH }
}
fn in_ring(p: Point, ring: &[Point]) -> bool {
    if ring.len() < 4 { return false; }
    let mut inside = false;
    let origin = ring[0].1;
    let px = delta_lon(p.1, origin);
    for edge in ring.windows(2) {
        let (a,b) = (edge[0],edge[1]);
        let (ax,bx) = (delta_lon(a.1,origin)-px,delta_lon(b.1,origin)-px);
        let (ay,by) = (a.0-p.0,b.0-p.0);
        let cross = ax*by-bx*ay;
        if cross.abs() < 1e-10 && ax.min(bx) <= 0.0 && ax.max(bx) >= 0.0 && ay.min(by) <= 0.0 && ay.max(by) >= 0.0 { return true; }
        if (ay > 0.0) != (by > 0.0) && ax + (bx-ax)*(-ay)/(by-ay) > 0.0 { inside = !inside; }
    }
    inside
}
fn expanded_bounds(points: &[Point], radius: f64) -> Vec<(f64,f64,f64,f64)> {
    if points.is_empty() { return vec![]; }
    let dlat = (radius/EARTH).to_degrees();
    let minlat = (points.iter().map(|p| p.0).fold(90.0, f64::min)-dlat).max(-90.0);
    let maxlat = (points.iter().map(|p| p.0).fold(-90.0, f64::max)+dlat).min(90.0);
    let extreme = minlat.abs().max(maxlat.abs()).to_radians();
    let dlon = if extreme.cos() < 1e-10 { 180.0 } else { (radius/EARTH/extreme.cos()).to_degrees().min(180.0) };
    let mut lons: Vec<f64> = points.iter().map(|p| (p.1+180.0).rem_euclid(360.0)).collect();
    lons.sort_by(f64::total_cmp);
    let mut largest = -1.0; let mut start = 0.0;
    for i in 0..lons.len() {
        let next = if i+1 == lons.len() { lons[0]+360.0 } else { lons[i+1] };
        let gap = next-lons[i];
        if gap > largest { largest = gap; start = next.rem_euclid(360.0); }
    }
    let width = 360.0-largest+2.0*dlon;
    if width >= 360.0 || minlat <= -90.0 || maxlat >= 90.0 { return vec![(minlat,maxlat,-180.0,180.0)]; }
    start = (start-dlon).rem_euclid(360.0);
    let end = start+width;
    if end <= 360.0 { vec![(minlat,maxlat,start-180.0,end-180.0)] }
    else { vec![(minlat,maxlat,start-180.0,180.0),(minlat,maxlat,-180.0,end-540.0)] }
}

struct City { place: Place, population: u64, code: String }
struct Cities { entries: Vec<City>, names: BTreeMap<String,Vec<usize>>, grid: HashMap<(i16,i16),Vec<usize>> }
static CITIES: LazyLock<Cities> = LazyLock::new(load_cities);
fn load_cities() -> Cities {
    let mut countries = HashMap::new();
    for line in include_str!("../assets/geography/countryInfo.txt").lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<_> = line.split('\t').collect(); if f.len()>4 { countries.insert(f[0].to_owned(),f[4].to_owned()); }
    }
    let mut regions = HashMap::new();
    for line in include_str!("../assets/geography/admin1CodesASCII.txt").lines() {
        let f: Vec<_> = line.split('\t').collect(); if f.len()>1 { regions.insert(f[0].to_owned(),f[1].to_owned()); }
    }
    let mut text = String::new();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(include_bytes!("../assets/geography/cities500.zip"))).expect("bundled GeoNames archive");
    zip.by_name("cities500.txt").expect("bundled cities500.txt").read_to_string(&mut text).expect("GeoNames UTF-8");
    let mut cities = Cities { entries: Vec::new(), names: BTreeMap::new(), grid: HashMap::new() };
    let neighborhood_centers: HashMap<&str, Point> = include_str!("../assets/geography/wikidata_place_points.tsv")
        .lines().filter(|line| !line.starts_with('#')).filter_map(|line| {
            let mut fields = line.split('\t');
            let (Some(id), Some(lat), Some(lon)) = (fields.next(), fields.next(), fields.next()) else { return None };
            let (Ok(lat), Ok(lon)) = (lat.parse::<f64>(), lon.parse::<f64>()) else { return None };
            (lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon))
                .then_some((id, (lat, lon)))
        }).collect();
    let mut geonames_ids = HashMap::new();
    for line in text.lines() {
        let f: Vec<_> = line.split('\t').collect();
        if f.len()<19 { continue; }
        let (Ok(lat),Ok(lon)) = (f[4].parse::<f64>(), f[5].parse::<f64>()) else { continue; };
        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) { continue; }
        let region = regions.get(&format!("{}.{}",f[8],f[10])).cloned().unwrap_or_default();
        let country = countries.get(f[8]).cloned().unwrap_or_else(|| f[8].to_owned());
        let idx = cities.entries.len();
        geonames_ids.insert(f[0], idx);
        let kind = if f[7] == "PPLX" { "neighborhood" } else { "city" };
        // Wikidata P625 is joined only through an unambiguous GeoNames ID.
        // Discard distant disagreements instead of broadening search arbitrarily.
        let alternative_center = (kind == "neighborhood").then(|| neighborhood_centers.get(f[0]).copied()).flatten()
            .filter(|point| (100.0..=15_000.0).contains(&distance((lat, lon), *point)));
        let place = Place { name:f[1].to_owned(),region,country,timezone: (!f[17].is_empty()).then(||f[17].to_owned()),kind:kind.into(),approximate:true,locality_approximate:false,locality_key:None,constraint:None,alternative_center,geometry:Geometry::Circle((lat,lon)) };
        cities.entries.push(City { place, population: f[14].parse().unwrap_or(0), code:f[8].to_owned() });
        cities.grid.entry((lat.floor() as i16,lon.floor() as i16)).or_default().push(idx);
        for alias in std::iter::once(f[1]).chain(std::iter::once(f[2])).chain(f[3].split(',')) {
            let n=normalize(alias); if !n.is_empty() { let ids=cities.names.entry(n).or_default(); if ids.last()!=Some(&idx) { ids.push(idx); } }
        }
    }
    // Wikidata CC0 labels are joined only by verified GeoNames IDs; an alias
    // supplies a spelling, never an administrative boundary.
    for line in include_str!("../assets/geography/wikidata_place_aliases.tsv").lines().filter(|line| !line.starts_with('#')) {
        let mut fields = line.splitn(3, '\t');
        let (Some(id), Some(_language), Some(alias)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Some(&idx) = geonames_ids.get(id) else { continue };
        let name = normalize(alias);
        if !name.is_empty() {
            let ids = cities.names.entry(name).or_default();
            if !ids.contains(&idx) { ids.push(idx); }
        }
    }
    cities
}
fn nearby_city(point: Point) -> Option<&'static City> {
    let mut best = None; let mut dist = 50_000.0;
    for lat in (point.0.floor() as i16-1)..=(point.0.floor() as i16+1) {
        // Near the poles one degree of longitude is too small to cover 50 km.
        let span = (0.46 / point.0.to_radians().cos().abs().max(0.01)).ceil().min(180.0) as i16 + 1;
        for dx in -span..=span {
            let lon = ((point.1.floor() as i16 + dx + 180).rem_euclid(360))-180;
            if let Some(ids)=CITIES.grid.get(&(lat,lon)) { for &id in ids { let c=&CITIES.entries[id]; if c.place.kind != "city" { continue; } if let Geometry::Circle(pos)=c.place.geometry { let d=distance(point,pos); if d<dist { dist=d; best=Some(c); } } } }
        }
    }
    best
}
fn matches_qualifiers(place: &Place, code: &str, qualifiers: &[String]) -> bool {
    qualifiers.iter().all(|q| {
        [place.region.as_str(), place.country.as_str(), code].iter().any(|s| normalize(s) == *q)
            || place.region.split(',').any(|s| normalize(s) == *q)
            || crate::query_target::SUPPORTED_LANGUAGES.iter().any(|language| {
                crate::geo_location::country_name(code, language).is_some_and(|name| normalize(name) == *q)
            })
            || {
                let point = match &place.geometry {
                    Geometry::Circle(point) => Some(*point),
                    Geometry::Lines(lines) => lines.first().and_then(|line| line.first()).copied(),
                    Geometry::Polygons(polygons) => polygons.first().and_then(|polygon| polygon.first()).and_then(|ring| ring.first()).copied(),
                };
                point.is_some_and(|point| CITIES.names.get(q).is_some_and(|ids| ids.iter().any(|&id| {
                    let city = &CITIES.entries[id];
                    city.place.kind == "city" && city.code == code
                        && matches!(city.place.geometry, Geometry::Circle(center) if distance(point, center) <= CITY_RADIUS)
                })))
            }
    })
}
fn edits_one(a: &str,b: &str) -> bool {
    let a:Vec<_>=a.chars().collect(); let b:Vec<_>=b.chars().collect();
    if a.len().abs_diff(b.len())>1 { return false; }
    if a.len()==b.len() { let diff:Vec<_>=a.iter().zip(&b).enumerate().filter(|(_, (x,y))| x!=y).map(|(i,_)|i).collect(); return diff.len()<=1 || (diff.len()==2 && diff[1]==diff[0]+1 && a[diff[0]]==b[diff[1]] && a[diff[1]]==b[diff[0]]); }
    let (short,long)=if a.len()<b.len(){(&a,&b)}else{(&b,&a)}; let mut i=0; while i<short.len() && short[i]==long[i] { i+=1; } short[i..]==long[i+1..]
}

/// Exact aliases only. Use this for implicit routing so ordinary prose is never guessed.
pub fn resolve_exact(query: &str) -> Vec<Place> { resolve_inner(query,false) }
/// Resolve exact aliases first, then conservative prefix and one-edit suggestions.
pub fn resolve(query: &str) -> Vec<Place> { resolve_inner(query,true) }
fn resolve_inner(query: &str, suggest: bool) -> Vec<Place> {
    if query.len()>256 { return vec![]; }
    let mut parts=query.split([',','،','，']).map(normalize); let Some(name)=parts.next() else { return vec![]; };
    let quals:Vec<_>=parts.filter(|s|!s.is_empty()).collect();
    if name.is_empty() || quals.len()>2 { return vec![]; }
    let mut ids=HashSet::new();
    if let Some(found)=CITIES.names.get(&name) { ids.extend(found.iter().copied()); }
    let mut ranked:Vec<_>=ids.into_iter().filter(|id|matches_qualifiers(&CITIES.entries[*id].place,&CITIES.entries[*id].code,&quals)).collect();
    ranked.sort_by_key(|id| std::cmp::Reverse(CITIES.entries[*id].population));
    let mut out: Vec<Place>=ranked.iter().take(100).map(|id| CITIES.entries[*id].place.clone()).collect();
    import::augment(&name,&quals,&mut out);
    // Preserve the user's localized exact alias in labels; geometry still
    // comes solely from the linked GeoNames/OSM feature.
    let display_name = query.split([',','،','，']).next().unwrap_or("").trim();
    if display_name.chars().any(|c| !c.is_ascii() && c.is_alphabetic()) {
        for place in &mut out { place.name = display_name.to_owned(); }
    }
    if suggest && out.len() < 20 && name.split_whitespace().count() <= 2 && name.chars().count()>=4 && name.chars().count()<=32 {
        let exact: HashSet<_> = ranked.iter().copied().collect();
        let mut matches:HashMap<usize,u8>=HashMap::new();
        for (alias, ids) in CITIES.names.range(name.clone()..) {
            if !alias.starts_with(&name) { break; }
            for id in ids { matches.insert(*id,0); }
        }
        if matches.len()<20 {
            let first=name.chars().next().unwrap().to_string();
            for (alias,ids) in CITIES.names.range(first.clone()..) {
                if !alias.starts_with(&first) { break; }
                if edits_one(&name,alias) { for id in ids { matches.entry(*id).or_insert(1); } }
            }
        }
        let mut list:Vec<_>=matches.into_iter().filter(|(id,_)|!exact.contains(id) && matches_qualifiers(&CITIES.entries[*id].place,&CITIES.entries[*id].code,&quals)).collect();
        list.sort_by_key(|(id,rank)|(*rank,std::cmp::Reverse(CITIES.entries[*id].population)));
        out.extend(list.into_iter().take(20 - out.len()).map(|(id,_)|CITIES.entries[id].place.clone()));
        import::suggest(&name,&quals,&mut out);
        import::augment("",&[],&mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn independent_neighborhood_centers_remain_approximate() {
        let places = resolve_exact("مدينة نصر");
        let nasr = places.iter().find(|place| place.country == "Egypt" && place.kind == "neighborhood").unwrap();
        assert!(nasr.contains(30.06667, 31.30000));
        assert!(nasr.contains(30.05409, 31.34358));
        assert!(!nasr.contains(30.06263, 31.24967));
        assert_eq!(nasr.approximate_radius_km(), Some(3.0));
        assert!(nasr.label().contains("GeoNames/Wikidata"));
        assert!(nasr.label().contains("boundary unavailable"));
    }
    #[test] fn antimeridian_bounds_and_circle() {
        let p=Place{name:"X".into(),region:String::new(),country:String::new(),timezone:None,kind:"city".into(),approximate:true,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry:Geometry::Circle((0.0,179.99))};
        assert_eq!(p.bounds().len(),2); assert!(p.contains(0.0,-179.99)); assert!(!p.contains(0.0,179.0));
    }
    #[test] fn antimeridian_polygon_excludes_opposite_hemisphere() {
        let ring=vec![(-1.,179.),(-1.,-179.),(1.,-179.),(1.,179.),(-1.,179.)];
        let p=Place{name:"X".into(),region:String::new(),country:String::new(),timezone:None,kind:"city".into(),approximate:false,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry:Geometry::Polygons(vec![vec![ring]])};
        assert!(p.contains(0.,179.5)); assert!(p.contains(0.,-179.5)); assert!(!p.contains(0.,0.));
        assert_eq!(p.bounds().len(),2);
    }
    #[test] fn polygons_holes_and_streets() {
        let ring=vec![(0.,0.),(0.,2.),(2.,2.),(2.,0.),(0.,0.)];
        let hole=vec![(0.5,0.5),(0.5,1.5),(1.5,1.5),(1.5,0.5),(0.5,0.5)];
        let mut p=Place{name:"X".into(),region:String::new(),country:String::new(),timezone:None,kind:"city".into(),approximate:false,locality_approximate:false,locality_key:None,constraint:None,alternative_center:None,geometry:Geometry::Polygons(vec![vec![ring,hole]])};
        assert!(p.contains(0.1,0.1)); assert!(!p.contains(1.,1.)); assert!(p.contains(0.,1.));
        p.geometry=Geometry::Lines(vec![vec![(0.,0.),(0.,1.)]]); assert!(p.contains(0.0008,0.5)); assert!(!p.contains(0.001,0.5));
    }
}
