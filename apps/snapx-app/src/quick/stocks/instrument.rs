//! Instruments and their canonical ids.
//!
//! A canonical id is the TradingView symbol (`VENUE:TICKER`), which both providers
//! accept and which survives cache reloads without a lookup table.

use serde::{Deserialize, Serialize};

use super::market::{Market, MARKETS};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstrumentKind {
    Index,
    #[default]
    Stock,
    Commodity,
    Etf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrument {
    /// Canonical id and TradingView symbol, e.g. `NASDAQ:AAPL` or `EGX:EGX70EWI`.
    pub id: String,
    pub yahoo: Option<String>,
    pub name: String,
    pub kind: InstrumentKind,
    /// TradingView venue id, e.g. `EGX`.
    pub market: &'static str,
}

impl Instrument {
    pub fn venue(&self) -> &'static Market {
        Market::get(self.market).unwrap_or(&super::market::MARKETS[0])
    }
}

/// User-facing spellings for instruments that are not `VENUE:TICKER`.
const ALIASES: &[(&str, &str)] = &[
    ("EGX30", "EGX:EGX30"),
    ("CASE30", "EGX:EGX30"),
    ("EGX30PR", "EGX:EGX30"),
    ("EGX30PRICE", "EGX:EGX30"),
    ("EGX30CAP", "EGX:EGX30CAPPED"),
    ("EGX30CAPPED", "EGX:EGX30CAPPED"),
    ("EGX70", "EGX:EGX70EWI"),
    ("EGX70EWI", "EGX:EGX70EWI"),
    ("EGX100", "EGX:EGX100EWI"),
    ("EGX100EWI", "EGX:EGX100EWI"),
    ("EGX33", "EGX:SHARIAH"),
    ("EGX33SHARIAH", "EGX:SHARIAH"),
    ("EGXSHARIAH", "EGX:SHARIAH"),
    ("SHARIAH", "EGX:SHARIAH"),
    ("GOLD", "TVC:GOLD"),
    ("XAU", "TVC:GOLD"),
    ("XAUUSD", "TVC:GOLD"),
    ("GOLDSPOT", "TVC:GOLD"),
    ("SILVER", "TVC:SILVER"),
    ("XAG", "TVC:SILVER"),
    ("XAGUSD", "TVC:SILVER"),
    ("SILVERSPOT", "TVC:SILVER"),
    ("SPX", "SP:SPX"),
    ("SP500", "SP:SPX"),
    ("S&P500", "SP:SPX"),
    ("GSPC", "SP:SPX"),
    ("^GSPC", "SP:SPX"),
    ("NDX", "NASDAQ:NDX"),
    ("NASDAQ100", "NASDAQ:NDX"),
    ("DJI", "DJ:DJI"),
    ("DOW", "DJ:DJI"),
    ("DOWJONES", "DJ:DJI"),
    ("DAX", "XETR:DAX"),
    ("FTSE", "TVC:UKX"),
    ("NIKKEI", "TVC:NI225"),
    ("NIKKEI225", "TVC:NI225"),
    ("HSI", "TVC:HSI"),
    ("NIFTY", "NSE:NIFTY"),
    ("SENSEX", "BSE:SENSEX"),
    ("KOSPI", "KRX:KOSPI"),
    ("TASI", "TADAWUL:TASI"),
    ("IBOV", "BMFBOVESPA:IBOV"),
    ("TSX", "TSX:TSX"),
    ("TAIEX", "TWSE:TAIEX"),
    ("DFMGI", "DFM:DFMGI"),
    ("GNRI", "QSE:GNRI"),
];

pub(crate) fn alias_target(token: &str) -> Option<&'static str> {
    ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(token))
        .map(|(_, target)| *target)
}

/// Gold and silver in USD per troy ounce.
pub fn commodity_instruments() -> Vec<Instrument> {
    vec![
        Instrument {
            id: "TVC:GOLD".into(),
            yahoo: Some("GC=F".into()),
            name: "Gold".into(),
            kind: InstrumentKind::Commodity,
            market: "TVC",
        },
        Instrument {
            id: "TVC:SILVER".into(),
            yahoo: Some("SI=F".into()),
            name: "Silver".into(),
            kind: InstrumentKind::Commodity,
            market: "TVC",
        },
    ]
}

/// The indices the lane knows without a provider round trip.
pub fn default_instruments() -> Vec<Instrument> {
    vec![
        Instrument {
            id: "EGX:EGX30".into(),
            yahoo: Some("^CASE30".into()),
            name: "EGX 30".into(),
            kind: InstrumentKind::Index,
            market: "EGX",
        },
        Instrument {
            id: "EGX:EGX70EWI".into(),
            yahoo: Some("^EGX70EWI.CA".into()),
            name: "EGX 70 EWI".into(),
            kind: InstrumentKind::Index,
            market: "EGX",
        },
        Instrument {
            id: "EGX:EGX100EWI".into(),
            yahoo: Some("^EGX100EWI.CA".into()),
            name: "EGX 100 EWI".into(),
            kind: InstrumentKind::Index,
            market: "EGX",
        },
        Instrument {
            id: "EGX:SHARIAH".into(),
            yahoo: Some("^SHARIAH.CA".into()),
            name: "EGX 33 Shariah".into(),
            kind: InstrumentKind::Index,
            market: "EGX",
        },
        Instrument {
            id: "EGX:EGX30CAPPED".into(),
            yahoo: Some("^EGX30CAPPED.CA".into()),
            name: "EGX 30 Capped".into(),
            kind: InstrumentKind::Index,
            market: "EGX",
        },
    ]
}

