//! Offline map management. The application-owned manager outlives this page.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use gtk4 as gtk;
use gtk::{glib, prelude::*};
use snapx::geo_download::{self, Phase as GeoPhase, Status as GeoStatus};
use snapx::offline_maps::{self, CachedArea, DownloadPhase, DownloadStatus};
use snapx::{geo_regions, map_sizes, place_search::{self, RegionPack}, storage};

use super::{launcher_text as tr, localization, query_session, settings_control, settings_group, settings_heading, settings_store, shortcuts};

struct CountryRow {
    code: String,
    name: String,
    english: String,
    row: gtk::ListBoxRow,
    status: gtk::Label,
}

struct CountryInfo {
    code: String,
    name: String,
    english: String,
}

struct MapInfo {
    bytes: u64,
    version: Option<String>,
}

enum Event {
    Countries(Vec<CountryInfo>),
    Installed(u64, Result<HashMap<String, MapInfo>, String>, PathBuf),
    Areas(u64, Result<Vec<CachedArea>, String>),
    Done(Result<(), String>),
    OpenFolder(Result<PathBuf, String>),
    GeoInstalled(u64, Result<Vec<RegionPack>, String>),
    GeoSize { code: String, region: String, result: Result<Option<u64>, String> },
    GeoStarted(Result<(), String>),
    GeoRemoved(Result<(), String>),
    GeoCancelled(Result<(), String>),
    Preference(&'static str, bool, Result<(), String>),
}

/// Visibility of the job controls. A control that is not possible in the
/// current phase is hidden, never built-and-greyed-out.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct JobActions {
    visible: bool,
    progress: bool,
    pause: bool,
    resume: bool,
    cancel: bool,
    error: bool,
}

fn map_job_active(phase: DownloadPhase) -> bool {
    matches!(phase, DownloadPhase::Preparing | DownloadPhase::Downloading | DownloadPhase::Importing
        | DownloadPhase::Paused | DownloadPhase::Validating | DownloadPhase::Cancelling)
}

fn geo_job_active(phase: GeoPhase) -> bool {
    matches!(phase, GeoPhase::Preparing | GeoPhase::Downloading | GeoPhase::Importing | GeoPhase::Cancelling)
}

fn map_job_actions(phase: DownloadPhase) -> JobActions {
    match phase {
        DownloadPhase::Preparing | DownloadPhase::Downloading | DownloadPhase::Importing | DownloadPhase::Validating =>
            JobActions { visible: true, progress: true, pause: true, cancel: true, ..JobActions::default() },
        DownloadPhase::Paused =>
            JobActions { visible: true, progress: true, resume: true, cancel: true, ..JobActions::default() },
        DownloadPhase::Cancelling =>
            JobActions { visible: true, progress: true, ..JobActions::default() },
        DownloadPhase::Failed =>
            JobActions { visible: true, error: true, ..JobActions::default() },
        DownloadPhase::Idle | DownloadPhase::Complete | DownloadPhase::Cancelled => JobActions::default(),
    }
}

fn geo_job_actions(phase: GeoPhase) -> JobActions {
    match phase {
        GeoPhase::Preparing | GeoPhase::Downloading | GeoPhase::Importing =>
            JobActions { visible: true, progress: true, cancel: true, ..JobActions::default() },
        GeoPhase::Cancelling =>
            JobActions { visible: true, progress: true, ..JobActions::default() },
        GeoPhase::Failed =>
            JobActions { visible: true, error: true, ..JobActions::default() },
        GeoPhase::Idle | GeoPhase::Complete | GeoPhase::Cancelled => JobActions::default(),
    }
}

/// Installed and available groups, keeping the localized-name order from the
/// country event inside each group.
fn grouped_countries<'a>(countries: &'a [CountryInfo], installed: &HashMap<String, MapInfo>) -> (Vec<&'a CountryInfo>, Vec<&'a CountryInfo>) {
    let installed_list = countries.iter().filter(|country| installed.contains_key(&country.code)).collect();
    let available_list = countries.iter().filter(|country| !installed.contains_key(&country.code)).collect();
    (installed_list, available_list)
}

fn row_size_text(map: Option<&MapInfo>, code: &str) -> String {
    match map {
        Some(map) => {
            let mut text = storage::format_bytes(map.bytes);
            if let Some(version) = map.version.as_deref() {
                text.push_str(&format!(" · v{version}", version = version));
            }
            text
        }
        None => map_sizes::estimate(code)
            .map(|bytes| format!("≈ {} {}", map_sizes::megabytes(bytes), tr("download", "تنزيل")))
            .unwrap_or_else(|| tr("Size unavailable", "الحجم غير متاح").to_owned()),
    }
}

fn action_size_text(map: Option<&MapInfo>, code: &str) -> String {
    match map {
        Some(map) => row_size_text(Some(map), code),
        None => format!("{} · {}", tr("Not installed", "غير مثبتة"), row_size_text(None, code)),
    }
}

fn map_status_text(snapshot: &DownloadStatus) -> String {
    let prefix = snapshot.country_code.as_deref()
        .filter(|code| !code.is_empty())
        .map(|code| format!("{code} · ", code = code))
        .unwrap_or_default();
    if snapshot.phase == DownloadPhase::Failed {
        let message = if snapshot.message.is_empty() {
            tr("Map action failed", "فشلت عملية الخريطة").to_owned()
        } else {
            snapshot.message.clone()
        };
        return format!("{prefix}{message}", message = message, prefix = prefix);
    }
    let phase = match snapshot.phase {
        DownloadPhase::Idle | DownloadPhase::Complete | DownloadPhase::Cancelled => return String::new(),
        DownloadPhase::Preparing => tr("Preparing", "جارٍ التحضير"),
        DownloadPhase::Downloading => tr("Downloading", "جارٍ التنزيل"),
        DownloadPhase::Importing => tr("Importing", "جارٍ الاستيراد"),
        DownloadPhase::Paused => tr("Paused", "متوقف مؤقتًا"),
        DownloadPhase::Validating => tr("Validating", "جارٍ التحقق"),
        DownloadPhase::Cancelling => tr("Cancelling", "جارٍ الإلغاء"),
        DownloadPhase::Failed => unreachable!(),
    };
    let amount = if snapshot.bytes > 0 {
        match snapshot.total_bytes.filter(|total| *total > 0) {
            Some(total) => format!(" · {} / {}", storage::format_bytes(snapshot.bytes), storage::format_bytes(total)),
            None => format!(" · {}", storage::format_bytes(snapshot.bytes)),
        }
    } else {
        String::new()
    };
    format!("{prefix}{phase}{amount}", amount = amount, phase = phase, prefix = prefix)
}

fn geo_status_text(snapshot: &GeoStatus) -> String {
    let prefix = snapshot.region.as_deref()
        .filter(|region| !region.is_empty())
        .map(|region| format!("{region} · ", region = region))
        .unwrap_or_default();
    if snapshot.phase == GeoPhase::Failed {
        let message = if snapshot.message.is_empty() {
            tr("Place-name action failed", "فشلت عملية بيانات البحث").to_owned()
        } else {
            snapshot.message.clone()
        };
        return format!("{prefix}{message}", message = message, prefix = prefix);
    }
    let phase = match snapshot.phase {
        GeoPhase::Idle | GeoPhase::Complete | GeoPhase::Cancelled => return String::new(),
        GeoPhase::Preparing => tr("Preparing", "جارٍ التحضير"),
        GeoPhase::Downloading => tr("Downloading", "جارٍ التنزيل"),
        GeoPhase::Importing => tr("Importing", "جارٍ الاستيراد"),
        GeoPhase::Cancelling => tr("Cancelling", "جارٍ الإلغاء"),
        GeoPhase::Failed => unreachable!(),
    };
    let amount = match snapshot.total.filter(|total| *total > 0) {
        Some(total) => format!(" · {:.0}%", (snapshot.completed as f64 * 100.0 / total as f64).clamp(0.0, 100.0)),
        None => String::new(),
    };
    format!("{prefix}{phase}{amount}", amount = amount, phase = phase, prefix = prefix)
}

