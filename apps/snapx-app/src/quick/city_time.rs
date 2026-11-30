//! Offline city time using IANA timezone locations and the system's ISO country names.
use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, LocalResult, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[derive(Debug)]
pub struct CityTime {
    pub city: String,
    pub country: String,
    pub zone: String,
    pub time: String,
    pub offset: String,
}

struct Location {
    city: String,
    country: String,
    zone: Tz,
}

static LOCATIONS: LazyLock<Vec<Location>> = LazyLock::new(|| {
    let countries = std::fs::read_to_string("/usr/share/iso-codes/json/iso_3166-1.json")
        .ok().map(|s| country_names(&s)).unwrap_or_default();
    let tab = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").unwrap_or_default();
    let mut locations = parse_locations(&tab, &countries);
    if let Ok(data) = std::fs::read_to_string("/usr/share/zoneinfo/tzdata.zi") {
        add_timezone_aliases(&mut locations, &data);
    }
    locations
});

fn country_names(json: &str) -> HashMap<String, String> {
    let Ok(value) = serde_json::from_str::<Value>(json) else { return HashMap::new() };
    value.get("3166-1").and_then(Value::as_array).into_iter().flatten().filter_map(|v| {
        Some((v.get("alpha_2")?.as_str()?.to_string(), v.get("name")?.as_str()?.to_string()))
    }).collect()
}

fn parse_locations(tab: &str, countries: &HashMap<String, String>) -> Vec<Location> {
    tab.lines().filter(|line| !line.starts_with('#')).filter_map(|line| {
        let mut fields = line.split('\t');
        let country_code = fields.next()?;
        fields.next()?;
        let name = fields.next()?;
        let city = name.rsplit('/').next()?.replace('_', " ");
        let zone = name.parse::<Tz>().ok()?;
        Some(Location { city, country: countries.get(country_code).cloned().unwrap_or_else(|| country_code.to_string()), zone })
    }).collect()
}

// tzdata link names provide additional historical and alternate location labels.
// They are labelled as timezone aliases rather than presented as a city directory.
fn add_timezone_aliases(locations: &mut Vec<Location>, data: &str) {
    const REGIONS: &[&str] = &["Africa", "America", "Antarctica", "Asia", "Atlantic", "Australia", "Europe", "Indian", "Pacific"];
    for line in data.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("L") { continue; }
        let (Some(target), Some(alias)) = (fields.next(), fields.next()) else { continue };
        let Some((region, _)) = alias.split_once('/') else { continue };
        if !REGIONS.contains(&region) || !target.contains('/') { continue; }
        let Some(label) = alias.rsplit('/').next() else { continue };
        // Zone abbreviations such as NSW and LHI are not location names.
        if label.len() < 3 || label.chars().all(|c| !c.is_ascii_lowercase()) { continue; }
        let Ok(zone) = alias.parse::<Tz>() else { continue };
        let city = label.replace('_', " ");
        if locations.iter().any(|item| item.city.eq_ignore_ascii_case(&city) && item.zone == zone) { continue; }
        locations.push(Location { city, country: "IANA timezone alias".into(), zone });
    }
}

fn find(locations: &[Location], query: &str, now: DateTime<Utc>) -> Vec<CityTime> {
    let query = query.trim();
    if query.is_empty() { return Vec::new(); }
    locations.iter().filter(|item| item.city.to_lowercase() == query.to_lowercase()).map(|item| {
        let local = now.with_timezone(&item.zone);
        CityTime {
            city: item.city.clone(), country: item.country.clone(), zone: item.zone.to_string(),
            time: local.format("%H:%M").to_string(),
            offset: format!("UTC{}", local.format("%:z")),
        }
    }).collect()
}

pub fn lookup(query: &str, now: DateTime<Utc>) -> Vec<CityTime> {
    find(&LOCATIONS, query, now)
}

/// Recognize the explicit time mode without taking ordinary searches or conversions.
pub fn mode_query(query: &str) -> Option<&str> {
    let query = query.trim();
    if query.eq_ignore_ascii_case("tm") || query.eq_ignore_ascii_case("time") {
        return Some("");
    }
    let (prefix, rest) = query.split_once(':')?;
    if prefix.eq_ignore_ascii_case("tm") || prefix.eq_ignore_ascii_case("time") {
        Some(rest.trim())
    } else {
        None
    }
}

