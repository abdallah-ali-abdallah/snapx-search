//! Eligibility is decided before candidate caps. Cached snapshots are invalidated by SQLite writers and reloads.
use super::*;
use crate::{protocol::SearchScope, search_filters::FilterSpec};
use std::sync::Arc;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct SearchEligibility {
    /// None is an unconfigured standalone host; Some(empty) deliberately searches nothing.
    pub scope: Option<SearchScope>,
    pub filters: FilterSpec,
}
#[derive(Default)]
pub(super) struct EligibilityCache {
    version: SnapshotKeys,
    entries: std::collections::VecDeque<(String, Arc<HashSet<i64>>)>,
    extensions: std::collections::VecDeque<(String, Vec<String>)>,
}
impl Searcher {
    fn eligible_files(
        &mut self,
        eligibility: &SearchEligibility,
        cache: bool,
    ) -> Result<Option<Arc<HashSet<i64>>>> {
        if !cache {
            self.eligibility.entries.clear();
            self.eligibility.extensions.clear();
        }
        let filters = eligibility.filters.validate().map_err(anyhow::Error::msg)?;
        // The snapshot's maps and this query walk the same committed state once the refresher has
        // swapped. A same-connection writer is caught by `refresh_if_dirty` at the public entry.
        let version = self.snapshots.load().keys;
        if version != self.eligibility.version || !cache {
            self.eligibility.entries.clear();
            self.eligibility.extensions.clear();
            self.eligibility.version = version;
        }
        if eligibility.scope.is_none() && !eligibility.filters.has_constraints() {
            if !cache {
                self.eligibility.version = SnapshotKeys { store: i64::MIN, ..version };
            }
            return Ok(None);
        }
        let key = serde_json::to_string(&(&eligibility.scope, &filters))?;
        if let Some((_, ids)) = self
            .eligibility
            .entries
            .iter()
            .find(|(k, _)| cache && k == &key)
        {
            return Ok(Some(ids.clone()));
        }
        let mut sql = String::from("SELECT id,path,size,mtime FROM files WHERE 1=1");
        let mut params = Vec::<rusqlite::types::Value>::new();
        for (column, op, value) in [
            ("size", ">=", filters.min_bytes.map(Into::into)),
            ("size", "<=", filters.max_bytes.map(Into::into)),
            ("mtime", ">=", filters.modified_from.map(Into::into)),
            ("mtime", "<", filters.modified_before.map(Into::into)),
        ] {
            if let Some(value) = value {
                sql.push_str(&format!(" AND {column} {op} ?"));
                params.push(value);
            }
        }
        let mut statement = self.store.db.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, f64>(3)?,
            ))
        })?;
        let mut ids = HashSet::new();
        for row in rows {
            let (id, path, size, mtime) = row?;
            if !filters.matches(&path, size, mtime) {
                continue;
            }
            if let Some(scope) = &eligibility.scope {
                if !crate::folders::is_searched(&path, &scope.roots, &scope.skipped) {
                    continue;
                }
                let ext = crate::rules::extension(std::path::Path::new(&path));
                if scope.types.iter().any(|t| t.eq_ignore_ascii_case(&ext)) {
                    continue;
                }
            }
            ids.insert(id);
        }
        let ids = Arc::new(ids);
        if !cache {
            self.eligibility.version = SnapshotKeys { store: i64::MIN, ..version };
            return Ok(Some(ids));
        }
        if self.eligibility.entries.len() >= 8 {
            self.eligibility.entries.pop_front();
        }
        self.eligibility.entries.push_back((key, ids.clone()));
        Ok(Some(ids))
    }
    /// Same score distribution as unrestricted search. Only candidate eligibility changes.
    #[allow(clippy::too_many_arguments)]
    pub fn search_filtered<'a>(
        &mut self,
        text: impl Into<SearchText<'a>>,
        vector: Option<&[f32]>,
        kinds: Option<&HashSet<FileKind>>,
        extensions: Option<&HashSet<String>>,
        limit: usize,
        z_gate: f64,
        word_weight: Option<f64>,
        prefix_last: bool,
        visual: bool,
        eligibility: &SearchEligibility,
    ) -> Result<Vec<SearchHit>> {
        if eligibility.scope.is_none()
            && !eligibility.filters.has_constraints()
            && kinds.is_none()
            && extensions.is_none()
        {
            eligibility.filters.validate().map_err(anyhow::Error::msg)?;
            return self.search_scoped(
                text,
                vector,
                kinds,
                limit,
                z_gate,
                word_weight,
                prefix_last,
                visual.then_some(Modality::Image),
                extensions,
                None,
            );
        }
        self.refresh_if_dirty()?;
        if vector.is_some() { self.load_vectors()?; }
        let snapshot = self.snapshots.load();
        self.with_read_snapshot(|searcher, own| {
            let ids = searcher.eligible_files(eligibility, own)?;
            searcher.search_in_snapshot(
                &snapshot,
                text,
                vector,
                kinds,
                limit,
                z_gate,
                word_weight,
                prefix_last,
                visual.then_some(Modality::Image),
                extensions,
                ids.as_deref(),
            )
        })
    }
    /// File-level metadata only. No vectors, full-text queries, live stat calls or invented passages.
    pub fn browse_metadata(
        &mut self,
        kinds: Option<&HashSet<FileKind>>,
        extensions: Option<&HashSet<String>>,
        limit: usize,
        eligibility: &SearchEligibility,
    ) -> Result<(Vec<SearchHit>, bool)> {
        self.refresh_if_dirty()?;
        let own_transaction = self.store.db.is_autocommit();
        if own_transaction {
            self.store.db.execute_batch("BEGIN DEFERRED")?;
        }
        let result = (|| {
            let ids = self.eligible_files(eligibility, own_transaction)?;
            let mut statement=self.store.db.prepare("SELECT id,path,kind,mtime,size,info,state,detail FROM files ORDER BY mtime DESC,path,id")?;
            let mut cursor = statement.query([])?;
            let mut hits = Vec::with_capacity(limit.min(1000));
            let mut selected = Vec::new();
            let mut more_available = false;
            while let Some(row) = cursor.next()? {
                let id: i64 = row.get(0)?;
                if ids.as_ref().is_some_and(|ids| !ids.contains(&id)) {
                    continue;
                }
                let Some(kind) = FileKind::parse(&row.get::<_, String>(2)?) else {
                    continue;
                };
                if kinds.is_some_and(|kinds| !kinds.contains(&kind)) {
                    continue;
                }
                let path: String = row.get(1)?;
                if extensions.is_some_and(|exts| {
                    !exts.contains(&crate::rules::extension(std::path::Path::new(&path)))
                }) {
                    continue;
                }
                if hits.len() >= limit {
                    more_available = true;
                    break;
                }
                selected.push(id);
                hits.push(SearchHit {
                    path,
                    kind,
                    score: 0.,
                    z: None,
                    cosine: None,
                    keyword_rank: None,
                    segment: SegmentKind::Name,
                    segment_id: 0,
                    loc: None,
                    loc_end: None,
                    excerpt: None,
                    phrase_match: None,
                    modified: row.get(3)?,
                    size: row.get(4)?,
                    info: row
                        .get::<_, Option<String>>(5)?
                        .and_then(|s| store::parse_info(&s))
                        .unwrap_or_default(),
                    index_state: row.get(6)?,
                    index_detail: row.get(7)?,
                    content_searchable: false,
                    focus: None,
                });
            }
            drop(cursor);
            drop(statement);
            // Coverage belongs to the indexed file, independently of the browse operation.
            // Resolve only the returned page; this is an existence lookup, never a full-text search.
            if !selected.is_empty() {
                let ids = selected
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                let sql=format!("SELECT f.id FROM files f WHERE f.id IN ({ids}) AND EXISTS(                    SELECT 1 FROM segments content WHERE content.file=f.id AND content.kind!='name'                     AND (content.vec IS NOT NULL OR EXISTS(SELECT 1 FROM fts WHERE fts.rowid=content.id)))");
                let mut statement = self.store.db.prepare(&sql)?;
                let searchable: HashSet<i64> = statement
                    .query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                for (hit, id) in hits.iter_mut().zip(selected) {
                    hit.content_searchable = searchable.contains(&id);
                }
            }
            Ok((hits, more_available))
        })();
        if own_transaction {
            self.store
                .db
                .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        }
        result
    }

    /// GPS matches are file-level results. Spatial bounds are only a prefilter:
    /// the place's geometry, file eligibility and current file identity all
    /// have to match before pagination is applied.
    pub fn search_places(
        &mut self,
        places: &[crate::place_search::Place],
        kinds: Option<&HashSet<FileKind>>,
        extensions: Option<&HashSet<String>>,
        offset: usize,
        limit: usize,
        eligibility: &SearchEligibility,
    ) -> Result<(Vec<(SearchHit, Vec<usize>)>, bool)> {
        self.refresh_if_dirty()?;
        self.with_read_snapshot(|searcher, own| {
            let mut matches: Vec<_> = searcher.place_candidates(
                places, kinds, extensions, eligibility, own,
            )?.into_values().collect();
            matches.sort_by(|a, b| a.1.first().cmp(&b.1.first())
                .then_with(|| b.0.modified.total_cmp(&a.0.modified)).then_with(|| a.0.path.cmp(&b.0.path)));
            let more = matches.len() > offset.saturating_add(limit);
            Ok((matches.into_iter().skip(offset).take(limit).collect(), more))
        })
    }

    /// Rank only fresh, eligible photos within the supplied place geometries.
    #[allow(clippy::too_many_arguments)]
    pub fn search_places_text(
        &mut self,
        places: &[crate::place_search::Place],
        text: &str,
        vector: Option<&[f32]>,
        kinds: Option<&HashSet<FileKind>>,
        extensions: Option<&HashSet<String>>,
        offset: usize,
        limit: usize,
        eligibility: &SearchEligibility,
    ) -> Result<(Vec<(SearchHit, Vec<usize>)>, bool)> {
        if text.trim().is_empty() {
            return self.search_places(places, kinds, extensions, offset, limit, eligibility);
        }
        self.refresh_if_dirty()?;
        if vector.is_some() { self.load_vectors()?; }
        let snapshot = self.snapshots.load();
        self.with_read_snapshot(|searcher, own| {
            let matches = searcher.place_candidates(places, kinds, extensions, eligibility, own)?;
            let ids: HashSet<_> = matches.keys().copied().collect();
            let labels: HashMap<_, _> = matches.into_values()
                .map(|(hit, labels)| (hit.path, labels)).collect();
            let hits = searcher.search_in_snapshot(
                &snapshot, text, vector, kinds, offset.saturating_add(limit).saturating_add(1),
                2.0, None, false, None, extensions, Some(&ids),
            )?;
            let more = hits.len() > offset.saturating_add(limit);
            Ok((hits.into_iter().skip(offset).take(limit)
                .filter_map(|hit| labels.get(&hit.path).map(|indices| (hit, indices.clone())))
                .collect(), more))
        })
    }

    fn place_candidates(
        &mut self,
        places: &[crate::place_search::Place],
        kinds: Option<&HashSet<FileKind>>,
        extensions: Option<&HashSet<String>>,
        eligibility: &SearchEligibility,
        own_transaction: bool,
    ) -> Result<HashMap<i64, (SearchHit, Vec<usize>)>> {
            let ids = self.eligible_files(eligibility, own_transaction)?;
            let mut matches: HashMap<i64, (SearchHit, Vec<usize>)> = HashMap::new();
            // Version 1's successful coordinates remain valid while v2 rechecks
            // previously unreadable EXIF in the background.
            let mut statement = self.store.db.prepare(
                "SELECT f.id,f.path,f.kind,f.mtime,f.size,f.info,f.state,f.detail,g.latitude,g.longitude,f.inode,f.device, \
                 EXISTS(SELECT 1 FROM segments content WHERE content.file=f.id AND content.kind!='name' \
                   AND (content.vec IS NOT NULL OR EXISTS(SELECT 1 FROM fts WHERE fts.rowid=content.id))) \
                 FROM file_gps_rtree r JOIN file_gps g ON g.file_id=r.file_id JOIN files f ON f.id=g.file_id \
                 WHERE r.max_lat>=?1 AND r.min_lat<=?2 AND r.max_lon>=?3 AND r.min_lon<=?4 \
                 AND g.status='ok' AND (g.version=?5 OR (g.version=1 AND ?5=2)) AND g.size=f.size AND g.mtime=f.mtime \
                 AND f.kind IN ('image','screenshot')")?;
            for (place_index, place) in places.iter().enumerate() {
                for (min_lat, max_lat, min_lon, max_lon) in place.bounds() {
                    let mut cursor = statement.query(params![min_lat, max_lat, min_lon, max_lon, crate::location_index::VERSION])?;
                    while let Some(row) = cursor.next()? {
                        let id: i64 = row.get(0)?;
                        if ids.as_ref().is_some_and(|ids| !ids.contains(&id)) { continue; }
                        let (Some(lat), Some(lon)) = (row.get::<_, Option<f64>>(8)?, row.get::<_, Option<f64>>(9)?) else { continue };
                        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat)
                            || !(-180.0..=180.0).contains(&lon) || !place.contains(lat, lon) { continue; }
                        if let Some((_, labels)) = matches.get_mut(&id) {
                            if !labels.contains(&place_index) { labels.push(place_index); }
                            continue;
                        }
                        let Some(kind) = FileKind::parse(&row.get::<_, String>(2)?) else { continue };
                        if kinds.is_some_and(|kinds| !kinds.contains(&kind)) { continue; }
                        let path: String = row.get(1)?;
                        if extensions.is_some_and(|exts| !exts.contains(&crate::rules::extension(std::path::Path::new(&path)))) { continue; }
                        let modified: f64 = row.get(3)?;
                        let size: i64 = row.get(4)?;
                        #[cfg(unix)]
                        let (inode, device): (i64, i64) = (row.get(10)?, row.get(11)?);
                        let fresh = std::fs::metadata(&path).ok().and_then(|metadata| {
                            let stamp = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
                            #[cfg(unix)]
                            let identity = {
                                use std::os::unix::fs::MetadataExt;
                                (inode <= 0 || metadata.ino() == inode as u64)
                                    && (device <= 0 || metadata.dev() == device as u64)
                            };
                            #[cfg(not(unix))]
                            let identity = true;
                            Some(identity && size >= 0 && metadata.is_file() && metadata.len() == size as u64 && (stamp - modified).abs() < 0.000_001)
                        }).unwrap_or(false);
                        if !fresh { continue; }
                        matches.insert(id, (SearchHit {
                            path, kind, score: 0., z: None, cosine: None, keyword_rank: None,
                            segment: SegmentKind::Name, segment_id: 0, loc: None, loc_end: None,
                            excerpt: None, phrase_match: None, modified, size,
                            info: row.get::<_, Option<String>>(5)?.and_then(|s| store::parse_info(&s)).unwrap_or_default(),
                            index_state: row.get(6)?, index_detail: row.get(7)?,
                            content_searchable: row.get(12)?, focus: None,
                        }, vec![place_index]));
                    }
                }
            }
            Ok(matches)
    }

    /// Distinct suffixes from every eligible indexed file, independent of result
    /// limits, query text, the selected extension, FTS, vectors, or live file stat.
    pub fn available_extensions(
        &mut self,
        kinds: Option<&HashSet<FileKind>>,
        eligibility: &SearchEligibility,
    ) -> Result<Vec<String>> {
        self.refresh_if_dirty()?;
        let own_transaction = self.store.db.is_autocommit();
        if own_transaction {
            self.store.db.execute_batch("BEGIN DEFERRED")?;
        }
        let result = (|| {
            let ids = self.eligible_files(eligibility, own_transaction)?;
            let mut kind_key =
                kinds.map(|kinds| kinds.iter().map(|kind| kind.as_str()).collect::<Vec<_>>());
            if let Some(kinds) = &mut kind_key {
                kinds.sort_unstable();
            }
            let filters = eligibility.filters.validate().map_err(anyhow::Error::msg)?;
            let key = serde_json::to_string(&(&eligibility.scope, &filters, kind_key))?;
            if own_transaction {
                if let Some((_, extensions)) = self
                    .eligibility
                    .extensions
                    .iter()
                    .find(|(cached, _)| cached == &key)
                {
                    return Ok(extensions.clone());
                }
            }
            let mut extensions = std::collections::BTreeSet::new();
            // The snapshot carries these maps; the refresher (or a same-connection refresh) replaces it.
            // Repeated keystrokes need no filename query or full-map walk.
            let snapshot = self.snapshots.load();
            let files = &snapshot.files;
            for (id, extension) in &files.extension {
                if ids.as_ref().is_some_and(|ids| !ids.contains(id)) {
                    continue;
                }
                if kinds.is_some_and(|kinds| {
                    !files
                        .kind
                        .get(id)
                        .is_some_and(|kind| kinds.contains(kind))
                }) {
                    continue;
                }
                if !extension.is_empty() {
                    extensions.insert(extension.clone());
                }
            }
            let extensions: Vec<_> = extensions.into_iter().collect();
            if own_transaction {
                if self.eligibility.extensions.len() >= 8 {
                    self.eligibility.extensions.pop_front();
                }
                self.eligibility
                    .extensions
                    .push_back((key, extensions.clone()));
            }
            Ok(extensions)
        })();
        if own_transaction {
            self.store
                .db
                .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_filters::SizeRange;
    use half::f16;
    fn fixture() -> (tempfile::TempDir, Searcher) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        for id in 1..=1104 {
            let path = match id {
                1101 => "/Work/small.txt".into(),
                1102 => "/Work/nested/large.PDF".into(),
                1103 => "/Workshop/decoy.txt".into(),
                1104 => "/Work/private/chosen/file.txt".into(),
                _ => format!("/Other/{id}.txt"),
            };
            let kind = if id == 1102 { "pdf" } else { "doc" };
            store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,?3,?4,?4,0,0,'done')",params![id,path,kind,id]).unwrap();
            store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES (?1,?1,'chunk','none','needle')",[id]).unwrap();
            store
                .db
                .execute(
                    "INSERT INTO fts(rowid,name,body,original) VALUES (?1,'','needle','needle')",
                    [id],
                )
                .unwrap();
        }
        (dir, Searcher::new(store, false).unwrap())
    }
    fn find(s: &mut Searcher, e: &SearchEligibility) -> Vec<SearchHit> {
        s.search_filtered("needle", None, None, None, 10, 2., None, false, false, e)
            .unwrap()
    }
    #[test]
    fn metadata_and_authorized_scope_precede_both_candidate_caps() {
        let (_dir, mut s) = fixture();
        let e = SearchEligibility {
            scope: Some(SearchScope {
                roots: vec!["/Work".into()],
                skipped: vec!["/Work/private".into()],
                ..Default::default()
            }),
            filters: FilterSpec {
                size: Some(SizeRange {
                    min_bytes: Some(1102),
                    max_bytes: Some(1102),
                }),
                ..Default::default()
            },
        };
        let hits = find(&mut s, &e);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "/Work/nested/large.PDF");
        let empty = SearchEligibility {
            scope: Some(SearchScope::default()),
            ..Default::default()
        };
        assert!(find(&mut s, &empty).is_empty());
        let e = SearchEligibility {
            scope: Some(SearchScope {
                roots: vec!["/Work".into(), "/Work/private/chosen".into()],
                skipped: vec!["/Work/private".into()],
                types: vec!["PDF".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let paths: HashSet<_> = find(&mut s, &e).into_iter().map(|h| h.path).collect();
        assert_eq!(
            paths,
            HashSet::from([
                "/Work/small.txt".into(),
                "/Work/private/chosen/file.txt".into()
            ])
        );
    }
    #[test]
    fn cache_changes_on_same_connection_external_writes_reload_and_scope() {
        let (dir, mut s) = fixture();
        let e = SearchEligibility {
            filters: FilterSpec {
                folders: Some(vec!["/Work".into()]),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(find(&mut s, &e).len(), 3);
        s.store
            .db
            .execute("UPDATE files SET path='/Outside/x.txt' WHERE id=1101", [])
            .unwrap();
        assert_eq!(find(&mut s, &e).len(), 2);
        let other = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        other
            .db
            .execute("UPDATE files SET path='/Outside/y.pdf' WHERE id=1102", [])
            .unwrap();
        // A standalone searcher learns about another connection's commit on its next explicit refresh;
        // `serve` runs a refresher that does exactly this after coalescing.
        s.reload_if_changed().unwrap();
        assert_eq!(find(&mut s, &e).len(), 1);
        assert_eq!(s.eligibility.entries.len(), 1);
        s.reload().unwrap();
        assert!(s.eligibility.entries.is_empty());
        for n in 0..12 {
            let mut e = e.clone();
            e.filters.size = Some(SizeRange {
                min_bytes: Some(n),
                max_bytes: None,
            });
            find(&mut s, &e);
        }
        assert_eq!(s.eligibility.entries.len(), 8);
        assert!(s.store.db.is_autocommit());
    }
    #[test]
    fn browse_is_file_level_deterministic_and_preserves_content_coverage_without_inference() {
        let (_dir, mut s) = fixture();
        let e = SearchEligibility {
            filters: FilterSpec {
                folders: Some(vec!["/Work".into()]),
                ..Default::default()
            },
            ..Default::default()
        };
        s.store
            .db
            .execute("DELETE FROM segments WHERE file=1104", [])
            .unwrap();
        let (hits, more) = s.browse_metadata(None, None, 2, &e).unwrap();
        assert!(more);
        assert_eq!(hits[0].path, "/Work/private/chosen/file.txt");
        assert_eq!(hits[1].path, "/Work/nested/large.PDF");
        assert!(
            !hits[0].content_searchable,
            "file without segments stays name-only"
        );
        assert!(
            hits[1].content_searchable,
            "metadata browsing must preserve indexed content coverage"
        );
        assert!(hits
            .iter()
            .all(|h| h.segment_id == 0 && h.z.is_none() && h.keyword_rank.is_none()));
        assert!(!s.vectors_loaded());
        let exts = HashSet::from(["pdf".into()]);
        let (hits, more) = s
            .browse_metadata(Some(&HashSet::from([FileKind::Pdf])), Some(&exts), 2, &e)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!more);
        let (hits, more) = s
            .browse_metadata(None, Some(&HashSet::new()), 2, &e)
            .unwrap();
        assert!(hits.is_empty() && !more);
        let (hits, more) = s.browse_metadata(None, None, 0, &e).unwrap();
        assert!(hits.is_empty() && more);
    }
    #[test]
    fn invalid_filters_rollback_and_unchanged_semantic_scale() {
        let (_dir, mut s) = fixture();
        let mut vector = vec![0.; DIMENSION];
        vector[0] = 1.;
        for (id, cosine) in [(1101, 0.9f32), (1102, 0.5), (1103, 0.1)] {
            let mut v = vec![0.; DIMENSION];
            v[0] = cosine;
            v[1] = (1. - cosine * cosine).sqrt();
            let blob: Vec<u8> = v
                .into_iter()
                .flat_map(|n| f16::from_f32(n).to_le_bytes())
                .collect();
            s.store
                .db
                .execute(
                    "UPDATE segments SET vec=?1,modality='text' WHERE id=?2",
                    params![blob, id],
                )
                .unwrap();
        }
        let all = s
            .search("", Some(&vector), None, 10, 0., None, false)
            .unwrap();
        let filtered = s
            .search_filtered(
                "",
                Some(&vector),
                None,
                None,
                10,
                0.,
                None,
                false,
                false,
                &SearchEligibility {
                    filters: FilterSpec {
                        folders: Some(vec!["/Work".into()]),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!filtered.is_empty());
        for hit in filtered {
            let original = all.iter().find(|h| h.path == hit.path).unwrap();
            assert_eq!(hit.z, original.z);
            assert_eq!(hit.cosine, original.cosine);
            assert_eq!(hit.score, original.score);
        }
        let invalid = SearchEligibility {
            filters: FilterSpec {
                version: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(s
            .search_filtered("needle", None, None, None, 10, 2., None, false, false, &invalid)
            .is_err());
        assert!(s.store.db.is_autocommit());
        assert!(s.browse_metadata(None, None, 10, &invalid).is_err());
        assert!(s.store.db.is_autocommit());
    }
}

#[cfg(test)]
mod rollback_tests {
    use super::*;
    #[test]
    fn caller_owned_transactions_and_savepoint_rollbacks_never_leak_cached_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(1,'/Outside/a.txt','doc',1,1,0,0,'done')",[]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(1,1,'chunk','none','needle')",[]).unwrap();
        store
            .db
            .execute(
                "INSERT INTO fts(rowid,name,body,original) VALUES(1,'','needle','needle')",
                [],
            )
            .unwrap();
        let mut s = Searcher::new(store, false).unwrap();
        let e = SearchEligibility {
            filters: FilterSpec {
                folders: Some(vec!["/Allowed".into()]),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(s.browse_metadata(None, None, 10, &e).unwrap().0.is_empty());
        for begin in ["BEGIN", "SAVEPOINT nested"] {
            s.store.db.execute_batch(begin).unwrap();
            s.store
                .db
                .execute("UPDATE files SET path='/Allowed/a.txt' WHERE id=1", [])
                .unwrap();
            assert_eq!(s.browse_metadata(None, None, 10, &e).unwrap().0.len(), 1);
            let hits = s
                .search_filtered("needle", None, None, None, 10, 2., None, false, false, &e)
                .unwrap();
            assert_eq!(hits.len(), 1);
            s.store
                .db
                .execute_batch(if begin == "BEGIN" {
                    "ROLLBACK"
                } else {
                    "ROLLBACK TO nested; RELEASE nested"
                })
                .unwrap();
            assert!(s.browse_metadata(None, None, 10, &e).unwrap().0.is_empty());
            assert!(s
                .search_filtered("needle", None, None, None, 10, 2., None, false, false, &e)
                .unwrap()
                .is_empty());
        }
    }
}

#[cfg(test)]
mod extension_cache_tests {
    use super::*;

    #[test]
    fn extension_cache_is_bounded_and_caller_owned_transactions_never_retain_entries() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path(), store::MAIN_FILE).unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(1,'/Work/a.TXT','doc',100,0,0,0,'done')",[]).unwrap();
        let mut searcher = Searcher::new(store, false).unwrap();
        for min in 0..12 {
            let eligibility = SearchEligibility {
                filters: FilterSpec {
                    size: Some(crate::search_filters::SizeRange {
                        min_bytes: Some(min),
                        max_bytes: None,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                searcher.available_extensions(None, &eligibility).unwrap(),
                ["txt"]
            );
        }
        assert_eq!(searcher.eligibility.extensions.len(), 8);
        searcher.store.db.execute_batch("BEGIN").unwrap();
        assert_eq!(
            searcher
                .available_extensions(None, &SearchEligibility::default())
                .unwrap(),
            ["txt"]
        );
        assert!(searcher.eligibility.extensions.is_empty());
        searcher.store.db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            searcher
                .available_extensions(None, &SearchEligibility::default())
                .unwrap(),
            ["txt"]
        );
        assert_eq!(searcher.eligibility.extensions.len(), 1);
        searcher.reload().unwrap();
        assert!(searcher.eligibility.extensions.is_empty());
    }
}

#[cfg(test)]
mod place_text_tests {
    use super::*;
    use half::f16;

    #[test]
    fn geographic_candidates_precede_word_limits_and_pagination() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), store::MAIN_FILE).unwrap();
        let root = dir.path().join("photos");
        let private = root.join("private");
        std::fs::create_dir_all(&private).unwrap();
        for id in 1..=106 {
            let path = if id == 105 {
                private.join("dog-private.jpg")
            } else {
                root.join(format!("{id}.jpg"))
            };
            std::fs::write(&path, b"photo").unwrap();
            let metadata = std::fs::metadata(&path).unwrap();
            let mtime = metadata.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
            store.db.execute(
                "INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES (?1,?2,'image',5,?3,0,0,'done')",
                params![id, path.to_str().unwrap(), mtime],
            ).unwrap();
            store.db.execute(
                "INSERT INTO file_gps(file_id,latitude,longitude,size,mtime,version,status) VALUES (?1,?2,?3,5,?4,?5,'ok')",
                params![id, if id <= 102 { 52.52 } else { 30.0444 }, if id <= 102 { 13.405 } else { 31.2357 }, mtime, crate::location_index::VERSION],
            ).unwrap();
            store.db.execute(
                "INSERT INTO segments(id,file,kind,modality,excerpt) VALUES (?1,?1,'chunk','none','dog')", [id],
            ).unwrap();
            store.db.execute(
                "INSERT INTO fts(rowid,name,body,original) VALUES (?1,'','dog','dog')", [id],
            ).unwrap();
            if id == 106 {
                std::fs::write(&path, b"changed").unwrap();
            }
        }
        for (id, cosine) in [(103, 0.9f32), (104, 0.2f32)] {
            let mut embedding = vec![0.; DIMENSION];
            embedding[0] = cosine;
            embedding[1] = (1. - cosine * cosine).sqrt();
            let blob: Vec<u8> = embedding.into_iter()
                .flat_map(|value| f16::from_f32(value).to_le_bytes()).collect();
            store.db.execute("UPDATE segments SET vec=?1, modality='text' WHERE id=?2", params![blob, id]).unwrap();
        }
        let cairo = crate::place_search::resolve_exact("Cairo").into_iter()
            .find(|place| place.contains(30.0444, 31.2357)).unwrap();
        let places = vec![cairo.clone(), cairo];
        let eligibility = SearchEligibility {
            scope: Some(SearchScope {
                roots: vec![root.to_string_lossy().into_owned()],
                skipped: vec![private.to_string_lossy().into_owned()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut searcher = Searcher::new(store, false).unwrap();
        let mut query = vec![0.; DIMENSION];
        query[0] = 1.;
        let (semantic, _) = searcher.search_places_text(
            &places, "dog", Some(&query), None, None, 0, 10, &eligibility,
        ).unwrap();
        assert_eq!(semantic.len(), 2);
        assert!(semantic[0].0.path.ends_with("103.jpg"));
        assert!(semantic.iter().all(|(hit, _)| hit.cosine.is_some()));
        let kinds = HashSet::from([FileKind::Image]);
        let extensions = HashSet::from(["jpg".to_string()]);
        let (first, more) = searcher.search_places_text(
            &places, "dog", None, Some(&kinds), Some(&extensions), 0, 1, &eligibility,
        ).unwrap();
        assert_eq!(first.len(), 1);
        assert!(more);
        assert_eq!(first[0].1, vec![0, 1]);
        let (second, more) = searcher.search_places_text(
            &places, "dog", None, Some(&kinds), Some(&extensions), 1, 1, &eligibility,
        ).unwrap();
        assert_eq!(second.len(), 1);
        assert!(!more);
        assert_ne!(first[0].0.path, second[0].0.path);
        assert!(first.iter().chain(&second).all(|(hit, _)| {
            hit.path.ends_with("103.jpg") || hit.path.ends_with("104.jpg")
        }));
        let (none, more) = searcher.search_places_text(
            &places, "dog", None, None, Some(&HashSet::from(["png".to_string()])), 0, 10, &eligibility,
        ).unwrap();
        assert!(none.is_empty() && !more);
        let (none, _) = searcher.search_places_text(
            &places, "cat", None, None, None, 0, 10, &eligibility,
        ).unwrap();
        assert!(none.is_empty());
    }
}
