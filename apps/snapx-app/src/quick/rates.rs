//! On-disk cache of USD-based currency rates for the quick launcher's currency answers.
//!
//! The rates come from <https://open.er-api.com/v6/latest/USD>. The API payload uses
//! `base_code`/`time_last_update_utc`/`rates`; the cache keeps the same table under
//! `base`/`updated`/`rates` plus the `fetched` Unix timestamp used for staleness.
//!
//! Nothing here is called on every keystroke: `load_or_fetch` reads the cache and only
//! hits the network when it is missing or older than [`MAX_AGE`].

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long a cached table is trusted.
pub const MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);

const API_URL: &str = "https://open.er-api.com/v6/latest/USD";
const USER_AGENT: &str = "Snapx/1.0";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 4 * 1024 * 1024;

/// A USD-based rate table (`USD = 1`) with its provenance and fetch time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rates {
    pub base: String,
    pub rates: HashMap<String, f64>,
    /// Human-readable timestamp from the provider, kept for display.
    pub updated: String,
    /// Unix seconds at which this table was fetched.
    pub fetched: f64,
}

impl Rates {
    /// Whether the table is too old to answer with. Unknown or absurd fetch times count
    /// as stale, so a corrupt cache is refetched rather than trusted.
    pub fn stale(&self) -> bool {
        if !self.fetched.is_finite() {
            return true;
        }
        // A timestamp in the future is treated as fresh: the clock moved, not the data.
        now_secs() - self.fetched > MAX_AGE.as_secs_f64()
    }

    /// Parse either the provider payload or a previously stored cache file.
    ///
    /// Requires a non-empty `base`, a non-empty numeric `rates` table and a numeric USD
    /// entry. Non-numeric rate values are dropped; a payload with none left is rejected.
    pub fn parse(payload: &[u8]) -> Option<Self> {
        let root: Value = serde_json::from_slice(payload).ok()?;
        let obj = root.as_object()?;

        let base = obj
            .get("base_code")
            .or_else(|| obj.get("base"))
            .and_then(Value::as_str)?
            .trim()
            .to_string();
        if base != "USD" {
            return None;
        }

        let mut rates = HashMap::new();
        for (code, value) in obj.get("rates")?.as_object()? {
            if let Some(rate) = finite(value).filter(|rate| *rate > 0.0) {
                rates.insert(code.clone(), rate);
            }
        }
        if rates.get("USD").is_none_or(|rate| (*rate - 1.0).abs() > 1e-9) {
            return None;
        }

        let updated = obj
            .get("time_last_update_utc")
            .or_else(|| obj.get("updated"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // A cache lacking its fetch time must be refreshed, not made fresh by reading it.
        let fetched = obj.get("fetched").and_then(finite).unwrap_or_else(|| {
            if obj.contains_key("base_code") { now_secs() } else { 0.0 }
        });

        Some(Self { base, rates, updated, fetched })
    }

    /// Read a stored cache file. Missing, unreadable or malformed files yield `None`.
    pub fn load(path: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        fs::File::open(path).ok()?.take(MAX_BODY + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_BODY { return None; }
        Self::parse(&bytes)
    }

    /// Fetch the current table from the provider. Any network, HTTP or parse failure is `None`.
    pub fn fetch() -> Option<Self> {
        Self::fetch_from(API_URL)
    }

    fn fetch_from(url: &str) -> Option<Self> {
        let agent = ureq::AgentBuilder::new()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT)
            .build();
        let response = agent.get(url).call().ok()?;
        let mut body = Vec::new();
        response.into_reader().take(MAX_BODY + 1).read_to_end(&mut body).ok()?;
        if body.len() as u64 > MAX_BODY { return None; }
        let root: Value = serde_json::from_slice(&body).ok()?;
        if root.get("result").and_then(Value::as_str) != Some("success") { return None; }
        let rates = Self::parse(&body)?;
        // Without a provider timestamp the answer cannot be honestly dated.
        chrono::DateTime::parse_from_rfc2822(&rates.updated).ok()?;
        Some(rates)
    }

    /// Refresh online even when the cache is recent, retaining the newest dated table
    /// if the request fails or the provider returns an older historical snapshot.
    pub fn refresh(path: &Path) -> Option<Self> {
        Self::refresh_from(path, API_URL)
    }

    /// Refresh while reporting whether the provider request succeeded.
    pub fn refresh_with_status(path: &Path) -> (Option<Self>, bool) {
        Self::refresh_from_with_status(path, API_URL)
    }

    fn refresh_from(path: &Path, url: &str) -> Option<Self> {
        Self::refresh_from_with_status(path, url).0
    }

    fn refresh_from_with_status(path: &Path, url: &str) -> (Option<Self>, bool) {
        let stored = Self::load(path);
        let fresh = match Self::fetch_from(url) {
            Some(fresh) => fresh,
            None => return (stored, false),
        };
        let timestamp = |r: &Self| chrono::DateTime::parse_from_rfc2822(&r.updated).ok();
        if let Some(old) = &stored {
            if let (Some(old_time), Some(new_time)) = (timestamp(old), timestamp(&fresh)) {
                if old_time > new_time { return (stored, true); }
            }
        }
        let _ = fresh.save(path);
        (Some(fresh), true)
    }

    /// Load the cache, refreshing it when missing or stale. A failed refresh falls back to
    /// the stale table, because old rates beat no answer.
    pub fn load_or_fetch(path: &Path) -> Option<Self> {
        let table = match Self::load(path) {
            Some(stored) if !stored.stale() => Some(stored),
            _ => Self::refresh(path),
        };
        if let Some(rates) = &table {
            record(&default_history_path(), rates);
        }
        table
    }

    /// Write the table atomically: a sibling temp file, then a rename over the target.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, &bytes)
    }
}

/// The shared cache location: `paths::cache()/rates.json`.
pub fn default_path() -> PathBuf {
    crate::paths::cache().join("rates.json")
}

/// How many daily points are kept per currency, about two months.
pub const HISTORY_LIMIT: usize = 60;

/// The saved history file: `rates-history.json` in the support folder, next to the index.
pub fn default_history_path() -> PathBuf {
    crate::paths::support().join("rates-history.json")
}

/// One saved daily rate for a currency against USD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// The provider's update date, `YYYY-MM-DD` in UTC.
    pub date: String,
    /// Units of this currency per USD on that date.
    pub rate: f64,
}

