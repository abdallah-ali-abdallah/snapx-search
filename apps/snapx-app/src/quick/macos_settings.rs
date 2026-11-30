//! macOS System Settings panes for the launcher.
//!
//! The catalog is read from the Settings app's sidebar and the two extension roots. Sidebar order
//! decides which panes are visible; extension bundles supply the stable identifier, display name
//! and the `x-apple.systempreferences:` URL used to open a pane.
#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::apps::{AppEntry, SettingsTopic};

const SIDEBAR: &str = "/System/Applications/System Settings.app/Contents/Resources/Sidebar.plist";
const PLUGINS: &str = "/System/Applications/System Settings.app/Contents/PlugIns";
const EXTENSIONS: &str = "/System/Library/ExtensionKit/Extensions";
const CRYPTEX_EXTENSIONS: &str = "/System/Cryptexes/App/System/Library/CoreServices";
const SETTINGS_EXTENSION_POINT: &str = "com.apple.Settings.extension.ui";
const URL_SCHEME: &str = "x-apple.systempreferences:";
const ICON: &str = "preferences-system-symbolic";

static CACHE: OnceLock<Vec<AppEntry>> = OnceLock::new();

/// Installed sidebar panes and supported General subpanels. The plists are read once per process.
pub fn scan() -> Vec<AppEntry> {
    CACHE.get_or_init(|| scan_from(Path::new(SIDEBAR), &[
        PathBuf::from(PLUGINS),
        PathBuf::from(EXTENSIONS),
        PathBuf::from(CRYPTEX_EXTENSIONS),
    ])).clone()
}

fn general_subpanel(id: &str) -> bool {
    matches!(id, "com.apple.Software-Update-Settings.extension" | "com.apple.settings.Storage")
}

/// Read the sidebar and extension roots. Exposed inside the crate so tests can use temporary trees.
pub(crate) fn scan_from(sidebar: &Path, roots: &[PathBuf]) -> Vec<AppEntry> {
    let sidebar_ids = match read_sidebar(sidebar) {
        Ok(ids) => ids,
        // A sidebar that exists but cannot be parsed must not silently expose every pane.
        Err(()) => return Vec::new(),
    };
    let allowed: Option<HashSet<String>> =
        sidebar_ids.map(|ids| ids.into_iter().collect());
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let languages = system_languages();
    for root in roots {
        collect_appex(root, 2, &languages, &mut found, &mut seen);
    }
    if let Some(allowed) = allowed {
        found.retain(|entry| allowed.contains(&entry.id) || general_subpanel(&entry.id));
    }
    found
}

/// Returns `Some(ids)` when the plist lists panes, `None` when it has no sidebar lists at all.
fn read_sidebar(path: &Path) -> Result<Option<Vec<String>>, ()> {
    if !path.exists() {
        return Ok(None);
    }
    let value = plist::Value::from_file(path).map_err(|_| ())?;
    let mut ids = Vec::new();
    let mut present = false;
    collect_sidebar_ids(&value, &mut ids, &mut present);
    Ok(present.then_some(ids))
}

fn collect_sidebar_ids(value: &plist::Value, ids: &mut Vec<String>, present: &mut bool) {
    match value {
        plist::Value::Dictionary(dictionary) => {
            for (key, value) in dictionary {
                if matches!(key.as_str(), "content" | "ordered_content" | "sortable_content")
                    && value.as_array().is_some()
                {
                    *present = true;
                    collect_strings(value, ids);
                }
                collect_sidebar_ids(value, ids, present);
            }
        }
        plist::Value::Array(values) => {
            for value in values {
                collect_sidebar_ids(value, ids, present);
            }
        }
        _ => {}
    }
}

fn collect_strings(value: &plist::Value, ids: &mut Vec<String>) {
    match value {
        plist::Value::String(id) => ids.push(id.clone()),
        plist::Value::Array(values) => {
            for value in values {
                collect_strings(value, ids);
            }
        }
        plist::Value::Dictionary(dictionary) => {
            for value in dictionary.values() {
                collect_strings(value, ids);
            }
        }
        _ => {}
    }
}

