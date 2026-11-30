//! The unified launcher: one `suggest` call over the quick, app, clipboard, snippet and emoji lanes.
//!
//! Everything here is pure data: a fake app list, a temporary clipboard database, a temporary snippet file and
//! empty shortcut/alias maps. No display, no network, no `execute` call: the row model alone is asserted.

use std::collections::HashMap;
use std::path::Path;

use snapx_app::quick::apps::{self, AppEntry};
use snapx_app::quick::clipboard::ClipboardStore;
use snapx_app::quick::launcher::{Action, Launcher, Reply, Row};
use snapx_app::quick::snippets::Snippets;
use tempfile::{tempdir, TempDir};

fn app(id: &str, name: &str) -> AppEntry {
    AppEntry {
        id: id.into(),
        name: name.into(),
        generic: String::new(),
        comment: format!("{name} browser"),
        keywords: vec!["browser".into()],
        exec: format!("{id} %U"),
        icon: format!("{id}-symbolic"),
        path: format!("/usr/share/applications/{id}.desktop"),
        settings_topics: Vec::new(),
        terminal: false,
    }
}

fn empty_snippets(directory: &Path) -> Snippets {
    let path = directory.join("snippets.json");
    std::fs::write(&path, r#"{"snippets":[]}"#).expect("empty snippet file");
    Snippets::load(&path)
}

fn launcher(apps: Vec<AppEntry>, clipboard: Option<ClipboardStore>, snippets: Snippets) -> Launcher {
    let usage = snippets.path().with_file_name("usage.json");
    Launcher::new(apps, clipboard, snippets, HashMap::new(), HashMap::new(), None)
        .with_app_usage_path(usage)
}

fn rows_of<'a>(reply: &'a Reply, kind: &str) -> Vec<&'a Row> {
    reply.rows.iter().filter(|row| row.kind == kind).collect()
}

fn copy_text(row: &Row) -> &str {
    match &row.action {
        Action::Copy { text } | Action::CopyClipboard { text, .. } => text,
        other => panic!("{} row does not copy: {other:?}", row.kind),
    }
}

#[test]
fn calculator_is_exclusive_and_copies_its_value() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(
        vec![app("chrome", "Google Chrome"), app("firefox", "Firefox")],
        None,
        empty_snippets(directory.path()),
    );

    let reply = launcher.suggest("3+3");

    assert!(reply.exclusive, "the calculator owns the keystroke");
    assert_eq!(reply.rows.len(), 1, "one calc row and nothing else: {:?}", reply.rows);
    let row = &reply.rows[0];
    assert_eq!(row.kind, "calc");
    assert_eq!(row.title, "6");
    assert_eq!(copy_text(row), "6");
    assert!(reply.rows.iter().all(|row| row.kind != "app"), "no app rows beside an exclusive calc");
}

#[test]
fn date_arithmetic_is_exclusive_and_copies_the_result() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(Vec::new(), None, empty_snippets(directory.path()));
    let reply = launcher.suggest("date 2024-02-28 + 2 days");
    assert!(reply.exclusive);
    assert_eq!(reply.rows.len(), 1);
    assert_eq!(reply.rows[0].kind, "date");
    assert_eq!(copy_text(&reply.rows[0]), "2024-03-01");
}

#[test]
fn a_bare_app_name_finds_the_app_without_app_request_phrasing() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(
        vec![app("chrome", "Google Chrome"), app("firefox", "Firefox")],
        None,
        empty_snippets(directory.path()),
    );

    assert!(!apps::is_app_request("chrome"), "the plain name needs no \"open\" prefix");

    let reply = launcher.suggest("chrome");
    assert!(!reply.exclusive);
    assert!(!reply.intent.question && !reply.intent.media);

    let app_rows = rows_of(&reply, "app");
    assert!(!app_rows.is_empty(), "app search is allowed for a bare name: {:?}", reply.rows);
    assert_eq!(app_rows[0].title, "Google Chrome");
    match &app_rows[0].action {
        Action::LaunchApp { id, .. } => assert_eq!(id, "chrome"),
        other => panic!("unexpected app action: {other:?}"),
    }
}