/// Daily USD-based rates per currency code, oldest first. Every pair is derived from
/// these series, so one fetch records the whole table without a file per pair.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub points: HashMap<String, Vec<Point>>,
}

impl History {
    /// Read the history file. Missing, unreadable or malformed files yield an empty history.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else { return Self::default() };
        if bytes.len() as u64 > MAX_BODY { return Self::default(); }
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, &bytes)
    }

    /// Record `table` on the day its provider timestamp names. A second snapshot for a day
    /// replaces that day's rate, a snapshot older than the last point is ignored, and each
    /// series keeps the newest [`HISTORY_LIMIT`] points. Returns whether anything changed,
    /// so an unchanged table never rewrites the file.
    pub fn append(&mut self, table: &Rates) -> bool {
        let Some(date) = provider_date(&table.updated) else { return false };
        let mut changed = false;
        for (code, rate) in &table.rates {
            if !rate.is_finite() || *rate <= 0.0 { continue; }
            let series = self.points.entry(code.clone()).or_default();
            match series.last_mut() {
                Some(last) if last.date == date => {
                    if last.rate != *rate { last.rate = *rate; changed = true; }
                }
                Some(last) if last.date > date => {}
                _ => {
                    series.push(Point { date: date.clone(), rate: *rate });
                    changed = true;
                }
            }
            if series.len() > HISTORY_LIMIT {
                let excess = series.len() - HISTORY_LIMIT;
                series.drain(..excess);
            }
        }
        changed
    }

    /// The rates of the pair `from` → `to` over the days both currencies were saved,
    /// oldest first. USD is the base, so one side is a direct lookup and cross rates divide.
    pub fn pair(&self, from: &str, to: &str) -> Vec<(String, f64)> {
        if from == to { return Vec::new(); }
        let Some(target) = self.points.get(to) else { return Vec::new() };
        let source = if from == "USD" {
            None
        } else {
            match self.points.get(from) {
                Some(points) => Some(points),
                None => return Vec::new(),
            }
        };
        let mut series = Vec::with_capacity(target.len());
        for point in target {
            let base = match source {
                None => 1.0,
                Some(points) => match points.iter().find(|candidate| candidate.date == point.date) {
                    Some(found) => found.rate,
                    None => continue,
                },
            };
            let rate = point.rate / base;
            if rate.is_finite() && rate > 0.0 { series.push((point.date.clone(), rate)); }
        }
        series
    }

    /// Add points in day order, one per date, keeping the newest [`HISTORY_LIMIT`]. A date
    /// already saved is never overwritten, so the provider's own rates win over a backfill.
    /// Returns whether anything was added.
    pub fn merge(&mut self, code: &str, points: Vec<Point>) -> bool {
        let series = self.points.entry(code.to_string()).or_default();
        let mut changed = false;
        for point in points {
            if !point.rate.is_finite() || point.rate <= 0.0 { continue; }
            match series.binary_search_by(|saved| saved.date.cmp(&point.date)) {
                Ok(_) => {}
                Err(at) => {
                    series.insert(at, point);
                    changed = true;
                }
            }
        }
        if series.len() > HISTORY_LIMIT {
            let excess = series.len() - HISTORY_LIMIT;
            series.drain(..excess);
            changed = true;
        }
        changed
    }
}

