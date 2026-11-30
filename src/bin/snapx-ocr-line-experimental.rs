//! Experimental isolated PP-OCR line recognizer. Not used by indexing or the normal OCR helper.
use std::{io::Read, path::Path, time::Duration};
use anyhow::{bail, Context, Result};
use ndarray::Array4;
#[path = "native_ocr_detection.rs"]
mod detection;
#[path = "native_ocr_page.rs"]
mod page;
#[path = "native_ocr_arabic.rs"]
mod arabic;

const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MODEL_BYTES: u64 = 512 * 1024 * 1024;
const HEIGHT: u32 = 48;
const MAX_WIDTH: u32 = 1024;

/// This process handles one local line only. Kernel limits bound memory and wall time even in native code.
fn set_limits() -> Result<()> {
    let memory = libc::rlimit { rlim_cur: 2 * 1024 * 1024 * 1024, rlim_max: 2 * 1024 * 1024 * 1024 };
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &memory) } != 0 { return Err(std::io::Error::last_os_error().into()); }
    unsafe {
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        libc::alarm(Duration::from_secs(20).as_secs() as u32);
    }
    Ok(())
}

fn checked_file(path: &Path, max: u64) -> Result<()> {
    let info = std::fs::metadata(path)?;
    if !info.is_file() || info.len() > max { bail!("invalid or oversized file"); }
    Ok(())
}

fn load_image(path: &Path) -> Result<image::RgbImage> {
    checked_file(path, MAX_IMAGE_BYTES)?;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES { bail!("image file exceeds limit"); }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096); limits.max_image_height = Some(4096); limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.to_rgb8();
    let (width,height) = image.dimensions();
    if width == 0 || height == 0 || u64::from(width)*u64::from(height) > 8_000_000 { bail!("image dimensions exceed limit"); }
    Ok(image)
}

#[cfg(test)]
fn image_tensor(path: &Path) -> Result<Array4<f32>> {
    let image = load_image(path)?;
    line_tensor(&image)
}

fn line_tensor(image: &image::RgbImage) -> Result<Array4<f32>> {
    let (width,height) = image.dimensions();
    if width == 0 || height == 0 { bail!("invalid line dimensions"); }
    let scaled = ((u64::from(width)*u64::from(HEIGHT) + u64::from(height)-1)/u64::from(height)).clamp(1, u64::from(MAX_WIDTH)) as u32;
    let padded = scaled.max(320);
    let image = image::imageops::resize(image, scaled, HEIGHT, image::imageops::FilterType::Triangle);
    let mut tensor = Array4::<f32>::zeros((1,3,HEIGHT as usize,padded as usize));
    for (x,y,pixel) in image.enumerate_pixels() {
        for c in 0..3 { tensor[[0,c,y as usize,x as usize]] = pixel.0[2-c] as f32 / 127.5 - 1.0; }
    }
    Ok(tensor)
}

fn decode_rows(rows: impl IntoIterator<Item=Vec<f32>>, dictionary: &[&str]) -> Result<String> {
    let mut output = String::new(); let mut previous = usize::MAX;
    for row in rows {
        if row.len() != dictionary.len() + 2 { bail!("recognizer output does not match its dictionary"); }
        let index = row.iter().enumerate().filter(|(_,x)| x.is_finite()).max_by(|a,b| a.1.total_cmp(b.1)).map(|(i,_)|i).context("non-finite recognizer output")?;
        if index != previous && index != 0 {
            if index == dictionary.len()+1 { output.push(' '); } else { output.push_str(dictionary[index-1]); }
        }
        previous = index;
        if output.len() > 64 * 1024 { bail!("recognizer output too large"); }
    }
    Ok(output)
}

fn load_session(path: &Path) -> Result<ort::session::Session> {
    let session = ort::session::Session::builder()?.with_intra_threads(2)?.commit_from_file(path)?;
    if session.inputs.len() != 1 || session.outputs.len() != 1 { bail!("expected a single-input, single-output OCR model"); }
    Ok(session)
}

fn detect_regions(session: &ort::session::Session, image: &image::RgbImage) -> Result<Vec<detection::Region>> {
    let input = detection::tensor(image)?;
    let outputs = session.run(ort::inputs![input]?)?;
    let output = outputs[0].try_extract_tensor::<f32>()?;
    let shape = output.shape();
    if shape.len() != 4 || shape[0] != 1 || shape[1] != 1 || shape[2] > 1280 || shape[3] > 1280 { bail!("unexpected detector output shape"); }
    let values: Vec<f32> = output.iter().copied().collect();
    detection::regions(&values, shape[3], shape[2], image.dimensions())
}

fn recognize_line(session: &ort::session::Session, image: &image::RgbImage, dictionary: &[&str]) -> Result<String> {
    let input = line_tensor(image)?;
    let outputs = session.run(ort::inputs![input]?)?;
    let output = outputs[0].try_extract_tensor::<f32>()?;
    let shape = output.shape();
    if shape.len() != 3 || shape[0] != 1 || shape[1] > 512 || shape[2] != dictionary.len() + 2 || shape[1].saturating_mul(shape[2]) > 8_000_000 { bail!("unexpected recognizer output shape"); }
    let batch = output.index_axis(ndarray::Axis(0),0);
    decode_rows(batch.outer_iter().map(|row| row.iter().copied().collect::<Vec<_>>()), dictionary)
}