// The US examples explicitly name their zone because the country spans multiple zones.
const EXAMPLES: &[(&str, &str, Tz)] = &[
    ("UTC", "Time zone", chrono_tz::UTC),
    ("Eastern Time", "Time zone · US and Canada", chrono_tz::America::New_York),
    ("Central European Time", "Time zone · Central Europe", chrono_tz::Europe::Paris),
    ("Gulf Time", "Time zone · Gulf Standard Time", chrono_tz::Asia::Dubai),
    ("Pacific Time", "Time zone · US and Canada", chrono_tz::America::Los_Angeles),
    ("Cairo", "City · Egypt", chrono_tz::Africa::Cairo),
    ("London", "City · United Kingdom", chrono_tz::Europe::London),
    ("Tokyo", "City · Japan", chrono_tz::Asia::Tokyo),
    ("India", "Region · India Standard Time", chrono_tz::Asia::Kolkata),
    ("China", "Region · China Standard Time", chrono_tz::Asia::Shanghai),
    ("US Eastern", "Region · US Eastern Time", chrono_tz::America::New_York),
];

// Well-known cities that do not themselves name an IANA zone.
const ADDITIONAL_CITIES: &[(&str, &str, Tz)] = &[
    ("New Delhi", "City · India", chrono_tz::Asia::Kolkata),
    ("Delhi", "City · India", chrono_tz::Asia::Kolkata),
    ("Mumbai", "City · India", chrono_tz::Asia::Kolkata),
    ("Beijing", "City · China", chrono_tz::Asia::Shanghai),
    ("San Francisco", "City · United States", chrono_tz::America::Los_Angeles),
    ("Seattle", "City · United States", chrono_tz::America::Los_Angeles),
    ("Washington DC", "City · United States", chrono_tz::America::New_York),
];

fn display(label: &str, description: &str, zone: Tz, now: DateTime<Utc>) -> CityTime {
    let local = now.with_timezone(&zone);
    CityTime { city: label.into(), country: description.into(), zone: zone.to_string(),
        time: local.format("%Y-%m-%d %H:%M").to_string(),
        offset: format!("UTC{}", local.format("%:z")) }
}

// Normalize diacritics and common separators so alternate spellings are easy to type.
fn normalize_name(text: &str) -> String {
    let mut result = String::new();
    for ch in text.nfkd().filter(|ch| !is_combining_mark(*ch)).flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            result.push(ch);
        } else if (ch.is_whitespace() || ch == '-' || ch == '_' || ch == '\'') && !result.ends_with(' ') {
            result.push(' ');
        } else if ch == '/' {
            result.push(ch);
        }
    }
    result.trim().to_string()
}

// Optimal string alignment distance counts a neighboring transposition as one edit.
// Both strings are capped so repeated keystrokes remain cheap even for pasted text.
fn typo_distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len() > 64 || b.len() > 64 || a.len().abs_diff(b.len()) > limit { return None; }
    let mut older = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let substitution = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1).min(current[j - 1] + 1).min(substitution);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                current[j] = current[j].min(older[j - 2] + 1);
            }
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    (previous[b.len()] <= limit).then_some(previous[b.len()])
}

// Exact and partial matches precede typo suggestions. Compare against prefixes as
// well as whole names so a misspelling can be corrected while the user is typing.
fn match_rank(needle: &str, name: &str) -> Option<(u8, usize, usize)> {
    let name = normalize_name(name);
    if name == needle { return Some((0, 0, 0)); }
    if name.starts_with(needle) { return Some((1, 0, 0)); }
    if name.contains(needle) { return Some((2, 0, 0)); }
    let length = needle.chars().count();
    let limit = if length >= 9 { 3 } else if length >= 5 { 2 } else if length == 4 { 1 } else { return None };
    let name_len = name.chars().count();
    if name_len > 64 { return None; }
    let mut best = typo_distance(needle, &name, limit).map(|distance| (distance, 0));
    let min_prefix = length.saturating_sub(limit).max(4);
    let max_prefix = (length + limit).min(name_len.saturating_sub(1));
    if min_prefix <= max_prefix {
        for (count, (end, _)) in name.char_indices().enumerate() {
            if count < min_prefix || count > max_prefix { continue; }
            if let Some(distance) = typo_distance(needle, &name[..end], limit) {
                let candidate = (distance, name_len - count);
                if best.is_none_or(|current| candidate < current) { best = Some(candidate); }
            }
        }
    }
    best.map(|(distance, remainder)| (3, distance, remainder))
}

