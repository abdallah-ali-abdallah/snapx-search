//! Exchange metadata: timezone, currency, weekday mask, session windows and the
//! instruments that make a useful startup refresh.
//!
//! Adding a market is one `market!` row plus its country group. Providers read
//! `Instrument` only; nothing outside this module branches on a country.

use chrono::{Datelike, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

/// Monday..Sunday bits, Monday lowest.
pub const MON: u8 = 1 << 0;
pub const TUE: u8 = 1 << 1;
pub const WED: u8 = 1 << 2;
pub const THU: u8 = 1 << 3;
pub const FRI: u8 = 1 << 4;
pub const SUN: u8 = 1 << 6;

pub const MON_FRI: u8 = MON | TUE | WED | THU | FRI;
pub const SUN_THU: u8 = SUN | MON | TUE | WED | THU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VenueKind {
    Exchange,
    Index,
    Commodity,
}

#[derive(Debug)]
pub struct Market {
    /// TradingView venue code; also the prefix of every canonical instrument id.
    pub id: &'static str,
    pub name: &'static str,
    /// Primary country; country groups live in `COUNTRY_GROUPS`.
    pub country: &'static str,
    pub tz: Tz,
    /// Fallback when the provider omits a currency.
    pub currency: &'static str,
    pub weekdays: u8,
    /// Local minutes since midnight. A market may have a lunch break.
    pub sessions: &'static [(u16, u16)],
    pub yahoo_suffix: Option<&'static str>,
    /// Order inside a country group; lower wins when resolving a bare ticker.
    pub priority: u8,
    pub kind: VenueKind,
    /// Canonical ids refreshed at startup and protected from eviction.
    pub benchmarks: &'static [&'static str],
}

macro_rules! market {
    ($id:literal, $name:literal, $country:literal, $tz:expr, $currency:literal,
     $weekdays:expr, $sessions:expr, $suffix:expr, $priority:literal, $kind:ident,
     $benchmarks:expr) => {
        Market {
            id: $id,
            name: $name,
            country: $country,
            tz: $tz,
            currency: $currency,
            weekdays: $weekdays,
            sessions: $sessions,
            yahoo_suffix: $suffix,
            priority: $priority,
            kind: VenueKind::$kind,
            benchmarks: $benchmarks,
        }
    };
}

