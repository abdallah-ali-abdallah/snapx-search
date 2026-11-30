//! TradingView's keyless delayed scanner and public chart socket.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

use super::{HTTP_TIMEOUT, MAX_BODY, USER_AGENT};
use crate::quick::stocks::cache::{Point, Quote, Series, Source};
use crate::quick::stocks::instrument::{Instrument, InstrumentKind};
use crate::quick::stocks::query::View;

const WS_TIMEOUT: Duration = Duration::from_secs(10);

/// The public chart socket does not tolerate many simultaneous sessions; serialize
/// history work so a background backfill cannot starve an interactive query.
static TV_SERIES_LOCK: Mutex<()> = Mutex::new(());

const TV_SCAN_URL: &str = "https://scanner.tradingview.com/global/scan";
const TV_WS_URL: &str = "wss://data.tradingview.com/socket.io/websocket?from=chart%2F&type=chart";
/// The scanner accepts large batches; stay well under its request limits.
const SCAN_CHUNK: usize = 50;

pub(super) fn tv_quotes(instruments: &[Instrument], now: i64) -> Result<Vec<Quote>, String> {
    if instruments.is_empty() {
        return Err("no symbols in the quote request".into());
    }
    let mut quotes = Vec::new();
    let mut last_error = None;
    for chunk in instruments.chunks(SCAN_CHUNK) {
        match scan_chunk(chunk, now) {
            Ok(mut batch) => quotes.append(&mut batch),
            Err(error) => last_error = Some(error),
        }
    }
    if quotes.is_empty() {
        Err(last_error.unwrap_or_else(|| "TradingView returned no quote".into()))
    } else {
        Ok(quotes)
    }
}

const SCAN_COLUMNS: &[&str] = &[
    "name", "description", "close", "change", "open", "high", "low", "volume", "Perf.W",
    "Perf.1M", "update_mode", "update_time", "currency", "type",
];

fn scan_chunk(instruments: &[Instrument], now: i64) -> Result<Vec<Quote>, String> {
    let tickers: Vec<&str> = instruments
        .iter()
        .map(|instrument| instrument.id.as_str())
        .collect();
    let bytes = post_scan(&tickers, SCAN_COLUMNS)?;
    parse_scanner(&bytes, instruments, now)
}

/// Resolve an ambiguous ticker: one request, first candidate in preference order.
pub(super) fn probe_symbols(candidates: &[String]) -> Result<Option<String>, String> {
    let found = probe_symbols_all(candidates)?;
    Ok(candidates
        .iter()
        .find(|id| found.contains(id.as_str()))
        .cloned())
}

/// Every candidate the scanner knows, used by the venue-table probe test.
pub(crate) fn probe_symbols_all(candidates: &[String]) -> Result<HashSet<String>, String> {
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    let tickers: Vec<&str> = candidates.iter().map(String::as_str).collect();
    let bytes = post_scan(&tickers, &["name"])?;
    let root: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("TradingView JSON: {error}"))?;
    Ok(root
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("s").and_then(Value::as_str))
        .map(str::to_string)
        .collect())
}

