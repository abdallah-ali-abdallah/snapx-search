use super::provider::tradingview::{parse_scanner, split_frames, TvHistory};
use super::provider::yahoo::{parse_yahoo_quote, parse_yahoo_series};
use super::*;
use serde_json::json;
use std::collections::HashSet;

fn instrument(id: &str) -> Instrument {
    instrument_for_id(id).unwrap_or_else(|| Instrument {
        id: format!("EGX:{id}"),
        yahoo: Some(format!("{id}.CA")),
        name: id.into(),
        kind: InstrumentKind::Stock,
        market: "EGX",
    })
}

fn egx() -> &'static Market {
    Market::get("EGX").unwrap()
}

fn day(ts: i64) -> String {
    egx().local_date(ts)
}

fn parsed(text: &str) -> StockQuery {
    match parse_query(text).unwrap().unwrap() {
        Target::Resolved(query) => query,
        other => panic!("expected a resolved target, got {other:?}"),
    }
}

#[test]
fn parses_the_documented_examples() {
    let egx70 = parsed("stocks:EGX70");
    assert_eq!(egx70.instrument.id, "EGX:EGX70EWI");
    assert_eq!(egx70.view, View::Day);

    let egx33 = parsed("stocks: egx33");
    assert_eq!(egx33.instrument.id, "EGX:SHARIAH");

    let spaced = parsed("Stocks: egx 70 week");
    assert_eq!(spaced.instrument.id, "EGX:EGX70EWI");
    assert_eq!(spaced.view, View::Week);

    let stock = parsed("stock: EGX:COMI");
    assert_eq!(stock.instrument.id, "EGX:COMI");
    assert_eq!(stock.instrument.kind, InstrumentKind::Stock);
    assert_eq!(stock.instrument.yahoo.as_deref(), Some("COMI.CA"));
    assert!(matches!(
        parse_query("stock: comi").unwrap().unwrap(),
        Target::Ambiguous { .. }
    ));

    let short = parsed("st: egx70 1w");
    assert_eq!(short.instrument.id, "EGX:EGX70EWI");
    assert_eq!(short.view, View::Week);

    let gold = parsed("st: gold");
    assert_eq!(gold.instrument.id, "TVC:GOLD");
    assert_eq!(gold.instrument.kind, InstrumentKind::Commodity);
    assert_eq!(gold.instrument.yahoo.as_deref(), Some("GC=F"));

    let silver = parsed("stocks: silver 1m");
    assert_eq!(silver.instrument.id, "TVC:SILVER");
    assert_eq!(silver.instrument.kind, InstrumentKind::Commodity);
    assert_eq!(silver.view, View::Month);

    assert_eq!(parsed("st: xauusd").instrument.id, "TVC:GOLD");
    assert_eq!(parsed("st: xag").instrument.id, "TVC:SILVER");
}

#[test]
fn accepts_yahoo_and_tradingview_spelling() {
    assert_eq!(parsed("stocks: ^CASE30").instrument.id, "EGX:EGX30");
    assert_eq!(parsed("stocks: ^EGX70EWI.CA").instrument.id, "EGX:EGX70EWI");
    assert_eq!(parsed("stocks: EGX:COMI").instrument.id, "EGX:COMI");
    assert_eq!(parsed("stocks: COMI.CA").instrument.id, "EGX:COMI");
}

#[test]
fn the_range_suffix_sets_the_initial_view() {
    assert_eq!(parsed("stocks: EGX70 1d").view, View::Day);
    assert_eq!(parsed("stocks: EGX70 today").view, View::Day);
    assert_eq!(parsed("stocks: EGX70 1w").view, View::Week);
    assert_eq!(parsed("stocks: EGX70 month").view, View::Month);
}

#[test]
fn non_stock_queries_do_not_own_the_lane() {
    assert!(parse_query("stocks:").is_none());
    assert!(parse_query("st:").is_none());
    assert!(parse_query("stocks:   ").is_none());
    assert!(parse_query("stocks to buy").is_none());
    assert!(parse_query("stock market").is_none());
    assert!(parse_query("EGX70").is_none());
}