/// Append a table to the history file, writing only when a point changed.
pub fn record(path: &Path, table: &Rates) {
    let mut history = History::load(path);
    if history.append(table) {
        let _ = history.save(path);
    }
}

/// The newest `limit` saved rates of a pair.
pub fn recent_pair(path: &Path, from: &str, to: &str, limit: usize) -> Vec<(String, f64)> {
    let mut series = History::load(path).pair(from, to);
    let start = series.len().saturating_sub(limit);
    series.split_off(start)
}

/// The fewest saved days a currency needs before the preview stops topping it up.
pub const MIN_HISTORY_DAYS: usize = 5;

const YAHOO_URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart";

/// Fill a pair's recent days from the free daily series, so a fresh install still shows a
/// week of movement. Days already saved are kept: the provider's own rates win. Returns
/// whether anything was added.
pub fn backfill(path: &Path, from: &str, to: &str) -> bool {
    backfill_with(path, from, to, || true)
}

/// Recheck authorization immediately before each of the pair's provider requests.
pub fn backfill_with(path: &Path, from: &str, to: &str, allowed: impl Fn() -> bool) -> bool {
    let mut history = History::load(path);
    let changed = fill(&mut history, from, to, |code| allowed().then(|| daily_closes(code)).flatten());
    if changed {
        let _ = history.save(path);
    }
    changed
}

fn fill(history: &mut History, from: &str, to: &str, fetch: impl Fn(&str) -> Option<Vec<Point>>) -> bool {
    let mut changed = false;
    for code in [from, to] {
        if code == "USD" { continue; }
        if history.points.get(code).is_some_and(|series| series.len() >= MIN_HISTORY_DAYS) { continue; }
        if let Some(points) = fetch(code) {
            changed |= history.merge(code, points);
        }
    }
    changed
}

/// The last month of daily closes for one currency against USD, from Yahoo Finance's
/// keyless chart endpoint. The endpoint is undocumented, so every failure is just `None`.
fn daily_closes(code: &str) -> Option<Vec<Point>> {
    let agent = ureq::AgentBuilder::new()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build();
    let url = format!("{YAHOO_URL}/USD{code}=X?range=1mo&interval=1d");
    let response = agent.get(&url).call().ok()?;
    let mut body = Vec::new();
    response.into_reader().take(MAX_BODY + 1).read_to_end(&mut body).ok()?;
    if body.len() as u64 > MAX_BODY { return None; }
    parse_daily_closes(&body)
}

/// `chart.result[0]`: parallel `timestamp` and `indicators.quote[0].close` arrays.
/// Missing closes are skipped; when a day repeats, its last close wins.
fn parse_daily_closes(body: &[u8]) -> Option<Vec<Point>> {
    let root: Value = serde_json::from_slice(body).ok()?;
    let result = root.get("chart")?.get("result")?.as_array()?.first()?;
    let stamps = result.get("timestamp")?.as_array()?;
    let closes = result.get("indicators")?.get("quote")?.as_array()?.first()?.get("close")?.as_array()?;
    let mut points: Vec<Point> = Vec::new();
    for (stamp, close) in stamps.iter().zip(closes) {
        let Some(seconds) = stamp.as_i64().or_else(|| stamp.as_f64().map(|seconds| seconds as i64)) else { continue };
        let Some(rate) = close.as_f64().filter(|rate| rate.is_finite() && *rate > 0.0) else { continue };
        let Some(date) = chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0)
            .map(|moment| moment.date_naive().to_string())
        else {
            continue;
        };
        match points.last_mut() {
            Some(last) if last.date == date => last.rate = rate,
            _ => points.push(Point { date, rate }),
        }
    }
    (!points.is_empty()).then_some(points)
}