#[test]
fn the_clipboard_lane_lists_what_was_recorded() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("clipboard.sqlite");
    let mut store = ClipboardStore::open(&path, 50).expect("clipboard store");
    store.record("the Nile is long").expect("record the clip");

    let launcher = launcher(Vec::new(), Some(store), empty_snippets(directory.path()));

    let reply = launcher.suggest("cb");
    let clipboard_rows = rows_of(&reply, "clipboard");
    assert_eq!(clipboard_rows.len(), 1, "one recorded clip: {:?}", reply.rows);
    assert_eq!(clipboard_rows[0].title, "the Nile is long");
    assert_eq!(copy_text(clipboard_rows[0]), "the Nile is long");
}

#[test]
fn clipboard_recent_orders_by_time_and_file_rows_restore_file_lists() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("clipboard.sqlite");
    let mut store = ClipboardStore::open(&path, 50).unwrap();
    store.record("older pinned").unwrap();
    let id = store.entries(1).unwrap()[0].id;
    store.pin(id, true).unwrap();
    store.record_files(b"file:///tmp/clipboard%20example\r\n").unwrap();
    let launcher = launcher(Vec::new(), Some(store), empty_snippets(directory.path()));
    let reply = launcher.suggest("cb recent");
    let rows = rows_of(&reply, "clipboard");
    assert_eq!(rows.len(), 2);
    assert!(matches!(&rows[0].action, Action::RestoreClipboardFiles { id, .. } if *id != 0));
    assert_eq!(rows[1].title, "older pinned");
}

#[test]
fn the_clipboard_history_lane_searches_every_entry() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("clipboard.sqlite");
    let mut store = ClipboardStore::open(&path, 50).expect("clipboard store");
    for index in 0..7 {
        store.record(&format!("saved note {index}")).expect("record the clip");
    }
    store.record("unrelated invoice").expect("record the clip");
    store.record("saved note pinned").expect("record the clip");
    let id = store.entries(1).unwrap()[0].id;
    store.pin(id, true).unwrap();

    let launcher = launcher(Vec::new(), Some(store), empty_snippets(directory.path()));
    let rows = launcher.clipboard_rows("", 50);
    assert_eq!(rows.len(), 9);
    assert_eq!(rows[0].title, "saved note pinned");
    assert_eq!(rows[1].title, "unrelated invoice");

    let matching = launcher.clipboard_rows("saved note", 50);
    assert_eq!(matching.len(), 8, "the full history is searched, not a lane limit");
    assert!(matching.iter().all(|row| row.title.contains("saved note")));
}

#[test]
fn the_snippet_lane_defers_date_expansion() {
    let directory = tempdir().expect("temp directory");
    let path = directory.path().join("snippets.json");
    std::fs::write(
        &path,
        r#"{"snippets":[{"trigger":"sig","title":"Signature block","text":"Best regards,\n{date}"}]}"#,
    )
    .expect("snippet file");

    let launcher = launcher(Vec::new(), None, Snippets::load(&path));

    let reply = launcher.suggest("snip sig");
    let snippet_rows = rows_of(&reply, "snippet");
    assert_eq!(snippet_rows.len(), 1, "one matching snippet: {:?}", reply.rows);
    assert_eq!(snippet_rows[0].title, "Signature block");

    match &snippet_rows[0].action {
        Action::CopySnippet { text } => assert_eq!(text, "Best regards,\n{date}"),
        other => panic!("expected deferred snippet: {other:?}"),
    }
}

#[test]
fn the_emoji_lane_returns_a_glyph_row() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(Vec::new(), None, empty_snippets(directory.path()));

    let reply = launcher.suggest(":smile");
    let emoji_rows = rows_of(&reply, "emoji");
    assert!(!emoji_rows.is_empty(), "an emoji row: {:?}", reply.rows);
    assert!(!emoji_rows[0].title.is_empty());
    assert_eq!(copy_text(emoji_rows[0]), emoji_rows[0].title);
}

#[test]
fn question_and_media_intents_suppress_app_rows() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(
        vec![app("chrome", "Google Chrome"), app("firefox", "Firefox")],
        None,
        empty_snippets(directory.path()),
    );

    let question = launcher.suggest("what is x");
    assert!(question.intent.question, "\"what is x\" is a question");
    assert!(rows_of(&question, "app").is_empty(), "a question hides apps: {:?}", question.rows);

    let media = launcher.suggest("photo of chrome");
    assert!(media.intent.media, "\"photo of chrome\" is a media request");
    assert!(rows_of(&media, "app").is_empty(), "a media request hides apps: {:?}", media.rows);
}

