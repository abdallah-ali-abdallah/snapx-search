//! Shell-owned platform effects for the GTK quick panel.
//!
//! Clipboard writes, file and image restores, opening files and launching applications go
//! through GDK/GIO and the window's own display and launch context. The engine never runs a
//! clipboard helper or `xdg-open` for this shell.
//!
//! GDK 4 exposes clipboard reads only asynchronously (`Clipboard::read_text_async`), so a
//! synchronous read cannot be offered here without spinning a nested main loop on the GTK
//! thread. Snippet expansion of `{clipboard}` therefore fails with a clear error; everything
//! else is a plain write.
use anyhow::{anyhow, bail, Context, Result};
use gtk4 as gtk;
use gtk::gio::prelude::AppInfoExt;
use gtk::glib;
use gtk::prelude::*;
use snapx_app::actions::ActionPorts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use snapx_app::actions::NativePorts;
use snapx_app::quick::{apps::AppEntry, catalog, containers};
use std::path::Path;

/// Platform effects executed on the GTK main thread, with the panel window's display.
pub(super) struct GtkPorts {
    window: gtk::ApplicationWindow,
}

impl GtkPorts {
    pub(super) fn new(window: gtk::ApplicationWindow) -> Self {
        Self { window }
    }

    fn display(&self) -> gtk::gdk::Display {
        gtk::prelude::WidgetExt::display(&self.window)
    }

    /// A file path becomes a `file://` URI; an explicit URI scheme is passed through untouched.
    fn uri_for(target: &Path) -> String {
        let raw = target.to_string_lossy();
        if glib::uri_parse_scheme(raw.as_ref()).is_some() && !target.is_absolute() {
            raw.into_owned()
        } else {
            gtk::gio::File::for_path(target).uri().to_string()
        }
    }

    /// GIO exposes installed desktop entries as `GAppInfo`; match the entry by its stable desktop id.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn desktop_entry(entry: &AppEntry) -> Option<gtk::gio::AppInfo> {
        let stem = Path::new(&entry.path).file_stem()?.to_string_lossy().to_string();
        let wanted = [entry.id.as_str(), stem.as_str()];
        gtk::gio::AppInfo::all().into_iter().find(|app| {
            app.id().is_some_and(|id| {
                let id = id.as_str();
                wanted
                    .iter()
                    .any(|want| id == *want || id.strip_suffix(".desktop") == Some(*want))
            })
        })
    }
}

impl ActionPorts for GtkPorts {
    fn export_backup(&mut self, destination: &Path) -> Result<()> {
        snapx_app::quick::backup::export_default(destination)
    }

    /// GDK has no clipboard handle to open; writes go straight to the display clipboard.
    fn clipboard_open(&mut self) -> Result<()> {
        Ok(())
    }

    fn clipboard_read(&mut self) -> Result<String> {
        bail!(
            "Cannot expand {{clipboard}} here: GDK 4 only reads the clipboard asynchronously. \
             Copy the snippet without the placeholder, or paste the clipboard text yourself."
        )
    }

    fn clipboard_write(&mut self, text: String, _snippet: bool) -> Result<()> {
        self.display().clipboard().set_text(&text);
        Ok(())
    }

