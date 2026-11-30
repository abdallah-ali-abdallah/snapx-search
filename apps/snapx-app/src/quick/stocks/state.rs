//! Quote/series throttles and the deterministic state the launcher applies events to.

use std::collections::HashMap;

use super::cache::{History, Point, Quote, Series, Source, SymbolEntry};
use super::instrument::instrument_for_id;
use super::market::MARKETS;
use super::query::View;

/// Same-day quote freshness while the market is open.
pub const LIVE_QUOTE_AGE: i64 = 60;
/// Quote freshness while the market is closed.
pub const CLOSED_QUOTE_AGE: i64 = 6 * 60 * 60;
/// Startup only refreshes a cache older than this.
pub const STARTUP_QUOTE_AGE: i64 = 10 * 60;
pub(super) const QUOTE_BACKOFF: i64 = 2 * 60;
pub(super) const QUOTE_BACKOFF_AFTER_FAILURES: i64 = 30 * 60;
pub(super) const HISTORY_RETRY: i64 = 10 * 60;
/// A resolved ticker stays authoritative for a month.
const SYMBOL_TTL: i64 = 30 * 24 * 60 * 60;
/// A remembered miss is retried sooner in case the venue listed the ticker.
const SYMBOL_NEGATIVE_TTL: i64 = 10 * 60;
const SYMBOL_LIMIT: usize = 256;

/// A completed background request, consumed by the launcher on the GTK thread.
pub enum StockEvent {
    Quotes {
        quotes: Vec<Quote>,
        succeeded: bool,
    },
    Series {
        symbol: String,
        view: View,
        result: Result<Series, String>,
    },
    Resolved {
        token: String,
        result: Result<Option<String>, String>,
    },
    BackfillDone,
}

/// State shared by the launcher and the UI. Network calls are started outside this
/// type; `apply_*` is deterministic so tests never need threads or sleeps.
#[derive(Default)]
pub struct StockState {
    pub enabled: bool,
    pub quotes: HashMap<String, Quote>,
    pub history: History,
    pub quote_started: Option<i64>,
    pub last_quote_attempt: Option<i64>,
    pub last_quote_success: Option<bool>,
    pub quote_failures: u32,
    pub history_started: HashMap<(String, View), i64>,
    pub history_attempts: HashMap<(String, View), i64>,
    pub backfill_started: bool,
    pub last_backfill_attempt: Option<i64>,
    pub symbols: HashMap<String, SymbolEntry>,
    pub resolution_started: Option<i64>,
}

impl StockState {
    pub fn can_start_quote(&self, now: i64, force: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if self.quote_started.is_some_and(|started| now.saturating_sub(started) < 30) {
            return false;
        }
        if force {
            return true;
        }
        let backoff = if self.quote_failures >= 3 {
            QUOTE_BACKOFF_AFTER_FAILURES
        } else {
            QUOTE_BACKOFF
        };
        self.last_quote_attempt
            .is_none_or(|last| now.saturating_sub(last) >= backoff)
    }

    pub fn quote_is_stale(&self, symbol: &str, now: i64) -> bool {
        let Some(quote) = self.quotes.get(symbol) else {
            return true;
        };
        let market = instrument_for_id(symbol)
            .map(|instrument| instrument.venue())
            .unwrap_or(&MARKETS[0]);
        let max_age = if quote.source == Source::History {
            LIVE_QUOTE_AGE
        } else if market.is_open(now) {
            quote.refresh_age()
        } else {
            CLOSED_QUOTE_AGE
        };
        now.saturating_sub(quote.fetched) >= max_age
    }

    pub fn series_is_stale(&self, symbol: &str, view: View, now: i64) -> bool {
        if self.series(symbol, view).is_empty() {
            return true;
        }
        let last = self
            .history_attempts
            .get(&(symbol.to_string(), view))
            .copied()
            .unwrap_or(0);
        let market = instrument_for_id(symbol)
            .map(|instrument| instrument.venue())
            .unwrap_or(&MARKETS[0]);
        let live = market.is_open(now);
        let ttl = match view {
            View::Day if live => 2 * 60,
            View::Day => 30 * 60,
            View::Week if live => 15 * 60,
            View::Week => 6 * 60 * 60,
            View::Month => 6 * 60 * 60,
        };
        now.saturating_sub(last) >= ttl
    }

    pub fn can_start_history(&self, symbol: &str, view: View, now: i64) -> bool {
        if !self.enabled {
            return false;
        }
        let key = (symbol.to_string(), view);
        if self
            .history_started
            .get(&key)
            .is_some_and(|started| now.saturating_sub(*started) < 30)
        {
            return false;
        }
        self.history_attempts
            .get(&key)
            .is_none_or(|last| now.saturating_sub(*last) >= HISTORY_RETRY)
    }

