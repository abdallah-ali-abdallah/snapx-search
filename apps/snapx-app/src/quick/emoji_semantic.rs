//! Semantic emoji retrieval using the configured embedding model.
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use crate::embed::Embedder;
use crate::model::prompts;
use super::emoji::Emoji;

const CACHE_VERSION: &str = "emoji-catalog-v1-document-prompt";
const MAGIC: &[u8; 8] = b"SNPEMOJ1";
const BATCH: usize = 16;
// Avoid presenting very distant vectors as meaningful matches. This is a similarity, not a probability.
const MIN_SIMILARITY: f32 = 0.64;

struct Entry { emoji: Emoji, description: String }

fn catalog() -> Vec<Entry> {
    let mut entries: Vec<_> = emojis::iter().map(|emoji| {
        let mut terms: Vec<_> = emoji.shortcodes().chain(super::emoji_annotations::catalog_terms(emoji.as_str())).collect();
        terms.sort_unstable();
        terms.dedup();
        Entry { emoji: Emoji { character: emoji.as_str().into(), name: emoji.name().into() },
            description: format!("{}; {}", emoji.name(), terms.join(", ")) }
    }).collect();
    entries.sort_by(|a, b| a.emoji.character.cmp(&b.emoji.character));
    entries
}

fn fingerprint(entries: &[Entry], source: &str, dim: usize) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(CACHE_VERSION.as_bytes());
    hash.update(source.as_bytes());
    hash.update((dim as u64).to_le_bytes());
    for entry in entries {
        hash.update((entry.emoji.character.len() as u64).to_le_bytes());
        hash.update(entry.emoji.character.as_bytes());
        hash.update((entry.description.len() as u64).to_le_bytes());
        hash.update(entry.description.as_bytes());
    }
    hash.finalize().into()
}

fn normalize(vector: &mut [f32], dim: usize) -> bool {
    if vector.len() != dim || vector.iter().any(|v| !v.is_finite()) { return false; }
    let norm = vector.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>().sqrt();
    if !norm.is_finite() || norm < 1e-12 { return false; }
    for v in vector { *v = (f64::from(*v) / norm) as f32; }
    true
}

fn read_cache(path: &Path, key: &[u8; 32], count: usize, dim: usize) -> Option<Vec<Vec<f32>>> {
    let expected = count.checked_mul(dim)?.checked_mul(4)?.checked_add(40)?;
    if std::fs::metadata(path).ok()?.len() != expected as u64 { return None; }
    let bytes = std::fs::read(path).ok()?;
    if bytes.get(..8)? != MAGIC || bytes.get(8..40)? != key { return None; }
    let mut vectors = Vec::with_capacity(count);
    for row in bytes[40..].chunks_exact(dim.checked_mul(4)?) {
        let mut vector: Vec<f32> = row.chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect();
        if !normalize(&mut vector, dim) { return None; }
        vectors.push(vector);
    }
    (vectors.len() == count).then_some(vectors)
}

fn write_cache(path: &Path, key: &[u8; 32], vectors: &[Vec<f32>]) -> Result<()> {
    let parent = path.parent().context("emoji cache has no directory")?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".emoji-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(MAGIC)?; file.write_all(key)?;
        for vector in vectors { for value in vector { file.write_all(&value.to_le_bytes())?; } }
        file.sync_all()?;
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(temp); }
    result
}

/// Lives in a separate helper process so catalog construction never blocks normal file search.
#[derive(Default)]
pub struct Engine { entries: Vec<Entry>, vectors: Vec<Vec<f32>>, key: Option<[u8; 32]> }