fn post_scan(tickers: &[&str], columns: &[&str]) -> Result<Vec<u8>, String> {
    let body = json!({
        "symbols": { "tickers": tickers, "query": { "types": [] } },
        "columns": columns,
    });
    let agent = ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .user_agent(USER_AGENT)
        .build();
    let response = agent
        .post(TV_SCAN_URL)
        .set("Content-Type", "application/json")
        .set("Origin", "https://www.tradingview.com")
        .send_json(body)
        .map_err(|error| format!("TradingView scanner: {error}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("TradingView scanner body: {error}"))?;
    if bytes.len() as u64 > MAX_BODY {
        return Err("TradingView scanner response is too large".into());
    }
    Ok(bytes)
}

pub(crate) fn parse_scanner(bytes: &[u8], instruments: &[Instrument], now: i64) -> Result<Vec<Quote>, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|error| format!("TradingView JSON: {error}"))?;
    let rows = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "TradingView JSON has no data".to_string())?;
    let by_tv: HashMap<&str, &Instrument> = instruments
        .iter()
        .map(|instrument| (instrument.id.as_str(), instrument))
        .collect();
    let mut quotes = Vec::new();
    for row in rows {
        let Some(symbol) = row.get("s").and_then(Value::as_str) else {
            continue;
        };
        let Some(instrument) = by_tv.get(symbol).copied() else {
            continue;
        };
        let Some(values) = row.get("d").and_then(Value::as_array) else {
            continue;
        };
        let Some(price) = number(values.get(2)) else {
            continue;
        };
        if price <= 0.0 {
            continue;
        }
        let name = values
            .get(1)
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| values.first().and_then(Value::as_str))
            .unwrap_or(&instrument.name)
            .to_string();
        let kind = kind_from_type(values.get(13), instrument.kind);
        let currency = match kind {
            InstrumentKind::Index => "pts".to_string(),
            InstrumentKind::Commodity => "USD".to_string(),
            InstrumentKind::Stock | InstrumentKind::Etf => values
                .get(12)
                .and_then(Value::as_str)
                .filter(|currency| !currency.trim().is_empty())
                .unwrap_or(instrument.venue().currency)
                .to_string(),
        };
        quotes.push(Quote {
            symbol: instrument.id.clone(),
            name,
            price,
            change_percent: number(values.get(3)),
            week_percent: number(values.get(8)),
            month_percent: number(values.get(9)),
            open: number(values.get(4)),
            high: number(values.get(5)),
            low: number(values.get(6)),
            volume: number(values.get(7)),
            currency,
            kind,
            delay_seconds: delay_seconds(values.get(10)),
            market_time: integer(values.get(11)),
            source: Source::TradingView,
            fetched: now,
        });
    }
    if quotes.is_empty() {
        Err("TradingView returned no quote".into())
    } else {
        Ok(quotes)
    }
}

pub(super) fn tv_series(instrument: &Instrument, view: View) -> Result<Series, String> {
    // Other Snapx features can pull in aws-lc-rs; choose ring explicitly so rustls
    // does not panic with two process providers available.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _guard = TV_SERIES_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut request = TV_WS_URL
        .into_client_request()
        .map_err(|error| format!("TradingView request: {error}"))?;
    request.headers_mut().insert(
        "Origin",
        "https://www.tradingview.com".parse().map_err(|_| "bad Origin header")?,
    );
    request.headers_mut().insert(
        "User-Agent",
        USER_AGENT.parse().map_err(|_| "bad User-Agent header")?,
    );
    let mut socket = connect_tv(request)?;

    let session = format!("cs_{}", uuid::Uuid::new_v4().simple());
    let symbol = "sds_sym_1";
    send_socket(&mut socket, &wrap("set_auth_token", json!(["unauthorized_user_token"])))?;
    send_socket(&mut socket, &wrap("chart_create_session", json!([session.clone(), ""])))?;
    send_socket(
        &mut socket,
        &wrap(
            "resolve_symbol",
            json!([
                session.clone(),
                symbol,
                format!("={}", json!({"symbol": instrument.id, "adjustment": "splits"}))
            ]),
        ),
    )?;
    std::thread::sleep(Duration::from_millis(600));
    send_socket(
        &mut socket,
        &wrap(
            "create_series",
            json!([
                session,
                "sds_1",
                "s1",
                symbol,
                view.resolution(),
                view.bars(),
                ""
            ]),
        ),
    )?;

    let mut history = TvHistory::default();
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                let text: &str = &text;
                for frame in split_frames(text) {
                    if frame.starts_with("~h~") {
                        // The protocol expects the heartbeat payload echoed as a text frame.
                        let payload = format!("~m~{}~m~{frame}", frame.len());
                        if let Err(error) = socket.send(Message::text(payload)) {
                            return Err(format!("TradingView heartbeat: {error}"));
                        }
                        continue;
                    }
                    if history.consume(frame) {
                        break;
                    }
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::ConnectionClosed) => break,
            Err(error) => {
                if history.points.is_empty() {
                    return Err(format!("TradingView read: {error}"));
                }
                break;
            }
        }
        if history.finished() {
            break;
        }
    }
    let points = history.finish()?;
    Ok(Series { symbol: instrument.id.clone(), view, points })
}

