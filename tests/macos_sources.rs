//! The OneDrive scope must agree for GTK, MCP, manual indexing and saved-settings revisions.
use serde_json::json;
use snapx::{
    launcher_runtime::{folder_settings, macos_sources, settings_store},
    protocol::ConfigureRequest,
    settings::{SearchSettings, SettingsCache},
};

#[test]
fn onedrive_scope_is_shared_opt_in_and_revoked_on_disable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("OneDrive-Work");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("invoice.txt"), "Invoice fixture 271828").unwrap();
    let file = dir.path().join("settings.json");
    let settings = json!({"remote_cloud":{"onedrive":{"enabled":true,"folders":[root]}},"roots":[],"notes":{},"future":{"keep":true}});
    std::fs::write(&file, settings.to_string()).unwrap();
    let shared = SearchSettings::load_from(&file).unwrap();
    let request = ConfigureRequest::from_settings(json!(1), &settings).into_value();
    assert_eq!(
        shared.configure_request().into_value()["roots"],
        request["roots"]
    );
    let mut cache = SettingsCache::new(&file);
    let before = cache.snapshot();
    if cfg!(target_os = "macos") {
        assert_eq!(
            shared.all_roots(),
            vec![root.to_string_lossy().into_owned()]
        );
        let args = folder_settings::args(&settings, &dir.path().join("index")).unwrap();
        assert!(args.contains(&root.to_string_lossy().into_owned()));
        let crawl = snapx::crawler::crawl(&[root.clone()], &Default::default());
        assert_eq!(crawl.candidates.len(), 1);
        assert!(before
            .scope()
            .roots
            .contains(&root.to_string_lossy().into_owned()));
    } else {
        assert!(shared.all_roots().is_empty());
        assert!(folder_settings::args(&settings, &dir.path().join("index")).is_err());
    }
    settings_store::update_nested_checked(
        &file,
        macos_sources::cloud_changes(false, root.to_str().unwrap()).unwrap(),
        &["remote_cloud"],
        |_| Ok(()),
    )
    .unwrap();
    let after = cache.snapshot();
    assert!(after.scope().roots.is_empty());
    if cfg!(target_os = "macos") {
        assert_ne!(before.scope_revision(), after.scope_revision());
    }
    assert_eq!(after.value()["future"]["keep"], true);
    assert!(root.join("invoice.txt").exists());
}

#[test]
fn saving_cloud_drafts_preserves_other_providers_and_future_keys() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    std::fs::write(&file, json!({"remote_cloud":{"other":{"keep":true},"onedrive":{"future":42}},"hotkey":"Control+Space"}).to_string()).unwrap();
    let changes = macos_sources::cloud_changes(true, "/onedrive").unwrap();
    settings_store::update_nested_checked(&file, changes, &["remote_cloud"], |_| Ok(()))
        .unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(saved["remote_cloud"]["onedrive"]["future"], 42);
    assert_eq!(saved["remote_cloud"]["other"]["keep"], true);
    assert_eq!(saved["hotkey"], "Control+Space");
}
