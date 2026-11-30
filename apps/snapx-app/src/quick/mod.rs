//! The quick launcher's pure decision layer: calculator, units, web shortcuts and system commands.
//!
//! The app asks `snapx serve` for these on every keystroke. Nothing here touches the index, the model or
//! the network, so the module is cheap and fully unit-testable.

use std::collections::HashMap;

use serde::Serialize;

pub mod calc;
pub mod calendar;
pub mod base;
pub mod events;
pub mod reminders;
pub mod backup;
pub mod timer;
pub mod city_time;
pub mod date;
pub mod snippets;
pub mod rates;
pub mod stocks;
pub mod stock_view;
pub mod emoji;
pub mod emoji_semantic;
mod emoji_annotations;
pub mod symbols;
pub mod clipboard;
#[cfg(all(feature = "desktop", target_os = "linux"))]
pub mod clipboard_watch;
pub mod clipboard_images;
pub mod clipboard_files;
pub mod apps;
#[cfg(target_os = "macos")]
pub mod apps_macos;
#[cfg(target_os = "macos")]
pub mod macos_settings;
pub mod locale;
#[cfg(target_os = "macos")]
mod macos_icons;
pub mod desktop_settings;
mod kde_settings;
pub mod catalog;
pub mod agent;
pub mod launcher;
pub mod omarchy;
pub mod notes;
pub mod source_stats;
pub mod name_search;
pub mod history;
pub mod quicklinks;
pub use crate::intent;
pub mod integration;
pub mod kill;
#[cfg(target_os = "macos")]
mod process_macos;
pub mod resource;
pub mod network_history;
pub mod network;
pub mod containers;
pub use snapx_platform_api::platform;
pub mod system;
pub mod terminal;
pub mod units;
pub mod web;

#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub kind: &'static str,
    pub title: String,
    pub subtitle: String,
    pub icon: &'static str,
    pub action: Action,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Copy { text: String },
    OpenUrl { url: String },
    System { id: String },
    Shell { command: String },
    Agent { prompt: String },
    None,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct QuickReply {
    pub exclusive: bool,
    pub suggestions: Vec<Suggestion>,
    pub intent: intent::Intent,
}

/// Calculator, then conversion, then a web shortcut, then a system/window command. The first match owns the
/// quick group; otherwise the reply carries only the intent for the file/app lanes.
pub fn reply(
    query: &str,
    rates: Option<&HashMap<String, f64>>,
    shortcuts: &HashMap<String, String>,
) -> QuickReply {
    reply_at(query, rates, shortcuts, chrono::Local::now())
}

