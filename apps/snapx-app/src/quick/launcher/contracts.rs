use super::*;
use serde_json::Value;

pub(super) fn fixture() -> (tempfile::TempDir, Launcher) {
    let temp = tempfile::tempdir().unwrap();
    let snippet_path = temp.path().join("snippets.json");
    std::fs::write(&snippet_path, r#"{"snippets":[{"trigger":";addr","title":"Home address","text":"12 Nile Street {clipboard}"},{"trigger":";ar","title":"العربية","text":"مرحبا"}]}"#).unwrap();
    std::fs::write(temp.path().join("quicklinks.json"), r#"{"quicklinks":[{"name":"Nile","kind":"url","target":"https://example.test/Nile?q=one"}]}"#).unwrap();
    let mut store = ClipboardStore::open(&temp.path().join("clipboard.sqlite"), 500).unwrap();
    store.record("the Nile is long").unwrap();
    let app = |id: &str, name: &str| AppEntry {
        id: id.into(),
        name: name.into(),
        generic: String::new(),
        comment: String::new(),
        keywords: Vec::new(),
        exec: format!("{id} %U"),
        icon: "fixture-icon".into(),
        path: String::new(),
        settings_topics: Vec::new(),
        terminal: false,
    };
    let launcher = Launcher::new(
        vec![
            app("firefox", "Firefox"),
            app("gimp", "GIMP"),
            app("arabic", "العربية"),
            app("nile", "Nile"),
        ],
        Some(store),
        Snippets::load(&snippet_path),
        HashMap::from([(
            "docs".into(),
            "https://example.test/search?q={query}".into(),
        )]),
        HashMap::from([
            ("gh".into(), "https://github.com/{query}".into()),
            ("Nile".into(), "https://example.test/Nile".into()),
        ]),
        Some(HashMap::from([("USD".into(), 1.0), ("EUR".into(), 0.9)])),
    )
    .with_app_usage_path(temp.path().join("usage.json"));
    (temp, launcher)
}
#[test]
fn provider_full_row_contract() {
    let (_temp, launcher) = fixture();
    let expected: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../../tests/contracts/providers_legacy.json"
    ))
    .unwrap();
    for fixture in expected {
        let query = fixture["query"].as_str().unwrap();
        let mut context = QueryContext::new(query, 42, false);
        context.processes = Some(Vec::new());
        context.now = chrono::DateTime::parse_from_rfc3339("2026-01-15T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        if query == "today" || query == "calendar" {
            use chrono::TimeZone;
            context.now = chrono::Local
                .with_ymd_and_hms(2026, 1, 15, 12, 0, 0)
                .unwrap()
                .with_timezone(&chrono::Utc);
        }
        let actual = serde_json::to_value(launcher.suggest_context(&context)).unwrap();
        assert_eq!(actual, fixture["reply"], "query {query:?}");
    }
}

#[test]
fn removed_dictation_command_is_no_longer_exclusive() {
    let (_temp, launcher) = fixture();
    let reply = launcher.suggest_context(&QueryContext::new("dictate", 42, false));
    assert!(!reply.exclusive);
    assert!(reply.rows.iter().all(|row| row.kind != "dictation"));
    assert!(serde_json::from_value::<Action>(serde_json::json!({"type": "dictation"})).is_err());
}

#[test]
fn explicit_snippet_source_preserves_every_row_field_and_deferred_expansion() {
    let (_temp, launcher) = fixture();
    let reply = launcher.suggest_deferred_notes("snip addr");
    assert!(!reply.exclusive);
    assert_eq!(
        serde_json::to_value(reply.rows).unwrap(),
        serde_json::json!([{
            "kind":"snippet","title":"Home address","subtitle":"Snippet · ;addr",
            "icon":"accessories-text-editor-symbolic","action":{"type":"copy_snippet","text":"12 Nile Street {clipboard}"},"score":650.0
        }])
    );
}