pub const MARKETS: &[Market] = &[
    market!("EGX", "Egyptian Exchange", "EG", chrono_tz::Africa::Cairo, "EGP", SUN_THU,
        &[(10 * 60, 14 * 60 + 30)], Some(".CA"), 0, Exchange,
        &["EGX:EGX30", "EGX:EGX70EWI", "EGX:EGX100EWI", "EGX:SHARIAH", "EGX:EGX30CAPPED"]),
    market!("NASDAQ", "NASDAQ", "US", chrono_tz::America::New_York, "USD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], Some(""), 0, Exchange, &["NASDAQ:NDX"]),
    market!("NYSE", "New York Stock Exchange", "US", chrono_tz::America::New_York, "USD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], Some(""), 1, Exchange, &[]),
    market!("AMEX", "NYSE American", "US", chrono_tz::America::New_York, "USD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], Some(""), 2, Exchange, &[]),
    market!("SP", "S&P Dow Jones indices", "US", chrono_tz::America::New_York, "USD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], None, 3, Index, &["SP:SPX"]),
    market!("DJ", "Dow Jones indices", "US", chrono_tz::America::New_York, "USD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], None, 4, Index, &["DJ:DJI"]),
    market!("TVC", "TradingView commodities", "", chrono_tz::UTC, "USD", MON_FRI,
        &[(0, 24 * 60)], None, 0, Commodity, &["TVC:GOLD", "TVC:SILVER"]),
    market!("TSX", "Toronto Stock Exchange", "CA", chrono_tz::America::Toronto, "CAD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], Some(".TO"), 0, Exchange, &["TSX:TSX"]),
    market!("TSXV", "TSX Venture Exchange", "CA", chrono_tz::America::Toronto, "CAD", MON_FRI,
        &[(9 * 60 + 30, 16 * 60)], Some(".V"), 1, Exchange, &[]),
    market!("BMV", "Bolsa Mexicana de Valores", "MX", chrono_tz::America::Mexico_City, "MXN", MON_FRI,
        &[(8 * 60 + 30, 15 * 60)], Some(".MX"), 0, Exchange, &[]),
    market!("BMFBOVESPA", "B3", "BR", chrono_tz::America::Sao_Paulo, "BRL", MON_FRI,
        &[(10 * 60, 17 * 60)], Some(".SA"), 0, Exchange, &["BMFBOVESPA:IBOV"]),
    market!("LSE", "London Stock Exchange", "GB", chrono_tz::Europe::London, "GBX", MON_FRI,
        &[(8 * 60, 16 * 60 + 30)], Some(".L"), 0, Exchange, &[]),
    market!("XETR", "Xetra", "DE", chrono_tz::Europe::Berlin, "EUR", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".DE"), 0, Exchange, &["XETR:DAX"]),
    market!("EURONEXT", "Euronext", "EU", chrono_tz::Europe::Paris, "EUR", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".PA"), 0, Exchange, &[]),
    market!("SIX", "SIX Swiss Exchange", "CH", chrono_tz::Europe::Zurich, "CHF", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".SW"), 0, Exchange, &[]),
    market!("VIE", "Wiener Börse", "AT", chrono_tz::Europe::Vienna, "EUR", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".VI"), 0, Exchange, &[]),
    market!("MIL", "Borsa Italiana", "IT", chrono_tz::Europe::Rome, "EUR", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".MI"), 0, Exchange, &[]),
    market!("BME", "Bolsa de Madrid", "ES", chrono_tz::Europe::Madrid, "EUR", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".MC"), 0, Exchange, &[]),
    market!("OMXSTO", "Nasdaq Stockholm", "SE", chrono_tz::Europe::Stockholm, "SEK", MON_FRI,
        &[(9 * 60, 17 * 60 + 30)], Some(".ST"), 0, Exchange, &[]),
    market!("OSL", "Oslo Børs", "NO", chrono_tz::Europe::Oslo, "NOK", MON_FRI,
        &[(9 * 60, 16 * 60 + 30)], Some(".OL"), 0, Exchange, &[]),
    market!("OMXCOP", "Nasdaq Copenhagen", "DK", chrono_tz::Europe::Copenhagen, "DKK", MON_FRI,
        &[(9 * 60, 17 * 60)], Some(".CO"), 0, Exchange, &[]),
    market!("OMXHEX", "Nasdaq Helsinki", "FI", chrono_tz::Europe::Helsinki, "EUR", MON_FRI,
        &[(10 * 60, 18 * 60 + 30)], Some(".HE"), 0, Exchange, &[]),
    market!("GPW", "Warsaw Stock Exchange", "PL", chrono_tz::Europe::Warsaw, "PLN", MON_FRI,
        &[(9 * 60, 17 * 60)], Some(".WA"), 0, Exchange, &[]),
    market!("BVB", "Bucharest Stock Exchange", "RO", chrono_tz::Europe::Bucharest, "RON", MON_FRI,
        &[(10 * 60, 18 * 60)], Some(".RO"), 0, Exchange, &[]),
    market!("ATHEX", "Athens Exchange", "GR", chrono_tz::Europe::Athens, "EUR", MON_FRI,
        &[(10 * 60 + 15, 17 * 60 + 20)], Some(".AT"), 0, Exchange, &[]),
    market!("BIST", "Borsa Istanbul", "TR", chrono_tz::Europe::Istanbul, "TRY", MON_FRI,
        &[(10 * 60, 18 * 60)], Some(".IS"), 0, Exchange, &[]),
    market!("TASE", "Tel Aviv Stock Exchange", "IL", chrono_tz::Asia::Jerusalem, "ILA", SUN_THU,
        &[(9 * 60 + 59, 17 * 60 + 25)], Some(".TA"), 0, Exchange, &[]),
    market!("TADAWUL", "Saudi Exchange", "SA", chrono_tz::Asia::Riyadh, "SAR", SUN_THU,
        &[(10 * 60, 15 * 60)], Some(".SR"), 0, Exchange, &["TADAWUL:TASI"]),
    market!("DFM", "Dubai Financial Market", "AE", chrono_tz::Asia::Dubai, "AED", MON_FRI,
        &[(10 * 60, 15 * 60)], Some(".AE"), 0, Exchange, &["DFM:DFMGI"]),
    market!("ADX", "Abu Dhabi Securities Exchange", "AE", chrono_tz::Asia::Dubai, "AED", MON_FRI,
        &[(10 * 60, 15 * 60)], Some(".AE"), 1, Exchange, &[]),
    market!("QSE", "Qatar Stock Exchange", "QA", chrono_tz::Asia::Qatar, "QAR", SUN_THU,
        &[(9 * 60 + 30, 13 * 60 + 30)], Some(".QA"), 0, Exchange, &["QSE:GNRI"]),
    market!("KSE", "Boursa Kuwait", "KW", chrono_tz::Asia::Kuwait, "KWF", SUN_THU,
        &[(9 * 60, 12 * 60 + 30)], Some(".KW"), 0, Exchange, &[]),
    market!("BAHRAIN", "Bahrain Bourse", "BH", chrono_tz::Asia::Bahrain, "BHD", SUN_THU,
        &[(9 * 60 + 30, 13 * 60)], Some(".BH"), 0, Exchange, &[]),
    market!("MSX", "Muscat Stock Exchange", "OM", chrono_tz::Asia::Muscat, "OMR", SUN_THU,
        &[(10 * 60, 14 * 60)], Some(".OM"), 0, Exchange, &[]),
    market!("CSEMA", "Casablanca Stock Exchange", "MA", chrono_tz::Africa::Casablanca, "MAD", MON_FRI,
        &[(9 * 60, 15 * 60 + 30)], Some(".MA"), 0, Exchange, &[]),
    market!("BVMT", "Bourse de Tunis", "TN", chrono_tz::Africa::Tunis, "TND", MON_FRI,
        &[(9 * 60, 14 * 60)], Some(".TN"), 0, Exchange, &[]),
    market!("JSE", "Johannesburg Stock Exchange", "ZA", chrono_tz::Africa::Johannesburg, "ZAC", MON_FRI,
        &[(9 * 60, 17 * 60)], Some(".JO"), 0, Exchange, &[]),
    market!("NSEKE", "Nairobi Securities Exchange", "KE", chrono_tz::Africa::Nairobi, "KES", MON_FRI,
        &[(9 * 60 + 30, 15 * 60)], Some(".KE"), 0, Exchange, &[]),
    market!("NSE", "National Stock Exchange of India", "IN", chrono_tz::Asia::Kolkata, "INR", MON_FRI,
        &[(9 * 60 + 15, 15 * 60 + 30)], Some(".NS"), 0, Exchange, &["NSE:NIFTY"]),
    market!("BSE", "Bombay Stock Exchange", "IN", chrono_tz::Asia::Kolkata, "INR", MON_FRI,
        &[(9 * 60 + 15, 15 * 60 + 30)], Some(".BO"), 1, Exchange, &["BSE:SENSEX"]),
    market!("PSX", "Pakistan Stock Exchange", "PK", chrono_tz::Asia::Karachi, "PKR", MON_FRI,
        &[(9 * 60 + 30, 15 * 60 + 30)], Some(".PK"), 0, Exchange, &[]),
    market!("DSEBD", "Dhaka Stock Exchange", "BD", chrono_tz::Asia::Dhaka, "BDT", SUN_THU,
        &[(10 * 60, 14 * 60 + 30)], None, 0, Exchange, &[]),
    market!("CSELK", "Colombo Stock Exchange", "LK", chrono_tz::Asia::Colombo, "LKR", MON_FRI,
        &[(9 * 60 + 30, 14 * 60 + 30)], None, 0, Exchange, &[]),
    market!("SSE", "Shanghai Stock Exchange", "CN", chrono_tz::Asia::Shanghai, "CNY", MON_FRI,
        &[(9 * 60 + 30, 11 * 60 + 30), (13 * 60, 15 * 60)], Some(".SS"), 0, Exchange, &[]),
    market!("SZSE", "Shenzhen Stock Exchange", "CN", chrono_tz::Asia::Shanghai, "CNY", MON_FRI,
        &[(9 * 60 + 30, 11 * 60 + 30), (13 * 60, 15 * 60)], Some(".SZ"), 1, Exchange, &[]),
    market!("HKEX", "Hong Kong Stock Exchange", "HK", chrono_tz::Asia::Hong_Kong, "HKD", MON_FRI,
        &[(9 * 60 + 30, 12 * 60), (13 * 60, 16 * 60)], Some(".HK"), 0, Exchange, &[]),
    market!("TWSE", "Taiwan Stock Exchange", "TW", chrono_tz::Asia::Taipei, "TWD", MON_FRI,
        &[(9 * 60, 13 * 60 + 30)], Some(".TW"), 0, Exchange, &["TWSE:TAIEX"]),
    market!("TSE", "Tokyo Stock Exchange", "JP", chrono_tz::Asia::Tokyo, "JPY", MON_FRI,
        &[(9 * 60, 11 * 60 + 30), (12 * 60 + 30, 15 * 60)], Some(".T"), 0, Exchange, &["TVC:NI225"]),
    market!("KRX", "Korea Exchange", "KR", chrono_tz::Asia::Seoul, "KRW", MON_FRI,
        &[(9 * 60, 15 * 60 + 30)], Some(".KS"), 0, Exchange, &["KRX:KOSPI"]),
    market!("SGX", "Singapore Exchange", "SG", chrono_tz::Asia::Singapore, "SGD", MON_FRI,
        &[(9 * 60, 17 * 60)], Some(".SI"), 0, Exchange, &[]),
    market!("MYX", "Bursa Malaysia", "MY", chrono_tz::Asia::Kuala_Lumpur, "MYR", MON_FRI,
        &[(9 * 60, 17 * 60)], Some(".KL"), 0, Exchange, &[]),
    market!("SET", "Stock Exchange of Thailand", "TH", chrono_tz::Asia::Bangkok, "THB", MON_FRI,
        &[(10 * 60, 12 * 60 + 30), (14 * 60 + 30, 16 * 60 + 30)], Some(".BK"), 0, Exchange, &[]),
    market!("IDX", "Indonesia Stock Exchange", "ID", chrono_tz::Asia::Jakarta, "IDR", MON_FRI,
        &[(9 * 60, 15 * 60 + 50)], Some(".JK"), 0, Exchange, &[]),
    market!("PSE", "Philippine Stock Exchange", "PH", chrono_tz::Asia::Manila, "PHP", MON_FRI,
        &[(9 * 60 + 30, 15 * 60)], Some(".PS"), 0, Exchange, &[]),
    market!("HOSE", "Ho Chi Minh Stock Exchange", "VN", chrono_tz::Asia::Ho_Chi_Minh, "VND", MON_FRI,
        &[(9 * 60, 11 * 60 + 30), (13 * 60, 14 * 60 + 45)], Some(".VN"), 0, Exchange, &[]),
    market!("ASX", "Australian Securities Exchange", "AU", chrono_tz::Australia::Sydney, "AUD", MON_FRI,
        &[(10 * 60, 16 * 60)], Some(".AX"), 0, Exchange, &[]),
    market!("NZX", "New Zealand Exchange", "NZ", chrono_tz::Pacific::Auckland, "NZD", MON_FRI,
        &[(10 * 60, 16 * 60 + 45)], Some(".NZ"), 0, Exchange, &[]),
];