struct View {
    window: glib::WeakRef<gtk::Window>,
    list: gtk::ListBox,
    search: gtk::SearchEntry,
    installed_header: gtk::ListBoxRow,
    available_header: gtk::ListBoxRow,
    installed_header_label: gtk::Label,
    available_header_label: gtk::Label,
    empty: gtk::Label,
    selection: gtk::Box,
    selected_title: gtk::Label,
    map_status: gtk::Label,
    map_download: gtk::Button,
    map_delete: gtk::Button,
    place_status: gtk::Label,
    place_download: gtk::Button,
    place_delete: gtk::Button,
    import: gtk::Button,
    result: gtk::Label,
    activity: gtk::Box,
    map_activity: gtk::Box,
    map_progress: gtk::ProgressBar,
    map_activity_status: gtk::Label,
    pause: gtk::Button,
    resume: gtk::Button,
    cancel: gtk::Button,
    geo_activity: gtk::Box,
    geo_progress: gtk::ProgressBar,
    geo_status: gtk::Label,
    geo_cancel: gtk::Button,
    installed_summary: gtk::Label,
    area_status: gtk::Label,
    area_clear: gtk::Button,
    folder: gtk::Label,
    change_folder: gtk::Button,
    model_assist: gtk::Switch,
    remote_models: gtk::Switch,
    preference_status: gtk::Label,
    rows: RefCell<Vec<CountryRow>>,
    countries: RefCell<Vec<CountryInfo>>,
    installed: RefCell<HashMap<String, MapInfo>>,
    geo_installed: RefCell<Option<Vec<RegionPack>>>,
    areas: RefCell<Option<Result<Vec<CachedArea>, String>>>,
    area_generation: Cell<u64>,
    geo_refresh_generation: Cell<u64>,
    installed_loaded: Cell<bool>,
    refresh_generation: Cell<u64>,
    pending: Cell<bool>,
    geo_pending: Cell<bool>,
    last_phase: Cell<DownloadPhase>,
    last_geo_phase: Cell<GeoPhase>,
    snapshot: RefCell<DownloadStatus>,
    preferences_path: PathBuf,
    preference_errors: RefCell<HashMap<&'static str, String>>,
    restoring_preference: Cell<bool>,
    sender: Sender<Event>,
}

impl View {
    fn selected_code(&self) -> Option<String> {
        let selected = self.list.selected_row()?;
        self.rows.borrow().iter()
            .find(|entry| entry.row == selected)
            .map(|entry| entry.code.clone())
    }

