use super::*;

pub(super) fn resources(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    use crate::quick::resource;
    let resource = resource::parse_query(&ctx.query)?;
    let rows = if ctx.sample_resources {
        resource::sample(resource, &data.launcher.apps.borrow())
    } else {
        resource::loading()
    };
    Some(Reply { exclusive: true, rows, intent: ctx.intent.clone() })
}

pub(super) fn containers(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(container_query) = crate::quick::containers::parse_query(query) {
        return Some(Reply {
            exclusive: true,
            intent,
            rows: crate::quick::containers::loading(container_query.engine),
        });
    }

    None
}

pub(super) fn buffer(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if query.trim().eq_ignore_ascii_case("buffer") {
        return Some(Reply {
            exclusive: true,
            intent,
            rows: vec![Row {
                kind: "file-buffer".into(),
                title: "File buffer".into(),
                subtitle: "Review selected files".into(),
                icon: "folder-symbolic".into(),
                action: Action::OpenFileBuffer,
                score: 1000.0,
            }],
        });
    }

    None
}

pub(super) fn backup_restore(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(source) = query.trim().strip_prefix("backup restore ") {
        let source = source.trim();
        let path = Path::new(source);
        if path.is_absolute()
            && !path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
            && path.file_name().is_some()
        {
            return Some(Reply { exclusive: true, intent, rows: vec![Row {
                    kind: "backup".into(), title: format!("Review backup from {source}"),
                    subtitle: "Enter reviews files and conflicts before confirmation · Existing files are kept".into(),
                    icon: "document-open-symbolic".into(), action: Action::RestoreBackup { source: source.into() }, score: 1000.0,
                }] });
        }
    }

    None
}

pub(super) fn backup_export(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(destination) = query.trim().strip_prefix("backup export ") {
        let destination = destination.trim();
        let path = Path::new(destination);
        if path.is_absolute()
            && !path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
            && path.file_name().is_some()
        {
            return Some(Reply {
                exclusive: true,
                intent,
                rows: vec![Row {
                    kind: "backup".into(),
                    title: format!("Export backup to {destination}"),
                    subtitle:
                        "Enter exports settings, notes, events and reminders · Index excluded"
                            .into(),
                    icon: "document-save-symbolic".into(),
                    action: Action::ExportBackup {
                        destination: destination.into(),
                    },
                    score: 1000.0,
                }],
            });
        }
    }

    None
}

pub(super) fn create_event(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(rest) = query.trim().strip_prefix("event add ") {
        if let Some((date, title)) = rest.split_once(' ') {
            let title = title.trim();
            let (recurrence, title) = if let Some(title) = title.strip_prefix("every day ") {
                (Some(crate::quick::events::Recurrence::Daily), title.trim())
            } else if let Some(title) = title.strip_prefix("every week ") {
                (Some(crate::quick::events::Recurrence::Weekly), title.trim())
            } else if let Some(title) = title.strip_prefix("every month ") {
                (
                    Some(crate::quick::events::Recurrence::Monthly),
                    title.trim(),
                )
            } else {
                (None, title)
            };
            if !(recurrence.is_none() && title.starts_with("every "))
                && crate::quick::events::valid_input(date, title)
            {
                let repeat = recurrence.map(|r| r.label()).unwrap_or("One time");
                return Some(Reply {
                    exclusive: true,
                    intent,
                    rows: vec![Row {
                        kind: "event".into(),
                        title: format!("Add event: {title}"),
                        subtitle: format!("{date} · All day · {repeat} · Enter saves"),
                        icon: "x-office-calendar-symbolic".into(),
                        action: Action::CreateEvent {
                            date: date.into(),
                            title: title.into(),
                            recurrence,
                        },
                        score: 1000.0,
                    }],
                });
            }
        }
    }
    None
}

pub(super) fn snippet_editor(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if query.trim().eq_ignore_ascii_case("snippets edit") {
        return Some(Reply {
            exclusive: true,
            intent,
            rows: vec![Row {
                kind: "snippet".into(),
                title: "Edit snippets".into(),
                subtitle: "Create, edit or delete saved snippets".into(),
                icon: "accessories-text-editor-symbolic".into(),
                action: Action::EditSnippets,
                score: 1000.0,
            }],
        });
    }

    None
}

pub(super) fn quicklink_editor(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if query.trim().eq_ignore_ascii_case("links edit") {
        return Some(Reply {
            exclusive: true,
            intent,
            rows: vec![Row {
                kind: "quicklink".into(),
                title: "Edit quicklinks".into(),
                subtitle: "Create, edit or delete quicklinks in Snapx".into(),
                icon: "accessories-text-editor-symbolic".into(),
                action: Action::EditQuicklinks,
                score: 1000.0,
            }],
        });
    }

    None
}

pub(super) fn quick(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let intent = ctx.intent.clone();
    let quick_reply = data
        .quick
        .as_ref()
        .expect("quick prelude precedes quick provider");
    let mut rows = Vec::new();
    for (index, suggestion) in quick_reply.suggestions.iter().enumerate() {
        rows.push(Row {
            kind: suggestion.kind.to_string(),
            title: suggestion.title.clone(),
            subtitle: suggestion.subtitle.clone(),
            icon: suggestion.icon.to_string(),
            action: match &suggestion.action {
                QuickAction::Copy { text } => Action::Copy { text: text.clone() },
                QuickAction::OpenUrl { url } => Action::OpenUrl { url: url.clone() },
                QuickAction::System { id } => Action::System { id: id.clone() },
                QuickAction::Shell { command } => Action::Shell {
                    command: command.clone(),
                },
                QuickAction::Agent { prompt } => Action::Agent {
                    prompt: prompt.clone(),
                },
                QuickAction::None => Action::None,
            },
            score: 1000.0 - index as f64,
        });
    }
    Some(Reply {
        exclusive: quick_reply.exclusive,
        rows,
        intent,
    })
}
