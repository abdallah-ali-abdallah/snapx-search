//! OCR and ebook extraction controls. Opening this page never starts a helper or downloads models.
use std::rc::Rc;

use gtk4 as gtk;
use gtk::prelude::*;
use serde_json::Value;
use snapx::ocr::Config;

pub struct Page {
    pub root: gtk::Box,
    pub snapshot: Rc<dyn Fn() -> Vec<String>>,
    pub config: Rc<dyn Fn() -> Result<Config, String>>,
}

pub fn build(settings: &Value) -> Page {
    let current = Config::from_settings(settings);
    let root = crate::settings_page();
    crate::settings_heading(&root, "OCR and extraction",
        "Read words from screenshots, scanned pages and embedded images. Saving does not reindex or erase existing text; later file changes or explicit rebuilds can replace it.");
    let enabled = gtk::Switch::new();
    enabled.set_widget_name("ocr-enabled");
    enabled.set_active(current.enabled);
    let helper = gtk::Entry::new();
    helper.set_widget_name("ocr-helper-path");
    helper.set_text(&current.helper_path);
    helper.set_placeholder_text(Some(crate::localization::text("Automatic discovery")));
    helper.set_hexpand(true);
    let model = gtk::DropDown::from_strings(&["Automatic (CPU v5 / CUDA v6)", "PP-OCRv5 mobile", "PP-OCRv6"].map(crate::localization::text));
    model.set_widget_name("ocr-model");
    model.set_selected(match current.model.as_str() { "v5" => 1, "v6" => 2, _ => 0 });
    let tessdata = gtk::Entry::new();
    tessdata.set_widget_name("ocr-arabic-tessdata");
    tessdata.set_text(&current.arabic_tessdata);
    tessdata.set_placeholder_text(Some(crate::localization::text("Automatic discovery")));
    tessdata.set_hexpand(true);
    let ebook = gtk::Entry::new();
    ebook.set_widget_name("ocr-ebook-convert");
    ebook.set_text(&current.ebook_convert);
    ebook.set_placeholder_text(Some(crate::localization::text("Automatic discovery")));
    ebook.set_hexpand(true);
    let group = crate::settings_group(&root);
    crate::settings_control(&group, "Enable OCR", &enabled);
    crate::settings_control(&group, "OCR helper path", &helper);
    crate::settings_control(&group, "Model variant", &model);
    crate::settings_control(&group, "Arabic tessdata directory", &tessdata);
    crate::settings_control(&group, "ebook-convert path", &ebook);

    let note = gtk::Label::new(Some(crate::localization::text("Leave paths blank for automatic discovery. Paths must point to existing executable files; the Arabic directory must contain ara.traineddata. Existing SNAPX_OCR and SNAPX_OCR_MODEL environment overrides take precedence. TESSDATA_PREFIX and SNAPX_EBOOK_CONVERT are tried first when usable.")));
    note.set_wrap(true); note.set_max_width_chars(55); note.set_xalign(0.0); note.add_css_class("dim-label");
    root.append(&note);
    crate::settings_heading(&root, "Availability", "File presence only; the helper and models are not started or verified here.");
    let status = gtk::Label::new(None);
    status.set_widget_name("ocr-status");
    status.set_wrap(true); status.set_max_width_chars(55); status.set_xalign(0.0); status.set_selectable(true);
    root.append(&status);
    let limits = gtk::Label::new(Some(crate::localization::text("The bundled recognizer supports Latin and Chinese, not every language. Optional Tesseract Arabic adds searchable text but no Arabic preview boxes; line boxes come from the primary helper. Custom helpers report their own capabilities. OCR cannot read every scan. Disabling OCR does not disable Joplin's import of OCR text already produced by Joplin; its separate setting controls that.\n\nThe current bundled helper refuses model downloads during indexing. Install models explicitly with scripts/setup-ocr.sh (select SNAPX_OCR_MODEL=v5 or v6 when running it). Older installed helper copies must be updated with that script; third-party helpers control their own downloads.")));
    limits.set_wrap(true); limits.set_max_width_chars(55); limits.set_xalign(0.0); limits.add_css_class("dim-label");
    root.append(&limits);

    let values: Rc<dyn Fn() -> Config> = {
        let enabled = enabled.clone(); let helper = helper.clone(); let model = model.clone();
        let tessdata = tessdata.clone(); let ebook = ebook.clone();
        Rc::new(move || Config {
            enabled: enabled.is_active(), helper_path: helper.text().trim().to_string(),
            model: match model.selected() { 1 => "v5", 2 => "v6", _ => "auto" }.into(),
            arabic_tessdata: tessdata.text().trim().to_string(), ebook_convert: ebook.text().trim().to_string(),
        })
    };
    let update: Rc<dyn Fn()> = {
        let values = values.clone(); let status = status.clone();
        Rc::new(move || status.set_text(&status_text(&values())))
    };
    { let update = update.clone(); enabled.connect_active_notify(move |_| update()); }
    { let update = update.clone(); helper.connect_changed(move |_| update()); }
    { let update = update.clone(); model.connect_selected_notify(move |_| update()); }
    { let update = update.clone(); tessdata.connect_changed(move |_| update()); }
    { let update = update.clone(); ebook.connect_changed(move |_| update()); }
    update();
    let snapshot: Rc<dyn Fn() -> Vec<String>> = {
        let enabled = enabled.clone(); let helper = helper.clone(); let model = model.clone();
        let tessdata = tessdata.clone(); let ebook = ebook.clone();
        Rc::new(move || vec![enabled.is_active().to_string(), helper.text().to_string(), model.selected().to_string(),
            tessdata.text().to_string(), ebook.text().to_string()])
    };
    let config: Rc<dyn Fn() -> Result<Config, String>> = Rc::new(move || {
        let config = values(); config.validate()?; Ok(config)
    });
    Page { root, snapshot, config }
}

