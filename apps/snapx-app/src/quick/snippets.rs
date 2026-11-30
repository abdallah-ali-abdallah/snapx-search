//! Text snippets: short bodies the user keeps by hand, typed by a trigger and expanded with the date, the time or
//! whatever is on the clipboard.
//!
//! The file is `snippets.json` in the app config folder (`paths::config()`):
//!
//! ```json
//! {"snippets": [{"trigger": ";addr", "title": "Home address", "text": "12 Nile Street"}, ...]}
//! ```
//!
//! A missing or malformed file is an empty list, never an error: the launcher still works without snippets.

use std::borrow::Cow;
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::SystemTime;
use std::path::{Path, PathBuf};

use chrono::{format::{Item, StrftimeItems}, DateTime, Local};
use std::fmt::Write as FmtWrite;
use serde::{Deserialize, Serialize};

use crate::paths;

/// One saved body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Snippet {
    /// What the user types to reach it, e.g. `;addr`.
    pub trigger: String,
    /// A readable name; the trigger when the file gives none.
    pub title: String,
    /// The body, placeholders included.
    pub text: String,
}

/// The snippets as the file lists them.
pub struct Snippets {
    items: Vec<Snippet>,
    path: PathBuf,
    cached: RefCell<(Option<(SystemTime, u64)>, Vec<Snippet>)>,
}

#[derive(Debug, Deserialize)]
struct Config {
    #[serde(default)]
    snippets: Vec<Definition>,
}

#[derive(Debug, Deserialize)]
struct Definition {
    #[serde(default)]
    trigger: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: String,
}

impl Snippets {
    /// Read the file at `path`; anything unreadable or malformed reads as no snippets.
    pub fn load(path: &Path) -> Self {
        let items = read(path);
        Self { cached: RefCell::new((fingerprint(path), items.clone())), items, path: path.to_path_buf() }
    }

    /// `paths::config()/snippets.json`.
    pub fn default_path() -> PathBuf {
        config_directory().join("snippets.json")
    }

    pub fn items(&self) -> &[Snippet] {
        &self.items
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Snippets a trigger, title or body mentions; a trigger prefix beats a body that merely contains the words.
    pub fn search(&self, text: &str, limit: usize) -> Vec<Snippet> {
        let fingerprint = fingerprint(&self.path);
        let mut cache = self.cached.borrow_mut();
        if cache.0 != fingerprint {
            *cache = (fingerprint, read(&self.path));
        }
        let needle = text.trim().to_lowercase();
        if needle.is_empty() {
            return cache.1.iter().take(limit).cloned().collect();
        }
        let mut scored: Vec<(u8, &Snippet)> = Vec::new();
        for snippet in &cache.1 {
            let trigger = snippet.trigger.to_lowercase();
            let score = if trigger == needle {
                4
            } else if trigger.starts_with(&needle) {
                3
            } else if snippet.title.to_lowercase().contains(&needle) {
                2
            } else if snippet.text.to_lowercase().contains(&needle) {
                1
            } else {
                0
            };
            if score > 0 {
                scored.push((score, snippet));
            }
        }
        scored.sort_by(|left, right| {
            right.0.cmp(&left.0).then_with(|| left.1.title.to_lowercase().cmp(&right.1.title.to_lowercase()))
        });
        scored.into_iter().take(limit).map(|(_, snippet)| snippet.clone()).collect()
    }

    /// Expand placeholders once, using one local time for the entire snippet.
    pub fn expand(&self, text: &str, clipboard: &str) -> anyhow::Result<String> {
        expand_at(text, clipboard, Local::now())
    }

}

const MAX_EXPANDED_BYTES: usize = 1024 * 1024;

fn append_bounded(output: &mut String, value: &str) -> anyhow::Result<()> {
    if output.len().checked_add(value.len()).is_none_or(|size| size > MAX_EXPANDED_BYTES) {
        anyhow::bail!("expanded snippet exceeds 1 MiB");
    }
    output.push_str(value);
    Ok(())
}

fn expand_at(text: &str, clipboard: &str, moment: DateTime<Local>) -> anyhow::Result<String> {
    if text.len() > MAX_EXPANDED_BYTES { anyhow::bail!("snippet exceeds 1 MiB"); }
    let mut expanded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        append_bounded(&mut expanded, &rest[..open])?;
        let candidate = &rest[open..];
        let closing = candidate.find('}');
        let value = closing.and_then(|close| placeholder(&candidate[1..close], clipboard, &moment));
        match (closing, value) {
            (Some(close), Some(value)) => { append_bounded(&mut expanded, &value)?; rest = &candidate[close + 1..]; }
            _ => { append_bounded(&mut expanded, "{")?; rest = &candidate[1..]; }
        }
    }
    append_bounded(&mut expanded, rest)?;
    Ok(expanded)
}

