//! Bounded experimental axis-aligned text detection; not a RapidOCR parity implementation.
use anyhow::{bail, Result};
use image::RgbImage;
use ndarray::Array4;
use serde::Serialize;

const MAX_SIDE: u32 = 1280;
const MAX_MAP: usize = (MAX_SIDE as usize) * (MAX_SIDE as usize);
const MAX_REGIONS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Region { pub x: u32, pub y: u32, pub width: u32, pub height: u32 }

/// Resize to model-compatible multiples of 32, with a strict maximum input side.
pub fn tensor(image: &RgbImage) -> Result<Array4<f32>> {
    let (w,h) = image.dimensions();
    if w == 0 || h == 0 || u64::from(w)*u64::from(h) > 8_000_000 { bail!("invalid page dimensions"); }
    let max = w.max(h) as f64; let min = w.min(h) as f64;
    let scale = (736.0 / min).max(1.0).min(MAX_SIDE as f64 / max);
    let rounded = |n: u32| -> u32 { (((n as f64 * scale / 32.0).round() as u32).max(1) * 32).min(MAX_SIDE) };
    let (width,height) = (rounded(w), rounded(h));
    let resized = image::imageops::resize(image, width, height, image::imageops::FilterType::Triangle);
    let mut out = Array4::zeros((1,3,height as usize,width as usize));
    for (x,y,pixel) in resized.enumerate_pixels() {
        for c in 0..3 { out[[0,c,y as usize,x as usize]] = pixel.0[2-c] as f32 / 127.5 - 1.0; }
    }
    Ok(out)
}

/// Approximate detector postprocessing: connected positive pixels, axis-aligned bounds, no deskew.
/// This intentionally does not claim the contour expansion/rotation behavior of RapidOCR.
pub fn regions(values: &[f32], width: usize, height: usize, original: (u32,u32)) -> Result<Vec<Region>> {
    let count = width.checked_mul(height).ok_or_else(|| anyhow::anyhow!("invalid detection map"))?;
    if width == 0 || height == 0 || count > MAX_MAP || values.len() != count || original.0 == 0 || original.1 == 0 { bail!("invalid detection map"); }
    let mut visited = vec![false; count]; let mut queue = Vec::<usize>::new(); let mut out = Vec::new();
    for seed in 0..count {
        if visited[seed] || !values[seed].is_finite() || values[seed] <= 0.3 { continue; }
        visited[seed] = true; queue.clear(); queue.push(seed);
        let (mut x0,mut x1,mut y0,mut y1)=(seed%width,seed%width,seed/width,seed/width);
        let (mut sum,mut pos)=(0.0f64,0usize);
        while pos < queue.len() {
            let index=queue[pos]; pos+=1; let x=index%width; let y=index/width;
            sum += f64::from(values[index]); x0=x0.min(x); x1=x1.max(x); y0=y0.min(y); y1=y1.max(y);
            for ny in y.saturating_sub(1)..=(y+1).min(height-1) {
                for nx in x.saturating_sub(1)..=(x+1).min(width-1) {
                    let next=ny*width+nx;
                    if !visited[next] && values[next].is_finite() && values[next] > 0.3 { visited[next]=true; queue.push(next); }
                }
            }
        }
        if x1-x0+1 < 3 || y1-y0+1 < 3 || sum / (queue.len() as f64) < 0.5 { continue; }
        let margin=((y1-y0+1)/2).max(1); x0=x0.saturating_sub(margin); y0=y0.saturating_sub(margin); x1=(x1+margin).min(width-1); y1=(y1+margin).min(height-1);
        let left=(x0 as u64 * original.0 as u64 / width as u64) as u32;
        let top=(y0 as u64 * original.1 as u64 / height as u64) as u32;
        let right=(((x1+1) as u64 * original.0 as u64 + width as u64-1)/width as u64).min(original.0 as u64) as u32;
        let bottom=(((y1+1) as u64 * original.1 as u64 + height as u64-1)/height as u64).min(original.1 as u64) as u32;
        out.push(Region { x:left,y:top,width:right-left,height:bottom-top });
        if out.len() == MAX_REGIONS { break; }
    }
    out.sort_by_key(|region| (region.y,region.x)); Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_bounded_components_and_invalid_maps() {
        let mut map=vec![0.0; 20*12];
        for y in 2..5 { for x in 3..8 { map[y*20+x]=0.9; } }
        for y in 7..10 { for x in 12..17 { map[y*20+x]=0.8; } }
        let found=regions(&map,20,12,(200,120)).unwrap();
        assert_eq!(found, vec![Region{x:20,y:10,width:70,height:50},Region{x:110,y:60,width:70,height:50}]);
        assert!(regions(&map,usize::MAX,12,(200,120)).is_err());
        assert!(regions(&map,20,11,(200,120)).is_err());
        assert!(regions(&vec![f32::NAN;20*12],20,12,(200,120)).unwrap().is_empty());
    }
    #[test]
    fn region_count_is_capped() {
        let mut map=vec![0.0; 80*80];
        for y in (0..80).step_by(5) { for x in (0..80).step_by(5) {
            for dy in 0..3 { for dx in 0..3 { map[(y+dy)*80+x+dx]=0.9; } }
        } }
        assert_eq!(regions(&map,80,80,(80,80)).unwrap().len(),100);
    }
    #[test]
    fn input_tensor_is_bounded_and_aligned() {
        let image=RgbImage::from_pixel(2000,1000,image::Rgb([0,127,255]));
        let input=tensor(&image).unwrap(); let shape=input.shape();
        assert_eq!(shape[0..2],[1,3]); assert!(shape[2]<=1280 && shape[3]<=1280);
        assert_eq!(shape[2]%32,0); assert_eq!(shape[3]%32,0);
        assert!((input[[0,0,0,0]]-1.0).abs()<0.001);
    }
}