#[test]
fn duplicate_app_entries_are_deduped() {
    let directory = tempdir().expect("temp directory");
    let chrome = app("chrome", "Google Chrome");
    let launcher = launcher(
        vec![chrome.clone(), chrome],
        None,
        empty_snippets(directory.path()),
    );

    let reply = launcher.suggest("chrome");
    let app_rows = rows_of(&reply, "app");
    assert_eq!(app_rows.len(), 1, "the twin app row is dropped: {:?}", reply.rows);
}

#[test]
fn quick_rows_come_before_app_rows() {
    let directory = tempdir().expect("temp directory");
    let launcher = launcher(
        vec![app("chrome", "Google Chrome"), app("firefox", "Firefox")],
        None,
        empty_snippets(directory.path()),
    );

    // The quick lane is decided first and, when it owns the keystroke, its rows are the whole reply.
    let quick = launcher.suggest("3+3");
    assert!(quick.exclusive);
    assert_eq!(quick.rows[0].kind, "calc");
    assert!(quick.rows[0].score >= 1000.0);
    assert!(quick.rows.iter().all(|row| row.kind != "app"));

    // Without a quick match the app lane follows, its best row below every quick score.
    let apps = launcher.suggest("chrome");
    assert!(!apps.exclusive);
    let app_rows = rows_of(&apps, "app");
    assert_eq!(app_rows[0].title, "Google Chrome");
    assert!(app_rows.iter().all(|row| row.score <= 880.0));
    assert!(app_rows.windows(2).all(|pair| pair[0].score >= pair[1].score));
    let _: TempDir = directory;
}

#[test]
fn city_time_uses_installed_zone_data_without_excluding_file_search() {
    if !Path::new("/usr/share/zoneinfo/zone.tab").exists()
        || !Path::new("/usr/share/iso-codes/json/iso_3166-1.json").exists() {
        return;
    }
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    for query in ["Cairo", "cairo"] {
        let reply = launcher.suggest(query);
        assert!(!reply.exclusive);
        let rows = rows_of(&reply, "city_time");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].title.starts_with("Cairo · "));
        assert!(rows[0].subtitle.contains("Egypt · Africa/Cairo · UTC+"));
        assert_eq!(copy_text(rows[0]).len(), 5);
    }
}

#[test]
fn city_time_conversion_copies_the_destination_time() {
    if !Path::new("/usr/share/zoneinfo/zone.tab").exists() { return; }
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("time 2026-07-15 23:30 New York to London");
    let rows = rows_of(&reply, "city_time_conversion");
    assert_eq!(rows.len(), 1);
    assert_eq!(copy_text(rows[0]), "2026-07-16 04:30");
    assert!(rows[0].subtitle.contains("America/New_York"));
    let reply = launcher.suggest("time 2026-11-01 01:30 New York to London");
    let rows = rows_of(&reply, "city_time_conversion");
    assert_eq!(rows[0].title, "Ambiguous local time");
    assert!(matches!(rows[0].action, Action::None));
}

#[test]
fn calendar_result_copies_a_readable_month_grid() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("calendar 2024-02");
    assert!(reply.exclusive);
    assert_eq!(reply.rows[0].kind, "calendar");
    assert_eq!(reply.rows[0].title, "February 2024");
    assert!(copy_text(&reply.rows[0]).contains("26 27 28 29"));
}

#[test]
fn timer_requires_activation_and_explains_replacement_and_lifetime() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let row = &launcher.suggest("timer 5m").rows[0];
    assert!(matches!(row.action, Action::StartTimer { seconds: 300, .. }));
    assert!(row.subtitle.contains("Snapx exits"));
    assert!(launcher.timer.borrow().remaining("default", std::time::Instant::now()).is_none());
    launcher.timer.borrow_mut().start("default", 60, std::time::Instant::now());
    assert!(launcher.suggest("timer 5m").rows[0].title.contains("Replace timer default"));
    assert!(matches!(launcher.suggest("timer cancel").rows[0].action, Action::CancelTimer { .. }));
    assert!(launcher.suggest("timer status").rows[0].title.contains("remaining"));
}