    /// `Some(Some(id))` is a cached hit, `Some(None)` a remembered miss.
    pub fn resolved(&self, token: &str, now: i64) -> Option<Option<String>> {
        let entry = self.symbols.get(token)?;
        let ttl = if entry.id.is_some() {
            SYMBOL_TTL
        } else {
            SYMBOL_NEGATIVE_TTL
        };
        (now.saturating_sub(entry.at) < ttl).then(|| entry.id.clone())
    }

    pub fn can_start_resolution(&self, now: i64) -> bool {
        self.enabled
            && self
                .resolution_started
                .is_none_or(|started| now.saturating_sub(started) >= 30)
    }

    pub fn apply_resolution(
        &mut self,
        token: String,
        result: Result<Option<String>, String>,
        now: i64,
    ) {
        match result {
            Ok(id) => {
                self.resolution_started = None;
                self.symbols.insert(token, SymbolEntry { id, at: now });
                self.prune_symbols();
            }
            // Keep the in-flight marker as a retry backoff so a failing scanner is
            // not queried on every UI poll.
            Err(_) => self.resolution_started = Some(now),
        }
    }

    fn prune_symbols(&mut self) {
        if self.symbols.len() <= SYMBOL_LIMIT {
            return;
        }
        let mut items: Vec<(String, i64)> = self
            .symbols
            .iter()
            .map(|(token, entry)| (token.clone(), entry.at))
            .collect();
        items.sort_by_key(|(_, at)| *at);
        for (token, _) in items {
            if self.symbols.len() <= SYMBOL_LIMIT {
                break;
            }
            self.symbols.remove(&token);
        }
    }

    pub fn apply_quotes(&mut self, quotes: Vec<Quote>, succeeded: bool, now: i64) {
        self.quote_started = None;
        self.last_quote_attempt = Some(now);
        self.last_quote_success = Some(succeeded);
        if succeeded {
            self.quote_failures = 0;
        } else {
            self.quote_failures = self.quote_failures.saturating_add(1);
        }
        for quote in quotes {
            self.history.merge_quote(&quote, now);
            self.quotes.insert(quote.symbol.clone(), quote);
        }
    }

    pub fn apply_series(&mut self, series: Series, now: i64) {
        self.history_started.remove(&(series.symbol.clone(), series.view));
        self.history_attempts
            .insert((series.symbol.clone(), series.view), now);
        let Some(instrument) = instrument_for_id(&series.symbol) else {
            return;
        };
        self.history.merge_series(&instrument, &series, now);
        if self
            .quotes
            .get(&series.symbol)
            .is_none_or(|quote| quote.source == Source::History)
        {
            if let Some(quote) = self.history.synthetic_quote(&instrument, now) {
                self.quotes.insert(series.symbol.clone(), quote);
            }
        }
    }

    pub fn apply_series_error(&mut self, symbol: &str, view: View, now: i64) {
        self.history_started.remove(&(symbol.to_string(), view));
        self.history_attempts.insert((symbol.to_string(), view), now);
    }

    pub fn series(&self, symbol: &str, view: View) -> Vec<Point> {
        self.history.series(symbol, view)
    }

    pub fn quote(&self, symbol: &str) -> Option<&Quote> {
        self.quotes.get(symbol)
    }

