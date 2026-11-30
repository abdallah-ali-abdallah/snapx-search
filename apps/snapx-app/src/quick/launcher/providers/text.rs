use super::*;

pub(super) fn emoji(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(text) = emoji_query(query) {
        let rows = emoji::search(&text, settings::context_limit(ctx, "emoji", EMOJI_LIMIT))
            .into_iter()
            .enumerate()
            .map(|(index, found)| emoji_row(&found, 600.0 - index as f64))
            .collect();
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn symbols(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some((kind, text)) = picker_query(query) {
        let rows = symbols::search(kind, &text, settings::context_limit(ctx, "symbols", 20))
            .into_iter()
            .map(|item| Row {
                kind: match item.kind {
                    symbols::Kind::Symbol => "symbol",
                    symbols::Kind::Emoticon => "emoticon",
                }
                .into(),
                title: item.value.into(),
                subtitle: item.name.into(),
                icon: "accessories-character-map-symbolic".into(),
                action: Action::Copy {
                    text: item.value.into(),
                },
                score: 900.0,
            })
            .collect();
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn aliases(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    if let Some(row) = launcher.alias_row(query) {
        push_unique(&mut rows, &mut seen, row);
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}

pub(super) fn apps(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    if routing::CatalogPolicy::for_context(ctx).applications {
        for (index, entry) in launcher
            .rank_apps(query, &launcher.apps.borrow(), settings::context_limit(ctx, "apps", APP_LIMIT))
            .into_iter()
            .enumerate()
        {
            push_unique(&mut rows, &mut seen, app_row(&entry, 880.0 - index as f64));
        }
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}

pub(super) fn desktop_settings(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    if !routing::CatalogPolicy::for_context(ctx).settings || ctx.query.trim().chars().count() < 2 {
        return None;
    }
    let limit = settings::context_limit(ctx, "settings", 3);
    let mut rows = data.launcher.settings_rows(&ctx.query, limit);
    if rows.is_empty() && quick::omarchy::query_allows_actions(&ctx.query) {
        rows = data.launcher.with_omarchy_entries(|entries| {
            quick::omarchy::search(entries, &ctx.query).into_iter().take(limit)
                .map(|entry| quick::omarchy::row(&entry)).collect()
        });
    }
    (!rows.is_empty()).then(|| Reply { exclusive: false, rows, intent: ctx.intent.clone() })
}
