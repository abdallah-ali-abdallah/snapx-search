//! One searchable, lazily loaded model selector. Catalog reads never start a model.
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use snapx::launcher_runtime::decision_settings::{DecisionSettings, Source};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub label: String,
}
#[derive(Clone)]
pub struct Request {
    pub config: DecisionSettings,
    pub folder: PathBuf,
}
impl Request {
    pub fn key(&self) -> String {
        if self.config.source == Source::Managed {
            serde_json::json!(["managed", self.config.enabled, self.folder]).to_string()
        } else {
            serde_json::json!([
                "api",
                self.config.enabled,
                self.config.api.provider,
                self.config.api.base_url,
                self.config.api.protocol,
                self.config.api.credential_ref,
                self.config.api.allow_remote_https,
                self.config.api.allow_chat_fallback
            ])
            .to_string()
        }
    }
}
pub type Loader = Arc<dyn Fn(Request, Arc<AtomicBool>) -> Result<Vec<Model>, String> + Send + Sync>;
type Context = Rc<dyn Fn() -> Option<Request>>;

pub fn load(request: Request, cancel: Arc<AtomicBool>) -> Result<Vec<Model>, String> {
    if !request.config.enabled || cancel.load(Ordering::Relaxed) {
        return Err("Cancelled.".into());
    }
    let models = if request.config.source == Source::Managed {
        snapx::launcher_runtime::decision_runtime::discover_models(&request.folder)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|m| Model {
                label: m.name.unwrap_or_else(|| {
                    m.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                }),
                id: m.path.display().to_string(),
            })
            .collect()
    } else {
        let mut config = request.config;
        config.api.model = "catalog-discovery".into();
        let mut transport = config.transport(None, None)?;
        transport.timeout_ms = transport.timeout_ms.max(5000);
        snapx::decision::backend::discover_models(&transport, &cancel)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|m| Model {
                label: m.id.clone(),
                id: m.id,
            })
            .collect()
    };
    if cancel.load(Ordering::Relaxed) {
        Err("Cancelled.".into())
    } else {
        Ok(models)
    }
}

fn normalized(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(160)
        .collect()
}
fn edits(a: &[char], b: &[char]) -> usize {
    if a.len().abs_diff(b.len()) > 2 {
        return 3;
    }
    let mut previous_previous = vec![3; b.len() + 1];
    let mut previous: Vec<_> = (0..=b.len()).map(|n| n.min(3)).collect();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![3; b.len() + 1];
        row[0] = (i + 1).min(3);
        for (j, y) in b
            .iter()
            .enumerate()
            .take((i + 3).min(b.len()))
            .skip(i.saturating_sub(2))
        {
            row[j + 1] = (previous[j + 1] + 1)
                .min(row[j] + 1)
                .min(previous[j] + usize::from(x != y))
                .min(3);
            if i > 0 && j > 0 && a[i] == b[j - 1] && a[i - 1] == b[j] {
                row[j + 1] = row[j + 1].min(previous_previous[j - 1] + 1);
            }
        }
        previous_previous = previous;
        previous = row;
    }
    previous[b.len()]
}
fn score_one(candidate: &str, query: &str) -> Option<i32> {
    if candidate == query {
        return Some(10_000);
    }
    if candidate.starts_with(query) {
        return Some(9000 - candidate.len() as i32);
    }
    if let Some(position) = candidate.find(query) {
        return Some(8000 - position as i32 - candidate.len() as i32);
    }
    let wanted: Vec<_> = query.chars().take(64).collect();
    let chars: Vec<_> = candidate.chars().collect();
    let mut next = 0;
    let mut first = None;
    let mut last = 0;
    for (i, c) in chars.iter().enumerate() {
        if next < wanted.len() && *c == wanted[next] {
            first.get_or_insert(i);
            last = i;
            next += 1;
        }
    }
    if next == wanted.len() {
        return Some(
            7000 - 12 * (last + 1 - first.unwrap_or(0) - wanted.len()) as i32
                - first.unwrap_or(0) as i32,
        );
    }
    if wanted.len() >= 3 {
        let mut best = usize::MAX;
        for length in wanted.len().saturating_sub(2)..=(wanted.len() + 2).min(chars.len()) {
            if length > 0 {
                best = best.min(edits(&wanted, &chars[..length]));
            }
        }
        if best <= if wanted.len() >= 6 { 2 } else { 1 } {
            return Some(6000 - 200 * best as i32 - chars.len() as i32);
        }
    }
    None
}
pub fn ranked(models: &[Model], query: &str) -> Vec<Model> {
    let query = normalized(query);
    let mut results: Vec<_> = models
        .iter()
        .filter_map(|model| {
            let score = if query.is_empty() {
                Some(0)
            } else {
                let variants: std::collections::BTreeSet<_> = [
                    &model.id,
                    &model.label,
                    model.id.rsplit(['/', '\\']).next().unwrap_or(&model.id),
                ]
                .into_iter()
                .map(|s| normalized(s))
                .collect();
                variants.iter().filter_map(|s| score_one(s, &query)).max()
            }?;
            Some((score, model.clone()))
        })
        .collect();
    results.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| {
                a.1.id
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&a.1.id)
                    .to_lowercase()
                    .cmp(
                        &b.1.id
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(&b.1.id)
                            .to_lowercase(),
                    )
            })
            .then_with(|| a.1.id.to_lowercase().cmp(&b.1.id.to_lowercase()))
    });
    results.into_iter().map(|(_, model)| model).collect()
}

