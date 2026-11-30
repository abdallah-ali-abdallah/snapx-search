//! The `stocks:<symbol> [view]` grammar and its pure parsing rules.
//!
//! `VENUE:TICKER` is direct. `COUNTRY:TICKER` and bare tickers may match several
//! venues; those return `Target::Ambiguous` and the launcher resolves them through
//! one scanner probe, then caches the answer.

use serde::{Deserialize, Serialize};

use super::instrument::{alias_target, catalog, instrument_for_id, Instrument};
use super::market::{Market, VenueKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Day,
    Week,
    Month,
}

impl View {
    pub fn label(self) -> &'static str {
        match self {
            Self::Day => "1D",
            Self::Week => "1W",
            Self::Month => "1M",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }

    pub fn resolution(self) -> &'static str {
        match self {
            Self::Day => "15",
            Self::Week => "60",
            Self::Month => "1D",
        }
    }

    pub fn bars(self) -> usize {
        40
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "1d" | "day" | "today" => Some(Self::Day),
            "1w" | "week" | "weekly" => Some(Self::Week),
            "1m" | "month" | "monthly" => Some(Self::Month),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockQuery {
    pub instrument: Instrument,
    pub view: View,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Resolved(StockQuery),
    /// The ticker exists on several venues; one scanner probe picks the first hit.
    Ambiguous {
        token: String,
        candidates: Vec<Instrument>,
        view: View,
    },
}

impl Target {
    pub fn instrument(&self) -> Option<&Instrument> {
        match self {
            Self::Resolved(query) => Some(&query.instrument),
            Self::Ambiguous { .. } => None,
        }
    }

    pub fn view(&self) -> View {
        match self {
            Self::Resolved(query) => query.view,
            Self::Ambiguous { view, .. } => *view,
        }
    }

    pub fn resolved(&self) -> Option<&StockQuery> {
        match self {
            Self::Resolved(query) => Some(query),
            Self::Ambiguous { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StockError {
    Empty,
    InvalidSymbol(String),
    TooLong(String),
}

/// Parse with the default home market. The launcher uses `parse_query_with_home`.
pub fn parse_query(text: &str) -> Option<Result<Target, StockError>> {
    parse_query_with_home(text, "EGX")
}

/// Parse a launcher query. `None` means this is not a stock query at all.
/// `Some(Err(..))` means the stock lane owns the query and must show the error.
pub fn parse_query_with_home(text: &str, home: &str) -> Option<Result<Target, StockError>> {
    let trimmed = text.trim();
    let tail = strip_prefix_ci(trimmed, "stocks:")
        .or_else(|| strip_prefix_ci(trimmed, "stock:"))
        .or_else(|| strip_prefix_ci(trimmed, "st:"))?;
    let mut tokens: Vec<&str> = tail.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let view = tokens
        .last()
        .and_then(|token| View::parse(token))
        .map(|view| {
            tokens.pop();
            view
        })
        .unwrap_or(View::Day);
    let raw = tokens.join("");
    if raw.is_empty() {
        return None;
    }
    let token = normalize_token(&raw);
    if token.is_empty() || token.len() > 24 {
        return Some(Err(StockError::InvalidSymbol(raw)));
    }
    if let Some(instrument) = known_instrument(&token) {
        return Some(Ok(Target::Resolved(StockQuery { instrument, view })));
    }
    if let Some((prefix, ticker)) = token.split_once(':') {
        if !valid_ticker(ticker) {
            return Some(Err(StockError::InvalidSymbol(raw)));
        }
        if let Some(market) = Market::get(prefix) {
            return Some(
                instrument_for_market(market, ticker)
                    .map(|instrument| Target::Resolved(StockQuery { instrument, view }))
                    .ok_or(StockError::InvalidSymbol(raw)),
            );
        }
        let markets = Market::by_country_code(prefix);
        if markets.is_empty() {
            return Some(Err(StockError::InvalidSymbol(raw)));
        }
        return Some(resolve_candidates(markets, ticker, view, &raw));
    }
    if let Some((ticker, market)) = split_yahoo_suffix(&token) {
        if valid_ticker(ticker) {
            return Some(
                instrument_for_market(market, ticker)
                    .map(|instrument| Target::Resolved(StockQuery { instrument, view }))
                    .ok_or(StockError::InvalidSymbol(raw)),
            );
        }
    }
    if !valid_ticker(&token) {
        return Some(Err(StockError::InvalidSymbol(raw)));
    }
    Some(resolve_candidates(
        Market::bare_candidates(home),
        &token,
        view,
        &raw,
    ))
}

fn resolve_candidates(
    markets: Vec<&'static Market>,
    ticker: &str,
    view: View,
    raw: &str,
) -> Result<Target, StockError> {
    let candidates: Vec<Instrument> = markets
        .into_iter()
        .filter(|market| market.kind == VenueKind::Exchange)
        .filter_map(|market| instrument_for_market(market, ticker))
        .collect();
    match candidates.len() {
        0 => Err(StockError::InvalidSymbol(raw.to_string())),
        1 => Ok(Target::Resolved(StockQuery {
            instrument: candidates.into_iter().next().expect("one candidate"),
            view,
        })),
        _ => Ok(Target::Ambiguous {
            token: ticker.to_string(),
            candidates,
            view,
        }),
    }
}

fn instrument_for_market(market: &'static Market, ticker: &str) -> Option<Instrument> {
    instrument_for_id(&format!("{}:{}", market.id, ticker))
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

fn normalize_token(input: &str) -> String {
    let mut text = input.trim();
    if let Some(rest) = text.strip_prefix('^') {
        text = rest;
    }
    text.chars()
        .filter(|ch| !matches!(ch, ' ' | '_' | '/'))
        .flat_map(char::to_uppercase)
        .collect()
}

fn valid_ticker(ticker: &str) -> bool {
    !ticker.is_empty()
        && ticker.len() <= 20
        && ticker
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '&' | '-'))
}

/// Yahoo spellings that name a venue directly, e.g. `VOD.L` or `COMI.CA`.
const YAHOO_SUFFIXES: &[(&str, &str)] = &[
    (".CA", "EGX"),
    (".L", "LSE"),
    (".DE", "XETR"),
    (".PA", "EURONEXT"),
    (".AS", "EURONEXT"),
    (".BR", "EURONEXT"),
    (".LS", "EURONEXT"),
    (".SW", "SIX"),
    (".VI", "VIE"),
    (".MI", "MIL"),
    (".MC", "BME"),
    (".ST", "OMXSTO"),
    (".OL", "OSL"),
    (".CO", "OMXCOP"),
    (".HE", "OMXHEX"),
    (".WA", "GPW"),
    (".RO", "BVB"),
    (".AT", "ATHEX"),
    (".IS", "BIST"),
    (".TA", "TASE"),
    (".SR", "TADAWUL"),
    (".AE", "DFM"),
    (".QA", "QSE"),
    (".KW", "KSE"),
    (".BH", "BAHRAIN"),
    (".OM", "MSX"),
    (".MA", "CSEMA"),
    (".TN", "BVMT"),
    (".JO", "JSE"),
    (".KE", "NSEKE"),
    (".NS", "NSE"),
    (".BO", "BSE"),
    (".PK", "PSX"),
    (".SS", "SSE"),
    (".SZ", "SZSE"),
    (".HK", "HKEX"),
    (".TW", "TWSE"),
    (".T", "TSE"),
    (".KS", "KRX"),
    (".SI", "SGX"),
    (".KL", "MYX"),
    (".BK", "SET"),
    (".JK", "IDX"),
    (".PS", "PSE"),
    (".VN", "HOSE"),
    (".AX", "ASX"),
    (".NZ", "NZX"),
    (".TO", "TSX"),
    (".V", "TSXV"),
    (".SA", "BMFBOVESPA"),
    (".MX", "BMV"),
];

fn split_yahoo_suffix(token: &str) -> Option<(&str, &'static Market)> {
    let (suffix, market) = YAHOO_SUFFIXES
        .iter()
        .filter(|(suffix, _)| token.len() > suffix.len() && token.ends_with(suffix))
        .max_by_key(|(suffix, _)| suffix.len())?;
    let ticker = &token[..token.len() - suffix.len()];
    Some((ticker, Market::get(market)?))
}

fn known_instrument(symbol: &str) -> Option<Instrument> {
    let target = alias_target(symbol).unwrap_or(symbol);
    catalog()
        .into_iter()
        .find(|item| item.id.eq_ignore_ascii_case(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(text: &str) -> StockQuery {
        match parse_query(text).unwrap().unwrap() {
            Target::Resolved(query) => query,
            other => panic!("expected a resolved target, got {other:?}"),
        }
    }

    fn ambiguous(text: &str) -> (String, Vec<String>) {
        match parse_query(text).unwrap().unwrap() {
            Target::Ambiguous { token, candidates, .. } => {
                (token, candidates.into_iter().map(|item| item.id).collect())
            }
            other => panic!("expected an ambiguous target, got {other:?}"),
        }
    }

    #[test]
    fn aliases_and_direct_venues_resolve_without_a_probe() {
        assert_eq!(resolved("st: EGX70").instrument.id, "EGX:EGX70EWI");
        assert_eq!(resolved("st: gold").instrument.id, "TVC:GOLD");
        assert_eq!(resolved("st: SPX").instrument.id, "SP:SPX");
        assert_eq!(resolved("st: S&P500").instrument.id, "SP:SPX");
        assert_eq!(resolved("st: NASDAQ:AAPL").instrument.id, "NASDAQ:AAPL");
        assert_eq!(resolved("st: LSE:VOD").instrument.id, "LSE:VOD");
        assert_eq!(resolved("st: VOD.L").instrument.id, "LSE:VOD");
        assert_eq!(resolved("st: COMI.CA").instrument.id, "EGX:COMI");
        assert_eq!(resolved("st: JP:7203").instrument.id, "TSE:7203");
    }

    #[test]
    fn bare_tickers_offer_home_then_us_candidates() {
        let (token, candidates) = ambiguous("st: AAPL");
        assert_eq!(token, "AAPL");
        assert_eq!(candidates[0], "EGX:AAPL");
        assert!(candidates.contains(&"NASDAQ:AAPL".to_string()));
        assert!(candidates.contains(&"NYSE:AAPL".to_string()));
    }

    #[test]
    fn the_home_market_is_the_first_bare_candidate() {
        let Target::Ambiguous { candidates, .. } =
            parse_query_with_home("st: SAP", "XETR").unwrap().unwrap()
        else {
            panic!("expected an ambiguous target");
        };
        assert_eq!(candidates[0].id, "XETR:SAP");
        assert!(candidates.iter().any(|instrument| instrument.id == "NASDAQ:SAP"));
    }

    #[test]
    fn country_prefixes_expand_to_exchange_candidates() {
        let (_, candidates) = ambiguous("st: US:AAPL");
        assert_eq!(candidates, vec!["NASDAQ:AAPL", "NYSE:AAPL", "AMEX:AAPL"]);
        assert_eq!(resolved("st: DE:SAP").instrument.id, "XETR:SAP");
        let (_, candidates) = ambiguous("st: AE:EMAAR");
        assert_eq!(candidates, vec!["DFM:EMAAR", "ADX:EMAAR"]);
        assert_eq!(resolved("st: GB:VOD").instrument.id, "LSE:VOD");
    }

    #[test]
    fn invalid_input_stays_an_exclusive_error() {
        assert!(matches!(parse_query("stocks: ???"), Some(Err(StockError::InvalidSymbol(_)))));
        assert!(matches!(parse_query("stocks: NOPE:AAPL"), Some(Err(StockError::InvalidSymbol(_)))));
        assert!(matches!(
            parse_query("stocks: THISISWAYTOOLONGSYMBOLNAME"),
            Some(Err(StockError::InvalidSymbol(_)))
        ));
        assert!(parse_query("stocks:").is_none());
        assert!(parse_query("st:").is_none());
        assert!(parse_query("stocks to buy").is_none());
    }
}