/// Examples and matching cities or IANA zones, all calculated for the same instant.
pub fn mode_results(query: &str, now: DateTime<Utc>) -> Vec<CityTime> {
    let query = query.trim();
    if query.is_empty() {
        return EXAMPLES.iter().map(|(label, description, zone)| display(label, description, *zone, now)).collect();
    }
    let needle = normalize_name(query);
    if needle.is_empty() || needle.chars().count() > 64 { return Vec::new(); }
    let mut matches = Vec::new();
    for (label, description, zone) in EXAMPLES.iter().chain(ADDITIONAL_CITIES.iter()) {
        let rank = match_rank(&needle, label).or_else(|| (needle == "us" && *label == "US Eastern").then_some((1, 0, 0)));
        if let Some(rank) = rank { matches.push((rank, *label, *description, *zone)); }
    }
    for location in LOCATIONS.iter() {
        let zone_name = normalize_name(&location.zone.to_string());
        let rank = if zone_name == needle { Some((0, 0, 0)) } else { match_rank(&needle, &location.city) };
        if let Some(rank) = rank { matches.push((rank, location.city.as_str(), location.country.as_str(), location.zone)); }
    }
    matches.sort_by_key(|(rank, _, _, _)| *rank);
    let mut results: Vec<CityTime> = Vec::new();
    for (_, name, description, zone) in matches {
        if !results.iter().any(|result| result.city.eq_ignore_ascii_case(name) && result.zone == zone.to_string()) {
            results.push(display(name, description, zone, now));
            if results.len() == 30 { break; }
        }
    }
    results
}

/// An explicit city-to-city conversion. Repeated city labels each get a result.
#[derive(Debug)]
pub struct CityConversion {
    pub title: String,
    pub subtitle: String,
    pub copy: Option<String>,
}

fn convert_with(locations: &[Location], query: &str) -> Vec<CityConversion> {
    let Some(rest) = query.trim().strip_prefix("time ") else { return Vec::new() };
    let mut parts = rest.splitn(3, ' ');
    let (Some(date), Some(time), Some(cities)) = (parts.next(), parts.next(), parts.next()) else { return Vec::new() };
    let Ok(local) = NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M") else { return Vec::new() };
    let Some((from, to)) = cities.split_once(" to ") else { return Vec::new() };
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() || to.is_empty() { return Vec::new(); }
    let sources: Vec<_> = locations.iter().filter(|l| l.city.eq_ignore_ascii_case(from)).collect();
    let destinations: Vec<_> = locations.iter().filter(|l| l.city.eq_ignore_ascii_case(to)).collect();
    let mut results = Vec::new();
    for source in sources {
        for destination in &destinations {
            let route = format!("{}, {} ({}) → {}, {} ({})", source.city, source.country, source.zone, destination.city, destination.country, destination.zone);
            match source.zone.from_local_datetime(&local) {
                LocalResult::Single(instant) => {
                    let target = instant.with_timezone(&destination.zone);
                    let result = target.format("%Y-%m-%d %H:%M").to_string();
                    results.push(CityConversion { title: result.clone(), subtitle: format!("{route} · UTC{} · Enter copies", target.format("%:z")), copy: Some(result) });
                }
                LocalResult::Ambiguous(_, _) => results.push(CityConversion { title: "Ambiguous local time".into(), subtitle: format!("{route} · This time occurs twice due to a clock change"), copy: None }),
                LocalResult::None => results.push(CityConversion { title: "Nonexistent local time".into(), subtitle: format!("{route} · This time was skipped by a clock change"), copy: None }),
            }
        }
    }
    results
}