fn status_text(config: &Config) -> String {
    let helper = match config.helper() {
        Some(path) if snapx::tools::is_executable(&path) => crate::localization::format!("Helper found: {} (not tested)", path.display()),
        Some(path) => crate::localization::format!("Helper is not executable: {}", path.display()),
        None => crate::localization::text("No OCR helper found. Run scripts/setup-ocr.sh or choose an executable.").into(),
    };
    let arabic = if snapx::tools::path("tesseract").is_none() {
        crate::localization::text("Arabic unavailable: install Tesseract and ara.traineddata.").to_string()
    } else if let Some(path) = config.arabic_data() {
        crate::localization::format!("Arabic supplemental data found: {} (not tested)", path.display())
    } else {
        crate::localization::text("Arabic unavailable: install ara.traineddata or select its tessdata directory.").into()
    };
    let ebook = match config.converter() {
        Some(path) if snapx::tools::is_executable(&path) => crate::localization::format!("ebook-convert found: {} (not tested)", path.display()),
        Some(path) => crate::localization::format!("ebook-convert is not executable: {}", path.display()),
        None => crate::localization::text("ebook-convert not found. Install Calibre or choose its executable for supported ebook formats.").into(),
    };
    let overrides: Vec<String> = ["SNAPX_OCR", "SNAPX_OCR_MODEL", "TESSDATA_PREFIX", "SNAPX_EBOOK_CONVERT"].iter()
        .filter_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()).map(|value| format!("{name}={}", value.to_string_lossy(), name = name)))
        .collect();
    format!("{}\n{helper}\n{arabic}\n{ebook}{}", if config.enabled { crate::localization::text("OCR enabled for new work.") } else { crate::localization::text("OCR disabled for new work.") },
        if overrides.is_empty() { String::new() } else { crate::localization::format!("\nEnvironment overrides: {}", overrides.join(", ")) }, arabic = arabic, ebook = ebook, helper = helper)
}
