//! Cross-language retrieval of the actual line on a PDF page. Identical Chinese
//! sentences share an embedding, but retain every source page and OCR crop.
use crate::{
    text,
    vectors::{self, VectorStorage, DIMENSION},
};
use anyhow::Result;
use half::f16;
use rusqlite::{params, Connection};
use std::collections::{BTreeSet, HashMap};

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS pdf_sentences(
        id INTEGER PRIMARY KEY, body TEXT NOT NULL UNIQUE, vec BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS pdf_sentence_pages(
            segment INTEGER PRIMARY KEY REFERENCES segments(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS pdf_sentence_links(
            segment INTEGER NOT NULL REFERENCES segments(id) ON DELETE CASCADE,
            sentence INTEGER NOT NULL REFERENCES pdf_sentences(id) ON DELETE CASCADE,
            PRIMARY KEY(segment,sentence)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS pdf_sentence_sources ON pdf_sentence_links(sentence,segment);
        INSERT OR IGNORE INTO meta(key,value) VALUES('pdf_sentence_revision','0');
        CREATE TRIGGER IF NOT EXISTS pdf_sentence_unlink AFTER DELETE ON pdf_sentence_links BEGIN
            DELETE FROM pdf_sentences WHERE id=OLD.sentence AND
            NOT EXISTS(SELECT 1 FROM pdf_sentence_links WHERE sentence=OLD.sentence);
        END;
        CREATE TRIGGER IF NOT EXISTS pdf_sentence_added AFTER INSERT ON pdf_sentences BEGIN
            UPDATE meta SET value=value+1 WHERE key='pdf_sentence_revision';
        END;
        CREATE TRIGGER IF NOT EXISTS pdf_sentence_removed AFTER DELETE ON pdf_sentences BEGIN
            UPDATE meta SET value=value+1 WHERE key='pdf_sentence_revision';
        END;",
    )?;
    Ok(())
}

fn sentences(body: &str) -> BTreeSet<&str> {
    let mut out = BTreeSet::new();
    for line in body.lines() {
        // Keep the written sentence including its terminal punctuation. Limit input
        // to the encoder's useful window even on PDFs missing all line breaks.
        for part in line.split_inclusive(['。', '！', '？', '；']) {
            let mut rest = part.trim();
            while !rest.is_empty() {
                let end = rest
                    .char_indices()
                    .nth(192)
                    .map_or(rest.len(), |(offset, _)| offset);
                let slice = rest[..end].trim();
                if slice.chars().count() >= 2 && text::lexical::has_han(slice) {
                    out.insert(slice);
                }
                rest = rest[end..].trim_start();
            }
        }
    }
    out
}

impl crate::indexer::Indexer {
    /// Derive missing vectors from already committed text, including native text
    /// available before the expensive rendering pass. Each batch is resumable.
    pub fn index_pdf_sentences(
        &mut self,
        files: &[i64],
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<usize> {
        if files.is_empty() || self.store.is_code() {
            return Ok(0);
        }
        let mut count = 0;
        let mut cursor = 0i64;
        let file_ids = serde_json::to_string(files)?;
        while !stop() {
            let parents = {
                let mut q = self.store.db.prepare_cached("SELECT s.id, coalesce(fts.original,fts.body,'')
                    FROM segments s JOIN fts ON fts.rowid=s.id
                    WHERE s.file IN (SELECT value FROM json_each(?1)) AND s.id>?2 AND s.kind IN ('page','ocr')
                    AND s.loc IS NOT NULL AND NOT EXISTS(SELECT 1 FROM pdf_sentence_pages p WHERE p.segment=s.id)
                    ORDER BY s.id LIMIT 16")?;
                let rows = q.query_map(params![file_ids, cursor], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let Some((last, _)) = parents.last() else {
                break;
            };
            cursor = *last;
            let lines: Vec<_> = parents
                .iter()
                .map(|(id, body)| (*id, sentences(body)))
                .collect();
            let unique: BTreeSet<_> = lines
                .iter()
                .flat_map(|(_, lines)| lines.iter().copied())
                .collect();
            let mut known = HashMap::<String, i64>::new();
            if !unique.is_empty() {
                // Establish the embedding source before looking up reusable vectors.
                self.full_worker()?;
                let mut q = self.store.db.prepare_cached(
                    "SELECT body,id FROM pdf_sentences
                    WHERE body IN (SELECT value FROM json_each(?))",
                )?;
                let rows = q.query_map([serde_json::to_string(&unique)?], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
                known = rows.collect::<rusqlite::Result<_>>()?;
            }
            let missing: Vec<_> = unique
                .into_iter()
                .filter(|line| !known.contains_key(*line))
                .collect();
            let mut new_vectors = Vec::with_capacity(missing.len());
            for batch in missing.chunks(48) {
                if stop() {
                    return Ok(count);
                }
                let prompts = batch
                    .iter()
                    .map(|s| crate::model::prompts::document(None, &text::normalized(s)))
                    .collect::<Vec<_>>();
                let embedded = self.full_worker()?.embed_texts(&prompts)?;
                anyhow::ensure!(
                    embedded.len() == batch.len() && embedded.iter().all(|v| v.len() == DIMENSION),
                    "unexpected sentence embedding dimensions"
                );
                new_vectors.extend(embedded.into_iter().map(|v| vectors::half(&v)));
            }
            self.store.transaction(|| {
                let db = &self.store.db;
                let mut add =
                    db.prepare_cached("INSERT INTO pdf_sentences(body,vec) VALUES(?,?)")?;
                for (line, vec) in missing.iter().zip(&new_vectors) {
                    add.execute(params![line, vec])?;
                    known.insert((*line).to_owned(), db.last_insert_rowid());
                }
                let mut link = db.prepare_cached(
                    "INSERT OR IGNORE INTO pdf_sentence_links(segment,sentence) VALUES(?,?)",
                )?;
                let mut mark = db.prepare_cached(
                    "INSERT OR IGNORE INTO pdf_sentence_pages(segment) VALUES(?)",
                )?;
                for (id, sentences) in &lines {
                    for sentence in sentences {
                        link.execute(params![id, known[*sentence]])?;
                    }
                    mark.execute([id])?;
                }
                Ok(())
            })?;
            count += missing.len();
        }
        Ok(count)
    }
}

pub(crate) struct SentenceMatch {
    pub segment: i64,
    pub body: String,
    pub cosine: f64,
}

pub(crate) fn natural_english(text: &str) -> bool {
    !text.contains(['"', '“', '”', '«', '»', '‘'])
        && !text.trim().starts_with('\'')
        && text
            .split_whitespace()
            .filter(|w| w.chars().filter(char::is_ascii_alphabetic).count() >= 2)
            .count()
            >= 2
        && text
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| c.is_ascii_alphabetic())
}

pub(crate) struct Cache {
    generation: String,
    ids: Vec<i64>,
    matrix: VectorStorage,
}

pub(crate) fn matches(
    cache: &mut Option<Cache>,
    store: &crate::store::Store,
    query: &[f32],
    allowed: impl Fn(i64) -> bool,
    limit: usize,
) -> Result<HashMap<i64, SentenceMatch>> {
    let mut found = HashMap::new();
    let Some(generation) = store.meta("pdf_sentence_revision")? else {
        return Ok(found);
    };
    if query.len() != DIMENSION || limit == 0 {
        return Ok(found);
    }
    if cache
        .as_ref()
        .is_none_or(|cache| cache.generation != generation)
    {
        let mut matrix = VectorStorage::new(0);
        let mut ids = Vec::new();
        let mut statement = store
            .db
            .prepare("SELECT id,vec FROM pdf_sentences ORDER BY id")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(1)?.as_blob()?;
            if bytes.len() != 2 * DIMENSION {
                continue;
            }
            ids.push(row.get(0)?);
            matrix.halves.extend(
                bytes
                    .chunks_exact(2)
                    .map(|b| f16::from_le_bytes([b[0], b[1]])),
            );
        }
        matrix.rows = ids.len();
        *cache = Some(Cache {
            generation,
            ids,
            matrix,
        });
    }
    let cache = cache.as_ref().unwrap();
    if cache.ids.is_empty() {
        return Ok(found);
    }
    // Weak similarities to incidental UI labels should not displace ordinary search.
    let mut scores: Vec<_> = cache
        .matrix
        .score(query)
        .into_iter()
        .enumerate()
        .filter(|(_, score)| *score >= 0.80)
        .collect();
    scores.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut statement = store.db.prepare_cached(
        "SELECT s.file,l.segment,d.body FROM pdf_sentence_links l
        JOIN segments s ON s.id=l.segment JOIN pdf_sentences d ON d.id=l.sentence
        WHERE l.sentence=? ORDER BY s.loc, l.segment",
    )?;
    for (index, cosine) in scores {
        let mut rows = statement.query([cache.ids[index]])?;
        while let Some(row) = rows.next()? {
            let file = row.get(0)?;
            if allowed(file) && !found.contains_key(&file) {
                found.insert(
                    file,
                    SentenceMatch {
                        segment: row.get(1)?,
                        body: row.get(2)?,
                        cosine: f64::from(cosine),
                    },
                );
            }
        }
        if found.len() >= limit {
            break;
        }
    }
    Ok(found)
}
