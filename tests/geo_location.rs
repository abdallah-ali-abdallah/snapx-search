use snapx::geo_location::{
    countries, country_by_code, country_name, describe_coordinates, map_links, parse_coordinates, Coordinates,
};

fn point(latitude: f64, longitude: f64) -> Coordinates { Coordinates { latitude, longitude } }
fn country(latitude: f64, longitude: f64) -> Option<&'static str> {
    describe_coordinates(point(latitude, longitude)).country.map(|c| c.code.as_str())
}

#[test]
fn decimal_and_geo_uri_validate_wgs84_without_swapping_axes() {
    assert_eq!(parse_coordinates("0,0"), Some(point(0.0, 0.0)));
    assert_eq!(parse_coordinates("  -90  +180  "), Some(point(-90.0, 180.0)));
    assert_eq!(parse_coordinates("geo:90,-180"), Some(point(90.0, -180.0)));
    assert_eq!(parse_coordinates("GEO:30.25,31.5,-7;crs=wgs84;u=12.5"), Some(point(30.25, 31.5)));
    for invalid in ["", "1", "1,2,3", "91,0", "-90.01,0", "0,180.01", "NaN,2", "inf,2", "1e2,2", "1,2 trailing", "geo:1e1,2", "geo:1,2,NaN", "geo:1,2;u=-1", "geo:1,2;u=1;u=2", "geo:1,2;crs=other", "geo:1,2;something=3"] {
        assert_eq!(parse_coordinates(invalid), None, "{invalid}");
    }
}

#[test]
fn parses_dms_and_rejects_invalid_parts_and_hemisphere_order() {
    let value = parse_coordinates("30°02′40″N, 31°14′09″E").unwrap();
    assert!((value.latitude - (30.0 + 2.0 / 60.0 + 40.0 / 3600.0)).abs() < 1e-10);
    assert!((value.longitude - (31.0 + 14.0 / 60.0 + 9.0 / 3600.0)).abs() < 1e-10);
    assert_eq!(parse_coordinates("90°0′0″S 180°0′0″W"), Some(point(-90.0, -180.0)));
    assert_eq!(parse_coordinates("30.5N 31.25E"), Some(point(30.5, 31.25)));
    assert_eq!(parse_coordinates("30 30 N 31 15 E"), Some(point(30.5, 31.25)));
    for invalid in ["31E 30N", "30E 31N", "-30N 31E", "+30S 31E", "30°60′N 31°0′E", "30°0′60″N 31°0′E", "90°0′1″N 0°E", "0°N 180°1′E", "30.5°1′N 31°E", "30N 31Q"] {
        assert_eq!(parse_coordinates(invalid), None, "{invalid}");
    }
}

#[test]
fn accepts_arabic_and_eastern_arabic_digits_with_strict_coordinate_rules() {
    assert_eq!(parse_coordinates("٣٠٫٠٦٢٦٣، ٣١٫٢٤٩٦٧"), Some(point(30.06263, 31.24967)));
    assert_eq!(parse_coordinates("۳۰.۰۶۲۶۳, ۳۱.۲۴۹۶۷"), Some(point(30.06263, 31.24967)));
    assert_eq!(parse_coordinates("geo:۳۵٫۶۸۹۵,۵۱٫۳۸۹۰;u=۱۰"), Some(point(35.6895, 51.389)));
    assert_eq!(parse_coordinates("-٩٠، ١٨٠"), Some(point(-90.0, 180.0)));
    let dms = parse_coordinates("٣٠°٠٢′٤٠″n، ۳۱°۱۴′۰۹″e").unwrap();
    assert!((dms.latitude - (30.0 + 2.0 / 60.0 + 40.0 / 3600.0)).abs() < 1e-10);
    assert!((dms.longitude - (31.0 + 14.0 / 60.0 + 9.0 / 3600.0)).abs() < 1e-10);

    for invalid in ["۹۱, ۰", "۰, ۱۸۱", "٣٠°٦٠′N ٣١°E", "+٣٠S ٣١E", "٣١E ٣٠N", "−٣٠,٣١", "٣٠ſ ٣١E", "geo:٣٠,٣١;u=-١"] {
        assert_eq!(parse_coordinates(invalid), None, "{invalid}");
    }
}

#[test]
fn country_lookup_uses_real_land_polygons_and_not_nearest_city() {
    assert_eq!(country(30.06263, 31.24967), Some("EG"));
    assert_eq!(country(52.52437, 13.41053), Some("DE"));
    assert_eq!(country(48.5816, 7.7521), Some("FR"));
    assert_eq!(country(48.575, 7.85), Some("DE"));
    assert_eq!(country(21.3069, -157.8583), Some("US")); // Hawaii
    let sea = describe_coordinates(point(0.0, 0.0));
    assert!(sea.country.is_none());
    assert!(sea.city.is_some()); // nearest city must not create a country
    assert!(sea.city_distance_km.unwrap() > 100.0);
    assert!(describe_coordinates(point(f64::NAN, 0.0)).country.is_none());
    assert!(describe_coordinates(point(f64::INFINITY, 0.0)).city.is_none());
}

