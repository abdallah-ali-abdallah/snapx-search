//! Hybrid search: meaning (EmbeddingGemma's vectors) + words (FTS5).
//!
//! Meaning is the model's cosine similarity, put on one scale per query (`meaning`): the full calibration population
//! sets the distribution, and only segments that stand out (`z_gate`) count as meaning matches. That also
//! gives an honest "nothing found". Words rescue what a vector can't hold exactly: codes, IDs and names.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::LazyLock;

mod eligibility;
pub use eligibility::SearchEligibility;
mod keywords;
mod snapshot;
pub use snapshot::{IndexSnapshot, SnapshotHandle, SnapshotKeys, SnapshotRefresher, REFRESH_INTERVAL};

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use crate::code;
use crate::model::{FileKind, Modality, SegmentKind};
use crate::store::{self, Info, Store};
use crate::text;
use crate::vectors::DIMENSION;

/// Once the requested artifact has been resolved, its subject is content.
#[derive(Clone, Copy)]
pub struct SearchText<'a> {
    text: &'a str,
    subject: bool,
}

impl<'a> SearchText<'a> {
    pub fn new(text: &'a str, subject: bool) -> Self { Self { text, subject } }
}

impl<'a, T: AsRef<str> + ?Sized> From<&'a T> for SearchText<'a> {
    fn from(text: &'a T) -> Self { Self::new(text.as_ref(), false) }
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub path: String,
    pub kind: FileKind,
    /// Fused rank score, for ordering only.
    pub score: f64,
    /// How far the best segment stands out for this query (`meaning`).
    pub z: Option<f64>,
    pub cosine: Option<f64>,
    /// 1-based rank among keyword matches.
    pub keyword_rank: Option<usize>,
    pub segment: SegmentKind,
    /// The segment the hit points at (its text is `Searcher::text_of_segment`).
    pub segment_id: i64,
    /// PDF page, or seconds into audio/video.
    pub loc: Option<f64>,
    pub loc_end: Option<f64>,
    pub excerpt: Option<String>,
    /// Exact phrase evidence when the displayed passage does not already show it.
    pub phrase_match: Option<PhraseMatch>,
    /// The file's modification date (seconds since 1970), and what indexing learned about it: "width", "height",
    /// "taken", "pages", "duration"… (see `indexer`).
    pub modified: f64,
    pub size: i64,
    pub info: Info,
    /// File indexing state and whether any non-name segment can actually be searched.
    pub index_state: String,
    pub index_detail: Option<String>,
    pub content_searchable: bool,
    /// Code: the line to open at, in the stretch (`loc`…`loc_end`): where the name looked up is defined, or the first
    /// line with the query's words. None: the stretch's first line.
    pub focus: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct PhraseMatch {
    pub segment_id: i64,
    pub loc: Option<f64>,
    pub excerpt: String,
}

/// How much finding the query's words counts against meaning (`search`). Code's words count for less: they're
/// everywhere in code ("app", "running", "location"), and a stretch that shares a few of them beat the one that does
/// what the query says.
pub const WORD_WEIGHT: f64 = 2.0;
pub const CODE_WORD_WEIGHT: f64 = 1.0;

pub struct Searcher {
    pub store: Store,
    eligibility: eligibility::EligibilityCache,
    snapshots: Arc<SnapshotHandle>,
    connection: u64,
    /// Only complete scans enter the cache: a later filter or image search may
    /// require rows an earlier selective scan intentionally omitted.
    last_full_scores: Option<(u64, Vec<f32>, Vec<f32>)>,
    pdf_sentences: Option<crate::pdf_sentences::Cache>,
    /// `Connection::total_changes` at the last refresh: a write on this connection (tests, an in-process
    /// indexer) refreshes before its next search. Ending a transaction also refreshes, because a rollback
    /// undoes the rows without changing that counter. Commits from other connections are the serve
    /// refresher's job, so the hot path never reads a revision.
    connection_changes: u64,
    connection_autocommit: bool,
    candidate_trace: Option<SearchCandidateTrace>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SearchCandidate {
    pub file_id: i64,
    pub segment_id: i64,
}

/// Opt-in evidence for benchmark runs. Candidates have already passed file eligibility.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct SearchCandidateTrace {
    pub keyword: Vec<SearchCandidate>,
    pub supplemental_keyword: Vec<SearchCandidate>,
    pub semantic: Vec<SearchCandidate>,
    pub ranked: Vec<i64>,
}

#[derive(Clone, Copy)]
struct Best {
    z: f64,
    cosine: f64,
    row: usize,
}

#[derive(Clone)]
struct WordMatch {
    file: i64,
    segment: i64,
    supplemental: bool,
}

/// What the excerpt for a keyword match needs: the text as written (only for segments normalization changed), the
/// snippet SQLite made of the normalized text (its tokenizer also matches stems), and the segment kind.
struct KeywordText {
    original: Option<String>,
    snippet: Option<String>,
    kind: Option<String>,
}

// How many segments had an excerpt cut for them in this thread. A page of hits is bounded by `limit`; a regression
// that cuts one for every FTS candidate would show up here.
#[cfg(test)]
thread_local! {
    static SNIPPET_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Searcher {
    /// With `load_vectors: false` only keyword search is ready; vectors load on the first meaning search. The app uses
    /// that to stay small while idle: 20k vectors are ~30 MB.
    pub fn new(store: Store, load_vectors: bool) -> Result<Self> {
        let connection = snapshot::next_connection();
        let snapshot = snapshot::rebuild(&store, connection, None, load_vectors, true)?;
        let connection_changes = store.db.total_changes();
        let connection_autocommit = store.db.is_autocommit();
        Ok(Self {
            store,
            eligibility: Default::default(),
            snapshots: Arc::new(SnapshotHandle::new(snapshot)),
            connection,
            last_full_scores: None,
            pdf_sentences: None,
            connection_changes,
            connection_autocommit,
            candidate_trace: None,
        })
    }

    pub fn set_candidate_tracing(&mut self, enabled: bool) {
        self.candidate_trace = enabled.then(SearchCandidateTrace::default);
    }

    pub fn take_candidate_trace(&mut self) -> Option<SearchCandidateTrace> {
        self.candidate_trace.take()
    }

    pub fn vector_count(&self) -> usize {
        self.snapshots.load().rows.len()
    }

    /// This is the code index's searcher: names are looked up as names.
    pub fn is_code(&self) -> bool {
        self.store.is_code()
    }

    /// The snapshot searches read right now. In-flight searches keep the `Arc` they took.
    pub fn snapshot(&self) -> Arc<IndexSnapshot> {
        self.snapshots.load()
    }

    /// The swap point shared with the serve refresher.
    pub fn snapshot_handle(&self) -> Arc<SnapshotHandle> {
        self.snapshots.clone()
    }

    /// False after `release_vectors()` (or `load_vectors: false`): keyword search still works, and the
    /// next search with a query vector loads the vectors again.
    pub fn vectors_loaded(&self) -> bool {
        self.snapshots.load().vectors_loaded()
    }

    pub fn vector_source(&self) -> Option<String> {
        self.snapshots.load().vector_source.clone()
    }

    /// Reads the files and all vectors again, synchronously and regardless of the revisions.
    pub fn reload(&mut self) -> Result<()> {
        let previous = self.snapshots.load();
        let next = snapshot::rebuild(&self.store, self.connection, Some(previous), true, true)?;
        self.install(next);
        // A forced reload is a reset even when the revisions did not move.
        self.eligibility = Default::default();
        Ok(())
    }

    /// Refresh an open index after a writer commits, retaining a warm matrix if it is current.
    /// Synchronous: the caller's next statement sees the new snapshot.
    pub fn reload_if_changed(&mut self) -> Result<()> {
        let previous = self.snapshots.load();
        let load_vectors = previous.matrix.is_some();
        let next = snapshot::rebuild(&self.store, self.connection, Some(previous), load_vectors, false)?;
        self.install(next);
        Ok(())
    }

    /// A write on this connection is invisible to the refresher's revision poll, so refresh before the
    /// next read. Ending a transaction also refreshes, because a rollback undoes the rows without
    /// changing `total_changes`. A caller-owned transaction can rewind to a savepoint while still open,
    /// so it re-reads the keys as well; production searches run in autocommit, where this is only a
    /// counter read and never a database query.
    fn refresh_if_dirty(&mut self) -> Result<()> {
        let changes = self.store.db.total_changes();
        let autocommit = self.store.db.is_autocommit();
        if changes != self.connection_changes || autocommit != self.connection_autocommit || !autocommit {
            self.reload_if_changed()?;
        }
        Ok(())
    }

    /// Load the matrix for a meaning search after `release_vectors` or an idle start.
    pub fn load_vectors(&mut self) -> Result<()> {
        if self.snapshots.load().matrix.is_some() {
            return Ok(());
        }
        let previous = self.snapshots.load();
        let next = snapshot::rebuild(&self.store, self.connection, Some(previous), true, false)?;
        self.install(next);
        Ok(())
    }

    fn install(&mut self, next: Arc<IndexSnapshot>) {
        let previous = self.snapshots.load();
        if previous.matrix_generation != next.matrix_generation {
            self.last_full_scores = None;
        }
        if !previous.keys.unchanged(&next.keys) {
            self.eligibility = Default::default();
        }
        self.snapshots.store(next);
        self.connection_changes = self.store.db.total_changes();
        self.connection_autocommit = self.store.db.is_autocommit();
    }

    fn with_read_snapshot<T>(&mut self, body: impl FnOnce(&mut Self, bool) -> Result<T>) -> Result<T> {
        let own_transaction = self.store.db.is_autocommit();
        if own_transaction {
            self.store.db.execute_batch("BEGIN DEFERRED")?;
        }
        let result = body(self, own_transaction);
        if own_transaction {
            let finish = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
            if let Err(error) = self.store.db.execute_batch(finish) {
                let _ = self.store.db.execute_batch("ROLLBACK");
                return Err(error.into());
            }
        }
        result
    }

    /// Frees the vectors' memory; keyword search keeps working.
    pub fn release_vectors(&mut self) {
        self.pdf_sentences = None;
        let current = self.snapshots.load();
        self.snapshots.store(current.without_vectors());
        self.last_full_scores = None;
        self.connection_changes = self.store.db.total_changes();
        self.connection_autocommit = self.store.db.is_autocommit();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(&mut self, text: &str, query_vector: Option<&[f32]>, kinds: Option<&HashSet<FileKind>>,
                  limit: usize, z_gate: f64, word_weight: Option<f64>, prefix_last: bool) -> Result<Vec<SearchHit>> {
        self.search_scoped(text, query_vector, kinds, limit, z_gate, word_weight, prefix_last, None, None, None)
    }

    /// Pictures similar to `query_vector`: only image vectors (photos, screenshots, rendered PDF pages, video frames,
    /// document and notebook images) set the scale and can match by meaning. Typed words still narrow the list when there are any.
    /// A picture query's scores are close together, so the caller passes a lower `z_gate` than a text query's.
    pub fn search_visual(&mut self, text: &str, query_vector: &[f32], kinds: Option<&HashSet<FileKind>>,
                         limit: usize, z_gate: f64, prefix_last: bool) -> Result<Vec<SearchHit>> {
        self.search_scoped(text, Some(query_vector), kinds, limit, z_gate, None, prefix_last, Some(Modality::Image), None, None)
    }

    /// Search within exact, case-insensitive filename extensions before ranking and limiting results.
    #[allow(clippy::too_many_arguments)]
    pub fn search_extensions(&mut self, text: &str, query_vector: Option<&[f32]>, kinds: Option<&HashSet<FileKind>>,
                             extensions: Option<&HashSet<String>>, limit: usize, z_gate: f64,
                             prefix_last: bool, visual: bool) -> Result<Vec<SearchHit>> {
        self.search_scoped(text, query_vector, kinds, limit, z_gate, None, prefix_last,
                           visual.then_some(Modality::Image), extensions, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn search_scoped<'a>(&mut self, text: impl Into<SearchText<'a>>, query_vector: Option<&[f32]>, kinds: Option<&HashSet<FileKind>>,
                     limit: usize, z_gate: f64, word_weight: Option<f64>, prefix_last: bool,
                     only_modality: Option<Modality>, extensions: Option<&HashSet<String>>, eligible: Option<&HashSet<i64>>) -> Result<Vec<SearchHit>> {
        self.refresh_if_dirty()?;
        if query_vector.is_some() { self.load_vectors()?; }
        let snapshot = self.snapshots.load();
        self.with_read_snapshot(|searcher, _own| {
            searcher.search_in_snapshot(&snapshot, text, query_vector, kinds, limit, z_gate, word_weight, prefix_last,
                                        only_modality, extensions, eligible)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn search_in_snapshot<'a>(&mut self, snapshot: &IndexSnapshot, text: impl Into<SearchText<'a>>, query_vector: Option<&[f32]>,
                          kinds: Option<&HashSet<FileKind>>, limit: usize, z_gate: f64, word_weight: Option<f64>,
                          prefix_last: bool, only_modality: Option<Modality>, extensions: Option<&HashSet<String>>,
                          eligible: Option<&HashSet<i64>>) -> Result<Vec<SearchHit>> {
        let SearchText { text, subject } = text.into();
        let is_code = self.is_code();
        let word_weight = word_weight.unwrap_or(if is_code { CODE_WORD_WEIGHT } else { WORD_WEIGHT });
        let rows = &snapshot.rows;
        let files = &snapshot.files;
        let allowed = |file: i64| {
            eligible.is_none_or(|ids| ids.contains(&file))
                && kinds.is_none_or(|kinds| files.kind.get(&file).is_some_and(|kind| kinds.contains(kind)))
                && extensions.is_none_or(|extensions| files.extension.get(&file).is_some_and(|ext| extensions.contains(ext)))
        };

        // Meaning: score every vector on this query's scale (`meaning`), keep each file's best segment.
        let mut best: HashMap<i64, Best> = HashMap::new();
        if let (Some(query), Some(matrix)) = (query_vector, snapshot.matrix.as_deref()) {
            if query.len() == DIMENSION && !rows.is_empty() {
                // The meaning scale uses the entire calibration population,
                // even when filters narrow results. Those scores cannot be
                // skipped without changing existing ranks. Later segments do
                // not set that scale and can be skipped when ineligible. For
                // image-only searches no other modality contributes at all.
                let full_cached = self.last_full_scores.as_ref().is_some_and(|(generation, previous, _)| {
                    *generation == snapshot.matrix_generation
                        && previous.len() == query.len()
                        && previous.iter().zip(query).all(|(a, b)| a.to_bits() == b.to_bits())
                });
                let selected_scores;
                let scores = if full_cached {
                    &self.last_full_scores.as_ref().unwrap().2
                } else {
                    let filtered = kinds.is_some() || extensions.is_some() || eligible.is_some();
                    let selected = if only_modality.is_some() || (filtered && rows.sets_scale.iter().any(|&scale| !scale)) {
                        Some((0..rows.len()).map(|row| match only_modality {
                            Some(only) => rows.modality[row] == only,
                            None => rows.sets_scale[row] || allowed(rows.file[row]),
                        }).collect::<Vec<_>>())
                    } else {
                        None
                    };
                    // Dense, fragmented masks are slower than the contiguous SIMD
                    // scan. The full scan remains exact in every case.
                    match selected.as_ref() {
                        Some(mask) if mask.iter().filter(|&&keep| !keep).count() * 2 >= mask.len() => {
                            selected_scores = matrix.score_selected(query, mask);
                            &selected_scores
                        }
                        _ => {
                            self.last_full_scores = Some((snapshot.matrix_generation, query.to_vec(), matrix.score(query)));
                            &self.last_full_scores.as_ref().unwrap().2
                        }
                    }
                };
                let meaning = match only_modality {
                    Some(only) => meaning_of(scores, &rows.modality, only),
                    None => meaning(scores, &rows.modality, Some(&rows.sets_scale)),
                };
                for row in 0..scores.len() {
                    if only_modality.is_some_and(|only| rows.modality[row] != only) {
                        continue;
                    }
                    let file = rows.file[row];
                    if !allowed(file) {
                        continue;
                    }
                    let z = meaning[row];
                    if z > best.get(&file).map_or(f64::NEG_INFINITY, |best| best.z) {
                        best.insert(file, Best { z, cosine: f64::from(scores[row]), row });
                    }
                }
            }
        }

        // Words: FTS5 with Porter stemming over file names, folder names, OCR, page and document text. A name from code
        // ("quantize_row_q8_0_ref") is matched as one phrase, as it's written.
        let preferred = if subject { None } else { crate::intent::preferred_kind(text) };
        let search_text = preferred.as_ref().filter(|(_, subject)| !subject.is_empty())
            .map_or(text, |(_, subject)| subject.as_str());
        let identifier = if is_code { code::identifier(text) } else { None };
        let keyword_query = keywords::Query::new(&self.store, search_text, prefix_last, identifier.as_deref(), subject)?;
        let keywords::Matches { words, admitted, coverage, local_coverage, primary_terms, supplemental_terms, exact_phrase } = keyword_query.find(
            &self.store.db, allowed, extensions.is_some() || kinds.is_some() || eligible.is_some(), query_vector.is_some(),
            self.candidate_trace.is_some(),
        )?;
        let english_phrase = !is_code && only_modality.is_none() && !keyword_query.literal
            && kinds.is_none_or(|k| k.contains(&FileKind::Pdf)) && crate::pdf_sentences::natural_english(search_text);
        let sentences = match query_vector.filter(|_| english_phrase) {
            Some(vector) if self.store.meta("vector_source")? == snapshot.vector_source =>
                crate::pdf_sentences::matches(&mut self.pdf_sentences, &self.store, vector, allowed, limit)?,
            _ => HashMap::new(),
        };
        let terms = &keyword_query.terms;
        let phrase = &keyword_query.phrase;

        // A file qualifies by standing out in meaning, or by containing at least half of the query's words.
        // Score: meaning z + a bonus that grows with word coverage, + 1 for the kind the query asks for.
        // One common word can't beat a strong meaning match; all the words of an exact lookup usually do.
        let lookup = is_lookup(terms) || identifier.is_some();
        let (meaning_weight, words_weight) = if lookup { (0.5, word_weight * 2.0) } else { (1.0, word_weight) };
        let hinted = if subject { HashSet::new() } else { kind_hints(text) };
        let preferred_kind = preferred.as_ref().and_then(|(kind, _)| FileKind::parse(kind));
        let mut candidates: HashSet<i64> =
            best.iter().filter(|(_, best)| best.z >= z_gate).map(|(file, _)| *file).collect();
        candidates.extend(sentences.keys().copied());
        for (file, share) in &coverage {
            if *share >= 0.5 {
                candidates.insert(*file);
            }
        }
        let filename_scores = if is_code { HashMap::new() } else {
            keywords::filename_scores(&self.store.db, search_text, &coverage)?
        };
        let mut scored: Vec<(i64, f64)> = candidates
            .into_iter()
            .map(|file| {
                let z = best.get(&file).map_or(0.0, |best| best.z).max(0.0);
                let file_coverage = coverage.get(&file).copied().unwrap_or(0.0);
                let word_score = if query_vector.is_some() {
                    file_coverage.powf(1.5)
                } else {
                    word_relevance(file_coverage, local_coverage.get(&file).copied().unwrap_or(0.0))
                };
                let mut score = meaning_weight * z + words_weight * word_score
                    + filename_scores.get(&file).copied().unwrap_or(0.0);
                if exact_phrase.contains_key(&file) {
                    score += 4.0;
                }
                if files.kind.get(&file).is_some_and(|kind| hinted.contains(kind)) {
                    score += 1.0;
                }
                if files.kind.get(&file).copied() == preferred_kind && preferred_kind.is_some() {
                    score += 2.0;
                }
                (file, score)
            })
            .collect();
        // Promote strong, localized source evidence above loose word matches. A
        // verbatim phrase or a stronger same-language semantic match keeps precedence.
        let ceiling = scored.iter().map(|(_, score)| *score).fold(0.0_f64, f64::max) + 1.0;
        let han_label = terms.len() == 1 && text::lexical::has_han(search_text);
        let best_sentence = sentences.values().map(|hit| hit.cosine).fold(0.0_f64, f64::max);
        for (file, score) in &mut scored {
            if han_label && coverage.get(file).is_some_and(|v| *v >= 0.999) {
                *score += ceiling;
            } else if !sentences.is_empty() {
                if exact_phrase.contains_key(file) {
                    *score += ceiling + 2.0;
                } else if let Some(matched) = sentences.get(file) {
                    *score = ceiling + matched.cosine;
                } else if best.get(file).is_some_and(|m| m.cosine > best_sentence) {
                    *score = ceiling + best[file].cosine;
                }
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1)
            .then_with(|| supplemental_terms.get(&b.0).cmp(&supplemental_terms.get(&a.0)))
            .then_with(|| primary_terms.get(&b.0).cmp(&primary_terms.get(&a.0)))
            .then(a.0.cmp(&b.0)));

        if let Some(trace) = &mut self.candidate_trace {
            *trace = SearchCandidateTrace::default();
            for word in &admitted {
                let stage = if word.supplemental { &mut trace.supplemental_keyword } else { &mut trace.keyword };
                stage.push(SearchCandidate { file_id: word.file, segment_id: word.segment });
            }
            trace.semantic = best.iter().filter(|(_, best)| best.z >= z_gate)
                .map(|(&file_id, best)| SearchCandidate { file_id, segment_id: rows.segment[best.row] })
                .collect();
            trace.semantic.sort_unstable_by_key(|candidate| candidate.file_id);
            trace.ranked = scored.iter().map(|(file, _)| *file).collect();
        }

        let mut word_rank: HashMap<i64, (usize, WordMatch)> = HashMap::new();
        for (offset, word) in words.iter().enumerate() {
            word_rank.entry(word.file).or_insert((offset + 1, word.clone()));
        }
        let scored: Vec<(i64, f64)> = scored.into_iter().take(limit).collect();

        // Resolve every hit's segment first, then read the page's rows in two statements. This used to prepare and run
        // three statements per hit (file, segment, book location); a page of 40 costs ~4-5 ms that way.
        struct Resolved {
            file: i64,
            score: f64,
            segment_id: i64,
            focus: Option<f64>,
            semantic: Option<Best>,
            keyword_rank: Option<usize>,
            keyword_segment: Option<i64>,
        }
        // Focus literal and localized UI labels on their matched page. Other hybrid
        // searches retain the semantic passage and expose independent phrase evidence.
        let focus_label = keyword_query.literal || text::lexical::has_han(search_text) || !keyword_query.equivalents.is_empty();
        let mut resolved: Vec<Resolved> = Vec::with_capacity(scored.len());
        for (file, score) in scored {
            let rank = resolved.len();
            let semantic = best.get(&file).copied();
            let keyword = word_rank.get(&file);
            // Point at the best meaning segment if it stands out; else at the segment the words matched.
            let use_meaning = semantic.is_some_and(|semantic| semantic.z >= z_gate || keyword.is_none());
            let pdf_evidence = if focus_label && files.kind.get(&file) == Some(&FileKind::Pdf) {
                exact_phrase.get(&file).copied().or_else(|| keyword.filter(|(_, word)| word.supplemental || han_label).map(|(_, word)| word.segment))
            } else { None };
            let sentence_segment = sentences.get(&file).filter(|_| !exact_phrase.contains_key(&file)).map(|s| s.segment);
            let segment = if sentence_segment.is_some() {
                sentence_segment
            } else if pdf_evidence.is_some() {
                pdf_evidence
            } else if use_meaning {
                semantic.map(|semantic| rows.segment[semantic.row])
            } else {
                keyword.map(|(_, word)| word.segment)
            };
            let Some(mut segment_id) = segment else { continue };
            let mut focus = None;
            if is_code {
                // Where a name is defined is looked for in the first 10 results only: a name used all over a big repo
                // (ggml_tensor) is in hundreds of stretches of every file that has it.
                let words_here = keyword.is_some_and(|(_, word)| word.segment == segment_id) || identifier.is_some();
                (segment_id, focus) = self.code_place(file, segment_id,
                    if rank < 10 { identifier.as_deref() } else { None }, text, terms, words_here)?;
            }
            resolved.push(Resolved {
                file,
                score,
                segment_id,
                focus,
                semantic,
                keyword_rank: keyword.map(|(rank, _)| *rank),
                keyword_segment: keyword.map(|(_, word)| word.segment),
            });
        }

        // Snippets are cut for the page of hits only: SQLite's tokenizer also matches stems, so its snippet is kept
        // for the segments that reach the screen.
        let keyword_ids: Vec<i64> = resolved.iter().filter_map(|hit| hit.keyword_segment).collect();
        let mut keyword_texts = self.keyword_texts(&keyword_query.primary, &keyword_ids)?;
        let supplemental_ids = resolved.iter().filter_map(|hit| {
            word_rank.get(&hit.file).and_then(|(_, word)| word.supplemental.then_some(word.segment))
        }).collect::<Vec<_>>();
        self.supplemental_keyword_texts(&supplemental_ids, &keyword_query, &mut keyword_texts)?;

        // Only hydrate phrase evidence for displayed hits, keeping it separate from the
        // semantic segment and its open location. SQLite's phrase snippet identifies the
        // exact matching passage even when other query words occur earlier in the file.
        let phrase_ids: Vec<i64> = resolved.iter().filter_map(|hit| exact_phrase.get(&hit.file).copied()).collect();
        let mut phrase_texts: HashMap<i64, PhraseMatch> = HashMap::new();
        if let Some(phrase) = phrase.as_ref().filter(|_| !phrase_ids.is_empty()) {
            let ids = phrase_ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let sql = format!("SELECT s.id, s.loc, fts.original, snippet(fts, -1, '«', '»', '…', 20) \
                FROM fts JOIN segments s ON s.id=fts.rowid WHERE fts MATCH ? AND s.id IN ({ids})");
            let mut statement = self.store.db.prepare(&sql)?;
            let rows = statement.query_map([phrase], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?,
                row.get::<_, Option<String>>(2)?, row.get::<_, String>(3)?)))?;
            for row in rows {
                let (segment_id, loc, original, fallback) = row?;
                let written_phrase = phrase.trim_matches('"').to_string();
                let excerpt = original.as_deref().and_then(|text| text::snippet(text, &[written_phrase], 20))
                    .unwrap_or(fallback);
                if excerpt.contains('«') {
                    phrase_texts.insert(segment_id, PhraseMatch { segment_id, loc, excerpt: text::excerpt(&excerpt, 400) });
                }
            }
        }

        let files = resolved.iter().map(|hit| hit.file.to_string()).collect::<Vec<_>>().join(",");
        let mut file_meta: HashMap<i64, (String, FileKind, f64, i64, Info, String, Option<String>, bool)> =
            HashMap::with_capacity(resolved.len());
        if !files.is_empty() {
            let mut statement = self.store.db.prepare(&format!(
                "SELECT id, path, kind, mtime, size, info, state, detail, EXISTS(\
                    SELECT 1 FROM segments content WHERE content.file = files.id AND content.kind != 'name' \
                    AND (content.vec IS NOT NULL OR EXISTS(SELECT 1 FROM fts WHERE fts.rowid = content.id))\
                 ) FROM files WHERE id IN ({files})"
            ))?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    FileKind::parse(&row.get::<_, String>(2)?).unwrap_or(FileKind::Doc),
                    row.get::<_, f64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?.and_then(|json| store::parse_info(&json)).unwrap_or_default(),
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, bool>(8)?,
                ))
            })?;
            for row in rows {
                let (id, path, kind, modified, size, info, index_state, index_detail, content_searchable) = row?;
                file_meta.insert(id, (path, kind, modified, size, info, index_state, index_detail, content_searchable));
            }
        }

        let segments = resolved.iter().map(|hit| hit.segment_id.to_string()).collect::<Vec<_>>().join(",");
        let mut segment_meta: HashMap<i64,
            (SegmentKind, Option<f64>, Option<f64>, Option<String>, Option<String>, Option<String>, String)> =
            HashMap::with_capacity(resolved.len());
        if !segments.is_empty() {
            let mut statement = self.store.db.prepare(&format!(
                "SELECT s.id, s.kind, s.loc, s.loc_end, s.excerpt, l.chapter, l.href, s.modality \
                 FROM segments s LEFT JOIN segment_locations l ON l.segment = s.id WHERE s.id IN ({segments})"
            ))?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    SegmentKind::parse(&row.get::<_, String>(1)?).unwrap_or(SegmentKind::Name),
                    row.get::<_, Option<f64>>(2)?,
                    row.get::<_, Option<f64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?;
            for row in rows {
                let (id, kind, loc, loc_end, excerpt, chapter, href, modality) = row?;
                segment_meta.insert(id, (kind, loc, loc_end, excerpt, chapter, href, modality));
            }
        }

        let mut hits = Vec::with_capacity(resolved.len());
        for hit in resolved {
            let Some((path, kind, modified, size, mut info, index_state, index_detail, content_searchable)) =
                file_meta.remove(&hit.file) else { continue };
            let Some((segment_kind, loc, loc_end, stored_excerpt, chapter, href, modality)) =
                segment_meta.remove(&hit.segment_id) else { continue };
            // Quote the matched words only when they come from the segment we point at, so a PDF hit on page 5 never
            // shows page 2's words. A segment with no place and no text of its own (a screenshot's image vector) can
            // borrow them from its file's OCR text, which describes the same picture.
            let keyword_text = hit.keyword_segment.and_then(|segment| keyword_texts.get(&segment));
            let keyword_snippet = if keyword_text.is_some()
                && (hit.keyword_segment == Some(hit.segment_id) || (stored_excerpt.is_none() && loc.is_none()))
            {
                keyword_text.and_then(|matched| {
                    matched.original.as_deref()
                        .and_then(|original| text::snippet(original, terms, 12))
                        .or_else(|| matched.snippet.clone())
                })
            } else {
                None
            };
            let mut snippet = hit.keyword_segment
                .filter(|segment| *segment == hit.segment_id)
                .and_then(|_| keyword_snippet.as_deref())
                .filter(|snippet| snippet.contains('«'))
                .map(|snippet| text::excerpt(snippet, 400));
            if snippet.is_none() && stored_excerpt.is_none() && loc.is_none() {
                if let (Some(matched), Some(found)) = (keyword_text, keyword_snippet.as_deref()) {
                    if found.contains('«') && matched.kind.as_deref() != Some(SegmentKind::Name.as_str()) {
                        snippet = Some(text::excerpt(found, 400));
                    }
                }
            }
            if let Some(chapter) = chapter {
                if chapter == "pdf-region" && kind == FileKind::Pdf {
                    if let Some(crop) = href { info.insert("pdf_region".into(), crop); }
                } else {
                    if !chapter.is_empty() { info.insert("chapter".into(), chapter); }
                    if let Some(href) = href { info.insert("source_href".into(), href); }
                }
                if modality == "image" { info.insert("source_modality".into(), modality); }
            }
            let sentence = sentences.get(&hit.file).filter(|s| s.segment == hit.segment_id && !exact_phrase.contains_key(&hit.file));
            if sentence.is_some() { info.insert("matched_sentence_language".into(), "zh".into()); }
            let excerpt = sentence.map(|s| format!("«{}»", s.body)).or(snippet).or(stored_excerpt);
            let phrase_match = exact_phrase.get(&hit.file).and_then(|id| phrase_texts.remove(id)).filter(|evidence| {
                if evidence.segment_id != hit.segment_id { return true; }
                let visible = excerpt.as_deref().unwrap_or_default().replace(['«', '»'], "");
                phrase.as_ref().is_none_or(|phrase| text::matches(phrase.trim_matches('"'), &visible).is_empty())
            });
            hits.push(SearchHit {
                path,
                kind,
                score: hit.score,
                z: hit.semantic.map(|semantic| semantic.z),
                cosine: sentence.map(|s| s.cosine).or_else(|| hit.semantic.map(|s| s.cosine)),
                keyword_rank: hit.keyword_rank,
                segment: segment_kind,
                segment_id: hit.segment_id,
                loc,
                loc_end,
                excerpt,
                phrase_match,
                modified,
                size,
                info,
                index_state,
                index_detail,
                content_searchable,
                focus: hit.focus,
            });
        }
        Ok(hits)
    }

    /// Code: the stretch to point at, and the line in it to open at. A name looked up points at the stretch that
    /// defines it, when one does (not the ones that call it). Otherwise the line is the first with the query's words,
    /// when they matched in this stretch; a match by meaning alone opens at the stretch's first line.
    fn code_place(&self, file: i64, segment: i64, identifier: Option<&[String]>, query: &str, terms: &[String],
                  words_here: bool) -> Result<(i64, Option<f64>)> {
        let name = query.trim().replace("()", "");
        if let Some(identifier) = identifier {
            let mut best: Option<(i64, usize, u8)> = None;
            let mut statement = self.store.db.prepare(
                "SELECT s.id, s.loc, coalesce(fts.original, fts.body) FROM fts JOIN segments s ON s.id = fts.rowid \
                 WHERE fts MATCH ? AND s.file = ? ORDER BY s.loc LIMIT 300",
            )?;
            let mut cursor = statement.query(params![code::phrase(identifier), file])?;
            while let Some(row) = cursor.next()? {
                if best.map_or(0, |best| best.2) >= 2 {
                    break;
                }
                let Some(text) = row.get::<_, Option<String>>(2)? else { continue };
                let first = row.get::<_, Option<f64>>(1)?.unwrap_or(0.0) as usize;
                if let Some((line, strength)) = code::definition(&name, &text, first) {
                    if strength > best.map_or(0, |best| best.2) {
                        best = Some((row.get(0)?, line, strength));
                    }
                }
            }
            if let Some((segment, line, _)) = best {
                return Ok((segment, Some(line as f64)));
            }
        }
        if !(words_here || identifier.is_some()) {
            return Ok((segment, None));
        }
        let Some(text) = self.text_of_segment(segment)? else { return Ok((segment, None)) };
        let first: Option<f64> = self
            .store
            .db
            .query_row("SELECT loc FROM segments WHERE id = ?", [segment], |row| row.get(0))
            .optional()?
            .flatten();
        let words = if identifier.is_none() { terms.to_vec() } else { vec![name.to_lowercase()] };
        Ok((segment, code::first_line(&words, &text, first.unwrap_or(1.0) as usize).map(|line| line as f64)))
    }

    /// What the excerpts of the final keyword hits need, in one query: the text as written (only for segments
    /// normalization changed), the snippet SQLite cuts from the normalized text, and the segment kind.
    fn keyword_texts(&self, patterns: &[String], ids: &[i64]) -> Result<HashMap<i64, KeywordText>> {
        let mut out = HashMap::new();
        if ids.is_empty() || patterns.is_empty() {
            return Ok(out);
        }
        #[cfg(test)]
        SNIPPET_ROWS.with(|rows| rows.set(rows.get() + ids.len()));
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT s.id, fts.original, snippet(fts, 1, '«', '»', '…', 12), s.kind \
             FROM fts JOIN segments s ON s.id = fts.rowid \
             WHERE fts MATCH ? AND fts.rowid IN ({list})"
        );
        let mut statement = self.store.db.prepare(&sql)?;
        let rows = statement.query_map([patterns.join(" OR ")], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                KeywordText {
                    original: row.get(1)?,
                    snippet: row.get(2)?,
                    kind: row.get(3)?,
                },
            ))
        })?;
        for row in rows {
            let (id, text) = row?;
            out.insert(id, text);
        }
        Ok(out)
    }

    fn supplemental_keyword_texts(&self, ids: &[i64], query: &keywords::Query,
                                  out: &mut HashMap<i64, KeywordText>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut terms = query.terms.clone();
        terms.extend(query.equivalents.iter().map(|term| (*term).to_owned()));
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT s.id, coalesce(fts.original, fts.body, ''), coalesce(fts.name, ''), s.kind \
             FROM fts JOIN segments s ON s.id = fts.rowid WHERE s.id IN ({list})"
        );
        let mut statement = self.store.db.prepare(&sql)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let body: &str = row.get_ref(1)?.as_str()?;
            let name: &str = row.get_ref(2)?.as_str()?;
            if let Some(snippet) = text::lexical::snippet(body, &terms, query.literal)
                .or_else(|| text::lexical::snippet(name, &terms, query.literal))
            {
                out.insert(row.get(0)?, KeywordText { original: None, snippet: Some(snippet), kind: row.get(3)? });
            }
        }
        Ok(())
    }

    /// The text of a page, a document's passage or a screenshot's OCR, as it's written: the preview shows the part of a
    /// document that matched.
    pub fn text_of_segment(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .store
            .db
            .query_row("SELECT coalesce(original, body) FROM fts WHERE rowid = ?", [id], |row| row.get(0))
            .optional()?
            .flatten())
    }
}