    fn restore_image(&mut self, mime: &str, data: Vec<u8>) -> Result<()> {
        let texture = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(data))
            .with_context(|| format!("decoding the {mime} clipboard image"))?;
        self.display().clipboard().set_texture(&texture);
        Ok(())
    }

    fn restore_files(&mut self, files: Vec<String>) -> Result<()> {
        // The engine stores URIs; the shared provider helper takes local paths.
        let paths: Vec<String> = files
            .into_iter()
            .map(|uri| {
                if uri.starts_with("file:") {
                    gtk::gio::File::for_uri(&uri)
                        .path()
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or(uri)
                } else {
                    uri
                }
            })
            .collect();
        super::previews::copy_files_to_clipboard(&paths)
            .map_err(|error| anyhow!("copying the files to the clipboard: {error}"))
    }

    fn open(&mut self, target: &Path, context: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        if target.to_str().is_some_and(snapx_app::quick::desktop_settings::is_macos_url) {
            return NativePorts::default().open(target, context);
        }
        let uri = Self::uri_for(target);
        if target.is_absolute() && !target.exists() {
            bail!("Cannot {context}: {} does not exist", target.display());
        }
        if let Some(scheme) = glib::uri_parse_scheme(&uri) {
            if scheme != "file" && gtk::gio::AppInfo::default_for_uri_scheme(&scheme).is_none() {
                bail!("No application is registered to open {uri}");
            }
        }
        let launch_context = self.display().app_launch_context();
        let message = context.to_string();
        gtk::gio::AppInfo::launch_default_for_uri_async(
            &uri,
            Some(&launch_context),
            None::<&gtk::gio::Cancellable>,
            move |result| {
                if let Err(error) = result {
                    eprintln!("Snapx: {message}: {error}");
                }
            },
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn launch_setting(&mut self, argv: &[String]) -> Result<()> {
        let command = argv.iter().map(|argument| glib::shell_quote(argument.replace('%', "%%")))
            .collect::<Vec<_>>().join(std::ffi::OsStr::new(" "));
        let app = gtk::gio::AppInfo::create_from_commandline(
            &command, None, gtk::gio::AppInfoCreateFlags::SUPPORTS_STARTUP_NOTIFICATION,
        ).context("preparing the settings launcher")?;
        let launch_context = self.display().app_launch_context();
        app.launch(&[], Some(&launch_context)).context("opening the settings panel")
    }

    fn launch_app(&mut self, entry: &AppEntry, files: &[std::path::PathBuf]) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            return snapx_app::quick::apps::launch(entry, files)
                .map_err(|error| anyhow!("{error:#}"));
        }
        #[cfg(not(target_os = "macos"))]
        {
        let desktop = Path::new(&entry.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"));
        if desktop {
            let uris: Vec<String> = files
                .iter()
                .map(|file| gtk::gio::File::for_path(file).uri().to_string())
                .collect();
            let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
            // `gio` 0.22 does not bind `GDesktopAppInfo` (the old platform-specific
            // `GioUnix` type), so resolve the installed entry through `AppInfo`.
            let app = Self::desktop_entry(entry).with_context(|| {
                format!(
                    "GIO does not expose the desktop entry at {}",
                    entry.path
                )
            })?;
            let launch_context = self.display().app_launch_context();
            return app
                .launch_uris(&uris, Some(&launch_context))
                .with_context(|| format!("launching {}", entry.name));
        }
        #[cfg(target_os = "linux")]
        {
            // Non-desktop entries may carry a plain Exec line; keep the CLI adapter's fallback.
            return NativePorts::default().launch_app(entry, files);
        }
        #[cfg(not(target_os = "linux"))]
        {
            bail!(
                "Launching {} is unsupported on macOS: only desktop entries exposed by GIO can be launched",
                entry.name
            )
        }
        }
    }

    fn install(&mut self, source: &catalog::Source, package: &str, remote: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            return NativePorts::default().install(source, package, remote);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (source, package, remote);
            bail!("Package installation is unavailable on macOS")
        }
    }

    fn omarchy(&mut self, id: &str, fingerprint: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            return NativePorts::default().omarchy(id, fingerprint);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (id, fingerprint);
            bail!("Omarchy actions are unavailable on macOS")
        }
    }

    fn system(&mut self, id: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            return NativePorts::default().system(id);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = id;
            bail!("System actions are unavailable on macOS")
        }
    }

    fn shell(&mut self, command: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            return NativePorts::default().shell(command);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = command;
            bail!("Opening a terminal is unavailable on macOS")
        }
    }

    fn agent(&mut self, prompt: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            return NativePorts::default().agent(prompt);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = prompt;
            bail!("The coding agent launcher is unavailable on macOS")
        }
    }

    fn settings(&mut self) -> serde_json::Value {
        std::fs::read(snapx::paths::settings_file())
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
        snapx_app::quick::kill::kill_pids(pids)
    }

    fn terminate(&mut self, processes: &[(u32, u64)]) -> Result<usize> {
        snapx_app::quick::resource::terminate(processes)
    }
}