/// Country codes users type before a ticker. A venue may serve several countries.
const COUNTRY_GROUPS: &[(&str, &[&str])] = &[
    ("US", &["NASDAQ", "NYSE", "AMEX", "SP", "DJ"]),
    ("USA", &["NASDAQ", "NYSE", "AMEX", "SP", "DJ"]),
    ("CA", &["TSX", "TSXV"]),
    ("MX", &["BMV"]),
    ("BR", &["BMFBOVESPA"]),
    ("GB", &["LSE"]),
    ("UK", &["LSE"]),
    ("DE", &["XETR"]),
    ("FR", &["EURONEXT"]),
    ("NL", &["EURONEXT"]),
    ("BE", &["EURONEXT"]),
    ("PT", &["EURONEXT"]),
    ("CH", &["SIX"]),
    ("AT", &["VIE"]),
    ("IT", &["MIL"]),
    ("ES", &["BME"]),
    ("SE", &["OMXSTO"]),
    ("NO", &["OSL"]),
    ("DK", &["OMXCOP"]),
    ("FI", &["OMXHEX"]),
    ("PL", &["GPW"]),
    ("RO", &["BVB"]),
    ("GR", &["ATHEX"]),
    ("TR", &["BIST"]),
    ("IL", &["TASE"]),
    ("SA", &["TADAWUL"]),
    ("KSA", &["TADAWUL"]),
    ("AE", &["DFM", "ADX"]),
    ("UAE", &["DFM", "ADX"]),
    ("QA", &["QSE"]),
    ("KW", &["KSE"]),
    ("BH", &["BAHRAIN"]),
    ("OM", &["MSX"]),
    ("MA", &["CSEMA"]),
    ("TN", &["BVMT"]),
    ("ZA", &["JSE"]),
    ("KE", &["NSEKE"]),
    ("IN", &["NSE", "BSE"]),
    ("PK", &["PSX"]),
    ("BD", &["DSEBD"]),
    ("LK", &["CSELK"]),
    ("CN", &["SSE", "SZSE"]),
    ("HK", &["HKEX"]),
    ("TW", &["TWSE"]),
    ("JP", &["TSE"]),
    ("KR", &["KRX"]),
    ("SG", &["SGX"]),
    ("MY", &["MYX"]),
    ("TH", &["SET"]),
    ("ID", &["IDX"]),
    ("PH", &["PSE"]),
    ("VN", &["HOSE"]),
    ("AU", &["ASX"]),
    ("NZ", &["NZX"]),
    ("EG", &["EGX"]),
];

