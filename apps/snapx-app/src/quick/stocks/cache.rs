//! Quotes, saved history and the on-disk cache.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use chrono::{Duration as ChronoDuration, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use super::instrument::{catalog, instrument_for_id, migrate_legacy_id, Instrument, InstrumentKind};
use super::market::{Market, MARKETS};
use super::query::View;
use crate::paths;

/// How many daily points are kept per instrument.
pub const DAILY_LIMIT: usize = 90;
/// How many intraday points are kept per instrument.
pub const INTRADAY_LIMIT: usize = 500;
/// How many instruments are kept before the least recently seen are evicted.
pub const INSTRUMENT_LIMIT: usize = 128;
const MAX_BODY: u64 = 4 * 1024 * 1024;
const CACHE_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    TradingView,
    Yahoo,
    History,
}

impl Default for Source {
    fn default() -> Self {
        Self::TradingView
    }
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::TradingView => "TradingView",
            Self::Yahoo => "Yahoo Finance",
            Self::History => "Saved history",
        }
    }

    pub fn delay_label(self) -> &'static str {
        match self {
            Self::TradingView => "15-min delayed",
            Self::Yahoo => "Delayed",
            Self::History => "delayed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub symbol: String,
    pub name: String,
    pub price: f64,
    #[serde(default)]
    pub change_percent: Option<f64>,
    #[serde(default)]
    pub week_percent: Option<f64>,
    #[serde(default)]
    pub month_percent: Option<f64>,
    #[serde(default)]
    pub open: Option<f64>,
    #[serde(default)]
    pub high: Option<f64>,
    #[serde(default)]
    pub low: Option<f64>,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub kind: InstrumentKind,
    /// Provider update cadence in seconds; `Some(0)` means streaming.
    #[serde(default)]
    pub delay_seconds: Option<u32>,
    #[serde(default)]
    pub market_time: Option<i64>,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub fetched: i64,
}

impl Quote {
    pub fn delay_label(&self) -> String {
        match self.delay_seconds {
            Some(0) => "live".into(),
            Some(seconds) if seconds >= 60 => format!("{}-min delayed", seconds / 60),
            Some(seconds) => format!("{seconds}-sec delayed"),
            None => self.source.delay_label().into(),
        }
    }

    /// How long this quote stays useful while its market is open. Delayed feeds
    /// cannot change faster than their cadence, so polling every minute is wasted.
    pub fn refresh_age(&self) -> i64 {
        if self.source == Source::History {
            return super::state::LIVE_QUOTE_AGE;
        }
        let delay = i64::from(self.delay_seconds.unwrap_or(0));
        (delay + 60).max(super::state::LIVE_QUOTE_AGE)
    }
    pub fn day_change_absolute(&self) -> Option<f64> {
        let percent = self.change_percent?;
        let previous = self.price / (1.0 + percent / 100.0);
        if !previous.is_finite() || previous <= 0.0 {
            return None;
        }
        let delta = self.price - previous;
        delta.is_finite().then_some(delta)
    }