#[test]
fn country_catalog_has_iso_codes_localized_names_and_bounded_extents() {
    assert!(countries().len() > 200);
    assert_eq!(country_by_code("eg").unwrap().name, "Egypt");
    assert_eq!(country_name("EG", "ar_EG"), Some("مصر"));
    assert_eq!(country_name("DE", "de"), Some("Deutschland"));
    assert_eq!(country_name("EG", "unknown"), Some("Egypt"));
    assert!(country_by_code("ZZ").is_none());
    let fiji = country_by_code("FJ").unwrap();
    assert!(fiji.bounds.len() >= 2);
    assert!(fiji.bounds.iter().any(|b| b.min_lon < -179.0));
    assert!(fiji.bounds.iter().any(|b| b.max_lon > 179.0));
    assert!(countries().iter().all(|c| !c.bounds.is_empty() && c.bounds.iter().all(|b|
        -180.0 <= b.min_lon && b.min_lon <= b.max_lon && b.max_lon <= 180.0
        && -90.0 <= b.min_lat && b.min_lat <= b.max_lat && b.max_lat <= 90.0)));
}

#[test]
fn country_extents_keep_remote_territories_and_antimeridian_separate() {
    let contains = |b: &snapx::geo_location::Bounds, p: Coordinates|
        b.min_lat <= p.latitude && p.latitude <= b.max_lat
            && b.min_lon <= p.longitude && p.longitude <= b.max_lon;
    let has = |code: &str, p: Coordinates| country_by_code(code).unwrap().bounds.iter().any(|b| contains(b, p));
    let shares = |code: &str, a: Coordinates, b: Coordinates|
        country_by_code(code).unwrap().bounds.iter().any(|extent| contains(extent, a) && contains(extent, b));

    let paris = point(48.8566, 2.3522);
    let cayenne = point(4.938, -52.326);
    let clipperton = point(10.3, -109.22);
    assert!(has("FR", paris) && has("FR", cayenne) && has("FR", clipperton));
    assert!(!shares("FR", paris, cayenne));
    assert!(!shares("FR", paris, clipperton));
    assert!(!shares("FR", cayenne, clipperton));

    let los_angeles = point(34.0522, -118.2437);
    let honolulu = point(21.3069, -157.8583);
    let alaska = point(61.2181, -149.9003);
    assert!(has("US", los_angeles) && has("US", honolulu) && has("US", alaska));
    assert!(!shares("US", los_angeles, honolulu));
    assert!(!shares("US", los_angeles, alaska));
    assert!(!shares("US", honolulu, alaska));

    let russia = country_by_code("RU").unwrap();
    let fiji = country_by_code("FJ").unwrap();
    for country in [russia, fiji] {
        assert!(country.bounds.iter().any(|b| b.min_lon < -179.0));
        assert!(country.bounds.iter().any(|b| b.max_lon > 179.0));
        assert!(country.bounds.iter().all(|b| b.max_lon - b.min_lon < 180.0));
    }
}

#[test]
fn nearest_city_reports_great_circle_distance_and_skips_neighborhoods() {
    let cairo = describe_coordinates(point(30.06263, 31.24967));
    assert_eq!(cairo.city.as_deref(), Some("Cairo"));
    assert!(cairo.city_distance_km.unwrap() < 0.001);
    let berlin = describe_coordinates(point(52.52437, 13.41053));
    assert_eq!(berlin.city.as_deref(), Some("Berlin"));
    assert!(berlin.city_distance_km.unwrap() < 0.001);
}

#[test]
fn external_links_are_https_and_encode_the_requested_point() {
    let links = map_links(point(-33.86785, 151.20732));
    assert_eq!(links.len(), 6);
    for (name, link) in &links {
        let url = url::Url::parse(link).unwrap();
        assert_eq!(url.scheme(), "https", "{name}");
        let values: Vec<_> = url.query_pairs().collect();
        match *name {
            "OpenStreetMap" => {
                assert!(values.iter().any(|(k, v)| k == "mlat" && v == "-33.86785"));
                assert!(values.iter().any(|(k, v)| k == "mlon" && v == "151.20732"));
                assert_eq!(url.fragment(), Some("map=15/-33.86785/151.20732"));
            }
            "Google Maps" => assert!(values.iter().any(|(k, v)| k == "query" && v == "-33.86785,151.20732")),
            "Bing Maps" => assert!(values.iter().any(|(k, v)| k == "cp" && v == "-33.86785~151.20732")),
            "HERE WeGo" => assert!(values.iter().any(|(k, v)| k == "map" && v == "-33.86785,151.20732,15,normal")),
            "Waze" | "Apple Maps" => assert!(values.iter().any(|(k, v)| k == "ll" && v == "-33.86785,151.20732")),
            _ => panic!("unexpected service {name}"),
        }
    }
    assert!(map_links(point(f64::NAN, 0.0)).is_empty());
    assert!(map_links(point(0.0, 181.0)).is_empty());
}
