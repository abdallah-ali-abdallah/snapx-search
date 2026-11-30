//! Search Omarchy menu actions and execute the selected, revalidated item.
use std::path::{Path, PathBuf};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Entry { pub id: String, pub label: String, pub path: String, pub search: String, pub icon: String, pub icon_font: String, pub fingerprint: String, guards: Vec<(String, String)>, action: String }

fn jsonc(input: &str) -> String {
    // Match Omarchy's line comments and trailing commas, preserving quoted strings.
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let (mut string, mut escape, mut line_comment) = (false, false, false);
    while let Some(c) = chars.next() {
        if line_comment { if c == '\n' { line_comment = false; result.push(c); } continue; }
        if string {
            result.push(c);
            if escape { escape = false; } else if c == '\\' { escape = true; } else if c == '"' { string = false; }
        } else if c == '"' { string = true; result.push(c); }
        else if c == '/' && chars.peek() == Some(&'/') { chars.next(); line_comment = true; }
        else { result.push(c); }
    }
    let mut clean = String::with_capacity(result.len());
    let chars: Vec<char> = result.chars().collect();
    let (mut string, mut escape) = (false, false);
    for (i, &c) in chars.iter().enumerate() {
        if string {
            clean.push(c);
            if escape { escape = false; } else if c == '\\' { escape = true; } else if c == '"' { string = false; }
        } else if c == '"' { string = true; clean.push(c); }
        else if c == ',' && chars[i + 1..].iter().find(|c| !c.is_whitespace()).is_some_and(|c| *c == '}' || *c == ']') { }
        else { clean.push(c); }
    }
    clean
}

fn parse(input: &str) -> anyhow::Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(&jsonc(input))?;
    let object = value.as_object().ok_or_else(|| anyhow::anyhow!("menu is not an object"))?;
    Ok(object.get("items").and_then(Value::as_object).unwrap_or(object).clone())
}
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
fn text<'a>(entry: &'a Value, key: &str) -> &'a str { entry.get(key).and_then(Value::as_str).unwrap_or("") }
fn parent(id: &str, entry: &Value) -> String {
    entry.get("parent").and_then(Value::as_str).map(str::to_owned)
        .unwrap_or_else(|| id.rsplit_once('.').map(|(p, _)| p.to_string()).unwrap_or_else(|| "root".into()))
}

pub fn catalog(default: &str, extension: Option<&str>) -> anyhow::Result<Vec<Entry>> {
    let mut items = parse(default)?;
    if let Some(extension) = extension {
        for (id, overlay) in parse(extension)? {
            if let Some(fields) = overlay.as_object() {
                let item = items.entry(id).or_insert_with(|| Value::Object(Map::new()));
                if let Some(existing) = item.as_object_mut() { for (key, value) in fields { existing.insert(key.clone(), value.clone()); } }
            }
        }
    }
    let mut entries = Vec::new();
    for (id, item) in &items {
        if !valid_id(id) || !item.is_object() { continue; }
        let label = item.get("label").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(id);
        let mut names = Vec::new();
        let mut current = parent(id, item);
        for _ in 0..32 {
            if current == "root" { break; }
            let Some(p) = items.get(&current) else { break };
            names.push(p.get("label").and_then(Value::as_str).unwrap_or(&current).to_string());
            current = parent(&current, p);
        }
        names.reverse();
        let path = names.join(" → ");
        let aliases = match item.get("aliases") {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            Some(Value::String(s)) => s.clone(), _ => String::new(),
        };
        let action = text(item, "action").to_string();
        // Submenus and links cannot be activated without opening the Omarchy menu.
        if action.is_empty() { continue; }
        let mut guards = Vec::new();
        let mut guard_id = id.clone();
        let mut visited = std::collections::HashSet::new();
        loop {
            if guard_id == "root" && !items.contains_key("root") { break; }
            if !valid_id(&guard_id) || !visited.insert(guard_id.clone()) || visited.len() > 32 {
                anyhow::bail!("invalid Omarchy menu hierarchy for {id}");
            }
            let guard_item = items.get(&guard_id).ok_or_else(|| anyhow::anyhow!("missing Omarchy menu parent {guard_id}"))?;
            guards.push((text(guard_item, "when").into(), text(guard_item, "disabled").into()));
            if guard_id == "root" { break; }
            guard_id = parent(&guard_id, guard_item);
        }
        let fingerprint = format!("{:x}", Sha256::digest(action.as_bytes()));
        entries.push(Entry { id: id.clone(), label: label.into(), path: path.clone(),
            search: format!("{} {} {} {} {}", label, path, id.replace(['.', '-', '_'], " "), aliases, text(item, "description")).to_lowercase(),
            icon: text(item, "icon").into(), icon_font: text(item, "iconFont").into(), fingerprint, guards, action });
    }
    Ok(entries)
}

