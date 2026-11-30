//! Date-picker display helpers and explicit rolling UTC ranges.
//! Choosing a calendar's initial day never edits or validates the original draft.

use chrono::{DateTime, NaiveDate, Offset, SecondsFormat, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use snapx::search_filters::DateRange;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum QuickRange {
    Day,
    Week,
    Month,
}

impl QuickRange {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Day => "Last 24h",
            Self::Week => "Last 7 days",
            Self::Month => "Last 30 days",
        }
    }

    /// Exact elapsed time, independent of calendar months and daylight saving.
    /// `from` is inclusive and `before` is the exclusive captured `now` instant.
    pub(super) fn bounds_at(self, now: DateTime<Utc>) -> DateRange {
        let days = match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
        };
        let from = now
            .checked_sub_signed(TimeDelta::days(days))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        DateRange {
            from: Some(from.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            before: Some(now.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
        }
    }
}

fn selected_zone(timezone: &str) -> Tz {
    // Draft::parse trims before calling the bounded shared normalizer.
    let timezone = timezone.trim();
    (timezone.len() <= 128)
        .then(|| timezone.parse::<Tz>().ok())
        .flatten()
        .or_else(|| snapx::search_filters::default_timezone().parse::<Tz>().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn day_in_zone(instant: DateTime<Utc>, zone: Tz) -> NaiveDate {
    let offset = zone
        .offset_from_utc_datetime(&instant.naive_utc())
        .fix()
        .local_minus_utc();
    // At chrono's extreme representable instants, a local offset may move the
    // day outside NaiveDate's range. Keep a representable day instead of panicking.
    instant
        .naive_utc()
        .checked_add_signed(TimeDelta::seconds(i64::from(offset)))
        .map(|local| local.date())
        .unwrap_or_else(|| instant.date_naive())
}

/// Initial picker selection only. Invalid text remains the caller's draft, so
/// the shared filter validator can continue displaying its original error.
pub(super) fn calendar_day(value: &str, timezone: &str, now: DateTime<Utc>) -> NaiveDate {
    let zone = selected_zone(timezone);
    let value = value.trim();
    if value.len() <= 128 {
        if let Ok(day) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
            return day;
        }
        if let Ok(instant) = DateTime::parse_from_rfc3339(value) {
            return day_in_zone(instant.with_timezone(&Utc), zone);
        }
    }
    day_in_zone(now, zone)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn day(value: &str) -> NaiveDate {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn quick_labels_and_bounds_have_exact_elapsed_seconds_and_preserve_subseconds() {
        let now = utc("2026-01-31T12:30:45.123456789Z");
        for (range, days, label) in [
            (QuickRange::Day, 1, "Last 24h"),
            (QuickRange::Week, 7, "Last 7 days"),
            (QuickRange::Month, 30, "Last 30 days"),
        ] {
            assert_eq!(range.label(), label);
            let bounds = range.bounds_at(now);
            let from = utc(bounds.from.as_deref().unwrap());
            let before = utc(bounds.before.as_deref().unwrap());
            assert_eq!(before, now);
            assert_eq!(before - from, TimeDelta::days(days));
            assert_eq!(from.timestamp_subsec_nanos(), 123_456_789);
            assert!(bounds.from.as_deref().unwrap().ends_with('Z'));
            assert_eq!(
                bounds.before.as_deref(),
                Some("2026-01-31T12:30:45.123456789Z")
            );
            let validated = snapx::search_filters::FilterSpec {
                modified: Some(bounds),
                ..Default::default()
            }
            .validate()
            .unwrap();
            assert!(validated.modified_from < validated.modified_before);
        }
    }

    #[test]
    fn rolling_ranges_remain_exact_across_both_cairo_dst_transitions() {
        let cairo = chrono_tz::Africa::Cairo;
        for now in [utc("2026-04-24T01:30:00Z"), utc("2026-10-30T01:30:00Z")] {
            for (range, days) in [
                (QuickRange::Day, 1),
                (QuickRange::Week, 7),
                (QuickRange::Month, 30),
            ] {
                let bounds = range.bounds_at(now);
                let from = utc(bounds.from.as_deref().unwrap());
                assert_eq!(now.signed_duration_since(from).num_seconds(), days * 86_400);
                assert_ne!(
                    now.with_timezone(&cairo).offset().fix(),
                    from.with_timezone(&cairo).offset().fix(),
                    "fixture must cross the Cairo offset change"
                );
            }
        }
    }

    #[test]
    fn leap_day_and_month_shortcut_use_rolling_days_instead_of_calendar_months() {
        let now = utc("2024-03-01T00:00:00Z");
        assert_eq!(
            QuickRange::Day.bounds_at(now).from.as_deref(),
            Some("2024-02-29T00:00:00Z")
        );
        assert_eq!(
            QuickRange::Week.bounds_at(now).from.as_deref(),
            Some("2024-02-23T00:00:00Z")
        );
        assert_eq!(
            QuickRange::Month.bounds_at(now).from.as_deref(),
            Some("2024-01-31T00:00:00Z")
        );
        assert_eq!(
            QuickRange::Month
                .bounds_at(utc("2026-03-31T12:00:00Z"))
                .from
                .as_deref(),
            Some("2026-03-01T12:00:00Z")
        );
    }

    #[test]
    fn calendar_date_only_preserves_the_day_without_reinterpreting_its_zone() {
        let now = utc("2026-01-01T22:30:00Z");
        for zone in ["Africa/Cairo", "America/New_York", "invalid timezone"] {
            assert_eq!(calendar_day("2024-02-29", zone, now), day("2024-02-29"));
        }
        // The picker may display this requested day even though the actual
        // filter validator must reject the day skipped by this timezone.
        assert_eq!(
            calendar_day("2011-12-30", "Pacific/Apia", now),
            day("2011-12-30")
        );
        assert!(snapx::search_filters::normalize_datetime("2011-12-30", "Pacific/Apia").is_err());
    }

    #[test]
    fn timestamp_picker_day_uses_the_selected_timezone_and_offset() {
        let now = utc("2026-01-01T22:30:00Z");
        assert_eq!(
            calendar_day("2026-01-01T23:30:00-05:00", "Africa/Cairo", now),
            day("2026-01-02")
        );
        assert_eq!(
            calendar_day("2026-01-01T00:30:00+02:00", "America/New_York", now),
            day("2025-12-31")
        );
        assert_eq!(
            calendar_day("2024-03-01T00:30:00Z", "America/New_York", now),
            day("2024-02-29")
        );
        assert_eq!(
            calendar_day("2026-01-01T22:30:00Z", "Africa/Cairo", now),
            day("2026-01-02")
        );
    }

    #[test]
    fn blank_invalid_or_oversized_input_selects_today_without_changing_draft_validation() {
        let now = utc("2026-01-01T22:30:00Z");
        for value in [
            "".to_string(),
            "  ".into(),
            "2026-02-30".into(),
            "not a date".into(),
            "x".repeat(129),
            "é".repeat(65),
        ] {
            let original = value.clone();
            assert_eq!(calendar_day(&value, "Africa/Cairo", now), day("2026-01-02"));
            assert_eq!(value, original);
            assert!(snapx::search_filters::normalize_datetime(&value, "Africa/Cairo").is_err());
        }
    }

    #[test]
    fn invalid_timezone_uses_the_shared_default_instead_of_panicking() {
        let now = utc("2026-01-01T22:30:00Z");
        let default = snapx::search_filters::default_timezone()
            .parse::<Tz>()
            .unwrap_or(chrono_tz::UTC);
        let expected = now.with_timezone(&default).date_naive();
        for zone in ["not/a/zone".to_string(), "x".repeat(129), "é".repeat(65)] {
            assert_eq!(calendar_day("", &zone, now), expected);
            assert!(snapx::search_filters::normalize_datetime("2026-01-01", &zone).is_err());
        }
    }

    #[test]
    fn extreme_clock_values_do_not_make_picker_fallback_panic() {
        for now in [DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC] {
            for zone in ["UTC", "America/New_York", "Pacific/Kiritimati", "invalid"] {
                let _ = calendar_day("invalid", zone, now);
            }
            let _ = QuickRange::Month.bounds_at(now);
        }
    }

    #[test]
    fn picker_trims_timezone_and_timestamp_like_the_filter_draft() {
        let now = utc("2026-01-01T02:30:00Z");
        assert_eq!(
            calendar_day("", " America/New_York ", now),
            day("2025-12-31")
        );
        assert_eq!(
            calendar_day(" 2026-01-01T01:00:00+02:00 ", " America/New_York ", now),
            day("2025-12-31")
        );
    }

    #[test]
    fn long_surrounding_whitespace_does_not_replace_a_valid_calendar_day() {
        let value = format!("{}2024-02-29{}", " ".repeat(150), " ".repeat(150));
        let original = value.clone();
        assert_eq!(
            calendar_day(&value, " Africa/Cairo ", utc("2026-01-01T00:00:00Z")),
            day("2024-02-29")
        );
        assert!(
            snapx::search_filters::normalize_datetime(value.trim(), " Africa/Cairo ".trim())
                .is_ok()
        );
        assert_eq!(
            value, original,
            "picker initialization never rewrites the draft"
        );
    }
}