fn collect_appex(directory: &Path, depth: usize, languages: &[String], found: &mut Vec<AppEntry>, seen: &mut HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if name.starts_with('.') {
            continue;
        }
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("appex") => add_appex(&path, languages, found, seen),
            // Cryptex-protected extensions (for example Passwords) are registered through an
            // `.appexlist` plist whose keys are their absolute .appex paths.
            Some("appexlist") => {
                if let Ok(value) = plist::Value::from_file(&path) {
                    if let Some(paths) = value
                        .as_dictionary()
                        .and_then(|dictionary| dictionary.get("AppExtensions"))
                        .and_then(plist::Value::as_dictionary)
                    {
                        for extension in paths.keys() {
                            add_appex(Path::new(extension), languages, found, seen);
                        }
                    }
                }
            }
            _ => {
                if depth > 0 && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    collect_appex(&path, depth - 1, languages, found, seen);
                }
            }
        }
    }
}

fn add_appex(path: &Path, languages: &[String], found: &mut Vec<AppEntry>, seen: &mut HashSet<String>) {
    if let Some(pane) = extension_entry(path, languages) {
        if seen.insert(pane.id.clone()) {
            found.push(pane);
        }
    }
}

fn extension_entry(path: &Path, languages: &[String]) -> Option<AppEntry> {
    let value = plist::Value::from_file(path.join("Contents/Info.plist")).ok()?;
    let dictionary = value.as_dictionary()?;
    let attributes = dictionary.get("EXAppExtensionAttributes")?.as_dictionary()?;
    if attributes.get("EXExtensionPointIdentifier")?.as_string()? != SETTINGS_EXTENSION_POINT {
        return None;
    }
    let bundle = dictionary.get("CFBundleIdentifier")?.as_string()?.trim();
    if bundle.is_empty() {
        return None;
    }
    let settings = attributes.get("SettingsExtensionAttributes").and_then(plist::Value::as_dictionary);
    if general_subpanel(bundle) && !settings.and_then(|settings| settings.get("allowsXAppleSystemPreferencesURLScheme"))
        .and_then(plist::Value::as_boolean).unwrap_or(false)
    {
        return None;
    }
    let legacy = settings.and_then(|settings| settings.get("legacyBundleIdentifier"))
        .and_then(|value| value.as_string())
        .unwrap_or("");
    let name = localized_bundle_name(path, languages)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            dictionary
                .get("CFBundleDisplayName")
                .and_then(|value| value.as_string())
                .map(str::to_string)
        })
        .or_else(|| dictionary.get("CFBundleName").and_then(|value| value.as_string()).map(str::to_string))
        .or_else(|| path.file_stem().and_then(|stem| stem.to_str()).map(str::to_string))?
        .trim()
        .to_string();
    let mut keywords = keywords(legacy, &name);
    let settings_topics = localized_search_topics(path, settings, languages);
    for topic in &settings_topics {
        keywords.push(topic.name.clone());
        keywords.extend(topic.keywords.iter().cloned());
    }
    let mut seen = HashSet::new();
    keywords.retain(|term| seen.insert(term.to_lowercase()));
    Some(AppEntry {
        id: bundle.to_string(),
        name: name.clone(),
        generic: String::new(),
        comment: name.clone(),
        keywords,
        exec: format!("{URL_SCHEME}{bundle}"),
        icon: super::macos_icons::bundle_icon(path, dictionary, ICON),
        path: path.to_string_lossy().into_owned(),
        settings_topics,
        terminal: false,
    })
}

/// The user's language first, then its base language, then English. `InfoPlist.loctable` is where
/// System Settings keeps the display name; `CFBundleDisplayName` in Info.plist is often an internal
/// name such as `WiFiSettings`.
fn system_languages() -> Vec<String> {
    let mut languages = Vec::new();
    for locale in super::locale::system_languages() {
        let locale = locale.split(['.', '@']).next().unwrap_or("");
        if locale.is_empty() || matches!(locale, "C" | "POSIX") { continue; }
        let underscored = locale.replace('-', "_");
        let base = locale.split(['-', '_']).next().unwrap_or(locale);
        for variant in [locale, underscored.as_str(), base] {
            if !languages.iter().any(|value| value == variant) {
                languages.push(variant.to_string());
            }
        }
    }
    languages
}

