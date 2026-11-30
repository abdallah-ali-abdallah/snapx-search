//! Pure formatting for the `stocks:` lane: labels, signs and chart annotations.
//!
//! Keeping this out of the GTK module means the UI's decisions are unit-tested;
//! `stock_chart.rs` only wires these strings and points into widgets.

use std::collections::HashMap;

use super::stocks::{now_secs, InstrumentKind, Market, Point, Quote, StockError, StockQuery, View};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Flat,
}

pub fn format_price(value: f64) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    let negative = value.is_sign_negative() && value != 0.0;
    let text = format!("{:.2}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), "00"));
    let mut grouped = String::new();
    for (index, character) in whole.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(character);
    }
    let grouped: String = grouped.chars().rev().collect();
    format!("{}{grouped}.{fraction}", if negative { "-" } else { "" })
}

pub fn format_percent(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "—".into();
    };
    if value.abs() < 0.005 {
        "0.00%".into()
    } else {
        format!("{value:+.2}%")
    }
}

pub fn format_change(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "—".into();
    };
    if value.abs() < 0.005 {
        "0.00".into()
    } else {
        format!("{value:+.2}")
    }
}

pub fn direction(value: Option<f64>) -> Direction {
    match value.filter(|value| value.is_finite()) {
        Some(value) if value > 0.005 => Direction::Up,
        Some(value) if value < -0.005 => Direction::Down,
        _ => Direction::Flat,
    }
}

pub fn points_direction(points: &[Point]) -> Direction {
    range_percent(points).map(|value| direction(Some(value))).unwrap_or(Direction::Flat)
}

pub fn range_percent(points: &[Point]) -> Option<f64> {
    let first = points.first()?.close;
    let last = points.last()?.close;
    if !first.is_finite() || !last.is_finite() || first <= 0.0 {
        return None;
    }
    let percent = (last / first - 1.0) * 100.0;
    percent.is_finite().then_some(percent)
}

pub fn sessions(points: &[Point], view: View, market: &Market) -> usize {
    if view == View::Day {
        return points.len();
    }
    let mut dates = std::collections::HashSet::new();
    for point in points {
        dates.insert(market.local_date(point.ts));
    }
    dates.len()
}