/// Codes and IDs ("K7Q2LM", "TRX50") and long numbers ("4815162342": an order, a phone number) mean nothing to an
/// embedding but everything to keyword search: a query made of them weighs words double and meaning half.
pub fn is_lookup(terms: &[String]) -> bool {
    !terms.is_empty()
        && terms.iter().all(|term| {
            term.chars().any(char::is_numeric)
                && (term.chars().any(char::is_alphabetic) || text::length_chars(term) >= 4)
        })
}

/// Reward words occurring together as well as across the file. This keeps a long book
/// with unrelated mentions from tying a passage that actually discusses the whole query.
fn word_relevance(file_coverage: f64, passage_coverage: f64) -> f64 {
    0.5 * file_coverage.powf(1.5) + 0.5 * passage_coverage.powf(1.5)
}

/// How many of `hits` (best first) are strong: scoring at least `ratio` × the top hit. The rest pass the gates but
/// trail far behind, and the app folds them under "weaker matches".
pub fn strong_count(hits: &[SearchHit], ratio: f64) -> usize {
    match hits.first() {
        Some(top) if top.score > 0.0 => hits.iter().take_while(|hit| hit.score >= top.score * ratio).count(),
        _ => hits.len(),
    }
}

/// This query's meaning scores: each vector's cosine similarity minus the average of its modality (text, image and
/// audio vectors can sit at slightly different levels for the same query), in standard deviations of all of them
/// together. Within a modality that's the model's own order.
///
/// The scale (the averages and the deviation) comes from the vectors in `sets_scale` (all by default): `search` leaves
/// out the later pages of long files, which are scored on it but don't move it.
pub fn meaning(scores: &[f32], modality: &[Modality], sets_scale: Option<&[bool]>) -> Vec<f64> {
    let counts = |row: usize| sets_scale.map_or(true, |sets| sets[row]);
    let means = modality_means(scores, modality, sets_scale);
    let centered: Vec<f64> = scores
        .iter()
        .zip(modality)
        .map(|(score, modality)| f64::from(*score) - means.get(modality).copied().unwrap_or(0.0))
        .collect();
    let (mut count, mut sum) = (0.0, 0.0);
    for row in 0..centered.len() {
        if counts(row) {
            count += 1.0;
            sum += centered[row];
        }
    }
    let mean = sum / f64::max(count, 1.0);
    let mut squares = 0.0;
    for row in 0..centered.len() {
        if counts(row) {
            squares += (centered[row] - mean) * (centered[row] - mean);
        }
    }
    let deviation = (squares / f64::max(count, 1.0)).sqrt().max(0.02);
    centered.iter().map(|value| (value - mean) / deviation).collect()
}