/// The provider's update date as `YYYY-MM-DD` in UTC.
fn provider_date(updated: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc2822(updated)
        .ok()
        .map(|date| date.with_timezone(&chrono::Utc).date_naive().to_string())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cache path has no file name"))?;
    let mut tmp = path.to_path_buf();
    tmp.set_file_name(format!(".{}.{}.tmp", name.to_string_lossy(), uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn finite(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &[u8] = br#"{
        "result": "success",
        "provider": "https://www.exchangerate-api.com",
        "base_code": "USD",
        "time_last_update_utc": "Tue, 10 Nov 2026 00:02:31 +0000",
        "rates": {"USD": 1, "EGP": 47.8, "EUR": 0.92, "SAR": 3.75, "BAD": "n/a"}
    }"#;

    fn stored(fetched: f64) -> Rates {
        let mut rates = HashMap::new();
        rates.insert("USD".to_string(), 1.0);
        rates.insert("EGP".to_string(), 47.8);
        Rates {
            base: "USD".into(),
            rates,
            updated: "Tue, 10 Nov 2026 00:02:31 +0000".into(),
            fetched,
        }
    }

    fn server(body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
        });
        format!("http://{address}/")
    }

    #[test]
    fn refresh_uses_provider_and_falls_back_to_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rates.json");
        let first = Rates::refresh_from(&path, &server(API)).unwrap();
        assert_eq!(first.rates["EGP"], 47.8);
        assert!(Rates::load(&path).is_some());
        let (fallback, succeeded) = Rates::refresh_from_with_status(&path, &server(br#"{"result":"error"}"#));
        assert!(!succeeded);
        let fallback = fallback.unwrap();
        assert_eq!(fallback.rates, first.rates);
        let none = Rates::refresh_from(&dir.path().join("missing"), &server(br#"{}"#));
        assert!(none.is_none());
    }

    #[test]
    fn rejects_invalid_rates_and_retains_newer_cache() {
        assert!(Rates::parse(br#"{"base":"EUR","rates":{"USD":1}}"#).is_none());
        assert!(Rates::parse(br#"{"base":"USD","rates":{"USD":2}}"#).is_none());
        let table = Rates::parse(br#"{"base":"USD","rates":{"USD":1,"EGP":-5}}"#).unwrap();
        assert!(!table.rates.contains_key("EGP"));
        assert!(table.stale());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rates.json");
        let mut newer = stored(now_secs());
        newer.updated = "Wed, 11 Nov 2026 00:02:31 +0000".into();
        newer.rates.insert("EGP".into(), 55.0);
        newer.save(&path).unwrap();
        assert_eq!(Rates::refresh_from(&path, &server(API)).unwrap().rates["EGP"], 55.0);
    }

    #[test]
    fn parses_api_payload() {
        let rates = Rates::parse(API).expect("api payload parses");
        assert_eq!(rates.base, "USD");
        assert_eq!(rates.rates["EGP"], 47.8);
        assert_eq!(rates.rates["EUR"], 0.92);
        assert!(!rates.rates.contains_key("BAD"), "non-numeric rates are dropped");
        assert_eq!(rates.updated, "Tue, 10 Nov 2026 00:02:31 +0000");
        assert!((rates.fetched - now_secs()).abs() < 60.0, "api payloads are stamped now");
        assert!(!rates.stale());
    }

    #[test]
    fn parses_stored_payload() {
        let original = stored(1_700_000_000.0);
        let bytes = serde_json::to_vec(&original).expect("serialises");
        let parsed = Rates::parse(&bytes).expect("stored payload parses");
        assert_eq!(parsed.base, "USD");
        assert_eq!(parsed.fetched, 1_700_000_000.0, "stored fetch time survives");
        assert_eq!(parsed.rates, original.rates);
        assert_eq!(parsed.updated, original.updated);
    }

    #[test]
    fn rejects_malformed_and_empty_payloads() {
        assert!(Rates::parse(b"").is_none());
        assert!(Rates::parse(b"not json").is_none());
        assert!(Rates::parse(b"[]").is_none());
        assert!(Rates::parse(br#"{"base":"USD","rates":{}}"#).is_none(), "empty table");
        assert!(Rates::parse(br#"{"base":"USD","rates":{"EUR":0.9}}"#).is_none(), "no USD");
        assert!(
            Rates::parse(br#"{"base":"USD","rates":{"USD":"1"}}"#).is_none(),
            "non-numeric USD"
        );
        assert!(Rates::parse(br#"{"base":"","rates":{"USD":1}}"#).is_none(), "empty base");
        assert!(Rates::parse(br#"{"rates":{"USD":1}}"#).is_none(), "missing base");
    }

    #[test]
    fn staleness_boundary() {
        let now = now_secs();
        assert!(!stored(now).stale());
        assert!(!stored(now - MAX_AGE.as_secs_f64() + 60.0).stale(), "just inside the window");
        assert!(stored(now - MAX_AGE.as_secs_f64() - 1.0).stale(), "just outside the window");
        assert!(stored(f64::NAN).stale());
        assert!(stored(f64::INFINITY).stale());
        assert!(!stored(now + 3600.0).stale(), "future timestamps are not stale");
    }

    #[test]
    fn atomic_write_round_trips() {
        let dir = std::env::temp_dir().join(format!(
            "snapx-rates-test-{}-{}",
            std::process::id(),
            now_secs() as u64
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("nested").join("rates.json");

        let first = stored(now_secs());
        first.save(&path).expect("save creates parents");
        let loaded = Rates::load(&path).expect("loads back");
        assert_eq!(loaded.rates, first.rates);
        assert!((loaded.fetched - first.fetched).abs() < 0.001);

        // Overwriting must not leave the old file or temp siblings behind.
        let second = stored(now_secs() + 10.0);
        second.save(&path).expect("atomic overwrite");
        assert!((Rates::load(&path).expect("reloads").fetched - second.fetched).abs() < 0.001);
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .expect("list dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files survive a successful write");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_is_none() {
        let missing = std::env::temp_dir()
            .join(format!("snapx-rates-absent-{}", std::process::id()))
            .join("rates.json");
        assert!(Rates::load(&missing).is_none());
    }

    #[test]
    fn default_path_shape() {
        // Only the shape is asserted: tests must not mutate the process environment.
        let path = default_path();
        assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("rates.json"));
        // Do not assume the folder's spelling: Linux uses "snapx", macOS "Snapx".
        assert!(path.starts_with(crate::paths::cache()));
    }

    fn dated(updated: &str, egp: f64) -> Rates {
        let mut table = stored(now_secs());
        table.updated = updated.to_string();
        table.rates.insert("EGP".into(), egp);
        table
    }

    #[test]
    fn history_keeps_one_point_per_day_per_currency() {
        let mut history = History::default();
        let day = "Fri, 13 Nov 2026 00:02:31 +0000";
        assert!(history.append(&dated(day, 53.0)));
        assert!(history.append(&dated(day, 53.45)), "a later snapshot for the same day replaces the rate");
        assert_eq!(history.points["EGP"].len(), 1);
        assert_eq!(history.points["EGP"][0].rate, 53.45);
        assert_eq!(history.points["EGP"][0].date, "2026-11-13");
        assert!(!history.append(&dated(day, 53.45)), "an unchanged table records nothing");
        assert!(!history.append(&dated("Thu, 12 Nov 2026 00:02:31 +0000", 50.0)), "older snapshots are ignored");
        assert_eq!(history.points["EGP"].len(), 1);
    }

    #[test]
    fn history_caps_to_the_newest_points() {
        let mut history = History::default();
        for day in 0..(HISTORY_LIMIT + 5) {
            let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Days::new(day as u64);
            history.append(&dated(&date.format("%a, %d %b %Y 00:02:31 +0000").to_string(), 50.0 + day as f64));
        }
        let series = &history.points["EGP"];
        assert_eq!(series.len(), HISTORY_LIMIT);
        assert!(series.windows(2).all(|pair| pair[0].date < pair[1].date), "points stay in day order");
        let newest = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Days::new((HISTORY_LIMIT + 4) as u64);
        assert_eq!(series.last().unwrap().date, newest.to_string());
    }

    #[test]
    fn history_derives_pair_and_cross_rates() {
        let mut history = History::default();
        for (updated, egp, eur) in [
            ("Mon, 02 Nov 2026 00:02:31 +0000", 53.0, 0.92),
            ("Tue, 03 Nov 2026 00:02:31 +0000", 53.45, 0.93),
        ] {
            let mut table = dated(updated, egp);
            table.rates.insert("EUR".into(), eur);
            history.append(&table);
        }
        let usd_egp = history.pair("USD", "EGP");
        assert_eq!(usd_egp.len(), 2);
        assert_eq!(usd_egp[1].0, "2026-11-03");
        assert!((usd_egp[1].1 - 53.45).abs() < 1e-9);
        assert!((history.pair("EGP", "USD")[1].1 - 1.0 / 53.45).abs() < 1e-12);
        assert!((history.pair("EUR", "EGP")[1].1 - 53.45 / 0.93).abs() < 1e-9);
        assert!(history.pair("USD", "JPY").is_empty(), "unsaved targets have no series");
        assert!(history.pair("USD", "USD").is_empty(), "a same-currency query is not a pair");
    }

    #[test]
    fn history_merge_keeps_recorded_values_and_day_order() {
        let mut history = History::default();
        history.append(&dated("Fri, 13 Nov 2026 00:02:31 +0000", 53.45));
        let added = history.merge("EGP", vec![
            Point { date: "2026-11-12".into(), rate: 53.3 },
            Point { date: "2026-11-11".into(), rate: 53.2 },
            Point { date: "2026-11-13".into(), rate: 99.0 },
        ]);
        assert!(added);
        let series = &history.points["EGP"];
        let dates: Vec<&str> = series.iter().map(|point| point.date.as_str()).collect();
        assert_eq!(dates, ["2026-11-11", "2026-11-12", "2026-11-13"]);
        assert_eq!(series.last().unwrap().rate, 53.45, "the saved provider rate wins over the backfill");
        assert!(!history.merge("EGP", vec![Point { date: "2026-11-12".into(), rate: 1.0 }]));
    }

    #[test]
    fn yahoo_payload_parses_daily_closes() {
        let body = br#"{"chart":{"result":[{"timestamp":[1794441600,1794528000,1794528000],"indicators":{"quote":[{"close":[53.1,null,53.44]}]}}],"error":null}}"#;
        let points = parse_daily_closes(body).unwrap();
        assert_eq!(points, vec![
            Point { date: "2026-11-12".into(), rate: 53.1 },
            Point { date: "2026-11-13".into(), rate: 53.44 },
        ], "missing closes are skipped and the day's last close wins");
        assert!(parse_daily_closes(br#"{"chart":{"result":null}}"#).is_none());
    }

    #[test]
    fn backfill_fills_only_currencies_low_on_saved_days() {
        let mut history = History::default();
        history.append(&dated("Fri, 13 Nov 2026 00:02:31 +0000", 53.45));
        let asked = std::cell::RefCell::new(Vec::new());
        let added = fill(&mut history, "USD", "EGP", |code| {
            asked.borrow_mut().push(code.to_string());
            Some(vec![
                Point { date: "2026-11-11".into(), rate: 53.2 },
                Point { date: "2026-11-12".into(), rate: 53.3 },
                Point { date: "2026-11-13".into(), rate: 53.44 },
            ])
        });
        assert!(added);
        assert_eq!(*asked.borrow(), ["EGP"], "USD is the base and needs no series");
        assert_eq!(history.pair("USD", "EGP").len(), 3);
        assert_eq!(history.pair("USD", "EGP").last().unwrap().1, 53.45, "today keeps the provider's rate");
    }

    #[test]
    fn backfill_skips_a_currency_with_enough_days() {
        let mut history = History::default();
        for day in 1..=MIN_HISTORY_DAYS {
            history.merge("EGP", vec![Point { date: format!("2026-11-{day:02}"), rate: 50.0 + day as f64 }]);
        }
        let asked = std::cell::Cell::new(0);
        let added = fill(&mut history, "USD", "EGP", |_| {
            asked.set(asked.get() + 1);
            Some(Vec::new())
        });
        assert!(!added);
        assert_eq!(asked.get(), 0);
    }

    #[test]
    fn history_record_round_trips_and_replaces_a_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rates-history.json");
        record(&path, &dated("Fri, 13 Nov 2026 00:02:31 +0000", 53.45));
        assert_eq!(History::load(&path).points["EGP"].len(), 1);
        fs::write(&path, b"not json").unwrap();
        assert!(History::load(&path).points.is_empty());
        record(&path, &dated("Fri, 13 Nov 2026 00:02:31 +0000", 53.45));
        assert_eq!(History::load(&path).points["EGP"].len(), 1, "the next record replaces a corrupt file");
        assert_eq!(recent_pair(&path, "USD", "EGP", 10).len(), 1);
    }
}