pub fn paths() -> Option<(PathBuf, PathBuf)> {
    let base = std::env::var_os("OMARCHY_PATH").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/usr/share/omarchy"));
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some((base.join("default/omarchy/omarchy-menu.jsonc"), home.join(".config/omarchy/extensions/omarchy-menu.jsonc")))
}
pub fn load(default: &Path, extension: &Path) -> anyhow::Result<Vec<Entry>> {
    let default = std::fs::read_to_string(default)?;
    let extension = match std::fs::read_to_string(extension) { Ok(s) => Some(s), Err(e) if e.kind() == std::io::ErrorKind::NotFound => None, Err(e) => return Err(e.into()) };
    catalog(&default, extension.as_deref())
}

/// Reparse only when either menu file changes; a broken edit never becomes executable.
#[derive(Default)]
pub struct MenuCache {
    signature: Option<(PathBuf, Option<(u64, std::time::SystemTime)>, PathBuf, Option<(u64, std::time::SystemTime)>)>,
    entries: Vec<Entry>,
}
fn stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}
impl MenuCache {
    pub fn entries(&mut self, default: &Path, extension: &Path) -> &[Entry] {
        let signature = (default.to_path_buf(), stamp(default), extension.to_path_buf(), stamp(extension));
        if self.signature.as_ref() != Some(&signature) {
            self.entries = load(default, extension).unwrap_or_default();
            self.signature = Some(signature);
        }
        &self.entries
    }
}
fn tokens(text: &str) -> Vec<String> {
    let normalized: String = text.to_lowercase().chars().filter_map(|c| match c {
        '\u{0640}' | '\u{064b}'..='\u{065f}' | '\u{0670}' => None,
        'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
        _ => Some(c),
    }).collect();
    normalized.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// Keep file requests in the file lane. Capture/configuration verbs are deliberately
/// not lookup wrappers: "take screenshot" and "change wallpaper" are menu requests.
pub fn query_allows_actions(query: &str) -> bool {
    if super::launcher::routing::requests_files(query) { return false; }
    let words = tokens(query);
    if words.first().is_some_and(|word| word == "omarchy") { return true; }
    let head = words.iter().skip_while(|word| matches!(word.as_str(),
        "how" | "can" | "could" | "would" | "do" | "i" | "you" | "please" | "find" | "search" |
        "for" | "show" | "me" | "get" | "open" | "a" | "an" | "the" | "my" | "where" | "is" | "are" |
        "عايز" | "عاوز" | "عايزة" | "عاوزه" | "ممكن" | "لو" | "سمحت" | "وريني" | "ورينى" |
        "هات" | "ابحث" | "اعثر" | "دور" | "على" | "عن" | "افتح" | "فين" | "لي"
    )).next();
    let Some(head) = head else { return false; };
    let head = head.strip_prefix("ال").unwrap_or(head);
    !matches!(head,
        "photo" | "photos" | "picture" | "pictures" | "image" | "images" | "screenshot" | "screenshots" |
        "file" | "files" | "document" | "documents" | "doc" | "docs" | "pdf" | "pdfs" |
        "video" | "videos" | "audio" | "recording" | "recordings" | "note" | "notes" |
        "صورة" | "صوره" | "صور" | "ملف" | "ملفات" | "مستند" | "مستندات" | "وثيقة" | "وثائق" |
        "فيديو" | "فيديوهات" | "تسجيل" | "تسجيلات" | "لقطة"
    )
}

fn content_words(query: &str) -> Vec<String> {
    tokens(query).into_iter().filter(|word| !matches!(word.as_str(),
        "how" | "can" | "could" | "would" | "the" | "to" | "do" | "does" | "i" | "you" | "me" |
        "a" | "an" | "of" | "for" | "change" | "open" | "set" | "turn" | "take" | "my" |
        "please" | "omarchy"
    )).collect()
}

fn token_match(word: &str, candidate: &str) -> bool {
    word == candidate || (word.chars().count() >= 3 && !matches!(word, "off" | "on") && candidate.starts_with(word))
}

fn typo_match(word: &str, candidate: &str) -> bool {
    if token_match(word, candidate) { return true; }
    let a: Vec<_> = word.chars().collect();
    let b: Vec<_> = candidate.chars().collect();
    if a.len() < 4 || a.len() > 48 || b.len() > 48 { return false; }
    let limit = if a.len() >= 7 { 2 } else { 1 };
    if a.len().abs_diff(b.len()) > limit { return false; }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![i + 1; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            row[j + 1] = (row[j] + 1).min(previous[j + 1] + 1).min(previous[j] + usize::from(x != y));
        }
        previous = row;
    }
    previous[b.len()] <= limit
}

