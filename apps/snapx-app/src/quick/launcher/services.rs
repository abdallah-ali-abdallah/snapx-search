//! Existing session services and their throttles. Only the coordinator requests query-time work.
use super::*;

impl Launcher {
    /// Schedule a catalog lookup after the user pauses typing. Installed app names keep their launch action.
    pub fn request_catalog(&self, text: &str, enabled: bool) -> Vec<Row> {
        let query = enabled
            .then(|| crate::quick::catalog::query(text))
            .flatten()
            .filter(|query| {
                !self.apps.borrow().iter().any(|app| {
                    app.name.eq_ignore_ascii_case(query)
                        || app.id.eq_ignore_ascii_case(query)
                        || app
                            .id
                            .rsplit('.')
                            .next()
                            .is_some_and(|id| id.eq_ignore_ascii_case(query))
                })
            });
        let mut state = self.catalog.borrow_mut();
        if state.query != query {
            state.query = query.clone();
            state.changed = Some(Instant::now());
            state.pending = None;
            state.result = None;
        }
        state
            .result
            .as_ref()
            .filter(|(key, at, _)| {
                Some(key) == query.as_ref() && at.elapsed() < Duration::from_secs(60)
            })
            .map(|(_, _, rows)| rows.clone())
            .unwrap_or_default()
    }