    fn refresh_installed(&self) {
        let generation = self.refresh_generation.get().wrapping_add(1);
        self.refresh_generation.set(generation);
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let path = offline_maps::maps_dir();
            let installed = offline_maps::list_installed().map(|maps| maps.into_iter().map(|map| {
                // Imported maps may not have version metadata; never open a database for writing.
                let version = rusqlite::Connection::open_with_flags(&map.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .ok().and_then(|db| db.query_row(
                        "SELECT substr(value, 1, 120) FROM metadata WHERE name IN ('snapx_version', 'version') ORDER BY CASE name WHEN 'snapx_version' THEN 0 ELSE 1 END LIMIT 1",
                        [], |row| row.get::<_, String>(0)).ok())
                    .map(|v| v.chars().filter(|c| !c.is_control()).collect::<String>())
                    .filter(|v| !v.trim().is_empty());
                (map.country_code, MapInfo { bytes: map.bytes, version })
            }).collect()).map_err(|e| format!("{e:#}", e = e));
            let _ = sender.send(Event::Installed(generation, installed, path));
        });
    }

    fn refresh_areas(&self) {
        let generation = self.area_generation.get().wrapping_add(1);
        self.area_generation.set(generation);
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = offline_maps::list_cached_areas().map_err(|error| format!("{error:#}", error = error));
            let _ = sender.send(Event::Areas(generation, result));
        });
    }

    fn refresh_geo_installed(&self) {
        let generation = self.geo_refresh_generation.get().wrapping_add(1);
        self.geo_refresh_generation.set(generation);
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = place_search::list_regions().map_err(|error| format!("{error:#}", error = error));
            let _ = sender.send(Event::GeoInstalled(generation, result));
        });
    }

    fn save_preference(&self, key: &'static str, value: bool, control: &gtk::Switch) {
        if self.restoring_preference.get() { return; }
        control.set_sensitive(false);
        self.preference_status.set_visible(true);
        self.preference_status.set_text(tr("Saving…", "جارٍ الحفظ…"));
        let path = self.preferences_path.clone();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let mut changes = serde_json::Map::new();
            changes.insert(key.into(), serde_json::Value::Bool(value));
            let result = settings_store::update(&path, changes).map_err(|error| error.to_string());
            let _ = sender.send(Event::Preference(key, value, result));
        });
    }

    fn run(&self, message: &'static str, work: impl FnOnce() -> anyhow::Result<()> + Send + 'static) {
        if self.pending.replace(true) { return; }
        self.result.set_text(message);
        self.result.set_visible(true);
        self.update_controls();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = work().map_err(|e| format!("{e:#}", e = e));
            let _ = sender.send(Event::Done(result));
        });
    }

    fn rebuild_rows(&self) {
        let selected = self.selected_code();
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.borrow_mut().clear();
        let installed = self.installed.borrow();
        let countries = self.countries.borrow();
        let (installed_countries, available_countries) = grouped_countries(&countries, &installed);
        let mut rows = Vec::with_capacity(countries.len());
        self.list.append(&self.installed_header);
        for country in installed_countries {
            let (row, status) = country_widget(country);
            self.list.append(&row);
            rows.push(CountryRow {
                code: country.code.clone(),
                name: country.name.clone(),
                english: country.english.clone(),
                row,
                status,
            });
        }
        self.list.append(&self.available_header);
        for country in available_countries {
            let (row, status) = country_widget(country);
            self.list.append(&row);
            rows.push(CountryRow {
                code: country.code.clone(),
                name: country.name.clone(),
                english: country.english.clone(),
                row,
                status,
            });
        }
        *self.rows.borrow_mut() = rows;
        drop(countries);
        drop(installed);
        self.update_rows();
        if let Some(code) = selected {
            let row = self.rows.borrow().iter()
                .find(|entry| entry.code == code && entry.row.is_visible())
                .map(|entry| entry.row.clone());
            if let Some(row) = row { self.list.select_row(Some(&row)); }
        }
    }

    fn update_rows(&self) {
        let query = self.search.text().trim().to_lowercase();
        let installed = self.installed.borrow();
        let loaded = self.installed_loaded.get();
        let mut installed_visible = 0;
        let mut available_visible = 0;
        for entry in self.rows.borrow().iter() {
            let visible = query.is_empty() || entry.name.to_lowercase().contains(&query)
                || entry.english.to_lowercase().contains(&query) || entry.code.to_lowercase().contains(&query);
            entry.row.set_visible(visible);
            if !visible { continue; }
            let map = installed.get(&entry.code);
            if map.is_some() { installed_visible += 1; } else { available_visible += 1; }
            if !loaded {
                entry.status.set_text(tr("Checking install status…", "جارٍ فحص حالة التثبيت…"));
                entry.status.set_tooltip_text(None);
                entry.status.remove_css_class("success");
            } else if let Some(map) = map {
                entry.status.set_text(&row_size_text(Some(map), &entry.code));
                entry.status.set_tooltip_text(Some(tr("Size on disk", "الحجم على القرص")));
                entry.status.add_css_class("success");
            } else {
                entry.status.set_text(&row_size_text(None, &entry.code));
                entry.status.set_tooltip_text(Some(&format!("{} {}",
                    tr("Approximate download size from the", "حجم التنزيل التقريبي من إصدار"),
                    map_sizes::release_date())));
                entry.status.remove_css_class("success");
            }
        }
        self.installed_header_label.set_text(&format!("{} ({installed_visible})", tr("Installed", "المثبتة"), installed_visible = installed_visible));
        self.available_header_label.set_text(&format!("{} ({available_visible})", tr("Available", "المتاحة"), available_visible = available_visible));
        self.installed_header.set_visible(installed_visible > 0);
        self.available_header.set_visible(available_visible > 0);
        self.empty.set_visible(installed_visible + available_visible == 0);
        if self.list.selected_row().is_some_and(|row| !row.is_visible()) {
            self.list.unselect_all();
        }
        self.update_controls();
    }

    fn place_installed(&self, code: &str) -> bool {
        let Some(region) = geo_regions::geofabrik_region(code) else { return false };
        let Some(id) = place_search::region_pack_id(region) else { return false };
        self.geo_installed.borrow().as_ref().is_some_and(|packs| packs.iter().any(|pack| pack.id == id))
    }

    fn update_controls(&self) {
        let snapshot = self.snapshot.borrow();
        let map_active = map_job_active(snapshot.phase);
        let geo_snapshot = geo_download::manager().snapshot();
        let geo_active = geo_job_active(geo_snapshot.phase);
        let pending = self.pending.get();
        let geo_pending = self.geo_pending.get();
        let selected = self.selected_code();
        self.selection.set_visible(selected.is_some());
        if let Some(code) = selected.as_deref() {
            if let Some(country) = self.countries.borrow().iter().find(|country| country.code == code) {
                self.selected_title.set_text(&format!("{} · {}", country.name, country.code));
            }
            let installed = self.installed.borrow();
            let map = installed.get(code);
            if !self.installed_loaded.get() {
                self.map_status.set_text(tr("Checking install status…", "جارٍ فحص حالة التثبيت…"));
            } else {
                self.map_status.set_text(&action_size_text(map, code));
            }
            self.map_download.set_label(crate::localization::text(if map.is_some() {
                tr("Update map", "تحديث الخريطة")
            } else {
                tr("Download map", "تنزيل الخريطة")
            }));
            let map_ready = !pending && !map_active && self.installed_loaded.get();
            self.map_download.set_visible(!map_active);
            self.map_download.set_sensitive(map_ready);
            self.map_delete.set_visible(map.is_some() && !map_active);
            self.map_delete.set_sensitive(map_ready);
            self.import.set_visible(!map_active);
            self.import.set_sensitive(map_ready);
            drop(installed);

            let supported = geo_regions::geofabrik_region(code).is_some();
            let place_installed = supported && self.place_installed(code);
            self.place_status.remove_css_class("success");
            if !supported {
                self.place_status.set_text(tr("No country extract", "لا توجد بيانات لهذا البلد"));
            } else if self.geo_installed.borrow().is_none() {
                self.place_status.set_text(tr("Checking…", "جارٍ الفحص…"));
            } else if place_installed {
                self.place_status.set_text(tr("Installed", "مثبتة"));
                self.place_status.add_css_class("success");
            } else {
                self.place_status.set_text(tr("Not installed", "غير مثبتة"));
            }
            self.place_download.set_visible(supported && !place_installed && !geo_active);
            self.place_download.set_sensitive(!geo_pending && !geo_active);
            self.place_delete.set_visible(supported && place_installed && !geo_active);
            self.place_delete.set_sensitive(!geo_pending && !geo_active);
        }

        let map_actions = map_job_actions(snapshot.phase);
        let geo_actions = geo_job_actions(geo_snapshot.phase);
        self.map_activity.set_visible(map_actions.visible);
        self.map_progress.set_visible(map_actions.progress);
        self.pause.set_visible(map_actions.pause);
        self.resume.set_visible(map_actions.resume);
        self.cancel.set_visible(map_actions.cancel);
        self.geo_activity.set_visible(geo_actions.visible);
        self.geo_progress.set_visible(geo_actions.progress);
        self.geo_cancel.set_visible(geo_actions.cancel);
        self.geo_cancel.set_sensitive(geo_actions.cancel);
        self.activity.set_visible(map_actions.visible || geo_actions.visible);
        self.result.set_visible(!self.result.text().is_empty());
        let areas_ready = matches!(&*self.areas.borrow(), Some(Ok(areas)) if !areas.is_empty());
        self.area_clear.set_visible(areas_ready && !map_active);
        self.area_clear.set_sensitive(areas_ready && !pending && !map_active);
        self.change_folder.set_sensitive(!pending && !map_active);
    }

    fn update_storage(&self) {
        let installed = self.installed.borrow();
        let count = installed.len();
        let bytes: u64 = installed.values().map(|map| map.bytes).sum();
        self.installed_summary.set_text(&if !self.installed_loaded.get() {
            tr("Checking…", "جارٍ الفحص…").to_owned()
        } else if count == 0 {
            tr("No maps installed", "لا توجد خرائط مثبتة").to_owned()
        } else {
            crate::localization::format!("{count} country pack(s) · {}", storage::format_bytes(bytes), count = count)
        });
        drop(installed);
        match &*self.areas.borrow() {
            None => {
                self.area_status.set_text(tr("Checking…", "جارٍ الفحص…"));
                self.area_clear.set_visible(false);
            }
            Some(Err(error)) => {
                self.area_status.set_text(&format!("{}: {error}", tr("Cannot list areas", "تعذّر عرض المناطق"), error = error));
                self.area_clear.set_visible(false);
            }
            Some(Ok(areas)) if areas.is_empty() => {
                self.area_status.set_text(tr("None", "لا توجد"));
                self.area_clear.set_visible(false);
            }
            Some(Ok(areas)) => {
                let bytes: u64 = areas.iter().map(|area| area.bytes).sum();
                self.area_status.set_text(&format!("{} · {} · {}", areas.len(), storage::format_bytes(bytes), tr("not backed up", "غير مشمولة بالنسخ")));
                self.area_clear.set_visible(true);
            }
        }
    }

    fn update_map_activity(&self, snapshot: DownloadStatus) {
        let phase = snapshot.phase;
        let actions = map_job_actions(phase);
        self.map_activity.set_visible(actions.visible);
        self.map_progress.set_visible(actions.progress);
        self.pause.set_visible(actions.pause);
        self.resume.set_visible(actions.resume);
        self.cancel.set_visible(actions.cancel);
        if actions.progress {
            if let Some(total) = snapshot.total_bytes.filter(|total| *total > 0) {
                self.map_progress.set_fraction((snapshot.bytes as f64 / total as f64).clamp(0.0, 1.0));
            } else {
                self.map_progress.pulse();
            }
        } else {
            self.map_progress.set_fraction(0.0);
        }
        self.map_activity_status.set_text(&map_status_text(&snapshot));
        let old = self.last_phase.replace(phase);
        if old != phase && matches!(phase, DownloadPhase::Complete | DownloadPhase::Failed | DownloadPhase::Cancelled) {
            self.refresh_installed();
            self.refresh_areas();
        }
        *self.snapshot.borrow_mut() = snapshot;
        self.update_controls();
    }

    fn update_geo_activity(&self, snapshot: &GeoStatus) {
        let phase = snapshot.phase;
        let actions = geo_job_actions(phase);
        self.geo_activity.set_visible(actions.visible);
        self.geo_progress.set_visible(actions.progress);
        self.geo_cancel.set_visible(actions.cancel);
        self.geo_cancel.set_sensitive(actions.cancel);
        if actions.progress {
            if let Some(total) = snapshot.total.filter(|total| *total > 0) {
                self.geo_progress.set_fraction((snapshot.completed as f64 / total as f64).clamp(0.0, 1.0));
            } else {
                self.geo_progress.pulse();
            }
        } else {
            self.geo_progress.set_fraction(0.0);
        }
        self.geo_status.set_text(&geo_status_text(snapshot));
        let old = self.last_geo_phase.replace(phase);
        if old != phase && matches!(phase, GeoPhase::Complete | GeoPhase::Failed | GeoPhase::Cancelled) {
            self.refresh_geo_installed();
        }
        self.update_controls();
    }
}

