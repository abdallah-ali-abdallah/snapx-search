//! Optional bounded Arabic Tesseract pass for the experimental OCR command.
use std::{ffi::OsStr, io::Read, path::Path, process::{Command, Stdio}, sync::mpsc, time::{Duration, Instant}};
use anyhow::{bail, Context, Result};

const MAX_OUTPUT: u64 = 64 * 1024;

/// Match the production Arabic acceptance filter without claiming language detection.
pub fn useful(text: &str) -> bool {
    text.chars().filter(|ch| matches!(*ch as u32, 0x0621..=0x063a | 0x0641..=0x064a)).take(3).count() >= 3
}

pub fn combine(native: &str, arabic: &str) -> Result<String> {
    let arabic = arabic.trim();
    let extra = if useful(arabic) { arabic } else { "" };
    let length = native.len().checked_add(extra.len()).and_then(|n| n.checked_add(usize::from(!native.is_empty() && !extra.is_empty()))).context("output too large")?;
    if length > MAX_OUTPUT as usize { bail!("combined OCR output exceeds 64 KiB"); }
    Ok(match (native.is_empty(), extra.is_empty()) {
        (true, _) => extra.to_string(), (_, true) => native.to_string(), _ => format!("{native}\n{extra}"),
    })
}

pub fn read(image: &Path, tessdata: &Path, timeout: Duration) -> Result<String> {
    let data = tessdata.canonicalize().context("Arabic tessdata directory unavailable")?;
    if !data.is_dir() { bail!("Arabic tessdata must be a directory"); }
    let model = std::fs::metadata(data.join("ara.traineddata")).context("Arabic model unavailable")?;
    if !model.is_file() || model.len() > 256 * 1024 * 1024 { bail!("invalid or oversized Arabic model"); }
    let image = image.canonicalize().context("OCR image unavailable")?;
    let args = [image.as_os_str(), OsStr::new("stdout"), OsStr::new("--tessdata-dir"), data.as_os_str(), OsStr::new("-l"), OsStr::new("ara"), OsStr::new("--psm"), OsStr::new("3")];
    let bytes = limited_command(OsStr::new("tesseract"), &args, MAX_OUTPUT, timeout)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_string())
}

fn limited_command(program: &OsStr, args: &[&OsStr], max: u64, timeout: Duration) -> Result<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // The Tesseract child must not outlive the alarm-limited parent.
    snapx::spawn_guard::configure_with_signal(&mut command, std::process::id(), false, libc::SIGKILL);
    let mut child = command.spawn().context("starting Tesseract")?;
    let Some(output) = child.stdout.take() else { let _ = child.kill(); let _ = child.wait(); bail!("Tesseract output unavailable") };
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || { let mut bytes=Vec::new(); let result=output.take(max+1).read_to_end(&mut bytes).map(|_|bytes); let _=sender.send(result); });
    let start=Instant::now();
    let bytes = match receiver.recv_timeout(timeout) {
        Ok(Ok(bytes)) if bytes.len() as u64 <= max => bytes,
        _ => { let _=child.kill(); let _=child.wait(); bail!("Tesseract output exceeded limits or timed out"); }
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(bytes),
            Ok(Some(_)) => bail!("Tesseract could not recognize the image"),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => { let _=child.kill(); let _=child.wait(); bail!("Tesseract timed out or failed"); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_and_combines_like_production() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(Path::new("/missing-image"), dir.path(), Duration::from_millis(50)).is_err());
        assert!(!useful("abc اب")); assert!(useful("مرحبا"));
        assert_eq!(combine("native", "مرحبا").unwrap(), "native\nمرحبا");
        assert_eq!(combine("", "مرحبا").unwrap(), "مرحبا");
        assert_eq!(combine("native", "abc").unwrap(), "native");
        assert!(combine(&"x".repeat(65536), "مرحبا").is_err());
    }
    #[test]
    fn subprocess_output_and_duration_are_bounded() {
        let sh=OsStr::new("sh");
        assert_eq!(limited_command(sh,&[OsStr::new("-c"),OsStr::new("printf hello")],5,Duration::from_secs(1)).unwrap(),b"hello");
        assert!(limited_command(sh,&[OsStr::new("-c"),OsStr::new("printf 123456")],5,Duration::from_secs(1)).is_err());
        assert!(limited_command(sh,&[OsStr::new("-c"),OsStr::new("exec sleep 5")],5,Duration::from_millis(50)).is_err());
    }
}