fn covered(entry: &Entry, words: &[String], fuzzy: bool) -> bool {
    // State words alone must not summon every toggle in the system menu.
    if !words.iter().any(|word| !matches!(word.as_str(), "on" | "off")) { return false; }
    let candidates = tokens(&entry.search);
    words.iter().all(|word| candidates.iter().any(|candidate| {
        if fuzzy { typo_match(word, candidate) } else { token_match(word, candidate) }
    }))
}

/// History may recover a typo, but cannot turn an unrelated file query into an action.
pub fn history_matches(entry: &Entry, query: &str) -> bool {
    query_allows_actions(query) && covered(entry, &content_words(query), true)
}

pub fn confirmation(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match id {
        "system.logout" => Some(("Log out?", "Log out of your current session?", "Log out")),
        "system.reboot" => Some(("Restart?", "Restart your computer?", "Restart")),
        "system.shutdown" => Some(("Shut down?", "Shut down your computer?", "Shut down")),
        _ => None,
    }
}

pub fn row(entry: &Entry) -> super::launcher::Row {
    use super::launcher::{Action, Row};
    Row {
        kind: "omarchy".into(),
        icon: if entry.icon.is_empty() { "preferences-system-symbolic".into() }
            else { format!("omarchy-glyph:{}\n{}", entry.icon_font, entry.icon) },
        title: entry.label.clone(),
        subtitle: if entry.path.is_empty() { "Omarchy".into() } else { format!("Omarchy · {}", entry.path) },
        action: Action::OmarchyMenu { id: entry.id.clone(), fingerprint: entry.fingerprint.clone() },
        score: 860.0,
    }
}

