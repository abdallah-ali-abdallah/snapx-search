//! The active Omarchy palette, shared by the launcher and theme preview.
use super::appearance::Color;
use gtk4::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub light: bool,
    pub background: Color,
    pub foreground: Color,
    pub accent: Option<Color>,
    pub muted: Option<Color>,
    pub selection: Option<Color>,
    pub dark_background: Option<Color>,
    pub darker_background: Option<Color>,
    pub lighter_background: Option<Color>,
    pub success: Option<Color>,
    pub error: Option<Color>,
}

impl Colors {
    fn parse(raw: &str, light_marker: bool) -> Option<Self> {
        let table = raw.parse::<toml::Table>().ok()?;
        let string = |key: &str| table.get(key).and_then(toml::Value::as_str);
        let color = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| string(key).and_then(Color::parse))
        };
        let background = color(&["background", "bg", "color0"])?;
        let foreground = color(&["foreground", "fg", "color7"])?;
        let light = match string("mode") {
            Some("light") => true,
            Some("dark") => false,
            _ => light_marker || background.luminance() > foreground.luminance(),
        };
        Some(Self {
            light,
            background,
            foreground,
            accent: color(&["accent", "color4"]),
            muted: color(&["muted", "color8"]),
            selection: color(&["selection", "selection_background"]),
            dark_background: color(&["dark_background", "dark_bg"]),
            darker_background: color(&["darker_background", "darker_bg"]),
            lighter_background: color(&["lighter_background", "lighter_bg"]),
            success: color(&["green", "color2"]),
            error: color(&["red", "color1"]),
        })
    }
}

fn theme_dirs(home: &Path) -> [PathBuf; 2] {
    [
        home.join(".local/state/omarchy/current/theme"),
        home.join(".config/omarchy/current/theme"),
    ]
}

fn load_from(dirs: &[PathBuf; 2]) -> Option<Colors> {
    // Prefer the current layout even if a stale legacy palette is still present.
    let dir = dirs.iter().find(|dir| dir.join("colors.toml").is_file())?;
    let raw = std::fs::read_to_string(dir.join("colors.toml")).ok()?;
    Colors::parse(&raw, dir.join("light.mode").is_file())
}

pub fn load() -> Option<Colors> {
    load_from(&theme_dirs(&snapx::paths::home()))
}

pub fn watch(widget: &impl IsA<gtk4::Widget>, notify: impl Fn() + 'static) {
    let watcher = RefCell::new(Some(Watcher::new(
        theme_dirs(&snapx::paths::home()),
        notify,
    )));
    widget.connect_destroy(move |_| {
        watcher.take();
    });
}

struct Watcher {
    dirs: [PathBuf; 2],
    monitors: RefCell<Vec<gio::FileMonitor>>,
    pending: Cell<Option<glib::SourceId>>,
    notify: Box<dyn Fn()>,
}

impl Watcher {
    fn new(dirs: [PathBuf; 2], notify: impl Fn() + 'static) -> Rc<Self> {
        let watcher = Rc::new(Self {
            dirs,
            monitors: RefCell::new(Vec::new()),
            pending: Cell::new(None),
            notify: Box::new(notify),
        });
        watcher.attach();
        watcher
    }

    fn attach(self: &Rc<Self>) {
        let mut paths = BTreeMap::<_, Vec<_>>::new();
        for dir in &self.dirs {
            for path in [dir.clone(), dir.join("colors.toml"), dir.join("light.mode")] {
                // Watch the nearest existing parent so creating a missing theme also reloads it.
                let Some(target) = path
                    .ancestors()
                    .find(|path| path.parent().is_some_and(Path::is_dir))
                else {
                    continue;
                };
                let targets = paths
                    .entry(target.parent().unwrap().to_owned())
                    .or_default();
                if !targets.iter().any(|path| path == target) {
                    targets.push(target.to_owned());
                }
            }
        }

        let monitors = paths
            .into_iter()
            .filter_map(|(parent, targets)| {
                let monitor = gio::File::for_path(parent)
                    .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                    .ok()?;
                let weak = Rc::downgrade(self);
                monitor.connect_changed(move |_, file, other, _| {
                    if [file.path(), other.and_then(gio::File::path)]
                        .into_iter()
                        .flatten()
                        .any(|path| targets.contains(&path))
                    {
                        if let Some(watcher) = weak.upgrade() {
                            watcher.schedule();
                        }
                    }
                });
                Some(monitor)
            })
            .collect();
        self.monitors.replace(monitors);
    }

    fn schedule(self: &Rc<Self>) {
        if let Some(source) = self.pending.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        self.pending.set(Some(glib::timeout_add_local_once(
            Duration::from_millis(100),
            move || {
                if let Some(watcher) = weak.upgrade() {
                    watcher.pending.take();
                    // Omarchy publishes a replacement directory, so reattach its inner watches.
                    watcher.attach();
                    (watcher.notify)();
                }
            },
        )));
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(source) = self.pending.take() {
            source.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_and_legacy_palettes_and_rejects_invalid_required_colors() {
        let home = tempfile::tempdir().unwrap();
        let [current, legacy] = theme_dirs(home.path());
        let dirs = [current.clone(), legacy.clone()];
        assert_eq!(load_from(&dirs), None);

        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("light.mode"), "").unwrap();
        std::fs::write(
            legacy.join("colors.toml"),
            r##"bg = '#aabbcc'
fg = '#ffffff'
color4 = '#123456'
color8 = '#234567'
selection_background = '#456789'
"##,
        )
        .unwrap();
        let colors = load_from(&dirs).unwrap();
        assert!(colors.light);
        assert_eq!(colors.accent, Color::parse("#123456"));
        assert_eq!(colors.muted, Color::parse("#234567"));
        assert_eq!(colors.selection, Color::parse("#456789"));

        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(
            current.join("colors.toml"),
            r##"mode = "dark"
background = "#121212" # Matte Black
foreground = "#bebebe"
accent = "#E68E0D"
color4 = "#123456"
muted = "#333333; color: red"
"##,
        )
        .unwrap();
        let colors = load_from(&dirs).unwrap();
        assert!(!colors.light);
        assert_eq!(colors.background, Color([18; 3]));
        assert_eq!(colors.accent, Color::parse("#e68e0d"));
        assert_eq!(colors.muted, None);

        std::fs::write(current.join("colors.toml"), "background = false").unwrap();
        assert_eq!(load_from(&dirs), None);
        assert_eq!(Colors::parse("bad TOML", false), None);
    }
}
