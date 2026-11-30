//! Explicit, offline calendar arithmetic for the quick launcher.
use chrono::{Datelike, Days, Local, Months, NaiveDate};

/// Evaluate date arithmetic, differences, or `date week <date>`. Month and
/// year arithmetic clamps the day to the final day of the destination month.
/// Dates are ISO 8601 calendar dates, or today/tomorrow/yesterday in the local timezone.
/// `date in N days` and `date N weeks ago` use whole calendar days.
pub fn evaluate(query: &str, today: NaiveDate) -> Option<String> {
    let words: Vec<_> = query.split_whitespace().collect();
    if words.first()?.to_ascii_lowercase() != "date" { return None; }
    let parse_date = |word: &str| {
        if word.eq_ignore_ascii_case("today") { Some(today) }
        else if word.eq_ignore_ascii_case("tomorrow") { today.checked_add_days(Days::new(1)) }
        else if word.eq_ignore_ascii_case("yesterday") { today.checked_sub_days(Days::new(1)) }
        else { NaiveDate::parse_from_str(word, "%Y-%m-%d").ok() }
    };
    if let [_, value] = words.as_slice() {
        if ["today", "tomorrow", "yesterday"].iter().any(|name| value.eq_ignore_ascii_case(name)) {
            return Some(parse_date(value)?.format("%Y-%m-%d").to_string());
        }
    }
    let relative_days = |amount: &str, unit: &str| -> Option<Days> {
        if amount.is_empty() || !amount.bytes().all(|b| b.is_ascii_digit()) { return None; }
        let count: u64 = amount.parse().ok()?;
        let count = match unit.to_ascii_lowercase().as_str() {
            "day" | "days" => count,
            "week" | "weeks" => count.checked_mul(7)?,
            _ => return None,
        };
        Some(Days::new(count))
    };
    if let [_, prefix, amount, unit] = words.as_slice() {
        if prefix.eq_ignore_ascii_case("in") {
            return Some(today.checked_add_days(relative_days(amount, unit)?)?.format("%Y-%m-%d").to_string());
        }
    }
    if let [_, amount, unit, suffix] = words.as_slice() {
        if suffix.eq_ignore_ascii_case("ago") {
            return Some(today.checked_sub_days(relative_days(amount, unit)?)?.format("%Y-%m-%d").to_string());
        }
    }
    if let [_, command, value] = words.as_slice() {
        if command.eq_ignore_ascii_case("week") {
            let week = parse_date(value)?.iso_week();
            return Some(format!("{:04}-W{:02}", week.year(), week.week()));
        }
    }
    let first = parse_date(words.get(1)?)?;
    match words.as_slice() {
        [_, _, "-", second] => {
            let second = parse_date(second)?;
            let days = first.signed_duration_since(second).num_days();
            Some(format!("{days} {}", if days == 1 || days == -1 { "day" } else { "days" }))
        }
        [_, _, op @ ("+" | "-"), amount, unit] => {
            let amount = amount.parse::<u64>().ok()?;
            let unit = unit.to_ascii_lowercase();
            let result = match unit.as_str() {
                "day" | "days" | "week" | "weeks" => {
                    let days = if unit.starts_with("week") { amount.checked_mul(7)? } else { amount };
                    if *op == "+" { first.checked_add_days(Days::new(days)) } else { first.checked_sub_days(Days::new(days)) }
                }
                "month" | "months" | "year" | "years" => {
                    let months = if unit.starts_with("year") { amount.checked_mul(12)? } else { amount };
                    let months = Months::new(u32::try_from(months).ok()?);
                    if *op == "+" { first.checked_add_months(months) } else { first.checked_sub_months(months) }
                }
                _ => None,
            }?;
            Some(result.format("%Y-%m-%d").to_string())
        }
        _ => None,
    }
}

pub fn evaluate_local(query: &str) -> Option<String> {
    evaluate(query, Local::now().date_naive())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calculates_calendar_dates_and_signed_differences() {
        let today = NaiveDate::from_ymd_opt(2024, 2, 28).unwrap();
        assert_eq!(evaluate("date today + 2 days", today).as_deref(), Some("2024-03-01"));
        assert_eq!(evaluate("date 2025-01-01 - 1 day", today).as_deref(), Some("2024-12-31"));
        assert_eq!(evaluate("date 2024-02-28 - 2024-03-01", today).as_deref(), Some("-2 days"));
        assert_eq!(evaluate("date 2024-03-01 - 2024-02-29", today).as_deref(), Some("1 day"));
    }
    #[test]
    fn calendar_units_clamp_end_of_month_and_week_uses_iso_year() {
        let today = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        for (query, expected) in [
            ("date 2024-01-31 + 1 month", "2024-02-29"),
            ("date 2025-03-31 - 1 month", "2025-02-28"),
            ("date 2024-02-29 + 1 year", "2025-02-28"),
            ("date 2024-02-29 - 4 years", "2020-02-29"),
            ("date 2024-12-30 + 1 week", "2025-01-06"),
            ("date week 2024-12-30", "2025-W01"),
        ] { assert_eq!(evaluate(query, today).as_deref(), Some(expected), "{query}"); }
        assert!(evaluate("date today + 18446744073709551615 years", today).is_none());
        assert!(evaluate("date today + 18446744073709551615 weeks", today).is_none());
    }

    #[test]
    fn explicit_relative_phrases_follow_calendar_days() {
        let today = NaiveDate::from_ymd_opt(2024, 2, 28).unwrap();
        for (query, expected) in [
            ("date today", "2024-02-28"), ("DATE Tomorrow", "2024-02-29"),
            ("date yesterday", "2024-02-27"), ("date in 2 days", "2024-03-01"),
            ("date 1 week ago", "2024-02-21"), ("date in 2 weeks", "2024-03-13"),
            ("date tomorrow + 1 day", "2024-03-01"),
        ] { assert_eq!(evaluate(query, today).as_deref(), Some(expected), "{query}"); }
        for query in ["today", "tomorrow", "in 2 days", "2 days ago", "date in -1 day", "date in +1 day", "date in 1 month", "date 1 week ago extra", "date in 18446744073709551615 weeks"] {
            assert!(evaluate(query, today).is_none(), "{query}");
        }
        assert!(evaluate("date tomorrow", NaiveDate::MAX).is_none());
        assert!(evaluate("date yesterday", NaiveDate::MIN).is_none());
    }

    #[test]
    fn rejects_invalid_ambiguous_and_overflowing_inputs() {
        let today = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        for query in ["2024-01-01 + 2 days", "date 2023-02-29 + 1 day", "date today + -1 day", "date today + 18446744073709551615 days", "date today + 1 fortnight", "date today + 1 day extra"] {
            assert!(evaluate(query, today).is_none(), "{query}");
        }
    }
}
