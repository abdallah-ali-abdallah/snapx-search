//! A picture used as the search query: the file the model reads, its vector, and how close is close enough.
//!
//! The index embeds pictures at the photo budget (140 vision tokens) or the screenshot/page budget (280); a pasted
//! picture at 140 still matches the 280 vectors (the same scene at another token budget scores ≥ 0.95), and 140 is
//! three times faster on the CPU. Image vectors sit close together (two unrelated pictures score ~0.7–0.8 for this
//! model), so a fixed z gate alone is not enough to call something a strong match: `strong_matches` also asks the
//! best matches to be close to the top one and above that baseline.

use std::path::Path;

use crate::embed::Embedder;
use crate::vectors::DIMENSION;

/// Vision soft tokens for a pasted picture: the photo budget the index uses for ordinary images.
pub const BUDGET: u32 = 140;

/// A pasted picture larger than this is not a search query (and decodes too slowly to be one).
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Accepted query formats. HEIC/HEIF are converted before reaching the model.
const EXTENSIONS: [&str; 9] = ["png", "jpg", "jpeg", "jfif", "webp", "bmp", "gif", "heic", "heif"];

/// The picture the model can read, or why it can't (a message for the user).
pub fn check(path: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|error| format!("can't read {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("not a file: {}", path.display()));
    }
    if metadata.len() > MAX_BYTES {
        return Err(format!("picture is too large ({} MB, at most {} MB)",
                           metadata.len() / (1024 * 1024), MAX_BYTES / (1024 * 1024)));
    }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
    if !EXTENSIONS.contains(&extension.as_str()) {
        return Err(format!("the model reads png, jpg, jpeg, webp, bmp, gif, heic and heif pictures, not “{extension}”"));
    }
    Ok(())
}

/// Bounded thumbnail for a selected query file. The returned dimensions describe the source.
pub fn thumbnail(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    check(path)?;
    let converted = if crate::image::is_heif(path) {
        Some(crate::image::prepare_heif(path, 1600, crate::image::HEIF_REFERENCE_LIMITS,
            &std::sync::atomic::AtomicBool::new(false)).map_err(|error| error.to_string())?)
    } else { None };
    let source = converted.as_ref().map_or(path, |image| image.path.as_path());
    let reader = ::image::ImageReader::open(source).map_err(|error| error.to_string())?
        .with_guessed_format().map_err(|error| error.to_string())?;
    let (width, height) = reader.into_dimensions().map_err(|error| format!("can't read picture dimensions: {error}"))?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 || u64::from(width) * u64::from(height) > 32_000_000 {
        return Err("picture dimensions exceed the search limit".into());
    }
    let mut reader = ::image::ImageReader::open(source).map_err(|error| error.to_string())?
        .with_guessed_format().map_err(|error| error.to_string())?;
    let mut limits = ::image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let bitmap = reader.decode().map_err(|error| format!("can't decode picture: {error}"))?;
    let mut output = std::io::Cursor::new(Vec::new());
    bitmap.thumbnail(160, 160).write_to(&mut output, ::image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    let (width, height) = converted.as_ref().map_or((width, height), |image| (image.width, image.height));
    Ok((output.into_inner(), width, height))
}

/// One vector for the picture, or why the model couldn't make one.
pub fn embed(embedder: &mut dyn Embedder, path: &Path) -> Result<Vec<f32>, String> {
    check(path)?;
    let converted = if crate::image::is_heif(path) {
        Some(crate::image::prepare_heif(path, 1024, crate::image::HEIF_REFERENCE_LIMITS,
             &std::sync::atomic::AtomicBool::new(false)).map_err(|error| error.to_string())?)
    } else {
        None
    };
    let path = converted.as_ref().map_or(path, |image| image.path.as_path()).to_string_lossy().into_owned();
    let embedding = embedder
        .embed_images(std::slice::from_ref(&path), BUDGET)
        .map_err(|error| error.to_string())?
        .into_iter()
        .next()
        .ok_or_else(|| "the model returned no vector".to_string())?;
    match embedding.vector {
        Some(vector) if vector.len() == DIMENSION => Ok(vector),
        Some(vector) => Err(format!("the model returned {} values, not {DIMENSION}", vector.len())),
        None => Err(embedding.error.unwrap_or_else(|| "the model couldn't read this picture".into())),
    }
}

/// Calibration for calling a visual match strong.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrongPolicy {
    /// Absolute cosine floor. `NEG_INFINITY` means derive one from the scores.
    pub floor: f64,
    /// A strong match must be within this fraction of the best score.
    pub top_ratio: f64,
    /// Robust fallback: median + k * MAD of the scores below the top.
    pub robust_k: f64,
}