fn placeholder<'a>(name: &str, clipboard: &'a str, moment: &DateTime<Local>) -> Option<Cow<'a, str>> {
    match name {
        "clipboard" => return Some(Cow::Borrowed(clipboard)),
        "newline" => return Some(Cow::Borrowed("\n")),
        "tab" => return Some(Cow::Borrowed("\t")),
        "uuid" => return Some(Cow::Owned(uuid::Uuid::new_v4().to_string())),
        _ => {}
    }
    let format = match name {
        "date" => "%Y-%m-%d",
        "time" => "%H:%M",
        "datetime" => "%Y-%m-%d %H:%M",
        _ => {
            let (kind, format) = name.split_once(':')?;
            if !matches!(kind, "date" | "time" | "datetime") || format.is_empty() || format.len() > 128 { return None; }
            format
        }
    };
    let items: Vec<_> = StrftimeItems::new(format).collect();
    if items.iter().any(|item| matches!(item, Item::Error)) { return None; }
    let mut result = String::new();
    write!(&mut result, "{}", moment.format_with_items(items.into_iter())).ok()?;
    Some(Cow::Owned(result))
}

fn config_directory() -> PathBuf {
    paths::settings_file()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::config)
}

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

fn fingerprint(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// Create an empty snippet file if missing; never overwrite an existing file.
pub fn prepare_editor(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
        Ok(mut file) => file.write_all(b"{\n  \"snippets\": []\n}\n")?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn read(path: &Path) -> Vec<Snippet> {
    let Ok(file) = fs::File::open(path) else { return Vec::new() };
    let mut bytes = Vec::new();
    if file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_CONFIG_BYTES { return Vec::new(); }
    let Ok(config) = serde_json::from_slice::<Config>(&bytes) else { return Vec::new() };
    config
        .snippets
        .into_iter()
        .filter_map(|definition| {
            let trigger = definition.trigger.trim().to_string();
            if trigger.is_empty() || definition.text.is_empty() {
                return None;
            }
            let title = definition
                .title
                .map(|title| title.trim().to_string())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| trigger.clone());
            Some(Snippet { trigger, title, text: definition.text })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(directory: &Path, body: &str) -> PathBuf {
        let path = directory.join("snippets.json");
        fs::write(&path, body).unwrap();
        path
    }

    fn empty() -> Snippets {
        Snippets { items: Vec::new(), path: PathBuf::new(), cached: RefCell::new((None, Vec::new())) }
    }

    #[test]
    fn editor_creation_preserves_existing_file_and_search_reloads_edits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested/snippets.json");
        let snippets = Snippets::load(&path);
        assert!(!path.exists());
        prepare_editor(&path).unwrap();
        assert!(snippets.search("sig", 5).is_empty());
        let contents = r#"{"snippets":[{"trigger":"sig","text":"Hello"}]}"#;
        fs::write(&path, contents).unwrap();
        assert_eq!(snippets.search("sig", 5)[0].text, "Hello");
        prepare_editor(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        fs::write(&path, "{invalid").unwrap();
        assert!(snippets.search("sig", 5).is_empty());
    }

    #[test]
    fn loads_and_searches_snippets() {
        let directory = tempfile::tempdir().unwrap();
        let path = write(
            directory.path(),
            "{\"snippets\": [\
                {\"trigger\": \";addr\", \"title\": \"Home address\", \"text\": \"12 Nile Street\"},\
                {\"trigger\": \"sig\", \"text\": \"Best,\\nNeo\"}]}",
        );
        let snippets = Snippets::load(&path);
        assert_eq!(snippets.items().len(), 2);
        assert_eq!(snippets.items()[1].title, "sig", "a missing title falls back to the trigger");
        assert_eq!(snippets.search(";addr", 5)[0].trigger, ";addr");
        assert_eq!(snippets.search("sig", 5)[0].trigger, "sig");
        assert_eq!(snippets.search("nile", 5)[0].title, "Home address");
        assert!(snippets.search("nothing matches", 5).is_empty());
        assert_eq!(snippets.search("", 1).len(), 1);
    }

    #[test]
    fn a_missing_or_malformed_file_is_empty() {
        assert!(Snippets::load(Path::new("/nonexistent/snapx/snippets.json")).items().is_empty());

        let directory = tempfile::tempdir().unwrap();
        let path = write(directory.path(), "{ not json");
        assert!(Snippets::load(&path).items().is_empty());

        let path = write(
            directory.path(),
            "{\"snippets\": [{\"trigger\": \"\", \"text\": \"orphan\"}, {\"title\": \"No body\"}, {\"text\": 3}]}",
        );
        assert!(Snippets::load(&path).items().is_empty());
    }

    #[test]
    fn expands_placeholders() {
        let snippets = empty();
        assert_eq!(snippets.expand("{clipboard}!", "hello").unwrap(), "hello!");
        assert_eq!(snippets.expand("no placeholders", "x").unwrap(), "no placeholders");
        assert_eq!(snippets.expand("{unknown} {clipboard}", "x").unwrap(), "{unknown} x");
        assert_eq!(snippets.expand("{clipboard}", "{date}").unwrap(), "{date}", "a clipboard is not expanded twice");

        let date = snippets.expand("{date}", "").unwrap();
        assert_eq!(date.len(), 10, "{date}");
        assert!(date.starts_with("20"), "{date}");
        assert_eq!(date.chars().filter(|character| *character == '-').count(), 2);

        let time = snippets.expand("{time}", "").unwrap();
        assert_eq!(time.len(), 5, "{time}");
        assert_eq!(&time[2..3], ":");
    }

    #[test]
    fn formats_local_time_and_keeps_invalid_formats_literal() {
        let now = Local::now();
        let text = "{date:%Y/%m/%d} {time:%H:%M:%S} {datetime} {datetime:%Y} {date:%Q} {date:}";
        let expanded = expand_at(text, "", now).unwrap();
        let expected = format!("{} {} {} {} {{date:%Q}} {{date:}}", now.format("%Y/%m/%d"), now.format("%H:%M:%S"), now.format("%Y-%m-%d %H:%M"), now.format("%Y"));
        assert_eq!(expanded, expected);
        assert_eq!(expand_at("{clipboard}", "{time:%H}", now).unwrap(), "{time:%H}");
        let too_long = format!("{{date:{}}}", "a".repeat(129));
        assert_eq!(expand_at(&too_long, "", now).unwrap(), too_long);
    }

    #[test]
    fn uuid_and_whitespace_are_single_pass_and_bounded() {
        let snippets = empty();
        let value = snippets.expand("{uuid}{newline}{uuid}{tab}{clipboard}", "{uuid}").unwrap();
        let (first, tail) = value.split_once('\n').unwrap();
        let (second, literal) = tail.split_once('\t').unwrap();
        assert_eq!(uuid::Uuid::parse_str(first).unwrap().get_version_num(), 4);
        assert_eq!(uuid::Uuid::parse_str(second).unwrap().get_version_num(), 4);
        assert_ne!(first, second);
        assert_eq!(literal, "{uuid}");
        assert!(snippets.expand("{clipboard}{clipboard}", &"x".repeat(MAX_EXPANDED_BYTES / 2 + 1)).is_err());
        assert!(snippets.expand(&"x".repeat(MAX_EXPANDED_BYTES + 1), "").is_err());
        assert_eq!(snippets.expand("{clipboard}", &"x".repeat(MAX_EXPANDED_BYTES)).unwrap().len(), MAX_EXPANDED_BYTES);
    }

    #[test]
    fn expands_a_loaded_body() {
        let directory = tempfile::tempdir().unwrap();
        let path = write(directory.path(), "{\"snippets\": [{\"trigger\": \";now\", \"text\": \"It is {time}\"}]}");
        let snippets = Snippets::load(&path);
        let expanded = snippets.expand(&snippets.items()[0].text, "").unwrap();
        assert!(expanded.starts_with("It is "), "{expanded}");
        assert_eq!(expanded.len(), "It is ".len() + 5, "{expanded}");
    }
}