#[test]
fn named_timers_are_independent_and_status_offers_targeted_cancellation() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    launcher.timer.borrow_mut().start("tea", 60, std::time::Instant::now());
    launcher.timer.borrow_mut().start("eggs", 30, std::time::Instant::now());
    let reply = launcher.suggest("timer status");
    assert_eq!(reply.rows.len(), 2);
    assert!(reply.rows.iter().any(|row| matches!(&row.action, Action::CancelTimer { name } if name == "tea")));
    assert!(reply.rows.iter().any(|row| matches!(&row.action, Action::CancelTimer { name } if name == "eggs")));
    assert!(launcher.suggest("timer 5m tea").rows[0].title.contains("Replace timer tea"));
    assert!(launcher.suggest("timer 5m coffee").rows[0].title.contains("Start timer coffee"));
}

#[test]
fn backup_export_suggests_explicit_destination_without_creating_it() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let target = directory.path().join("my backup");
    let reply = launcher.suggest(&format!("backup export {}", target.display()));
    assert!(reply.exclusive);
    assert!(matches!(&reply.rows[0].action, Action::ExportBackup { destination } if destination == target.to_str().unwrap()));
    assert!(reply.rows[0].subtitle.contains("Index excluded"));
    assert!(!target.exists());
    assert!(launcher.suggest("backup export ../escape").rows.iter().all(|r| r.kind != "backup"));
}

#[test]
fn backup_restore_requires_review_and_never_starts_from_search() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let source = directory.path().join("backup");
    let reply = launcher.suggest(&format!("backup restore {}", source.display()));
    assert!(reply.exclusive);
    assert!(matches!(&reply.rows[0].action, Action::RestoreBackup { source: path } if path == source.to_str().unwrap()));
    assert!(reply.rows[0].subtitle.contains("before confirmation"));
    assert!(!source.exists());
    assert!(launcher.execute(&reply.rows[0].action).is_err());
}

#[test]
fn event_creation_is_explicit_and_deletion_requires_confirmation() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("event add 2024-02-29 Leap day");
    assert!(reply.exclusive);
    assert!(matches!(&reply.rows[0].action, Action::CreateEvent { date, title, .. } if date == "2024-02-29" && title == "Leap day"));
    assert!(reply.rows[0].subtitle.contains("All day"));
    assert!(launcher.suggest("event add 2025-02-29 Bad").rows.iter().all(|row| row.kind != "event"));
    let delete = Action::DeleteEvent { id: "00000000-0000-4000-8000-000000000001".into(), date: "2024-02-29".into(), title: "Leap day".into() };
    assert!(launcher.execute(&delete).is_err());
}

#[test]
fn integer_base_conversion_copies_exact_value() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("base 0xffffffffffffffff to dec");
    assert!(reply.exclusive);
    assert_eq!(copy_text(&reply.rows[0]), "18446744073709551615");
    assert!(reply.rows[0].subtitle.contains("Exact integer"));
}

#[test]
fn chat_text_is_treated_as_an_ordinary_search() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    for query in ["chat remember Cairo", "chat clear"] {
        let reply = launcher.suggest(query);
        assert!(!reply.exclusive, "{query} should not activate a chat command");
        assert!(reply.rows.iter().all(|row| row.kind != "chat"));
    }
}

#[test]
fn recurring_event_syntax_shows_explicit_frequency() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("event add 2024-01-31 every month Rent");
    assert!(matches!(&reply.rows[0].action, Action::CreateEvent { title, recurrence: Some(snapx_app::quick::events::Recurrence::Monthly), .. } if title == "Rent"));
    assert!(reply.rows[0].subtitle.contains("Monthly"));
}

#[test]
fn graph_domain_result_and_range_are_consistent() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("graph x^2 - 400 = 0 from -25 to 25");
    assert!(reply.exclusive);
    assert_eq!(reply.rows[0].kind, "equation");
    assert!(reply.rows[0].subtitle.contains("-25 to 25"));
    assert!(copy_text(&reply.rows[0]).contains("20"));
}

#[test]
fn prose_with_an_x_is_not_an_equation_row() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("what is hunter x hunter");
    assert!(!reply.exclusive);
    assert!(reply.rows.iter().all(|row| row.kind != "equation"), "{:?}", reply.rows);
}