    pub fn refresh_failed(&self) -> Option<bool> {
        self.last_quote_success.map(|succeeded| !succeeded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick::stocks::cache::DailyPoint;
    use crate::quick::stocks::instrument::{Instrument, InstrumentKind};

    fn instrument(id: &str) -> Instrument {
        instrument_for_id(id).expect("known test instrument")
    }

    #[test]
    fn resolution_cache_remembers_hits_and_misses() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
        assert!(state.resolved("AAPL", now).is_none());
        state.apply_resolution("AAPL".into(), Ok(Some("NASDAQ:AAPL".into())), now);
        assert_eq!(
            state.resolved("AAPL", now + 60),
            Some(Some("NASDAQ:AAPL".into()))
        );
        state.apply_resolution("NOPE".into(), Ok(None), now);
        assert_eq!(state.resolved("NOPE", now + 60), Some(None));
        assert!(state.resolved("NOPE", now + 11 * 60).is_none());
        assert!(state.resolved("AAPL", now + 31 * 24 * 60 * 60).is_none());
        state.resolution_started = Some(now);
        assert!(!state.can_start_resolution(now + 1));
        assert!(state.can_start_resolution(now + 31));
    }

    #[test]
    fn state_backoff_and_inflight_rules_are_deterministic() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
        assert!(state.can_start_quote(now, false));
        state.quote_started = Some(now);
        assert!(!state.can_start_quote(now, false));
        assert!(state.can_start_quote(now + 31, false), "a stuck worker is abandoned after 30s");
        state.quote_started = None;
        state.last_quote_attempt = Some(now);
        assert!(!state.can_start_quote(now + 1, false));
        assert!(state.can_start_quote(now + 1, true));
        assert!(state.can_start_quote(now + QUOTE_BACKOFF, false));

        state.quote_failures = 3;
        state.last_quote_attempt = Some(now);
        assert!(!state.can_start_quote(now + QUOTE_BACKOFF, false));
        assert!(state.can_start_quote(now + QUOTE_BACKOFF_AFTER_FAILURES, false));

        assert!(state.can_start_history("EGX:EGX70EWI", View::Month, now));
        state.history_started.insert(("EGX:EGX70EWI".into(), View::Month), now);
        assert!(!state.can_start_history("EGX:EGX70EWI", View::Month, now));
        assert!(state.can_start_history("EGX:EGX70EWI", View::Month, now + 31));
        state.history_started.remove(&("EGX:EGX70EWI".into(), View::Month));
        state.history_attempts.insert(("EGX:EGX70EWI".into(), View::Month), now);
        assert!(!state.can_start_history("EGX:EGX70EWI", View::Month, now + HISTORY_RETRY - 1));
        assert!(state.can_start_history("EGX:EGX70EWI", View::Month, now + HISTORY_RETRY));
    }

    #[test]
    fn quote_staleness_uses_live_and_closed_ttls() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
        assert!(state.quote_is_stale("EGX:EGX70EWI", now));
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
            delay_seconds: None,
            market_time: Some(1_794_485_700),
            source: Source::TradingView,
            fetched: now,
        };
        state.quotes.insert("EGX:EGX70EWI".into(), quote);
        assert!(!state.quote_is_stale("EGX:EGX70EWI", now + LIVE_QUOTE_AGE - 1));
        assert!(state.quote_is_stale("EGX:EGX70EWI", now + LIVE_QUOTE_AGE));
    }

    #[test]
    fn state_applies_quotes_and_series_without_threads() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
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
            delay_seconds: None,
            market_time: Some(1_794_485_700),
            source: Source::TradingView,
            fetched: now,
        };
        state.quote_started = Some(now - 1);
        state.apply_quotes(vec![quote], true, now);
        assert!(state.quote_started.is_none());
        assert_eq!(state.last_quote_success, Some(true));
        assert!(state.quote("EGX:EGX70EWI").is_some());

        state
            .history_started
            .insert(("EGX:EGX70EWI".into(), View::Month), now - 1);
        state.apply_series(
            Series {
                symbol: "EGX:EGX70EWI".into(),
                view: View::Month,
                points: vec![Point { ts: 1_794_470_400, close: 18_527.4 }],
            },
            now,
        );
        assert!(!state.history_started.contains_key(&("EGX:EGX70EWI".into(), View::Month)));
        assert!(!state.series("EGX:EGX70EWI", View::Month).is_empty());
    }

    #[test]
    fn synthetic_quotes_are_refreshed_while_real_quotes_use_the_closed_ttl() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
        let mut history = History::default();
        let entry = history.instruments.entry("EGX:COMI".into()).or_default();
        entry.daily.push(DailyPoint { date: "2026-11-12".into(), ts: 1_794_470_400, close: 128.75 });
        state.history = history;
        state
            .quotes
            .insert("EGX:COMI".into(), state.history.synthetic_quote(&instrument("EGX:COMI"), now).unwrap());
        assert!(!state.quote_is_stale("EGX:COMI", now + 59));
        assert!(state.quote_is_stale("EGX:COMI", now + 60));
    }

    #[test]
    fn applying_a_series_fills_a_missing_quote_from_saved_history() {
        let now = 1_794_486_302;
        let mut state = StockState { enabled: true, ..Default::default() };
        state.apply_series(
            Series {
                symbol: "EGX:EGX70EWI".into(),
                view: View::Month,
                points: vec![
                    Point { ts: 1_794_380_000, close: 100.0 },
                    Point { ts: 1_794_470_400, close: 110.0 },
                ],
            },
            now,
        );
        let quote = state.quotes.get("EGX:EGX70EWI").expect("synthetic quote");
        assert_eq!(quote.price, 110.0);
        assert_eq!(quote.source, Source::History);
        assert_eq!(quote.currency, "pts");
    }
}