pub fn convert(query: &str) -> Vec<CityConversion> {
    convert_with(&LOCATIONS, query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn fuzzy_ranking_handles_common_typos_and_keeps_exact_matches_first() {
        assert_eq!(typo_distance("synde", "sydney", 2), Some(2));
        assert_eq!(typo_distance("londno", "london", 2), Some(1));
        assert_eq!(typo_distance("synde", "sydney", 1), None);
        assert_eq!(match_rank("london", "London"), Some((0, 0, 0)));
        assert_eq!(match_rank("lon", "London"), Some((1, 0, 0)));
        assert_eq!(match_rank("londno", "London"), Some((3, 1, 0)));
        assert_eq!(match_rank("synd", "Sydney"), Some((3, 1, 2)));
        assert_eq!(match_rank("syd", "Sydney"), Some((1, 0, 0)));
        assert_eq!(match_rank("xyz", "Cairo"), None);
        assert_eq!(match_rank("sao paulo", "São_Paulo"), Some((0, 0, 0)));
        assert_eq!(match_rank("new york", "New-York"), Some((0, 0, 0)));
    }

    #[test]
    fn timezone_aliases_extend_lookup_and_are_explicitly_labelled() {
        let mut locations = parse_locations("IN\t+2232+08822\tAsia/Kolkata\n", &HashMap::new());
        add_timezone_aliases(&mut locations, "L Asia/Kolkata Asia/Calcutta\nL Australia/Sydney Australia/NSW\nL Asia/Kolkata Asia/Unknown_Zone\n");
        let found = find(&locations, "calcutta", Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].country, "IANA timezone alias");
        assert_eq!(found[0].offset, "UTC+05:30");
        assert!(find(&locations, "NSW", Utc::now()).is_empty());
        let converted = convert_with(&locations, "time 2026-01-01 12:00 Calcutta to Kolkata");
        assert_eq!(converted[0].copy.as_deref(), Some("2026-01-01 12:00"));
    }

    #[test]
    fn converts_dates_across_zones_and_reports_dst_transitions() {
        let locations = vec![
            Location { city: "New York".into(), country: "US".into(), zone: chrono_tz::America::New_York },
            Location { city: "London".into(), country: "GB".into(), zone: chrono_tz::Europe::London },
        ];
        let convert = |q| convert_with(&locations, q);
        assert_eq!(convert("time 2026-07-15 23:30 new york to london")[0].copy.as_deref(), Some("2026-07-16 04:30"));
        assert_eq!(convert("time 2026-01-15 12:00 New York to London")[0].copy.as_deref(), Some("2026-01-15 17:00"));
        assert_eq!(convert("time 2026-03-08 02:30 New York to London")[0].title, "Nonexistent local time");
        assert_eq!(convert("time 2026-11-01 01:30 New York to London")[0].title, "Ambiguous local time");
        assert!(convert("time 2026-02-30 12:00 New York to London").is_empty());
        assert!(convert("time 2026-01-15 12:00 Atlantis to London").is_empty());
    }

    #[test]
    fn cairo_is_case_insensitive_and_tracks_dst() {
        let countries = HashMap::from([("EG".to_string(), "Egypt".to_string())]);
        let locations = parse_locations("EG\t+3003+03115\tAfrica/Cairo\n", &countries);
        let winter = find(&locations, "cAiRo", Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap());
        assert_eq!((&*winter[0].country, &*winter[0].time, &*winter[0].offset), ("Egypt", "14:00", "UTC+02:00"));
        let summer = find(&locations, "Cairo", Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap());
        assert_eq!((&*summer[0].time, &*summer[0].offset), ("15:00", "UTC+03:00"));
        assert!(find(&locations, "Atlantis", Utc::now()).is_empty());
    }

    #[test]
    fn ambiguous_locations_are_all_shown_with_country_and_zone() {
        let countries = HashMap::from([("US".to_string(), "United States".to_string()), ("CA".to_string(), "Canada".to_string())]);
        // Fixture simulates two database entries sharing a city label.
        let locations = vec![Location { city: "Twin".into(), country: countries["US"].clone(), zone: chrono_tz::America::New_York },
                             Location { city: "Twin".into(), country: countries["CA"].clone(), zone: chrono_tz::America::Toronto }];
        let found = find(&locations, "twin", Utc::now());
        assert_eq!(found.len(), 2);
        assert_ne!(found[0].country, found[1].country);
        assert_ne!(found[0].zone, found[1].zone);
    }
}