    pub fn is_live(&self, now: i64) -> bool {
        let market = instrument_for_id(&self.symbol)
            .map(|instrument| instrument.venue())
            .unwrap_or(&MARKETS[0]);
        let tolerance = 20 * 60 + i64::from(self.delay_seconds.unwrap_or(0));
        super::market::market_live(market, self.market_time, now, tolerance)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub ts: i64,
    pub close: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub symbol: String,
    pub view: View,
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyPoint {
    pub date: String,
    pub ts: i64,
    pub close: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tv: String,
    #[serde(default)]
    pub market: String,
    #[serde(default)]
    pub kind: InstrumentKind,
    #[serde(default)]
    pub last_seen: i64,
    #[serde(default)]
    pub daily: Vec<DailyPoint>,
    #[serde(default)]
    pub intraday_date: String,
    #[serde(default)]
    pub intraday: Vec<Point>,
    #[serde(default)]
    pub weekly: Vec<Point>,
    #[serde(default)]
    pub backfilled: HashMap<String, String>,
}

impl HistoryEntry {
    fn venue(&self) -> &'static Market {
        Market::get(&self.market).unwrap_or(&MARKETS[0])
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub instruments: HashMap<String, HistoryEntry>,
}

impl History {
    pub fn series(&self, symbol: &str, view: View) -> Vec<Point> {
        let Some(entry) = self.instruments.get(symbol) else {
            return Vec::new();
        };
        let market = entry.venue();
        match view {
            View::Day => {
                if entry.intraday.is_empty() {
                    return Vec::new();
                }
                let mut points = entry.intraday.clone();
                points.retain(|point| point.close.is_finite() && point.ts > 0);
                points.sort_by_key(|point| point.ts);
                let points = dedupe_points(points);
                let latest = points.last().map(|point| market.local_date(point.ts)).unwrap_or_default();
                points
                    .into_iter()
                    .filter(|point| market.local_date(point.ts) == latest)
                    .collect()
            }
            View::Week => {
                if !entry.weekly.is_empty() {
                    let mut points = entry.weekly.clone();
                    points.retain(|point| point.close.is_finite() && point.ts > 0);
                    points.sort_by_key(|point| point.ts);
                    let points = dedupe_points(points);
                    let keep = last_distinct_dates(market, &points, 5);
                    return points
                        .into_iter()
                        .filter(|point| keep.contains(&market.local_date(point.ts)))
                        .collect();
                }
                let start = entry.daily.len().saturating_sub(5);
                entry.daily[start..]
                    .iter()
                    .map(|point| Point { ts: daily_ts(market, point), close: point.close })
                    .filter(|point| point.close.is_finite() && point.ts > 0)
                    .collect()
            }
            View::Month => {
                let Some(latest) = entry.daily.last() else {
                    return Vec::new();
                };
                let Ok(latest_date) = NaiveDate::parse_from_str(&latest.date, "%Y-%m-%d") else {
                    return Vec::new();
                };
                let cutoff = latest_date - ChronoDuration::days(30);
                entry
                    .daily
                    .iter()
                    .filter(|point| {
                        NaiveDate::parse_from_str(&point.date, "%Y-%m-%d")
                            .map(|date| date >= cutoff)
                            .unwrap_or(false)
                    })
                    .map(|point| Point { ts: daily_ts(market, point), close: point.close })
                    .filter(|point| point.close.is_finite() && point.ts > 0)
                    .collect()
            }
        }
    }

    pub fn merge_series(&mut self, instrument: &Instrument, series: &Series, now: i64) {
        let market = instrument.venue();
        let entry = self.entry(instrument, now);
        if series.view == View::Day || series.view == View::Week {
            let mut points: Vec<Point> = series
                .points
                .iter()
                .copied()
                .filter(|point| point.close.is_finite() && point.ts > 0)
                .collect();
            points.sort_by_key(|point| point.ts);
            let points = dedupe_points(points);
            let points = points
                .into_iter()
                .rev()
                .take(INTRADAY_LIMIT)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>();
            if series.view == View::Day {
                entry.intraday_date = points.last().map(|point| market.local_date(point.ts)).unwrap_or_default();
                entry.intraday = points;
            } else {
                entry.weekly = points;
                entry
                    .backfilled
                    .insert(series.view.key().into(), market.local_date(now));
            }
        } else {
            let mut by_date: HashMap<String, DailyPoint> = entry
                .daily
                .drain(..)
                .map(|point| (point.date.clone(), point))
                .collect();
            for point in &series.points {
                if !point.close.is_finite() || point.ts <= 0 {
                    continue;
                }
                let date = market.local_date(point.ts);
                by_date.insert(date.clone(), DailyPoint { date, ts: point.ts, close: point.close });
            }
            let mut daily: Vec<DailyPoint> = by_date.into_values().collect();
            daily.sort_by(|left, right| left.date.cmp(&right.date));
            let start = daily.len().saturating_sub(DAILY_LIMIT);
            entry.daily = daily[start..].to_vec();
            entry
                .backfilled
                .insert(series.view.key().into(), market.local_date(now));
        }
        self.prune();
    }

    pub fn merge_quote(&mut self, quote: &Quote, now: i64) {
        if !quote.price.is_finite() || quote.price <= 0.0 {
            return;
        }
        let Some(instrument) = instrument_for_id(&quote.symbol) else {
            return;
        };
        let market = instrument.venue();
        let entry = self.entry(&instrument, now);
        entry.kind = quote.kind;
        if !quote.name.trim().is_empty() {
            entry.name = quote.name.clone();
        }
        let ts = quote
            .market_time
            .filter(|time| now.saturating_sub(*time) < 7 * 24 * 60 * 60)
            .unwrap_or(now);
        let date = market.local_date(ts);
        if let Some(point) = entry.daily.iter_mut().find(|point| point.date == date) {
            point.close = quote.price;
            point.ts = ts;
        } else {
            entry.daily.push(DailyPoint { date, ts, close: quote.price });
            entry.daily.sort_by(|left, right| left.date.cmp(&right.date));
            let start = entry.daily.len().saturating_sub(DAILY_LIMIT);
            entry.daily = entry.daily[start..].to_vec();
        }
        self.prune();
    }

    /// A quote built from the newest saved close. It keeps the header useful when
    /// the quote endpoint is slow, and is replaced as soon as a real quote arrives.
    pub fn synthetic_quote(&self, instrument: &Instrument, now: i64) -> Option<Quote> {
        let entry = self.instruments.get(&instrument.id)?;
        let market = instrument.venue();
        let (price, change_percent, market_time) = if entry.daily.len() >= 2 {
            let last = entry.daily.last()?;
            let previous = entry.daily.get(entry.daily.len() - 2)?;
            let change = (previous.close > 0.0).then(|| (last.close / previous.close - 1.0) * 100.0);
            (last.close, change, last.ts)
        } else if let Some(last) = entry.intraday.last() {
            let latest = market.local_date(last.ts);
            let first = entry
                .intraday
                .iter()
                .filter(|point| market.local_date(point.ts) == latest)
                .min_by_key(|point| point.ts)?;
            let change = (first.close > 0.0).then(|| (last.close / first.close - 1.0) * 100.0);
            (last.close, change, last.ts)
        } else {
            let last = entry.daily.last()?;
            (last.close, None, last.ts)
        };
        Some(Quote {
            symbol: instrument.id.clone(),
            name: entry.name.clone(),
            price,
            change_percent,
            week_percent: None,
            month_percent: None,
            open: None,
            high: None,
            low: None,
            volume: None,
            currency: match entry.kind {
                InstrumentKind::Index => "pts".into(),
                InstrumentKind::Commodity => "USD".into(),
                InstrumentKind::Stock | InstrumentKind::Etf => market.currency.into(),
            },
            kind: entry.kind,
            delay_seconds: None,
            market_time: Some(market_time),
            source: Source::History,
            fetched: now,
        })
    }

    pub fn needs_backfill(&self, instrument: &Instrument, now: i64) -> bool {
        let Some(entry) = self.instruments.get(&instrument.id) else {
            return true;
        };
        entry.daily.len() < 12
            || entry
                .backfilled
                .get(View::Month.key())
                .is_none_or(|date| date != &instrument.venue().local_date(now))
    }

    pub fn tracked(&self) -> Vec<String> {
        let mut items: Vec<(String, i64)> = self
            .instruments
            .iter()
            .map(|(id, entry)| (id.clone(), entry.last_seen))
            .collect();
        items.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        items.into_iter().map(|(id, _)| id).collect()
    }

    fn entry(&mut self, instrument: &Instrument, now: i64) -> &mut HistoryEntry {
        let entry = self.instruments.entry(instrument.id.clone()).or_default();
        if entry.name.is_empty() {
            entry.name = instrument.name.clone();
        }
        if entry.tv.is_empty() {
            entry.tv = instrument.id.clone();
        }
        if entry.market.is_empty() {
            entry.market = instrument.market.to_string();
        }
        entry.kind = instrument.kind;
        entry.last_seen = entry.last_seen.max(now);
        entry
    }

    fn prune(&mut self) {
        if self.instruments.len() <= INSTRUMENT_LIMIT {
            return;
        }
        let defaults: HashSet<String> = catalog().into_iter().map(|item| item.id).collect();
        let mut candidates: Vec<(String, i64)> = self
            .instruments
            .iter()
            .filter(|(id, _)| !defaults.contains(*id))
            .map(|(id, entry)| (id.clone(), entry.last_seen))
            .collect();
        candidates.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
        for (id, _) in candidates {
            if self.instruments.len() <= INSTRUMENT_LIMIT {
                break;
            }
            self.instruments.remove(&id);
        }
    }
}

fn daily_ts(market: &Market, point: &DailyPoint) -> i64 {
    if point.ts > 0 {
        return point.ts;
    }
    let minutes = market.sessions.first().map(|(open, _)| *open).unwrap_or(10 * 60);
    NaiveDate::parse_from_str(&point.date, "%Y-%m-%d")
        .ok()
        .and_then(|date| {
            date.and_hms_opt(0, 0, 0)
                .map(|midnight| midnight + ChronoDuration::minutes(i64::from(minutes)))
        })
        .and_then(|local| market.tz.from_local_datetime(&local).single())
        .map(|date| date.timestamp())
        .unwrap_or(0)
}

fn dedupe_points(points: Vec<Point>) -> Vec<Point> {
    let mut by_time: HashMap<i64, Point> = HashMap::new();
    for point in points {
        by_time.insert(point.ts, point);
    }
    let mut points: Vec<Point> = by_time.into_values().collect();
    points.sort_by_key(|point| point.ts);
    points
}

fn last_distinct_dates(market: &Market, points: &[Point], count: usize) -> HashSet<String> {
    let mut dates: Vec<String> = points.iter().map(|point| market.local_date(point.ts)).collect();
    dates.sort();
    dates.dedup();
    let start = dates.len().saturating_sub(count);
    dates[start..].iter().cloned().collect()
}

/// A resolved ticker, or a remembered miss when `id` is `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SymbolEntry {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct StockStore {
    pub quotes_path: PathBuf,
    pub history_path: PathBuf,
    pub symbols_path: PathBuf,
}

impl Default for StockStore {
    fn default() -> Self {
        Self {
            quotes_path: paths::cache().join("stocks-quotes.json"),
            history_path: paths::support().join("stocks-history.json"),
            symbols_path: paths::cache().join("stocks-symbols.json"),
        }
    }
}

impl StockStore {
    pub fn new(quotes_path: PathBuf, history_path: PathBuf) -> Self {
        let symbols_path = quotes_path.with_file_name("stocks-symbols.json");
        Self { quotes_path, history_path, symbols_path }
    }

