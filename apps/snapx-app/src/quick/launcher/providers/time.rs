use super::*;

pub(super) fn city_mode(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    if let Some(text) = city_time::mode_query(query) {
        let mut rows: Vec<Row> = city_time::mode_results(text, ctx.now)
            .into_iter()
            .enumerate()
            .map(|(index, city)| Row {
                kind: "city_time".into(),
                title: format!("{} · {}", city.city, city.time),
                subtitle: format!(
                    "{} · {} · {} · Enter copies",
                    city.country, city.zone, city.offset
                ),
                icon: "preferences-system-time-symbolic".into(),
                action: Action::Copy { text: city.time },
                score: 1000.0 - index as f64,
            })
            .collect();
        if rows.is_empty() {
            rows.push(Row {
                kind: "city_time".into(),
                title: "No matching city or time zone".into(),
                subtitle: "Try a city, region, or IANA time zone such as Europe/London".into(),
                icon: "preferences-system-time-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            });
        }
        return Some(Reply {
            exclusive: true,
            rows,
            intent: intent::analyze(query),
        });
    }
    None
}

pub(super) fn timer(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    if let Some(command) = crate::quick::timer::parse(query) {
        use crate::quick::timer::Command;
        let now = ctx.monotonic_now;
        let timer = launcher.timer.borrow();
        let row = |title: String, subtitle: String, action: Action| Row {
            kind: "timer".into(),
            title,
            subtitle,
            icon: "preferences-system-time-symbolic".into(),
            action,
            score: 1000.0,
        };
        let rows = match command {
            Command::Start { seconds, name } => {
                let exists = timer.remaining(&name, now).is_some();
                vec![row(
                    if exists {
                        format!("Replace timer {name}: {seconds} seconds")
                    } else {
                        format!("Start timer {name}: {seconds} seconds")
                    },
                    if exists {
                        "Enter replaces this timer · Ends when Snapx exits"
                    } else {
                        "Enter starts · Ends when Snapx exits"
                    }
                    .into(),
                    Action::StartTimer { seconds, name },
                )]
            }
            Command::Cancel { name } => {
                if timer.remaining(&name, now).is_some() {
                    vec![row(
                        format!("Cancel timer {name}"),
                        "Enter cancels this timer".into(),
                        Action::CancelTimer { name },
                    )]
                } else {
                    vec![row(
                        format!("No active timer named {name}"),
                        "Use timer status to list timers".into(),
                        Action::None,
                    )]
                }
            }
            Command::Status => {
                let timers = timer.all(now);
                if timers.is_empty() {
                    vec![row(
                        "No active timers".into(),
                        "Start one with timer 5m tea".into(),
                        Action::None,
                    )]
                } else {
                    timers
                        .into_iter()
                        .map(|(name, remaining)| {
                            row(
                                format!(
                                    "{name}: {} seconds remaining",
                                    remaining.as_secs().saturating_add(1)
                                ),
                                "Enter cancels this timer · Timers end when Snapx exits".into(),
                                Action::CancelTimer { name },
                            )
                        })
                        .collect()
                }
            }
        };
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn city_conversions(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let mut rows = Vec::new();
    for (index, conversion) in city_time::convert(query).into_iter().enumerate() {
        rows.push(Row {
            kind: "city_time_conversion".into(),
            title: conversion.title,
            subtitle: conversion.subtitle,
            icon: "preferences-system-time-symbolic".into(),
            action: conversion
                .copy
                .map(|text| Action::Copy { text })
                .unwrap_or(Action::None),
            score: 960.0 - index as f64,
        });
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}

pub(super) fn city_lookup(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for (index, city) in city_time::lookup(query, ctx.now).into_iter().enumerate() {
        let title = format!("{} · {}", city.city, city.time);
        push_unique(
            &mut rows,
            &mut seen,
            Row {
                kind: "city_time".into(),
                title,
                subtitle: format!("{} · {} · {}", city.country, city.zone, city.offset),
                icon: "preferences-system-time-symbolic".into(),
                action: Action::Copy { text: city.time },
                score: 950.0 - index as f64,
            },
        );
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}
