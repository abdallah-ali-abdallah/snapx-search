//! Conflict-detecting, atomic edits to snippets.json; no write until an explicit save/delete.
use std::{fs::{self, OpenOptions}, io::{Read, Write}, os::fd::AsRawFd, os::unix::fs::{OpenOptionsExt, PermissionsExt}, path::Path};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone)]
pub struct Document { original: Option<Vec<u8>>, root: Value }

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES { bail!("Snippets file exceeds 1 MiB"); }
    Ok(Some(bytes))
}

impl Document {
    pub fn load(path: &Path) -> Result<Self> {
        let original = read_bytes(path)?;
        let root = match &original { Some(bytes) => serde_json::from_slice(bytes).context("Invalid snippets JSON")?, None => json!({"snippets":[]}) };
        let doc = Self { original, root }; doc.validate()?; Ok(doc)
    }
    fn validate(&self) -> Result<()> {
        let rows = self.root.as_object().and_then(|o| o.get("snippets")).and_then(Value::as_array).context("Expected a snippets array")?;
        if rows.len() > 1000 { bail!("At most 1,000 snippets are supported"); }
        let mut triggers = std::collections::HashSet::new();
        for row in rows {
            let object = row.as_object().context("Each snippet must be an object")?;
            let trigger = object.get("trigger").and_then(Value::as_str).context("Snippet trigger must be text")?.trim();
            let body = object.get("text").and_then(Value::as_str).context("Snippet body must be text")?;
            if trigger.is_empty() || body.is_empty() { bail!("Trigger and body are required"); }
            if object.get("title").is_some_and(|v| !v.is_null() && !v.is_string()) { bail!("Snippet title must be text"); }
            if !triggers.insert(trigger.to_lowercase()) { bail!("Duplicate snippet trigger: {trigger}"); }
        }
        Ok(())
    }
    pub fn items(&self) -> Vec<(String, String, String)> {
        self.root["snippets"].as_array().unwrap().iter().map(|v| (
            v["trigger"].as_str().unwrap().to_string(), v["title"].as_str().unwrap_or("").to_string(), v["text"].as_str().unwrap().to_string())).collect()
    }
    pub fn save(&mut self, path: &Path, index: Option<usize>, trigger: &str, title: &str, body: &str) -> Result<()> {
        let mut updated = self.clone();
        let rows = updated.root["snippets"].as_array_mut().unwrap();
        let mut object = match index { Some(i) => rows.get(i).and_then(Value::as_object).cloned().context("Snippet no longer exists")?, None => Default::default() };
        object.insert("trigger".into(), Value::String(trigger.trim().into()));
        object.insert("title".into(), Value::String(title.trim().into()));
        object.insert("text".into(), Value::String(body.into()));
        match index { Some(i) => rows[i] = Value::Object(object), None => rows.push(Value::Object(object)) }
        updated.commit(path)?; *self = updated; Ok(())
    }
    pub fn delete(&mut self, path: &Path, index: usize) -> Result<()> {
        let mut updated = self.clone();
        let rows = updated.root["snippets"].as_array_mut().unwrap();
        if index >= rows.len() { bail!("Snippet no longer exists"); }
        rows.remove(index); updated.commit(path)?; *self = updated; Ok(())
    }
    fn commit(&mut self, path: &Path) -> Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(&self.root)?;
        if bytes.len() as u64 > MAX_BYTES { bail!("Snippets file exceeds 1 MiB"); }
        let parent = path.parent().context("Missing settings directory")?;
        fs::create_dir_all(parent)?;
        let lock = OpenOptions::new().create(true).read(true).write(true).mode(0o600).open(path.with_extension("lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 { return Err(std::io::Error::last_os_error().into()); }
        if read_bytes(path)? != self.original { bail!("Snippets changed outside this window. Close and reopen it before saving."); }
        let temporary = parent.join(format!(".snippets-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
            if let Ok(metadata) = fs::metadata(path) { file.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & 0o777))?; }
            file.write_all(&bytes)?; file.sync_all()?;
            // External editors need not take our lock: detect a change immediately before replacement.
            if read_bytes(path)? != self.original { bail!("Snippets changed outside this window. Close and reopen it before saving."); }
            fs::rename(&temporary, path)?; Ok(())
        })();
        if result.is_err() { let _ = fs::remove_file(&temporary); }
        result?; self.original = Some(bytes); Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_fields_checks_conflicts_and_confirms_no_implicit_write() {
        let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("snippets.json");
        let mut doc=Document::load(&path).unwrap(); assert!(!path.exists());
        doc.save(&path,None,"sig","Signature","Hello").unwrap();
        let mut other: Value=serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        other["custom"]=json!(7); other["snippets"][0]["extra"]=json!(true);
        fs::write(&path,serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(doc.save(&path,Some(0),"sig","Changed","Hi").is_err());
        let mut doc=Document::load(&path).unwrap(); doc.save(&path,Some(0),"sig","Changed","Hi").unwrap();
        let saved: Value=serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["custom"],7); assert_eq!(saved["snippets"][0]["extra"],true);
        assert!(doc.save(&path,None,"SIG","Duplicate","Hi").is_err());
        doc.delete(&path,0).unwrap(); assert!(Document::load(&path).unwrap().items().is_empty());
    }
    #[test]
    fn invalid_or_duplicate_file_is_never_rewritten() {
        let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("snippets.json");
        for text in ["{bad", r#"{"snippets":[{"trigger":"x","text":"a"},{"trigger":"X","text":"b"}]}"#] {
            fs::write(&path,text).unwrap(); assert!(Document::load(&path).is_err()); assert_eq!(fs::read_to_string(&path).unwrap(),text);
        }
    }
}
