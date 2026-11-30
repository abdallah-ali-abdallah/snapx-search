//! Approximate download size of each country map pack.
//!
//! VersaTiles publishes one planet container; a country import reads only the
//! tiles that intersect its extents. The bundled catalog is generated from the
//! release block index (`scripts/generate-map-sizes.py`), so it is a network
//! size estimate, not the size of the re-encoded MBTiles file. Installed maps
//! always use their real file size instead.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

#[derive(Deserialize)]
struct Catalog {
    release: String,
    countries: HashMap<String, u64>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/geography/versatiles_country_sizes.json"))
        .expect("bundled country map size catalog is valid JSON")
});

/// Network bytes needed to read the country's tiles from the bundled release.
pub fn estimate(country_code: &str) -> Option<u64> {
    CATALOG.countries.get(country_code).copied()
}

/// The VersaTiles release date used to generate the bundled catalog, `YYYY-MM-DD`.
pub fn release_date() -> String {
    let release = CATALOG.release.as_str();
    if release.len() == 8 && release.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &release[..4], &release[4..6], &release[6..8])
    } else {
        release.to_owned()
    }
}

/// Megabytes with one decimal below 100 MB, whole megabytes above it.
pub fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_known_countries_and_formats_megabytes() {
        let egypt = estimate("EG").expect("Egypt download size");
        assert!(egypt > 10_000_000, "Egypt size was {egypt}");
        assert_eq!(megabytes(55_538_689), "55.5 MB");
        assert_eq!(megabytes(1_230_000_000), "1230 MB");
        assert_eq!(release_date().len(), 10);
    }
}