    /// Poll from the UI timer; each source returns independently and stale results are discarded.
    pub fn poll_catalog(&self) -> bool {
        if !self.provider_enabled("apps") {
            self.request_catalog("", false);
            return false;
        }
        let mut state = self.catalog.borrow_mut();
        let mut redraw = false;
        loop {
            let event = state.pending.as_ref().map(|rx| rx.try_recv());
            match event {
                Some(Ok(rows)) => {
                    if !rows.is_empty() {
                        if let Some((_, _, current)) = &mut state.result {
                            current.extend(rows);
                        }
                        redraw = true;
                    }
                }
                Some(Err(TryRecvError::Disconnected)) => {
                    state.pending = None;
                    break;
                }
                _ => break,
            }
        }
        let cached = state.result.as_ref().is_some_and(|(key, at, _)| {
            Some(key) == state.query.as_ref() && at.elapsed() < Duration::from_secs(60)
        });
        if state.pending.is_none()
            && !cached
            && state
                .changed
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(400))
        {
            if let Some(query) = state.query.clone() {
                state.pending = Some(crate::quick::catalog::search(&query));
                state.result = Some((query, Instant::now(), Vec::new()));
            }
        }
        redraw
    }

    /// Consume a completed background refresh. Returns true when the displayed answer should be redrawn.
    pub fn poll_rates(&self) -> bool {
        let mut state = self.rate_state.borrow_mut();
        let result = state
            .pending
            .as_ref()
            .and_then(|receiver| match receiver.try_recv() {
                Ok(value) => Some(value),
                Err(mpsc::TryRecvError::Disconnected) => Some((None, false)),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some((table, succeeded)) = result {
            state.pending = None;
            state.last_refresh_succeeded = Some(succeeded);
            if let Some(fresh) = &table {
                rates::record(&rates::default_history_path(), fresh);
            }
            if table.is_some() {
                state.table = table;
            }
            return true;
        }
        false
    }

    /// Start a refresh immediately, unless one is already in flight.
    /// Returns whether a new request was started.
    pub fn force_refresh_rates(&self) -> bool {
        if !self.network_policy(false).allows(settings::Request::Manual) { return false; }
        self.start_rate_refresh(true)
    }

    /// Result of the most recently completed provider request, if any.
    pub fn last_rate_refresh_succeeded(&self) -> Option<bool> {
        self.rate_state.borrow().last_refresh_succeeded
    }
    /// Startup refresh is independently controlled from manual updates.
    pub fn start_startup_rates(&self) -> bool {
        if !self.network_policy(false).allows(settings::Request::Startup) { return false; }
        self.start_rate_refresh(true)
    }

    pub fn market_policy(&self, stocks: bool) -> settings::NetworkPolicy { self.network_policy(stocks) }
    pub fn rate_refresh_pending(&self) -> bool { self.rate_state.borrow().pending.is_some() }
    pub fn stock_refresh_pending(&self) -> bool {
        let state = self.stock_state.borrow();
        state.quote_started.is_some() || !state.history_started.is_empty() || state.backfill_started
    }
    pub fn rates_stale(&self) -> bool { self.rate_state.borrow().table.as_ref().is_some_and(|table| table.stale()) }
    pub fn stock_stale(&self, symbol: &str) -> bool {
        self.stock_state.borrow().quote_is_stale(symbol, stocks::now_secs())
    }


    /// First refresh of the session: quotes for the defaults and previously viewed
    /// instruments, plus a one-month history backfill when the cache has none.
    pub fn start_startup_stocks(&self) {
        if !self.network_policy(true).allows(settings::Request::Startup) { return; }
        let now = stocks::now_secs();
        let defaults = stocks::benchmarks_for(&self.home_market());
        self.poll_stocks();
        let (stale, backfill, instruments) = {
            let state = self.stock_state.borrow();
            if !state.enabled {
                return;
            }
            let stale = state.quotes.is_empty()
                || defaults.iter().any(|instrument| {
                    state.quotes.get(&instrument.id).is_none_or(|quote| {
                        now.saturating_sub(quote.fetched) >= stocks::STARTUP_QUOTE_AGE
                    })
                });
            let backfill = defaults
                .iter()
                .any(|instrument| state.history.needs_backfill(instrument, now))
                || state.history.tracked().iter().take(8).any(|id| {
                    stocks::instrument_for_id(id)
                        .is_some_and(|instrument| state.history.needs_backfill(&instrument, now))
                });
            let instruments = startup_instruments(&state, &defaults);
            (stale, backfill, instruments)
        };
        if stale && self.begin_quote(now) {
            self.spawn_quotes(instruments);
        }
        if backfill {
            self.start_backfill(now);
        }
    }

    /// Drain completed stock workers. Called by the UI timer and before every suggestion.
    pub fn poll_stocks(&self) -> bool {
        self.start_debounced_stock();
        self.start_debounced_resolution();
        let mut events = Vec::new();
        {
            let receiver = self.stock_events.borrow();
            loop {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                }
            }
        }
        if events.is_empty() {
            return false;
        }
        let now = stocks::now_secs();
        let (quotes, history, symbols) = {
            let mut state = self.stock_state.borrow_mut();
            for event in events {
                match event {
                    StockEvent::Quotes { quotes, succeeded } => {
                        state.apply_quotes(quotes, succeeded, now)
                    }
                    StockEvent::Series {
                        symbol,
                        view,
                        result,
                    } => match result {
                        Ok(series) => state.apply_series(series, now),
                        Err(error) => {
                            eprintln!(
                                "Snapx stocks: {symbol} {} history failed: {error}",
                                view.label()
                            );
                            state.apply_series_error(&symbol, view, now);
                        }
                    },
                    StockEvent::Resolved { token, result } => {
                        state.apply_resolution(token, result, now)
                    }
                    StockEvent::BackfillDone => {
                        state.backfill_started = false;
                        state.last_backfill_attempt = Some(now);
                    }
                }
            }
            (
                state.quotes.clone(),
                state.history.clone(),
                state.symbols.clone(),
            )
        };
        if let Err(error) = self.stock_store.save_quotes(&quotes) {
            eprintln!("Snapx stocks: saving quotes failed: {error}");
        }
        if let Err(error) = self.stock_store.save_history(&history) {
            eprintln!("Snapx stocks: saving history failed: {error}");
        }
        if let Err(error) = self.stock_store.save_symbols(&symbols) {
            eprintln!("Snapx stocks: saving symbols failed: {error}");
        }
        true
    }

    /// Parse a query and apply the cached symbol resolution. `None` means the
    /// ticker is still ambiguous and a probe has been scheduled.
    pub fn stock_query(
        &self,
        text: &str,
    ) -> Option<Result<stocks::StockQuery, stocks::StockError>> {
        match stocks::parse_query_with_home(text, &self.home_market())? {
            Err(error) => Some(Err(error)),
            Ok(stocks::Target::Resolved(query)) => Some(Ok(query)),
            Ok(stocks::Target::Ambiguous { token, view, .. }) => {
                let now = stocks::now_secs();
                match self.stock_state.borrow().resolved(&token, now) {
                    Some(Some(id)) => stocks::instrument_for_id(&id)
                        .map(|instrument| Ok(stocks::StockQuery { instrument, view }))
                        .or_else(|| Some(Err(stocks::StockError::InvalidSymbol(token)))),
                    Some(None) => Some(Err(stocks::StockError::InvalidSymbol(token))),
                    None => None,
                }
            }
        }
    }

    /// A quote for the preview, if one has been fetched.
    pub fn stock_quote(&self, symbol: &str) -> Option<stocks::Quote> {
        self.stock_state.borrow().quotes.get(symbol).cloned()
    }

    /// The saved series for one view. Empty means it still needs a provider round trip.
    pub fn stock_series(&self, symbol: &str, view: View) -> Vec<Point> {
        self.stock_state.borrow().series(symbol, view)
    }

    /// The most recent quote request's outcome, if any.
    pub fn stock_refresh_failed(&self) -> Option<bool> {
        self.stock_state.borrow().refresh_failed()
    }

    /// Request a missing or stale series for the preview. Deduplicated by the state.
    pub fn ensure_stock_series(&self, instrument: &Instrument, view: View) {
        let _ = self.ensure_stock_series_inner(instrument, view, stocks::now_secs(), false);
    }

    /// Manual Update: bypass quote and history TTLs, but never duplicate an in-flight request.
    pub fn force_refresh_stock(&self, symbol: &str, view: View) -> bool {
        if !self.network_policy(true).allows(settings::Request::Manual) { return false; }
        let Some(instrument) = stocks::instrument_for_id(symbol) else {
            return false;
        };
        let now = stocks::now_secs();
        let quote = self.request_stock_quote(&instrument, now, true);
        {
            let mut state = self.stock_state.borrow_mut();
            state.history_attempts.remove(&(symbol.to_string(), view));
        }
        self.ensure_stock_series_inner(&instrument, view, now, true) || quote
    }

    pub(super) fn begin_quote(&self, now: i64) -> bool {
        let mut state = self.stock_state.borrow_mut();
        if state.quote_started.is_some() || !state.can_start_quote(now, false) {
            return false;
        }
        state.quote_started = Some(now);
        true
    }

    pub(super) fn spawn_quotes(&self, instruments: Vec<Instrument>) {
        let provider = self.stock_provider.clone();
        let sender = self.stock_sender.clone();
        std::thread::spawn(move || {
            let (quotes, succeeded) = match provider.quotes(&instruments) {
                Ok(quotes) => (quotes, true),
                Err(error) => {
                    eprintln!("Snapx stocks: quote fetch failed: {error}");
                    (Vec::new(), false)
                }
            };
            let _ = sender.send(StockEvent::Quotes { quotes, succeeded });
        });
    }

    pub(super) fn request_stock_quote(
        &self,
        instrument: &Instrument,
        now: i64,
        force: bool,
    ) -> bool {
        let request = if force { settings::Request::Manual } else { settings::Request::Query };
        if !self.network_policy(true).allows(request) { return false; }
        let stale = force
            || self
                .stock_state
                .borrow()
                .quote_is_stale(&instrument.id, now);
        if !stale {
            return false;
        }
        {
            let mut state = self.stock_state.borrow_mut();
            if state.quote_started.is_some() || !state.can_start_quote(now, force) {
                return false;
            }
            state.quote_started = Some(now);
        }
        self.spawn_quotes(vec![instrument.clone()]);
        true
    }

    pub(super) fn ensure_stock_series_inner(
        &self,
        instrument: &Instrument,
        view: View,
        now: i64,
        force: bool,
    ) -> bool {
        let request = if force { settings::Request::Manual } else { settings::Request::Query };
        if !self.network_policy(true).allows(request) { return false; }
        {
            let mut state = self.stock_state.borrow_mut();
            if !state.enabled {
                return false;
            }
            if !force && !state.series_is_stale(&instrument.id, view, now) {
                return false;
            }
            if state.history_started.contains_key(&(instrument.id.clone(), view)) || !state.can_start_history(&instrument.id, view, now) {
                return false;
            }
            state
                .history_started
                .insert((instrument.id.clone(), view), now);
        }
        let provider = self.stock_provider.clone();
        let sender = self.stock_sender.clone();
        let instrument = instrument.clone();
        std::thread::spawn(move || {
            let result = provider.series(&instrument, view);
            let _ = sender.send(StockEvent::Series {
                symbol: instrument.id,
                view,
                result,
            });
        });
        true
    }

    pub(super) fn start_backfill(&self, now: i64) {
        if !self.network_policy(true).allows(settings::Request::Startup) { return; }
        {
            let mut state = self.stock_state.borrow_mut();
            if !state.enabled {
                return;
            }
            if state.backfill_started { return; }
            if state
                .last_backfill_attempt
                .is_some_and(|last| now.saturating_sub(last) < 120)
            {
                return;
            }
            state.backfill_started = true;
            state.last_backfill_attempt = Some(now);
        }
        // One benchmark plus the instruments the user has already opened. Filling
        // every default here would hold the chart socket while the first query waits.
        let home = self.home_market();
        let mut instruments: Vec<Instrument> =
            stocks::benchmarks_for(&home).into_iter().take(1).collect();
        for id in self
            .stock_state
            .borrow()
            .history
            .tracked()
            .into_iter()
            .take(4)
        {
            let Some(instrument) = stocks::instrument_for_id(&id) else {
                continue;
            };
            if !instruments.iter().any(|known| known.id == instrument.id) {
                instruments.push(instrument);
            }
        }
        let now = stocks::now_secs();
        let instruments: Vec<Instrument> = instruments
            .into_iter()
            .filter(|instrument| {
                self.stock_state
                    .borrow()
                    .history
                    .needs_backfill(instrument, now)
            })
            .collect();
        if instruments.is_empty() {
            self.stock_state.borrow_mut().backfill_started = false;
            return;
        }
        let provider = self.stock_provider.clone();
        let sender = self.stock_sender.clone();
        let settings_path = self.network_settings_path();
        std::thread::spawn(move || {
            for (index, instrument) in instruments.into_iter().enumerate() {
                if index > 0 {
                    std::thread::sleep(Duration::from_millis(300));
                }
                if !settings::allows_path(settings_path.as_deref(), true, settings::Request::Startup) { break; }
                let result = provider.series(&instrument, View::Month);
                let _ = sender.send(StockEvent::Series {
                    symbol: instrument.id,
                    view: View::Month,
                    result,
                });
            }
            let _ = sender.send(StockEvent::BackfillDone);
        });
    }

    /// Start an unknown ticker's request only after typing has paused. Known indices
    /// are complete names and request immediately; partial ticker text never goes online.
    pub(super) fn start_debounced_stock(&self) {
        if !self.network_policy(true).allows(settings::Request::Query) {
            self.stock_debounce.borrow_mut().take();
            return;
        }
        let due = {
            let mut pending = self.stock_debounce.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_millis(400))
            {
                pending.take()
            } else {
                None
            }
        };
        if let Some((instrument, view, _)) = due {
            let now = stocks::now_secs();
            let (need_quote, need_series) = {
                let state = self.stock_state.borrow();
                (
                    state.quote_is_stale(&instrument.id, now),
                    state.series_is_stale(&instrument.id, view, now),
                )
            };
            let quote_started = !need_quote || self.request_stock_quote(&instrument, now, false);
            let series_started =
                !need_series || self.ensure_stock_series_inner(&instrument, view, now, false);
            if view != View::Month {
                let _ = self.ensure_stock_series_inner(&instrument, View::Month, now, false);
            }
            if !quote_started || !series_started {
                // Another request was in flight. Retry shortly instead of dropping the query.
                *self.stock_debounce.borrow_mut() = Some((
                    instrument,
                    view,
                    Instant::now() + Duration::from_millis(800),
                ));
            }
        }
    }

    /// Probe an ambiguous ticker once typing pauses. The answer is cached on disk.
    pub(super) fn start_debounced_resolution(&self) {
        if !self.network_policy(true).allows(settings::Request::Query) {
            self.resolution_debounce.borrow_mut().take();
            return;
        }
        let due = {
            let mut pending = self.resolution_debounce.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|(_, _, at)| *at <= Instant::now())
            {
                pending.take()
            } else {
                None
            }
        };
        let Some((token, candidates, _)) = due else { return };
        let now = stocks::now_secs();
        {
            let mut state = self.stock_state.borrow_mut();
            if !state.can_start_resolution(now) {
                *self.resolution_debounce.borrow_mut() = Some((
                    token,
                    candidates,
                    Instant::now() + Duration::from_millis(800),
                ));
                return;
            }
            state.resolution_started = Some(now);
        }
        let provider = self.stock_provider.clone();
        let sender = self.stock_sender.clone();
        std::thread::spawn(move || {
            let ids: Vec<String> = candidates
                .iter()
                .map(|instrument| instrument.id.clone())
                .collect();
            let result = provider.resolve(&ids);
            let _ = sender.send(StockEvent::Resolved { token, result });
        });
    }

    /// Build the exclusive stock row, or return `None` when this is not a stock query.
    pub(super) fn stock_reply(&self, ctx: &QueryContext) -> Option<Reply> {
        let parsed = stocks::parse_query_with_home(&ctx.query, &self.home_market())?;
        match parsed {
            Err(error) => Some(self.stock_error_reply(error)),
            Ok(stocks::Target::Resolved(stock)) => Some(self.stock_row(stock, ctx)),
            Ok(stocks::Target::Ambiguous { token, candidates, view }) => {
                let now = ctx.now.timestamp();
                match self.stock_state.borrow().resolved(&token, now) {
                    Some(Some(id)) => match stocks::instrument_for_id(&id) {
                        Some(instrument) => Some(self.stock_row(
                            stocks::StockQuery { instrument, view },
                            ctx,
                        )),
                        None => {
                            Some(self.stock_error_reply(stocks::StockError::InvalidSymbol(token)))
                        }
                    },
                    Some(None) => {
                        Some(self.stock_error_reply(stocks::StockError::InvalidSymbol(token)))
                    }
                    None => {
                        *self.resolution_debounce.borrow_mut() = Some((
                            token.clone(),
                            candidates,
                            ctx.monotonic_now + Duration::from_millis(400),
                        ));
                        Some(Reply {
                            exclusive: true,
                            intent: intent::Intent::default(),
                            rows: vec![Row {
                                kind: "stock".into(),
                                title: format!("Resolving {token}…"),
                                subtitle: "Searching the home market and US exchanges".into(),
                                icon: "x-office-spreadsheet-symbolic".into(),
                                action: Action::None,
                                score: 1000.0,
                            }],
                        })
                    }
                }
            }
        }
    }

    fn stock_error_reply(&self, error: stocks::StockError) -> Reply {
        let (title, subtitle) = stock_view::error_text(&error);
        Reply {
            exclusive: true,
            intent: intent::Intent::default(),
            rows: vec![Row {
                kind: "stock".into(),
                title,
                subtitle,
                icon: "dialog-error-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            }],
        }
    }

    fn stock_row(&self, stock: stocks::StockQuery, ctx: &QueryContext) -> Reply {
                let now = ctx.now.timestamp();
                self.stock_debounce.borrow_mut().take();
                let (known, need_quote, need_series) = {
                    let state = self.stock_state.borrow();
                    (
                        matches!(
                            stock.instrument.kind,
                            stocks::InstrumentKind::Index | stocks::InstrumentKind::Commodity
                        ),
                        state.quote_is_stale(&stock.instrument.id, now),
                        state.series_is_stale(&stock.instrument.id, stock.view, now),
                    )
                };
                if stock.instrument.kind == stocks::InstrumentKind::Commodity {
                    self.poll_rates();
                    self.request_rates();
                }
                if known {
                    let _ = self.request_stock_quote(&stock.instrument, now, false);
                    let _ =
                        self.ensure_stock_series_inner(&stock.instrument, stock.view, now, false);
                    if stock.view != View::Month {
                        let _ = self.ensure_stock_series_inner(
                            &stock.instrument,
                            View::Month,
                            now,
                            false,
                        );
                    }
                } else if (need_quote || need_series) && self.network_policy(true).allows(settings::Request::Query) {
                    *self.stock_debounce.borrow_mut() =
                        Some((stock.instrument.clone(), stock.view, ctx.monotonic_now));
                }
                let state = self.stock_state.borrow();
                let quote = state.quotes.get(&stock.instrument.id);
                let waiting =
                    state.quote_started.is_some() || self.stock_debounce.borrow().is_some();
                let network_allowed = self.network_policy(true).allows(settings::Request::Query);
                let has_history = !state.series(&stock.instrument.id, stock.view).is_empty();
                let title = stock_view::row_title(&stock, quote);
                let subtitle = if quote.is_none() && has_history {
                    if waiting { "Latest close · quote pending" } else { "Latest close · saved history" }.to_string()
                } else if quote.is_none() && !waiting && !network_allowed {
                    "No saved quote · online query updates disabled".to_string()
                } else {
                    stock_view::row_subtitle(
                        quote,
                        waiting,
                        state.last_quote_success == Some(false),
                    )
                };
                let subtitle = if quote.is_some() && state.quote_is_stale(&stock.instrument.id, now) {
                    format!("{subtitle} · stale cached quote")
                } else { subtitle };
                let action = quote
                    .map(|quote| Action::Copy {
                        text: stock_view::copy_text(&stock, Some(quote)),
                    })
                    .unwrap_or(Action::None);
                Reply {
                    exclusive: true,
                    intent: intent::Intent::default(),
                    rows: vec![Row {
                        kind: "stock".into(),
                        title,
                        subtitle,
                        icon: "x-office-spreadsheet-symbolic".into(),
                        action,
                        score: 1000.0,
                    }],
                }
    }

    /// The USD-based table used by the stock preview's gram conversions.
    pub fn currency_rates(&self) -> Option<HashMap<String, f64>> {
        self.rate_state
            .borrow()
            .table
            .as_ref()
            .map(|table| table.rates.clone())
            .or_else(|| self.rates.clone())
    }

    /// Make sure the gram conversions have a rate table to use.
    pub fn ensure_currency_rates(&self) {
        self.poll_rates();
        self.request_rates();
    }

    /// The loaded table's provider update time, `YYYY-MM-DD HH:MM:SS UTC`, for the preview.
    pub fn rates_updated(&self) -> Option<String> {
        let state = self.rate_state.borrow();
        let updated = &state.table.as_ref()?.updated;
        Some(
            chrono::DateTime::parse_from_rfc2822(updated)
                .map(|date| {
                    date.with_timezone(&chrono::Utc)
                        .format("%Y-%m-%d %H:%M:%S UTC")
                        .to_string()
                })
                .unwrap_or_else(|_| "unknown".to_string()),
        )
    }

    /// Start topping up a pair's saved days from the free daily series. A completed pair
    /// short-circuits inside the worker, so repeats cost a file read rather than a request.
    pub fn ensure_pair_history(&self, from: &str, to: &str) {
        if !self.network_policy(false).allows(settings::Request::Query) { return; }
        let key = format!("{from}/{to}");
        let mut state = self.backfill.borrow_mut();
        if state
            .requested
            .get(&key)
            .is_some_and(|at| at.elapsed() < BACKFILL_RETRY)
        {
            return;
        }
        state.requested.insert(key, Instant::now());
        let (sender, receiver) = mpsc::channel();
        state.pending.push(receiver);
        let path = rates::default_history_path();
        let (from, to) = (from.to_string(), to.to_string());
        let settings_path = self.network_settings_path();
        std::thread::spawn(move || {
            rates::backfill_with(&path, &from, &to, || settings::allows_path(settings_path.as_deref(), false, settings::Request::Query));
            let _ = sender.send(());
        });
    }

    /// Consume finished backfills. True when at least one finished, so the preview can redraw.
    pub fn poll_history_backfill(&self) -> bool {
        let mut state = self.backfill.borrow_mut();
        let before = state.pending.len();
        state.pending.retain(|receiver| {
            !matches!(
                receiver.try_recv(),
                Ok(()) | Err(mpsc::TryRecvError::Disconnected)
            )
        });
        state.pending.len() != before
    }

    pub(super) fn request_rates(&self) {
        if !self.network_policy(false).allows(settings::Request::Query) { return; }
        self.start_rate_refresh(false);
    }

    pub(super) fn start_rate_refresh(&self, force: bool) -> bool {
        let mut state = self.rate_state.borrow_mut();
        if !state.can_start(force) {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        state.pending = Some(receiver);
        state.last_attempt = Some(Instant::now());
        std::thread::spawn(move || {
            let _ = sender.send(rates::Rates::refresh_with_status(&rates::default_path()));
        });
        true
    }
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[test]
    fn cache_only_blocks_startup_query_preview_backfill_and_manual_refresh() {
        let (temp, launcher) = contracts::fixture();
        let path = temp.path().join("settings.json");
        std::fs::write(&path, r#"{"launcher":{"network":{"stocks":{"cache_only":true},"currency":{"cache_only":true}}}}"#).unwrap();
        *launcher.settings_cache.borrow_mut() = Some(crate::settings::SettingsCache::new(&path));
        launcher.stock_state.borrow_mut().enabled = true;
        launcher.rate_state.borrow_mut().enabled = true;
        assert!(!launcher.start_startup_rates());
        launcher.start_startup_stocks();
        let mut context = QueryContext::new("stocks:EGX30", 1, false);
        context.settings = Some(launcher.settings_cache.borrow_mut().as_mut().unwrap().snapshot());
        launcher.query_plan(&context);
        let instrument = stocks::default_instruments().remove(0);
        launcher.ensure_stock_series(&instrument, View::Month);
        assert!(!launcher.force_refresh_stock(&instrument.id, View::Month));
        launcher.ensure_currency_rates();
        launcher.ensure_pair_history("EUR", "EGP");
        assert!(!launcher.force_refresh_rates());
        assert!(!launcher.stock_refresh_pending());
        assert!(!launcher.rate_refresh_pending());
        assert!(launcher.stock_debounce.borrow().is_none());
        assert!(launcher.backfill.borrow().pending.is_empty());
    }

    #[test]
    fn active_quote_and_history_are_not_restarted_after_timeout() {
        let (_temp, launcher) = contracts::fixture();
        let instrument = stocks::default_instruments().remove(0);
        {
            let mut state = launcher.stock_state.borrow_mut();
            state.enabled = true;
            state.quote_started = Some(1);
            state.history_started.insert((instrument.id.clone(), View::Month), 1);
        }
        assert!(!launcher.request_stock_quote(&instrument, 10_000, true));
        assert!(!launcher.ensure_stock_series_inner(&instrument, View::Month, 10_000, true));
        assert!(launcher.stock_refresh_pending());
    }
}
