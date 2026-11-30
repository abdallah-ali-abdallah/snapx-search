//! Bounded crops for design sheets whose labels disappear when the entire page is fit to a thumbnail.
use std::path::Path;

use crate::{ocr, tools};

#[derive(Clone, Debug)]
pub struct Region {
    /// Long-edge raster scale, then the top-left crop in pixels at that scale.
    pub crop: [u32; 5],
    pub text: String,
}

fn crops(width: u32, height: u32) -> Vec<[u32; 5]> {
    const TILE: u32 = 1400;
    const STRIDE: u32 = 1280;
    let short = width.min(height);
    let long = width.max(height);
    if short == 0 || long == 0 { return Vec::new(); }
    let scale = (u64::from(long) * 1200 / u64::from(short)).clamp(2400, 18000) as u32;
    let scaled = |size| ((u64::from(size) * u64::from(scale) / u64::from(long)) as u32).max(1);
    let (width, height) = (scaled(width), scaled(height));
    let offsets = |length: u32| {
        let last = length.saturating_sub(TILE);
        let mut starts: Vec<_> = (0..last).step_by(STRIDE as usize).collect();
        starts.push(last);
        starts
    };
    let mut result = Vec::new();
    for y in offsets(height) {
        for x in offsets(width) {
            result.push([scale, x, y, width.min(TILE), height.min(TILE)]);
        }
    }
    result
}

pub fn read(path: &Path, number: usize, thumbnail: &Path, folder: &Path, damaged: bool, sparse: bool) -> Vec<Region> {
    if !(damaged || sparse) || !ocr::config().enabled { return Vec::new(); }
    let Ok((w, h)) = ::image::image_dimensions(thumbnail) else { return Vec::new() };
    if !damaged && w.max(h) < 3 * w.min(h) { return Vec::new(); }
    let base = folder.join(uuid::Uuid::new_v4().to_string());
    let png = base.with_extension("png");
    let number = number.to_string();
    let mut seen = std::collections::HashSet::new();
    let mut regions = Vec::new();
    for crop @ [scale, x, y, width, height] in crops(w, h) {
        let rendered = tools::run("pdftoppm", &["-f", &number, "-l", &number, "-singlefile", "-png",
            "-scale-to", &scale.to_string(), "-x", &x.to_string(), "-y", &y.to_string(),
            "-W", &width.to_string(), "-H", &height.to_string(), &path.to_string_lossy(), &base.to_string_lossy()]);
        if rendered.is_ok_and(|output| output.ok()) {
            let found = ocr::pdf_text(&png);
            let text = found.lines().map(str::trim).filter(|line| !line.is_empty() && seen.insert(line.to_string()))
                .collect::<Vec<_>>().join("\n");
            if !text.is_empty() { regions.push(Region { crop, text }); }
        }
        let _ = std::fs::remove_file(&png);
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn giant_portrait_is_covered_with_overlapping_bounded_tiles() {
        let tiles = crops(89, 1400);
        assert!((2..=16).contains(&tiles.len()));
        assert!(tiles.iter().all(|t| t[3] <= 1400 && t[4] <= 1400));
        assert_eq!(tiles[0][2], 0);
        let last = tiles.last().unwrap();
        assert_eq!(last[2] + last[4], last[0]);
        assert!(tiles.windows(2).all(|ts| ts[0][2] + ts[0][4] > ts[1][2]));
    }
}