#[test]
fn invalid_symbols_become_exclusive_errors() {
    assert!(matches!(parse_query("stocks: ???"), Some(Err(StockError::InvalidSymbol(_)))));
    assert!(matches!(
        parse_query("stocks: THISISWAYTOOLONGSYMBOLNAME"),
        Some(Err(StockError::InvalidSymbol(_)))
    ));
}

#[test]
fn scanner_payload_maps_quotes_and_defaults_currency() {
    let body = json!({
        "totalCount": 4,
        "data": [
            {"s": "EGX:EGX30", "d": ["EGX30", "EGX 30 Index", 52023.4, -0.9087, 52671.5, 52691.3, 51904.4, 174905000, 2.3, 1.46, "delayed_streaming_900", 1794486599, null, "index"]},
            {"s": "EGX:COMI", "d": ["COMI", "Commercial International Bank", 128.75, -1.2198, 130.34, 130.34, 128.6, 1515863, 1.77, 6.4, "delayed_streaming_900", 1794486597, "EGP", "stock"]},
            {"s": "TVC:GOLD", "d": ["GOLD", "Gold", 3538.31, -2.41, 3600.0, 3610.0, 3520.0, 1234, 1.0, 2.0, "delayed_streaming_900", 1795221340, "USD", "commodity"]},
            {"s": "EGX:BAD", "d": ["BAD", "Bad", null, 1, null, null, null, null, null, null, "delayed_streaming_900", 0, "EGP", "stock"]}
        ]
    });
    let quotes = parse_scanner(
        body.to_string().as_bytes(),
        &[
            instrument("EGX:EGX30"),
            instrument("EGX:COMI"),
            instrument("TVC:GOLD"),
            instrument("EGX:BAD"),
        ],
        1_794_486_302,
    )
    .unwrap();
    assert_eq!(quotes.len(), 3, "a null price is skipped");
    let egx = quotes.iter().find(|quote| quote.symbol == "EGX:EGX30").unwrap();
    assert_eq!(egx.currency, "pts");
    assert_eq!(egx.kind, InstrumentKind::Index);
    assert_eq!(egx.delay_seconds, Some(900));
    assert_eq!(egx.delay_label(), "15-min delayed");
    assert_eq!(egx.source, Source::TradingView);
    assert_eq!(egx.market_time, Some(1_794_486_599));
    assert!((egx.change_percent.unwrap() + 0.9087).abs() < 1e-9);
    assert!((egx.week_percent.unwrap() - 2.3).abs() < 1e-9);

    let gold = quotes.iter().find(|quote| quote.symbol == "TVC:GOLD").unwrap();
    assert_eq!(gold.kind, InstrumentKind::Commodity);
    assert_eq!(gold.currency, "USD");
}