impl Engine {
    pub fn search(&mut self, query: &str, embedder: &mut dyn Embedder, source: &str, cache: &Path) -> Result<Vec<Emoji>> {
        if query.trim().is_empty() || query.len() > 256 { bail!("invalid emoji query"); }
        let dim = embedder.info().dim;
        if dim == 0 || dim > 16384 { bail!("invalid embedding dimensions"); }
        if self.entries.is_empty() { self.entries = catalog(); }
        let key = fingerprint(&self.entries, &format!("{source}|{}", embedder.info().vector_source()), dim);
        if self.key != Some(key) {
            let vectors = match read_cache(cache, &key, self.entries.len(), dim) {
                Some(vectors) => vectors,
                None => {
                    let mut vectors = Vec::with_capacity(self.entries.len());
                    for batch in self.entries.chunks(BATCH) {
                        let texts: Vec<_> = batch.iter().map(|entry| prompts::document(Some(&entry.emoji.name), &entry.description)).collect();
                        let mut result = embedder.embed_texts(&texts)?;
                        if result.len() != texts.len() || result.iter_mut().any(|v| !normalize(v, dim)) { bail!("invalid catalog embeddings"); }
                        vectors.extend(result);
                    }
                    // An unwritable cache should not prevent search in this session.
                    let _ = write_cache(cache, &key, &vectors);
                    vectors
                }
            };
            self.vectors = vectors;
            self.key = Some(key);
        }
        let mut vectors = embedder.embed_texts(&[prompts::query(query)])?;
        if vectors.len() != 1 || !normalize(&mut vectors[0], dim) { bail!("invalid query embedding"); }
        let query = &vectors[0];
        let mut scores: Vec<_> = self.entries.iter().zip(&self.vectors).map(|(entry, vector)| {
            (query.iter().zip(vector).map(|(a,b)| a*b).sum::<f32>(), &entry.emoji)
        }).filter(|(score,_)| *score >= MIN_SIMILARITY).collect();
        scores.sort_by(|a,b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        Ok(scores.into_iter().take(8).map(|(_, emoji)| emoji.clone()).collect())
    }
}

/// Keep strong keyword matches first and fill the remaining rows with semantic results.
pub fn merge(lexical: &[Emoji], semantic: &[Emoji], limit: usize) -> Vec<Emoji> {
    let mut seen = HashSet::new();
    lexical.iter().take(3).chain(semantic).chain(lexical.iter().skip(3))
        .filter(|e| seen.insert(e.character.clone())).take(limit).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embedding, WorkerError, WorkerInfo};
    struct Mock { info: WorkerInfo, calls: usize }
    impl Mock { fn new() -> Self { Self { info: WorkerInfo { model:"mock".into(), revision:"1".into(), runtime:"mock".into(), dtype:"f32".into(), dim: 2, text_only:true, load_seconds:None }, calls:0 } } }
    impl Embedder for Mock {
        fn info(&self) -> &WorkerInfo { &self.info }
        fn embed_texts(&mut self, inputs: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
            self.calls += 1;
            Ok(inputs.iter().map(|text| if text.contains("grinning face") || text.contains("joyful") { vec![1.,0.] } else { vec![0.,1.] }).collect())
        }
        fn embed_images(&mut self, _: &[String], _: u32) -> Result<Vec<Embedding>, WorkerError> { unimplemented!() }
        fn embed_audio(&mut self, _: &[String]) -> Result<Vec<Embedding>, WorkerError> { unimplemented!() }
        fn close(&mut self) {}
    }
    #[test]
    fn caches_catalog_and_invalidates_source_or_corruption() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("emoji.bin");
        let mut embedder = Mock::new();
        let hits = Engine::default().search("joyful", &mut embedder, "one", &path).unwrap();
        assert!(hits.iter().any(|hit| hit.name.contains("grinning face")));
        let first = embedder.calls; assert!(first > 2);
        Engine::default().search("joyful", &mut embedder, "one", &path).unwrap();
        assert_eq!(embedder.calls, first + 1);
        Engine::default().search("joyful", &mut embedder, "two", &path).unwrap();
        assert!(embedder.calls > first + 2);
        std::fs::write(&path, b"broken").unwrap(); let before = embedder.calls;
        Engine::default().search("joyful", &mut embedder, "two", &path).unwrap();
        assert!(embedder.calls > before + 1);
    }
    #[test]
    fn validates_vectors_and_merges_without_duplicates() {
        assert!(!normalize(&mut [0., 0.], 2));
        assert!(!normalize(&mut [f32::NAN, 1.], 2));
        let a = Emoji { character:"✅".into(), name:"check".into() };
        let b = Emoji { character:"🔥".into(), name:"fire".into() };
        assert_eq!(merge(&[a.clone()], &[a.clone(), b.clone()], 8), vec![a,b]);
    }
}