pub fn change_stats(
    quote: Option<&Quote>,
    day: &[Point],
    week: &[Point],
    month: &[Point],
) -> [(&'static str, String); 3] {
    let day_percent = quote
        .and_then(|quote| quote.change_percent)
        .or_else(|| range_percent(day));
    let week_percent = if week.len() >= 2 {
        range_percent(week)
    } else {
        quote.and_then(|quote| quote.week_percent)
    };
    let month_percent = if month.len() >= 2 {
        range_percent(month)
    } else {
        quote.and_then(|quote| quote.month_percent)
    };
    [
        ("1D", format_percent(day_percent)),
        ("1W", format_percent(week_percent)),
        ("1M", format_percent(month_percent)),
    ]
}

pub fn range_summary(view: View, points: &[Point], quote: Option<&Quote>, market: &Market) -> String {
    let (percent, count) = if points.len() < 2 {
        let fallback = quote.and_then(|quote| match view {
            View::Day => quote.change_percent,
            View::Week => quote.week_percent,
            View::Month => quote.month_percent,
        });
        (fallback, 0)
    } else {
        (range_percent(points), sessions(points, view, market))
    };
    if count == 0 {
        return format!("{} {}", view.label(), format_percent(percent));
    }
    let unit = if view == View::Day { "points" } else { "sessions" };
    format!("{} {} · {count} {unit}", view.label(), format_percent(percent))
}

pub fn session_label(quote: Option<&Quote>, now: i64, market: &Market) -> String {
    let Some(quote) = quote else {
        return "Waiting for quote".into();
    };
    let Some(market_time) = quote.market_time else {
        return "Delayed".into();
    };
    let Some(date) = market.local_datetime(market_time) else {
        return "Delayed".into();
    };
    let today = market.local_datetime(now).map(|date| date.date_naive());
    let prefix = if today == Some(date.date_naive()) { "Today" } else { "Last session" };
    format!("{} · {}", prefix, date.format("%a %-d %b"))
}

pub fn quote_time(quote: Option<&Quote>, market: &Market) -> String {
    let Some(quote) = quote else {
        return String::new();
    };
    let Some(market_time) = quote.market_time else {
        return String::new();
    };
    market.local_time_label(market_time)
}

pub fn source_line(quote: Option<&Quote>, market: &Market) -> String {
    let Some(quote) = quote else {
        return "No quote yet".into();
    };
    let mut line = format!(
        "{} · {} · {}",
        quote.source.label(),
        market.name,
        quote.delay_label()
    );
    let time = quote_time(Some(quote), market);
    if !time.is_empty() {
        line.push_str(&format!(" · data as of {time}"));
    }
    line
}

/// Indices are measured in points, commodities in USD per troy ounce, and
/// stocks in their provider currency.
pub fn price_unit(query: &StockQuery, quote: Option<&Quote>) -> String {
    let kind = quote.map(|quote| quote.kind).unwrap_or(query.instrument.kind);
    match kind {
        InstrumentKind::Index => "pts".into(),
        InstrumentKind::Commodity => "USD/oz".into(),
        InstrumentKind::Stock | InstrumentKind::Etf => quote
            .map(|quote| quote.currency.as_str())
            .filter(|currency| !currency.trim().is_empty())
            .unwrap_or(query.instrument.venue().currency)
            .to_string(),
    }
}

/// One troy ounce is 31.1034768 grams.
pub const TROY_OUNCE_GRAMS: f64 = 31.103_476_8;

/// The price of one gram of the metal in the four currencies the launcher shows.
/// Rates are units per USD from the existing ExchangeRate-API cache.
pub fn gram_prices(
    quote: Option<&Quote>,
    rates: Option<&HashMap<String, f64>>,
) -> [(&'static str, String); 4] {
    let usd_per_gram = quote
        .map(|quote| quote.price / TROY_OUNCE_GRAMS)
        .filter(|price| price.is_finite() && *price > 0.0);
    let convert = |code: &str| -> String {
        if code == "USD" {
            return usd_per_gram.map(format_price).unwrap_or_else(|| "—".into());
        }
        let Some(usd_per_gram) = usd_per_gram else {
            return "—".into();
        };
        rates
            .and_then(|rates| rates.get(code).copied())
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .map(|rate| format_price(usd_per_gram * rate))
            .unwrap_or_else(|| "—".into())
    };
    [
        ("USD", convert("USD")),
        ("EUR", convert("EUR")),
        ("EGP", convert("EGP")),
        ("CNY", convert("CNY")),
    ]
}

pub fn row_title(query: &StockQuery, quote: Option<&Quote>) -> String {
    match quote {
        Some(quote) => {
            let name = if quote.name.trim().is_empty() { query.instrument.name.as_str() } else { quote.name.as_str() };
            format!("{name} · {} {}", format_price(quote.price), price_unit(query, Some(quote)))
        }
        None => query.instrument.name.clone(),
    }
}

pub fn row_subtitle(quote: Option<&Quote>, refreshing: bool, failed: bool) -> String {
    let Some(quote) = quote else {
        return if refreshing { "Fetching quote…".into() } else { "Quote unavailable · Check connection".into() };
    };
    if refreshing {
        return format!("{} · updating…", format_percent(quote.change_percent));
    }
    let mut text = format!("{} · {} · Enter copies", format_percent(quote.change_percent), quote.delay_label());
    if failed {
        text.push_str(" · refresh failed");
    }
    text
}

pub fn copy_text(query: &StockQuery, quote: Option<&Quote>) -> String {
    let Some(quote) = quote else {
        return query.instrument.name.clone();
    };
    let name = if quote.name.trim().is_empty() { query.instrument.name.as_str() } else { quote.name.as_str() };
    format!(
        "{name} · {} {} · {}",
        format_price(quote.price),
        price_unit(query, Some(quote)),
        format_percent(quote.change_percent)
    )
}

pub fn error_text(error: &StockError) -> (String, String) {
    let symbol = match error {
        StockError::Empty => String::new(),
        StockError::InvalidSymbol(symbol) | StockError::TooLong(symbol) => symbol.clone(),
    };
    let title = if symbol.is_empty() {
        "Enter a stock symbol".to_string()
    } else {
        format!("Unknown symbol \"{symbol}\"")
    };
    let subtitle =
        "Try NASDAQ:AAPL, EGX:COMI, TSE:7203, EGX30, SPX, or st: gold".to_string();
    (title, subtitle)
}

pub fn chart_labels(points: &[Point], view: View, market: &Market) -> (String, String) {
    let label = |ts: i64| -> String {
        market
            .local_datetime(ts)
            .map(|date| match view {
                View::Day => date.format("%H:%M").to_string(),
                View::Week | View::Month => date.format("%-d %b").to_string(),
            })
            .unwrap_or_default()
    };
    match (points.first(), points.last()) {
        (Some(first), Some(last)) => (label(first.ts), label(last.ts)),
        _ => (String::new(), String::new()),
    }
}

/// A stable "now" for tests and the UI.
pub fn current_time() -> i64 {
    now_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick::stocks::{Instrument, InstrumentKind, Market, Point, Quote, Source, StockError, StockQuery, View};

    fn market() -> &'static Market {
        Market::get("EGX").unwrap()
    }

    fn query() -> StockQuery {
        StockQuery {
            instrument: Instrument {
                id: "EGX:EGX70EWI".into(),
                yahoo: Some("^EGX70EWI.CA".into()),
                name: "EGX 70 EWI".into(),
                kind: InstrumentKind::Index,
                market: "EGX",
            },
            view: View::Day,
        }
    }

    fn quote() -> Quote {
        Quote {
            symbol: "EGX:EGX70EWI".into(),
            name: "EGX 70 EWI Index".into(),
            price: 18527.4,
            change_percent: Some(0.4347),
            week_percent: Some(7.65),
            month_percent: Some(3.31),
            open: None,
            high: None,
            low: None,
            volume: None,
            currency: "EGP".into(),
            kind: InstrumentKind::Index,
            delay_seconds: Some(900),
            market_time: Some(1_794_470_400),
            source: Source::TradingView,
            fetched: 1_794_486_302,
        }
    }

    fn points(values: &[f64]) -> Vec<Point> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| Point {
                ts: 1_794_470_400 + index as i64 * 900,
                close: *value,
            })
            .collect()
    }

    #[test]
    fn prices_get_thousands_separators_and_two_decimals() {
        assert_eq!(format_price(52_023.4), "52,023.40");
        assert_eq!(format_price(6_267.709), "6,267.71");
        assert_eq!(format_price(128.75), "128.75");
        assert_eq!(format_price(-1_234.5), "-1,234.50");
        assert_eq!(format_price(0.0), "0.00");
        assert_eq!(format_price(f64::NAN), "—");
    }

    #[test]
    fn percentages_show_direction_and_missing_values() {
        assert_eq!(format_percent(Some(0.4347)), "+0.43%");
        assert_eq!(format_percent(Some(-1.219)), "-1.22%");
        assert_eq!(format_percent(Some(0.0)), "0.00%");
        assert_eq!(format_percent(None), "—");
        assert_eq!(format_change(Some(79.4)), "+79.40");
        assert_eq!(format_change(Some(-5.2)), "-5.20");
    }

    #[test]
    fn directions_are_flat_near_zero() {
        assert_eq!(direction(Some(1.0)), Direction::Up);
        assert_eq!(direction(Some(-1.0)), Direction::Down);
        assert_eq!(direction(Some(0.001)), Direction::Flat);
        assert_eq!(direction(None), Direction::Flat);
        assert_eq!(points_direction(&points(&[100.0, 101.0])), Direction::Up);
        assert_eq!(points_direction(&points(&[101.0, 100.0])), Direction::Down);
    }

    #[test]
    fn range_percent_uses_first_and_last_close() {
        assert!((range_percent(&points(&[100.0, 110.0])).unwrap() - 10.0).abs() < 1e-9);
        assert!(range_percent(&[]).is_none());
        assert!(range_percent(&points(&[0.0, 10.0])).is_none());
    }

    #[test]
    fn range_summary_uses_sessions_for_week_and_month() {
        let series = points(&[100.0, 105.0, 110.0]);
        let summary = range_summary(View::Week, &series, Some(&quote()), market());
        assert!(summary.contains("1W"), "{summary}");
        assert!(summary.contains("+10.00%"), "{summary}");
        assert!(summary.contains("1 sessions"), "{summary}");
        let fallback = range_summary(View::Month, &[], Some(&quote()), market());
        assert_eq!(fallback, "1M +3.31%");
        let one = points(&[100.0]);
        assert_eq!(range_summary(View::Month, &one, Some(&quote()), market()), "1M +3.31%");
    }

    #[test]
    fn session_label_distinguishes_today_from_the_last_session() {
        let quote = quote();
        assert!(session_label(Some(&quote), 1_794_486_302, market()).starts_with("Today"));
        assert!(session_label(Some(&quote), 1_794_600_000, market()).starts_with("Last session"));
        assert_eq!(session_label(None, 0, market()), "Waiting for quote");
    }

    #[test]
    fn source_line_names_the_provider_and_delay() {
        let line = source_line(Some(&quote()), market());
        assert!(line.contains("TradingView"), "{line}");
        assert!(line.contains("15-min delayed"), "{line}");
        assert!(line.contains("EET"), "{line}");
        assert_eq!(source_line(None, market()), "No quote yet");
    }

    #[test]
    fn row_and_copy_text_are_stable() {
        let query = query();
        let quote = quote();
        assert_eq!(row_title(&query, Some(&quote)), "EGX 70 EWI Index · 18,527.40 pts");
        assert!(row_subtitle(Some(&quote), false, false).contains("+0.43%"));
        assert!(row_subtitle(None, true, false).contains("Fetching"));
        assert!(row_subtitle(None, false, false).contains("unavailable"));
        assert!(copy_text(&query, Some(&quote)).contains("18,527.40 pts"));
        assert!(!copy_text(&query, Some(&quote)).contains("EGP"));
        assert_eq!(copy_text(&query, None), "EGX 70 EWI");
    }

    #[test]
    fn errors_name_the_symbol_and_examples() {
        let (title, subtitle) = error_text(&StockError::InvalidSymbol("NOPE".into()));
        assert!(title.contains("NOPE"), "{title}");
        assert!(subtitle.contains("EGX30"), "{subtitle}");
    }

    fn commodity_query(id: &str, name: &str) -> StockQuery {
        StockQuery {
            instrument: Instrument {
                id: id.into(),
                yahoo: Some(if id == "TVC:GOLD" { "GC=F".into() } else { "SI=F".into() }),
                name: name.into(),
                kind: InstrumentKind::Commodity,
                market: "TVC",
            },
            view: View::Day,
        }
    }

    fn stock_query() -> StockQuery {
        StockQuery {
            instrument: Instrument {
                id: "EGX:COMI".into(),
                yahoo: Some("COMI.CA".into()),
                name: "Commercial International Bank".into(),
                kind: InstrumentKind::Stock,
                market: "EGX",
            },
            view: View::Day,
        }
    }

    #[test]
    fn commodities_use_usd_per_ounce_and_show_gram_prices() {
        let gold = commodity_query("TVC:GOLD", "Gold");
        let mut quote = quote();
        quote.name = "Gold".into();
        quote.price = 3_110.347_68;
        quote.currency = "USD".into();
        quote.kind = InstrumentKind::Commodity;
        assert_eq!(price_unit(&gold, Some(&quote)), "USD/oz");
        assert!(row_title(&gold, Some(&quote)).contains("USD/oz"));
        let rates = HashMap::from([("EUR".into(), 0.9), ("EGP".into(), 50.0), ("CNY".into(), 7.0)]);
        let grams = gram_prices(Some(&quote), Some(&rates));
        assert_eq!(grams[0], ("USD", "100.00".into()));
        assert_eq!(grams[1], ("EUR", "90.00".into()));
        assert_eq!(grams[2], ("EGP", "5,000.00".into()));
        assert_eq!(grams[3], ("CNY", "700.00".into()));
        assert_eq!(gram_prices(Some(&quote), None)[1], ("EUR", "—".into()));
        assert_eq!(gram_prices(None, Some(&rates))[0], ("USD", "—".into()));
    }

    #[test]
    fn indices_report_points_while_stocks_report_currency() {
        let index = query();
        assert!(row_title(&index, Some(&quote())).contains("pts"));
        assert!(copy_text(&index, Some(&quote())).contains("pts"));
        assert!(!copy_text(&index, Some(&quote())).contains("EGP"));

        let stock = stock_query();
        let mut stock_quote = quote();
        stock_quote.symbol = "EGX:COMI".into();
        stock_quote.name = "Commercial International Bank".into();
        stock_quote.currency = "EGP".into();
        stock_quote.kind = InstrumentKind::Stock;
        assert!(row_title(&stock, Some(&stock_quote)).contains("EGP"));
        assert!(copy_text(&stock, Some(&stock_quote)).contains("EGP"));
    }

    #[test]
    fn change_stats_prefer_series_and_fall_back_to_provider_values() {
        let quote = quote();
        let day = points(&[130.0, 128.0]);
        let week = points(&[120.0, 130.0]);
        let month = points(&[100.0, 125.0]);
        let stats = change_stats(Some(&quote), &day, &week, &month);
        assert_eq!(stats[0], ("1D", "+0.43%".into()), "provider day change wins");
        assert_eq!(stats[1], ("1W", "+8.33%".into()));
        assert_eq!(stats[2], ("1M", "+25.00%".into()));

        let empty = change_stats(Some(&quote), &[], &[], &[]);
        assert_eq!(empty[0], ("1D", "+0.43%".into()));
        assert_eq!(empty[1], ("1W", "+7.65%".into()));
        assert_eq!(empty[2], ("1M", "+3.31%".into()));
        assert_eq!(change_stats(None, &[], &[], &[])[0], ("1D", "—".into()));
    }

    #[test]
    fn chart_labels_use_time_for_day_and_date_for_longer_views() {
        let points = points(&[100.0, 101.0]);
        let (first, last) = chart_labels(&points, View::Day, market());
        assert_eq!(first, "10:00");
        assert_eq!(last, "10:15");
        let (first, last) = chart_labels(&points, View::Month, market());
        assert_eq!(first, last, "the fixture is one day");
        assert!(first.contains("Nov"), "{first}");
    }
}