impl Market {
    pub fn get(id: &str) -> Option<&'static Market> {
        MARKETS
            .iter()
            .find(|market| market.id.eq_ignore_ascii_case(id))
    }

    /// Venues for a country code, in priority order. Accepts a market id too.
    pub fn by_country_code(code: &str) -> Vec<&'static Market> {
        let venues: Vec<&'static str> = COUNTRY_GROUPS
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(code))
            .map(|(_, venues)| venues.to_vec())
            .or_else(|| Market::get(code).map(|market| vec![market.id]))
            .unwrap_or_default();
        let mut markets: Vec<&'static Market> = venues
            .into_iter()
            .filter_map(Market::get)
            .collect();
        markets.sort_by_key(|market| market.priority);
        markets
    }

    /// Venues probed for a bare ticker: the home market first, then US exchanges.
    pub fn bare_candidates(home: &str) -> Vec<&'static Market> {
        let mut markets: Vec<&'static Market> = Market::by_country_code(home)
            .into_iter()
            .filter(|market| market.kind == VenueKind::Exchange)
            .collect();
        for market in Market::by_country_code("US") {
            if market.kind == VenueKind::Exchange
                && !markets.iter().any(|known| known.id == market.id)
            {
                markets.push(market);
            }
        }
        markets
    }

    pub fn yahoo_ticker(&self, ticker: &str) -> Option<String> {
        let suffix = self.yahoo_suffix?;
        Some(format!("{ticker}{suffix}"))
    }

    pub fn local_datetime(&self, ts: i64) -> Option<chrono::DateTime<Tz>> {
        self.tz.timestamp_opt(ts, 0).single()
    }

    pub fn local_date(&self, ts: i64) -> String {
        self.local_datetime(ts)
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }

    pub fn local_time_label(&self, ts: i64) -> String {
        self.local_datetime(ts)
            .map(|date| date.format("%-d %b %H:%M %Z").to_string())
            .unwrap_or_default()
    }

    pub fn local_date_of(&self, date: NaiveDate) -> Option<i64> {
        date.and_hms_opt(0, 0, 0)
            .and_then(|local| self.tz.from_local_datetime(&local).single())
            .map(|date| date.timestamp())
    }

    pub fn is_open(&self, ts: i64) -> bool {
        let Some(local) = self.local_datetime(ts) else {
            return false;
        };
        let weekday = 1 << (local.weekday().number_from_monday() - 1);
        if self.weekdays & weekday == 0 {
            return false;
        }
        let minute = (local.hour() * 60 + local.minute()) as u16;
        self.sessions
            .iter()
            .any(|(open, close)| *open <= minute && minute < *close)
    }
}