#[test]
fn scanner_empty_or_malformed_is_an_error() {
    assert!(parse_scanner(br#"{"data":[]}"#, &[instrument("EGX:EGX30")], 0).is_err());
    assert!(parse_scanner(br#"{"data":"no"}"#, &[instrument("EGX:EGX30")], 0).is_err());
    assert!(parse_scanner(br#"not json"#, &[instrument("EGX:EGX30")], 0).is_err());
}

#[test]
fn yahoo_commodity_quotes_keep_usd() {
    let body = json!({"chart":{"result":[{"meta":{
        "regularMarketPrice": 3887.6,
        "chartPreviousClose": 4177.3,
        "regularMarketTime": 1794607199,
        "shortName": "Gold Dec 26",
        "currency": "USD"
    }}]}});
    let quote = parse_yahoo_quote(&body, &instrument("TVC:GOLD"), 1_794_607_199).unwrap();
    assert_eq!(quote.currency, "USD");
    assert_eq!(quote.price, 3887.6);
}

#[test]
fn yahoo_quote_uses_previous_close_for_the_day_change() {
    let body = json!({"chart":{"result":[{"meta":{
        "regularMarketPrice": 128.75,
        "chartPreviousClose": 130.34,
        "regularMarketTime": 1794486597,
        "shortName": "CIB",
        "currency": "EGP"
    }}]}});
    let quote = parse_yahoo_quote(&body, &instrument("EGX:COMI"), 1_794_486_302).unwrap();
    assert_eq!(quote.symbol, "EGX:COMI");
    assert_eq!(quote.currency, "EGP");
    assert_eq!(quote.source, Source::Yahoo);
    let expected = (128.75 / 130.34 - 1.0) * 100.0;
    assert!((quote.change_percent.unwrap() - expected).abs() < 1e-9);
}

#[test]
fn yahoo_series_skips_gaps_without_shifting_values() {
    let body = json!({"chart":{"result":[{
        "timestamp": [100, 200, 300],
        "indicators": {"quote": [{"close": [10.0, null, 12.0]}]}
    }]}});
    let series = parse_yahoo_series(&body, &instrument("EGX:COMI"), View::Day).unwrap();
    assert_eq!(series.points, vec![Point { ts: 100, close: 10.0 }, Point { ts: 300, close: 12.0 }]);
}

#[test]
fn frame_splitter_handles_concatenated_frames_and_truncation() {
    let first = r#"{"m":"timescale_update"}"#;
    let second = r#"{"m":"series_completed"}"#;
    let text = format!("~m~{}~m~{first}~m~{}~m~{second}", first.len(), second.len());
    let frames = split_frames(&text);
    assert_eq!(frames, vec![first, second]);
    assert!(split_frames("~m~999~m~short").is_empty());
    assert!(split_frames("noise").is_empty());
}

#[test]
fn tv_history_collects_bars_and_finishes_on_completion() {
    let mut history = TvHistory::default();
    let update = json!({"m":"timescale_update","p":[null,{"sds_1":{"s":[
        {"v":[300.0, 0, 0, 0, 12.0, 0]},
        {"v":[100, 0, 0, 0, 10.0, 0]},
        {"v":[200, 0, 0, 0, 11.0, 0]}
    ]}}]});
    assert!(!history.consume(&update.to_string()));
    assert!(!history.finished());
    let done = json!({"m":"series_completed","p":[null]});
    assert!(history.consume(&done.to_string()));
    assert!(history.finished());
    let points = history.finish().unwrap();
    assert_eq!(points, vec![
        Point { ts: 100, close: 10.0 },
        Point { ts: 200, close: 11.0 },
        Point { ts: 300, close: 12.0 }
    ]);
}

#[test]
fn tv_history_rejects_invalid_symbols_and_empty_series() {
    let mut rejected = TvHistory::default();
    assert!(rejected.consume(&json!({"m":"symbol_error","p":[]}).to_string()));
    assert!(rejected.finish().is_err());

    let empty = TvHistory::default();
    assert!(empty.finish().is_err());
}

#[test]
fn week_series_uses_five_distinct_sessions_not_five_points() {
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
    entry.market = "EGX".into();
    for date in 0..8 {
        let base = 1_794_000_000 + date * 86_400;
        entry.weekly.push(Point { ts: base + 3_600, close: 100.0 + date as f64 });
        entry.weekly.push(Point { ts: base + 7_200, close: 101.0 + date as f64 });
    }
    let points = history.series("EGX:EGX70EWI", View::Week);
    assert_eq!(points.len(), 10, "five sessions, two points each");
    let dates: HashSet<String> = points.iter().map(|point| day(point.ts)).collect();
    assert_eq!(dates.len(), 5);
}

#[test]
fn week_series_falls_back_to_saved_daily_points() {
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
    entry.market = "EGX".into();
    for index in 0..8 {
        let ts = 1_794_000_000 + index as i64 * 86_400;
        entry.daily.push(DailyPoint { date: day(ts), ts, close: 100.0 + index as f64 });
    }
    let points = history.series("EGX:EGX70EWI", View::Week);
    assert_eq!(points.len(), 5, "last five saved sessions");
    assert!(points.windows(2).all(|pair| pair[0].ts < pair[1].ts));
}

#[test]
fn stale_yahoo_stock_quotes_are_rejected() {
    let old = json!({"chart":{"result":[{"meta":{
        "regularMarketPrice": 81.2,
        "chartPreviousClose": 80.6,
        "regularMarketTime": 1721764800,
        "shortName": "stale CIB",
        "currency": "EGP"
    }}]}});
    assert!(parse_yahoo_quote(&old, &instrument("EGX:COMI"), 1_794_486_302).is_none());

    let fresh = json!({"chart":{"result":[{"meta":{
        "regularMarketPrice": 128.75,
        "chartPreviousClose": 130.34,
        "regularMarketTime": 1_794_486_302,
        "shortName": "CIB",
        "currency": "EGP"
    }}]}});
    assert!(parse_yahoo_quote(&fresh, &instrument("EGX:COMI"), 1_794_486_302).is_some());
}

#[test]
fn yahoo_index_quotes_are_measured_in_points() {
    let body = json!({"chart":{"result":[{"meta":{
        "regularMarketPrice": 6267.71,
        "chartPreviousClose": 6310.0,
        "regularMarketTime": 1794486302,
        "shortName": "EGX 33 Shariah",
        "currency": "EGP"
    }}]}});
    let quote = parse_yahoo_quote(&body, &instrument("EGX:SHARIAH"), 1_794_486_302).unwrap();
    assert_eq!(quote.currency, "pts");
}

#[test]
fn day_series_keeps_only_the_latest_session() {
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
    entry.market = "EGX".into();
    entry.intraday = vec![
        Point { ts: 1_794_470_400, close: 1.0 },
        Point { ts: 1_794_470_400 + 900, close: 2.0 },
        Point { ts: 1_794_470_400 + 86_400, close: 3.0 },
    ];
    let points = history.series("EGX:EGX70EWI", View::Day);
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].close, 3.0);
}

#[test]
fn month_series_uses_a_thirty_day_window_from_the_latest_point() {
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
    entry.market = "EGX".into();
    let latest = chrono::NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    for offset in 0..40 {
        let date = latest - chrono::Duration::days(offset);
        entry.daily.push(DailyPoint {
            date: date.format("%Y-%m-%d").to_string(),
            ts: date.and_hms_opt(10, 0, 0).unwrap().and_utc().timestamp(),
            close: 100.0 + offset as f64,
        });
    }
    entry.daily.sort_by(|left, right| left.date.cmp(&right.date));
    let points = history.series("EGX:EGX70EWI", View::Month);
    assert!(points.len() <= 31);
    assert!(points.len() >= 30);
}

#[test]
fn merging_series_dedupes_dates_and_caps_history() {
    let mut history = History::default();
    let instrument = instrument("EGX:EGX70EWI");
    let mut points = Vec::new();
    for index in 0..(DAILY_LIMIT + 20) {
        points.push(Point { ts: 1_700_000_000 + index as i64 * 86_400, close: index as f64 });
    }
    points.push(Point { ts: 1_700_000_000 + 3 * 86_400, close: 999.0 });
    history.merge_series(
        &instrument,
        &Series { symbol: "EGX:EGX70EWI".into(), view: View::Month, points },
        1_800_000_000,
    );
    let entry = &history.instruments["EGX:EGX70EWI"];
    assert_eq!(entry.daily.len(), DAILY_LIMIT);
    assert_eq!(entry.daily.last().unwrap().close, (DAILY_LIMIT + 19) as f64);
    assert!(entry.daily.windows(2).all(|pair| pair[0].date < pair[1].date));
    let today = egx().local_date(1_800_000_000);
    assert_eq!(entry.backfilled.get("month").map(String::as_str), Some(today.as_str()));
}

#[test]
fn synthetic_quote_uses_the_latest_saved_close() {
    let index = instrument("EGX:EGX70EWI");
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
    entry.name = "EGX 70 EWI".into();
    entry.market = "EGX".into();
    entry.kind = InstrumentKind::Index;
    entry.daily.push(DailyPoint { date: "2026-11-11".into(), ts: 1_794_380_000, close: 100.0 });
    entry.daily.push(DailyPoint { date: "2026-11-12".into(), ts: 1_794_470_400, close: 110.0 });
    let quote = history.synthetic_quote(&index, 1_794_486_302).unwrap();
    assert_eq!(quote.price, 110.0);
    assert_eq!(quote.currency, "pts");
    assert_eq!(quote.source, Source::History);
    assert!((quote.change_percent.unwrap() - 10.0).abs() < 1e-9);
    assert_eq!(quote.market_time, Some(1_794_470_400));

    let stock = instrument("EGX:COMI");
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:COMI".into()).or_default();
    entry.market = "EGX".into();
    entry.daily.push(DailyPoint { date: "2026-11-12".into(), ts: 1_794_470_400, close: 128.75 });
    let quote = history.synthetic_quote(&stock, 1_794_486_302).unwrap();
    assert_eq!(quote.currency, "EGP");
    assert!(quote.change_percent.is_none());
}

#[test]
fn synthetic_quote_prefers_daily_change_but_falls_back_to_intraday_with_one_daily_bar() {
    let instrument = instrument("EGX:COMI");
    let mut history = History::default();
    let entry = history.instruments.entry("EGX:COMI".into()).or_default();
    entry.market = "EGX".into();
    entry.daily.push(DailyPoint { date: "2026-11-12".into(), ts: 1_794_470_400, close: 128.75 });
    entry.intraday.push(Point { ts: 1_794_470_400, close: 130.0 });
    entry.intraday.push(Point { ts: 1_794_478_000, close: 128.75 });
    let quote = history.synthetic_quote(&instrument, 1_794_486_302).unwrap();
    assert!(quote.change_percent.is_some());
    assert!((quote.change_percent.unwrap() + 0.9615).abs() < 0.01);
}

#[test]
fn quote_merge_updates_the_same_market_date_instead_of_duplicating() {
    let mut history = History::default();
    let quote = Quote {
        symbol: "EGX:EGX70EWI".into(),
        name: "EGX 70".into(),
        price: 18_500.0,
        change_percent: Some(0.5),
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
    history.merge_quote(&quote, 1_794_486_302);
    let mut later = quote.clone();
    later.price = 18_527.4;
    history.merge_quote(&later, 1_794_486_302 + 60);
    let entry = &history.instruments["EGX:EGX70EWI"];
    assert_eq!(entry.daily.len(), 1);
    assert_eq!(entry.daily[0].close, 18_527.4);
}

#[test]
fn backfill_is_needed_for_a_new_or_stale_entry() {
    let instrument = instrument("EGX:EGX70EWI");
    let now = 1_794_486_302;
    let mut history = History::default();
    assert!(history.needs_backfill(&instrument, now));
    {
        let entry = history.instruments.entry("EGX:EGX70EWI".into()).or_default();
        entry.market = "EGX".into();
        for index in 0..12 {
            entry.daily.push(DailyPoint {
                date: format!("2026-11-{:02}", index + 1),
                ts: 1,
                close: 100.0,
            });
        }
    }
    assert!(history.needs_backfill(&instrument, now));
    history
        .instruments
        .entry("EGX:EGX70EWI".into())
        .or_default()
        .backfilled
        .insert("month".into(), egx().local_date(now));
    assert!(!history.needs_backfill(&instrument, now));
}

#[test]
#[ignore = "network: TradingView global scanner"]
fn live_global_scanner_returns_quotes() {
    let quotes = LiveProvider
        .quotes(&[instrument("EGX:EGX30"), instrument("TVC:GOLD")])
        .expect("global scanner quotes");
    assert_eq!(quotes.len(), 2, "{quotes:?}");
    let egx = quotes.iter().find(|quote| quote.symbol == "EGX:EGX30").unwrap();
    assert_eq!(egx.kind, InstrumentKind::Index);
    assert_eq!(egx.currency, "pts");
    let gold = quotes.iter().find(|quote| quote.symbol == "TVC:GOLD").unwrap();
    assert_eq!(gold.kind, InstrumentKind::Commodity);
    assert_eq!(gold.currency, "USD");
}

#[test]
#[ignore = "network: global quote batch"]
fn live_global_quotes_cover_us_europe_and_asia() {
    let instruments = [
        instrument("NASDAQ:AAPL"),
        instrument("LSE:VOD"),
        instrument("XETR:SAP"),
        instrument("TSE:7203"),
        instrument("TADAWUL:2222"),
    ];
    let quotes = LiveProvider.quotes(&instruments).expect("global quotes");
    assert_eq!(quotes.len(), instruments.len(), "{quotes:?}");
    let currency = |id: &str| {
        quotes
            .iter()
            .find(|quote| quote.symbol == id)
            .map(|quote| quote.currency.as_str())
    };
    assert_eq!(currency("NASDAQ:AAPL"), Some("USD"));
    assert_eq!(currency("LSE:VOD"), Some("GBX"));
    assert_eq!(currency("XETR:SAP"), Some("EUR"));
    assert_eq!(currency("TSE:7203"), Some("JPY"));
    assert_eq!(currency("TADAWUL:2222"), Some("SAR"));
}

#[test]
#[ignore = "network: global chart history"]
fn live_us_chart_history_loads() {
    let series = LiveProvider
        .series(&instrument("NASDAQ:AAPL"), View::Day)
        .expect("US chart history");
    assert!(series.points.len() >= 2, "{series:?}");
}

#[test]
#[ignore = "network: one ticker per venue row"]
fn live_every_venue_row_resolves() {
    let rows = [
        ("EGX", "COMI"),
        ("NASDAQ", "AAPL"),
        ("NYSE", "JPM"),
        ("AMEX", "SPY"),
        ("LSE", "VOD"),
        ("XETR", "SAP"),
        ("EURONEXT", "MC"),
        ("SIX", "NESN"),
        ("VIE", "OMV"),
        ("MIL", "ENI"),
        ("BME", "SAN"),
        ("OMXSTO", "VOLV_B"),
        ("OSL", "EQNR"),
        ("OMXCOP", "NOVO_B"),
        ("OMXHEX", "NOKIA"),
        ("GPW", "PKN"),
        ("BVB", "TLV"),
        ("ATHEX", "ETE"),
        ("BIST", "THYAO"),
        ("TASE", "TEVA"),
        ("TADAWUL", "2222"),
        ("DFM", "EMAAR"),
        ("ADX", "FAB"),
        ("QSE", "QNBK"),
        ("KSE", "KFH"),
        ("BAHRAIN", "ABC"),
        ("MSX", "BKMB"),
        ("CSEMA", "ATW"),
        ("BVMT", "BIAT"),
        ("JSE", "NPN"),
        ("NSEKE", "SCOM"),
        ("NSE", "RELIANCE"),
        ("BSE", "RELIANCE"),
        ("PSX", "OGDC"),
        ("DSEBD", "GP"),
        ("CSELK", "JKH.N0000"),
        ("SSE", "600519"),
        ("SZSE", "000001"),
        ("HKEX", "700"),
        ("TWSE", "2330"),
        ("TSE", "7203"),
        ("KRX", "005930"),
        ("SGX", "D05"),
        ("MYX", "MAYBANK"),
        ("SET", "PTT"),
        ("IDX", "BBRI"),
        ("PSE", "TEL"),
        ("HOSE", "VNM"),
        ("ASX", "BHP"),
        ("NZX", "AIR"),
        ("TSX", "RY"),
        ("BMFBOVESPA", "VALE3"),
        ("BMV", "WALMEX"),
    ];
    let ids: Vec<String> = rows
        .iter()
        .map(|(venue, ticker)| format!("{venue}:{ticker}"))
        .collect();
    let found =
        super::provider::tradingview::probe_symbols_all(&ids).expect("venue probe");
    let missing: Vec<&String> = ids.iter().filter(|id| !found.contains(*id)).collect();
    assert!(missing.is_empty(), "{missing:#?}");
}

#[test]
#[ignore = "network: TradingView symbol resolution"]
fn live_resolution_prefers_the_home_market() {
    let candidates = vec!["EGX:COMI".to_string(), "NASDAQ:COMI".to_string()];
    assert_eq!(
        LiveProvider.resolve(&candidates).unwrap().as_deref(),
        Some("EGX:COMI")
    );
    let candidates = vec!["EGX:AAPL".to_string(), "NASDAQ:AAPL".to_string()];
    assert_eq!(
        LiveProvider.resolve(&candidates).unwrap().as_deref(),
        Some("NASDAQ:AAPL")
    );
}

#[test]
fn market_live_includes_sunday_through_thursday() {
    // 2026-11-12 14:15 Cairo, Thursday.
    assert!(market_live(egx(), Some(1_794_485_700), 1_794_486_302, 20 * 60));
    // Friday afternoon.
    assert!(!market_live(egx(), Some(1_794_572_100), 1_794_572_700, 20 * 60));
    // Thursday after the close.
    assert!(!market_live(egx(), Some(1_794_485_700), 1_794_486_302 + 86_400, 20 * 60));
}
