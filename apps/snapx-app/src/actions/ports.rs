//! Only platform effects cross this boundary; arguments remain literal except explicit Shell actions.
use crate::quick::{apps::AppEntry, catalog, containers};
use anyhow::{bail, Context, Result};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct ActionPaths {
    pub clipboard_config: std::path::PathBuf,
    pub notes: std::path::PathBuf,
    pub events: std::path::PathBuf,
    pub reminders: std::path::PathBuf,
}
impl Default for ActionPaths {
    fn default() -> Self {
        Self {
            clipboard_config: crate::quick::clipboard::ClipboardConfig::path(),
            notes: crate::quick::notes::directory(),
            events: crate::quick::events::directory(),
            reminders: crate::quick::reminders::directory(),
        }
    }
}
pub trait ActionPorts {
    fn paths(&self) -> ActionPaths {
        ActionPaths::default()
    }
    fn export_backup(&mut self, _destination: &std::path::Path) -> Result<()> {
        bail!("backup service unavailable")
    }
    fn clipboard_open(&mut self) -> Result<()> {
        bail!("clipboard unavailable")
    }
    fn clipboard_read(&mut self) -> Result<String> {
        bail!("clipboard unavailable")
    }
    fn clipboard_write(&mut self, _text: String, _snippet: bool) -> Result<()> {
        bail!("clipboard unavailable")
    }
    fn restore_image(&mut self, _mime: &str, _data: Vec<u8>) -> Result<()> {
        bail!("clipboard image helper unavailable")
    }
    fn restore_files(&mut self, _files: Vec<String>) -> Result<()> {
        bail!("clipboard file helper unavailable")
    }
    fn open(&mut self, _target: &std::path::Path, _context: &str) -> Result<()> {
        bail!("opener unavailable")
    }
    fn launch_app(&mut self, _entry: &AppEntry, _files: &[std::path::PathBuf]) -> Result<()> {
        bail!("application launcher unavailable")
    }
    fn launch_setting(&mut self, _argv: &[String]) -> Result<()> {
        bail!("desktop settings launcher unavailable")
    }
    fn install(&mut self, _source: &catalog::Source, _package: &str, _remote: &str) -> Result<()> {
        bail!("package installer unavailable")
    }
    fn omarchy(&mut self, _id: &str, _fingerprint: &str) -> Result<()> {
        bail!("Omarchy unavailable")
    }
    fn system(&mut self, _id: &str) -> Result<()> {
        bail!("system integration unavailable")
    }
    fn shell(&mut self, _command: &str) -> Result<()> {
        bail!("terminal unavailable")
    }
    fn agent(&mut self, _prompt: &str) -> Result<()> {
        bail!("agent unavailable")
    }
    fn settings(&mut self) -> serde_json::Value {
        serde_json::Value::Null
    }
    fn container(
        &mut self,
        _engine: containers::Engine,
        _id: &str,
        _operation: containers::Operation,
        _shell: &str,
    ) -> Result<()> {
        bail!("container integration unavailable")
    }
    fn kill(&mut self, _pids: &[u32]) -> Result<usize> {
        bail!("process integration unavailable")
    }
    fn terminate(&mut self, _processes: &[(u32, u64)]) -> Result<usize> {
        bail!("process integration unavailable")
    }
}
#[derive(Default)]
pub struct NativePorts {
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    clipboard: Option<arboard::Clipboard>,
}
impl ActionPorts for NativePorts {
    fn export_backup(&mut self, destination: &std::path::Path) -> Result<()> {
        crate::quick::backup::export_default(destination)
    }
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    fn clipboard_open(&mut self) -> Result<()> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().context("opening the clipboard")?);
        }
        Ok(())
    }
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    fn clipboard_read(&mut self) -> Result<String> {
        self.clipboard_open()?;
        self.clipboard
            .as_mut()
            .unwrap()
            .get_text()
            .context("reading the clipboard for snippet")
    }
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    fn clipboard_write(&mut self, text: String, snippet: bool) -> Result<()> {
        self.clipboard_open()?;
        self.clipboard
            .as_mut()
            .unwrap()
            .set_text(text)
            .context(if snippet {
                "copying the snippet to the clipboard"
            } else {
                "copying to the clipboard"
            })
    }
    /// The X/Wayland clipboard is Linux-only; the macOS NSPasteboard adapter lands in Phase 3.
    #[cfg(not(target_os = "linux"))]
    fn clipboard_open(&mut self) -> Result<()> {
        bail!("clipboard access is unavailable on this platform; the macOS adapter lands in Phase 3")
    }
    #[cfg(not(target_os = "linux"))]
    fn clipboard_read(&mut self) -> Result<String> {
        bail!("clipboard access is unavailable on this platform; the macOS adapter lands in Phase 3")
    }
    #[cfg(not(target_os = "linux"))]
    fn clipboard_write(&mut self, _text: String, _snippet: bool) -> Result<()> {
        bail!("clipboard access is unavailable on this platform; the macOS adapter lands in Phase 3")
    }
    #[cfg(target_os = "linux")]
    fn restore_image(&mut self, mime: &str, data: Vec<u8>) -> Result<()> {
        crate::quick::clipboard_images::restore(data, mime)
    }
    #[cfg(not(target_os = "linux"))]
    fn restore_image(&mut self, _mime: &str, _data: Vec<u8>) -> Result<()> {
        bail!("clipboard image restore is unavailable on this platform; the macOS adapter lands in Phase 3")
    }
    #[cfg(target_os = "linux")]
    fn restore_files(&mut self, files: Vec<String>) -> Result<()> {
        crate::quick::clipboard_images::restore_bytes(
            crate::quick::clipboard_files::encode(&files),
            "text/uri-list",
        )
    }
    #[cfg(not(target_os = "linux"))]
    fn restore_files(&mut self, _files: Vec<String>) -> Result<()> {
        bail!("clipboard file restore is unavailable on this platform; the macOS adapter lands in Phase 3")
    }
    fn open(&mut self, target: &std::path::Path, context: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        if let Some(url) = target.to_str().filter(|url| crate::quick::desktop_settings::is_macos_url(url)) {
            return crate::quick::desktop_settings::open_macos_url(url);
        }
        Command::new(super::open::opener())
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| context.to_owned())?;
        Ok(())
    }