pub fn now_secs() -> i64 {
    Utc::now().timestamp()
}

pub fn market_live(market: &Market, market_time: Option<i64>, now: i64, tolerance: i64) -> bool {
    let Some(market_time) = market_time else {
        return false;
    };
    if now.saturating_sub(market_time) > tolerance {
        return false;
    }
    market.is_open(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn egx() -> &'static Market {
        Market::get("EGX").unwrap()
    }

    #[test]
    fn lookup_is_case_insensitive_and_country_groups_are_ordered() {
        assert_eq!(Market::get("egx").unwrap().id, "EGX");
        assert!(Market::get("nope").is_none());
        assert_eq!(Market::by_country_code("EG")[0].id, "EGX");
        let us = Market::by_country_code("US");
        assert_eq!(us[0].id, "NASDAQ");
        assert_eq!(us[1].id, "NYSE");
        assert_eq!(Market::by_country_code("AE")[0].id, "DFM");
        assert_eq!(Market::by_country_code("FR")[0].id, "EURONEXT");
    }

    #[test]
    fn bare_candidates_start_at_home_then_us_exchanges() {
        let candidates = Market::bare_candidates("EGX");
        assert_eq!(candidates[0].id, "EGX");
        assert!(candidates.iter().any(|market| market.id == "NASDAQ"));
        assert!(candidates.iter().all(|market| market.kind == VenueKind::Exchange));
        let us = Market::bare_candidates("NASDAQ");
        assert_eq!(us[0].id, "NASDAQ");
        assert_eq!(us[1].id, "NYSE");
    }

    #[test]
    fn egx_opens_sunday_through_thursday_and_breaks_after_the_close() {
        // 2026-11-12 14:15 Cairo, Thursday.
        assert!(egx().is_open(1_794_485_700));
        assert!(market_live(egx(), Some(1_794_485_700), 1_794_486_302, 20 * 60));
        // Friday afternoon.
        assert!(!egx().is_open(1_794_572_100));
        assert!(!market_live(egx(), Some(1_794_572_100), 1_794_572_700, 20 * 60));
        // Thursday after the close.
        assert!(!market_live(egx(), Some(1_794_485_700), 1_794_486_302 + 86_400, 20 * 60));
        // 15:00 Cairo is past the 14:30 close.
        assert!(!egx().is_open(1_794_488_700));
    }

    #[test]
    fn local_dates_cross_midnight_utc() {
        assert_eq!(egx().local_date(1_794_470_400), "2026-11-12");
        assert_eq!(egx().local_date(1_794_470_400 + 86_400), "2026-11-13");
    }

    #[test]
    fn us_and_japan_sessions_use_their_own_timezones() {
        // 2026-11-12 15:00 UTC = 10:00 New York and midnight Tokyo.
        let ts = 1_794_495_600;
        assert!(Market::get("NASDAQ").unwrap().is_open(ts));
        assert!(!Market::get("TSE").unwrap().is_open(ts));
        // Tokyo lunch break: 11:45 JST.
        let lunch = ts + 11 * 3600 + 45 * 60;
        assert!(!Market::get("TSE").unwrap().is_open(lunch));
    }
}