#[derive(Default)]
struct Catalog {
    generation: u64,
    key: Option<String>,
    models: Vec<Model>,
    loaded: bool,
    loading: bool,
    error: Option<String>,
}
impl Catalog {
    fn accepts(&self, generation: u64, key: &str, current: &str) -> bool {
        self.generation == generation && self.key.as_deref() == Some(key) && key == current
    }
}
#[derive(Clone)]
pub struct Picker(Rc<Inner>);
struct Inner {
    button: gtk::MenuButton,
    popup: gtk::Popover,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    scroll: gtk::ScrolledWindow,
    status: gtk::Label,
    retry: gtk::Button,
    browse: gtk::Button,
    manual: gtk::Button,
    api: RefCell<String>,
    managed: RefCell<String>,
    source: Cell<Source>,
    catalog: RefCell<Catalog>,
    rows: RefCell<Vec<Model>>,
    cancel: RefCell<Arc<AtomicBool>>,
    context: RefCell<Option<Context>>,
    loader: Loader,
    window: glib::WeakRef<gtk::Window>,
}
fn tr(en: &'static str, ar: &'static str) -> &'static str {
    if crate::localization::current() == 4 {
        ar
    } else {
        crate::localization::text(en)
    }
}
impl Picker {
    pub fn new(
        window: &gtk::Window,
        api: String,
        managed: Option<PathBuf>,
        source: Source,
        loader: Loader,
    ) -> Self {
        let button = gtk::MenuButton::new();
        button.set_widget_name("decision-model-picker");
        button.set_hexpand(true);
        let popup = gtk::Popover::new();
        popup.set_direction(if crate::localization::rtl() {
            gtk::TextDirection::Rtl
        } else {
            gtk::TextDirection::Ltr
        });
        popup.set_position(gtk::PositionType::Bottom);
        popup.set_widget_name("decision-model-popup");
        button.set_popover(Some(&popup));
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.set_margin_top(12);
        body.set_margin_bottom(12);
        body.set_margin_start(12);
        body.set_margin_end(12);
        body.set_size_request(390, -1);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr("Search models…", "ابحث عن نموذج…")));
        search.set_widget_name("decision-model-search");
        body.append(&search);
        let status = gtk::Label::new(None);
        status.set_widget_name("decision-model-catalog-status");
        status.set_wrap(true);
        status.set_max_width_chars(48);
        status.set_xalign(if crate::localization::rtl() { 1. } else { 0. });
        body.append(&status);
        let list = gtk::ListBox::new();
        list.set_widget_name("decision-model-results");
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(true);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_min_content_height(100);
        scroll.set_max_content_height(300);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&list));
        body.append(&scroll);

        let manual = gtk::Button::with_label(tr("Use exact model ID", "استخدام اسم النموذج كما كُتب"));
        manual.set_widget_name("decision-model-use-exact-id");
        body.append(&manual);
        let browse = gtk::Button::with_label(tr("Browse GGUF…", "اختيار ملف GGUF…"));
        browse.set_widget_name("decision-model-browse");
        body.append(&browse);
        let retry = gtk::Button::with_label(tr("Refresh models", "تحديث النماذج"));
        retry.set_widget_name("decision-model-retry");
        retry.add_css_class("flat");
        body.append(&retry);
        popup.set_child(Some(&body));
        let picker = Self(Rc::new(Inner {
            button,
            popup,
            search,
            list,
            scroll,
            status,
            retry,
            browse,
            manual,
            api: RefCell::new(api),
            managed: RefCell::new(managed.map(|p| p.display().to_string()).unwrap_or_default()),
            source: Cell::new(source),
            catalog: RefCell::new(Catalog::default()),
            rows: RefCell::new(Vec::new()),
            cancel: RefCell::new(Arc::new(AtomicBool::new(false))),
            context: RefCell::new(None),
            loader,
            window: window.downgrade(),
        }));
        picker.update_label();
        picker.render();
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.popup.connect_map(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let p = Picker(inner);
                    p.0.search.set_text("");
                    p.start(false);
                    p.0.search.grab_focus();
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.popup.connect_closed(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Picker(inner).cancel();
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.search.connect_changed(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Picker(inner).render();
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.retry.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let picker = Picker(inner);
                    picker.start(true);
                    picker.0.search.grab_focus();
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.list.connect_row_activated(move |_, row| {
                if let Some(inner) = weak.upgrade() {
                    let p = Picker(inner);
                    let selected = p.0.rows.borrow().get(row.index() as usize).cloned();
                    if let Some(model) = selected {
                        p.choose(model.id);
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.manual.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let p = Picker(inner);
                    let id = p.0.search.text().trim().to_string();
                    if !id.is_empty() {
                        p.choose(id);
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(&picker.0);
            picker.0.browse.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Picker(inner).browse();
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_name(Some("decision-model-navigation"));
        {
            let weak = Rc::downgrade(&picker.0);
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(inner) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                Picker(inner).key(key)
            });
        }
        picker.0.search.add_controller(keys);
        {
            let weak = Rc::downgrade(&picker.0);
            window.connect_hide(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Picker(inner).cancel();
                }
            });
        }
        picker
    }
    pub fn widget(&self) -> &gtk::MenuButton {
        &self.0.button
    }
    pub fn set_context(&self, context: Context) {
        *self.0.context.borrow_mut() = Some(context);
    }
    fn request(&self) -> Option<Request> {
        self.0.context.borrow().as_ref().and_then(|f| f())
    }
    pub fn api_id(&self) -> String {
        self.0.api.borrow().clone()
    }

    pub fn invalidate(&self) {
        if let Some(request) = self.request() {
            if self.0.catalog.borrow().key.as_deref() == Some(request.key().as_str()) {
                return;
            }
        }
        self.cancel();
        let mut state = self.0.catalog.borrow_mut();
        state.loaded = false;
        state.models.clear();
        state.error = None;
        drop(state);
        self.render();
        if self.0.popup.is_visible() {
            self.start(false);
        }
    }
    pub fn cancel(&self) {
        self.0.cancel.borrow().store(true, Ordering::Relaxed);
        let mut state = self.0.catalog.borrow_mut();
        if state.loading {
            state.loaded = false;
        }
        state.loading = false;
        state.generation = state.generation.wrapping_add(1);
    }
    fn selected(&self) -> String {
        if self.0.source.get() == Source::Managed {
            self.0.managed.borrow().clone()
        } else {
            self.api_id()
        }
    }
    fn update_label(&self) {
        let selected = self.selected();
        let display = if self.0.source.get() == Source::Managed {
            PathBuf::from(&selected)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            selected.clone()
        };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let text = gtk::Label::new(Some(if display.is_empty() {
            tr("Select a model", "اختر نموذجًا")
        } else {
            &display
        }));
        text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        text.set_max_width_chars(32);
        text.set_xalign(if crate::localization::rtl() { 1. } else { 0. });
        text.set_hexpand(true);
        row.append(&text);
        row.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        self.0.button.set_child(Some(&row));
        crate::shortcuts::set_accessible_label(&self.0.button, &text.text());
        self.0
            .button
            .set_tooltip_text((!selected.is_empty()).then_some(selected.as_str()));
    }
    fn choose(&self, id: String) {
        if self.0.source.get() == Source::Managed {
            *self.0.managed.borrow_mut() = id;
        } else {
            *self.0.api.borrow_mut() = id;
        }
        self.update_label();
        self.0.popup.popdown();
    }
    fn render(&self) {
        while let Some(child) = self.0.list.first_child() {
            self.0.list.remove(&child);
        }
        let query = self.0.search.text();
        let state = self.0.catalog.borrow();
        let selected = self.selected();
        let mut models = state.models.clone();
        if !selected.is_empty() && !models.iter().any(|m| m.id == selected) {
            models.push(Model {
                id: selected.clone(),
                label: selected.clone(),
            });
        }
        let mut rows = ranked(&models, &query);
        if query.is_empty() {
            if let Some(position) = rows.iter().position(|m| m.id == selected) {
                let current = rows.remove(position);
                rows.insert(0, current);
            }
        }
        rows.truncate(80);
        for model in &rows {
            let row = gtk::ListBoxRow::new();
            let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
            content.set_margin_top(7);
            content.set_margin_bottom(7);
            content.set_margin_start(8);
            content.set_margin_end(8);
            let text = gtk::Label::new(Some(&model.label));
            text.set_xalign(if crate::localization::rtl() { 1. } else { 0. });
            text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            text.set_max_width_chars(48);
            content.append(&text);
            if model.id != model.label {
                let id = gtk::Label::new(Some(&model.id));
                id.set_xalign(if crate::localization::rtl() { 1. } else { 0. });
                id.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                id.set_max_width_chars(48);
                id.add_css_class("dim-label");
                content.append(&id);
            }
            row.set_tooltip_text(Some(&model.id));
            row.set_child(Some(&content));
            self.0.list.append(&row);
        }
        *self.0.rows.borrow_mut() = rows;
        self.0.list.select_row(self.0.list.row_at_index(0).as_ref());
        self.0.status.set_text(if state.loading {
            tr("Loading model catalog…", "جارٍ تحميل قائمة النماذج…")
        } else if let Some(error) = &state.error {
            error
        } else if self.0.rows.borrow().is_empty() {
            tr(
                "No matching models. Try another search or refresh.",
                "لا توجد نماذج مطابقة. غيّر البحث أو حدّث القائمة.",
            )
        } else if !selected.is_empty() && !state.models.iter().any(|m| m.id == selected) {
            tr(
                "Your saved selection is kept even when it is not listed.",
                "يُحتفظ باختيارك المحفوظ حتى إن لم يظهر في القائمة.",
            )
        } else {
            tr(
                "Select a model. Compatibility still requires Test.",
                "اختر نموذجًا. يظل اختبار التوافق مطلوبًا.",
            )
        });
        self.0.retry.set_sensitive(!state.loading);
        self.0
            .browse
            .set_visible(self.0.source.get() == Source::Managed);
        let manual = self.0.source.get() == Source::Api
            && !query.trim().is_empty()
            && self.0.rows.borrow().is_empty()
            && !state.loading;
        self.0.manual.set_visible(manual);
        if manual {
            self.0.manual.set_label(&format!(
                "{}: {}",
                tr("Use exact model ID", "استخدام اسم النموذج كما كُتب"),
                query.trim()
            ));
        }
    }
    fn start(&self, force: bool) {
        let Some(request) = self.request() else {
            return;
        };
        if !request.config.enabled {
            return;
        }
        let key = request.key();
        {
            let state = self.0.catalog.borrow();
            if !force && state.key.as_deref() == Some(&key) && (state.loaded || state.loading) {
                return;
            }
        }
        self.cancel();
        let cancellation = Arc::new(AtomicBool::new(false));
        *self.0.cancel.borrow_mut() = cancellation.clone();
        let generation;
        {
            let mut state = self.0.catalog.borrow_mut();
            if state.key.as_deref() != Some(&key) {
                state.models.clear();
            }
            state.key = Some(key.clone());
            state.loading = true;
            state.error = None;
            generation = state.generation;
        }
        self.render();
        let loader = self.0.loader.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = loader(request, cancellation);
            let _ = sender.send(result);
        });
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local(Duration::from_millis(35), move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let picker = Picker(inner);
            let current = picker.request().map(|r| r.key()).unwrap_or_default();
            if !picker
                .0
                .catalog
                .borrow()
                .accepts(generation, &key, &current)
                || !picker.0.popup.is_visible()
            {
                return glib::ControlFlow::Break;
            }
            match receiver.try_recv() {
                Ok(result) => {
                    let mut state = picker.0.catalog.borrow_mut();
                    state.loading = false;
                    state.loaded = true;
                    match result {
                        Ok(mut models) => {
                            models.sort_by(|a, b| a.id.cmp(&b.id));
                            models.dedup_by(|a, b| a.id == b.id);
                            state.models = models;
                        }
                        Err(error) => state.error = Some(error),
                    };
                    drop(state);
                    picker.render();
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => {
                    let mut state = picker.0.catalog.borrow_mut();
                    state.loading = false;
                    state.error = Some(
                        tr(
                            "Catalog worker stopped. Refresh to retry.",
                            "توقف تحميل القائمة. حدّثها للمحاولة مجددًا.",
                        )
                        .into(),
                    );
                    drop(state);
                    picker.render();
                    glib::ControlFlow::Break
                }
            }
        });
    }
    fn key(&self, key: gtk::gdk::Key) -> glib::Propagation {
        match key {
            gtk::gdk::Key::Escape => self.0.popup.popdown(),
            gtk::gdk::Key::Up | gtk::gdk::Key::Down => {
                let count = self.0.rows.borrow().len() as i32;
                if count > 0 {
                    let selected = self.0.list.selected_row().map(|r| r.index()).unwrap_or(0);
                    let next = if key == gtk::gdk::Key::Down {
                        (selected + 1).min(count - 1)
                    } else {
                        (selected - 1).max(0)
                    };
                    self.0
                        .list
                        .select_row(self.0.list.row_at_index(next).as_ref());
                    if let Some(row) = self.0.list.row_at_index(next) {
                        let y = row.allocation().y() as f64;
                        let bottom = y + row.height() as f64;
                        let adjustment = self.0.scroll.vadjustment();
                        if y < adjustment.value() {
                            adjustment.set_value(y);
                        } else if bottom > adjustment.value() + adjustment.page_size() {
                            adjustment.set_value(bottom - adjustment.page_size());
                        }
                    }
                }
            }
            gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                if let Some(row) = self.0.list.selected_row() {
                    let model = self.0.rows.borrow().get(row.index() as usize).cloned();
                    if let Some(model) = model {
                        self.choose(model.id);
                    }
                } else if self.0.manual.is_visible() {
                    self.choose(self.0.search.text().trim().to_string());
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }
    fn browse(&self) {
        let Some(window) = self.0.window.upgrade() else {
            return;
        };
        self.0.popup.popdown();
        let dialog = gtk::FileChooserNative::new(
            Some(tr("Choose a GGUF model", "اختر نموذج GGUF")),
            Some(&window),
            gtk::FileChooserAction::Open,
            Some(tr("Choose", "اختيار")),
            Some(tr("Cancel", "إلغاء")),
        );
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("GGUF"));
        filter.add_pattern("*.gguf");
        dialog.add_filter(&filter);
        let weak = Rc::downgrade(&self.0);
        dialog.connect_response(move |dialog, response| {
            if response == gtk::ResponseType::Accept {
                if let (Some(inner), Some(path)) =
                    (weak.upgrade(), dialog.file().and_then(|f| f.path()))
                {
                    let picker = Picker(inner);
                    if picker.0.source.get() == Source::Managed {
                        picker.choose(path.display().to_string());
                    }
                }
            }
            dialog.destroy();
        });
        dialog.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn models() -> Vec<Model> {
        ["unrelated", "D3-lite-Q8", "org/d3-lite-f16", "d3-other-q8"]
            .into_iter()
            .map(|s| Model {
                id: s.into(),
                label: s.into(),
            })
            .collect()
    }
    #[test]
    fn fuzzy_abbreviations_typos_case_spaces_and_separators_rank_exact_ids() {
        for query in ["d3q8", "D3 Q8", "d3_q8", "d3-ltie-q8"] {
            assert_eq!(ranked(&models(), query)[0].id, "D3-lite-Q8");
        }
        assert!(ranked(&models(), "d3-ltie")
            .iter()
            .any(|m| m.id == "D3-lite-Q8"));
        assert!(ranked(&models(), "nothingmatches").is_empty());
    }
    #[test]
    fn stale_catalog_requires_current_key_and_generation() {
        let state = Catalog {
            generation: 3,
            key: Some("new".into()),
            ..Default::default()
        };
        assert!(state.accepts(3, "new", "new"));
        assert!(!state.accepts(2, "new", "new"));
        assert!(!state.accepts(3, "new", "changed-credential"));
    }
    #[test]
    fn catalog_key_tracks_origin_auth_source_folder_not_selected_id() {
        let mut request = Request {
            config: DecisionSettings::default(),
            folder: "/models".into(),
        };
        let initial = request.key();
        request.config.api.model = "another".into();
        assert_eq!(initial, request.key());
        request.config.api.base_url = "http://127.0.0.1:1234".into();
        assert_ne!(initial, request.key());
        let origin = request.key();
        request.config.api.credential_ref = Some(
            snapx::launcher_runtime::decision_settings::CredentialRef::Env {
                variable: "ANOTHER_CREDENTIAL".into(),
            },
        );
        assert_ne!(origin, request.key());
        request.config.source = Source::Managed;
        let managed = request.key();
        request.folder = "/other".into();
        assert_ne!(managed, request.key());
    }
}