fn localized_bundle_name(path: &Path, languages: &[String]) -> Option<String> {
    let value = plist::Value::from_file(path.join("Contents/Resources/InfoPlist.loctable")).ok()?;
    let strings = value.as_dictionary()?;
    for language in languages {
        if let Some(entry) = strings.get(language).and_then(plist::Value::as_dictionary) {
            for key in ["CFBundleDisplayName", "CFBundleName"] {
                if let Some(name) = entry.get(key).and_then(plist::Value::as_string).map(str::trim).filter(|name| !name.is_empty()) {
                    return Some(name.to_string());
                }
            }
        }
        // English is the fallback in Info.plist even when the loctable has
        // only regional English variants and translations.
        if language == "en" {
            break;
        }
    }
    None
}

fn keywords(legacy: &str, name: &str) -> Vec<String> {
    let mut keywords = Vec::new();
    let mut push = |word: &str| {
        let word = word.trim();
        if word.len() > 1 && !keywords.iter().any(|existing: &String| existing.eq_ignore_ascii_case(word)) {
            keywords.push(word.to_string());
        }
    };
    push(legacy);
    for word in name.split(|character: char| !character.is_alphanumeric()) {
        push(word);
    }
    keywords
}

/// Use the same localized topic titles and aliases as System Settings search. These are search
/// terms for the owning pane, not additional panes or executable deep links.
fn localized_search_topics(path: &Path, settings: Option<&plist::Dictionary>, languages: &[String]) -> Vec<SettingsTopic> {
    let Some(name) = settings.and_then(|settings| settings.get("searchTermsFileName"))
        .and_then(plist::Value::as_string).filter(|name| !name.is_empty()) else { return Vec::new() };
    // The declared resource is a filename inside the extension, never an arbitrary path.
    if Path::new(name).file_name().and_then(|name| name.to_str()) != Some(name) {
        return Vec::new();
    }
    let filename = if name.ends_with(".searchTerms") { name.to_string() } else { format!("{name}.searchTerms") };
    let resources = path.join("Contents/Resources");
    let mut topics: Vec<SettingsTopic> = Vec::new();
    let mut term_count = 0;
    let mut seen = HashSet::new();
    let mut read_paths = HashSet::new();
    let mut preferred_loaded = false;
    for language in languages.iter().map(String::as_str).chain(["en", ""]) {
        // Keep the user's first available translation plus English for terms such as Ethernet.
        if preferred_loaded && !matches!(language, "en" | "") { continue; }
        let file = if language.is_empty() { resources.join(&filename) } else { resources.join(format!("{language}.lproj")).join(&filename) };
        if !read_paths.insert(file.clone()) { continue; }
        let Some(value) = read_search_terms(&file) else { continue };
        let Some(groups) = value.as_dictionary() else { continue };
        preferred_loaded = true;
        for (topic, group) in groups {
            let Some(strings) = group.as_dictionary().and_then(|group| group.get("localizableStrings"))
                .and_then(plist::Value::as_array) else { continue };
            if topic.trim().is_empty() || topic.len() > 512 { continue; }
            let index = if let Some(index) = topics.iter().position(|existing| existing.name.eq_ignore_ascii_case(topic)) {
                index
            } else {
                if topics.len() >= 256 { continue; }
                topics.push(SettingsTopic { name: topic.to_string(), keywords: Vec::new() });
                topics.len() - 1
            };
            for strings in strings.iter().filter_map(plist::Value::as_dictionary) {
                for key in ["title", "index"] {
                    if let Some(text) = strings.get(key).and_then(plist::Value::as_string) {
                        for term in text.split([',', '،', ';']).map(str::trim).filter(|term| !term.is_empty()) {
                            if term_count < 2048 && term.len() <= 512 && seen.insert((index, term.to_lowercase())) {
                                topics[index].keywords.push(term.to_string());
                                term_count += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    topics
}

fn read_search_terms(path: &Path) -> Option<plist::Value> {
    const MAX_BYTES: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES { return None; }
    plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_info(
        appex: &Path,
        bundle: &str,
        display: Option<&str>,
        bundle_name: Option<&str>,
        legacy: Option<&str>,
        point: &str,
    ) {
        std::fs::create_dir_all(appex.join("Contents")).unwrap();
        let mut dictionary = plist::Dictionary::new();
        dictionary.insert("CFBundleIdentifier".into(), plist::Value::String(bundle.into()));
        if let Some(display) = display {
            dictionary.insert("CFBundleDisplayName".into(), plist::Value::String(display.into()));
        }
        if let Some(name) = bundle_name {
            dictionary.insert("CFBundleName".into(), plist::Value::String(name.into()));
        }
        let mut settings = plist::Dictionary::new();
        if let Some(legacy) = legacy {
            settings.insert("legacyBundleIdentifier".into(), plist::Value::String(legacy.into()));
        }
        let mut attributes = plist::Dictionary::new();
        attributes.insert("EXExtensionPointIdentifier".into(), plist::Value::String(point.into()));
        attributes.insert("SettingsExtensionAttributes".into(), plist::Value::Dictionary(settings));
        dictionary.insert("EXAppExtensionAttributes".into(), plist::Value::Dictionary(attributes));
        plist::Value::Dictionary(dictionary)
            .to_file_xml(appex.join("Contents/Info.plist"))
            .unwrap();
    }

    fn appex(root: &Path, folder: &str, bundle: &str) -> PathBuf {
        let path = root.join(format!("{folder}.appex"));
        write_info(&path, bundle, Some(folder), None, None, SETTINGS_EXTENSION_POINT);
        path
    }

    fn sidebar(path: &Path, ids: &[&str]) {
        let content = plist::Value::Array(
            ids.iter().map(|id| plist::Value::String((*id).into())).collect(),
        );
        let mut group = plist::Dictionary::new();
        group.insert("content".into(), content);
        plist::Value::Array(vec![plist::Value::Dictionary(group)])
            .to_file_xml(path)
            .unwrap();
    }

    fn scan_fixture(sidebar_ids: Option<&[&str]>) -> (TempDir, Vec<AppEntry>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Extensions");
        std::fs::create_dir_all(&root).unwrap();
        appex(&root, "Displays", "com.apple.Displays-Settings.extension");
        appex(&root, "Sound", "com.apple.Sound-Settings.extension");
        let sidebar_path = dir.path().join("Sidebar.plist");
        if let Some(ids) = sidebar_ids {
            sidebar(&sidebar_path, ids);
        }
        (dir, scan_from(&sidebar_path, &[root]))
    }

    #[test]
    fn sidebar_filtering_includes_only_listed_pane_ids() {
        let (_dir, entries) = scan_fixture(Some(&["com.apple.Displays-Settings.extension"]));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "com.apple.Displays-Settings.extension");
    }

    #[test]
    fn without_a_sidebar_every_settings_extension_is_included() {
        let (_dir, entries) = scan_fixture(None);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn settings_extension_point_is_required() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Extensions");
        std::fs::create_dir_all(&root).unwrap();
        appex(&root, "Displays", "com.apple.Displays-Settings.extension");
        let unrelated = root.join("Unrelated.appex");
        write_info(&unrelated, "com.example.Unrelated", Some("Unrelated"), None, None, "com.example.other");
        let sidebar_path = dir.path().join("Sidebar.plist");
        let entries = scan_from(&sidebar_path, &[root]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "com.apple.Displays-Settings.extension");
    }

    #[test]
    fn appexlist_entries_are_followed_for_cryptex_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Extensions");
        std::fs::create_dir_all(&root).unwrap();
        let cryptex = dir.path().join("Cryptex/PasswordsSettingsExtension.appex");
        write_info(
            &cryptex,
            "com.apple.Passwords-Settings.extension",
            Some("Passwords"),
            None,
            Some("com.apple.preference.passwords"),
            SETTINGS_EXTENSION_POINT,
        );
        let mut app_extensions = plist::Dictionary::new();
        app_extensions.insert(cryptex.display().to_string(), plist::Value::Dictionary(plist::Dictionary::new()));
        let mut list = plist::Dictionary::new();
        list.insert("AppExtensions".into(), plist::Value::Dictionary(app_extensions));
        plist::Value::Dictionary(list)
            .to_file_xml(root.join("PasswordsSettingsExtension.appexlist"))
            .unwrap();
        let sidebar_path = dir.path().join("Sidebar.plist");
        sidebar(&sidebar_path, &["com.apple.Passwords-Settings.extension"]);
        let entries = scan_from(&sidebar_path, &[root]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "com.apple.Passwords-Settings.extension");
        assert_eq!(entries[0].name, "Passwords");
        assert_eq!(entries[0].exec, "x-apple.systempreferences:com.apple.Passwords-Settings.extension");
    }

    #[test]
    fn url_and_name_fallback_use_the_bundle_identifier_and_bundle_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Extensions");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("DisplaysExt.appex");
        write_info(
            &path,
            "com.apple.Displays-Settings.extension",
            None,
            Some("Displays"),
            Some("com.apple.preference.displays"),
            SETTINGS_EXTENSION_POINT,
        );
        let entries = scan_from(&dir.path().join("Sidebar.plist"), &[root]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Displays");
        assert_eq!(entries[0].exec, "x-apple.systempreferences:com.apple.Displays-Settings.extension");
        assert_eq!(entries[0].path, path.to_string_lossy());
        assert!(entries[0].keywords.iter().any(|word| word == "com.apple.preference.displays"));
    }

    #[test]
    fn duplicate_bundle_ids_dedupe_preferring_the_app_bundle_plugins_copy() {
        let dir = tempfile::tempdir().unwrap();
        let plugins = dir.path().join("PlugIns");
        let extensions = dir.path().join("ExtensionKit");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(&extensions).unwrap();
        let preferred = plugins.join("Displays.appex");
        write_info(&preferred, "com.apple.Displays-Settings.extension", Some("PlugIn Displays"), None, None, SETTINGS_EXTENSION_POINT);
        let duplicate = extensions.join("DisplaysExt.appex");
        write_info(&duplicate, "com.apple.Displays-Settings.extension", Some("ExtensionKit Displays"), None, None, SETTINGS_EXTENSION_POINT);
        let entries = scan_from(&dir.path().join("Sidebar.plist"), &[plugins, extensions]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "PlugIn Displays");
        assert_eq!(entries[0].path, preferred.to_string_lossy());
    }

    #[test]
    fn empty_sidebar_plist_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Extensions");
        std::fs::create_dir_all(&root).unwrap();
        appex(&root, "Displays", "com.apple.Displays-Settings.extension");
        let sidebar_path = dir.path().join("Sidebar.plist");
        std::fs::write(&sidebar_path, b"not a plist").unwrap();
        assert!(scan_from(&sidebar_path, &[root]).is_empty());
    }

    #[test]
    fn installed_settings_panes_are_searchable_when_present() {
        let entries = scan();
        if !Path::new(SIDEBAR).is_file() { return; }
        let matches = super::super::apps::search("display", &entries, 10);
        assert!(matches.iter().any(|entry| entry.id == "com.apple.Displays-Settings.extension"));
        assert!(matches.iter().all(|entry| entry.exec.starts_with(URL_SCHEME)));
        if entries.iter().any(|entry| entry.id == "com.apple.Network-Settings.extension") {
            for query in ["Ethernet", "DNS", "DHCP", "proxy"] {
                assert!(super::super::apps::search(query, &entries, 100).iter()
                    .any(|entry| entry.id == "com.apple.Network-Settings.extension"), "{query}");
            }
        }
    }

    fn declare_search_terms(appex: &Path, filename: &str) {
        let file = appex.join("Contents/Info.plist");
        let mut value = plist::Value::from_file(&file).unwrap();
        value.as_dictionary_mut().unwrap().get_mut("EXAppExtensionAttributes").unwrap()
            .as_dictionary_mut().unwrap().get_mut("SettingsExtensionAttributes").unwrap()
            .as_dictionary_mut().unwrap().insert("searchTermsFileName".into(), filename.into());
        value.to_file_xml(file).unwrap();
    }

    fn write_terms(appex: &Path, language: &str, data: serde_json::Value) {
        let directory = appex.join(format!("Contents/Resources/{language}.lproj"));
        std::fs::create_dir_all(&directory).unwrap();
        plist::to_file_xml(directory.join("Topics.searchTerms"), &data).unwrap();
    }

    #[test]
    fn native_search_terms_find_the_owning_pane_by_topic_and_localized_alias() {
        let root = TempDir::new().unwrap();
        let path = appex(root.path(), "Network", "com.apple.Network-Settings.extension");
        declare_search_terms(&path, "Topics");
        write_terms(&path, "ar", serde_json::json!({
            "Ethernet": {"localizableStrings": [{"title": "خيارات إيثرنت", "index": "شبكة سلكية، اتصال سلكي"}]},
            "Ignored": {"description": "not-a-search-term"}
        }));
        write_terms(&path, "fr", serde_json::json!({
            "OtherLanguage": {"localizableStrings": [{"title": "nonpreferredtranslation"}]}
        }));
        write_terms(&path, "en", serde_json::json!({
            "Ethernet": {"localizableStrings": [{"title": "Ethernet options", "index": "wired network, LAN, ethernet, ETHERNET", "comments": "not-a-keyword"}]},
            "TCP/IP": {"localizableStrings": [{"title": "DNS servers", "index": "DHCP, proxy"}]}
        }));
        let entry = extension_entry(&path, &["ar".into(), "fr".into(), "en".into()]).unwrap();
        assert_eq!(entry.keywords.iter().filter(|word| word.eq_ignore_ascii_case("ethernet")).count(), 1);
        for query in ["Ethernet", "wired network", "إيثرنت", "شبكة سلكية"] {
            assert_eq!(super::super::apps::matching_settings_topic(query, &entry), Some("Ethernet"), "{query}");
        }
        assert_eq!(super::super::apps::matching_settings_topic("DHCP", &entry), Some("TCP/IP"));
        let entries = [entry];
        for query in ["Ethernet", "DNS", "DHCP", "proxy", "wired network", "إيثرنت", "شبكة سلكية"] {
            let matches = super::super::apps::search(query, &entries, 10);
            assert_eq!(matches.len(), 1, "{query}");
            assert_eq!(matches[0].exec, "x-apple.systempreferences:com.apple.Network-Settings.extension");
        }
        for query in ["not-a-search-term", "not-a-keyword", "nonpreferredtranslation"] {
            assert!(super::super::apps::search(query, &entries, 10).is_empty(), "{query}");
        }
    }

    #[test]
    fn missing_malformed_or_oversized_search_terms_keep_the_pane_and_fall_back_to_english() {
        let root = TempDir::new().unwrap();
        let path = appex(root.path(), "Network", "com.apple.Network-Settings.extension");
        declare_search_terms(&path, "Topics.searchTerms");
        assert!(extension_entry(&path, &["ar".into()]).is_some());
        write_terms(&path, "en", serde_json::json!({
            "Ethernet": {"localizableStrings": [{"title": "Ethernet options"}]}
        }));
        let arabic = path.join("Contents/Resources/ar.lproj/Topics.searchTerms");
        std::fs::create_dir_all(arabic.parent().unwrap()).unwrap();
        for data in [b"not a plist".to_vec(), vec![b'x'; 256 * 1024 + 1]] {
            std::fs::write(&arabic, data).unwrap();
            let entry = extension_entry(&path, &["ar".into()]).unwrap();
            assert!(!super::super::apps::search("Ethernet", &[entry], 1).is_empty());
        }
        declare_search_terms(&path, "../../Topics");
        let entry = extension_entry(&path, &["en".into()]).unwrap();
        assert!(super::super::apps::search("Ethernet", &[entry], 1).is_empty());
    }

    #[test]
    fn localized_loctable_names_beat_internal_bundle_names() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("Wi-Fi.appex");
        write_info(
            &path,
            "com.apple.wifi-settings-extension",
            Some("WiFiSettings"),
            Some("Wi-Fi"),
            Some("com.apple.preference.network"),
            SETTINGS_EXTENSION_POINT,
        );
        let resources = path.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        let mut arabic = plist::Dictionary::new();
        arabic.insert("CFBundleDisplayName".into(), plist::Value::String("Wi‑Fi بالعربية".into()));
        let mut english = plist::Dictionary::new();
        english.insert("CFBundleDisplayName".into(), plist::Value::String("Wi‑Fi".into()));
        let mut languages = plist::Dictionary::new();
        languages.insert("ar".into(), plist::Value::Dictionary(arabic));
        languages.insert("en".into(), plist::Value::Dictionary(english));
        plist::Value::Dictionary(languages).to_file_xml(resources.join("InfoPlist.loctable")).unwrap();

        assert_eq!(localized_bundle_name(&path, &["ar".into()]).as_deref(), Some("Wi‑Fi بالعربية"));
        assert_eq!(localized_bundle_name(&path, &["en".into()]).as_deref(), Some("Wi‑Fi"));
    }

}
