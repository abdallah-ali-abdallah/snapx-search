//! Ordering, merge policy and service execution live here, away from provider row construction.
use super::*;
use providers::{Claim, ProviderOutcome, ProviderSnapshots, ResultProvider, WorkKind, WorkRequest};

pub(super) fn plan(launcher: &Launcher, context: &QueryContext) -> QueryPlan {
    plan_with_services(launcher, context, run_work)
}

fn plan_with_services(
    launcher: &Launcher,
    context: &QueryContext,
    mut services: impl FnMut(
        &WorkRequest,
        &QueryContext,
        &mut ProviderSnapshots<'_>,
    ) -> Option<ProviderOutcome>,
) -> QueryPlan {
    let _session = launcher.lazy_query_session(context.usage.clone());
    let config = context.settings.as_ref().map(|s| settings::Config::from_settings(s.value())).unwrap_or_default();
    let mut deferred = Vec::new();
    let mut data = ProviderSnapshots {
        launcher,
        quick: None,
    };
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut intent = context.intent.clone();
    for provider in providers::REGISTRY {
        let id = provider.id().0;
        // The prelude must always run, and quick must still claim its query even when hidden.
        if id != "quick" && settings::provider_category(id).is_some_and(|category| !config.enabled(category)) { continue; }
        if !config.commands && settings::command_provider(id) { continue; }
        let outcome = filter_outcome(provider.query(context, &data), id, &config);
        let mut exclusive = None;
        for work in &outcome.work {
            if work.note_query().is_some() && !context.search_notes {
                deferred.push(work.clone());
            } else if let Some(completion) = services(work, context, &mut data) {
                // Run the provider's requested work in order, even if an earlier work item claimed it.
                if exclusive.is_none() {
                    exclusive = merge_outcome(
                        filter_outcome(completion, id, &config),
                        provider.merge,
                        &mut rows,
                        &mut seen,
                        &mut intent,
                    );
                }
            }
        }
        if exclusive.is_none() {
            exclusive = merge_outcome(outcome, provider.merge, &mut rows, &mut seen, &mut intent);
        }
        if let Some(reply) = exclusive {
            return QueryPlan { reply, deferred };
        }
    }
    let mut counts = HashMap::<&str, usize>::new();
    rows.retain(|row| match settings::row_category(&row.kind) {
        Some(category) => { let count = counts.entry(category).or_default(); *count += 1; *count <= config.limit(category) }
        None => true,
    });
    if config.has_custom_order() {
        rows.sort_by_key(|row| settings::row_category(&row.kind)
            .and_then(|id| config.order.iter().position(|candidate| candidate == id))
            .unwrap_or(config.order.len()));
    }
    QueryPlan {
        reply: Reply {
            exclusive: false,
            rows,
            intent,
        },
        deferred,
    }
}
fn filter_outcome(mut outcome: ProviderOutcome, id: &str, config: &settings::Config) -> ProviderOutcome {
    if id == "quick" && !config.enabled("quick") {
        outcome.rows.retain(|row| settings::is_command_provider_kind(&row.kind));
    }
    outcome.rows.retain(|row| config.action_allowed(&row.action, &row.kind));
    if let Some(category) = settings::provider_category(id) {
        if id == "clipboard" {
            let mut count = 0;
            outcome.rows.retain(|row| row.kind == "status" || { count += 1; count <= config.limit(category) });
        } else {
            outcome.rows.truncate(config.limit(category));
        }
    }
    outcome
}


fn merge_outcome(
    outcome: ProviderOutcome,
    merge: fn(&mut Vec<Row>, &mut HashSet<String>, Row),
    rows: &mut Vec<Row>,
    seen: &mut HashSet<String>,
    intent: &mut intent::Intent,
) -> Option<Reply> {
    if let Some(value) = outcome.intent {
        *intent = value;
    }
    if outcome.claim == Claim::Exclusive {
        return Some(Reply {
            exclusive: true,
            rows: outcome.rows,
            intent: intent.clone(),
        });
    }
    for row in outcome.rows {
        merge(rows, seen, row);
    }
    None
}