/// Resolve every date-dependent quick row against the query's single captured clock.
pub fn reply_at(
    query: &str,
    rates: Option<&HashMap<String, f64>>,
    shortcuts: &HashMap<String, String>,
    now: chrono::DateTime<chrono::Local>,
) -> QuickReply {
    let text = query.trim();
    if text.is_empty() {
        return QuickReply::default();
    }

    if let Some(prompt) = text.strip_prefix("ag:").or_else(|| text.strip_prefix("agent:")) {
        let prompt = prompt.trim();
        let (title, subtitle, action) = if prompt.is_empty() {
            ("Ask the default agent".to_string(), "Type a prompt after ag: or agent:".to_string(), Action::None)
        } else {
            (prompt.to_string(), "Default agent · Enter opens a terminal".to_string(), Action::Agent { prompt: prompt.to_string() })
        };
        return QuickReply { exclusive: true, suggestions: vec![Suggestion {
            kind: "agent", title, subtitle, icon: "utilities-terminal-symbolic", action,
        }], intent: intent::analyze(text) };
    }

    if let Some(command) = text.strip_prefix("sh:") {
        let command = command.trim();
        let (title, subtitle, action) = if command.is_empty() {
            ("Run a shell command".to_string(), "Type a command after sh:".to_string(), Action::None)
        } else {
            (command.to_string(), "Shell command · Enter runs in a terminal".to_string(), Action::Shell { command: command.to_string() })
        };
        return QuickReply { exclusive: true, suggestions: vec![Suggestion {
            kind: "shell", title, subtitle, icon: "utilities-terminal-symbolic", action,
        }], intent: intent::analyze(text) };
    }

    if let Some(result) = base::convert(text) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion { kind: "convert", title: result.clone(),
                subtitle: format!("{text} · Exact integer · Enter copies"),
                icon: "accessories-calculator-symbolic", action: Action::Copy { text: result } }],
            intent: intent::analyze(text),
        };
    }

    if let Some(calendar) = calendar::render(text, now.date_naive()) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "calendar", title: calendar.title,
                subtitle: "Calendar · Monday first · Enter copies".into(),
                icon: "x-office-calendar-symbolic",
                action: Action::Copy { text: calendar.grid },
            }],
            intent: intent::analyze(text),
        };
    }

    if let Some(result) = date::evaluate(text, now.date_naive()) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "date",
                title: result.clone(),
                subtitle: format!("{text} · Enter copies"),
                icon: "preferences-system-time-symbolic",
                action: Action::Copy { text: result },
            }],
            intent: intent::analyze(text),
        };
    }

    let math_text = text.strip_prefix('=').or_else(|| text.strip_prefix("calc ")).unwrap_or(text).trim();
    // `z = f(x, y)`, or a bare expression with `y`, is a 3D surface. Other
    // equations keep the 2D graph lane below.
    if let Some(expression) = calc::surface_expression(math_text) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "equation",
                title: format!("z = {expression}"),
                subtitle: "3D surface · Drag to rotate · Scroll to zoom · Enter copies".into(),
                icon: "accessories-calculator-symbolic",
                action: Action::Copy { text: expression },
            }],
            intent: intent::analyze(text),
        };
    }
    // An explicit `graph` request owns the lane even when the expression is
    // bad, so the row can explain what is supported. A bare query needs a real
    // expression: prose containing an `x` is a search, not an equation.
    let explicit_graph = math_text.starts_with("graph ");
    if explicit_graph || calc::is_graph_query(math_text) {
        let result = calc::graph(math_text);
        let (title, subtitle, action) = match result {
            Some(graph) if !graph.roots.is_empty() && graph.roots.len() <= 20 => {
                let values = graph.roots.iter().map(|&x| calc::format_root(x)).collect::<Vec<_>>().join(", ");
                let range = format!("{} to {}", calc::format_root(graph.x_min), calc::format_root(graph.x_max));
                (format!("x ≈ {values}"), format!("Numerical roots in {range} · Some roots may be missed · Enter copies"), Action::Copy { text: values })
            }
            Some(graph) if graph.roots.is_empty() => ("Graph".to_string(), format!("No numerical roots found in {} to {}; some roots may be missed", calc::format_root(graph.x_min), calc::format_root(graph.x_max)), Action::None),
            Some(graph) => ("Graph".to_string(), format!("Many zero values in {} to {}; individual roots are not listed", calc::format_root(graph.x_min), calc::format_root(graph.x_max)), Action::None),
            None => ("Unable to graph expression".to_string(), "Use x and supported functions; optional range: graph x from -20 to 20".to_string(), Action::None),
        };
        return QuickReply { exclusive: true, suggestions: vec![Suggestion {
            kind: "equation", title, subtitle, icon: "accessories-calculator-symbolic", action,
        }], intent: intent::analyze(text) };
    }
    if let Some(result) = calc::evaluate(math_text) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "calc",
                title: result.formatted.clone(),
                subtitle: format!("{} · Enter copies", result.line),
                icon: "accessories-calculator-symbolic",
                action: Action::Copy { text: result.formatted },
            }],
            intent: intent::analyze(text),
        };
    }

    if let Some(conversion) = units::convert(text, rates) {
        let (title, subtitle, action) = if conversion.needs_rates {
            (
                format!("{} → {}", conversion.from, conversion.to),
                "Currency rates unavailable".to_string(),
                Action::None,
            )
        } else if conversion.source == "exchange rate" {
            // The rate, source and update time are the preview's job; the row stays a result plus the key hint.
            (
                conversion.formatted.clone(),
                "Enter to copy the result".to_string(),
                Action::Copy { text: conversion.formatted },
            )
        } else {
            (
                conversion.formatted.clone(),
                format!("{} · {}", conversion.line, conversion.source),
                Action::Copy { text: conversion.formatted },
            )
        };
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "convert",
                title,
                subtitle,
                icon: "accessories-calculator-symbolic",
                action,
            }],
            intent: intent::analyze(text),
        };
    }

    if let Some(shortcut) = web::expand(text, shortcuts) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "web",
                title: shortcut.title,
                subtitle: shortcut.url.clone(),
                icon: "web-browser-symbolic",
                action: Action::OpenUrl { url: shortcut.url },
            }],
            intent: intent::analyze(text),
        };
    }

    if let Some(command) = system::parse(text) {
        return QuickReply {
            exclusive: true,
            suggestions: vec![Suggestion {
                kind: "system",
                title: command.title,
                subtitle: if command.dangerous {
                    "Confirmation required".into()
                } else {
                    command.command.clone()
                },
                icon: "system-shutdown-symbolic",
                action: Action::System { id: command.id },
            }],
            intent: intent::analyze(text),
        };
    }

    QuickReply {
        exclusive: false,
        suggestions: Vec::new(),
        intent: intent::analyze(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rates() -> HashMap<String, f64> {
        HashMap::from([("USD".to_string(), 1.0), ("EGP".to_string(), 50.0)])
    }

    #[test]
    fn currency_rows_show_the_result_and_the_copy_hint_only() {
        let reply = reply("usd to egp", Some(&rates()), &HashMap::new());
        let row = &reply.suggestions[0];
        assert_eq!(row.kind, "convert");
        assert_eq!(row.title, "50.00 EGP");
        assert_eq!(row.subtitle, "Enter to copy the result");
        assert!(matches!(row.action, Action::Copy { .. }));
    }

    #[test]
    fn unit_rows_keep_the_factor_line() {
        let reply = reply("5 km to mi", None, &HashMap::new());
        assert_eq!(reply.suggestions[0].subtitle, "1 km = 0.621371 mi · exact");
    }
}
