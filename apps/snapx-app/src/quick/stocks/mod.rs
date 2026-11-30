//! Quotes and history for the quick launcher's `stocks:` lane.
//!
//! Quotes come from TradingView's keyless delayed screener. History comes from its
//! public chart WebSocket, with Yahoo Finance as a fallback. Everything is cached on
//! disk: a missing provider never removes the last good answer.
//!
//! The lane owns a `stocks:<symbol>` query; it never falls through to file search once
//! a symbol is present. Parsing and formatting are pure; network work runs on worker
//! threads and reports back through `StockEvent`.

mod cache;
mod instrument;
mod market;
mod provider;
mod query;
mod state;

pub use cache::{
    DailyPoint, History, HistoryEntry, Point, Quote, Series, Source, StockStore, DAILY_LIMIT,
    INTRADAY_LIMIT, INSTRUMENT_LIMIT,
};
pub use instrument::{
    benchmarks_for, commodity_instruments, default_instruments, instrument_for_id,
    migrate_legacy_id, Instrument, InstrumentKind,
};
pub use market::{market_live, now_secs, Market, VenueKind, MARKETS};
pub use provider::{LiveProvider, StockProvider};
pub use query::{parse_query, parse_query_with_home, StockError, StockQuery, Target, View};
pub use state::{
    StockEvent, StockState, CLOSED_QUOTE_AGE, LIVE_QUOTE_AGE, STARTUP_QUOTE_AGE,
};

#[cfg(test)]
mod tests;
