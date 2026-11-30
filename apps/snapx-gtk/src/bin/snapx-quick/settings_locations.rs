//! User-controlled offline map installation. All network and import work stays off GTK's thread.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use gtk4 as gtk;
use gtk::{glib, prelude::*};
use snapx::{geo_download::{self, Phase, Status}, geo_regions, place_search::{self, RegionPack}};

use super::{launcher_text, localization, settings_heading, shortcuts};

struct Country {
    code: String,
    name: String,
    english: String,
}

struct CountryRow {
    country: Country,
    row: gtk::ListBoxRow,
    status: gtk::Label,
}

fn country_installed(region: &str, packs: &[RegionPack]) -> bool {
    place_search::region_pack_id(region).is_some_and(|id| packs.iter().any(|pack| pack.id == id))
}

fn update_countries(rows: &[CountryRow], query: &str, installed: Option<&[RegionPack]>) {
    let query = query.trim().to_lowercase();
    for entry in rows {
        entry.row.set_visible(query.is_empty() || entry.country.name.to_lowercase().contains(&query)
            || entry.country.english.to_lowercase().contains(&query)
            || entry.country.code.to_lowercase().contains(&query));
        let text = match geo_regions::geofabrik_region(&entry.country.code) {
            None => launcher_text("No country extract; enter a region manually", "لا تتوفر بيانات للبلد؛ أدخل المنطقة يدويًا"),
            Some(_) if installed.is_none() => launcher_text("Installation status unavailable", "حالة التثبيت غير متاحة"),
            Some(region) if installed.is_some_and(|packs| country_installed(region, packs)) =>
                launcher_text("Installed", "مثبتة"),
            Some(_) => launcher_text("Available · not installed", "متاحة · غير مثبتة"),
        };
        entry.status.set_text(text);
    }
}

enum Event {
    Countries(Vec<Country>),
    Regions(u64, Result<Vec<RegionPack>, String>),
    DownloadSize { region: String, result: Result<Option<u64>, String> },
    Started(Result<(), String>),
    Cancelled(Result<(), String>),
    Removed(Result<(), String>),
}

enum Operation {
    Download(String),
    Import { region: String, path: PathBuf },
}

fn refresh_regions(sender: &mpsc::Sender<Event>, generation: &Cell<u64>) {
    let next = generation.get().wrapping_add(1);
    generation.set(next);
    let sender = sender.clone();
    std::thread::spawn(move || {
        let result = place_search::list_regions().map_err(|error| format!("{error:#}", error = error));
        let _ = sender.send(Event::Regions(next, result));
    });
}

fn start(operation: Operation, sender: mpsc::Sender<Event>) {
    std::thread::spawn(move || {
        let result = match operation {
            Operation::Download(region) => geo_download::manager().start_download(&region),
            Operation::Import { region, path } => geo_download::manager().start_import(&region, &path),
        }.map_err(|error| format!("{error:#}", error = error));
        let _ = sender.send(Event::Started(result));
    });
}

pub(super) fn job_active(phase: &Phase) -> bool {
    matches!(phase, Phase::Preparing | Phase::Downloading | Phase::Importing | Phase::Cancelling)
}

pub(super) fn job_text(snapshot: &Status) -> String {
    let phase = match &snapshot.phase {
        Phase::Idle => launcher_text("Ready", "جاهز"),
        Phase::Preparing => launcher_text("Preparing", "جارٍ التحضير"),
        Phase::Downloading => launcher_text("Downloading", "جارٍ التنزيل"),
        Phase::Importing => launcher_text("Importing", "جارٍ الاستيراد"),
        Phase::Cancelling => launcher_text("Cancelling", "جارٍ الإلغاء"),
        Phase::Complete => launcher_text("Location data installed", "ثُبّتت بيانات المواقع"),
        Phase::Failed => launcher_text("Location data operation failed", "فشلت عملية بيانات المواقع"),
        Phase::Cancelled => launcher_text("Cancelled", "أُلغي"),
    };
    let amount = if job_active(&snapshot.phase) {
        match snapshot.total {
            Some(total) if total > 0 => format!(" · {:.0}%", (snapshot.completed as f64 * 100.0 / total as f64).clamp(0.0, 100.0)),
            _ if snapshot.completed > 0 => format!(" · {}", snapshot.completed),
            _ => String::new(),
        }
    } else { String::new() };
    let region = snapshot.region.as_deref().map(|r| format!(" {r}", r = r)).unwrap_or_default();
    let message = if snapshot.message.is_empty() { String::new() } else { format!(" — {}", snapshot.message) };
    format!("{phase}{region}{amount}{message}", amount = amount, message = message, phase = phase, region = region)
}