impl StrongPolicy {
    /// The calibration measured for EmbeddingGemma 2: unrelated pictures sit
    /// around 0.8, and the same scene at another token budget scores >= 0.95.
    pub const EMBEDDINGGEMMA_2: Self = Self {
        floor: 0.82,
        top_ratio: 0.95,
        robust_k: 3.0,
    };

    pub const fn robust() -> Self {
        Self {
            floor: f64::NEG_INFINITY,
            top_ratio: 0.95,
            robust_k: 3.0,
        }
    }
}

/// Pick the calibration for the model that produced the indexed vectors.
/// Unknown models use a distribution-derived floor instead of a number that
/// belonged to another model.
pub fn policy_for(vector_source: Option<&str>) -> StrongPolicy {
    match vector_source {
        Some(source) if source.to_ascii_lowercase().contains("embeddinggemma-2") => {
            StrongPolicy::EMBEDDINGGEMMA_2
        }
        _ => StrongPolicy::robust(),
    }
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    Some(if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    })
}

/// How many leading visual matches are strong. The list must be ordered by
/// cosine descending; the rest are still listed under weaker matches.
pub fn strong_matches(cosines: &[f64], policy: StrongPolicy) -> usize {
    let mut scores: Vec<f64> = cosines
        .iter()
        .copied()
        .filter(|cosine| cosine.is_finite())
        .collect();
    scores.sort_by(|a, b| b.total_cmp(a));
    let Some(&top) = scores.first() else { return 0 };
    let mut floor = top * policy.top_ratio;
    if policy.floor.is_finite() {
        floor = floor.max(policy.floor);
    } else if scores.len() >= 3 {
        // Leave the top out: including it inflates the spread when one real
        // match stands far above an unrelated cluster.
        let tail = &scores[1..];
        if let Some(center) = median(tail) {
            let deviations: Vec<f64> = tail.iter().map(|score| (score - center).abs()).collect();
            if let Some(spread) = median(&deviations) {
                floor = floor.max(center + policy.robust_k * spread);
            }
        }
    }
    scores.iter().take_while(|cosine| **cosine >= floor).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_readable_picture_files_pass() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("pasted.PNG");
        std::fs::File::create(&picture).unwrap().write_all(b"png bytes").unwrap();
        assert!(check(&picture).is_ok());
        assert!(check(&dir.path().join("missing.png")).is_err());
        assert!(check(dir.path()).is_err());
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not a picture").unwrap();
        assert!(check(&text).unwrap_err().contains("png, jpg"));
        let huge = dir.path().join("huge.jpg");
        std::fs::File::create(&huge).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(check(&huge).unwrap_err().contains("too large"));
    }

    #[test]
    fn strong_matches_need_to_be_close_to_the_top_and_above_the_baseline() {
        let calibrated = StrongPolicy::EMBEDDINGGEMMA_2;
        // The same picture, then a similar one, then unrelated pictures.
        assert_eq!(strong_matches(&[1.0, 0.97, 0.81, 0.76], calibrated), 2);
        // Nothing resembles the query: the best one is only a weak candidate.
        assert_eq!(strong_matches(&[0.79, 0.77, 0.74], calibrated), 0);
        // One clear match, one that trails by more than the margin.
        assert_eq!(strong_matches(&[0.93, 0.86, 0.85], calibrated), 1);
        assert_eq!(strong_matches(&[], calibrated), 0);
    }

    #[test]
    fn unknown_models_use_the_score_distribution_not_another_models_floor() {
        let robust = StrongPolicy::robust();
        assert_eq!(strong_matches(&[1.0, 0.97, 0.81, 0.76], robust), 2);
        assert_eq!(strong_matches(&[0.79, 0.77, 0.74], robust), 0);
        assert_eq!(strong_matches(&[0.93, 0.86, 0.85], robust), 1);
        assert_eq!(strong_matches(&[0.92, 0.81, 0.805, 0.80, 0.795], robust), 1);
        assert_eq!(strong_matches(&[0.83, 0.825, 0.82, 0.81, 0.805], robust), 0);
        assert_eq!(
            policy_for(Some("embeddinggemma-2@server llama-swap-http q8_0")),
            StrongPolicy::EMBEDDINGGEMMA_2
        );
        assert_eq!(policy_for(Some("other-model@server")), StrongPolicy::robust());
        assert_eq!(policy_for(None), StrongPolicy::robust());
    }
}
