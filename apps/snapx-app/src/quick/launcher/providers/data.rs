use super::*;

pub(super) fn kill(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    if let Some(kill_query) = crate::quick::kill::parse_query(query) {
        let processes = ctx
            .processes
            .clone()
            .unwrap_or_else(crate::quick::kill::scan_processes);
        let rows =
            crate::quick::kill::suggest_rows_from(&kill_query, &launcher.apps.borrow(), &processes);
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn reminders(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if query.trim() == "reminders" {
        let dir = crate::quick::reminders::directory();
        let now = ctx.now;
        let rows = match crate::quick::reminders::list(&dir) {
            Ok(items) if items.is_empty() => vec![Row {
                kind: "reminder".into(),
                title: "No reminders".into(),
                subtitle: "Open an event and select Add reminder".into(),
                icon: "preferences-system-time-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            }],
            Ok(items) => items
                .into_iter()
                .enumerate()
                .map(|(i, reminder)| {
                    let done =
                        reminder.completed || crate::quick::reminders::is_done(&dir, &reminder.id);
                    let status = if done {
                        "Completed"
                    } else if reminder.due_utc <= now {
                        "Due or missed"
                    } else {
                        "Scheduled"
                    };
                    Row {
                        kind: "reminder".into(),
                        title: reminder.title,
                        subtitle: format!(
                            "{} · {status} · {}",
                            reminder
                                .due_utc
                                .with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M %:z"),
                            if done {
                                "Completed"
                            } else {
                                "Enter marks complete"
                            }
                        ),
                        icon: "preferences-system-time-symbolic".into(),
                        action: if done {
                            Action::None
                        } else {
                            Action::CompleteReminder { id: reminder.id }
                        },
                        score: 1000.0 - i as f64,
                    }
                })
                .collect(),
            Err(error) => vec![Row {
                kind: "reminder".into(),
                title: "Cannot list reminders".into(),
                subtitle: error.to_string(),
                icon: "dialog-error-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            }],
        };
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn events(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if query.trim() == "events" || query.trim().starts_with("events ") {
        let filter = query
            .trim()
            .strip_prefix("events ")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let rows = match crate::quick::events::list(&crate::quick::events::directory(), filter) {
            Ok(events) if events.is_empty() => vec![Row {
                kind: "event".into(),
                title: "No events found".into(),
                subtitle: "Add one with event add YYYY-MM-DD title".into(),
                icon: "x-office-calendar-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            }],
            Ok(events) => events
                .into_iter()
                .enumerate()
                .map(|(i, event)| Row {
                    kind: "event".into(),
                    title: event.title.clone(),
                    subtitle: format!(
                        "{} · {} · Preview adds one reminder · Delete removes the series",
                        event.date,
                        event.recurrence.map(|r| r.label()).unwrap_or("One time")
                    ),
                    icon: "x-office-calendar-symbolic".into(),
                    action: Action::DeleteEvent {
                        id: event.id,
                        date: event.date,
                        title: event.title,
                    },
                    score: 1000.0 - i as f64,
                })
                .collect(),
            Err(error) => vec![Row {
                kind: "event".into(),
                title: "Cannot list events".into(),
                subtitle: error.to_string(),
                icon: "dialog-error-symbolic".into(),
                action: Action::None,
                score: 1000.0,
            }],
        };
        return Some(Reply {
            exclusive: true,
            intent,
            rows,
        });
    }

    None
}

pub(super) fn clipboard_control(
    ctx: &QueryContext,
    _data: &ProviderSnapshots<'_>,
) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    if let Some(command) = clipboard_control_query(query) {
        use crate::quick::clipboard::{capture_supported, ClipboardConfig};
        let config = ClipboardConfig::load_checked(&ClipboardConfig::path());
        let (title, subtitle, action) = match (command, config) {
            (_, Err(_)) => (
                "Clipboard settings are invalid".to_string(),
                "Fix clipboard.json before changing capture".to_string(),
                Action::None,
            ),
            (_, Ok(_)) if capture_supported() == Some(false) => (
                "Automatic clipboard capture is unavailable on this desktop".into(),
                "Saved history stays available".into(),
                Action::None,
            ),
            (ClipboardControl::Status, Ok(config)) => (
                format!(
                    "Clipboard capture {}",
                    if config.enabled { "enabled in settings" } else { "paused" }
                ),
                "Saved history stays available".into(),
                Action::None,
            ),
            (ClipboardControl::Pause, Ok(config)) if !config.enabled => (
                "Clipboard capture already paused".into(),
                "Saved history stays available".into(),
                Action::None,
            ),
            (ClipboardControl::Resume, Ok(config)) if config.enabled => (
                "Clipboard capture already enabled in settings".into(),
                "Capture depends on the current session".into(),
                Action::None,
            ),
            (ClipboardControl::Pause, Ok(_)) => (
                "Pause clipboard capture".into(),
                "Enter pauses capture; saved history stays available".into(),
                Action::SetClipboardCapture { enabled: false },
            ),
            (ClipboardControl::Resume, Ok(_)) => (
                "Resume clipboard capture".into(),
                "Enter resumes capture; configured retention applies".into(),
                Action::SetClipboardCapture { enabled: true },
            ),
        };
        return Some(Reply {
            exclusive: true,
            intent,
            rows: vec![Row {
                kind: "clipboard_status".into(),
                title,
                subtitle,
                icon: "edit-paste-symbolic".into(),
                action,
                score: 1000.0,
            }],
        });
    }

    None
}

pub(super) fn quicklinks(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    if let Some(query) = quicklink_query(query) {
        let rows = launcher
            .quicklinks
            .search(&query)
            .into_iter()
            .filter_map(|link| {
                let action = match link.kind {
                    Kind::File => Action::OpenPath {
                        path: link.target.clone(),
                        directory: false,
                    },
                    Kind::Folder => Action::OpenPath {
                        path: link.target.clone(),
                        directory: true,
                    },
                    Kind::App
                        if launcher
                            .apps
                            .borrow()
                            .iter()
                            .any(|app| app.id == link.target) =>
                    {
                        Action::LaunchApp {
                            id: link.target.clone(),
                            files: Vec::new(),
                        }
                    }
                    Kind::App => return None,
                    Kind::Url => Action::OpenUrl {
                        url: link.target.clone(),
                    },
                };
                Some(Row {
                    kind: "quicklink".into(),
                    title: link.name,
                    subtitle: link.target,
                    icon: "emblem-symbolic-link-symbolic".into(),
                    action,
                    score: 900.0,
                })
            })
            .collect();
        return Some(Reply {
            exclusive: true,
            rows,
            intent,
        });
    }

    None
}

pub(super) fn notes(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    // Notes are explicit commands: searching never creates a file.
    if let Some(command) = note_command(query) {
        let rows = match command {
            NoteCommand::Create(text) => vec![Row {
                kind: "note".into(),
                title: format!("Create note: {text}"),
                subtitle: "Create a local note · Enter saves".into(),
                icon: "document-new-symbolic".into(),
                action: Action::CreateNote { text },
                score: 1000.0,
            }],
            NoteCommand::Search(query) => {
                if ctx.search_notes {
                    note_rows(&query)
                } else {
                    Vec::new()
                }
            }
        };
        return Some(Reply {
            exclusive: true,
            rows,
            intent,
        });
    }

    None
}

pub(super) fn clipboard(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    if let Some(text) = clipboard_query(query) {
        #[cfg(all(feature = "desktop", target_os = "linux"))]
        if crate::quick::clipboard_watch::wayland_unavailable() {
            rows.push(Row {
                kind: "status".into(),
                title: "Clipboard capture unavailable".into(),
                subtitle:
                    "Wayland data-control is unavailable; existing history is still accessible"
                        .into(),
                icon: "dialog-warning-symbolic".into(),
                action: Action::None,
                score: 710.0,
            });
        }
        if let Some(store) = &launcher.clipboard {
            let limit = settings::context_limit(ctx, "clipboard", CLIPBOARD_LIMIT);
            let entries = if text.is_empty() {
                store.entries(limit).unwrap_or_default()
            } else if text.eq_ignore_ascii_case("recent") {
                store.recent(limit).unwrap_or_default()
            } else {
                store.search(&text, limit).unwrap_or_default()
            };
            for (index, entry) in entries.into_iter().enumerate() {
                push_unique(
                    &mut rows,
                    &mut seen,
                    clipboard_row(&entry, 700.0 - index as f64),
                );
            }
        }
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}

pub(super) fn snippets(ctx: &QueryContext, data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let query = ctx.query.as_str();
    let intent = ctx.intent.clone();
    let launcher = data.launcher;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    if let Some(text) = snippet_query(query) {
        for (index, snippet) in launcher
            .snippets
            .search(&text, settings::context_limit(ctx, "snippets", SNIPPET_LIMIT))
            .into_iter()
            .enumerate()
        {
            push_unique(
                &mut rows,
                &mut seen,
                snippet_row(&snippet, 650.0 - index as f64),
            );
        }
    }

    Some(Reply {
        exclusive: false,
        rows,
        intent,
    })
}
