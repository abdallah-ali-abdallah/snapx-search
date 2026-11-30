use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{
    worker::{Face, DIMENSIONS, REFERENCE_MAX_PIXELS, REFERENCE_MAX_SIDE},
    Detector, Settings,
};
use crate::{
    embedded, media,
    model::{FileKind, SegmentKind},
    pdf,
    searcher::SearchHit,
    tools,
};

const FILE: &str = "faces.sqlite";
const MATCH: f32 = 0.50;
const MAX_REFERENCE_FACES: usize = 32;
const MAX_FACE_CANDIDATES: usize = 3;
type Vector = [f32; DIMENSIONS];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ImageFaceMatch {
    pub bounds: [f32; 4],
    pub confidence: f32,
    pub candidates: Vec<ImagePersonMatch>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ImagePersonMatch {
    pub id: i64,
    pub name: Option<String>,
    pub files: usize,
    pub similarity: f32,
}

/// One stored face in a picture, with the person group it was matched to.
#[derive(Clone, Debug, PartialEq)]
pub struct FileFace {
    /// The named person, or `None` when the group has not been named yet.
    pub name: Option<String>,
    /// Normalized `[x, y, width, height]` inside the source picture.
    pub bounds: [f32; 4],
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Person {
    pub id: i64,
    pub name: Option<String>,
    pub files: usize,
    pub sample: Option<Sample>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Sample {
    pub path: String,
    pub bounds: [f32; 4],
}

impl Sample {
    pub fn preview(&self, max_side: u32) -> Option<Vec<u8>> {
        use ::image::GenericImageView;
        let path = Path::new(&self.path);
        let converted = if crate::image::is_heif(path) {
            Some(crate::image::prepare_heif(path, 1600, crate::image::HEIF_PHOTO_LIMITS,
                &std::sync::atomic::AtomicBool::new(false)).ok()?)
        } else { None };
        let source = converted.as_ref().map_or(path, |image| image.path.as_path());
        let mut reader = ::image::ImageReader::open(source)
            .ok()?
            .with_guessed_format()
            .ok()?;
        let mut limits = ::image::Limits::default();
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        let bitmap = reader.decode().ok()?;
        let (w, h) = bitmap.dimensions();
        let [x, y, bw, bh] = self.bounds;
        let left = (x * w as f32).clamp(0., (w.saturating_sub(1)) as f32) as u32;
        let top = (y * h as f32).clamp(0., (h.saturating_sub(1)) as f32) as u32;
        let width = ((bw * w as f32) as u32).clamp(1, w - left);
        let height = ((bh * h as f32) as u32).clamp(1, h - top);
        let thumb = bitmap
            .crop_imm(left, top, width, height)
            .thumbnail(max_side, max_side);
        let mut output = std::io::Cursor::new(Vec::new());
        thumb
            .write_to(&mut output, ::image::ImageFormat::Png)
            .ok()?;
        Some(output.into_inner())
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub scanned: usize,
    pub files_with_faces: usize,
    pub faces: usize,
    pub failed: usize,
    pub photos: usize,
    pub documents: usize,
    pub videos: usize,
    pub named: usize,
    pub unnamed: usize,
}

pub struct Index(Connection);
impl Index {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(10))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS face_files(
                path TEXT PRIMARY KEY, kind TEXT NOT NULL, size INTEGER NOT NULL,
                stamp TEXT NOT NULL, modified REAL NOT NULL, policy TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS face_people(
                id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, name_key TEXT,
                prototype BLOB NOT NULL);
            CREATE INDEX IF NOT EXISTS face_names ON face_people(name_key);
            CREATE TABLE IF NOT EXISTS face_appearances(
                file TEXT NOT NULL REFERENCES face_files(path) ON DELETE CASCADE,
                person INTEGER NOT NULL REFERENCES face_people(id), location REAL,
                bounds BLOB NOT NULL, confidence REAL NOT NULL, embedding BLOB NOT NULL);
            CREATE INDEX IF NOT EXISTS face_by_file ON face_appearances(file);
            CREATE INDEX IF NOT EXISTS face_by_person ON face_appearances(person,file);",
        )?;
        Ok(Self(db))
    }

    pub fn existing(dir: &Path) -> Result<Option<Self>> {
        if dir.join(FILE).is_file() {
            Self::open(dir).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn read_only(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(FILE);
        if !path.try_exists()? {
            return Ok(None);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(Duration::from_secs(10))?;
        Ok(Some(Self(db)))
    }

    pub fn rename(&self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if name.len() > 160 || name.contains(['\n', '\r', '\0']) {
            bail!("Enter a name of up to 160 bytes on one line");
        }
        let name = (!name.is_empty()).then_some(name);
        if self.0.execute(
            "UPDATE face_people SET name=?1, name_key=?2 WHERE id=?3",
            params![name, name.map(str::to_lowercase), id],
        )? == 0
        {
            bail!("That face group is no longer indexed");
        }
        Ok(())
    }

    /// Merge face groups into the first selected group and move all of their appearances.
    ///
    /// `name` sets the merged name exactly, including an empty name for unnamed. `None`
    /// keeps the first group's name, or adopts another selected group's name when the
    /// first group is unnamed.
    pub fn merge(&self, ids: &[i64], name: Option<&str>) -> Result<i64> {
        let mut unique = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(*id);
            }
        }
        if unique.len() < 2 {
            bail!("Select at least two face groups to merge");
        }
        let name = match name {
            Some(name) => {
                let name = name.trim();
                if name.len() > 160 || name.contains(['\n', '\r', '\0']) {
                    bail!("Enter a name of up to 160 bytes on one line");
                }
                Some((!name.is_empty()).then(|| name.to_owned()))
            }
            None => None,
        };
        let target = unique[0];
        let tx = self.0.unchecked_transaction()?;
        let mut names = Vec::with_capacity(unique.len());
        for id in &unique {
            let found = tx
                .query_row("SELECT name FROM face_people WHERE id=?1", [id], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .optional()?;
            names.push(found.with_context(|| format!("Face group #{id} is no longer indexed"))?);
        }
        let name = name.unwrap_or_else(|| {
            names[0]
                .clone()
                .or_else(|| names.into_iter().flatten().next())
        });
        for id in unique.iter().copied().filter(|id| *id != target) {
            tx.execute(
                "UPDATE face_appearances SET person=?1 WHERE person=?2",
                params![target, id],
            )?;
            tx.execute("DELETE FROM face_people WHERE id=?1", [id])?;
        }
        // A centroid represents the merged group better than the first group's representative
        // when a later scan compares new faces against it.
        let mut centroid = [0f32; DIMENSIONS];
        let mut count = 0u32;
        {
            let mut stmt = tx.prepare("SELECT embedding FROM face_appearances WHERE person=?1")?;
            let mut rows = stmt.query([target])?;
            while let Some(row) = rows.next()? {
                let Some(vector) = read_vector(row.get_ref(0)?.as_blob()?) else {
                    continue;
                };
                for (sum, value) in centroid.iter_mut().zip(vector) {
                    *sum += value;
                }
                count += 1;
            }
        }
        let prototype = (count > 0)
            .then(|| normalized(&centroid))
            .flatten()
            .map(|vector| blob(&vector));
        tx.execute(
            "UPDATE face_people SET name=?1, name_key=?2,
                prototype=coalesce(?3, prototype) WHERE id=?4",
            params![name, name.as_ref().map(|name| name.to_lowercase()), prototype, target],
        )?;
        tx.commit()?;
        Ok(target)
    }

    pub fn people(&self, settings: &Settings) -> Result<Vec<Person>> {
        if !settings.enabled {
            return Ok(Vec::new());
        }
        let mut query = self.0.prepare(
            "SELECT p.id,p.name,a.file,a.bounds FROM face_people p
            JOIN face_appearances a ON a.person=p.id GROUP BY p.id,a.file",
        )?;
        let mut rows = query.query([])?;
        let mut by_person: BTreeMap<i64, Person> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let (id, path): (i64, String) = (row.get(0)?, row.get(2)?);
            let Some(kind) = settings.kind(Path::new(&path)) else {
                continue;
            };
            let person = by_person.entry(id).or_insert(Person {
                id,
                name: row.get(1)?,
                files: 0,
                sample: None,
            });
            if person.sample.is_none() && matches!(kind, FileKind::Image | FileKind::Screenshot) {
                let bytes: Vec<u8> = row.get(3)?;
                if bytes.len() == 16 {
                    let bounds = std::array::from_fn(|i| {
                        f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
                    });
                    if bounds.iter().all(|value| value.is_finite()) {
                        person.sample = Some(Sample { path, bounds });
                    }
                }
            }
            person.files += 1;
        }
        let mut people: Vec<_> = by_person.into_values().collect();
        people.sort_by(|a, b| {
            b.files
                .cmp(&a.files)
                .then_with(|| a.name.cmp(&b.name))
                .then(a.id.cmp(&b.id))
        });
        Ok(people)
    }

    /// The faces already stored for one picture, ready to draw over its preview.
    ///
    /// Pictures outside the live face scope have no rows, and a stale index does not
    /// get to surface a person the current settings no longer include.
    pub fn file_faces(&self, settings: &Settings, file: &Path) -> Result<Vec<FileFace>> {
        if !settings.enabled {
            return Ok(Vec::new());
        }
        let Some(kind) = settings.kind(file) else {
            return Ok(Vec::new());
        };
        if !matches!(kind, FileKind::Image | FileKind::Screenshot) {
            return Ok(Vec::new());
        }
        let actual = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        if settings.kind(&actual) != Some(kind) {
            return Ok(Vec::new());
        }
        let mut names = vec![file.to_string_lossy().into_owned()];
        let actual = actual.to_string_lossy().into_owned();
        if !names.contains(&actual) {
            names.push(actual);
        }
        let mut statement = self.0.prepare_cached(
            "SELECT p.name,a.bounds FROM face_appearances a
             JOIN face_people p ON p.id=a.person WHERE a.file=?1",
        )?;
        for name in names {
            let mut rows = statement.query([name])?;
            let mut faces = Vec::new();
            while let Some(row) = rows.next()? {
                let bytes: Vec<u8> = row.get(1)?;
                let Some(bounds) = read_bounds(&bytes) else {
                    continue;
                };
                faces.push(FileFace {
                    name: row.get(0)?,
                    bounds,
                });
            }
            if !faces.is_empty() {
                faces.sort_by(|a, b| {
                    a.bounds[1]
                        .total_cmp(&b.bounds[1])
                        .then_with(|| a.bounds[0].total_cmp(&b.bounds[0]))
                });
                return Ok(faces);
            }
        }
        Ok(Vec::new())
    }

    pub fn stats(&self, settings: &Settings) -> Result<Stats> {
        if !settings.enabled {
            return Ok(Stats::default());
        }
        let mut stmt = self.0.prepare(
            "SELECT f.path,f.kind,count(a.person) FROM face_files f
            LEFT JOIN face_appearances a ON a.file=f.path GROUP BY f.path",
        )?;
        let mut rows = stmt.query([])?;
        let mut stats = Stats::default();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if settings.kind(Path::new(&path)).is_none() {
                continue;
            }
            let count: usize = row.get(2)?;
            stats.scanned += 1;
            if count > 0 {
                stats.faces += count;
                stats.files_with_faces += 1;
                match FileKind::parse(&row.get::<_, String>(1)?) {
                    Some(FileKind::Video) => stats.videos += 1,
                    Some(FileKind::Doc | FileKind::Pdf) => stats.documents += 1,
                    _ => stats.photos += 1,
                }
            }
        }
        for person in self.people(settings)? {
            if person.name.is_some() {
                stats.named += 1;
            } else {
                stats.unnamed += 1;
            }
        }
        Ok(stats)
    }

    fn resolve(&self, key: &str) -> Result<Option<i64>> {
        if let Some(id) = key.strip_prefix('#') {
            return Ok(id.parse::<i64>().ok());
        }
        let key = key.trim_matches('"').to_lowercase();
        let mut stmt = self
            .0
            .prepare("SELECT id FROM face_people WHERE name_key=?1 LIMIT 2")?;
        let ids = stmt
            .query_map([key], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        if ids.len() > 1 {
            bail!("More than one person has that name. Pick a group from Settings → People.");
        }
        Ok(ids.into_iter().next())
    }

    /// One row per source file, with an observed page or timestamp for its best face hit.
    pub fn search(
        &self,
        settings: &Settings,
        text: &str,
        limit: usize,
        accept: impl FnMut(&str, FileKind, i64, f64) -> bool,
    ) -> Result<(Vec<SearchHit>, usize)> {
        if !settings.enabled {
            bail!("Face search is off. Enable it in Settings → Face indexing.");
        }
        let (any, text) = text
            .strip_prefix("any:")
            .map_or((false, text), |t| (true, t.trim()));
        let names: Vec<_> = text
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() {
            return Ok((Vec::new(), 0));
        }
        if names.len() > 16 {
            bail!("Search for up to 16 people at once");
        }
        let mut ids = HashSet::new();
        for name in names {
            if let Some(id) = self.resolve(name)? {
                ids.insert(id);
            } else if !any {
                return Ok((Vec::new(), 0));
            }
        }
        if ids.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let groups = format!("a.person IN ({})", vec!["?"; ids.len()].join(","));
        Ok(self
            .search_groups(
                settings,
                &groups,
                rusqlite::params_from_iter(ids.iter()),
                if any { 1 } else { ids.len() },
                limit,
                accept,
            )?
            .unwrap_or_default())
    }

    /// Match a whole saved name in the accessible face index, without group-query syntax.
    pub fn search_exact_name(
        &self,
        settings: &Settings,
        text: &str,
        limit: usize,
        accept: impl FnMut(&str, FileKind, i64, f64) -> bool,
    ) -> Result<Option<(Vec<SearchHit>, usize)>> {
        let name = text.trim();
        if !settings.enabled || name.is_empty() || name.len() > 160 {
            return Ok(None);
        }
        self.search_groups(
            settings,
            "a.person IN (SELECT id FROM face_people WHERE name_key=?1)",
            [name.to_lowercase()],
            1,
            limit,
            accept,
        )
    }

    /// None means there is no matching group in the face scope. An empty hit list can
    /// still belong to a known person when the current search filters exclude their files.
    fn search_groups(
        &self,
        settings: &Settings,
        group_predicate: &str,
        parameters: impl rusqlite::Params,
        required: usize,
        limit: usize,
        mut accept: impl FnMut(&str, FileKind, i64, f64) -> bool,
    ) -> Result<Option<(Vec<SearchHit>, usize)>> {
        let sql = format!(
            "SELECT f.path,f.kind,f.size,f.modified,min(a.location),max(a.confidence)
            FROM face_appearances a JOIN face_files f ON f.path=a.file
            WHERE {group_predicate} GROUP BY f.path HAVING count(DISTINCT a.person)>={required}
            ORDER BY f.modified DESC, f.path"
        );
        let mut stmt = self.0.prepare(&sql)?;
        let mut rows = stmt.query(parameters)?;
        let mut matches = None;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let Some(kind) = settings.kind(Path::new(&path)) else {
                continue;
            };
            let (hits, count) = matches.get_or_insert_with(|| (Vec::new(), 0));
            let (size, modified) = (row.get(2)?, row.get(3)?);
            if !accept(&path, kind, size, modified) {
                continue;
            }
            *count += 1;
            if hits.len() < limit {
                hits.push(SearchHit {
                    path,
                    kind,
                    score: row.get(5)?,
                    z: None,
                    cosine: None,
                    keyword_rank: None,
                    segment: match kind {
                        FileKind::Video => SegmentKind::Frame,
                        FileKind::Pdf => SegmentKind::PageImage,
                        FileKind::Doc => SegmentKind::Name,
                        _ => SegmentKind::Image,
                    },
                    segment_id: 0,
                    loc: row.get(4)?,
                    loc_end: None,
                    excerpt: None,
                    phrase_match: None,
                    modified,
                    size,
                    info: Default::default(),
                    index_state: "done".into(),
                    index_detail: None,
                    content_searchable: true,
                    focus: None,
                });
            }
        }
        Ok(matches)
    }

    fn prototypes(&self) -> Result<Vec<(i64, Vector)>> {
        let mut stmt = self
            .0
            .prepare("SELECT id,prototype FROM face_people ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut groups = Vec::new();
        for row in rows {
            let (id, bytes) = row?;
            if let Some(values) = read_vector(&bytes) {
                groups.push((id, values));
            }
        }
        Ok(groups)
    }

    fn match_detections(
        &self,
        settings: &Settings,
        faces: &mut [(Vector, ImageFaceMatch)],
    ) -> Result<()> {
        if faces.is_empty() {
            return Ok(());
        }
        let mut scan = self.0.prepare(
            "SELECT p.id,p.name,a.file,a.embedding FROM face_people p
             JOIN face_appearances a ON a.person=p.id ORDER BY p.id,a.file",
        )?;
        let mut rows = scan.query([])?;
        let mut eligible = HashMap::new();
        let mut current: Option<ImageCandidateGroup> = None;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let path: String = row.get(2)?;
            let allowed = *eligible.entry(path.clone()).or_insert_with(|| {
                let path = Path::new(&path);
                settings.kind(path).is_some()
                    && path
                        .canonicalize()
                        .is_ok_and(|actual| settings.kind(&actual).is_some() && actual.is_file())
            });
            if !allowed {
                continue;
            }
            if current.as_ref().is_some_and(|group| group.id != id) {
                current.take().unwrap().add_to(faces);
            }
            if current.is_none() {
                current = Some(ImageCandidateGroup {
                    id,
                    name: row.get(1)?,
                    last_file: String::new(),
                    files: 0,
                    scores: vec![0.; faces.len()],
                });
            }
            let group = current.as_mut().unwrap();
            if group.last_file != path {
                group.files += 1;
                group.last_file = path;
            }
            if let Some(embedding) = read_vector(row.get_ref(3)?.as_blob()?) {
                for (score, (input, _)) in group.scores.iter_mut().zip(faces.iter()) {
                    let similarity = embedding.iter().zip(input).map(|(a, b)| a * b).sum();
                    *score = score.max(similarity);
                }
            }
        }
        if let Some(group) = current {
            group.add_to(faces);
        }
        Ok(())
    }
}

struct ImageCandidateGroup {
    id: i64,
    name: Option<String>,
    last_file: String,
    files: usize,
    scores: Vec<f32>,
}

impl ImageCandidateGroup {
    fn add_to(self, faces: &mut [(Vector, ImageFaceMatch)]) {
        for ((_, face), similarity) in faces.iter_mut().zip(self.scores) {
            if similarity < MATCH || !similarity.is_finite() {
                continue;
            }
            face.candidates.push(ImagePersonMatch {
                id: self.id,
                name: self.name.clone(),
                files: self.files,
                similarity: similarity.min(1.),
            });
            face.candidates.sort_by(|a, b| {
                b.similarity
                    .total_cmp(&a.similarity)
                    .then_with(|| b.files.cmp(&a.files))
                    .then_with(|| a.id.cmp(&b.id))
            });
            face.candidates.truncate(MAX_FACE_CANDIDATES);
        }
    }
}

fn reference_detections(detected: Vec<Face>) -> Vec<(Vector, ImageFaceMatch)> {
    let mut faces: Vec<_> = detected
        .into_iter()
        .filter_map(|face| {
            let [x, y, width, height] = face.bounds;
            let left = x.clamp(0., 1.);
            let top = y.clamp(0., 1.);
            let width = (x + width).clamp(0., 1.) - left;
            let height = (y + height).clamp(0., 1.) - top;
            if width <= 0. || height <= 0. {
                return None;
            }
            Some((
                normalized(&face.vector)?,
                ImageFaceMatch {
                    bounds: [left, top, width, height],
                    confidence: face.score.clamp(0., 1.),
                    candidates: Vec::new(),
                },
            ))
        })
        .collect();
    faces.sort_by(|(_, a), (_, b)| b.confidence.total_cmp(&a.confidence));
    faces.truncate(MAX_REFERENCE_FACES);
    faces.sort_by(|(_, a), (_, b)| {
        a.bounds[1]
            .total_cmp(&b.bounds[1])
            .then_with(|| a.bounds[0].total_cmp(&b.bounds[0]))
    });
    faces
}

fn check_reference_image(image: &Path) -> Result<()> {
    if !image.is_absolute() {
        bail!("Face search needs an absolute picture path");
    }
    let metadata = fs::metadata(image).context("Could not read the reference picture")?;
    if !metadata.is_file() || metadata.len() == 0 {
        bail!("Choose a readable picture file for face search");
    }
    if metadata.len() > crate::query_image::MAX_BYTES {
        bail!("Choose a reference picture of at most 16 MB");
    }
    let (width, height) = ::image::ImageReader::open(image)?
        .with_guessed_format()?
        .into_dimensions()
        .context("Could not read the reference picture dimensions")?;
    if width == 0
        || height == 0
        || width > REFERENCE_MAX_SIDE
        || height > REFERENCE_MAX_SIDE
        || u64::from(width) * u64::from(height) > REFERENCE_MAX_PIXELS
    {
        bail!("The reference picture dimensions exceed the face search limit");
    }
    Ok(())
}

/// Compare faces in a supplied image with the saved observations in the current scope.
pub fn match_image(dir: &Path, settings: &Settings, image: &Path) -> Result<Vec<ImageFaceMatch>> {
    if !settings.enabled {
        bail!("Face search is off. Enable it in Settings → Face indexing.");
    }
    let converted = if crate::image::is_heif(image) {
        if !image.is_absolute() {
            bail!("Face search needs an absolute picture path");
        }
        Some(crate::image::prepare_heif(image, 1600, crate::image::HEIF_REFERENCE_LIMITS,
            &std::sync::atomic::AtomicBool::new(false))?)
    } else {
        check_reference_image(image)?;
        None
    };
    let source = converted.as_ref().map_or(image, |image| image.path.as_path());
    let detected = Detector::start_for_reference()?.detect(source, settings)?;
    let mut faces = reference_detections(detected);
    if !faces.is_empty() {
        if let Some(index) = Index::read_only(dir)? {
            index.match_detections(settings, &mut faces)?;
        }
    }
    Ok(faces.into_iter().map(|(_, face)| face).collect())
}

/// Stored faces for one picture, for drawing boxes over its preview.
pub fn file_faces(dir: &Path, settings: &Settings, file: &Path) -> Result<Vec<FileFace>> {
    if !settings.enabled {
        return Ok(Vec::new());
    }
    match Index::read_only(dir)? {
        Some(index) => index.file_faces(settings, file),
        None => Ok(Vec::new()),
    }
}

pub struct Scan {
    _lock: File,
    index: Index,
    groups: Vec<(i64, Vector)>,
    worker: Option<Detector>,
    settings: Settings,
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("snapx-faces-{}", uuid::Uuid::new_v4()));
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scan {
    pub fn open(dir: &Path, settings: Settings) -> Result<Self> {
        settings.validate()?;
        if !settings.enabled {
            bail!("Face indexing is off");
        }
        fs::create_dir_all(dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("faces.scan.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("A face scan is already running for this index");
        }
        let index = Index::open(dir)?;
        let groups = index.prototypes()?;
        Ok(Self {
            _lock: lock,
            index,
            groups,
            worker: None,
            settings,
        })
    }

    fn detect(&mut self, image: &Path) -> Result<Vec<Face>> {
        if self.worker.is_none() {
            self.worker = Some(Detector::start()?);
        }
        let result = self.worker.as_mut().unwrap().detect(image, &self.settings);
        if result.is_err() {
            self.worker = None;
        }
        result
    }

    fn current(&self, path: &str, stamp: &str) -> Result<bool> {
        Ok(self
            .index
            .0
            .query_row(
                "SELECT 1 FROM face_files WHERE path=?1 AND stamp=?2 AND policy=?3",
                params![path, stamp, self.settings.extraction_key()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn replace(
        &mut self,
        path: &str,
        kind: FileKind,
        metadata: &fs::Metadata,
        stamp: &str,
        observations: Vec<(Option<f64>, Vec<Face>)>,
    ) -> Result<()> {
        // Keep the same spelling the live scope compares against, even when the caller passed
        // a symlinked prefix such as macOS `/var`.
        let stored_path = fs::canonicalize(path)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string());
        let path = stored_path.as_str();
        let tx = self.index.0.transaction()?;
        tx.execute("INSERT INTO face_files(path,kind,size,stamp,modified,policy) VALUES(?1,?2,?3,?4,?5,?6)
            ON CONFLICT(path) DO UPDATE SET kind=excluded.kind,size=excluded.size,stamp=excluded.stamp,
            modified=excluded.modified,policy=excluded.policy",
            params![path,kind.as_str(),metadata.len() as i64,stamp,
                metadata.mtime() as f64+metadata.mtime_nsec() as f64/1e9,self.settings.extraction_key()])?;
        tx.execute("DELETE FROM face_appearances WHERE file=?1", [path])?;
        let mut new_groups = Vec::new();
        {
            let mut add = tx.prepare_cached(
                "INSERT INTO face_appearances(file,person,location,bounds,confidence,embedding)
                VALUES(?1,?2,?3,?4,?5,?6)",
            )?;
            for (location, faces) in observations {
                let mut used = HashSet::new();
                for face in faces {
                    let Some(vector) = normalized(&face.vector) else {
                        continue;
                    };
                    let mut best = None;
                    let mut cutoff = MATCH;
                    for (id, prototype) in self.groups.iter().chain(&new_groups) {
                        let score = prototype
                            .iter()
                            .zip(vector.iter())
                            .map(|(a, b)| a * b)
                            .sum::<f32>();
                        if score >= cutoff && !used.contains(id) {
                            cutoff = score;
                            best = Some(*id);
                        }
                    }
                    let id = if let Some(id) = best {
                        id
                    } else {
                        tx.execute(
                            "INSERT INTO face_people(prototype) VALUES(?1)",
                            [blob(&vector)],
                        )?;
                        let id = tx.last_insert_rowid();
                        new_groups.push((id, vector));
                        id
                    };
                    used.insert(id);
                    add.execute(params![
                        path,
                        id,
                        location,
                        blob(&face.bounds),
                        face.score,
                        blob(&vector)
                    ])?;
                }
            }
        }
        tx.commit()?;
        self.groups.extend(new_groups);
        Ok(())
    }

    fn photo_or_document(
        &mut self,
        path: &Path,
        kind: FileKind,
        scratch: &Path,
    ) -> Result<Vec<(Option<f64>, Vec<Face>)>> {
        if matches!(kind, FileKind::Image | FileKind::Screenshot) {
            let converted = if crate::image::is_heif(path) {
                Some(crate::image::prepare_heif(path, 1600, crate::image::HEIF_PHOTO_LIMITS,
                    &std::sync::atomic::AtomicBool::new(false))?)
            } else { None };
            let source = converted.as_ref().map_or(path, |image| image.path.as_path());
            return Ok(vec![(None, self.detect(source)?)]);
        }
        let mut observations = Vec::new();
        if kind == FileKind::Pdf {
            let doc = pdf::PdfFile::open(path)?;
            for n in 0..doc.page_count.min(self.settings.page_limit) {
                let page = (n + 1).to_string();
                if self.settings.embedded_images {
                    let prefix = scratch.join(format!("embedded-{n}"));
                    let result = tools::run(
                        "pdfimages",
                        &[
                            "-f",
                            &page,
                            "-l",
                            &page,
                            "-png",
                            &path.to_string_lossy(),
                            &prefix.to_string_lossy(),
                        ],
                    )?;
                    if !result.ok() {
                        bail!("Could not extract PDF images: {}", result.complaint());
                    }
                    for entry in fs::read_dir(scratch)?
                        .filter_map(Result::ok)
                        .filter(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(&format!("embedded-{n}-"))
                        })
                        .take(20)
                    {
                        observations.push((Some((n + 1) as f64), self.detect(&entry.path())?));
                        fs::remove_file(entry.path())?;
                    }
                }
                if self.settings.pdf_pages {
                    let image = doc
                        .render(n, 1440, scratch)
                        .context("PDF page could not be rendered")?;
                    observations.push((Some((n + 1) as f64), self.detect(&image)?));
                    fs::remove_file(image)?;
                }
            }
        } else {
            let members = embedded::office_images(path)?;
            let mut zip = zip::ZipArchive::new(File::open(path)?)?;
            for (n, member) in members.iter().take(self.settings.page_limit).enumerate() {
                let mut entry = zip.by_name(member)?;
                if entry.size() > 32 * 1024 * 1024 {
                    continue;
                }
                let image = scratch.join(format!("office-{n}"));
                std::io::copy(
                    &mut (&mut entry).take(32 * 1024 * 1024),
                    &mut File::create(&image)?,
                )?;
                observations.push((None, self.detect(&image)?));
                fs::remove_file(image)?;
            }
        }
        Ok(observations)
    }

    fn video_frames(
        &mut self,
        frames: &[media::Piece],
        duration: f64,
    ) -> Result<Vec<(Option<f64>, Vec<Face>)>> {
        if duration > (self.settings.video_minutes * 60) as f64 {
            return Ok(Vec::new());
        }
        frames
            .iter()
            .map(|frame| Ok((Some(frame.start), self.detect(Path::new(&frame.path))?)))
            .collect()
    }

    /// Consume the semantic indexer's temporary video frames before the job removes them.
    pub fn shared_video(
        &mut self,
        path: &Path,
        frames: &[media::Piece],
        duration: f64,
    ) -> Result<()> {
        if self.settings.kind(path) != Some(FileKind::Video) {
            return Ok(());
        }
        let settings = self.settings.clone();
        self.file(path, Some((frames, duration)), &mut || {
            Settings::read() == settings
        })
    }

    fn video(
        &mut self,
        path: &Path,
        shared: Option<(&[media::Piece], f64)>,
        scratch: Option<&Scratch>,
    ) -> Result<Vec<(Option<f64>, Vec<Face>)>> {
        let duration = match shared {
            Some((_, duration)) => duration,
            None => media::Probe::of(path)?.duration,
        };
        if duration > (self.settings.video_minutes * 60) as f64 {
            return Ok(Vec::new());
        }
        let prepared;
        let base = match shared {
            Some((frames, _)) => frames,
            None => {
                prepared = media::keyframes(
                    path,
                    crate::model::IndexOptions::default().frame_interval,
                    1024,
                    1200,
                    &scratch.context("Missing temporary video directory")?.0,
                )?;
                &prepared.frames
            }
        };
        let mut observations = self.video_frames(base, duration)?;
        if self.settings.extra_video_frames {
            let extra = media::keyframes(
                path,
                self.settings.extra_video_interval,
                1024,
                self.settings.video_frame_limit,
                &scratch.context("Missing temporary video directory")?.0,
            )?;
            let additional: Vec<_> = extra
                .frames
                .into_iter()
                .filter(|candidate| {
                    !base
                        .iter()
                        .any(|original| (original.start - candidate.start).abs() < 0.125)
                })
                .collect();
            observations.extend(self.video_frames(&additional, duration)?);
        }
        Ok(observations)
    }

    fn file(
        &mut self,
        path: &Path,
        shared: Option<(&[media::Piece], f64)>,
        running: &mut impl FnMut() -> bool,
    ) -> Result<()> {
        let Some(kind) = self.settings.kind(path) else {
            return Ok(());
        };
        let actual = path.canonicalize()?;
        if self.settings.kind(&actual) != Some(kind) {
            return Ok(());
        }
        let name = actual
            .to_str()
            .context("Face source path is not valid UTF-8")?;
        let metadata = fs::metadata(&actual)?;
        let revision = stamp(&metadata);
        if self.current(name, &revision)? {
            return Ok(());
        }
        let scratch = if matches!(kind, FileKind::Doc | FileKind::Pdf)
            || (kind == FileKind::Video && (shared.is_none() || self.settings.extra_video_frames))
        {
            Some(Scratch::new()?)
        } else {
            None
        };
        let observations = if kind == FileKind::Video {
            self.video(&actual, shared, scratch.as_ref())?
        } else {
            self.photo_or_document(
                &actual,
                kind,
                scratch
                    .as_ref()
                    .map(|d| d.0.as_path())
                    .unwrap_or_else(|| Path::new(".")),
            )?
        };
        if !running() {
            bail!("Face scope changed during indexing");
        }
        if stamp(&fs::metadata(&actual)?) != revision {
            bail!("File changed during face indexing");
        }
        self.replace(name, kind, &metadata, &revision, observations)
    }

    fn prune(&mut self) -> Result<()> {
        let paths = {
            let mut statement = self.index.0.prepare("SELECT path FROM face_files")?;
            let paths = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            paths
        };
        let tx = self.index.0.transaction()?;
        for name in paths {
            let path = Path::new(&name);
            if self.settings.kind(path).is_none()
                || (matches!(path.try_exists(), Ok(false))
                    && self
                        .settings
                        .sources
                        .iter()
                        .any(|root| {
                            path.starts_with(crate::fs_ops::canonicalize_existing(&root.path))
                                && root.path.is_dir()
                        }))
            {
                tx.execute("DELETE FROM face_files WHERE path=?1", [name])?;
            }
        }
        tx.execute("DELETE FROM face_people WHERE NOT EXISTS(SELECT 1 FROM face_appearances a WHERE a.person=face_people.id)",[])?;
        // Refresh the representatives from retained observations after scope or file removals.
        tx.execute("UPDATE face_people SET prototype=(SELECT embedding FROM face_appearances a WHERE a.person=face_people.id
            ORDER BY a.rowid LIMIT 1)",[])?;
        tx.commit()?;
        self.groups = self.index.prototypes()?;
        Ok(())
    }
}

fn normalized(input: &[f32]) -> Option<Vector> {
    let input: &Vector = input.try_into().ok()?;
    let norm = input.iter().map(|v| v * v).sum::<f32>().sqrt();
    (norm.is_finite() && norm > 0.0).then(|| input.map(|v| v / norm))
}
/// Stored boxes are normalized and must stay inside the picture for the overlay.
fn read_bounds(bytes: &[u8]) -> Option<[f32; 4]> {
    if bytes.len() != 16 {
        return None;
    }
    let mut values = [0f32; 4];
    for (index, value) in values.iter_mut().enumerate() {
        *value = f32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().ok()?);
    }
    let [x, y, width, height] = values;
    if !values.iter().all(|value| value.is_finite()) || width <= 0. || height <= 0. {
        return None;
    }
    let left = x.clamp(0., 1.);
    let top = y.clamp(0., 1.);
    let right = (x + width).clamp(left, 1.);
    let bottom = (y + height).clamp(top, 1.);
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}

fn read_vector(bytes: &[u8]) -> Option<Vector> {
    (bytes.len() == DIMENSIONS * 4).then(|| {
        std::array::from_fn(|i| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
    })
}
fn blob(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|f| f.to_le_bytes()).collect()
}
fn stamp(m: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec()
    )
}

fn candidates(settings: &Settings) -> Vec<PathBuf> {
    let mut found = HashSet::new();
    for source in &settings.sources {
        let mut stack = vec![source.path.clone()];
        while let Some(path) = stack.pop() {
            if settings.excluded.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            let Ok(entries) = fs::read_dir(path) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() && source.recursive {
                    stack.push(path);
                } else if kind.is_file() && settings.kind(&path).is_some() {
                    found.insert(path);
                }
            }
        }
    }
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort();
    found
}

pub fn scan(
    dir: &Path,
    settings: Settings,
    mut running: impl FnMut() -> bool,
    mut progress: impl FnMut(usize, usize, &Path),
) -> Result<Stats> {
    let mut scan = Scan::open(dir, settings)?;
    if !super::available() {
        scan.worker = Some(Detector::start()?);
    }
    scan.prune()?;
    let paths = candidates(&scan.settings);
    let mut failures = 0;
    for (n, path) in paths.iter().enumerate() {
        if !running() {
            bail!("Face scan stopped because its scope changed");
        }
        if let Err(error) = scan.file(path, None, &mut running) {
            eprintln!("Face scan: {}: {error:#}", path.display());
            failures += 1;
        }
        progress(n + 1, paths.len(), path);
    }
    scan.prune()?;
    let mut stats = scan.index.stats(&scan.settings)?;
    stats.failed = failures;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::Source;

    fn vector(component: usize) -> Face {
        let mut values = vec![0.; DIMENSIONS];
        values[component] = 1.;
        Face {
            bounds: [0.1, 0.2, 0.3, 0.4],
            score: 0.9,
            vector: values,
        }
    }
    fn put(scan: &mut Scan, dir: &Path, name: &str, hits: Vec<(Option<f64>, Vec<Face>)>) -> String {
        let file = dir.join(name);
        fs::write(&file, "fixture").unwrap();
        let file = file.canonicalize().unwrap_or(file);
        let meta = file.metadata().unwrap();
        scan.replace(
            file.to_str().unwrap(),
            scan.settings.kind(&file).unwrap(),
            &meta,
            &stamp(&meta),
            hits,
        )
        .unwrap();
        file.to_str().unwrap().into()
    }
    fn settings(dir: &Path) -> Settings {
        Settings {
            enabled: true,
            sources: vec![Source {
                path: dir.into(),
                videos: true,
                documents: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn counts_distinct_files_and_group_queries_use_union_and_intersection() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings(dir.path());
        let mut scan = Scan::open(dir.path(), settings.clone()).unwrap();
        put(
            &mut scan,
            dir.path(),
            "first.jpg",
            vec![(None, vec![vector(0), vector(1)])],
        );
        put(
            &mut scan,
            dir.path(),
            "second.mp4",
            vec![(Some(3.), vec![vector(0)]), (Some(9.), vec![vector(0)])],
        );
        put(
            &mut scan,
            dir.path(),
            "third.pdf",
            vec![(Some(4.), vec![vector(1)])],
        );
        scan.index.rename(1, "Éva").unwrap();
        scan.index.rename(2, "Mona").unwrap();
        let people = scan.index.people(&settings).unwrap();
        assert!(people.iter().all(|p| p.files == 2));
        assert_eq!(scan.index.stats(&settings).unwrap().faces, 5);
        let select = |query| {
            scan.index
                .search(&settings, query, 40, |_, _, _, _| true)
                .unwrap()
        };
        let (one, count) = select("\"éva\"");
        assert_eq!(count, 2);
        assert!(one
            .iter()
            .any(|p| p.kind == FileKind::Video && p.loc == Some(3.)));
        assert_eq!(select("Éva, Mona").1, 1);
        assert_eq!(select("any: Éva, Mona").1, 3);
        assert_eq!(select("#1").1, 2);
        assert_eq!(select("Mona, nobody").1, 0);
        assert_eq!(
            scan.index
                .search(&settings, "any: Éva,Mona", 1, |_, _, _, _| true)
                .unwrap()
                .1,
            3
        );
        assert_eq!(
            scan.index
                .search(&settings, "Éva", 40, |_, kind, _, _| kind
                    == FileKind::Video)
                .unwrap()
                .1,
            1
        );
    }

    #[test]
    fn merging_groups_unifies_name_id_and_photo_lookups() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        put(&mut scan, dir.path(), "left.jpg", vec![(None, vec![vector(0)])]);
        put(&mut scan, dir.path(), "left-again.jpg", vec![(None, vec![vector(0)])]);
        put(&mut scan, dir.path(), "right.jpg", vec![(None, vec![vector(1)])]);
        put(
            &mut scan,
            dir.path(),
            "both.mp4",
            vec![(Some(2.), vec![vector(0)]), (Some(7.), vec![vector(1)])],
        );
        scan.index.rename(1, "Left").unwrap();
        scan.index.rename(2, "Right").unwrap();
        assert!(scan.index.merge(&[1], None).is_err());
        assert!(scan.index.merge(&[1, 99], Some("Nobody")).is_err());
        assert_eq!(scan.index.people(&options).unwrap().len(), 2);

        assert_eq!(scan.index.merge(&[2, 1], Some("  Ada  ")).unwrap(), 2);
        let people = scan.index.people(&options).unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].id, 2);
        assert_eq!(people[0].name.as_deref(), Some("Ada"));
        assert_eq!(people[0].files, 4, "the shared video counts once");
        let select = |query| {
            scan.index
                .search(&options, query, 40, |_, _, _, _| true)
                .unwrap()
        };
        assert_eq!(select("Ada").1, 4);
        assert_eq!(select("#2").1, 4);
        assert_eq!(select("#1").1, 0);
        assert_eq!(select("Left").1, 0);
        assert_eq!(select("Right").1, 0);
        assert_eq!(
            scan.index
                .search_exact_name(&options, "ADA", 40, |_, _, _, _| true)
                .unwrap()
                .unwrap()
                .1,
            4
        );

        let mut faces = reference_detections(vec![vector(0)]);
        scan.index.match_detections(&options, &mut faces).unwrap();
        let candidates = &faces[0].1.candidates;
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].id, 2);
        assert_eq!(candidates[0].name.as_deref(), Some("Ada"));
        assert_eq!(candidates[0].files, 4);
        let prototypes = scan.index.prototypes().unwrap();
        assert_eq!(prototypes.len(), 1);
        let norm = prototypes[0].1.iter().map(|value| value * value).sum::<f32>();
        assert!((norm - 1.).abs() < 0.0001);
    }

    #[test]
    fn merging_an_unnamed_target_adopts_a_selected_name() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        put(&mut scan, dir.path(), "one.jpg", vec![(None, vec![vector(0)])]);
        put(&mut scan, dir.path(), "two.jpg", vec![(None, vec![vector(1)])]);
        scan.index.rename(2, "Ada").unwrap();
        assert_eq!(scan.index.merge(&[1, 2], None).unwrap(), 1);
        let people = scan.index.people(&options).unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name.as_deref(), Some("Ada"));
        assert_eq!(people[0].files, 2);
    }

    #[test]
    fn whole_saved_names_are_literal_and_only_match_visible_groups() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        put(
            &mut scan,
            dir.path(),
            "group.jpg",
            vec![(None, vec![vector(0), vector(1)])],
        );
        put(
            &mut scan,
            dir.path(),
            "video.mp4",
            vec![(Some(8.), vec![vector(0)])],
        );
        put(
            &mut scan,
            dir.path(),
            "second.jpg",
            vec![(None, vec![vector(1)])],
        );
        scan.index.rename(1, "Éva, Jr.").unwrap();
        scan.index.rename(2, "Éva, Jr.").unwrap();
        let exact = |settings: &Settings, name| {
            scan.index
                .search_exact_name(settings, name, 1, |_, _, _, _| true)
                .unwrap()
        };
        let (hits, count) = exact(&options, "  ÉVA, jr. ").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(count, 3, "duplicate names still count each file once");
        for unknown in ["Éva", "about Éva, Jr.", "person: Éva, Jr.", "#1", ""] {
            assert!(exact(&options, unknown).is_none(), "{unknown}");
        }
        let (hits, count) = scan
            .index
            .search_exact_name(&options, "Éva, Jr.", 10, |_, kind, _, _| {
                kind == FileKind::Video
            })
            .unwrap()
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(hits[0].loc, Some(8.0));
        let (hits, count) = scan
            .index
            .search_exact_name(&options, "Éva, Jr.", 10, |_, _, _, _| false)
            .unwrap()
            .unwrap();
        assert!(hits.is_empty());
        assert_eq!(
            count, 0,
            "metadata restrictions retain a known person match"
        );
        options.excluded.push(dir.path().to_owned());
        assert!(exact(&options, "Éva, Jr.").is_none());
        options.excluded.clear();
        options.enabled = false;
        assert!(exact(&options, "Éva, Jr.").is_none());
    }

    #[test]
    fn separate_faces_in_one_frame_remain_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        put(
            &mut scan,
            dir.path(),
            "two.jpg",
            vec![(None, vec![vector(0), vector(0)])],
        );
        assert_eq!(scan.index.people(&options).unwrap().len(), 2);
    }

    #[test]
    fn scope_hides_results_and_prunes_removed_files_and_orphan_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        let path = put(
            &mut scan,
            dir.path(),
            "gone.jpg",
            vec![(None, vec![vector(0)])],
        );
        let mut disabled = options.clone();
        disabled.enabled = false;
        assert!(scan.index.people(&disabled).unwrap().is_empty());
        assert!(scan
            .index
            .search(&disabled, "#1", 20, |_, _, _, _| true)
            .is_err());
        let mut revoked = options.clone();
        revoked.sources.clear();
        assert_eq!(
            scan.index
                .search(&revoked, "#1", 20, |_, _, _, _| true)
                .unwrap()
                .1,
            0
        );
        fs::remove_file(path).unwrap();
        scan.prune().unwrap();
        assert!(scan.index.prototypes().unwrap().is_empty());
    }

    #[test]
    fn a_file_revision_and_policy_control_reuse_and_one_scan_owns_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        assert!(Scan::open(dir.path(), options).is_err());
        let path = put(
            &mut scan,
            dir.path(),
            "a.jpg",
            vec![(None, vec![vector(0)])],
        );
        let stamp = stamp(&fs::metadata(&path).unwrap());
        assert!(scan.current(&path, &stamp).unwrap());
        scan.settings.min_face += 1;
        assert!(!scan.current(&path, &stamp).unwrap());
    }

    #[test]
    fn longest_applicable_scope_and_global_exclusions_win() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = settings(dir.path());
        let inner = dir.path().join("inside");
        options.sources.push(Source {
            path: inner.clone(),
            photos: false,
            videos: true,
            ..Default::default()
        });
        assert_eq!(
            options.kind(&dir.path().join("main.jpg")),
            Some(FileKind::Image)
        );
        assert_eq!(options.kind(&inner.join("off.jpg")), None);
        assert_eq!(
            options.kind(&inner.join("video.mp4")),
            Some(FileKind::Video)
        );
        options.excluded.push(inner.clone());
        assert_eq!(options.kind(&inner.join("video.mp4")), None);
    }

    #[test]
    fn image_search_groups_candidates_by_detection_and_counts_distinct_files() {
        let dir = tempfile::tempdir().unwrap();
        let options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        put(
            &mut scan,
            dir.path(),
            "both.jpg",
            vec![(None, vec![vector(0), vector(1)])],
        );
        put(
            &mut scan,
            dir.path(),
            "repeats.mp4",
            vec![(Some(2.), vec![vector(0)]), (Some(6.), vec![vector(0)])],
        );
        scan.index.rename(1, "Mira").unwrap();

        let mut ambiguous = vector(0);
        ambiguous.vector[1] = 1.;
        ambiguous.bounds = [0.5, 0.3, 0.2, 0.2];
        let mut unmatched = vector(2);
        unmatched.bounds = [-0.1, 0.5, 0.2, 0.2];
        let mut faces = reference_detections(vec![unmatched, ambiguous, vector(1)]);
        let index = Index::read_only(dir.path()).unwrap().unwrap();
        index.match_detections(&options, &mut faces).unwrap();
        let detections: Vec<_> = faces.into_iter().map(|(_, face)| face).collect();
        assert_eq!(detections.len(), 3);
        assert_eq!(detections[0].candidates[0].id, 2);
        assert_eq!(detections[0].candidates.len(), 1);
        let candidates = &detections[1].candidates;
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].name.as_deref(), Some("Mira"));
        assert_eq!(candidates[0].files, 2);
        assert_eq!(candidates[1].files, 1);
        assert!(candidates[0].similarity > MATCH);
        assert_eq!(detections[2].bounds[0], 0.);
        assert!(detections[2].candidates.is_empty());
        assert!(index.rename(1, "Read-only").is_err());
        assert_eq!(scan.index.stats(&options).unwrap().faces, 4);
    }

    #[test]
    fn file_faces_lists_stored_boxes_and_respects_the_live_scope() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        let mut second = vector(1);
        second.bounds = [0.45, 0.6, 0.25, 0.3];
        let file = put(
            &mut scan,
            dir.path(),
            "pair.jpg",
            vec![(None, vec![vector(0), second])],
        );
        scan.index.rename(1, "Mira").unwrap();
        let index = Index::read_only(dir.path()).unwrap().unwrap();
        let faces = index.file_faces(&options, Path::new(&file)).unwrap();
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].name.as_deref(), Some("Mira"));
        for (actual, expected) in faces[0].bounds.into_iter().zip([0.1, 0.2, 0.3, 0.4]) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
        assert_eq!(faces[1].name, None);
        assert!((faces[1].bounds[1] - 0.6).abs() < 1e-6);

        options.enabled = false;
        assert!(index.file_faces(&options, Path::new(&file)).unwrap().is_empty());
        options.enabled = true;
        options.excluded.push(dir.path().to_path_buf());
        assert!(index.file_faces(&options, Path::new(&file)).unwrap().is_empty());
    }

    #[test]
    fn image_search_uses_only_eligible_observations_and_limits_ambiguous_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = settings(dir.path());
        let mut scan = Scan::open(dir.path(), options.clone()).unwrap();
        let revoked = dir.path().join("revoked");
        fs::create_dir(&revoked).unwrap();
        put(
            &mut scan,
            &revoked,
            "old.jpg",
            vec![(None, vec![vector(0)])],
        );
        // The first observation is the representative, but will be outside the live scope.
        let mut partial = vector(0);
        partial.vector[0] = 0.6;
        partial.vector[1] = 0.8;
        put(
            &mut scan,
            dir.path(),
            "current.jpg",
            vec![(None, vec![partial])],
        );
        let all = vec![vector(0); 5];
        let removed = put(&mut scan, dir.path(), "deleted.jpg", vec![(None, all)]);
        fs::remove_file(removed).unwrap();

        options.excluded.push(revoked);
        let mut faces = reference_detections(vec![vector(0)]);
        scan.index.match_detections(&options, &mut faces).unwrap();
        let only = &faces[0].1.candidates;
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].files, 1);
        assert!((only[0].similarity - 0.6).abs() < 0.0001);

        let all = vec![vector(0); 5];
        put(
            &mut scan,
            dir.path(),
            "current-ambiguous.jpg",
            vec![(None, all)],
        );
        let mut faces = reference_detections(vec![vector(0)]);
        scan.index.match_detections(&options, &mut faces).unwrap();
        let top = &faces[0].1.candidates;
        assert_eq!(top.len(), MAX_FACE_CANDIDATES);
        assert!(top.iter().all(|candidate| candidate.similarity == 1.));
        assert!(top.windows(2).all(|pair| pair[0].id < pair[1].id));
    }

    #[test]
    fn image_search_validates_the_master_switch_and_input_before_loading_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("picture.ppm");
        fs::write(&image, b"P6\n9000 4000\n255\n").unwrap();
        assert!(check_reference_image(&image)
            .unwrap_err()
            .to_string()
            .contains("dimensions"));
        assert!(check_reference_image(Path::new("picture.png")).is_err());
        assert!(check_reference_image(dir.path()).is_err());
        assert!(match_image(dir.path(), &Settings::default(), &image)
            .unwrap_err()
            .to_string()
            .contains("Face search is off"));
        assert!(reference_detections(Vec::new()).is_empty());
        assert!(!dir.path().join(FILE).exists());
    }
}
