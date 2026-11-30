use super::*;
use rusqlite::Connection;

const PRIMARY: &str = "fts";
const SUPPLEMENTAL: &str = "lexical_fts";
const WORD_FILES: usize = 100;

#[derive(Default)]
pub(super) struct Matches {
    pub words: Vec<WordMatch>,
    pub admitted: Vec<WordMatch>,
    pub coverage: HashMap<i64, f64>,
    pub local_coverage: HashMap<i64, f64>,
    pub primary_terms: HashMap<i64, usize>,
    pub supplemental_terms: HashMap<i64, usize>,
    pub exact_phrase: HashMap<i64, i64>,
}

pub(super) struct Query {
    pub terms: Vec<String>,
    pub phrase: Option<String>,
    pub literal: bool,
    pub equivalents: &'static [&'static str],
    pub primary: Vec<String>,
    supplemental: Vec<Option<String>>,
}

/// Apply filename evidence only to keyword candidates and a complete filename-shaped input.
/// This keeps content phrases, quoted references and fuzzy numeric IDs on their existing routes.
pub(super) fn filename_scores(
    db: &Connection,
    query: &str,
    candidates: &HashMap<i64, f64>,
) -> Result<HashMap<i64, f64>> {
    let mut scores = HashMap::new();
    let query = query.trim();
    if candidates.is_empty()
        || query.len() > 255
        || !query.contains(['.', '-', '_'])
        || !query
            .chars()
            .all(|c| text::is_word_char(c) || matches!(c, '.' | '-' | '_'))
    {
        return Ok(scores);
    }
    let needle = text::normalized(query).to_lowercase();
    let chars: Vec<_> = needle.chars().collect();
    let fuzzy = chars.len() >= 6 && !chars.iter().any(|c| c.is_numeric());
    let ids = candidates.keys().copied().collect::<Vec<_>>();
    let mut statement = db.prepare_cached(
        "SELECT id, path FROM files WHERE id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut rows = statement.query([serde_json::to_string(&ids)?])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(1)?;
        let path = std::path::Path::new(&path);
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let name = text::normalized(name).to_lowercase();
        let stem = std::path::Path::new(&name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&name);
        let candidate = if needle.contains('.') {
            name.as_str()
        } else {
            stem
        };
        let bonus = if candidate == needle {
            4.0
        } else if fuzzy && text::within_one_edit(&chars, candidate) {
            2.0
        } else {
            continue;
        };
        scores.insert(row.get(0)?, bonus);
    }
    Ok(scores)
}

