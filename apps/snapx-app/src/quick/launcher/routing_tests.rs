//! Adapter-independent regressions: these execute on both Linux and macOS.
use super::*;

fn fixture(source: SettingsSource) -> (tempfile::TempDir, Launcher) {
    let (temp, mut launcher) = contracts::fixture();
    let mut integration = quick::integration::detect();
    integration.settings = Some(source);
    launcher.integration = Some(integration);
    let entries = [
        ("network", "Network", "flow control ethernet dns"),
        ("displays", "Displays", "universal control brightness"),
        (
            "accessibility",
            "Accessibility",
            "pointer control voice control",
        ),
        ("sound", "Sound", "volume output input"),
    ]
    .into_iter()
    .map(|(id, name, keywords)| AppEntry {
        id: id.into(),
        name: name.into(),
        keywords: vec![keywords.into()],
        generic: String::new(),
        comment: String::new(),
        exec: "fixture".into(),
        icon: "fixture-icon".into(),
        path: String::new(),
        settings_topics: Vec::new(),
        terminal: false,
    })
    .collect();
    launcher.settings.replace(entries);
    (temp, launcher)
}

#[test]
fn file_requests_exclude_settings_for_every_adapter_and_model_profile() {
    for source in [
        SettingsSource::MacOs,
        SettingsSource::Gnome,
        SettingsSource::Kde,
    ] {
        let (temp, launcher) = fixture(source);
        // Even metadata covering every subject word cannot override the file route.
        launcher.settings.borrow_mut()[0]
            .keywords
            .push("agent control gps".into());
        for profile in ["balanced", "first_hit"] {
            for enabled in [false, true] {
                let path = temp.path().join("settings.json");
                std::fs::write(
                    &path,
                    serde_json::json!({
                        "search_profile": profile, "decision": {"enabled": enabled}
                    })
                    .to_string(),
                )
                .unwrap();
                let mut cache = crate::settings::SettingsCache::new(path);
                for query in [
                    "video agent control gps",
                    "find videos about control",
                    "فيديو control",
                    "vidéo control",
                    "视频 control",
                    "photo control",
                    "pdf control",
                    "document control",
                    "audio control",
                ] {
                    let mut context = QueryContext::new(query, 1, false);
                    context.settings = Some(cache.snapshot());
                    let reply = launcher.query_plan(&context).reply;
                    assert!(!reply.exclusive, "{source:?}: {query}");
                    assert!(
                        reply
                            .rows
                            .iter()
                            .all(|row| !matches!(row.kind.as_str(), "setting" | "omarchy" | "app")),
                        "{source:?}, {profile}, model={enabled}, {query}: {:?}",
                        reply.rows
                    );
                }
            }
        }
    }
}

#[test]
fn settings_require_query_coverage_and_preserve_direct_lookups() {
    for source in [
        SettingsSource::MacOs,
        SettingsSource::Gnome,
        SettingsSource::Kde,
    ] {
        let (_temp, launcher) = fixture(source);
        for query in [
            "video agent control gps",
            "agent control gps",
            "unrelated control",
        ] {
            assert!(
                !apps::search(query, &launcher.settings.borrow(), 10).is_empty(),
                "application matching keeps partial metadata discovery: {query}"
            );
            assert!(
                launcher.settings_rows(query, 10).is_empty(),
                "{source:?}: {query}"
            );
        }
        for (query, name) in [
            ("network", "Network"),
            ("flow control", "Network"),
            ("universal control", "Displays"),
            ("pointer control", "Accessibility"),
            ("sound", "Sound"),
            ("volume", "Sound"),
        ] {
            let reply = launcher.suggest(query);
            assert!(
                reply
                    .rows
                    .iter()
                    .any(|row| row.kind == "setting" && row.title == name),
                "{source:?}: {query}: {:?}",
                reply.rows
            );
        }
    }
}

#[test]
fn catalog_policy_preserves_explicit_apps_and_explicit_file_filters() {
    use routing::CatalogPolicy;
    for query in ["app for video editing", "open firefox", "firefox"] {
        let context = QueryContext::new(query, 1, false);
        assert!(CatalogPolicy::for_context(&context).applications, "{query}");
    }
    let mut context = QueryContext::new("network", 1, false);
    assert!(CatalogPolicy::for_context(&context).settings);
    context.file_filters = Some(crate::search_filters::FilterSpec::default());
    assert!(!CatalogPolicy::for_context(&context).settings);
    assert!(!CatalogPolicy::for_context(&context).applications);
    context.file_filters = None;
    context.mode = "video".into();
    assert!(!CatalogPolicy::for_context(&context).settings);
    context.mode = "apps".into();
    context.query = "video".into();
    assert!(CatalogPolicy::for_context(&context).applications);
    assert!(!CatalogPolicy::for_context(&context).settings);
}

#[test]
fn omarchy_search_and_history_share_multilingual_file_routing() {
    let entries = quick::omarchy::catalog(
        r#"{
        "control":{"label":"Control","aliases":["video","vidéo","فيديو","视频"],"action":"unused"},
        "screenshot":{"label":"Screenshot","action":"unused"}
    }"#,
        None,
    )
    .unwrap();
    for query in [
        "video control",
        "vidéo control",
        "فيديو control",
        "视频 control",
    ] {
        assert!(!quick::omarchy::query_allows_actions(query), "{query}");
        assert!(
            quick::omarchy::search(&entries, query).is_empty(),
            "{query}"
        );
        assert!(
            !quick::omarchy::history_matches(&entries[0], query),
            "{query}"
        );
    }
    for query in ["take screenshot", "omarchy: screenshot"] {
        assert!(quick::omarchy::query_allows_actions(query), "{query}");
        assert_eq!(quick::omarchy::search(&entries, query).len(), 1, "{query}");
    }
}