#[test]
fn a_surface_query_is_an_exclusive_3d_equation() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("z = sin(x)*cos(y)");
    assert!(reply.exclusive);
    assert_eq!(reply.rows[0].kind, "equation");
    assert_eq!(reply.rows[0].title, "z = sin(x)*cos(y)");
    assert!(reply.rows[0].subtitle.contains("3D surface"));
    assert_eq!(copy_text(&reply.rows[0]), "sin(x)*cos(y)");
}

#[test]
fn graph_custom_y_range_keeps_root_result() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let fixed = launcher.suggest("graph x^2 - 4 = 0 from -5 to 5 y -2 to 30");
    let auto = launcher.suggest("graph x^2 - 4 = 0 from -5 to 5 y auto");
    assert!(fixed.exclusive && auto.exclusive);
    assert_eq!(copy_text(&fixed.rows[0]), copy_text(&auto.rows[0]));
    assert!(fixed.rows[0].subtitle.contains("Some roots may be missed"));
}

#[test]
fn pressure_conversion_is_copyable_and_reports_standard_factor() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("1 atm to kpa");
    assert!(reply.exclusive);
    assert_eq!(copy_text(&reply.rows[0]), "101.325 kpa");
    assert!(reply.rows[0].subtitle.contains("standard factor"));
}

#[test]
fn relative_date_is_explicit_and_copies_local_calendar_result() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![], None, empty_snippets(directory.path()));
    let before = (chrono::Local::now().date_naive() + chrono::Days::new(2)).to_string();
    let reply = launcher.suggest("date in 2 days");
    let after = (chrono::Local::now().date_naive() + chrono::Days::new(2)).to_string();
    assert!(reply.exclusive);
    assert!(copy_text(&reply.rows[0]) == before || copy_text(&reply.rows[0]) == after);
    assert!(!launcher.suggest("in 2 days").exclusive);
    assert!(!launcher.suggest("tomorrow").exclusive);
}

#[test]
fn resource_shortcuts_claim_the_query_before_other_lanes() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![app("cpu", "CPU")], None, empty_snippets(directory.path()));
    for query in ["cpu:", "ram:", "disk:", "net:"] {
        let reply = launcher.suggest(query);
        assert!(reply.exclusive);
        assert_eq!(reply.rows.len(), 1);
        assert_eq!(reply.rows[0].kind, "resource");
        assert!(matches!(reply.rows[0].action, Action::None));
    }
}

#[test]
fn shell_prefix_owns_the_query_and_preserves_shell_syntax() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![app("echo", "Echo")], None, empty_snippets(directory.path()));
    let reply = launcher.suggest("sh: printf '%s' \"$HOME\" | cat");
    assert!(reply.exclusive);
    assert_eq!(reply.rows.len(), 1);
    assert_eq!(reply.rows[0].kind, "shell");
    assert!(matches!(&reply.rows[0].action, Action::Shell { command } if command == "printf '%s' \"$HOME\" | cat"));
    let empty = launcher.suggest("sh:   ");
    assert!(empty.exclusive);
    assert!(matches!(empty.rows[0].action, Action::None));
}

#[test]
fn agent_prefixes_are_exclusive_and_keep_the_prompt_literal() {
    let directory = tempdir().unwrap();
    let launcher = launcher(vec![app("echo", "Echo")], None, empty_snippets(directory.path()));
    for prefix in ["ag:", "agent:"] {
        for prompt in ["what photo has sea in the background?", "--inline", "صور البحر $(touch /tmp/snapx-test) 'quoted'\nsecond line"] {
            let reply = launcher.suggest(&format!("{prefix} {prompt}"));
            assert!(reply.exclusive);
            assert_eq!(reply.rows.len(), 1);
            assert_eq!(reply.rows[0].kind, "agent");
            assert!(matches!(&reply.rows[0].action, Action::Agent { prompt: actual } if actual == prompt));
        }
        let empty = launcher.suggest(&format!("{prefix}   "));
        assert!(empty.exclusive);
        assert!(matches!(empty.rows[0].action, Action::None));
    }
    assert!(!launcher.suggest("agency: hello").exclusive);
}