fn align_label(label: &gtk::Label) {
    label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
}

fn group_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    align_label(&label);
    label.set_margin_top(8);
    label.set_margin_bottom(2);
    label.set_margin_start(8);
    label.set_margin_end(8);
    label.add_css_class("dim-label");
    label
}

fn group_header(label: &gtk::Label) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_child(Some(label));
    row
}

fn country_widget(country: &CountryInfo) -> (gtk::ListBoxRow, gtk::Label) {
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&format!("map-country-{}", country.code));
    let contents = gtk::Box::new(gtk::Orientation::Vertical, 2);
    contents.set_margin_top(5);
    contents.set_margin_bottom(5);
    contents.set_margin_start(8);
    contents.set_margin_end(8);
    let name = gtk::Label::new(Some(&format!("{} · {}", country.name, country.code)));
    align_label(&name);
    name.set_wrap(true);
    let status = gtk::Label::new(None);
    align_label(&status);
    status.set_wrap(true);
    status.add_css_class("dim-label");
    contents.append(&name);
    contents.append(&status);
    row.set_child(Some(&contents));
    (row, status)
}

fn action_buttons(buttons: &[&gtk::Button]) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for button in buttons {
        row.append(*button);
    }
    row
}

fn action_row(group: &gtk::ListBox, title: &str, status: &gtk::Label, buttons: &gtk::Box) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let label = gtk::Label::new(Some(crate::localization::text(title)));
    label.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
    label.set_width_chars(14);
    label.set_wrap(true);
    status.set_hexpand(true);
    status.set_xalign(if localization::rtl() { 1.0 } else { 0.0 });
    status.set_wrap(true);
    status.add_css_class("dim-label");
    buttons.set_valign(gtk::Align::Center);
    row.append(&label);
    row.append(status);
    row.append(buttons);
    group.append(&row);
}

fn question_dialog(parent: &gtk::Window, text: &str, secondary: &str, accept: &str) -> gtk::MessageDialog {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .message_type(gtk::MessageType::Question)
        .buttons(gtk::ButtonsType::None)
        .text(text)
        .secondary_text(secondary)
        .build();
    shortcuts::response_button(&dialog, tr("Cancel", "إلغاء"), gtk::ResponseType::Cancel);
    dialog.add_button(accept, gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    dialog
}

fn open_folder(view: &Rc<View>) {
    let sender = view.sender.clone();
    std::thread::spawn(move || {
        let path = offline_maps::maps_dir();
        let result = std::fs::create_dir_all(&path).map(|()| path).map_err(|error| format!("{error:#}", error = error));
        let _ = sender.send(Event::OpenFolder(result));
    });
}

fn clear_areas(view: &Rc<View>) {
    let Some(window) = view.window.upgrade() else { return };
    let dialog = question_dialog(&window,
        tr("Delete preview map areas?", "حذف مناطق الخريطة المنزلة؟"),
        tr("Only detail areas cached from previews are removed. Country maps, photos and search indexes are unchanged.",
           "تُزال فقط المناطق التفصيلية المخزنة من المعاينات. تبقى خرائط البلدان والصور وفهارس البحث دون تغيير."),
        tr("Delete", "حذف"));
    let weak = Rc::downgrade(view);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response == gtk::ResponseType::Accept {
            if let Some(view) = weak.upgrade() {
                view.run(tr("Deleting preview areas…", "جارٍ حذف مناطق المعاينة…"), || offline_maps::manager().clear_cached_areas());
            }
        }
    });
    dialog.present();
}

fn delete_map(view: &Rc<View>, code: String) {
    let Some(window) = view.window.upgrade() else { return };
    let dialog = question_dialog(&window,
        &format!("{} {code}?", tr("Delete offline map for", "حذف الخريطة دون اتصال لـ"), code = code),
        tr("Photos and place names are kept.", "تبقى الصور وأسماء الأماكن دون تغيير."),
        tr("Delete", "حذف"));
    let weak = Rc::downgrade(view);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response == gtk::ResponseType::Accept {
            if let Some(view) = weak.upgrade() {
                let code = code.clone();
                view.run(tr("Deleting map…", "جارٍ حذف الخريطة…"), move || offline_maps::manager().remove(&code));
            }
        }
    });
    dialog.present();
}

fn import_map(view: &Rc<View>, code: String) {
    let Some(window) = view.window.upgrade() else { return };
    let chooser = gtk::FileChooserNative::new(
        Some(tr("Import compatible MBTiles", "استيراد ملف MBTiles متوافق")),
        Some(&window),
        gtk::FileChooserAction::Open,
        Some(tr("Import", "استيراد")),
        Some(tr("Cancel", "إلغاء")),
    );
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("MBTiles"));
    filter.add_pattern("*.mbtiles");
    chooser.add_filter(&filter);
    let weak = Rc::downgrade(view);
    chooser.connect_response(move |chooser, response| {
        if response == gtk::ResponseType::Accept {
            if let Some(view) = weak.upgrade() {
                if let Some(path) = chooser.file().and_then(|file| file.path()) {
                    let code = code.clone();
                    view.run(tr("Starting import…", "جارٍ بدء الاستيراد…"), move || offline_maps::manager().import(&code, &path));
                } else {
                    view.result.set_text(tr("Choose a local MBTiles file.", "اختر ملف MBTiles محليًا."));
                }
            }
        }
        chooser.destroy();
    });
    chooser.show();
}

fn change_folder(view: &Rc<View>) {
    let Some(window) = view.window.upgrade() else { return };
    let chooser = gtk::FileChooserNative::new(
        Some(tr("Choose map storage folder", "اختر مجلد تخزين الخرائط")),
        Some(&window),
        gtk::FileChooserAction::SelectFolder,
        Some(tr("Choose", "اختيار")),
        Some(tr("Cancel", "إلغاء")),
    );
    let weak = Rc::downgrade(view);
    chooser.connect_response(move |chooser, response| {
        if response == gtk::ResponseType::Accept {
            if let Some(view) = weak.upgrade() {
                if let Some(path) = chooser.file().and_then(|file| file.path()) {
                    view.run(tr("Changing map folder…", "جارٍ تغيير مجلد الخرائط…"), move || offline_maps::manager().set_maps_dir(&path));
                } else {
                    view.result.set_text(tr("Choose a local folder.", "اختر مجلدًا محليًا."));
                }
            }
        }
        chooser.destroy();
    });
    chooser.show();
}