impl Query {
    pub(super) fn new(
        store: &Store,
        text: &str,
        prefix_last: bool,
        identifier: Option<&[String]>,
        subject: bool,
    ) -> Result<Self> {
        let literal = text.contains(['"', '“', '”', '«', '»', '‘'])
            || text
                .trim()
                .strip_prefix('\'')
                .is_some_and(|rest| rest.ends_with('\''));
        // Whole UI labels only. An unquoted control name can match the corresponding
        // localized control; translating individual common words admits unrelated pages.
        let equivalents: &[&str] = if !literal && !store.is_code() {
            match text.trim().to_ascii_lowercase().as_str() {
                "tailgate control" | "power liftgate" | "power tailgate" => &["电动尾门", "尾门控制"],
                "seat control" | "seat adjustment" => &["座椅调节", "座椅控制"],
                "tire pressure settings" | "tyre pressure settings" => &["胎压设置"],
                "add a charging event" => &["添加充电事件"],
                _ => &[],
            }
        } else { &[] };
        let augmented = !store.is_code()
            && (!equivalents.is_empty() || text::lexical::has_potential_aliases(text)
                || text::lexical::query_needs_special_words(text))
            && store.has_supplemental_lexical()?;
        let terms = if augmented && !literal && text::lexical::query_needs_special_words(text) {
            let normalized = text::normalized(text).to_lowercase();
            collect_terms(
                text::lexical::query_words(&normalized).map(String::from),
                subject,
            )
        } else {
            collect_terms(words_of(text), subject)
        };
        let primary = match identifier {
            Some(identifier) => vec![code::phrase(identifier)],
            None => patterns(&terms, prefix_last),
        };
        let supplemental = if augmented && !is_lookup(&terms) {
            let mixed = text::lexical::has_han(text);
            let labels = equivalents.iter().filter_map(|label| text::lexical::pattern(label, false, true)).collect::<Vec<_>>();
            terms
                .iter()
                .map(|term| if labels.is_empty() { text::lexical::pattern(term, literal, mixed) }
                    else { Some(labels.join(" OR ")) })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            terms,
            literal,
            equivalents,
            primary,
            supplemental,
            phrase: phrase_pattern(text),
        })
    }

    pub(super) fn find(
        &self,
        db: &Connection,
        allowed: impl Fn(i64) -> bool,
        scoped: bool,
        vector: bool,
        trace: bool,
    ) -> Result<Matches> {
        let mut matches = Matches::default();
        if self.primary.is_empty() {
            return Ok(matches);
        }
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        if let Some(phrase) = &self.phrase {
            admit(db, PRIMARY, phrase, &allowed, scoped, &mut seen, &mut candidates)?;
        }
        admit(
            db,
            PRIMARY,
            &self.primary.join(" OR "),
            &allowed,
            scoped,
            &mut seen,
            &mut candidates,
        )?;
        let extra = self
            .supplemental
            .iter()
            .filter_map(Option::as_deref)
            .collect::<Vec<_>>();
        if !extra.is_empty() {
            admit(
                db,
                SUPPLEMENTAL,
                &extra.join(" OR "),
                &allowed,
                scoped,
                &mut seen,
                &mut candidates,
            )?;
        }
        if candidates.is_empty() {
            return Ok(matches);
        }
        if trace {
            matches.admitted = candidates.clone();
        }
        let file_list = candidates
            .iter()
            .map(|word| word.file.to_string())
            .collect::<Vec<_>>()
            .join(",");
        // For hybrid ranking only file-wide coverage is needed.
        let select = if vector {
            "DISTINCT s.file, 0"
        } else {
            "s.file, s.id"
        };
        let sql = |table: &str| {
            format!(
                "SELECT {select} FROM {table} JOIN segments s ON s.id = {table}.rowid \
             WHERE {table} MATCH ? AND s.file IN ({file_list})"
            )
        };
        let mut primary = db.prepare(&sql(PRIMARY))?;
        let mut supplemental = (!extra.is_empty())
            .then(|| db.prepare(&sql(SUPPLEMENTAL)))
            .transpose()?;
        let mut segment_words: HashMap<(i64, i64), usize> = HashMap::new();
        let mut supplement_segments = HashSet::new();
        for (index, pattern) in self.primary.iter().enumerate() {
            let alias = self.supplemental.get(index).and_then(Option::as_deref);
            let mut files_with_word = HashSet::new();
            let mut covered = HashSet::new();
            let read = |row: &rusqlite::Row<'_>| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
            for row in primary.query_map([pattern], read)? {
                let key @ (file, _) = row?;
                if files_with_word.insert(file) && supplemental.is_some() {
                    *matches.primary_terms.entry(file).or_default() += 1;
                }
                if !vector {
                    *segment_words.entry(key).or_default() += 1;
                    if alias.is_some() {
                        covered.insert(key);
                    }
                }
            }
            if let (Some(statement), Some(alias)) = (&mut supplemental, alias) {
                let mut confirmed_files = HashSet::new();
                for row in statement.query_map([alias], read)? {
                    let key @ (file, _) = row?;
                    files_with_word.insert(file);
                    if confirmed_files.insert(file) {
                        *matches.supplemental_terms.entry(file).or_default() += 1;
                    }
                    if !vector && !covered.contains(&key) {
                        *segment_words.entry(key).or_default() += 1;
                        supplement_segments.insert(key);
                    }
                }
            }
            for file in files_with_word {
                *matches.coverage.entry(file).or_default() += 1.0 / self.primary.len() as f64;
            }
        }
        // A file can enter on the strength of one keyword in its title, then match more terms
        // together in an aliased passage. Prefer that passage when it has better local coverage.
        if !vector {
            let mut best_extra = HashMap::<i64, (i64, usize)>::new();
            for (&(file, segment), &count) in &segment_words {
                let share = count as f64 / self.primary.len() as f64;
                let best = matches.local_coverage.entry(file).or_insert(0.0);
                *best = best.max(share);
                if supplement_segments.contains(&(file, segment)) {
                    let best = best_extra.entry(file).or_insert((segment, count));
                    if count > best.1 || (count == best.1 && segment < best.0) {
                        *best = (segment, count);
                    }
                }
            }
            for word in &mut candidates {
                if let Some(&(segment, count)) = best_extra.get(&word.file) {
                    if count
                        > segment_words
                            .get(&(word.file, word.segment))
                            .copied()
                            .unwrap_or_default()
                    {
                        word.segment = segment;
                        word.supplemental = true;
                    }
                }
            }
        }
        if let Some(phrase) = &self.phrase {
            let sql = format!(
                "SELECT s.file, MIN(s.id) FROM fts JOIN segments s ON s.id = fts.rowid \
                               WHERE fts MATCH ? AND s.file IN ({file_list}) GROUP BY s.file"
            );
            let mut statement = db.prepare(&sql)?;
            matches.exact_phrase = statement
                .query_map([phrase], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
        matches.words = candidates;
        Ok(matches)
    }
}

fn admit(
    db: &Connection,
    table: &str,
    query: &str,
    allowed: &impl Fn(i64) -> bool,
    scoped: bool,
    seen: &mut HashSet<i64>,
    words: &mut Vec<WordMatch>,
) -> Result<()> {
    let segment_cap = if scoped { "" } else { " LIMIT 1000" };
    // Excerpts are read for displayed hits only. Scoped searches may scan past ineligible segments.
    let mut statement = db.prepare(&format!(
        "SELECT s.file, s.id FROM {table} JOIN segments s ON s.id = {table}.rowid \
         WHERE {table} MATCH ? ORDER BY bm25({table}, 3.0, 1.0){segment_cap}"
    ))?;
    let mut cursor = statement.query([query])?;
    let cap = words.len() + WORD_FILES;
    while words.len() < cap {
        let Some(row) = cursor.next()? else { break };
        let file = row.get(0)?;
        if allowed(file) && seen.insert(file) {
            words.push(WordMatch {
                file,
                segment: row.get(1)?,
                supplemental: table == SUPPLEMENTAL,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod filename_tests {
    use super::*;

    #[test]
    fn exact_and_mistyped_complete_names_get_a_bonus_only_within_the_candidate_pool() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT);
            INSERT INTO files VALUES (1, '/a/school-memo.txt'), (2, '/a/school-meom.txt'),
                                     (3, '/a/inv-1284.pdf'), (4, '/else/school-memo.txt');",
        )
        .unwrap();
        let admitted = HashMap::from([(1, 1.0), (2, 0.8), (3, 1.0)]);
        let scores = filename_scores(&db, "school-memo", &admitted).unwrap();
        assert!(scores[&1] > scores[&2] && scores[&2] > 0.0);
        assert!(!scores.contains_key(&4));
        assert!(filename_scores(&db, "school memo", &admitted)
            .unwrap()
            .is_empty());
        assert!(filename_scores(&db, "inv-1248", &admitted)
            .unwrap()
            .is_empty());
        assert!(filename_scores(&db, "inv-1284.pdf", &admitted)
            .unwrap()
            .contains_key(&3));
    }
}
