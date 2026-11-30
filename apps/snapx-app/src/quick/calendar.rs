//! Offline Monday-first month calendars.
use chrono::{Datelike, Local, NaiveDate};

pub struct Calendar {
    pub title: String,
    pub grid: String,
}

/// Accept `calendar` or `calendar YYYY-MM`; the default month is local.
pub fn render(query: &str, today: NaiveDate) -> Option<Calendar> {
    let words: Vec<_> = query.split_whitespace().collect();
    let date = match words.as_slice() {
        [command] if command.eq_ignore_ascii_case("calendar") => today,
        [command, month] if command.eq_ignore_ascii_case("calendar") => {
            let bytes = month.as_bytes();
            if bytes.len() != 7 || bytes[4] != b'-' || !bytes.iter().enumerate().all(|(i, b)| i == 4 || b.is_ascii_digit()) { return None; }
            NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").ok()?
        }
        _ => return None,
    };
    let first = date.with_day(1)?;
    let title = first.format("%B %Y").to_string();
    let days = (28..=31).rev().find(|day| first.with_day(*day).is_some())?;
    let offset = first.weekday().num_days_from_monday() as usize;
    let mut grid = format!("{title}\nMo Tu We Th Fr Sa Su\n");
    grid.push_str(&"   ".repeat(offset));
    for day in 1..=days {
        grid.push_str(&format!("{day:>2}"));
        if (offset + day as usize) % 7 == 0 { grid.push('\n'); }
        else if day != days { grid.push(' '); }
    }
    if grid.ends_with('\n') { grid.pop(); }
    Some(Calendar { title, grid })
}

pub fn render_local(query: &str) -> Option<Calendar> {
    render(query, Local::now().date_naive())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_leap_and_week_boundaries() {
        let today = NaiveDate::from_ymd_opt(2024, 2, 15).unwrap();
        assert_eq!(render("calendar", today).unwrap().grid, "February 2024\nMo Tu We Th Fr Sa Su\n          1  2  3  4\n 5  6  7  8  9 10 11\n12 13 14 15 16 17 18\n19 20 21 22 23 24 25\n26 27 28 29");
        assert_eq!(render("calendar 2026-11", today).unwrap().grid, "November 2026\nMo Tu We Th Fr Sa Su\n                   1\n 2  3  4  5  6  7  8\n 9 10 11 12 13 14 15\n16 17 18 19 20 21 22\n23 24 25 26 27 28 29\n30");
        assert!(!render("calendar 2025-02", today).unwrap().grid.contains("29"));
    }
    #[test]
    fn rejects_invalid_months_and_extra_arguments() {
        let today = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        for query in ["calendar 2024-13", "calendar 2024-2", "calendar 2024-02 extra", "calendars", "calendar 2024-00"] {
            assert!(render(query, today).is_none(), "{query}");
        }
    }
}