pub(super) fn build(window: &gtk::Window) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    settings_heading(&root, launcher_text("Photo locations", "مواقع الصور"),
        launcher_text("City names work offline. Add OpenStreetMap data for city boundaries and nearby streets.",
                      "تعمل أسماء المدن دون اتصال. أضف بيانات OpenStreetMap لحدود المدن والشوارع القريبة."));

    let disclosure = gtk::Label::new(Some(launcher_text(
        "Checking or downloading sends the chosen region and your IP address to Geofabrik. Photo locations and filenames remain on this device.",
        "يرسل الفحص أو التنزيل المنطقة المختارة وعنوان IP إلى Geofabrik. تبقى مواقع الصور وأسماء الملفات على هذا الجهاز.")));
    disclosure.set_wrap(true); disclosure.set_max_width_chars(55); disclosure.set_xalign(0.0);
    disclosure.add_css_class("dim-label"); root.append(&disclosure);
    let separate = gtk::Label::new(Some(launcher_text(
        "Searchable boundaries and street names are a separate download from offline map tiles.",
        "حدود البحث وأسماء الشوارع تنزيل منفصل عن خرائط العرض دون اتصال.")));
    separate.set_wrap(true); separate.set_xalign(0.0); separate.add_css_class("dim-label"); root.append(&separate);

    let search = gtk::SearchEntry::new();
    search.set_widget_name("location-country-search");
    search.set_placeholder_text(Some(launcher_text("Search countries", "البحث عن البلدان")));
    root.append(&search);
    let countries = gtk::ListBox::new();
    countries.set_widget_name("location-country-list");
    countries.set_selection_mode(gtk::SelectionMode::Single);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_min_content_height(140); scroll.set_max_content_height(220);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&countries)); root.append(&scroll);
    let rows: Rc<RefCell<Vec<CountryRow>>> = Rc::new(RefCell::new(Vec::new()));
    let packs: Rc<RefCell<Option<Vec<RegionPack>>>> = Rc::new(RefCell::new(None));


    let region = gtk::Entry::new();
    region.set_widget_name("location-region");
    region.set_placeholder_text(Some("africa/egypt  ·  europe/germany/berlin"));
    region.set_width_chars(30);
    let region_label = gtk::Label::new(Some(launcher_text("Region identifier (manual entry for subregions or unsupported countries)", "معرّف المنطقة (إدخال يدوي للمناطق الفرعية أو البلدان غير المدعومة)")));
    region_label.set_mnemonic_widget(Some(&region)); region_label.set_xalign(0.0);
    root.append(&region_label); root.append(&region);
    {
        let rows = rows.clone(); let packs = packs.clone();
        search.connect_search_changed(move |search| {
            update_countries(&rows.borrow(), &search.text(), packs.borrow().as_deref());
        });
    }
    {
        let rows = rows.clone(); let region = region.clone();
        countries.connect_row_selected(move |_, selected| {
            if let Some(row) = selected.and_then(|row| rows.borrow().get(row.index() as usize).map(|entry| entry.country.code.clone())) {
                region.set_text(geo_regions::geofabrik_region(&row).unwrap_or(""));
            }
        });
    }

    let buttons = shortcuts::action_flow();
    let download = gtk::Button::with_label(launcher_text("Download region…", "تنزيل المنطقة…"));
    let import = gtk::Button::with_label(launcher_text("Import OSM file…", "استيراد ملف OSM…"));
    let remove = gtk::Button::with_label(launcher_text("Remove region…", "إزالة المنطقة…"));
    let cancel = gtk::Button::with_label(launcher_text("Cancel", "إلغاء"));
    download.set_widget_name("location-download"); import.set_widget_name("location-import");
    remove.set_widget_name("location-remove"); cancel.set_widget_name("location-cancel");
    cancel.set_sensitive(false);
    for button in [&download, &import, &remove, &cancel] { buttons.insert(button, -1); }
    root.append(&buttons);

    let status = gtk::Label::new(None);
    status.set_widget_name("location-status"); status.set_wrap(true); status.set_selectable(true); status.set_xalign(0.0);
    root.append(&status);
    let job_status = gtk::Label::new(None);
    job_status.set_widget_name("location-job-status"); job_status.set_wrap(true); job_status.set_selectable(true); job_status.set_xalign(0.0);
    root.append(&job_status);
    let installed = gtk::Label::new(Some(launcher_text("Checking installed regions…", "جارٍ فحص المناطق المثبتة…")));
    installed.set_widget_name("location-installed"); installed.set_wrap(true); installed.set_selectable(true); installed.set_xalign(0.0);
    root.append(&installed);
    let attribution = gtk::Label::new(Some("GeoNames (CC BY 4.0) · Wikidata (CC0) · © OpenStreetMap contributors (ODbL 1.0)"));
    attribution.set_wrap(true); attribution.set_xalign(0.0); attribution.add_css_class("dim-label"); root.append(&attribution);

    let (sender, receiver) = mpsc::channel();
    let busy = Rc::new(Cell::new(false));
    let pending = Rc::new(Cell::new(false));
    let preflight = Rc::new(Cell::new(false));
    let was_active = Cell::new(false);
    let refresh_generation = Cell::new(0);
    let stop = Arc::new(AtomicBool::new(false));
    let set_busy: Rc<dyn Fn(bool)> = {
        let busy = busy.clone(); let download = download.clone(); let import = import.clone();
        let remove = remove.clone(); let region = region.clone();
        let countries = countries.clone(); let search = search.clone();
        Rc::new(move |active| {
            busy.set(active); download.set_sensitive(!active); import.set_sensitive(!active);
            remove.set_sensitive(!active); region.set_sensitive(!active);
            countries.set_sensitive(!active); search.set_sensitive(!active);
        })
    };
    let initial = geo_download::manager().snapshot();
    was_active.set(job_active(&initial.phase));
    set_busy(was_active.get());
    job_status.set_text(&job_text(&initial));
    let last_job_text = RefCell::new(job_text(&initial));
    cancel.set_sensitive(matches!(&initial.phase, Phase::Preparing | Phase::Downloading | Phase::Importing));
    {
        let stop = stop.clone(); let status = status.clone(); let preflight = preflight.clone(); let sender = sender.clone();
        cancel.connect_clicked(move |button| {
            button.set_sensitive(false);
            if preflight.get() {
                stop.store(true, Ordering::Release);
                status.set_text(launcher_text("Cancelling size check…", "جارٍ إلغاء فحص الحجم…"));
            } else {
                let sender = sender.clone();
                std::thread::spawn(move || {
                    let result = geo_download::manager().cancel().map_err(|error| format!("{error:#}", error = error));
                    let _ = sender.send(Event::Cancelled(result));
                });
            }
        });
    }
    {
        let region = region.clone(); let status = status.clone(); let sender = sender.clone();
        let set_busy = set_busy.clone(); let busy = busy.clone(); let stop = stop.clone();
        let pending = pending.clone(); let preflight = preflight.clone();
        download.connect_clicked(move |_| {
            if busy.get() { return; }
            let id = region.text().trim().to_owned();
            if id.is_empty() {
                status.set_text(launcher_text("Enter a region identifier first.", "أدخل معرّف المنطقة أولاً."));
                return;
            }
            stop.store(false, Ordering::Release); pending.set(true); preflight.set(true); set_busy(true);
            status.set_text(launcher_text("Checking download size…", "جارٍ فحص حجم التنزيل…"));
            let sender = sender.clone();
            std::thread::spawn(move || {
                let result = place_search::region_download_size(&id).map_err(|error| format!("{error:#}", error = error));
                let _ = sender.send(Event::DownloadSize { region: id, result });
            });
        });
    }
    {
        let weak = window.downgrade(); let region = region.clone(); let status = status.clone();
        let sender = sender.clone(); let busy = busy.clone(); let set_busy = set_busy.clone(); let pending = pending.clone();
        import.connect_clicked(move |_| {
            if busy.get() { return; }
            let id = region.text().trim().to_owned();
            if id.is_empty() {
                status.set_text(launcher_text("Enter a region identifier first.", "أدخل معرّف المنطقة أولاً."));
                return;
            }
            let Some(window) = weak.upgrade() else { return };
            let chooser = gtk::FileChooserNative::new(
                Some(launcher_text("Import OpenStreetMap extract", "استيراد بيانات OpenStreetMap")),
                Some(&window), gtk::FileChooserAction::Open,
                Some(launcher_text("Import", "استيراد")), Some(launcher_text("Cancel", "إلغاء")),
            );
            let filter = gtk::FileFilter::new(); filter.set_name(Some("OpenStreetMap PBF")); filter.add_pattern("*.pbf");
            chooser.add_filter(&filter);
            let sender = sender.clone(); let busy = busy.clone(); let set_busy = set_busy.clone(); let pending = pending.clone();
            let status = status.clone();
            let parent = window.downgrade();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept && !busy.get() {
                    if let Some(path) = chooser.file().and_then(|file| file.path()) {
                        if let Some(window) = parent.upgrade() {
                            let dialog = gtk::MessageDialog::builder().transient_for(&window).modal(true)
                                .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                                .text(&format!("{} {id}?", launcher_text("Import location search data for", "استيراد بيانات البحث عن المواقع لمنطقة"), id = id))
                                .secondary_text(launcher_text("Search data with the same identifier is replaced; the original PBF and offline map tiles are unchanged.",
                                                             "تُستبدل بيانات البحث ذات المعرّف نفسه؛ ولا يتغير ملف PBF الأصلي أو خرائط العرض."))
                                .build();
                            shortcuts::response_button(&dialog, launcher_text("Cancel", "إلغاء"), gtk::ResponseType::Cancel);
                            dialog.add_button(launcher_text("Import", "استيراد"), gtk::ResponseType::Accept);
                            dialog.set_default_response(gtk::ResponseType::Cancel);
                            let sender = sender.clone(); let busy = busy.clone(); let pending = pending.clone();
                            let set_busy = set_busy.clone(); let status = status.clone(); let id = id.clone();
                            dialog.connect_response(move |dialog, response| {
                                dialog.close();
                                if response != gtk::ResponseType::Accept || busy.get() { return; }
                                pending.set(true); set_busy(true);
                                status.set_text(launcher_text("Starting import…", "جارٍ بدء الاستيراد…"));
                                start(Operation::Import { region: id.clone(), path: path.clone() }, sender.clone());
                            });
                            dialog.present();
                        }
                    }
                }
                chooser.destroy();
            });
            chooser.show();
        });
    }
    {
        let weak = window.downgrade(); let region = region.clone(); let status = status.clone();
        let sender = sender.clone(); let busy = busy.clone(); let set_busy = set_busy.clone(); let pending = pending.clone();
        remove.connect_clicked(move |_| {
            if busy.get() { return; }
            let id = region.text().trim().to_owned();
            if id.is_empty() {
                status.set_text(launcher_text("Enter the installed region to remove.", "أدخل المنطقة المثبتة لإزالتها."));
                return;
            }
            let Some(window) = weak.upgrade() else { return };
            let dialog = gtk::MessageDialog::builder().transient_for(&window).modal(true)
                .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                .text(&format!("{} {id}?", launcher_text("Remove location search data", "إزالة بيانات البحث عن المواقع"), id = id))
                .secondary_text(launcher_text("Only this region's location search data is removed. Offline map tiles, photos and the photo index are unchanged.",
                                             "تُزال بيانات البحث لهذه المنطقة فقط. تبقى خرائط العرض والصور وفهرس الصور دون تغيير."))
                .build();
            shortcuts::response_button(&dialog, launcher_text("Cancel", "إلغاء"), gtk::ResponseType::Cancel);
            dialog.add_button(launcher_text("Remove", "إزالة"), gtk::ResponseType::Accept);
            dialog.set_default_response(gtk::ResponseType::Cancel);
            let sender = sender.clone(); let set_busy = set_busy.clone(); let status = status.clone(); let busy = busy.clone(); let pending = pending.clone();
            dialog.connect_response(move |dialog, response| {
                dialog.close();
                if response != gtk::ResponseType::Accept || busy.get() { return; }
                pending.set(true); set_busy(true); status.set_text(launcher_text("Removing region…", "جارٍ إزالة المنطقة…"));
                let sender = sender.clone(); let id = id.clone();
                std::thread::spawn(move || {
                    let result = place_search::remove_region(&id).map_err(|error| format!("{error:#}", error = error));
                    let _ = sender.send(Event::Removed(result));
                });
            });
            dialog.present();
        });
    }
    {
        let language = localization::LANGUAGES[localization::current()].0.to_owned();
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut countries: Vec<_> = snapx::geo_location::countries().iter().map(|country| Country {
                code: country.code.clone(), english: country.name.clone(),
                name: snapx::geo_location::country_name(&country.code, &language)
                    .map(str::to_owned).unwrap_or_else(|| country.name.clone()),
            }).collect();
            countries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.code.cmp(&b.code)));
            let _ = sender.send(Event::Countries(countries));
        });
    }
    refresh_regions(&sender, &refresh_generation);
    {
        let weak = window.downgrade(); let sender = sender.clone(); let stop = stop.clone();
        let set_busy = set_busy.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(window) = weak.upgrade().filter(|window| window.is_visible()) else {
                return glib::ControlFlow::Break;
            };
            while let Ok(event) = receiver.try_recv() {
                match event {
                    Event::Countries(items) => {
                        for country in items {
                            let row = gtk::ListBoxRow::new();
                            let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
                            let name = gtk::Label::new(Some(&format!("{} · {}", country.name, country.code)));
                            name.set_xalign(0.0);
                            let state = gtk::Label::new(None); state.set_xalign(0.0); state.add_css_class("dim-label");
                            content.append(&name); content.append(&state); row.set_child(Some(&content));
                            countries.append(&row);
                            rows.borrow_mut().push(CountryRow { country, row, status: state });
                        }
                        update_countries(&rows.borrow(), &search.text(), packs.borrow().as_deref());
                    }
                    Event::Regions(generation, _) if generation != refresh_generation.get() => {}
                    Event::Regions(_, Ok(regions)) => {
                        let text = if regions.is_empty() {
                            launcher_text("No regional maps installed; city results are approximate.", "لا توجد خرائط مناطق مثبتة؛ نتائج المدن تقريبية.").to_string()
                        } else {
                            regions.iter().map(|pack| format!("{} · {} cities · {} streets", pack.id, pack.city_count, pack.street_count)).collect::<Vec<_>>().join("\n")
                        };
                        installed.set_text(&text);
                        *packs.borrow_mut() = Some(regions);
                        update_countries(&rows.borrow(), &search.text(), packs.borrow().as_deref());
                    }
                    Event::Regions(_, Err(error)) => {
                        *packs.borrow_mut() = None;
                        update_countries(&rows.borrow(), &search.text(), None);
                        installed.set_text(&format!("{}: {error}", launcher_text("Cannot read installed regions", "تعذّرت قراءة المناطق المثبتة"), error = error));
                    }
                    Event::DownloadSize { region, result } => {
                        if stop.load(Ordering::Acquire) { preflight.set(false); pending.set(false); status.set_text(launcher_text("Cancelled.", "أُلغي.")); continue; }
                        match result {
                            Err(error) => { preflight.set(false); pending.set(false); status.set_text(&format!("{}: {error}", launcher_text("Cannot check region", "تعذّر فحص المنطقة"), error = error)); }
                            Ok(size) => {
                                let size = size.map(super::rough_size).unwrap_or_else(|| launcher_text("unknown size", "حجم غير معروف").into());
                                let dialog = gtk::MessageDialog::builder().transient_for(&window).modal(true)
                                    .message_type(gtk::MessageType::Question).buttons(gtk::ButtonsType::None)
                                    .text(&format!("{} {region}?", launcher_text("Download location search data for", "تنزيل بيانات البحث عن المواقع لمنطقة"), region = region))
                                    .secondary_text(&format!("{}: {size}. {}", launcher_text("Download size", "حجم التنزيل"),
                                        launcher_text("Import needs disk space and replaces search data with the same identifier; offline map tiles are unchanged.", "يحتاج الاستيراد إلى مساحة ويستبدل بيانات البحث ذات المعرّف نفسه؛ ولا تتغير خرائط العرض."), size = size))
                                    .build();
                                shortcuts::response_button(&dialog, launcher_text("Cancel", "إلغاء"), gtk::ResponseType::Cancel);
                                dialog.add_button(launcher_text("Download", "تنزيل"), gtk::ResponseType::Accept);
                                dialog.set_default_response(gtk::ResponseType::Cancel);
                                let sender = sender.clone(); let stop = stop.clone(); let pending = pending.clone(); let preflight = preflight.clone(); let status = status.clone();
                                dialog.connect_response(move |dialog, response| {
                                    dialog.close(); preflight.set(false);
                                    if response == gtk::ResponseType::Accept && !stop.load(Ordering::Acquire) {
                                        status.set_text(launcher_text("Starting download…", "جارٍ بدء التنزيل…"));
                                        start(Operation::Download(region.clone()), sender.clone());
                                    } else {
                                        pending.set(false); status.set_text(launcher_text("Cancelled.", "أُلغي."));
                                    }
                                });
                                dialog.present();
                            }
                        }
                    }
                    Event::Started(result) => {
                        pending.set(false);
                        match result {
                            Ok(()) => { status.set_text(""); refresh_regions(&sender, &refresh_generation); }
                            Err(error) => status.set_text(&format!("{}: {error}", launcher_text("Cannot start location operation", "تعذّر بدء عملية المواقع"), error = error)),
                        }
                    }
                    Event::Cancelled(result) => {
                        if let Err(error) = result {
                            status.set_text(&format!("{}: {error}", launcher_text("Cannot cancel location operation", "تعذّر إلغاء عملية المواقع"), error = error));
                        }
                    }
                    Event::Removed(result) => {
                        pending.set(false);
                        match result {
                            Ok(()) => status.set_text(launcher_text("Region removed.", "أُزيلت المنطقة.")),
                            Err(error) => status.set_text(&format!("{}: {error}", launcher_text("Cannot remove region", "تعذّرت إزالة المنطقة"), error = error)),
                        }
                        refresh_regions(&sender, &refresh_generation);
                    }
                }
            }
            let snapshot = geo_download::manager().snapshot();
            let active = job_active(&snapshot.phase);
            let text = job_text(&snapshot);
            job_status.set_text(&text);
            let changed = *last_job_text.borrow() != text;
            *last_job_text.borrow_mut() = text;
            let finished = matches!(&snapshot.phase, Phase::Complete | Phase::Failed | Phase::Cancelled);
            if (was_active.replace(active) && !active) || (finished && changed) { refresh_regions(&sender, &refresh_generation); }
            set_busy(pending.get() || active);
            cancel.set_sensitive((preflight.get() && !stop.load(Ordering::Acquire))
                || matches!(&snapshot.phase, Phase::Preparing | Phase::Downloading | Phase::Importing));
            glib::ControlFlow::Continue
        });
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_status_uses_the_stable_pack_id() {
        let region = "africa/egypt";
        let id = place_search::region_pack_id(region).unwrap();
        let pack = RegionPack { id: id.clone(), source: "local".into(), sha256: String::new(),
            imported_at: String::new(), city_count: 1, street_count: 2 };
        assert_ne!(id, region);
        assert!(country_installed(region, &[pack]));
        assert!(!country_installed("europe/germany", &[]));
        assert!(!country_installed("../invalid", &[]));
    }

    #[test]
    fn job_status_includes_phase_region_progress_and_error() {
        let mut status = Status { region: Some("africa/egypt".into()), phase: Phase::Downloading,
            completed: 25, total: Some(100), message: String::new() };
        let text = job_text(&status);
        assert!(text.contains("africa/egypt"));
        assert!(text.contains("25%"));
        assert!(job_active(&status.phase));
        status.phase = Phase::Failed;
        status.message = "disk full".into();
        assert!(job_text(&status).contains("disk full"));
        assert!(!job_active(&status.phase));
    }
}
