//! Yahoo Finance's chart endpoint, used when TradingView has no answer.

use std::io::Read;

use serde_json::Value;

use super::{MAX_BODY, USER_AGENT, YAHOO_TIMEOUT};
use crate::quick::stocks::cache::{Point, Quote, Series, Source};
use crate::quick::stocks::instrument::{Instrument, InstrumentKind};
use crate::quick::stocks::query::View;

const YAHOO_URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";

pub(super) fn yahoo_quote(instrument: &Instrument, now: i64) -> Option<Quote> {
    let symbol = instrument.yahoo.as_ref()?;
    let root = fetch_json(&format!("{YAHOO_URL}{}?range=1d&interval=1d", yahoo_encode(symbol))).ok()?;
    parse_yahoo_quote(&root, instrument, now)
}

pub(crate) fn parse_yahoo_quote(root: &Value, instrument: &Instrument, now: i64) -> Option<Quote> {
    let result = root.pointer("/chart/result/0")?;
    let meta = result.get("meta")?;
    let price = meta.get("regularMarketPrice").and_then(Value::as_f64)?;
    if !price.is_finite() || price <= 0.0 {
        return None;
    }
    let previous = meta
        .get("chartPreviousClose")
        .and_then(Value::as_f64)
        .or_else(|| meta.get("previousClose").and_then(Value::as_f64))
        .filter(|previous| previous.is_finite() && *previous > 0.0);
    let change_percent = previous.map(|previous| (price / previous - 1.0) * 100.0);
    let market_time = meta.get("regularMarketTime").and_then(Value::as_i64);
    // Yahoo's EGX stock records can be years old even when the chart endpoint has
    // newer bars. Never let one replace a fresh synthetic or TradingView quote.
    if matches!(instrument.kind, InstrumentKind::Stock | InstrumentKind::Etf)
        && market_time.is_some_and(|time| now.saturating_sub(time) > 7 * 24 * 60 * 60)
    {
        return None;
    }
    let name = meta
        .get("longName")
        .and_then(Value::as_str)
        .or_else(|| meta.get("shortName").and_then(Value::as_str))
        .unwrap_or(&instrument.name)
        .to_string();
    let currency = match instrument.kind {
        InstrumentKind::Index => "pts".to_string(),
        InstrumentKind::Commodity => meta
            .get("currency")
            .and_then(Value::as_str)
            .filter(|currency| !currency.trim().is_empty())
            .unwrap_or("USD")
            .to_string(),
        InstrumentKind::Stock | InstrumentKind::Etf => meta
            .get("currency")
            .and_then(Value::as_str)
            .filter(|currency| !currency.trim().is_empty())
            .unwrap_or(instrument.venue().currency)
            .to_string(),
    };
    Some(Quote {
        symbol: instrument.id.clone(),
        name,
        price,
        change_percent,
        week_percent: None,
        month_percent: None,
        open: None,
        high: None,
        low: None,
        volume: None,
        currency,
        kind: instrument.kind,
        delay_seconds: None,
        market_time,
        source: Source::Yahoo,
        fetched: now,
    })
}

pub(super) fn yahoo_series(instrument: &Instrument, view: View) -> Result<Series, String> {
    let symbol = instrument.yahoo.as_ref().ok_or_else(|| "no Yahoo symbol".to_string())?;
    let (range, interval) = match view {
        View::Day => ("1d", "15m"),
        View::Week => ("5d", "60m"),
        View::Month => ("1mo", "1d"),
    };
    let root = fetch_json(&format!(
        "{YAHOO_URL}{}?range={range}&interval={interval}",
        yahoo_encode(symbol)
    ))?;
    parse_yahoo_series(&root, instrument, view)
}

pub(crate) fn parse_yahoo_series(root: &Value, instrument: &Instrument, view: View) -> Result<Series, String> {
    let result = root
        .pointer("/chart/result/0")
        .ok_or_else(|| "Yahoo JSON has no result".to_string())?;
    let timestamps = result
        .get("timestamp")
        .and_then(Value::as_array)
        .ok_or_else(|| "Yahoo JSON has no timestamps".to_string())?;
    let closes = result
        .pointer("/indicators/quote/0/close")
        .and_then(Value::as_array)
        .ok_or_else(|| "Yahoo JSON has no closes".to_string())?;
    let mut points = Vec::new();
    for (timestamp, close) in timestamps.iter().zip(closes) {
        let (Some(ts), Some(close)) = (timestamp.as_i64(), close.as_f64()) else {
            continue;
        };
        if ts > 0 && close.is_finite() {
            points.push(Point { ts, close });
        }
    }
    points.sort_by_key(|point| point.ts);
    let points = dedupe_points(points);
    if points.is_empty() {
        return Err("Yahoo returned no history".into());
    }
    Ok(Series { symbol: instrument.id.clone(), view, points })
}

fn yahoo_encode(symbol: &str) -> String {
    symbol.replace('^', "%5E")
}

fn fetch_json(url: &str) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(YAHOO_TIMEOUT)
        .user_agent(USER_AGENT)
        .build();
    let response = agent.get(url).call().map_err(|error| format!("Yahoo: {error}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Yahoo body: {error}"))?;
    if bytes.len() as u64 > MAX_BODY {
        return Err("Yahoo response is too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("Yahoo JSON: {error}"))
}

fn dedupe_points(points: Vec<Point>) -> Vec<Point> {
    let mut by_time = std::collections::HashMap::new();
    for point in points {
        by_time.insert(point.ts, point);
    }
    let mut points: Vec<Point> = by_time.into_values().collect();
    points.sort_by_key(|point| point.ts);
    points
}