/// `meaning` for one modality only: a picture query is matched against other pictures, so the averages and the
/// deviation are the image vectors' own. Rows of other modalities get 0; the caller never reads them.
pub fn meaning_of(scores: &[f32], modality: &[Modality], only: Modality) -> Vec<f64> {
    let mut count = 0usize;
    let mut sum = 0.0;
    for (row, score) in scores.iter().enumerate() {
        if modality[row] == only {
            count += 1;
            sum += f64::from(*score);
        }
    }
    let mean = sum / count.max(1) as f64;
    let mut squares = 0.0;
    for (row, score) in scores.iter().enumerate() {
        if modality[row] == only {
            squares += (f64::from(*score) - mean) * (f64::from(*score) - mean);
        }
    }
    let deviation = (squares / count.max(1) as f64).sqrt().max(0.02);
    scores
        .iter()
        .enumerate()
        .map(|(row, score)| {
            if modality[row] == only { (f64::from(*score) - mean) / deviation } else { 0.0 }
        })
        .collect()
}

/// The average score of each modality for this query. Small groups (< 20 vectors) take the average of all.
pub fn modality_means(scores: &[f32], modality: &[Modality], sets_scale: Option<&[bool]>) -> HashMap<Modality, f64> {
    let mut sum: BTreeMap<Modality, f64> = BTreeMap::new();
    let mut count: BTreeMap<Modality, usize> = BTreeMap::new();
    for row in 0..scores.len() {
        if sets_scale.map_or(true, |sets| sets[row]) {
            *sum.entry(modality[row]).or_insert(0.0) += f64::from(scores[row]);
            *count.entry(modality[row]).or_insert(0) += 1;
        }
    }
    let all = sum.values().sum::<f64>() / count.values().sum::<usize>().max(1) as f64;
    Modality::ALL
        .into_iter()
        .map(|modality| match count.get(&modality) {
            Some(&n) if n >= 20 => (modality, sum[&modality] / n as f64),
            _ => (modality, all),
        })
        .collect()
}