fn check_place_size(view: &Rc<View>, code: String) {
    let Some(region) = geo_regions::geofabrik_region(&code).map(str::to_owned) else { return };
    if view.geo_pending.replace(true) { return; }
    view.result.set_text(tr("Checking Geofabrik download size…", "جارٍ فحص حجم تنزيل Geofabrik…"));
    view.update_controls();
    let sender = view.sender.clone();
    std::thread::spawn(move || {
        let result = place_search::region_download_size(&region).map_err(|error| format!("{error:#}", error = error));
        let _ = sender.send(Event::GeoSize { code, region, result });
    });
}

fn delete_place_names(view: &Rc<View>, code: String) {
    let Some(region) = geo_regions::geofabrik_region(&code) else { return };
    let Some(id) = place_search::region_pack_id(region) else { return };
    let Some(window) = view.window.upgrade() else { return };
    let dialog = question_dialog(&window,
        &format!("{} {code}?", tr("Delete place names for", "حذف أسماء الأماكن لـ"), code = code),
        tr("The country map and photos are kept.", "تبقى خريطة البلد والصور دون تغيير."),
        tr("Delete", "حذف"));
    let weak = Rc::downgrade(view);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        let Some(view) = weak.upgrade() else { return };
        if response != gtk::ResponseType::Accept { return; }
        if view.geo_pending.replace(true) { return; }
        view.result.set_text(tr("Deleting place names…", "جارٍ حذف أسماء الأماكن…"));
        view.update_controls();
        let sender = view.sender.clone();
        let id = id.clone();
        std::thread::spawn(move || {
            let result = place_search::remove_region(&id).map_err(|error| format!("{error:#}", error = error));
            let _ = sender.send(Event::GeoRemoved(result));
        });
    });
    dialog.present();
}

