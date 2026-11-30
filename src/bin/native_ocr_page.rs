//! Bounded experimental pipeline over already detected axis-aligned regions.
use anyhow::{bail, Result};
use image::RgbImage;
use serde::Serialize;
use super::detection::Region;

const MAX_LINES: usize = 32;
const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Serialize)]
pub struct Line { pub region: Region, pub text: String }
#[derive(Serialize)]
pub struct Page { pub lines: Vec<Line>, pub text: String, pub truncated: bool }

/// Retry only very weak nonempty results; preserve ordinary straight-text results unchanged.
pub fn should_retry(page: &Page) -> bool {
    !page.lines.is_empty() && !page.text.trim().is_empty() && page.text.chars().filter(|c| c.is_alphanumeric()).take(2).count() < 2
}

/// Rotation recovery is intentionally limited to lines with at least two ASCII letters/digits.
/// This avoids accepting many non-text detections from sideways page decorations.
pub fn retain_latin_retry_lines(page: &mut Page) {
    page.lines.retain(|line| line.text.chars().filter(|c| c.is_ascii_alphanumeric()).take(2).count() >= 2);
    page.text = page.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
}

pub fn is_better(candidate: &Page, current: &Page) -> bool {
    let score = |page: &Page| page.text.chars().filter(|c| c.is_alphanumeric()).take(256).count();
    let candidate_score = score(candidate);
    let mut run = 0usize;
    let has_word = candidate.text.chars().any(|c| {
        if c.is_ascii_alphanumeric() { run += 1; } else { run = 0; }
        run >= 4
    });
    has_word && candidate_score > score(current)
}

/// Map a rotated-image rectangle back to the original image coordinates.
pub fn unrotate(region: &Region, rotation: u16, original: (u32, u32)) -> Result<Region> {
    let right=region.x.checked_add(region.width).ok_or_else(|| anyhow::anyhow!("invalid region"))?;
    let bottom=region.y.checked_add(region.height).ok_or_else(|| anyhow::anyhow!("invalid region"))?;
    if region.width==0 || region.height==0 || right>original.1 || bottom>original.0 { bail!("invalid rotated region"); }
    match rotation {
        90 => Ok(Region { x:region.y, y:original.1-right, width:region.height, height:region.width }),
        270 => Ok(Region { x:original.0-bottom, y:region.x, width:region.height, height:region.width }),
        _ => bail!("unsupported rotation"),
    }
}

fn crop(image: &RgbImage, region: &Region) -> Result<RgbImage> {
    let right = region.x.checked_add(region.width).ok_or_else(|| anyhow::anyhow!("invalid region"))?;
    let bottom = region.y.checked_add(region.height).ok_or_else(|| anyhow::anyhow!("invalid region"))?;
    if region.width == 0 || region.height == 0 || right > image.width() || bottom > image.height() { bail!("invalid region"); }
    Ok(image::imageops::crop_imm(image, region.x, region.y, region.width, region.height).to_image())
}

/// The callback receives one bounded crop at a time. Output is capped across all lines.
pub fn recognize(image: &RgbImage, regions: &[Region], mut line: impl FnMut(&RgbImage) -> Result<String>) -> Result<Page> {
    let mut lines = Vec::new(); let mut text = String::new();
    for region in regions.iter().take(MAX_LINES) {
        let result = line(&crop(image, region)?)?;
        let separator = usize::from(!text.is_empty());
        if text.len().checked_add(separator).and_then(|len| len.checked_add(result.len())).is_none_or(|len| len > MAX_TEXT_BYTES) { bail!("page OCR output too large"); }
        if separator != 0 { text.push('\n'); }
        text.push_str(&result);
        lines.push(Line { region: region.clone(), text: result });
    }
    Ok(Page { lines, text, truncated: regions.len() > MAX_LINES })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_retry_preserves_strong_results_and_maps_coordinates() {
        let mk = |text: &str| Page { lines: vec![Line { region: Region{x:0,y:0,width:1,height:1}, text:text.into() }], text:text.into(), truncated:false };
        assert!(!should_retry(&mk("Hello 123")));
        assert!(should_retry(&mk("-")));
        assert!(!should_retry(&Page { lines:vec![], text:String::new(), truncated:false }));
        assert!(!should_retry(&mk("")));
        let mut noisy = Page { lines: vec![Line {region:Region{x:0,y:0,width:1,height:1},text:"華".into()}, Line {region:Region{x:1,y:0,width:1,height:1},text:"Rotate 123".into()}], text:"華\nRotate 123".into(), truncated:false };
        retain_latin_retry_lines(&mut noisy);
        assert_eq!(noisy.text, "Rotate 123");
        assert_eq!(noisy.lines.len(),1);
        assert!(is_better(&mk("Rotate 123"), &mk("-")));
        assert!(!is_better(&mk("a"), &mk("-")));
        let region=Region{x:10,y:20,width:30,height:40};
        assert_eq!(unrotate(&region,90,(200,100)).unwrap(),Region{x:20,y:60,width:40,height:30});
        assert_eq!(unrotate(&region,270,(200,100)).unwrap(),Region{x:140,y:10,width:40,height:30});
        assert!(unrotate(&Region{x:99,y:0,width:2,height:1},90,(200,100)).is_err());
    }

    #[test]
    fn crops_in_order_and_limits_lines() {
        let mut image=RgbImage::from_pixel(10, 8, image::Rgb([0,0,0]));
        image.put_pixel(2, 3, image::Rgb([1,2,3]));
        let regions=vec![Region{x:2,y:3,width:2,height:2}; 33];
        let mut calls=0;
        let page=recognize(&image,&regions,|crop| { calls+=1; assert_eq!(crop.dimensions(),(2,2)); assert_eq!(crop.get_pixel(0,0).0,[1,2,3]); Ok("word".into()) }).unwrap();
        assert_eq!(calls,32); assert_eq!(page.lines.len(),32); assert!(page.truncated);
        assert_eq!(page.text.lines().count(),32);
    }
    #[test]
    fn rejects_invalid_rectangles_and_oversized_results() {
        let image=RgbImage::new(4,4);
        for region in [Region{x:4,y:0,width:1,height:1}, Region{x:u32::MAX,y:0,width:2,height:1}, Region{x:0,y:0,width:0,height:1}] {
            assert!(recognize(&image,&[region],|_| Ok(String::new())).is_err());
        }
        let region=Region{x:0,y:0,width:1,height:1};
        assert!(recognize(&image,&[region],|_| Ok("x".repeat(MAX_TEXT_BYTES+1))).is_err());
    }
}