static TYPE_WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    ["file", "files", "photo", "photos", "picture", "image", "images", "screenshot", "screenshots",
     "video", "videos", "pdf", "document", "documents", "recording",
     "ছবি", "স্ক্রিনশট", "ভিডিও", "ফাইল", "পিডিএফ", "صورة", "صور", "لقطة", "شاشة", "فيديو", "ملف", "مستند"]
        .into_iter().collect()
});

static STOPWORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    ["a", "an", "the", "of", "in", "on", "at", "to", "for", "with", "and", "or", "my", "me", "that", "this",
     "these", "those", "from", "about", "where", "what", "which", "who", "when", "is", "was", "are", "were", "be",
     "it", "its", "some", "any", "find", "show",
     "এবং", "ও", "এই", "সেই", "একটি", "আমার", "থেকে", "জন্য", "সাথে", "মধ্যে", "কোথায়", "কোন", "কী", "কি", "যে",
     "في", "من", "على", "الى", "عن", "مع", "هذا", "هذه", "ذلك", "التي", "الذي", "اين", "ما"]
        .into_iter().chain(TYPE_WORDS.iter().copied()).collect()
});

fn words_of(text: &str) -> Vec<String> {
    text::normalized(text)
        .to_lowercase()
        .split(|ch: char| !text::is_word_char(ch))
        .map(String::from)
        .collect()
}

/// The content words of a query, normalized as keyword search keeps its text. Kind words ("screenshot", "video") and
/// stopwords are dropped: they describe what to look for, not what's in it. Words of two letters or more count; a
/// Bengali letter with its vowel sign ("মা") is two.
pub fn terms(text: &str) -> Vec<String> {
    collect_terms(words_of(text), false)
}

fn collect_terms(words: impl IntoIterator<Item = String>, subject: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    words.into_iter()
        .filter(|word| word.chars().count() >= 2 && (!STOPWORDS.contains(word.as_str()) || subject && TYPE_WORDS.contains(word.as_str())) && seen.insert(word.clone()))
        .collect()
}

/// An exact phrase preserves repeated and one-letter words such as "hunter x hunter".
/// Remove leading and trailing question words, but keep words inside the phrase intact.
fn phrase_pattern(text: &str) -> Option<String> {
    let words = words_of(text);
    let start = words.iter().position(|word| !STOPWORDS.contains(word.as_str()))?;
    let end = words.iter().rposition(|word| !STOPWORDS.contains(word.as_str()))? + 1;
    let phrase = &words[start..end];
    (phrase.len() >= 2).then(|| format!("\"{}\"", phrase.join(" ")))
}

/// FTS5 patterns for the query's words: quoted, and as prefixes for the last word while it's being typed and for words
/// of languages that attach endings (`text::inflects`).
pub fn patterns(terms: &[String], prefix_last: bool) -> Vec<String> {
    terms
        .iter()
        .enumerate()
        .map(|(index, term)| {
            let prefix = (prefix_last && index == terms.len() - 1) || text::inflects(term);
            format!("\"{term}\"{}", if prefix { "*" } else { "" })
        })
        .collect()
}

/// The query's words as an FTS5 OR-query.
pub fn fts_query(text: &str, prefix_last: bool) -> Option<String> {
    let words = terms(text);
    (!words.is_empty()).then(|| patterns(&words, prefix_last).join(" OR "))
}

static KIND_WORDS: LazyLock<Vec<(&'static str, FileKind)>> = LazyLock::new(|| {
    use FileKind::*;
    vec![
        ("screenshot", Screenshot), ("screenshots", Screenshot), ("photo", Image), ("photos", Image),
        ("picture", Image), ("pictures", Image), ("image", Image), ("images", Image), ("pdf", Pdf), ("pdfs", Pdf),
        ("paper", Pdf), ("papers", Pdf), ("document", Doc), ("documents", Doc), ("note", Note), ("notes", Note),
        ("video", Video), ("videos", Video), ("clip", Video), ("movie", Video), ("audio", Audio), ("song", Audio),
        ("podcast", Audio), ("voice", Audio), ("sound", Audio),
        ("স্ক্রিনশট", Screenshot), ("ছবি", Image), ("পিডিএফ", Pdf), ("নোট", Note), ("ভিডিও", Video), ("অডিও", Audio),
        ("গান", Audio), ("রেকর্ডিং", Audio),
        ("لقطة", Screenshot), ("صورة", Image), ("صور", Image), ("مستند", Doc), ("ملاحظات", Note), ("فيديو", Video),
        ("مقطع", Video), ("صوت", Audio), ("تسجيل", Audio), ("اغنية", Audio),
    ]
});