fn run_work(
    work: &WorkRequest,
    current: &QueryContext,
    data: &mut ProviderSnapshots<'_>,
) -> Option<ProviderOutcome> {
    if !work.matches(current) {
        return None;
    }
    let launcher = data.launcher;
    match &work.kind {
        WorkKind::Markets => {
            launcher.poll_stocks();
            let reply = launcher.stock_reply(&work.context);
            if reply.is_none() {
                launcher.stock_debounce.borrow_mut().take();
            }
            reply.map(ProviderOutcome::from_reply)
        }
        WorkKind::QuickPrelude => {
            let query = &work.context.query;
            if settings::context_enabled(&work.context, "quick") && quick::units::wants_rates(query) {
                launcher.request_rates();
            }
            launcher.poll_rates();
            let state = launcher.rate_state.borrow();
            let table = state
                .table
                .as_ref()
                .map(|r| &r.rates)
                .or(launcher.rates.as_ref());
            let mut reply = quick::reply_at(
                query,
                table,
                &launcher.shortcuts,
                work.context.now.with_timezone(&chrono::Local),
            );
            if quick::units::wants_rates(query) && state.table.is_none() && state.pending.is_some()
            {
                for suggestion in &mut reply.suggestions {
                    if suggestion.kind == "convert" {
                        suggestion.subtitle = "Fetching currency rates…".into();
                    }
                }
            }
            if quick::units::wants_rates(query) && state.table.as_ref().is_some_and(|table| table.stale()) {
                for suggestion in &mut reply.suggestions {
                    if suggestion.kind == "convert" && !matches!(&suggestion.action, QuickAction::None) {
                        suggestion.subtitle = "Stale cached currency rate · Enter copies".into();
                    }
                }
            }
            data.quick = Some(reply);
            None
        }
        WorkKind::Read(lane) => lane(&work.context, data).map(ProviderOutcome::from_reply),
        WorkKind::NoteSearch(query) => Some(ProviderOutcome::from_reply(Reply {
            exclusive: true,
            rows: notes::search(&notes::directory(), query, settings::context_limit(&work.context, "notes", 20)).into_iter().map(note_row).collect(),
            intent: work.context.intent.clone(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use providers::{Claim, ProviderId};
    #[test]
    fn configured_providers_and_quick_commands_are_independent() {
        let (temp, launcher) = contracts::fixture();
        let path = temp.path().join("launcher-settings.json");
        std::fs::write(&path, r#"{"launcher":{"commands":false,"providers":{"apps":{"enabled":false},"quick":{"enabled":true}}}}"#).unwrap();
        let mut cache = crate::settings::SettingsCache::new(&path);
        let mut context = QueryContext::new("Nile", 1, false);
        context.settings = Some(cache.snapshot());
        let result = launcher.query_plan(&context).reply;
        assert!(result.rows.iter().any(|row| row.kind == "alias"));
        assert!(result.rows.iter().all(|row| row.kind != "app"));
        context.query = "2+2".into();
        let result = launcher.query_plan(&context).reply;
        assert!(result.exclusive && result.rows.iter().any(|row| row.kind == "calc"));
        context.query = "sh: echo hello".into();
        let result = launcher.query_plan(&context).reply;
        assert!(result.exclusive && result.rows.is_empty());
        std::fs::write(&path, r#"{"launcher":{"commands":true,"providers":{"quick":{"enabled":false}}}}"#).unwrap();
        context.settings = Some(cache.snapshot());
        let result = launcher.query_plan(&context).reply;
        assert!(result.exclusive && result.rows.iter().any(|row| row.kind == "shell"));
        context.query = "2+2".into();
        let result = launcher.query_plan(&context).reply;
        assert!(result.exclusive && result.rows.is_empty());
    }
    #[test]
    fn custom_order_and_budget_change_only_nonexclusive_groups() {
        let (temp, launcher) = contracts::fixture();
        let path = temp.path().join("order.json");
        std::fs::write(&path, r#"{"launcher":{"order":["apps","aliases"],"providers":{"apps":{"limit":1}}}}"#).unwrap();
        let mut cache = crate::settings::SettingsCache::new(path);
        let mut context = QueryContext::new("Nile", 2, false);
        context.settings = Some(cache.snapshot());
        let reply = launcher.query_plan(&context).reply;
        assert!(!reply.exclusive);
        assert_eq!(reply.rows.first().map(|row| row.kind.as_str()), Some("app"));
        assert_eq!(reply.rows.iter().filter(|row| row.kind == "app").count(), 1);
        context.query = "2+2".into();
        let reply = launcher.query_plan(&context).reply;
        assert!(reply.exclusive && reply.rows.iter().all(|row| row.kind == "calc"));
    }
    #[test]
    fn ordered_claims_stop_later_work_and_only_matching_reads_are_requested() {
        let (_temp, launcher) = contracts::fixture();
        for (query, expected_work) in [
            ("time: Invalid/Nowhere", vec![]),
            ("cpu:", vec![]),
            ("stocks: ???", vec!["stocks"]),
            ("emoji laugh", vec!["stocks", "quick-prelude"]),
            ("buffer", vec!["stocks", "quick-prelude"]),
            ("2*3", vec!["stocks", "quick-prelude"]),
            ("Nile", vec!["stocks", "quick-prelude"]),
            ("cb Nile", vec!["stocks", "quick-prelude", "clipboard"]),
            ("snip addr", vec!["stocks", "quick-prelude", "snippets"]),
            ("note new Cairo", vec!["stocks", "quick-prelude"]),
        ] {
            let mut calls = Vec::new();
            let context = QueryContext::new(query, 1, false);
            let plan = plan_with_services(&launcher, &context, |work, current, data| {
                calls.push(work.provider_id.0);
                run_work(work, current, data)
            });
            assert_eq!(calls, expected_work, "{query}");
            assert!(plan.deferred.is_empty());
        }
    }
    #[test]
    fn deferred_notes_are_owned_and_every_changed_query_identity_rejects_old_rows() {
        let (temp, launcher) = contracts::fixture();
        let mut context = QueryContext::new("notes Nile", 7, false);
        let settings_path = temp.path().join("settings.json");
        std::fs::write(&settings_path, r#"{"roots":["/Work"]}"#).unwrap();
        let mut settings = crate::settings::SettingsCache::new(&settings_path);
        context.settings = Some(settings.snapshot());
        let mut plan = launcher.query_plan(&context);
        assert!(plan.reply.exclusive);
        assert!(plan.reply.rows.is_empty());
        assert_eq!(plan.deferred.len(), 1);
        let request = plan.deferred.pop().unwrap();
        assert_eq!(request.provider_id, ProviderId("notes"));
        assert_eq!(request.note_query(), Some("Nile"));
        let mut changed = Vec::new();
        let mut generation = context.clone();
        generation.generation += 1;
        changed.push(generation);
        let mut query = context.clone();
        query.query = "notes Cairo".into();
        changed.push(query);
        let mut mode = context.clone();
        mode.mode = "apps".into();
        changed.push(mode);
        let mut filter = context.clone();
        filter.file_filters = Some(crate::search_filters::FilterSpec::default());
        changed.push(filter);
        std::fs::write(&settings_path, r#"{"roots":[]}"#).unwrap();
        let mut scope = context.clone();
        scope.settings = Some(settings.snapshot());
        changed.push(scope);
        for current in changed {
            assert!(!request.matches(&current));
            assert!(request
                .clone()
                .complete_rows(Vec::new(), Claim::Exclusive)
                .accept(&current)
                .is_none());
        }
        let row = Row {
            kind: "note".into(),
            title: "Nile".into(),
            subtitle: "fixture".into(),
            icon: "text".into(),
            action: Action::OpenNote {
                id: "stable".into(),
            },
            score: 900.0,
        };
        let completed = request
            .complete_rows(vec![row], Claim::Exclusive)
            .accept(&context)
            .unwrap();
        assert_eq!(completed.claim, Claim::Exclusive);
        assert_eq!(completed.rows[0].title, "Nile");
        // A slow response cannot complete an exclusive newer command.
        let next = QueryContext::new("2*3", 8, false);
        assert!(launcher.query_plan(&next).reply.exclusive);
    }
    #[test]
    fn stale_work_never_calls_services_and_explicit_usage_snapshot_stays_pinned() {
        let (temp, launcher) = contracts::fixture();
        let mut context = QueryContext::new("", 1, false);
        let usage_path = temp.path().join("usage.json");
        std::fs::write(&usage_path, r#"{"gimp":{"count":10,"last":9999999999}}"#).unwrap();
        let mut cache = apps::UsageCache::new(&usage_path);
        context.usage = Some(cache.snapshot());
        std::fs::write(
            &usage_path,
            r#"{"firefox":{"count":100,"last":9999999999}}"#,
        )
        .unwrap();
        assert_eq!(launcher.suggest_context(&context).rows[0].title, "GIMP");
        context.usage = None;
        assert_eq!(launcher.suggest_context(&context).rows[0].title, "Firefox");
        let outer = launcher.query_session();
        std::fs::write(&usage_path, r#"{"gimp":{"count":1000,"last":9999999999}}"#).unwrap();
        assert_eq!(launcher.suggest_context(&context).rows[0].title, "Firefox");
        assert_eq!(launcher.app_rows("", 10)[0].title, "Firefox");
        drop(outer);
        assert_eq!(launcher.suggest_context(&context).rows[0].title, "GIMP");
        let work = WorkRequest {
            provider_id: ProviderId("stocks"),
            context: context.clone(),
            kind: WorkKind::Markets,
        };
        let mut newer = context.clone();
        newer.generation += 1;
        let mut data = ProviderSnapshots {
            launcher: &launcher,
            quick: None,
        };
        assert!(run_work(&work, &newer, &mut data).is_none());
        assert!(data.quick.is_none());
    }
}

#[cfg(test)]
mod lazy_usage_tests {
    use super::*;

    #[test]
    fn exclusive_providers_do_not_read_usage_and_the_app_lane_pins_it_only_on_demand() {
        let (temp, launcher) = contracts::fixture();
        let usage = temp.path().join("usage.json");
        std::fs::write(&usage, r#"{"gimp":{"count":10,"last":9999999999}}"#).unwrap();
        for query in [
            "time: Invalid/Nowhere",
            "cpu:",
            "stocks: ???",
            "2*3",
            "buffer",
            "note new Nile",
        ] {
            assert!(launcher.suggest_deferred_notes(query).exclusive, "{query}");
            assert_eq!(
                launcher.usage_content_reads(),
                0,
                "exclusive source read usage for {query}"
            );
            assert!(!launcher.query_active.get());
            assert!(launcher.query_usage.borrow().is_none());
        }
        assert_eq!(launcher.suggest("").rows[0].title, "GIMP");
        assert_eq!(launcher.usage_content_reads(), 1);
        assert!(!launcher.query_active.get());
        assert!(launcher.query_usage.borrow().is_none());
        let outer = launcher.lazy_query_session(None);
        assert!(launcher.query_usage.borrow().is_none());
        assert_eq!(launcher.app_rows("", 10)[0].title, "GIMP");
        std::fs::write(&usage, r#"{"firefox":{"count":100,"last":9999999999}}"#).unwrap();
        assert_eq!(launcher.suggest("").rows[0].title, "GIMP");
        assert_eq!(launcher.app_rows("", 10)[0].title, "GIMP");
        assert_eq!(launcher.usage_content_reads(), 1);
        drop(outer);
        assert_eq!(launcher.suggest("").rows[0].title, "Firefox");
        assert_eq!(launcher.usage_content_reads(), 2);
        // Calls outside a query continue observing external writes instead of keeping a session pin.
        std::fs::write(&usage, r#"{"gimp":{"count":1000,"last":9999999999}}"#).unwrap();
        assert_eq!(launcher.app_rows("", 10)[0].title, "GIMP");
        assert_eq!(launcher.usage_content_reads(), 3);
    }
}