fn run() -> Result<()> {
    let started = std::time::Instant::now();
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let mode = if args.first().is_some_and(|arg| arg == "--detect") { args.remove(0); "detect" }
        else if args.first().is_some_and(|arg| arg == "--page") { args.remove(0); "page" } else { "line" };
    let arabic_data = if mode == "page" && args.first().is_some_and(|arg| arg == "--arabic-tessdata") {
        if args.len() < 2 { bail!("--arabic-tessdata requires a directory"); }
        args.remove(0); Some(args.remove(0))
    } else { None };
    if args.len() != if mode == "page" { 4 } else { 3 } {
        bail!("usage: snapx-ocr-line-experimental [--detect] RUNTIME MODEL IMAGE | --page [--arabic-tessdata DIR] RUNTIME DETECTOR RECOGNIZER IMAGE");
    }
    let runtime = Path::new(&args[0]); let first_model = Path::new(&args[1]);
    let image_path = Path::new(if mode == "page" { &args[3] } else { &args[2] });
    set_limits()?;
    checked_file(runtime, MAX_MODEL_BYTES)?; checked_file(first_model, MAX_MODEL_BYTES)?;
    if mode == "page" { checked_file(Path::new(&args[2]), MAX_MODEL_BYTES)?; }
    let image = load_image(image_path)?;
    ort::init_from(runtime.to_str().context("runtime library path must be UTF-8")?).commit()?;
    let session = load_session(first_model)?;
    if mode == "detect" {
        let regions = detect_regions(&session, &image)?;
        println!("{}", serde_json::json!({"regions": regions, "experimental": true, "scope": "axis-aligned detection only"}));
    } else if mode == "page" {
        let regions = detect_regions(&session, &image)?;
        let recognizer = load_session(Path::new(&args[2]))?;
        let metadata = recognizer.metadata()?.custom("character")?.context("model has no character dictionary")?;
        if metadata.len() > 1024 * 1024 { bail!("dictionary too large"); }
        let dictionary: Vec<_> = metadata.lines().collect();
        if dictionary.is_empty() || dictionary.len() > 100_000 { bail!("invalid character dictionary"); }
        let mut page = page::recognize(&image, &regions, |crop| recognize_line(&recognizer, crop, &dictionary))?;
        let mut rotation = 0u16;
        if page::should_retry(&page) {
            for angle in [90u16, 270] {
                // Reserve most of the hard deadline for a single inference already in progress.
                if started.elapsed() >= Duration::from_secs(8) { break; }
                let rotated = if angle == 90 { image::imageops::rotate90(&image) } else { image::imageops::rotate270(&image) };
                let Ok(regions) = detect_regions(&session, &rotated) else { continue };
                let Ok(mut candidate) = page::recognize(&rotated, &regions, |crop| recognize_line(&recognizer, crop, &dictionary)) else { continue };
                page::retain_latin_retry_lines(&mut candidate);
                if page::is_better(&candidate, &page) {
                    let mut valid = true;
                    for line in &mut candidate.lines {
                        match page::unrotate(&line.region, angle, image.dimensions()) {
                            Ok(region) => line.region = region,
                            Err(_) => { valid = false; break; }
                        }
                    }
                    if valid { page = candidate; rotation = angle; }
                }
            }
        }
        let mut arabic_added = false;
        if let Some(directory) = arabic_data.as_ref() {
            let remaining = Duration::from_secs(19).checked_sub(started.elapsed()).context("insufficient time for Arabic OCR")?;
            let text = arabic::read(image_path, Path::new(directory), remaining.min(Duration::from_secs(8)))?;
            arabic_added = arabic::useful(text.trim());
            page.text = arabic::combine(&page.text, &text)?;
        }
        println!("{}", serde_json::json!({"result": page, "rotation_applied": rotation, "arabic_appended_without_boxes": arabic_added, "experimental": true, "scope": "axis-aligned page prototype"}));
    } else {
        let metadata = session.metadata()?.custom("character")?.context("model has no character dictionary")?;
        if metadata.len() > 1024 * 1024 { bail!("dictionary too large"); }
        let dictionary: Vec<_> = metadata.lines().collect();
        if dictionary.is_empty() || dictionary.len() > 100_000 { bail!("invalid character dictionary"); }
        println!("{}", serde_json::json!({"text": recognize_line(&session, &image, &dictionary)?, "experimental": true, "scope": "single cropped line"}));
    }
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("experimental OCR: {error:#}"); std::process::exit(1); } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_input_checks_size_and_dimensions() {
        use image::ImageEncoder;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("line.png");
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&[255; 12], 2, 2, image::ExtendedColorType::Rgb8).unwrap();
        std::fs::write(&path, png).unwrap();
        assert_eq!(image_tensor(&path).unwrap().shape(), &[1,3,48,320]);
        std::fs::write(&path, vec![0; MAX_IMAGE_BYTES as usize + 1]).unwrap();
        assert!(image_tensor(&path).is_err());
        std::fs::write(&path, b"invalid image").unwrap();
        assert!(image_tensor(&path).is_err());
    }

    #[test]
    fn ctc_decoding_skips_blank_and_collapses_repeats() {
        let d = ["A", "ب"];
        let rows = vec![vec![0.,1.,0.,0.],vec![0.,1.,0.,0.],vec![1.,0.,0.,0.],vec![0.,1.,0.,0.],vec![0.,0.,1.,0.],vec![0.,0.,0.,1.]];
        assert_eq!(decode_rows(rows, &d).unwrap(), "AAب ");
        assert!(decode_rows(vec![vec![0.,1.]], &d).is_err());
    }
}
