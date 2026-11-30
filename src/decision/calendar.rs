//! Deterministic product calendar policy shared by the rules and router paths.
//!
//! Wall dates resolve through the supplied IANA timezone; rolling days use UTC
//! elapsed time. This is not Duckling: every supported period is listed in the
//! lexicon and computed here.

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};

pub fn bounds(context: &Value, kind: &str) -> Result<Value> {
    let now = context["reference_now"]
        .as_str()
        .ok_or_else(|| anyhow!("reference_now required"))?;
    let zone: Tz = context["timezone"]
        .as_str()
        .ok_or_else(|| anyhow!("timezone required"))?
        .parse()
        .map_err(|_| anyhow!("invalid timezone"))?;
    let instant = DateTime::parse_from_rfc3339(now)
        .map_err(|_| anyhow!("reference_now must be RFC3339"))?
        .with_timezone(&Utc);
    if kind == "rolling_7_days" {
        return Ok(json!({
            "from": (instant - ChronoDuration::days(7)).to_rfc3339_opts(SecondsFormat::AutoSi, true),
            "before": instant.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        }));
    }
    let date = instant.with_timezone(&zone).date_naive();
    let normalize = |day: NaiveDate| {
        crate::search_filters::normalize_datetime(&day.to_string(), &zone.to_string())
            .map_err(anyhow::Error::msg)
    };
    let (start, end) = match kind {
        "today" => (date, None),
        "yesterday" => (
            date.pred_opt().ok_or_else(|| anyhow!("date underflow"))?,
            Some(date),
        ),
        "previous_calendar_week" => {
            let week_start = context
                .get("week_start")
                .or_else(|| context.get("weekstart"))
                .ok_or_else(|| anyhow!("week_start required"))?;
            let offset = if let Some(n) = week_start.as_u64() {
                n
            } else {
                match week_start.as_str().unwrap_or("").to_lowercase().as_str() {
                    "monday" => 0,
                    "tuesday" => 1,
                    "wednesday" => 2,
                    "thursday" => 3,
                    "friday" => 4,
                    "saturday" => 5,
                    "sunday" => 6,
                    _ => bail!("invalid week_start"),
                }
            };
            if offset > 6 {
                bail!("invalid week_start");
            }
            let shift = (date.weekday().num_days_from_monday() as i64 - offset as i64).rem_euclid(7);
            let end = date - ChronoDuration::days(shift);
            (end - ChronoDuration::days(7), Some(end))
        }
        "previous_calendar_month" => {
            let end = date.with_day(1).ok_or_else(|| anyhow!("invalid month"))?;
            (
                end.pred_opt()
                    .and_then(|day| day.with_day(1))
                    .ok_or_else(|| anyhow!("date underflow"))?,
                Some(end),
            )
        }
        "previous_calendar_year" => {
            let end = NaiveDate::from_ymd_opt(date.year(), 1, 1)
                .ok_or_else(|| anyhow!("invalid year"))?;
            (
                NaiveDate::from_ymd_opt(date.year() - 1, 1, 1)
                    .ok_or_else(|| anyhow!("date underflow"))?,
                Some(end),
            )
        }
        _ => bail!("unsupported calendar period"),
    };
    Ok(json!({
        "from": normalize(start)?,
        "before": match end {
            Some(day) => normalize(day)?,
            None => instant.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context(now: &str, zone: &str) -> Value {
        json!({"reference_now": now, "timezone": zone, "week_start": "monday"})
    }

    #[test]
    fn rolling_days_use_utc_elapsed_time() {
        let bounds = bounds(&context("2026-11-22T12:00:00Z", "Africa/Cairo"), "rolling_7_days").unwrap();
        assert_eq!(bounds["from"], "2026-11-15T12:00:00Z");
        assert_eq!(bounds["before"], "2026-11-22T12:00:00Z");
    }

    #[test]
    fn previous_week_uses_the_configured_first_day() {
        let bounds = bounds(&context("2026-11-22T12:00:00Z", "UTC"), "previous_calendar_week").unwrap();
        assert_eq!(bounds["from"], "2026-11-09T00:00:00Z");
        assert_eq!(bounds["before"], "2026-11-16T00:00:00Z");
    }

    #[test]
    fn month_and_year_are_calendar_ranges() {
        let month = bounds(&context("2026-11-22T12:00:00Z", "UTC"), "previous_calendar_month").unwrap();
        assert_eq!(month["from"], "2026-10-01T00:00:00Z");
        assert_eq!(month["before"], "2026-11-01T00:00:00Z");
        let year = bounds(&context("2026-11-22T12:00:00Z", "UTC"), "previous_calendar_year").unwrap();
        assert_eq!(year["from"], "2025-01-01T00:00:00Z");
        assert_eq!(year["before"], "2026-01-01T00:00:00Z");
    }

    #[test]
    fn today_and_yesterday_use_the_local_calendar() {
        let today = bounds(&context("2026-11-22T23:30:00-05:00", "Africa/Cairo"), "today").unwrap();
        assert_eq!(today["from"], "2026-11-22T22:00:00Z");
        let yesterday = bounds(&context("2026-11-22T23:30:00-05:00", "Africa/Cairo"), "yesterday").unwrap();
        assert_eq!(yesterday["from"], "2026-11-21T22:00:00Z");
        assert_eq!(yesterday["before"], "2026-11-22T22:00:00Z");
    }
}