/// Major indices with explicit Yahoo spellings. A venue row only carries a suffix
/// for ordinary tickers, which is wrong for indices.
pub(crate) fn global_benchmarks() -> Vec<Instrument> {
    let index = |id: &str, name: &str, yahoo: Option<&str>| Instrument {
        id: id.into(),
        yahoo: yahoo.map(str::to_string),
        name: name.into(),
        kind: InstrumentKind::Index,
        market: {
            let venue = id.split_once(':').map(|(venue, _)| venue).unwrap_or("US");
            MARKETS
                .iter()
                .find(|market| market.id.eq_ignore_ascii_case(venue))
                .map(|market| market.id)
                .unwrap_or("US")
        },
    };
    vec![
        index("SP:SPX", "S&P 500", Some("^GSPC")),
        index("NASDAQ:NDX", "NASDAQ 100", Some("^NDX")),
        index("DJ:DJI", "Dow Jones Industrial Average", Some("^DJI")),
        index("XETR:DAX", "DAX", Some("^GDAXI")),
        index("TVC:UKX", "FTSE 100", Some("^FTSE")),
        index("TVC:NI225", "Nikkei 225", Some("^N225")),
        index("TVC:HSI", "Hang Seng", Some("^HSI")),
        index("NSE:NIFTY", "Nifty 50", Some("^NSEI")),
        index("BSE:SENSEX", "BSE Sensex", Some("^BSESN")),
        index("KRX:KOSPI", "KOSPI", Some("^KS11")),
        index("TADAWUL:TASI", "Tadawul All Share", Some("^TASI.SR")),
        index("TSX:TSX", "S&P/TSX Composite", Some("^GSPTSE")),
        index("BMFBOVESPA:IBOV", "Ibovespa", Some("^BVSP")),
        index("TWSE:TAIEX", "Taiwan Weighted", Some("^TWII")),
        index("DFM:DFMGI", "Dubai Financial Market General", None),
        index("QSE:GNRI", "Qatar General", None),
    ]
}

pub(crate) fn catalog() -> Vec<Instrument> {
    default_instruments()
        .into_iter()
        .chain(global_benchmarks())
        .chain(commodity_instruments())
        .collect()
}

/// Instruments refreshed at startup: the home market's benchmarks and spot metals.
pub fn benchmarks_for(home: &str) -> Vec<Instrument> {
    let mut instruments: Vec<Instrument> = Market::by_country_code(home)
        .into_iter()
        .flat_map(|market| market.benchmarks.iter())
        .filter_map(|id| instrument_for_id(id))
        .collect();
    instruments.extend(commodity_instruments());
    instruments.dedup_by(|left, right| left.id == right.id);
    instruments
}

/// Resolve a canonical id or a known alias. `None` means the venue is unknown.
pub fn instrument_for_id(id: &str) -> Option<Instrument> {
    let id = id.trim();
    if let Some(found) = catalog()
        .into_iter()
        .find(|instrument| instrument.id.eq_ignore_ascii_case(id))
    {
        return Some(found);
    }
    if let Some(target) = alias_target(id) {
        return catalog()
            .into_iter()
            .find(|instrument| instrument.id == target);
    }
    let (venue, ticker) = id.split_once(':')?;
    let market = Market::get(venue)?;
    let ticker = ticker.to_ascii_uppercase();
    if ticker.is_empty() {
        return None;
    }
    Some(Instrument {
        id: format!("{}:{ticker}", market.id),
        yahoo: market.yahoo_ticker(&ticker),
        name: ticker,
        kind: InstrumentKind::Stock,
        market: market.id,
    })
}

/// Map a version-1 cache key (`COMI`, `EGX70`, `XAU`) to a canonical id.
pub fn migrate_legacy_id(id: &str) -> String {
    if let Some(instrument) = instrument_for_id(id) {
        return instrument.id;
    }
    format!("EGX:{}", id.trim().to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ids_round_trip() {
        let comi = instrument_for_id("EGX:COMI").unwrap();
        assert_eq!(comi.id, "EGX:COMI");
        assert_eq!(comi.market, "EGX");
        assert_eq!(comi.yahoo.as_deref(), Some("COMI.CA"));
        assert_eq!(comi.kind, InstrumentKind::Stock);

        let gold = instrument_for_id("TVC:GOLD").unwrap();
        assert_eq!(gold.kind, InstrumentKind::Commodity);
        assert_eq!(gold.market, "TVC");

        assert!(instrument_for_id("NOPE:AAPL").is_none());
        assert!(instrument_for_id("no colon").is_none());
    }

    #[test]
    fn aliases_resolve_to_the_tradingview_symbol() {
        assert_eq!(instrument_for_id("EGX70").unwrap().id, "EGX:EGX70EWI");
        assert_eq!(instrument_for_id("shariah").unwrap().id, "EGX:SHARIAH");
        assert_eq!(instrument_for_id("xauusd").unwrap().id, "TVC:GOLD");
        assert_eq!(instrument_for_id("egx:comi").unwrap().id, "EGX:COMI");
    }

    #[test]
    fn legacy_ids_migrate_without_losing_venue() {
        assert_eq!(migrate_legacy_id("COMI"), "EGX:COMI");
        assert_eq!(migrate_legacy_id("EGX70"), "EGX:EGX70EWI");
        assert_eq!(migrate_legacy_id("XAU"), "TVC:GOLD");
        assert_eq!(migrate_legacy_id("EGX:COMI"), "EGX:COMI");
        assert_eq!(migrate_legacy_id("TVC:GOLD"), "TVC:GOLD");
    }
}