pub(super) fn build(window: &gtk::Window) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.set_direction(if localization::rtl() { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
    settings_heading(&root, tr("Offline maps", "الخرائط دون اتصال"),
        tr("Country maps and place names for offline previews. Stored on this device.",
           "خرائط البلدان وأسماء الأماكن للمعاينة دون اتصال. مخزنة على هذا الجهاز."));

    let search = gtk::SearchEntry::new();
    search.set_widget_name("maps-country-search");
    search.set_placeholder_text(Some(tr("Search country or code", "ابحث عن بلد أو رمز بلد")));
    root.append(&search);
    let hint = gtk::Label::new(Some(tr("Installed maps appear first. Select a country to manage it.",
        "تظهر الخرائط المثبتة أولاً. اختر بلدًا لإدارتها.")));
    hint.set_wrap(true);
    align_label(&hint);
    hint.add_css_class("dim-label");
    root.append(&hint);

    let installed_header_label = group_label();
    let installed_header = group_header(&installed_header_label);
    let available_header_label = group_label();
    let available_header = group_header(&available_header_label);
    let list = gtk::ListBox::new();
    list.set_widget_name("maps-country-list");
    list.set_selection_mode(gtk::SelectionMode::Single);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_min_content_height(200);
    scroll.set_max_content_height(320);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&list));
    root.append(&scroll);
    let empty = gtk::Label::new(Some(tr("No matching countries.", "لا توجد بلدان مطابقة.")));
    empty.set_wrap(true);
    align_label(&empty);
    empty.add_css_class("dim-label");
    empty.set_visible(false);
    root.append(&empty);

    let selection = gtk::Box::new(gtk::Orientation::Vertical, 6);
    selection.set_visible(false);
    let selected_title = gtk::Label::new(None);
    align_label(&selected_title);
    selected_title.add_css_class("heading");
    selection.append(&selected_title);
    let actions = settings_group(&selection);

    let map_status = gtk::Label::new(None);
    let map_download = gtk::Button::with_label(tr("Download map", "تنزيل الخريطة"));
    let map_delete = gtk::Button::with_label(tr("Delete map…", "حذف الخريطة…"));
    map_download.set_widget_name("maps-download");
    map_delete.set_widget_name("maps-delete");
    map_delete.add_css_class("destructive-action");
    let map_buttons = action_buttons(&[&map_download, &map_delete]);
    action_row(&actions, tr("Map", "الخريطة"), &map_status, &map_buttons);

    let place_status = gtk::Label::new(None);
    let place_download = gtk::Button::with_label(tr("Download", "تنزيل"));
    let place_delete = gtk::Button::with_label(tr("Delete place names…", "حذف أسماء الأماكن…"));
    place_download.set_widget_name("maps-place-download");
    place_delete.set_widget_name("maps-place-delete");
    place_delete.add_css_class("destructive-action");
    let place_buttons = action_buttons(&[&place_download, &place_delete]);
    action_row(&actions, tr("Place names", "أسماء الأماكن"), &place_status, &place_buttons);

    let import = gtk::Button::with_label(tr("Import MBTiles…", "استيراد MBTiles…"));
    import.set_widget_name("maps-import");
    import.set_tooltip_text(Some(tr("Shortbread vector MBTiles only; raster and OpenMapTiles are rejected.",
        "ملفات MBTiles المتجهة بصيغة Shortbread فقط؛ تُرفض الخرائط النقطية وOpenMapTiles.")));
    let import_hint = gtk::Label::new(Some(tr("Shortbread vector .mbtiles", "ملف .mbtiles متجه Shortbread")));
    let import_buttons = action_buttons(&[&import]);
    action_row(&actions, tr("Import file", "استيراد ملف"), &import_hint, &import_buttons);
    root.append(&selection);

    let activity = gtk::Box::new(gtk::Orientation::Vertical, 8);
    activity.set_visible(false);
    let map_activity = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let map_progress = gtk::ProgressBar::new();
    map_progress.set_widget_name("maps-progress");
    let map_activity_status = gtk::Label::new(None);
    map_activity_status.set_wrap(true);
    map_activity_status.set_selectable(true);
    map_activity_status.set_hexpand(true);
    align_label(&map_activity_status);
    map_activity_status.add_css_class("dim-label");
    let pause = gtk::Button::with_label(tr("Pause", "إيقاف مؤقت"));
    let resume = gtk::Button::with_label(tr("Resume", "استئناف"));
    let cancel = gtk::Button::with_label(tr("Cancel", "إلغاء"));
    pause.set_widget_name("maps-pause");
    resume.set_widget_name("maps-resume");
    cancel.set_widget_name("maps-cancel");
    let job_buttons = action_buttons(&[&pause, &resume, &cancel]);
    let map_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    map_line.append(&map_activity_status);
    map_line.append(&job_buttons);
    map_activity.append(&map_progress);
    map_activity.append(&map_line);
    activity.append(&map_activity);

    let geo_activity = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let geo_progress = gtk::ProgressBar::new();
    geo_progress.set_widget_name("maps-location-progress");
    let geo_status = gtk::Label::new(None);
    geo_status.set_wrap(true);
    geo_status.set_selectable(true);
    geo_status.set_hexpand(true);
    align_label(&geo_status);
    geo_status.add_css_class("dim-label");
    let geo_cancel = gtk::Button::with_label(tr("Cancel", "إلغاء"));
    geo_cancel.set_widget_name("maps-location-cancel");
    let geo_buttons = action_buttons(&[&geo_cancel]);
    let geo_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    geo_line.append(&geo_status);
    geo_line.append(&geo_buttons);
    geo_activity.append(&geo_progress);
    geo_activity.append(&geo_line);
    activity.append(&geo_activity);
    root.append(&activity);

    let result = gtk::Label::new(None);
    result.set_widget_name("maps-result");
    result.set_wrap(true);
    result.set_selectable(true);
    align_label(&result);
    result.set_visible(false);
    root.append(&result);

    let advanced = gtk::Expander::new(Some(tr("Storage & advanced", "التخزين والإعدادات المتقدمة")));
    advanced.set_expanded(false);
    let advanced_body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    advanced_body.set_margin_top(6);
    let storage = settings_group(&advanced_body);
    let installed_summary = gtk::Label::new(Some(tr("Checking…", "جارٍ الفحص…")));
    action_row(&storage, tr("Country maps", "خرائط البلدان"), &installed_summary, &gtk::Box::new(gtk::Orientation::Horizontal, 0));
    let size_note = gtk::Label::new(Some(&format!("{} {}", tr("Approximate from the", "تقريبي من إصدار"), map_sizes::release_date())));
    action_row(&storage, tr("Download sizes", "أحجام التنزيل"), &size_note, &gtk::Box::new(gtk::Orientation::Horizontal, 0));
    let area_status = gtk::Label::new(Some(tr("Checking…", "جارٍ الفحص…")));
    let area_clear = gtk::Button::with_label(tr("Clear…", "مسح…"));
    area_clear.set_widget_name("maps-area-clear");
    area_clear.add_css_class("destructive-action");
    area_clear.set_visible(false);
    let area_buttons = action_buttons(&[&area_clear]);
    action_row(&storage, tr("Preview areas", "مناطق المعاينة"), &area_status, &area_buttons);
    let folder = gtk::Label::new(Some(tr("Checking folder…", "جارٍ فحص المجلد…")));
    folder.set_selectable(true);
    let open = gtk::Button::with_label(tr("Open", "فتح"));
    let change_folder_button = gtk::Button::with_label(tr("Change…", "تغيير…"));
    let refresh = gtk::Button::with_label(tr("Refresh", "تحديث"));
    open.set_widget_name("maps-open-folder");
    change_folder_button.set_widget_name("maps-change-folder");
    change_folder_button.set_tooltip_text(Some(tr("The current folder must be empty before it can be changed.",
        "يجب أن يكون المجلد الحالي فارغًا قبل تغييره.")));
    let folder_buttons = action_buttons(&[&open, &change_folder_button, &refresh]);
    action_row(&storage, tr("Folder", "المجلد"), &folder, &folder_buttons);

    let assist = settings_group(&advanced_body);
    let settings = query_session::snapshot();
    let model_assist = gtk::Switch::new();
    model_assist.set_widget_name("location-model-assist");
    model_assist.set_active(settings.value().get("location_model_assist").and_then(serde_json::Value::as_bool).unwrap_or(true));
    model_assist.set_tooltip_text(Some(tr("Ranks ambiguous known place names in the background. Only the place name and candidate labels are sent.",
        "يرتب أسماء الأماكن المعروفة الملتبسة في الخلفية. يُرسل اسم المكان وأسماء المرشحين فقط.")));
    let remote_models = gtk::Switch::new();
    remote_models.set_widget_name("location-allow-remote-models");
    remote_models.set_active(settings.value().get("location_allow_remote_models").and_then(serde_json::Value::as_bool).unwrap_or(false));
    remote_models.set_tooltip_text(Some(tr("May send the place name and candidates to non-loopback endpoints. Loopback providers may proxy requests remotely.",
        "قد يرسل اسم المكان والمرشحين إلى نقاط نهاية غير محلية. قد تمرر الخدمات المحلية الطلبات إلى خدمات بعيدة.")));
    settings_control(&assist, tr("Use configured models for ambiguous place names", "استخدام النماذج المُعدّة لأسماء الأماكن الملتبسة"), &model_assist);
    settings_control(&assist, tr("Allow remote models", "السماح بالنماذج البعيدة"), &remote_models);
    let preference_status = gtk::Label::new(None);
    preference_status.set_widget_name("location-model-settings-status");
    preference_status.set_wrap(true);
    preference_status.set_selectable(true);
    align_label(&preference_status);
    preference_status.set_visible(false);
    if let Some(error) = settings.status() {
        model_assist.set_sensitive(false);
        remote_models.set_sensitive(false);
        preference_status.set_visible(true);
        preference_status.set_text(&format!("{}: {error}",
            tr("Cannot read settings; fix the settings file and reopen this window",
               "تعذّر قراءة الإعدادات؛ أصلح ملف الإعدادات ثم أعد فتح هذه النافذة"), error = error));
    }
    advanced_body.append(&preference_status);
    let privacy = gtk::Label::new(Some(tr("Maps and photo locations stay on this device.",
        "تبقى الخرائط ومواقع الصور على هذا الجهاز.")));
    privacy.set_wrap(true);
    align_label(&privacy);
    privacy.add_css_class("dim-label");
    advanced_body.append(&privacy);
    advanced.set_child(Some(&advanced_body));
    root.append(&advanced);

    let attribution = gtk::Label::new(Some(tr("Map data © OpenStreetMap contributors · ODbL 1.0",
        "بيانات الخرائط © مساهمو OpenStreetMap · ODbL 1.0")));
    attribution.set_wrap(true);
    attribution.set_selectable(true);
    align_label(&attribution);
    attribution.add_css_class("dim-label");
    root.append(&attribution);

    let (sender, receiver) = mpsc::channel();
    let view = Rc::new(View {
        window: window.downgrade(),
        list: list.clone(),
        search: search.clone(),
        installed_header,
        available_header,
        installed_header_label,
        available_header_label,
        empty,
        selection,
        selected_title,
        map_status,
        map_download: map_download.clone(),
        map_delete: map_delete.clone(),
        place_status,
        place_download: place_download.clone(),
        place_delete: place_delete.clone(),
        import: import.clone(),
        result,
        activity,
        map_activity,
        map_progress,
        map_activity_status,
        pause: pause.clone(),
        resume: resume.clone(),
        cancel: cancel.clone(),
        geo_activity,
        geo_progress,
        geo_status,
        geo_cancel: geo_cancel.clone(),
        installed_summary,
        area_status,
        area_clear: area_clear.clone(),
        folder,
        change_folder: change_folder_button.clone(),
        model_assist: model_assist.clone(),
        remote_models: remote_models.clone(),
        preference_status,
        rows: RefCell::new(Vec::new()),
        countries: RefCell::new(Vec::new()),
        installed: RefCell::new(HashMap::new()),
        geo_installed: RefCell::new(None),
        areas: RefCell::new(None),
        area_generation: Cell::new(0),
        geo_refresh_generation: Cell::new(0),
        installed_loaded: Cell::new(false),
        refresh_generation: Cell::new(0),
        pending: Cell::new(false),
        geo_pending: Cell::new(false),
        last_phase: Cell::new(DownloadPhase::Idle),
        last_geo_phase: Cell::new(GeoPhase::Idle),
        snapshot: RefCell::new(DownloadStatus::default()),
        preferences_path: settings.path().to_path_buf(),
        preference_errors: RefCell::new(HashMap::new()),
        restoring_preference: Cell::new(false),
        sender,
    });

    {
        let weak = Rc::downgrade(&view);
        search.connect_search_changed(move |_| {
            if let Some(view) = weak.upgrade() { view.update_rows(); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        model_assist.connect_active_notify(move |control| {
            if let Some(view) = weak.upgrade() { view.save_preference("location_model_assist", control.is_active(), control); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        remote_models.connect_active_notify(move |control| {
            if let Some(view) = weak.upgrade() { view.save_preference("location_allow_remote_models", control.is_active(), control); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        list.connect_row_selected(move |_, _| {
            if let Some(view) = weak.upgrade() { view.update_controls(); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        map_download.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let Some(code) = view.selected_code() else { return };
            view.run(tr("Starting download…", "جارٍ بدء التنزيل…"), move || offline_maps::manager().start(&code));
        });
    }
    {
        let weak = Rc::downgrade(&view);
        map_delete.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let Some(code) = view.selected_code() else { return };
            delete_map(&view, code);
        });
    }
    {
        let weak = Rc::downgrade(&view);
        import.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let Some(code) = view.selected_code() else { return };
            import_map(&view, code);
        });
    }
    {
        let weak = Rc::downgrade(&view);
        place_download.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let Some(code) = view.selected_code() else { return };
            check_place_size(&view, code);
        });
    }
    {
        let weak = Rc::downgrade(&view);
        place_delete.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let Some(code) = view.selected_code() else { return };
            delete_place_names(&view, code);
        });
    }
    {
        let weak = Rc::downgrade(&view);
        pause.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { view.run(tr("Pausing…", "جارٍ الإيقاف المؤقت…"), || offline_maps::manager().pause()); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        resume.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { view.run(tr("Resuming…", "جارٍ الاستئناف…"), || offline_maps::manager().resume()); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        cancel.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { view.run(tr("Cancelling…", "جارٍ الإلغاء…"), || offline_maps::manager().cancel()); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        geo_cancel.connect_clicked(move |button| {
            let Some(view) = weak.upgrade() else { return };
            button.set_sensitive(false);
            let sender = view.sender.clone();
            std::thread::spawn(move || {
                let result = geo_download::manager().cancel().map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(Event::GeoCancelled(result));
            });
        });
    }
    {
        let weak = Rc::downgrade(&view);
        area_clear.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { clear_areas(&view); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        change_folder_button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { change_folder(&view); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        open.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() { open_folder(&view); }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        refresh.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.result.set_text("");
                view.refresh_installed();
                view.refresh_areas();
                view.refresh_geo_installed();
            }
        });
    }

    let language = localization::LANGUAGES[localization::current()].0.to_owned();
    let sender = view.sender.clone();
    std::thread::spawn(move || {
        let mut countries: Vec<_> = snapx::geo_location::countries().iter().map(|country| CountryInfo {
            code: country.code.clone(),
            english: country.name.clone(),
            name: snapx::geo_location::country_name(&country.code, &language).map(str::to_owned).unwrap_or_else(|| country.name.clone()),
        }).collect();
        countries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.code.cmp(&b.code)));
        let _ = sender.send(Event::Countries(countries));
    });
    view.refresh_installed();
    view.refresh_areas();
    view.refresh_geo_installed();
    view.update_map_activity(offline_maps::manager().snapshot());
    view.update_geo_activity(&geo_download::manager().snapshot());
    view.update_storage();
    view.update_controls();

    glib::timeout_add_local(Duration::from_millis(250), move || {
        if view.window.upgrade().is_none_or(|window| !window.is_mapped()) { return glib::ControlFlow::Break; }
        while let Ok(event) = receiver.try_recv() {
            match event {
                Event::Preference(key, value, result) => {
                    let control = if key == "location_model_assist" { &view.model_assist } else { &view.remote_models };
                    match result {
                        Ok(()) => { view.preference_errors.borrow_mut().remove(key); }
                        Err(error) => {
                            view.restoring_preference.set(true);
                            control.set_active(!value);
                            view.restoring_preference.set(false);
                            view.preference_errors.borrow_mut().insert(key,
                                format!("{} ({key}): {error}", tr("Could not save; the change was reverted", "تعذّر الحفظ؛ أُلغي التغيير"), error = error, key = key));
                        }
                    }
                    let errors = view.preference_errors.borrow();
                    if errors.is_empty() {
                        view.preference_status.set_text("");
                        view.preference_status.set_visible(false);
                    } else {
                        view.preference_status.set_text(&errors.values().cloned().collect::<Vec<_>>().join("\n"));
                        view.preference_status.set_visible(true);
                    }
                    control.set_sensitive(true);
                }
                Event::GeoInstalled(generation, result) => {
                    if generation != view.geo_refresh_generation.get() { continue; }
                    match result {
                        Ok(packs) => *view.geo_installed.borrow_mut() = Some(packs),
                        Err(error) => {
                            *view.geo_installed.borrow_mut() = None;
                            view.result.set_text(&format!("{}: {error}", tr("Cannot list place names", "تعذّر عرض أسماء الأماكن"), error = error));
                        }
                    }
                    view.update_rows();
                }
                Event::GeoSize { code, region, result } => {
                    view.geo_pending.set(false);
                    match result {
                        Err(error) => {
                            view.result.set_text(&format!("{}: {error}", tr("Cannot check Geofabrik size", "تعذّر فحص حجم Geofabrik"), error = error));
                            view.update_controls();
                        }
                        Ok(size) => {
                            let Some(window) = view.window.upgrade() else { continue };
                            let size_text = size.map(map_sizes::megabytes)
                                .unwrap_or_else(|| tr("unknown", "غير معروف").to_owned());
                            let dialog = question_dialog(&window,
                                &format!("{} {code}?", tr("Download place names for", "تنزيل أسماء الأماكن لـ"), code = code),
                                &format!("{}: {size_text}. {}", tr("Download size", "حجم التنزيل"),
                                    tr("The map and photos are unchanged.", "تبقى الخريطة والصور دون تغيير."), size_text = size_text),
                                tr("Download", "تنزيل"));
                            let weak = Rc::downgrade(&view);
                            dialog.connect_response(move |dialog, response| {
                                dialog.close();
                                let Some(view) = weak.upgrade() else { return };
                                if response != gtk::ResponseType::Accept { view.update_controls(); return; }
                                view.geo_pending.set(true);
                                view.result.set_text(tr("Starting place-name download…", "جارٍ بدء تنزيل أسماء الأماكن…"));
                                view.update_controls();
                                let sender = view.sender.clone();
                                let region = region.clone();
                                std::thread::spawn(move || {
                                    let result = geo_download::manager().start_download(&region).map_err(|error| format!("{error:#}", error = error));
                                    let _ = sender.send(Event::GeoStarted(result));
                                });
                            });
                            dialog.present();
                        }
                    }
                }
                Event::GeoStarted(result) => {
                    view.geo_pending.set(false);
                    match result {
                        Ok(()) => { view.result.set_text(""); view.refresh_geo_installed(); }
                        Err(error) => view.result.set_text(&format!("{}: {error}", tr("Cannot start place-name download", "تعذّر بدء تنزيل أسماء الأماكن"), error = error)),
                    }
                    view.update_controls();
                }
                Event::GeoRemoved(result) => {
                    view.geo_pending.set(false);
                    match result {
                        Ok(()) => {
                            view.result.set_text(tr("Place names deleted.", "حُذفت أسماء الأماكن."));
                            view.refresh_geo_installed();
                        }
                        Err(error) => view.result.set_text(&format!("{}: {error}", tr("Cannot delete place names", "تعذّر حذف أسماء الأماكن"), error = error)),
                    }
                    view.update_controls();
                }
                Event::GeoCancelled(result) => {
                    if let Err(error) = result {
                        view.result.set_text(&format!("{}: {error}", tr("Cannot cancel place-name operation", "تعذّر إلغاء عملية أسماء الأماكن"), error = error));
                    }
                    view.update_controls();
                }
                Event::Countries(countries) => {
                    *view.countries.borrow_mut() = countries;
                    view.rebuild_rows();
                }
                Event::Installed(generation, installed, path) => {
                    if generation != view.refresh_generation.get() { continue; }
                    view.folder.set_text(&path.to_string_lossy());
                    match installed {
                        Ok(installed) => {
                            *view.installed.borrow_mut() = installed;
                            view.installed_loaded.set(true);
                        }
                        Err(error) => {
                            view.installed_loaded.set(false);
                            view.result.set_text(&format!("{}: {error}. {}", tr("Cannot list installed maps", "تعذّر عرض الخرائط المثبتة"),
                                tr("Check folder permissions, then refresh.", "تحقق من صلاحيات المجلد ثم حدّث القائمة."), error = error));
                        }
                    }
                    view.rebuild_rows();
                    view.update_storage();
                    view.update_controls();
                }
                Event::Areas(generation, result) => {
                    if generation != view.area_generation.get() { continue; }
                    *view.areas.borrow_mut() = Some(result);
                    view.update_storage();
                    view.update_controls();
                }
                Event::Done(result) => {
                    view.pending.set(false);
                    match result {
                        Ok(()) => {
                            view.result.set_text("");
                            view.refresh_installed();
                            view.refresh_areas();
                        }
                        Err(error) => view.result.set_text(&format!("{}: {error}", tr("Map action failed", "فشلت عملية الخريطة"), error = error)),
                    }
                    view.update_controls();
                }
                Event::OpenFolder(result) => match result {
                    Ok(path) => {
                        let uri = gtk::gio::File::for_path(path).uri();
                        let weak = Rc::downgrade(&view);
                        glib::MainContext::default().spawn_local(async move {
                            if let Err(error) = gtk::gio::AppInfo::launch_default_for_uri_future(&uri, None::<&gtk::gio::AppLaunchContext>).await {
                                if let Some(view) = weak.upgrade() {
                                    view.result.set_text(&format!("{}: {error}", tr("Cannot open folder", "تعذّر فتح المجلد"), error = error));
                                }
                            }
                        });
                    }
                    Err(error) => view.result.set_text(&format!("{}: {error}", tr("Cannot open folder", "تعذّر فتح المجلد"), error = error)),
                },
            }
        }
        view.update_map_activity(offline_maps::manager().snapshot());
        view.update_geo_activity(&geo_download::manager().snapshot());
        glib::ControlFlow::Continue
    });
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn find(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if root.widget_name() == name { return Some(root.clone()); }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, name) { return Some(found); }
            child = widget.next_sibling();
        }
        None
    }

    fn pump_until(done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            while context.pending() { context.iteration(false); }
            assert!(Instant::now() < deadline, "timed out waiting for map settings");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn country(code: &str) -> CountryInfo {
        CountryInfo { code: code.into(), name: code.into(), english: code.into() }
    }

    #[test]
    fn installed_countries_sort_before_available_countries() {
        let countries = vec![country("AU"), country("DE"), country("EG"), country("FR")];
        let mut installed = HashMap::new();
        installed.insert("EG".into(), MapInfo { bytes: 10, version: None });
        installed.insert("FR".into(), MapInfo { bytes: 20, version: None });
        let (installed_list, available_list) = grouped_countries(&countries, &installed);
        let ordered: Vec<_> = installed_list.into_iter().chain(available_list).map(|c| c.code.as_str()).collect();
        assert_eq!(ordered, ["EG", "FR", "AU", "DE"]);
    }

    #[test]
    fn idle_and_complete_map_jobs_have_no_controls() {
        for phase in [DownloadPhase::Idle, DownloadPhase::Complete, DownloadPhase::Cancelled] {
            assert_eq!(map_job_actions(phase), JobActions::default(), "{phase:?}");
        }
        assert!(map_job_actions(DownloadPhase::Downloading).pause);
        assert!(map_job_actions(DownloadPhase::Downloading).cancel);
        assert!(!map_job_actions(DownloadPhase::Downloading).resume);
        assert!(map_job_actions(DownloadPhase::Paused).resume);
        assert!(!map_job_actions(DownloadPhase::Paused).pause);
        assert!(map_job_actions(DownloadPhase::Failed).error);
        assert!(!map_job_actions(DownloadPhase::Failed).progress);
    }

    #[test]
    fn map_status_does_not_repeat_the_completion_message() {
        let complete = DownloadStatus {
            country_code: Some("EG".into()),
            phase: DownloadPhase::Complete,
            message: "Map installed".into(),
            ..DownloadStatus::default()
        };
        assert_eq!(map_status_text(&complete), "");
        let failed = DownloadStatus {
            country_code: Some("EG".into()),
            phase: DownloadPhase::Failed,
            message: "disk full".into(),
            ..DownloadStatus::default()
        };
        let text = map_status_text(&failed);
        assert!(text.contains("EG"));
        assert!(text.contains("disk full"));
        let downloading = DownloadStatus {
            country_code: Some("EG".into()),
            phase: DownloadPhase::Downloading,
            bytes: 120_000_000,
            ..DownloadStatus::default()
        };
        assert!(map_status_text(&downloading).contains("114.4 MB"));
    }

    #[test]
    fn actions_describe_the_selected_country_with_a_size() {
        let text = action_size_text(None, "EG");
        assert!(text.contains("MB"), "{text}");
        assert!(map_sizes::estimate("EG").is_some());
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn location_switches_persist_and_revert_a_failed_save() {
        fn expand_advanced(root: &gtk::Box) {
            let children = root.observe_children();
            let advanced = (0..children.n_items())
                .filter_map(|index| children.item(index).and_downcast::<gtk::Expander>())
                .next().expect("storage and advanced expander");
            advanced.set_expanded(true);
        }
        gtk::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{ "unrelated": "preserved" }"#).unwrap();
        query_session::with_file(path.clone(), || {
            let window = gtk::Window::new();
            let root = build(&window);
            window.set_child(Some(&root)); window.present();
            expand_advanced(&root);
            pump_until(|| window.is_mapped());
            let assist = find(root.upcast_ref(), "location-model-assist").unwrap().downcast::<gtk::Switch>().unwrap();
            let remote = find(root.upcast_ref(), "location-allow-remote-models").unwrap().downcast::<gtk::Switch>().unwrap();
            assert!(assist.is_active());
            assert!(!remote.is_active());
            assist.set_active(false);
            remote.set_active(true);
            pump_until(|| assist.is_sensitive() && remote.is_sensitive());
            let saved = query_session::snapshot();
            assert_eq!(saved.value()["location_model_assist"], false);
            assert_eq!(saved.value()["location_allow_remote_models"], true);
            assert_eq!(saved.value()["unrelated"], "preserved");
            window.close();

            let reopened = gtk::Window::new();
            let root = build(&reopened);
            reopened.set_child(Some(&root)); reopened.present();
            expand_advanced(&root);
            pump_until(|| reopened.is_mapped());
            let assist = find(root.upcast_ref(), "location-model-assist").unwrap().downcast::<gtk::Switch>().unwrap();
            let remote = find(root.upcast_ref(), "location-allow-remote-models").unwrap().downcast::<gtk::Switch>().unwrap();
            let status = find(root.upcast_ref(), "location-model-settings-status").unwrap().downcast::<gtk::Label>().unwrap();
            assert!(!assist.is_active());
            assert!(remote.is_active());
            std::fs::write(&path, "{broken").unwrap();
            assist.set_active(true);
            pump_until(|| assist.is_sensitive());
            assert!(!assist.is_active(), "failed saves revert the switch");
            assert!(status.text().contains("location_model_assist"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
            reopened.close();
        });
    }
}