fn connect_tv(
    request: tungstenite::http::Request<()>,
) -> Result<tungstenite::WebSocket<MaybeTlsStream<TcpStream>>, String> {
    let url = url::Url::parse(TV_WS_URL).map_err(|error| format!("TradingView URL: {error}"))?;
    let host = url.host_str().ok_or_else(|| "TradingView URL has no host".to_string())?;
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("TradingView DNS: {error}"))?;
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(WS_TIMEOUT));
                let _ = stream.set_write_timeout(Some(WS_TIMEOUT));
                let stream = if url.scheme() == "wss" {
                    let mut roots = rustls::RootCertStore::empty();
                    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                    let config = rustls::ClientConfig::builder()
                        .with_root_certificates(roots)
                        .with_no_client_auth();
                    let server = rustls::pki_types::ServerName::try_from(host.to_string())
                        .map_err(|error| format!("TradingView TLS name: {error}"))?;
                    let connection = rustls::ClientConnection::new(Arc::new(config), server)
                        .map_err(|error| format!("TradingView TLS: {error}"))?;
                    MaybeTlsStream::Rustls(rustls::StreamOwned::new(connection, stream))
                } else {
                    MaybeTlsStream::Plain(stream)
                };
                return tungstenite::client::client_with_config(request, stream, None)
                    .map(|(socket, _)| socket)
                    .map_err(|error| format!("TradingView WebSocket: {error}"));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(format!(
        "TradingView connect: {}",
        last_error.map(|error| error.to_string()).unwrap_or_else(|| "no address".into())
    ))
}

fn send_socket(
    socket: &mut tungstenite::WebSocket<MaybeTlsStream<TcpStream>>,
    payload: &str,
) -> Result<(), String> {
    socket
        .send(Message::text(payload.to_string()))
        .map_err(|error| format!("TradingView send: {error}"))
}

fn wrap(method: &str, params: Value) -> String {
    let payload = json!({"m": method, "p": params}).to_string();
    format!("~m~{}~m~{payload}", payload.len())
}

pub(crate) fn split_frames(text: &str) -> Vec<&str> {
    let mut frames = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("~m~") {
        rest = &rest[start + 3..];
        let Some(length_end) = rest.find("~m~") else {
            break;
        };
        let Ok(length) = rest[..length_end].parse::<usize>() else {
            break;
        };
        let payload_start = length_end + 3;
        if payload_start + length > rest.len() {
            break;
        }
        frames.push(&rest[payload_start..payload_start + length]);
        rest = &rest[payload_start + length..];
    }
    frames
}

#[derive(Default)]
pub(crate) struct TvHistory {
    points: Vec<Point>,
    error: Option<String>,
    complete: bool,
}

impl TvHistory {
    pub(crate) fn consume(&mut self, payload: &str) -> bool {
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return false;
        };
        match value.get("m").and_then(Value::as_str) {
            Some("timescale_update") | Some("du") => {
                if let Some(bars) = value.pointer("/p/1/sds_1/s").and_then(Value::as_array) {
                    for bar in bars {
                        let Some(values) = bar.get("v").and_then(Value::as_array) else {
                            continue;
                        };
                        let (Some(ts), Some(close)) = (
                            values.first().and_then(timestamp),
                            values.get(4).and_then(Value::as_f64),
                        ) else {
                            continue;
                        };
                        if ts > 0 && close.is_finite() {
                            self.points.push(Point { ts, close });
                        }
                    }
                }
                false
            }
            Some("series_completed") => {
                self.complete = true;
                true
            }
            Some("symbol_error") | Some("critical_error") => {
                self.error = Some("TradingView rejected the symbol".into());
                true
            }
            _ => false,
        }
    }

    pub(crate) fn finished(&self) -> bool {
        self.complete || self.error.is_some()
    }

    pub(crate) fn finish(mut self) -> Result<Vec<Point>, String> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.points.sort_by_key(|point| point.ts);
        let points = dedupe_points(self.points);
        if points.is_empty() {
            return Err("TradingView returned no history".into());
        }
        Ok(points)
    }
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

fn timestamp(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().filter(|number| number.is_finite()).map(|number| number as i64))
}

fn kind_from_type(value: Option<&Value>, fallback: InstrumentKind) -> InstrumentKind {
    match value.and_then(Value::as_str) {
        Some("index") => InstrumentKind::Index,
        Some("commodity") => InstrumentKind::Commodity,
        Some("fund") | Some("etf") => InstrumentKind::Etf,
        Some("stock") => InstrumentKind::Stock,
        _ => fallback,
    }
}

fn delay_seconds(value: Option<&Value>) -> Option<u32> {
    let mode = value?.as_str()?;
    if mode == "streaming" {
        return Some(0);
    }
    mode.strip_prefix("delayed_streaming_")?.parse().ok()
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| number.is_finite())
}

fn integer(value: Option<&Value>) -> Option<i64> {
    value.and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|number| number as i64))
    })
}