    pub fn load_quotes(&self) -> HashMap<String, Quote> {
        let Some(bytes) = read_limited(&self.quotes_path) else {
            return HashMap::new();
        };
        let Ok(mut file) = serde_json::from_slice::<QuotesFile>(&bytes) else {
            return HashMap::new();
        };
        if file.version < CACHE_VERSION {
            migrate_quotes(&mut file.quotes);
            file.version = CACHE_VERSION;
            let _ = self.save_quotes(&file.quotes);
        }
        file.quotes
    }

    pub fn save_quotes(&self, quotes: &HashMap<String, Quote>) -> io::Result<()> {
        let bytes = serde_json::to_vec(&QuotesFile {
            version: CACHE_VERSION,
            quotes: quotes.clone(),
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.quotes_path, &bytes)
    }

    pub fn load_history(&self) -> History {
        let Some(bytes) = read_limited(&self.history_path) else {
            return History::default();
        };
        let Ok(mut history) = serde_json::from_slice::<History>(&bytes) else {
            return History::default();
        };
        if history.version < CACHE_VERSION {
            migrate_history(&mut history);
            history.version = CACHE_VERSION;
            let _ = self.save_history(&history);
        }
        history
    }

    pub fn save_history(&self, history: &History) -> io::Result<()> {
        let bytes = serde_json::to_vec(history)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.history_path, &bytes)
    }