#[cfg(any(target_os = "linux", target_os = "macos"))]
    fn launch_app(&mut self, entry: &AppEntry, files: &[std::path::PathBuf]) -> Result<()> {
        crate::quick::apps::launch(entry, files)
    }
    #[cfg(target_os = "linux")]
    fn launch_setting(&mut self, argv: &[String]) -> Result<()> {
        crate::quick::desktop_settings::launch(argv)
    }
#[cfg(target_os = "linux")]
    fn install(&mut self, source: &catalog::Source, package: &str, remote: &str) -> Result<()> {
        catalog::install(source, package, remote)
    }
#[cfg(target_os = "linux")]
    fn omarchy(&mut self, id: &str, fingerprint: &str) -> Result<()> {
        crate::quick::omarchy::execute(id, fingerprint)
    }
#[cfg(target_os = "linux")]
    fn system(&mut self, id: &str) -> Result<()> {
        super::system::run_system(id)
    }
#[cfg(target_os = "linux")]
    fn shell(&mut self, command: &str) -> Result<()> {
        crate::quick::terminal::launch(command)
    }
#[cfg(target_os = "linux")]
    fn agent(&mut self, prompt: &str) -> Result<()> {
        crate::quick::agent::launch(prompt)
    }
    fn settings(&mut self) -> serde_json::Value {
        std::fs::read(crate::paths::settings_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    fn container(
        &mut self,
        engine: containers::Engine,
        id: &str,
        operation: containers::Operation,
        shell: &str,
    ) -> Result<()> {
        containers::execute(engine, id, operation, shell).map_err(anyhow::Error::msg)
    }
    fn kill(&mut self, pids: &[u32]) -> Result<usize> {
        crate::quick::kill::kill_pids(pids)
    }
    fn terminate(&mut self, processes: &[(u32, u64)]) -> Result<usize> {
        crate::quick::resource::terminate(processes)
    }
}