pub fn search(entries: &[Entry], query: &str) -> Vec<Entry> {
    if !query_allows_actions(query) { return Vec::new(); }
    let words = content_words(query);
    let mut scored: Vec<_> = entries.iter().filter_map(|entry| {
        if !covered(entry, &words, false) { return None; }
        let label = tokens(&entry.label);
        let score = words.iter().map(|word| {
            if label.iter().any(|candidate| candidate == word) { 15 }
            else if label.iter().any(|candidate| token_match(word, candidate)) { 10 }
            else { 5 }
        }).sum::<usize>();
        Some((score, entry))
    }).collect();
    scored.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.path.len().cmp(&y.path.len())).then_with(|| x.label.cmp(&y.label)));
    scored.into_iter().take(5).map(|(_, entry)| entry.clone()).collect()
}
/// Check the same shell guards as Omarchy before running a selected menu action.
/// A timeout or unexpected failure is treated as unavailable, never as permission to run.
fn guard(expression: &str) -> anyhow::Result<bool> {
    let status = Command::new("timeout").args(["--kill-after=1s", "3s", "bash", "-lc", expression])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    match status.code() { Some(0) => Ok(true), Some(1) => Ok(false), _ => anyhow::bail!("could not check Omarchy action availability") }
}

pub fn execute(id: &str, fingerprint: &str) -> anyhow::Result<()> {
    let (default, extension) = paths().ok_or_else(|| anyhow::anyhow!("Omarchy menu path unavailable"))?;
    let entries = load(&default, &extension)?;
    let entry = entries.iter().find(|entry| entry.id == id && entry.fingerprint == fingerprint)
        .ok_or_else(|| anyhow::anyhow!("Omarchy action changed or is no longer available; search again"))?;
    validate_guards(entry, guard)?;
    // Match Omarchy's own Util.execDetached: its JSONC action is a shell command,
    // including user-defined menu actions. The query is never part of this command.
    let mut child = Command::new("bash").args(["-lc", &entry.action]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    std::thread::spawn(move || { let _ = child.wait(); });
    Ok(())
}

fn validate_guards(entry: &Entry, mut evaluate: impl FnMut(&str) -> anyhow::Result<bool>) -> anyhow::Result<()> {
    for (when, disabled) in &entry.guards {
        if !when.is_empty() && !evaluate(when)? { anyhow::bail!("Omarchy action is currently unavailable"); }
        if !disabled.is_empty() && evaluate(disabled)? { anyhow::bail!("Omarchy action is currently disabled"); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const MENU: &str = r#"{
      // comment
      "appearance": {"label":"Appearance", "when":"parent-ready"},
      "appearance.background": {"label":"Background","icon":"","aliases":["wallpaper"],"action":"echo 'https://example.com'"},
      "system":{"label":"System"}, "system.reboot":{"label":"Reboot","when":"false","disabled":"blocked","action":"reboot"},
    }"#;
    #[test] fn matching_action_preserves_identity_guards_and_icon() {
        let entries = catalog(MENU, None).unwrap();
        let hits = search(&entries, "how to change wallpaper?");
        assert_eq!(hits[0].id, "appearance.background");
        assert_eq!(hits[0].icon, "");
        assert_eq!(hits[0].guards[1].0, "parent-ready");
        assert!(entries.iter().all(|entry| entry.id != "appearance"));
    }
    #[test] fn extensions_override_actions_and_change_fingerprint() {
        let before = catalog(MENU, None).unwrap();
        let after = catalog(MENU, Some(r#"{"appearance.background":{"label":"Wallpaper","action":"other","iconFont":"omarchy"}}"#)).unwrap();
        let old = before.iter().find(|e| e.id == "appearance.background").unwrap();
        let new = after.iter().find(|e| e.id == "appearance.background").unwrap();
        assert_ne!(old.fingerprint, new.fingerprint);
        assert_eq!(new.icon_font, "omarchy");
        assert_eq!(new.label, "Wallpaper");
    }
    #[test] fn hidden_disabled_and_failed_guards_fail_closed() {
        let entries = catalog(MENU, None).unwrap();
        let entry = entries.iter().find(|e| e.id == "system.reboot").unwrap();
        assert!(validate_guards(entry, |_| Ok(false)).is_err());
        assert!(validate_guards(entry, |_| Ok(true)).is_err());
        assert!(validate_guards(entry, |_| anyhow::bail!("timeout")).is_err());
        assert!(validate_guards(entry, |s| Ok(s == "false")).is_ok());
    }
    #[test] fn invalid_or_unrelated_input_is_inert() {
        assert!(catalog("{broken", None).is_err());
        let items = catalog(MENU, None).unwrap();
        assert!(search(&items, "please open my").is_empty());
        assert!(search(&items, "banana").is_empty());
    }

    const ACTIONS: &str = r#"{
      "nightlight":{"label":"Nightlight"},
      "animations":{"label":"Animations"},
      "capture":{"label":"Capture"},
      "nightlight.on":{"label":"Nightlight On","action":"unused"},
      "nightlight.off":{"label":"Nightlight Off","action":"unused"},
      "animations.off":{"label":"Animations Off","action":"unused"},
      "capture.off":{"label":"Crash Capture Off","action":"unused"},
      "microsoft":{"label":"Microsoft","action":"unused"},
      "screenshot":{"label":"Screenshot","action":"unused"},
      "wallpaper":{"label":"Background","aliases":["wallpaper"],"action":"unused"},
      "update":{"label":"Update","action":"unused"}
    }"#;

    #[test] fn file_requests_never_match_action_substrings_or_partial_coverage() {
        let items = catalog(ACTIONS, None).unwrap();
        for query in ["photo of rice invoice", "find a photo of rice invoice", "show me images of nightlight off",
            "screenshot from last week", "document about Microsoft", "صورة فاتورة رز", "وريني صورة فاتورة الرز",
            "عايز الصُّورة بتاعة فاتورة الرز", "افتح ملف الفاتورة", "rice invoice", "nightlight invoice", "of", "off"] {
            assert!(search(&items, query).is_empty(), "unexpected action for {query}");
        }
        // Full token coverage prevents office/off and embedded crosoft/Microsoft matches.
        assert!(search(&items, "crosoft").is_empty());
        assert!(search(&items, "nightlight office").is_empty());
    }

    #[test] fn conversational_commands_and_explicit_prefix_remain_searchable() {
        let items = catalog(ACTIONS, None).unwrap();
        for (query, expected) in [("nightlight off", "nightlight.off"),
            ("how do I turn off nightlight", "nightlight.off"),
            ("turn off animations", "animations.off"), ("how to change wallpaper", "wallpaper"),
            ("take screenshot", "screenshot"), ("omarchy: screenshot", "screenshot"),
            ("omarchy nightlight off", "nightlight.off"), ("nightl off", "nightlight.off")] {
            assert_eq!(search(&items, query).iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), [expected], "{query}");
        }
        assert!(query_allows_actions("take screenshot"));
        assert!(!query_allows_actions("photo of rice invoice"));
    }

    #[test] fn history_typo_recovery_still_requires_action_term_coverage() {
        let items = catalog(ACTIONS, None).unwrap();
        let update = items.iter().find(|entry| entry.id == "update").unwrap();
        assert!(history_matches(update, "updte"));
        assert!(search(&items, "updte").is_empty());
        for query in ["rice invoice", "photo of rice invoice", "صورة فاتورة رز", "off", "updte invoice"] {
            assert!(!history_matches(update, query), "unrelated history match for {query}");
        }
    }

    #[test] fn installed_menu_file_query_is_inert_without_executing_actions() {
        let Ok(menu) = std::fs::read_to_string("/usr/share/omarchy/default/omarchy/omarchy-menu.jsonc") else { return; };
        let items = catalog(&menu, None).unwrap();
        for query in ["photo of rice invoice", "صورة فاتورة رز", "وريني صورة فاتورة الرز"] {
            assert!(search(&items, query).is_empty(), "{query}");
        }
        for query in ["how to change wallpaper", "nightlight off", "turn off animations", "take screenshot"] {
            assert!(!search(&items, query).is_empty(), "installed command missing: {query}");
        }
    }
}