    pub fn load_symbols(&self) -> HashMap<String, SymbolEntry> {
        let Some(bytes) = read_limited(&self.symbols_path) else {
            return HashMap::new();
        };
        serde_json::from_slice::<SymbolsFile>(&bytes)
            .map(|file| file.symbols)
            .unwrap_or_default()
    }

    pub fn save_symbols(&self, symbols: &HashMap<String, SymbolEntry>) -> io::Result<()> {
        let bytes = serde_json::to_vec(&SymbolsFile {
            version: CACHE_VERSION,
            symbols: symbols.clone(),
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.symbols_path, &bytes)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct QuotesFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    quotes: HashMap<String, Quote>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SymbolsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    symbols: HashMap<String, SymbolEntry>,
}

fn migrate_quotes(quotes: &mut HashMap<String, Quote>) {
    let old = std::mem::take(quotes);
    for (_, mut quote) in old {
        quote.symbol = migrate_legacy_id(&quote.symbol);
        if let Some(instrument) = instrument_for_id(&quote.symbol) {
            quote.kind = instrument.kind;
        }
        quotes.insert(quote.symbol.clone(), quote);
    }
}

fn migrate_history(history: &mut History) {
    let old = std::mem::take(&mut history.instruments);
    for (id, mut entry) in old {
        let canonical = if entry.tv.is_empty() {
            migrate_legacy_id(&id)
        } else {
            migrate_legacy_id(&entry.tv)
        };
        entry.tv = canonical.clone();
        entry.market = canonical
            .split_once(':')
            .and_then(|(venue, _)| Market::get(venue))
            .map(|market| market.id.to_string())
            .unwrap_or_else(|| "EGX".into());
        if let Some(instrument) = instrument_for_id(&canonical) {
            entry.kind = instrument.kind;
        }
        history.instruments.insert(canonical, entry);
    }
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_BODY).then_some(bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_prunes_least_recent_non_default_instruments() {
        let mut history = History::default();
        for index in 0..(INSTRUMENT_LIMIT + 5) {
            let id = format!("S{index}");
            history.instruments.insert(id, HistoryEntry { last_seen: index as i64, ..Default::default() });
        }
        for item in catalog() {
            history.instruments.insert(item.id, HistoryEntry { last_seen: 0, ..Default::default() });
        }
        history.prune();
        assert!(history.instruments.len() <= INSTRUMENT_LIMIT);
        for item in catalog() {
            assert!(history.instruments.contains_key(&item.id));
        }
        assert!(!history.instruments.contains_key("S0"));
    }

    #[test]
    fn store_round_trip_and_corrupt_files_are_safe() {
        let directory = tempfile::tempdir().unwrap();
        let store = StockStore::new(
            directory.path().join("quotes.json"),
            directory.path().join("history.json"),
        );
        let quote = Quote {
            symbol: "EGX:EGX70EWI".into(),
            name: "EGX 70".into(),
            price: 18_527.4,
            change_percent: Some(0.43),
            week_percent: None,
            month_percent: None,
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
        };
        let quotes = HashMap::from([("EGX:EGX70EWI".into(), quote)]);
        store.save_quotes(&quotes).unwrap();
        assert_eq!(store.load_quotes(), quotes);

        let mut history = History::default();
        history.instruments.insert("EGX:EGX70EWI".into(), HistoryEntry::default());
        store.save_history(&history).unwrap();
        assert!(store.load_history().instruments.contains_key("EGX:EGX70EWI"));

        std::fs::write(&store.quotes_path, b"not json").unwrap();
        std::fs::write(&store.history_path, b"not json").unwrap();
        assert!(store.load_quotes().is_empty());
        assert!(store.load_history().instruments.is_empty());
    }

    #[test]
    fn version_one_cache_migrates_to_canonical_ids() {
        let directory = tempfile::tempdir().unwrap();
        let store = StockStore::new(
            directory.path().join("quotes.json"),
            directory.path().join("history.json"),
        );
        let quote = Quote {
            symbol: "COMI".into(),
            name: "CIB".into(),
            price: 128.75,
            change_percent: Some(1.0),
            week_percent: None,
            month_percent: None,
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
        };
        let raw = serde_json::json!({"quotes": {"COMI": quote}});
        std::fs::write(&store.quotes_path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let raw = serde_json::json!({"instruments": {
            "EGX70": {"name": "EGX 70", "tv": "EGX:EGX70EWI", "last_seen": 1},
            "COMI": {"name": "CIB", "tv": "EGX:COMI", "last_seen": 2}
        }});
        std::fs::write(&store.history_path, serde_json::to_vec(&raw).unwrap()).unwrap();

        let quotes = store.load_quotes();
        assert_eq!(quotes["EGX:COMI"].symbol, "EGX:COMI");
        assert!(!quotes.contains_key("COMI"));

        let history = store.load_history();
        assert_eq!(history.version, CACHE_VERSION);
        assert_eq!(history.instruments["EGX:EGX70EWI"].market, "EGX");
        assert_eq!(history.instruments["EGX:COMI"].market, "EGX");
        assert!(!history.instruments.contains_key("EGX70"));

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&store.quotes_path).unwrap()).unwrap();
        assert_eq!(saved["version"], CACHE_VERSION);
    }
}