/// Kinds the query asks for ("…in a video", "screenshot of…", "ভিডিওতে"): a soft boost, not a filter. Bengali
/// attaches case endings, so a Bengali kind word also counts at the start of a longer word.
pub fn kind_hints(text: &str) -> HashSet<FileKind> {
    words_of(text)
        .into_iter()
        .filter_map(|word| {
            KIND_WORDS.iter().find(|(key, _)| *key == word).map(|(_, kind)| *kind).or_else(|| {
                KIND_WORDS
                    .iter()
                    .find(|(key, _)| text::inflects(key) && key.chars().count() >= 3 && word.starts_with(key))
                    .map(|(_, kind)| *kind)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::IndexOptions;
    use crate::vectors::VectorStorage;
    use half::f16;

    /// Rebuilds the snapshot with chosen calibration flags; production decides them while reading rows.
    fn set_sets_scale(searcher: &mut Searcher, decide: impl Fn(usize) -> bool) {
        let current = searcher.snapshot();
        let mut rows = (*current.rows).clone();
        for (row, scale) in rows.sets_scale.iter_mut().enumerate() {
            *scale = decide(row);
        }
        searcher.snapshots.store(Arc::new(IndexSnapshot {
            matrix: current.matrix.clone(),
            matrix_generation: current.matrix_generation,
            rows: Arc::new(rows),
            files: current.files.clone(),
            vector_source: current.vector_source.clone(),
            keys: current.keys,
        }));
    }

    #[test]
    fn reload_if_changed_retains_scores_and_refreshes_committed_sqlite_changes() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let insert = |path: &str| {
            let id = writer.insert(&crate::crawler::Candidate {
                path: path.into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
            }).unwrap();
            writer.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None,
                Some("passage"), Some("passage"), Some(&vec![1.0; DIMENSION])).unwrap();
            id
        };
        let old = insert("/before.txt");
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let query = vec![1.0; DIMENSION];
        // Populate the complete-score cache the way a real meaning search does.
        searcher.search("", Some(&query), None, 10, 2.0, None, false).unwrap();
        let cached = searcher.last_full_scores.clone();
        assert!(cached.is_some());
        searcher.reload_if_changed().unwrap();
        writer.db.execute("INSERT INTO file_gps VALUES (?1,30,31,1,1.0,1,'ok')", [old]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.last_full_scores, cached);
        writer.move_to(old, "/after.md").unwrap();
        writer.db.execute("UPDATE files SET state='partial', info='{\"latitude\":30,\"longitude\":31}' WHERE id=?1", [old]).unwrap();
        writer.db.execute("UPDATE segments SET vec=vec, kind=kind, loc=loc WHERE file=?1", [old]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.snapshot().files.extension[&old], "md");
        assert_eq!(searcher.last_full_scores, cached);

        let new = insert("/new.txt");
        writer.db.execute("UPDATE files SET state='done' WHERE id=?1", [old]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 2);
        assert_eq!(searcher.snapshot().files.extension[&old], "md");
        assert!(searcher.last_full_scores.is_none());

        searcher.store.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        searcher.store.delete(new).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 1);
        searcher.store.db.execute_batch("ROLLBACK").unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 2);
        searcher.store.delete(new).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 1);

        searcher.release_vectors();
        writer.set_meta("vector_source", Some("new source")).unwrap();
        searcher.reload_if_changed().unwrap();
        assert!(!searcher.vectors_loaded());
        assert_eq!(searcher.vector_source().as_deref(), Some("new source"));
    }

    #[test]
    fn semantic_search_recalibrates_only_when_the_snapshot_is_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let insert = |path: &str, kind| writer.insert(&crate::crawler::Candidate {
            path: path.into(), kind, size: 1, mtime: 1.0, inode: 0, device: 0,
        }).unwrap();
        let pdf = insert("/paper.pdf", FileKind::Pdf);
        let doc = insert("/document.txt", FileKind::Doc);
        let mut query = vec![0.0; DIMENSION];
        query[0] = 1.0;
        let mut negative = query.clone();
        negative[0] = -1.0;
        let steps = IndexOptions::default();
        writer.add_segment(pdf, SegmentKind::Page, Modality::Text, Some((steps.pdf_step + 1) as f64),
            None, None, None, Some(&query)).unwrap();
        writer.add_segment(doc, SegmentKind::Chunk, Modality::Text, Some(1.0),
            None, None, None, Some(&negative)).unwrap();
        let pages = steps.big_pdf_pages + 1;
        let set_pages = |db: &rusqlite::Connection| {
            db.execute("UPDATE files SET info=json_object('pages',?1) WHERE id=?2", params![pages as i64, pdf]).unwrap();
        };
        let plain = |s: &mut Searcher| s.search("", Some(&query), None, 10, 2.0, None, false).unwrap();
        let kinds = HashSet::from([FileKind::Pdf]);
        let scoped = |s: &mut Searcher| s.search_filtered("", Some(&query), Some(&kinds), None, 10, 2.0, None,
            false, false, &SearchEligibility::default()).unwrap();
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        assert!(plain(&mut searcher).is_empty());

        // An uncommitted page count is visible only to this connection, and the snapshot built from it
        // must not outlive the rollback.
        searcher.store.db.execute_batch("SAVEPOINT private_pages").unwrap();
        set_pages(&searcher.store.db);
        searcher.reload_if_changed().unwrap();
        assert_eq!(scoped(&mut searcher)[0].path, "/paper.pdf");
        searcher.store.db.execute_batch("ROLLBACK TO private_pages; RELEASE private_pages").unwrap();
        // The rollback itself leaves no revision delta; an explicit refresh also proves the rolled-back
        // state never survives in a snapshot.
        searcher.reload_if_changed().unwrap();
        assert!(scoped(&mut searcher).is_empty());

        // A committed page count changes the calibration population.
        set_pages(&writer.db);
        searcher.reload_if_changed().unwrap();
        assert_eq!(scoped(&mut searcher)[0].path, "/paper.pdf");

        writer.db.execute("UPDATE segments SET vec=?1 WHERE file=?2 AND kind='page'",
            params![crate::vectors::half(&negative), pdf]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert!(plain(&mut searcher).is_empty());

        writer.db.execute("UPDATE segments SET vec=?1 WHERE file=?2 AND kind='page'",
            params![crate::vectors::half(&query), pdf]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(scoped(&mut searcher)[0].path, "/paper.pdf");
        writer.db.execute("DELETE FROM files WHERE id=?1", [pdf]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert!(plain(&mut searcher).is_empty());
        assert_eq!(searcher.vector_count(), 1);
    }

    #[test]
    fn opens_existing_v5_vectors_and_installs_revision_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = rusqlite::Connection::open(dir.path().join(store::MAIN_FILE)).unwrap();
        old.execute_batch(
            "PRAGMA user_version=5;
             CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT, kind TEXT, size INTEGER, mtime REAL,
                                inode INTEGER, device INTEGER, info TEXT);
             CREATE TABLE segments(id INTEGER PRIMARY KEY, file INTEGER REFERENCES files(id) ON DELETE CASCADE,
                                   kind TEXT, modality TEXT, loc REAL, vec BLOB);
             INSERT INTO files VALUES(1,'/legacy.pdf','pdf',1,0,0,0,'{\"pages\":5}');
             INSERT INTO segments VALUES(1,1,'page','text',1,zeroblob(1536));
             INSERT INTO meta VALUES('vector_source','legacy');",
        ).unwrap();
        let opened = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        assert_eq!(store::vector_revision::read(&opened.db).unwrap(), 0);
        assert_eq!(opened.db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), store::SCHEMA_VERSION);
        let mut searcher = Searcher::new(opened, true).unwrap();
        assert_eq!(searcher.vector_count(), 1);
        assert_eq!(searcher.vector_source().as_deref(), Some("legacy"));

        old.execute("UPDATE segments SET vec=NULL WHERE id=1", []).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 0);
        let changes = searcher.store.db.total_changes();
        store::vector_revision::initialize(&searcher.store.db).unwrap();
        assert_eq!(searcher.store.db.total_changes(), changes);
        assert_eq!(store::vector_revision::read(&searcher.store.db).unwrap(), 1);
    }

    #[test]
    fn extensions_filter_before_the_candidate_and_result_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for id in 1..=1102 {
            let (path, kind) = match id {
                1101 => ("/report.PDF".to_string(), "pdf"),
                1102 => ("/report.docx".to_string(), "doc"),
                _ => (format!("/file{id}.txt"), "doc"),
            };
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,0,0,0,0,'done')", params![id,path,kind]).unwrap();
            store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES (?1,?1,'chunk','none','needle')", params![id]).unwrap();
            store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES (?1,'','needle','needle')", params![id]).unwrap();
        }
        let mut searcher = Searcher::new(store, false).unwrap();
        let kinds = HashSet::from([FileKind::Doc, FileKind::Pdf]);
        let extensions = HashSet::from(["pdf".to_string(), "docx".to_string()]);
        let hits = searcher.search_extensions("needle", None, Some(&kinds), Some(&extensions), 10, 2.0, false, false).unwrap();
        let paths: HashSet<_> = hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(paths, HashSet::from(["/report.PDF", "/report.docx"]));
        assert_eq!(searcher.search("needle", None, Some(&kinds), 10, 2.0, None, false).unwrap().len(), 10);
    }

    #[test]
    fn leading_multilingual_types_boost_matching_files_without_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for (id, path, kind) in [(1, "/cat.pdf", "pdf"), (2, "/cat.png", "image"), (3, "/screen.png", "screenshot"), (4, "/cat.mp4", "video")] {
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,0,0,0,0,'done')", params![id,path,kind]).unwrap();
            store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES (?1,?1,'chunk','none','cat')", params![id]).unwrap();
            store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES (?1,'','cat','cat')", params![id]).unwrap();
        }
        let mut searcher = Searcher::new(store, false).unwrap();
        for (query, kind) in [("照片cat", FileKind::Image), ("screenshot cat", FileKind::Screenshot), ("视频 cat", FileKind::Video), ("pdf cat", FileKind::Pdf)] {
            let hits = searcher.search(query, None, None, 10, 2.0, None, false).unwrap();
            assert_eq!(hits.len(), 4, "{query}");
            assert_eq!(hits[0].kind, kind, "{query}");
        }
    }

    #[test]
    fn phrase_evidence_keeps_its_own_location_when_semantic_segment_wins() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let mut positive = vec![0.0; DIMENSION]; positive[0] = 1.0;
        let mut negative = vec![0.0; DIMENSION]; negative[0] = -1.0;
        for (id, kind) in [(1, "note"), (2, "pdf"), (3, "doc")] {
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,0,0,0,0,'done')",
                params![id, format!("/file{id}"), kind]).unwrap();
            let semantic_text = if id == 3 { "مقدمة رسم شجرة هجوم في الأمن" } else { "مقطع دلالي مختلف" };
            store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(9.0), None,
                Some(semantic_text), Some(semantic_text), Some(&positive)).unwrap();
            if id != 3 {
                let exact_text = "هذا شرح رسم شجرة هجوم في الأمن";
                store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(2.0), None,
                    Some(exact_text), Some(exact_text), Some(&negative)).unwrap();
            }
        }
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (4,'/file4','doc',0,0,0,0,'done')", []).unwrap();
        let long_text = format!("رسم {} رسم شجرة هجوم في الأمن", "كلمات ".repeat(40));
        store.add_segment(4, SegmentKind::Chunk, Modality::Text, Some(1.0), None,
            Some("مقطع مختصر"), Some(&long_text), Some(&positive)).unwrap();
        let mut searcher = Searcher::new(store, true).unwrap();
        let hits = searcher.search("رسم شجرة", Some(&positive), None, 10, 0.5, None, false).unwrap();
        for path in ["/file1", "/file2"] {
            let hit = hits.iter().find(|hit| hit.path == path).unwrap();
            let evidence = hit.phrase_match.as_ref().unwrap();
            assert_eq!(hit.loc, Some(9.0));
            assert_ne!(hit.segment_id, evidence.segment_id);
            assert_eq!(evidence.loc, Some(2.0));
            assert!(evidence.excerpt.contains("رسم شجرة"), "{}", evidence.excerpt);
            assert!(evidence.excerpt.contains("هجوم"), "{}", evidence.excerpt);
        }
        assert!(hits.iter().find(|hit| hit.path == "/file3").unwrap().phrase_match.is_none());
        let truncated = hits.iter().find(|hit| hit.path == "/file4").unwrap();
        assert_eq!(truncated.phrase_match.as_ref().unwrap().segment_id, truncated.segment_id);
        assert!(truncated.phrase_match.as_ref().unwrap().excerpt.contains("رسم شجرة"));
        let hits = searcher.search("رسم شجرة بالرصاص", Some(&positive), None, 10, 0.5, None, false).unwrap();
        assert!(hits.iter().all(|hit| hit.phrase_match.is_none()));
    }

    #[test]
    fn keyword_ranking_rewards_shared_passages_and_repeated_title_words() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for (id, path) in [(1, "/generic.epub"), (2, "/games.epub"), (3, "/anime.png")] {
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')", params![id,path]).unwrap();
        }
        for (id, file, body) in [
            (1, 1, "rust development"), (2, 1, "game book"),
            (3, 2, "rust game development book"),
            (4, 1, "hunter is an author"), (5, 3, "watch hunter x hunter"),
        ] {
            store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES (?1,?2,'chunk','none',?3)", params![id,file,body]).unwrap();
            store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES (?1,'',?2,?2)", params![id,body]).unwrap();
        }
        let mut searcher = Searcher::new(store, false).unwrap();
        let hits = searcher.search("rust game development book", None, None, 10, 2.0, None, false).unwrap();
        assert_eq!(hits[0].path, "/games.epub");
        assert!(hits[0].score > hits[1].score);
        let hits = searcher.search("what is hunter x hunter", None, None, 10, 2.0, None, false).unwrap();
        assert_eq!(hits[0].path, "/anime.png");
        assert!(hits[0].score > hits[1].score * 2.0);
        // With a semantic query the same phrase bonus applies, while file-wide coverage
        // does not penalize the generic book's words for occurring in separate passages.
        let query = vec![0.0; DIMENSION];
        let hits = searcher.search("rust game development book", Some(&query), None, 10, 2.0, None, false).unwrap();
        assert_eq!(hits.iter().find(|hit| hit.path == "/generic.epub").unwrap().score, 2.0);
        let hits = searcher.search("what is hunter x hunter", Some(&query), None, 10, 2.0, None, false).unwrap();
        assert_eq!(hits[0].path, "/anime.png");
        assert!(hits[0].score > hits[1].score * 2.0);
    }

    #[test]
    fn excerpts_quote_written_text_and_stemmed_matches() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for (id, path) in [(1, "/diacritics.txt"), (2, "/jump.txt")] {
            store.db.execute(
                "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                params![id, path],
            ).unwrap();
        }
        store.add_segment(1, SegmentKind::Chunk, Modality::None, Some(1.0), None, None,
                          Some("إِنَّ الْمَكْتَبَةَ تُغْلَقُ"), None).unwrap();
        store.add_segment(2, SegmentKind::Chunk, Modality::None, Some(1.0), None, None,
                          Some("jump over the fence"), None).unwrap();
        let mut searcher = Searcher::new(store, false).unwrap();

        // Normalizing changed the text: the excerpt is cut from the text as written, harakat included.
        let hits = searcher.search("المكتبة", None, None, 10, 2.0, None, false).unwrap();
        let excerpt = hits.iter().find(|hit| hit.path == "/diacritics.txt").and_then(|hit| hit.excerpt.as_deref()).unwrap();
        assert!(excerpt.contains("«الْمَكْتَبَةَ»"), "{excerpt}");

        // Porter matches "jumping" to "jump": the excerpt still marks the word the index found.
        let hits = searcher.search("jumping", None, None, 10, 2.0, None, false).unwrap();
        let excerpt = hits.iter().find(|hit| hit.path == "/jump.txt").and_then(|hit| hit.excerpt.as_deref()).unwrap();
        assert!(excerpt.contains("«jump»"), "{excerpt}");
    }

    #[test]
    fn excerpts_are_cut_for_the_page_of_hits_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for id in 1..=40 {
            store.db.execute(
                "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                params![id, format!("/file{id}.txt")],
            ).unwrap();
            store.add_segment(id, SegmentKind::Chunk, Modality::None, Some(1.0), None, None,
                              Some("needle in a long enough haystack"), None).unwrap();
        }
        let mut searcher = Searcher::new(store, false).unwrap();
        SNIPPET_ROWS.with(|rows| rows.set(0));
        let hits = searcher.search("needle", None, None, 5, 2.0, None, false).unwrap();
        assert_eq!(hits.len(), 5);
        let rows = SNIPPET_ROWS.with(|rows| rows.get());
        assert!(rows <= 5, "an excerpt was cut for {rows} segments for a page of 5 hits");
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib searcher::tests::reload_bench -- --ignored --nocapture"]
    fn reload_bench() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        store.transaction(|| {
            for file in 1..=152i64 {
                store.db.execute(
                    "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                    params![file, format!("/file{file}.txt")],
                )?;
            }
            for id in 1..=28_037i64 {
                let file = (id % 152) + 1;
                let mut vector = vec![0f32; DIMENSION];
                vector[id as usize % DIMENSION] = 1.0;
                store.add_segment(file, SegmentKind::Chunk, Modality::None, Some(id as f64), None, None, None, Some(&vector))?;
            }
            Ok(())
        }).unwrap();
        let scan = |owned: bool| -> (f64, usize) {
            let mut statement = store.db.prepare("SELECT vec FROM segments WHERE vec IS NOT NULL ORDER BY id").unwrap();
            let started = Instant::now();
            let mut halves: Vec<half::f16> = Vec::with_capacity(28_037 * DIMENSION);
            let mut cursor = statement.query([]).unwrap();
            while let Some(row) = cursor.next().unwrap() {
                if owned {
                    let blob: Vec<u8> = row.get(0).unwrap();
                    halves.extend(blob.chunks_exact(2).map(|pair| half::f16::from_le_bytes([pair[0], pair[1]])));
                } else {
                    let blob = row.get_ref(0).unwrap().as_blob().unwrap();
                    halves.extend(blob.chunks_exact(2).map(|pair| half::f16::from_le_bytes([pair[0], pair[1]])));
                }
            }
            (started.elapsed().as_secs_f64() * 1000.0, halves.len())
        };
        let _ = scan(true); // warm the page cache for both
        let owned = scan(true).0;
        let borrowed = scan(false).0;
        println!("vector blobs (28,037 rows): owned {owned:.1} ms, borrowed {borrowed:.1} ms");
        assert!(borrowed < owned, "borrowed {borrowed:.1} ms, owned {owned:.1} ms");
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib searcher::tests::search_bench -- --ignored --nocapture"]
    fn search_bench() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        store.transaction(|| {
            for file in 1..=152i64 {
                store.db.execute(
                    "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                    params![file, format!("/file{file}.txt")],
                )?;
            }
            for id in 1..=28_037i64 {
                let file = (id % 152) + 1;
                let mut vector = vec![0f32; DIMENSION];
                vector[id as usize % DIMENSION] = 1.0;
                store.add_segment(file, SegmentKind::Chunk, Modality::Text, Some(id as f64), None, None,
                                  Some("needle in a long enough haystack"), Some(&vector))?;
            }
            Ok(())
        }).unwrap();

        let started = Instant::now();
        let mut searcher = Searcher::new(store, true).unwrap();
        let loaded = started.elapsed().as_secs_f64() * 1000.0;
        let query: Vec<f32> = vec![1.0 / (DIMENSION as f32).sqrt(); DIMENSION];
        let mut words = Vec::new();
        let mut meaning = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            assert_eq!(searcher.search("needle", None, None, 40, 2.0, None, false).unwrap().len(), 40);
            words.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = Instant::now();
            assert_eq!(searcher.search("needle", Some(&query), None, 40, 2.0, None, false).unwrap().len(), 40);
            meaning.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let started = Instant::now();
        searcher.reload().unwrap();
        let reload = started.elapsed().as_secs_f64() * 1000.0;

        words.sort_by(f64::total_cmp);
        meaning.sort_by(f64::total_cmp);
        let words = words[words.len() / 2];
        let meaning = meaning[meaning.len() / 2];
        println!("search 28,037 rows: words {words:.1} ms, meaning {meaning:.1} ms (+{:.1} ms)", meaning - words);
        println!("Searcher::new {loaded:.1} ms, reload {reload:.1} ms");
        assert!(meaning - words < 12.0, "vector scoring added {:.1} ms", meaning - words);
    }

    #[test]
    #[allow(deprecated)]
    fn a_page_of_hits_uses_a_bounded_number_of_statements() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        static STATEMENTS: AtomicUsize = AtomicUsize::new(0);
        // SQLite runs its own statements inside the FTS index; count the queries this code issues, not those.
        fn count(sql: &str, _elapsed: Duration) {
            if sql.starts_with("SELECT")
                && (sql.contains("FROM files") || sql.contains("FROM segments") || sql.contains("FROM fts")) {
                STATEMENTS.fetch_add(1, Ordering::Relaxed);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for id in 1..=40 {
            store.db.execute(
                "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                params![id, format!("/file{id}.txt")],
            ).unwrap();
            store.add_segment(id, SegmentKind::Chunk, Modality::None, Some(1.0), None, None,
                              Some("needle in a long enough haystack"), None).unwrap();
        }
        let mut searcher = Searcher::new(store, false).unwrap();
        searcher.store.db.profile(Some(count));
        STATEMENTS.store(0, Ordering::Relaxed);
        let hits = searcher.search("needle", None, None, 40, 2.0, None, false).unwrap();
        searcher.store.db.profile(None);
        assert_eq!(hits.len(), 40);
        let statements = STATEMENTS.load(Ordering::Relaxed);
        println!("a 40-hit page runs {statements} application statements");
        assert!(statements <= 10, "a 40-hit page ran {statements} statements");
    }

    #[test]
    fn terms_drop_kind_words_and_stopwords() {
        assert_eq!(terms("Find the screenshot of my Tokyo itinerary"), ["tokyo", "itinerary"]);
        assert_eq!(terms("invoice INV-2024-0042"), ["invoice", "inv", "2024", "0042"]);
    }

    #[test]
    fn lookups_are_codes_and_long_numbers() {
        assert!(is_lookup(&terms("K7Q2LM")));
        assert!(is_lookup(&terms("4815162342")));
        assert!(!is_lookup(&terms("meeting 42")));
        assert!(!is_lookup(&[]));
    }

    #[test]
    fn kind_hints_find_the_kind_asked_for() {
        assert_eq!(kind_hints("budget talk in a video"), HashSet::from([FileKind::Video]));
        assert!(kind_hints("budget").is_empty());
    }

    #[test]
    fn patterns_prefix_the_last_word_while_typing() {
        let words = terms("quarterly rev");
        assert_eq!(patterns(&words, true), ["\"quarterly\"", "\"rev\"*"]);
        assert_eq!(patterns(&words, false), ["\"quarterly\"", "\"rev\""]);
    }

    #[test]
    fn meaning_centers_each_modality() {
        let modality: Vec<Modality> = (0..40).map(|i| if i < 20 { Modality::Text } else { Modality::Image }).collect();
        let scores: Vec<f32> = (0..40).map(|i| if i < 20 { 0.3 + i as f32 * 0.001 } else { 0.1 + i as f32 * 0.001 }).collect();
        let z = meaning(&scores, &modality, None);
        // Each modality's top vector stands out the same, though images sit lower.
        assert!((z[19] - z[39]).abs() < 1e-4, "{} {}", z[19], z[39]);
        assert!(z[19] > z[0]);
    }

    #[test]
    fn fts_query_drops_stopwords_and_kind_words() {
        assert_eq!(fts_query("the screenshot of my payment error", false).as_deref(), Some("\"payment\" OR \"error\""));
        assert_eq!(fts_query("zebr", true).as_deref(), Some("\"zebr\"*"));
        assert_eq!(fts_query("a screenshot", false), None);
    }

    #[test]
    fn query_words_of_languages_with_endings_are_prefixes() {
        assert_eq!(fts_query("কুমির", false).as_deref(), Some("\"কুমির\"*"));
        assert_eq!(fts_query("مدرسة الأطفال", false).as_deref(), Some("\"مدرسة\"* OR \"الاطفال\"*"));
        assert_eq!(fts_query("মা", false).as_deref(), Some("\"মা\"*")); // a letter and its vowel sign: two, so it counts
        assert_eq!(fts_query("payment error", false).as_deref(), Some("\"payment\" OR \"error\""));
        assert_eq!(kind_hints("জেব্রার ভিডিওতে"), HashSet::from([FileKind::Video]));
        assert_eq!(kind_hints("صورة حمار وحشي"), HashSet::from([FileKind::Image]));
    }

    #[test]
    fn codes_and_long_numbers_are_lookups() {
        let lookup = |list: &[&str]| is_lookup(&list.iter().map(|term| term.to_string()).collect::<Vec<_>>());
        assert!(lookup(&["k7q2lm"]));
        assert!(lookup(&["trx50"]));
        assert!(lookup(&["4815162342"]));
        assert!(lookup(&["2041"]));
        assert!(!lookup(&["417"])); // too short to be an ID
        assert!(!lookup(&["inv", "2041"])); // a word in it
        assert!(!lookup(&[]));
    }

    #[test]
    fn weaker_matches_fold_below_half_the_top_score() {
        let hit = |score: f64| SearchHit {
            path: format!("/{score}"),
            kind: FileKind::Image,
            score,
            z: None,
            cosine: None,
            keyword_rank: None,
            segment: SegmentKind::Image,
            segment_id: 1,
            loc: None,
            loc_end: None,
            excerpt: None,
            phrase_match: None,
            modified: 0.0,
            size: 0,
            index_state: "done".into(),
            index_detail: None,
            content_searchable: true,
            info: Info::new(),
            focus: None,
        };
        assert_eq!(strong_count(&[hit(6.0), hit(4.1), hit(3.0), hit(2.9), hit(0.7)], 0.5), 3);
        assert_eq!(strong_count(&[hit(0.71)], 0.5), 1);
        assert_eq!(strong_count(&[], 0.5), 0);
    }

    #[test]
    fn meaning_of_picture_vectors_uses_their_own_scale() {
        // Text scores are far above the pictures' for this query; a picture query must not be shifted by them.
        let modality = [vec![Modality::Text; 50], vec![Modality::Image; 40]].concat();
        let mut scores = vec![0.30f32; 50];
        scores.extend((0..40).map(|index| 0.70 + index as f32 * 0.005));
        let z = meaning_of(&scores, &modality, Modality::Image);
        assert_eq!(z[..50], [0.0; 50][..]);
        // The 40 image scores rise by 0.005 each; the highest stands out by the spread's own scale.
        assert!(z[89] > 1.6, "{}", z[89]);
        assert!(z[50] < z[89]);
        let all = meaning(&scores, &modality, None);
        assert!((z[89] - all[89]).abs() > 0.5, "the text vectors must not set a picture query's scale");
    }

    #[test]
    fn meaning_takes_out_each_modalitys_level_on_one_scale() {
        // Text scores sit higher than image scores here: that level comes out. The spread is shared, so a modality
        // whose scores are bunched up doesn't get its best ones inflated: 0.01 above average beats 0.002 above, 5:1.
        let text: Vec<f32> = (0..30).map(|i| 0.70 + (i % 3) as f32 * 0.01).collect();
        let image: Vec<f32> = (0..30).map(|i| 0.55 + (i % 3) as f32 * 0.002).collect();
        let scores = [text, image].concat();
        let modality = [vec![Modality::Text; 30], vec![Modality::Image; 30]].concat();
        let z = meaning(&scores, &modality, None);
        assert!(z[1].abs() < 1e-4 && z[31].abs() < 1e-4); // 0.71 and 0.552: each at its modality's average
        assert!((z[2] / z[32] - 5.0).abs() < 0.01);
        let means = modality_means(&scores, &modality, None);
        assert!((means[&Modality::Text] - 0.71).abs() < 0.001 && (means[&Modality::Image] - 0.552).abs() < 0.001);
        assert!((means[&Modality::Audio] - 0.631).abs() < 0.001); // no audio vectors: the average of all
    }

    #[test]
    fn later_pages_are_scored_without_moving_the_scale() {
        // A long book's later pages, far from the query, would pull the text average down and lift all text.
        let scores: Vec<f32> = (0..30)
            .map(|i| 0.70 + (i % 3) as f32 * 0.01)
            .chain((0..30).map(|i| 0.55 + (i % 3) as f32 * 0.002))
            .collect();
        let modality = [vec![Modality::Text; 30], vec![Modality::Image; 30]].concat();
        let mut book: Vec<f32> = (0..400).map(|i| 0.60 + (i % 5) as f32 * 0.004).collect();
        book.push(0.80); // one page that matches
        let z = meaning(&scores, &modality, None);
        let sets_scale = [vec![true; 60], vec![false; 401]].concat();
        let with_book = meaning(
            &[scores, book.clone()].concat(),
            &[modality, vec![Modality::Text; book.len()]].concat(),
            Some(&sets_scale),
        );
        for row in 0..60 {
            assert!((z[row] - with_book[row]).abs() < 1e-9);
        }
        // The matching page stands out on the same scale.
        assert!(*with_book.last().unwrap() > z.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    }

    #[test]
    fn filtered_scoring_preserves_global_calibration_and_visual_scale() {
        let rows = 240;
        let mut matrix = VectorStorage::new(rows);
        for row in 0..rows {
            for column in 0..DIMENSION {
                matrix.halves.push(f16::from_f32(((row * 31 + column * 17) % 200) as f32 / 200.0));
            }
        }
        let query: Vec<f32> = (0..DIMENSION).map(|i| (i % 13) as f32 / 13.0).collect();
        let modality: Vec<_> = (0..rows).map(|i| match i % 3 { 0 => Modality::Text, 1 => Modality::Image, _ => Modality::Audio }).collect();
        // Most long-file segments are outside the requested file set, but
        // every first-pass segment still contributes to global calibration.
        let scale: Vec<_> = (0..rows).map(|i| i < 60).collect();
        let eligible: Vec<_> = (0..rows).map(|i| i % 11 == 0).collect();
        let keep: Vec<_> = (0..rows).map(|i| scale[i] || eligible[i]).collect();
        let all = matrix.score(&query);
        let selected = matrix.score_selected(&query, &keep);
        let baseline = meaning(&all, &modality, Some(&scale));
        let actual = meaning(&selected, &modality, Some(&scale));
        for row in 0..rows {
            if eligible[row] { assert_eq!(actual[row].to_bits(), baseline[row].to_bits()); }
        }

        let images: Vec<_> = modality.iter().map(|m| *m == Modality::Image).collect();
        let selected = matrix.score_selected(&query, &images);
        assert_eq!(meaning_of(&all, &modality, Modality::Image), meaning_of(&selected, &modality, Modality::Image));
    }

    #[test]
    fn filtered_search_keeps_unfiltered_scores_and_segments() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for file in 1..=40i64 {
            let kind = if file % 2 == 0 { "pdf" } else { "doc" };
            let ext = if file % 2 == 0 { "pdf" } else { "txt" };
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,0,0,0,0,'done')",
                params![file, format!("/fixture{file}.{ext}"), kind]).unwrap();
            for part in 0..3i64 {
                let id = (file - 1) * 3 + part + 1;
                let vector: Vec<f32> = (0..DIMENSION).map(|i| (((id as usize * 31 + i * 17) % 200) as f32 / 200.0) - 0.5).collect();
                let modality = match part { 0 => "text", 1 => "image", _ => "audio" };
                store.db.execute("INSERT INTO segments(id,file,kind,modality,loc,vec) VALUES (?1,?2,'chunk',?3,?4,?5)",
                    params![id, file, modality, part, crate::vectors::half(&vector)]).unwrap();
            }
        }
        let mut searcher = Searcher::new(store, true).unwrap();
        // Keep 30 scale-setting vectors; the rest represent later pages.
        set_sets_scale(&mut searcher, |row| row < 30);
        let query: Vec<f32> = (0..DIMENSION).map(|i| (i % 13) as f32 / 13.0).collect();
        let base = searcher.search_scoped("", Some(&query), None, 100, -100.0, None, false, None, None, None).unwrap();
        let kinds = HashSet::from([FileKind::Pdf]);
        let ext = HashSet::from(["pdf".to_string()]);
        let ids = HashSet::from([2, 6, 8, 10, 16, 20, 24, 30, 34, 40]);
        assert!(searcher.last_full_scores.is_some());
        // Exercise the selective path, not the complete-score cache.
        searcher.last_full_scores = None;
        let filtered = searcher.search_scoped("", Some(&query), Some(&kinds), 100, -100.0, None, false, None, Some(&ext), Some(&ids)).unwrap();
        assert!(searcher.last_full_scores.is_none(), "partial scores must not be cached as complete");
        assert_eq!(filtered.len(), ids.len());
        let expected: Vec<_> = base.iter().filter(|hit| {
            let id: i64 = hit.path.trim_start_matches("/fixture").trim_end_matches(".pdf").parse().unwrap_or(0);
            ids.contains(&id)
        }).collect();
        assert_eq!(filtered.len(), expected.len());
        for (got, want) in filtered.iter().zip(expected) {
            assert_eq!((&got.path, got.segment_id, got.z, got.cosine, got.score), (&want.path, want.segment_id, want.z, want.cosine, want.score));
        }
        // Repeating the query after an unrestricted search reuses complete
        // scores for both restricted and image-only searches.
        searcher.search_scoped("", Some(&query), None, 100, -100.0, None, false, None, None, None).unwrap();
        let cached = searcher.last_full_scores.as_ref().unwrap().2.clone();
        let again = searcher.search_scoped("", Some(&query), Some(&kinds), 100, -100.0, None, false, None, Some(&ext), Some(&ids)).unwrap();
        assert_eq!(filtered.iter().map(|hit| (&hit.path, hit.segment_id, hit.z, hit.score)).collect::<Vec<_>>(),
                   again.iter().map(|hit| (&hit.path, hit.segment_id, hit.z, hit.score)).collect::<Vec<_>>());
        searcher.search_scoped("", Some(&query), None, 100, -100.0, None, false, Some(Modality::Image), None, None).unwrap();
        assert_eq!(cached, searcher.last_full_scores.as_ref().unwrap().2);
        let mut changed = query.clone();
        changed[0] += 0.1;
        searcher.search_scoped("", Some(&changed), None, 100, -100.0, None, false, None, None, None).unwrap();
        assert_eq!(searcher.last_full_scores.as_ref().unwrap().1, changed);
        searcher.reload().unwrap();
        assert!(searcher.last_full_scores.is_none());
    }

    #[test]
    fn warm_search_reads_no_revision_and_reloads_no_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let file = store.insert(&crate::crawler::Candidate {
            path: "/one.txt".into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
        }).unwrap();
        store.add_segment(file, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
            Some(&vec![1.0; DIMENSION])).unwrap();
        let mut searcher = Searcher::new(store, true).unwrap();
        let before = searcher.snapshot();
        let reads = snapshot::REVISION_READS.with(|reads| reads.get());
        let query = vec![1.0; DIMENSION];
        let hits = searcher.search("", Some(&query), None, 10, -100.0, None, false).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            snapshot::REVISION_READS.with(|reads| reads.get()), reads,
            "a warm search must not read a revision"
        );
        assert!(Arc::ptr_eq(&before, &searcher.snapshot()), "a warm search must not rebuild");
    }

    #[test]
    fn atomic_swap_keeps_an_in_flight_snapshot_usable() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let insert = |path: &str, vector: Vec<f32>| {
            let id = writer.insert(&crate::crawler::Candidate {
                path: path.into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
            }).unwrap();
            writer.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
                Some(&vector)).unwrap();
            id
        };
        insert("/old.txt", vec![1.0; DIMENSION]);
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let in_flight = searcher.snapshot();
        let mut other = vec![0.0; DIMENSION];
        other[1] = 1.0;
        insert("/new.txt", other);

        searcher.reload_if_changed().unwrap();
        let current = searcher.snapshot();
        assert!(!Arc::ptr_eq(&in_flight, &current), "a committed insert swaps the snapshot");
        assert_eq!(in_flight.rows.len(), 1);
        assert_eq!(current.rows.len(), 2);

        // The search that had already taken the old Arc keeps scoring the old matrix while the
        // handle points at the new one.
        let query = vec![1.0; DIMENSION];
        let old_hits = searcher
            .search_in_snapshot(&in_flight, "", Some(&query), None, 10, -100.0, None, false, None, None, None)
            .unwrap();
        assert_eq!(old_hits.iter().map(|hit| hit.path.as_str()).collect::<Vec<_>>(), ["/old.txt"]);
        let new_hits = searcher.search("", Some(&query), None, 10, -100.0, None, false).unwrap();
        assert_eq!(new_hits.len(), 2);
        assert!(Arc::ptr_eq(&current, &searcher.snapshot()));
    }

    fn assert_same_snapshot(left: &IndexSnapshot, right: &IndexSnapshot) {
        assert_eq!(left.rows.file, right.rows.file);
        assert_eq!(left.rows.segment, right.rows.segment);
        assert_eq!(left.rows.modality, right.rows.modality);
        assert_eq!(left.rows.sets_scale, right.rows.sets_scale);
        assert_eq!(left.files.kind, right.files.kind);
        assert_eq!(left.files.extension, right.files.extension);
        assert_eq!(left.vector_source, right.vector_source);
        match (&left.matrix, &right.matrix) {
            (Some(left), Some(right)) => {
                assert_eq!(left.halves, right.halves);
                assert_eq!(left.rows, right.rows);
            }
            _ => panic!("both snapshots must carry a matrix"),
        }
    }

    #[test]
    fn append_delta_matches_a_fresh_full_rebuild_across_random_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };
        let mut paths: Vec<String> = Vec::new();
        let mut pure_inserts = 0;
        for round in 0..80 {
            let roll = next() % 10;
            if roll < 6 || paths.is_empty() {
                let path = format!("/random-{round}.txt");
                let id = store.insert(&crate::crawler::Candidate {
                    path: path.clone(), kind: FileKind::Doc, size: 1, mtime: round as f64,
                    inode: 0, device: 0,
                }).unwrap();
                for part in 0..=next() % 2 {
                    let mut vector = vec![0.0f32; DIMENSION];
                    vector[(next() as usize) % DIMENSION] = 1.0;
                    store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(part as f64 + 1.0),
                        None, None, None, Some(&vector)).unwrap();
                }
                paths.push(path);
                let appends = snapshot::APPEND_BUILDS.with(|builds| builds.get());
                searcher.reload_if_changed().unwrap();
                assert_eq!(
                    snapshot::APPEND_BUILDS.with(|builds| builds.get()), appends + 1,
                    "a committed insert must take the append path"
                );
                pure_inserts += 1;
            } else if roll < 8 {
                let path = paths[(next() as usize) % paths.len()].clone();
                let moved = format!("{path}.moved");
                store.db.execute("UPDATE files SET path=?1, mtime=mtime+1 WHERE path=?2", params![moved, path]).unwrap();
                *paths.iter_mut().find(|candidate| **candidate == path).unwrap() = moved;
                searcher.reload_if_changed().unwrap();
            } else if roll < 9 {
                let mut vector = vec![0.0f32; DIMENSION];
                vector[(next() as usize) % DIMENSION] = 1.0;
                store.db.execute(
                    "UPDATE segments SET vec=?1 WHERE id=(SELECT id FROM segments ORDER BY id LIMIT 1 OFFSET ?2)",
                    params![crate::vectors::half(&vector), (next() % 5) as i64],
                ).unwrap();
                searcher.reload_if_changed().unwrap();
            } else if roll < 10 && paths.len() > 2 {
                let path = paths.remove((next() as usize) % paths.len());
                store.db.execute("DELETE FROM files WHERE path=?1", [path]).unwrap();
                searcher.reload_if_changed().unwrap();
            } else {
                let source = format!("source-{round}");
                store.set_meta("vector_source", Some(&source)).unwrap();
                searcher.reload_if_changed().unwrap();
            }
            let fresh = snapshot::rebuild(&searcher.store, searcher.connection, None, true, true).unwrap();
            assert_same_snapshot(&searcher.snapshot(), &fresh);
        }
        assert!(pure_inserts > 0);
        assert!(!paths.is_empty());
    }

    #[test]
    fn delete_update_and_source_change_force_a_full_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let insert = |path: &str| {
            let id = store.insert(&crate::crawler::Candidate {
                path: path.into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
            }).unwrap();
            store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
                Some(&vec![1.0; DIMENSION])).unwrap();
            id
        };
        let first = insert("/first.txt");
        insert("/second.txt");
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let appends = || snapshot::APPEND_BUILDS.with(|builds| builds.get());

        let before = appends();
        store.db.execute("DELETE FROM files WHERE id=?1", [first]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 1);
        assert_eq!(appends(), before, "a delete must not take the append path");

        let before = appends();
        insert("/third.txt");
        searcher.reload_if_changed().unwrap();
        assert_eq!(searcher.vector_count(), 2);
        assert_eq!(appends(), before + 1, "an insert after a delete is a clean append");

        let before = appends();
        let mut other = vec![0.0f32; DIMENSION];
        other[1] = 1.0;
        store.db.execute("UPDATE segments SET vec=?1 WHERE id=(SELECT MIN(id) FROM segments)", [crate::vectors::half(&other)]).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(appends(), before, "a vector update must not take the append path");

        let before = appends();
        store.set_meta("vector_source", Some("another model")).unwrap();
        searcher.reload_if_changed().unwrap();
        assert_eq!(appends(), before, "a source change must not take the append path");
        assert_eq!(searcher.vector_source().as_deref(), Some("another model"));
    }

    #[test]
    fn forced_reload_is_synchronous_and_rereads_after_release() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let mut searcher = Searcher::new(store, false).unwrap();
        assert!(!searcher.vectors_loaded());
        writer.insert(&crate::crawler::Candidate {
            path: "/late.txt".into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
        }).and_then(|id| writer.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
            Some(&vec![1.0; DIMENSION]))).unwrap();
        searcher.reload().unwrap();
        assert!(searcher.vectors_loaded());
        assert_eq!(searcher.vector_count(), 1);
        assert!(searcher.snapshot().files.extension.values().any(|extension| extension == "txt"));

        searcher.release_vectors();
        assert!(!searcher.vectors_loaded());
        searcher.reload().unwrap();
        assert!(searcher.vectors_loaded());
        assert_eq!(searcher.vector_count(), 1);
    }

    #[test]
    fn old_matrix_is_released_after_swap() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let insert = |path: &str| {
            let id = store.insert(&crate::crawler::Candidate {
                path: path.into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
            }).unwrap();
            store.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
                Some(&vec![1.0; DIMENSION])).unwrap();
        };
        insert("/one.txt");
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let old = searcher.snapshot();
        let matrix = old.matrix.clone().unwrap();
        drop(old);
        insert("/two.txt");
        searcher.reload_if_changed().unwrap();
        let current = searcher.snapshot().matrix.clone().unwrap();
        assert!(!Arc::ptr_eq(&matrix, &current));
        assert_eq!(Arc::strong_count(&matrix), 1, "the swap must not keep the old matrix alive");
    }

    #[test]
    fn coalescer_collapses_a_burst_of_commits() {
        let start = std::time::Instant::now();
        let initial = SnapshotKeys::default();
        let mut coalescer = snapshot::Coalescer::new(
            std::time::Duration::from_secs(1),
            std::time::Duration::from_millis(200),
            initial,
        );
        let mut built = 0;
        for step in 0..50 {
            let keys = SnapshotKeys { store: step + 1, vectors: step + 1, appends: step + 1, ..initial };
            let ready = coalescer.observe(keys, start + std::time::Duration::from_millis((step as u64) * 2));
            if ready {
                built += 1;
                coalescer.built(keys);
            }
        }
        assert_eq!(built, 0, "nothing is built inside the coalescing window");
        let ready = coalescer.observe(
            SnapshotKeys { store: 99, vectors: 99, appends: 99, ..initial },
            start + std::time::Duration::from_millis(250),
        );
        assert!(ready);
        built += 1;
        coalescer.built(SnapshotKeys { store: 50, vectors: 50, appends: 50, ..initial });
        assert_eq!(built, 1, "fifty commits inside the window produced one rebuild");
        assert!(!coalescer.observe(
            SnapshotKeys { store: 50, vectors: 50, appends: 50, ..initial },
            start + std::time::Duration::from_secs(2),
        ));
    }

    #[test]
    fn background_refresher_makes_new_files_visible() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let reader = Store::open_read_only(dir.path(), store::MAIN_FILE).unwrap();
        let searcher = Searcher::new(reader, false).unwrap();
        assert_eq!(searcher.snapshot().files.extension.len(), 0);
        let refresher = SnapshotRefresher::spawn_with(
            dir.path().to_path_buf(),
            store::MAIN_FILE,
            searcher.snapshot_handle(),
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(10),
        );
        let add = |path: &str| {
            let id = writer.insert(&crate::crawler::Candidate {
                path: path.into(), kind: FileKind::Doc, size: 1, mtime: 1.0, inode: 0, device: 0,
            }).unwrap();
            writer.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None, None,
                Some(&vec![1.0; DIMENSION])).unwrap();
        };
        add("/first.txt");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while searcher.snapshot().files.extension.len() < 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(searcher.snapshot().files.extension.len(), 1, "a new file must appear within the interval");
        add("/second.txt");
        while searcher.snapshot().files.extension.len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(searcher.snapshot().files.extension.len(), 2);
        assert!(refresher.rebuilds() >= 1);
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib searcher::tests::search_while_indexing_bench -- --ignored --nocapture"]
    fn search_while_indexing_bench() {
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        writer.transaction(|| {
            for file in 1..=152i64 {
                writer.db.execute(
                    "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'doc',0,0,0,0,'done')",
                    params![file, format!("/file{file}.txt")],
                )?;
            }
            for id in 1..=28_037i64 {
                let file = (id % 152) + 1;
                let mut vector = vec![0.0f32; DIMENSION];
                vector[(id as usize) % DIMENSION] = 1.0;
                writer.add_segment(file, SegmentKind::Chunk, Modality::Text, Some(id as f64), None, None,
                    Some("needle in a long enough haystack"), Some(&vector))?;
            }
            Ok(())
        }).unwrap();
        let mut searcher = Searcher::new(Store::open(dir.path(), store::MAIN_FILE).unwrap(), true).unwrap();
        let refresher = SnapshotRefresher::spawn_with(
            dir.path().to_path_buf(), store::MAIN_FILE, searcher.snapshot_handle(),
            std::time::Duration::from_millis(100), std::time::Duration::from_millis(50),
        );
        let query: Vec<f32> = vec![1.0 / (DIMENSION as f32).sqrt(); DIMENSION];
        let mut times = Vec::new();
        for round in 0..40 {
            let id = writer.insert(&crate::crawler::Candidate {
                path: format!("/indexing-{round}.txt"), kind: FileKind::Doc, size: 1, mtime: round as f64,
                inode: 0, device: 0,
            }).unwrap();
            writer.add_segment(id, SegmentKind::Chunk, Modality::Text, Some(1.0), None, None,
                Some("needle in a long enough haystack"), Some(&vec![1.0; DIMENSION])).unwrap();
            let started = Instant::now();
            searcher.search("needle", Some(&query), None, 40, 2.0, None, false).unwrap();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let p95 = times[(times.len() * 95 / 100).min(times.len() - 1)];
        println!("28k vectors while indexing: p50 {:.2} ms, p95 {:.2} ms, rebuilds {}",
            times[times.len() / 2], p95, refresher.rebuilds());
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib searcher::tests::repeated_filter_bench -- --ignored --nocapture"]
    fn repeated_filter_bench() {
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        store.db.execute_batch("BEGIN").unwrap();
        for file in 1..=200i64 {
            let (kind, ext) = if file % 2 == 0 { ("pdf", "pdf") } else { ("doc", "txt") };
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,0,0,0,0,'done')",
                params![file, format!("/fixture{file}.{ext}"), kind]).unwrap();
            for part in 0..100i64 {
                let id = (file - 1) * 100 + part + 1;
                let vector: Vec<f32> = (0..DIMENSION).map(|i| (((id as usize * 31 + i * 17) % 200) as f32 / 200.0) - 0.5).collect();
                store.db.execute("INSERT INTO segments(id,file,kind,modality,loc,vec) VALUES (?1,?2,'chunk','text',?3,?4)",
                    params![id, file, part, crate::vectors::half(&vector)]).unwrap();
            }
        }
        store.db.execute_batch("COMMIT").unwrap();
        let mut searcher = Searcher::new(store, true).unwrap();
        // All rows calibrate: only the complete-score cache can avoid a scan.
        set_sets_scale(&mut searcher, |_| true);
        let query: Vec<f32> = (0..DIMENSION).map(|i| (i % 13) as f32 / 13.0).collect();
        let kinds = HashSet::from([FileKind::Pdf]);
        let ids: HashSet<i64> = (1..=200).filter(|id| id % 10 == 0).collect();
        let prior_ids: HashSet<i64> = (1..=200).filter(|id| id % 10 == 2).collect();
        let mut misses = Vec::new();
        let mut hits = Vec::new();
        for _ in 0..12 {
            searcher.last_full_scores = None;
            let start = Instant::now();
            let first = searcher.search_scoped("", Some(&query), Some(&kinds), 10, -100.0, None, false, None, None, Some(&ids)).unwrap();
            misses.push(start.elapsed().as_secs_f64() * 1000.0);
            // The immediately preceding request has a different file filter.
            searcher.search_scoped("", Some(&query), Some(&kinds), 10, -100.0, None, false, None, None, Some(&prior_ids)).unwrap();
            let start = Instant::now();
            let repeated = searcher.search_scoped("", Some(&query), Some(&kinds), 10, -100.0, None, false, None, None, Some(&ids)).unwrap();
            hits.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(first.iter().map(|x| (&x.path, x.score, x.segment_id)).collect::<Vec<_>>(),
                       repeated.iter().map(|x| (&x.path, x.score, x.segment_id)).collect::<Vec<_>>());
        }
        misses.sort_by(f64::total_cmp);
        hits.sort_by(f64::total_cmp);
        println!("20k vectors / 200 files / 10% eligible, full search p50: fresh={:.3} ms repeated={:.3} ms",
                 misses[misses.len()/2], hits[hits.len()/2]);
    }
}
