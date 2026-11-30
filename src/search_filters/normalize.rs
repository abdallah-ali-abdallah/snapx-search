use chrono::{DateTime, LocalResult, NaiveDate, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;

pub fn default_timezone() -> String {
    if let Ok(zone) = std::env::var("TZ") {
        if zone.parse::<Tz>().is_ok() {
            return zone;
        }
    }
    if let Ok(path) = std::fs::read_link("/etc/localtime") {
        if let Some((_, zone)) = path.to_string_lossy().split_once("zoneinfo/") {
            if zone.parse::<Tz>().is_ok() {
                return zone.to_string();
            }
        }
    }
    "UTC".into()
}
/// A date is the beginning of that local calendar day; an offset timestamp is an exact instant.
pub fn normalize_datetime(value: &str, timezone: &str) -> Result<String, String> {
    if value.len() > 128 || timezone.len() > 128 {
        return Err("date and timezone values must be at most 128 bytes".into());
    }
    let zone: Tz = timezone
        .parse()
        .map_err(|_| format!("unknown IANA timezone {timezone}"))?;
    let value = value.trim();
    if let Ok(instant) = DateTime::parse_from_rfc3339(value) {
        return Ok(instant
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::AutoSi, true));
    }
    let day = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| "use YYYY-MM-DD or RFC3339 with an offset".to_string())?;
    // Historical zone changes can skip midnight or an entire day. Search the first valid local second.
    for second in 0..86400 {
        let local = day
            .and_hms_opt(second / 3600, (second / 60) % 60, second % 60)
            .unwrap();
        let instant = match zone.from_local_datetime(&local) {
            LocalResult::Single(value) => Some(value),
            LocalResult::Ambiguous(a, b) => Some(a.min(b)),
            LocalResult::None => None,
        };
        if let Some(instant) = instant {
            return Ok(instant
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Secs, true));
        }
    }
    Err(format!("{value} does not exist in {timezone}"))
}
/// Decimal SI units and binary IEC units; reject fractional bytes and overflow instead of rounding.
pub fn parse_bytes(value: &str) -> Result<u64, String> {
    if value.len() > 128 {
        return Err("byte quantity must be at most 128 bytes".into());
    }
    let value = value.trim();
    let at = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let number = &value[..at];
    let unit = value[at..].trim().to_ascii_lowercase();
    let factor: u128 = match unit.as_str() {
        "" | "b" => 1,
        "kb" => 1000,
        "mb" => 1000u128.pow(2),
        "gb" => 1000u128.pow(3),
        "tb" => 1000u128.pow(4),
        "kib" => 1024,
        "mib" => 1024u128.pow(2),
        "gib" => 1024u128.pow(3),
        "tib" => 1024u128.pow(4),
        _ => return Err("use bytes, KB/MB/GB/TB, or KiB/MiB/GiB/TiB".into()),
    };
    let mut parts = number.split('.');
    let whole = parts.next().unwrap_or("");
    let fraction = parts.next().unwrap_or("");
    if whole.is_empty()
        || parts.next().is_some()
        || fraction.len() > 18
        || (number.contains('.') && fraction.is_empty())
    {
        return Err("invalid byte quantity".into());
    }
    let denominator = 10u128.pow(fraction.len() as u32);
    let whole = whole
        .parse::<u128>()
        .map_err(|_| "byte quantity is too large".to_string())?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction
            .parse::<u128>()
            .map_err(|_| "invalid byte quantity".to_string())?
    };
    let scaled = whole
        .checked_mul(denominator)
        .and_then(|n| n.checked_add(fraction))
        .and_then(|n| n.checked_mul(factor))
        .ok_or("byte quantity is too large")?;
    if scaled % denominator != 0 {
        return Err("quantity is a fraction of a byte".into());
    }
    let bytes = scaled / denominator;
    if bytes > i64::MAX as u128 {
        return Err("size exceeds SQLite's signed byte range".into());
    }
    Ok(bytes as u64)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_units_and_error_cases() {
        for (value, bytes) in [
            ("0", 0),
            ("1 MB", 1000000),
            ("1MiB", 1048576),
            ("1.5KiB", 1536),
            ("0.001 KB", 1),
        ] {
            assert_eq!(parse_bytes(value).unwrap(), bytes);
        }
        for value in [
            "",
            "-1",
            "1e3",
            "NaN",
            "1.",
            ".5",
            "1..2MB",
            "0.1B",
            "999999999999999999999999999999999TB",
            "9223372036854775808",
            "1 XB",
        ] {
            assert!(parse_bytes(value).is_err(), "{value}");
        }
    }
    #[test]
    fn dates_offsets_dst_and_missing_days() {
        assert_eq!(
            normalize_datetime("2026-01-01", "Africa/Cairo").unwrap(),
            "2025-12-31T22:00:00Z"
        );
        assert_eq!(
            normalize_datetime("2026-01-01T02:00:00+02:00", "UTC").unwrap(),
            "2026-01-01T00:00:00Z"
        );
        assert_eq!(
            normalize_datetime("2018-11-04", "America/Sao_Paulo").unwrap(),
            "2018-11-04T03:00:00Z"
        );
        assert!(normalize_datetime("2011-12-30", "Pacific/Apia").is_err());
        assert!(normalize_datetime("2026-02-30", "UTC").is_err());
        assert!(normalize_datetime("2026-01-01", "invalid").is_err());
    }
    #[test]
    fn cairo_local_days_keep_exact_spring_and_autumn_dst_intervals() {
        for (from, before, expected_from, expected_before, hours) in [
            (
                "2026-04-24",
                "2026-04-25",
                "2026-04-23T22:00:00Z",
                "2026-04-24T21:00:00Z",
                23,
            ),
            (
                "2026-10-29",
                "2026-10-30",
                "2026-10-28T21:00:00Z",
                "2026-10-29T22:00:00Z",
                25,
            ),
        ] {
            let from = normalize_datetime(from, "Africa/Cairo").unwrap();
            let before = normalize_datetime(before, "Africa/Cairo").unwrap();
            assert_eq!(from, expected_from);
            assert_eq!(before, expected_before);
            let from = DateTime::parse_from_rfc3339(&from).unwrap();
            let before = DateTime::parse_from_rfc3339(&before).unwrap();
            assert_eq!(
                before.signed_duration_since(from),
                chrono::Duration::hours(hours)
            );
        }
    }
}
