//! Quote and history providers. Production uses `LiveProvider`; tests inject fixtures.

use std::collections::HashSet;
use std::time::Duration;

use super::cache::{Quote, Series};
use super::instrument::Instrument;
use super::market::now_secs;
use super::query::View;

pub(crate) const USER_AGENT: &str = "Snapx/1.0";
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const YAHOO_TIMEOUT: Duration = Duration::from_secs(4);
pub(crate) const MAX_BODY: u64 = 4 * 1024 * 1024;

pub(crate) mod tradingview;
pub(crate) mod yahoo;

/// Quote and history provider. Production uses `LiveProvider`; tests inject fixtures.
pub trait StockProvider: Send + Sync {
    fn quotes(&self, instruments: &[Instrument]) -> Result<Vec<Quote>, String>;
    fn series(&self, instrument: &Instrument, view: View) -> Result<Series, String>;
    /// Pick the first candidate the provider knows. `Ok(None)` means none matched.
    fn resolve(&self, _candidates: &[String]) -> Result<Option<String>, String> {
        Err("symbol resolution is not supported".into())
    }
}

pub struct LiveProvider;

impl StockProvider for LiveProvider {
    fn quotes(&self, instruments: &[Instrument]) -> Result<Vec<Quote>, String> {
        let now = now_secs();
        let mut quotes = tradingview::tv_quotes(instruments, now).unwrap_or_default();
        let found: HashSet<String> = quotes.iter().map(|quote| quote.symbol.clone()).collect();
        for instrument in instruments {
            if found.contains(&instrument.id) {
                continue;
            }
            if let Some(quote) = yahoo::yahoo_quote(instrument, now) {
                quotes.push(quote);
            }
        }
        if quotes.is_empty() {
            Err("No quote from TradingView or Yahoo".into())
        } else {
            Ok(quotes)
        }
    }

    fn resolve(&self, candidates: &[String]) -> Result<Option<String>, String> {
        tradingview::probe_symbols(candidates)
    }

    fn series(&self, instrument: &Instrument, view: View) -> Result<Series, String> {
        match tradingview::tv_series(instrument, view) {
            Ok(series) => Ok(series),
            Err(tv_error) => yahoo::yahoo_series(instrument, view)
                .map_err(|yahoo_error| format!("TradingView: {tv_error}; Yahoo: {yahoo_error}")),
        }
    }
}
