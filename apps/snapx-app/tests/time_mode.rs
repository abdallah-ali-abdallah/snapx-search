use std::collections::HashMap;
use chrono::{TimeZone, Utc};
use snapx_app::quick::{city_time, launcher::{Action, Launcher}, snippets::Snippets};
use tempfile::tempdir;

#[test]
fn prefixes_are_unambiguous_and_default_to_eleven_examples() {
    for input in ["tm", "TM:", "time", "Time:  "] {
        assert_eq!(city_time::mode_query(input), Some(""));
    }
    for input in ["timer", "time 2026-01-01 12:00 Cairo to London", "tmx:"] {
        assert_eq!(city_time::mode_query(input), None);
    }
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 23, 30, 0).unwrap();
    let rows = city_time::mode_results("", now);
    assert_eq!(rows.len(), 11);
    assert_eq!(rows.iter().filter(|r| r.country.starts_with("Time zone")).count(), 5);
    assert_eq!(rows.iter().filter(|r| r.country.starts_with("City")).count(), 3);
    assert_eq!(rows.iter().filter(|r| r.country.starts_with("Region")).count(), 3);
    let india = rows.iter().find(|r| r.city == "India").unwrap();
    assert_eq!((&*india.time, &*india.offset), ("2026-07-16 05:00", "UTC+05:30"));
    let eastern = rows.iter().find(|r| r.city == "Eastern Time").unwrap();
    assert_eq!((&*eastern.time, &*eastern.offset), ("2026-07-15 19:30", "UTC-04:00"));
    let winter = city_time::mode_results("eastern time", Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap());
    assert_eq!(winter[0].offset, "UTC-05:00");
}

#[test]
fn launcher_mode_searches_and_copies_or_reports_no_match() {
    let dir = tempdir().unwrap();
    let launcher = Launcher::new(vec![], None, Snippets::load(&dir.path().join("snippets.json")), HashMap::new(), HashMap::new(), None);
    let defaults = launcher.suggest("tm:");
    assert!(defaults.exclusive);
    assert_eq!(defaults.rows.len(), 11);
    let cairo = launcher.suggest("TIME: caIro");
    assert!(cairo.exclusive);
    assert!(cairo.rows[0].title.starts_with("Cairo · "));
    assert!(cairo.rows[0].subtitle.contains("Africa/Cairo"));
    assert!(matches!(&cairo.rows[0].action, Action::Copy { text } if text.len() == 16));
    assert!(launcher.suggest("tm: us").rows.iter().any(|row| row.title.starts_with("US Eastern")));
    assert!(launcher.suggest("tm: Mumbai").rows.iter().any(|row| row.subtitle.contains("Asia/Kolkata")));
    if std::path::Path::new("/usr/share/zoneinfo/zone.tab").exists() {
        assert!(launcher.suggest("tm: Europe/Paris").rows.iter().any(|row| row.subtitle.contains("Europe/Paris")));
        assert!(launcher.suggest("tm: paris").rows.iter().any(|row| row.title.starts_with("Paris ·")));
    }
    let missing = launcher.suggest("tm: xxxxxxxxxxxxx");
    assert!(missing.exclusive);
    assert!(missing.rows[0].title.contains("No matching"));
    assert!(matches!(missing.rows[0].action, Action::None));
}

#[test]
fn misspelled_cities_are_suggested_after_exact_matches() {
    let dir = tempdir().unwrap();
    let launcher = Launcher::new(vec![], None, Snippets::load(&dir.path().join("snippets.json")), HashMap::new(), HashMap::new(), None);
    let london = launcher.suggest("time: lOndOn");
    assert!(london.rows[0].title.starts_with("London · "));
    let typo = launcher.suggest("time: londno");
    assert!(typo.rows.iter().any(|row| row.title.starts_with("London · ")));
    if std::path::Path::new("/usr/share/zoneinfo/zone.tab").exists() {
        let incomplete = launcher.suggest("tm: synd");
        assert!(incomplete.rows.iter().any(|row| row.title.starts_with("Sydney · ") && row.subtitle.contains("Australia/Sydney")));
        let sydney = launcher.suggest("tm: synde");
        let row = sydney.rows.iter().find(|row| row.title.starts_with("Sydney · ")).expect("Sydney should be suggested");
        assert!(row.subtitle.contains("Australia/Sydney"));
        assert!(matches!(&row.action, Action::Copy { .. }));
        let exact = launcher.suggest("tm: Sydney");
        assert!(exact.rows[0].title.starts_with("Sydney · "));
    }
    let oversized = launcher.suggest(&format!("tm: {}", "x".repeat(10000)));
    assert!(oversized.rows[0].title.contains("No matching"));
}
