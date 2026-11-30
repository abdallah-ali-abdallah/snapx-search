//! Explicit, nonblocking Decision settings. Opening the page never starts a model.
#[path = "decision_model_picker.rs"]
mod model_picker;
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use model_picker::Picker as ModelPicker;
use serde_json::Value;
use snapx::launcher_runtime::{
    decision_runtime::ManagedDecision,
    decision_settings::{
        CredentialRef, DecisionSettings, Protocol, SearchProfile, Source, PROVIDERS,
    },
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, TryRecvError},
        Arc,
    },
    time::Duration,
};

pub struct Page {
    pub root: gtk::Box,
    pub snapshot: Rc<dyn Fn() -> Vec<String>>,
    pub config: Rc<dyn Fn() -> Result<DecisionSettings, String>>,
    pub cancel: Rc<dyn Fn()>,
}

fn tr(en: &'static str, ar: &'static str) -> &'static str {
    if crate::localization::current() == 4 {
        ar
    } else {
        crate::localization::text(en)
    }
}
fn entry(value: &str, name: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_text(value);
    entry.set_widget_name(name);
    entry.set_hexpand(true);
    entry
}
fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text(text)));
    label.set_wrap(true);
    label.set_xalign(0.);
    label.set_max_width_chars(58);
    label
}
fn spin(value: f64, min: f64, max: f64, step: f64) -> gtk::SpinButton {
    let widget = gtk::SpinButton::with_range(min, max, step);
    widget.set_value(value);
    widget
}

#[derive(Clone)]
struct Fields {
    base: DecisionSettings,
    enabled: gtk::Switch,
    semantic_filters: gtk::Switch,
    source: gtk::DropDown,
    provider: gtk::DropDown,
    endpoint: gtk::Entry,
    model: ModelPicker,
    local_model: gtk::DropDown,
    protocol: gtk::DropDown,
    auth: gtk::DropDown,
    credential: gtk::Entry,
    chat: gtk::Switch,
    device: gtk::Entry,
    gpu_layers: gtk::SpinButton,
    context: gtk::SpinButton,
    threads: gtk::SpinButton,
    deadline: gtk::SpinButton,
    idle: gtk::SpinButton,
    threshold: gtk::SpinButton,
}
impl Fields {
    fn raw(&self) -> Vec<String> {
        vec![
            self.enabled.is_active().to_string(),
            self.semantic_filters.is_active().to_string(),
            self.source.selected().to_string(),
            self.provider.selected().to_string(),
            self.endpoint.text().into(),
            self.model.api_id(),
            self.protocol.selected().to_string(),
            self.auth.selected().to_string(),
            self.credential.text().into(),
            self.chat.is_active().to_string(),
            self.local_model.selected().to_string(),
            self.device.text().into(),
            self.gpu_layers.value().to_string(),
            self.context.value().to_string(),
            self.threads.value().to_string(),
            self.deadline.value().to_string(),
            self.idle.value().to_string(),
            self.threshold.value().to_string(),
        ]
    }
    fn draft(&self) -> DecisionSettings {
        let mut config = self.base.clone();
        config.enabled = self.enabled.is_active();
        config.search_profile = if self.semantic_filters.is_active() {
            SearchProfile::FirstHit
        } else {
            SearchProfile::Balanced
        };
        config.source = if self.source.selected() == 0 {
            Source::Api
        } else {
            Source::Managed
        };
        config.api.provider = PROVIDERS[self.provider.selected() as usize].id.into();
        config.api.base_url = self.endpoint.text().trim().into();
        config.api.model = self.model.api_id();
        config.api.protocol = match self.protocol.selected() {
            1 => Protocol::SystemOneTyped,
            2 => Protocol::OpenAIDecisions,
            3 => Protocol::ChatStructuredFallback,
            _ => Protocol::Auto,
        };
        config.api.allow_chat_fallback = self.chat.is_active();
        config.api.credential_ref = match self.auth.selected() {
            1 => Some(CredentialRef::Env {
                variable: self.credential.text().trim().into(),
            }),
            2 => Some(CredentialRef::KeyFile {
                path: PathBuf::from(self.credential.text().trim()),
            }),
            _ => None,
        };

        config.managed.device =
            (!self.device.text().trim().is_empty()).then(|| self.device.text().trim().into());
        config.managed.gpu_layers = self.gpu_layers.value_as_int();
        config.managed.context_size = self.context.value_as_int() as u32;
        config.managed.threads =
            (self.threads.value_as_int() > 0).then(|| self.threads.value_as_int() as u32);
        config.policy.deadline_ms = self.deadline.value_as_int() as u64;
        config.policy.idle_unload_seconds = self.idle.value_as_int() as u64;
        config.policy.routing_threshold = self.threshold.value();
        if config.source == Source::Managed {
            config.select_managed_model(snapx::launcher_runtime::model_catalog::DecisionModelId::ALL[self.local_model.selected() as usize]);
        }
        config
    }
    fn read(&self) -> Result<DecisionSettings, String> {
        let config = self.draft();
        config.validate()?;
        Ok(config)
    }
}

#[derive(Clone, Copy)]
enum Action {
    Test,
    Start,
    Stop,
}
type Run =
    Arc<dyn Fn(DecisionSettings, Action, Arc<AtomicBool>) -> Result<String, String> + Send + Sync>;

fn run(
    config: DecisionSettings,
    action: Action,
    cancel: Arc<AtomicBool>,
) -> Result<String, String> {
    let manager = ManagedDecision::global();
    if matches!(action, Action::Stop) {
        return Ok(format!("{}", manager.stop().state));
    }
    if !config.enabled {
        return Err(crate::localization::text("Decision assistance is Off; no model was contacted.").into());
    }
    let ready = if config.source == Source::Managed {
        let (_, ready) = config.start_runtime(&manager, &cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(crate::localization::text("Cancelled.").into());
        }
        Some(ready)
    } else {
        None
    };
    if matches!(action, Action::Start) {
        return Ok(crate::localization::format!(
            "Local runtime ready (PID {}). Test its decision protocol before relying on it.",
            ready.ok_or("Choose Managed local first.")?.pid
        ));
    }
    let mut transport = config.transport(
        ready.as_ref().map(|r| r.endpoint.as_str()),
        ready.as_ref().map(|r| r.model.as_str()),
    )?;
    // Explicit tests allow a cold provider to load; the search deadline remains the saved value.
    transport.timeout_ms = transport.timeout_ms.max(10_000);
    let result =
        snapx::decision::backend::probe(&transport, &cancel).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err(crate::localization::text("Cancelled.").into());
    }
    if !result.ready {
        return Err(crate::localization::text("The server answered, but the selected decision protocol is not ready.").into());
    }
    Ok(format!(
        "{}: {}. {}",
        tr(
            "Synthetic decision test passed",
            "نجح اختبار القرار المصطنع"
        ),
        result.protocol,
        if result.capabilities.native_probabilities {
            tr("Native decision probabilities are available; use a threshold measured for this model.", "تتوفر احتمالات قرار أصلية؛ استخدم عتبة مقاسة لهذا النموذج.")
        } else {
            tr("Structured output is supported. A native-confidence threshold does not apply to this protocol.", "المخرجات المنظمة مدعومة. لا تنطبق عتبة الثقة الأصلية على هذا البروتوكول.")
        }
    ))
}

pub fn build(window: &gtk::Window, settings: &Value) -> Page {
    build_with(window, settings, Arc::new(run))
}

fn build_with(window: &gtk::Window, settings: &Value, execute: Run) -> Page {
    build_with_catalog(window, settings, execute, Arc::new(model_picker::load))
}

fn build_with_catalog(
    window: &gtk::Window,
    settings: &Value,
    execute: Run,
    catalog_loader: model_picker::Loader,
) -> Page {

    let parsed = DecisionSettings::from_settings(settings);
    let current = parsed.clone().unwrap_or_default();
    let root = crate::settings_page();
    crate::settings_heading(&root, tr("Search understanding and decision model", "فهم البحث ونموذج القرار"),
        tr("Model assistance is optional. Fast search continues when it is off or unavailable. Provider support is checked, not assumed.", "مساعدة النموذج اختيارية. يستمر البحث السريع عند إيقافها أو تعذرها. يُختبر دعم الخادم ولا يُفترض."));
    let general = crate::settings_group(&root);
    let semantic_filters = gtk::Switch::new();
    semantic_filters.set_active(current.search_profile == SearchProfile::FirstHit);
    semantic_filters.set_widget_name("decision-semantic-filters");
    semantic_filters.set_valign(gtk::Align::Center);
    let filter_controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let filter_help = gtk::MenuButton::new();
    filter_help.set_icon_name("dialog-question-symbolic");
    filter_help.add_css_class("flat");
    filter_help.set_widget_name("decision-semantic-filters-help");
    let help_hint = tr("About semantic filters", "شرح الفلاتر الدلالية");
    filter_help.set_tooltip_text(Some(help_hint));
    super::shortcuts::set_accessible_label(&filter_help, help_hint);
    let help_popup = gtk::Popover::new();
    help_popup.set_position(gtk::PositionType::Bottom);
    let help_content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    help_content.set_margin_top(16);
    help_content.set_margin_bottom(16);
    help_content.set_margin_start(16);
    help_content.set_margin_end(16);
    let help_title = label(tr("Apply semantic filters", "تطبيق الفلاتر الدلالية"));
    help_title.add_css_class("heading");
    help_title.set_xalign(if crate::localization::rtl() { 1.0 } else { 0.0 });
    let help_text = label(tr(
        "When on, Snapx uses supported details in your question, such as file type (PDF documents or images such as JPG photos) or modification dates, to narrow results and focus the search. This can improve the first result, but may leave out useful files.\n\nWhen off, Snapx keeps your wording and avoids applying inferred filters. Filters you select manually still apply.\n\nExample: “Find a PDF budget report edited last week” can limit results to PDFs modified last week.",
        "عند التفعيل، يستخدم Snapx قيودًا يفهمها من السؤال، مثل نوع الملف (مستندات PDF أو الصور مثل صور JPG) أو تاريخ التعديل، لتضييق النتائج وتركيز البحث. قد يجعل أول نتيجة أدق، لكنه قد يستبعد ملفات مفيدة.\n\nعند الإيقاف، يحتفظ Snapx بصيغة سؤالك ولا يفرض فلاتر مستنتجة. الفلاتر التي تختارها بنفسك تُطبّق دائمًا.\n\nمثال: «هات PDF تقرير الميزانية اللي اتعدل الأسبوع اللي فات» قد يحدد النتائج بملفات PDF التي عُدّلت الأسبوع السابق.",
    ));
    help_text.set_widget_name("decision-semantic-filters-help-text");
    help_text.set_max_width_chars(46);
    help_text.set_width_chars(40);
    help_text.set_xalign(if crate::localization::rtl() { 1.0 } else { 0.0 });
    help_content.append(&help_title);
    help_content.append(&help_text);
    help_popup.set_child(Some(&help_content));
    filter_help.set_popover(Some(&help_popup));
    filter_controls.append(&filter_help);
    filter_controls.append(&semantic_filters);
    crate::settings_control(
        &general,
        tr("Apply semantic filters", "تطبيق الفلاتر الدلالية"),
        &filter_controls,
    );
    let enabled = gtk::Switch::new();
    enabled.set_active(current.enabled);
    enabled.set_widget_name("decision-enabled");
    crate::settings_control(
        &general,
        tr("Use a decision model", "استخدام نموذج قرار"),
        &enabled,
    );
    let controls = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.append(&controls);
    let common = crate::settings_group(&controls);
    let source = gtk::DropDown::from_strings(&[
        tr("API server", "خادم API"),
        tr("Built-in engine", "المحرك المدمج"),
    ]);
    source.set_selected(u32::from(current.source == Source::Managed));
    source.set_widget_name("decision-source");
    crate::settings_control(&common, tr("Source", "المصدر"), &source);
    let api_model = if current.source == Source::Api {
        current.api.model.clone()
    } else {
        String::new()
    };
    let model = ModelPicker::new(
        window,
        api_model,
        None,
        Source::Api,
        catalog_loader,
    );
    let local_model = gtk::DropDown::from_strings(&["D3 Lite Q8", "D1 Omni 600M Q8", "D1 Omni 2B Q8"].map(crate::localization::text));
    local_model.set_widget_name("decision-local-model");
    local_model.set_selected(current.managed_model().and_then(|selected|
        snapx::launcher_runtime::model_catalog::DecisionModelId::ALL.iter().position(|model| *model == selected)).unwrap_or(0) as u32);
    let protocol = gtk::DropDown::from_strings(&[
        tr("Auto: typed protocols", "تلقائي: البروتوكولات المحددة"),
        "SystemOne typed",
        "OpenAI Decisions",
        tr(
            "Structured chat — opt-in fallback",
            "Chat منظّم — بديل اختياري",
        ),
    ]);
    protocol.set_selected(match current.api.protocol {
        Protocol::Auto => 0,
        Protocol::SystemOneTyped => 1,
        Protocol::OpenAIDecisions => 2,
        Protocol::ChatStructuredFallback => 3,
    });
    protocol.set_widget_name("decision-protocol");

    let api = gtk::Box::new(gtk::Orientation::Vertical, 8);
    controls.append(&api);
    let group = crate::settings_group(&api);
    crate::settings_control(&group, tr("Model", "النموذج"), model.widget());
    crate::settings_control(&group, tr("Protocol", "البروتوكول"), &protocol);
    let provider = gtk::DropDown::from_strings(&PROVIDERS.map(|p| crate::localization::text(p.label)));
    provider.set_selected(
        PROVIDERS
            .iter()
            .position(|p| p.id == current.api.provider)
            .unwrap_or(4) as u32,
    );
    crate::settings_control(&group, tr("Provider preset", "إعداد الخادم"), &provider);
    let endpoint = entry(&current.api.base_url, "decision-endpoint");
    crate::settings_control(&group, "Base URL", &endpoint);
    let auth = gtk::DropDown::from_strings(&[
        tr("No authentication", "بلا مصادقة"),
        tr("Environment variable", "متغير بيئة"),
        tr("Private key file (0600)", "ملف مفتاح خاص (0600)"),
    ]);
    auth.set_selected(match &current.api.credential_ref {
        None => 0,
        Some(CredentialRef::Env { .. }) => 1,
        Some(CredentialRef::KeyFile { .. }) => 2,
    });
    crate::settings_control(&group, tr("API credential", "اعتماد API"), &auth);
    let credential = entry(
        &match &current.api.credential_ref {
            Some(CredentialRef::Env { variable }) => variable.clone(),
            Some(CredentialRef::KeyFile { path }) => path.display().to_string(),
            None => String::new(),
        },
        "decision-credential-reference",
    );
    credential.set_placeholder_text(Some(tr(
        "Variable name or private file path; never paste a secret",
        "اسم المتغير أو مسار الملف الخاص؛ لا تلصق المفتاح",
    )));
    crate::settings_control(
        &group,
        tr("Credential reference", "مرجع الاعتماد"),
        &credential,
    );
    let chat = gtk::Switch::new();
    chat.set_active(current.api.allow_chat_fallback);
    crate::settings_control(
        &group,
        tr("Allow structured chat fallback", "السماح ببديل Chat المنظم"),
        &chat,
    );
    api.append(&label(tr("A configured server receives the query and bounded indexed text. Presets only fill an address; they do not establish model or protocol compatibility.", "يستقبل الخادم السؤال ونصًا مفهرسًا محدودًا. تملأ الإعدادات عنوانًا فقط ولا تثبت توافق النموذج أو البروتوكول.")));
    {
        let endpoint = endpoint.clone();
        provider.connect_selected_notify(move |selected| {
            if let Some(base) = PROVIDERS[selected.selected() as usize].base {
                endpoint.set_text(base);
            }
        });
    }
    {
        let credential = credential.clone();
        credential.set_sensitive(auth.selected() != 0);
        auth.connect_selected_notify(move |auth| credential.set_sensitive(auth.selected() != 0));
    }

    let managed = gtk::Box::new(gtk::Orientation::Vertical, 8);
    controls.append(&managed);
    crate::settings_heading(&managed, tr("Built-in search understanding", "فهم البحث بالمحرك المدمج"), tr(
        "Snapx installs and checks the engine and model files automatically after you save. No manual file selection is needed.",
        "يجهّز Snapx المحرك وملفات النموذج ويتحقق منها تلقائيًا بعد الحفظ. لا تحتاج لاختيار أي ملفات يدويًا."));
    let group = crate::settings_group(&managed);
    crate::settings_control(&group, tr("Model", "النموذج"), &local_model);
    let retry_setup = gtk::Button::with_label(tr("Retry setup", "إعادة محاولة التجهيز"));
    retry_setup.set_widget_name("decision-retry-setup");
    retry_setup.set_visible(false);
    managed.append(&retry_setup);
    let runtime_status = label(tr(
        "Save to apply your model selection. Snapx handles setup automatically.",
        "احفظ لتطبيق اختيار النموذج. يتولى Snapx التجهيز تلقائيًا.",
    ));
    root.append(&runtime_status);
    let advanced = gtk::Expander::new(Some(tr(
        "Advanced resources and limits",
        "الموارد والحدود المتقدمة",
    )));
    let advanced_body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let group = crate::settings_group(&advanced_body);
    let deadline = spin(current.policy.deadline_ms as f64, 50., 180000., 50.);
    crate::settings_control(
        &group,
        tr("Search deadline (ms)", "مهلة البحث (مللي ثانية)"),
        &deadline,
    );
    let idle = spin(current.policy.idle_unload_seconds as f64, 0., 86400., 30.);
    crate::settings_control(
        &group,
        tr(
            "Local idle unload (seconds)",
            "تفريغ المحلي عند الخمول (ثوانٍ)",
        ),
        &idle,
    );
    let threshold = spin(current.policy.routing_threshold, 0., 1., 0.05);
    threshold.set_digits(2);
    crate::settings_control(
        &group,
        tr("Native routing threshold", "عتبة التوجيه الأصلية"),
        &threshold,
    );
    let device = entry(
        current.managed.device.as_deref().unwrap_or(""),
        "decision-device",
    );
    device.set_placeholder_text(Some(tr("Automatic", "تلقائي")));
    crate::settings_control(&group, tr("Local GPU device", "جهاز GPU المحلي"), &device);
    let gpu_layers = spin(current.managed.gpu_layers as f64, -1., 10000., 1.);
    crate::settings_control(
        &group,
        tr(
            "GPU layers (-1 all, 0 CPU)",
            "طبقات GPU (-1 الكل، 0 المعالج)",
        ),
        &gpu_layers,
    );
    let context = spin(current.managed.context_size as f64, 512., 131072., 512.);
    crate::settings_control(
        &group,
        tr("Local context size", "حجم السياق المحلي"),
        &context,
    );
    let threads = spin(current.managed.threads.unwrap_or(0) as f64, 0., 1024., 1.);
    crate::settings_control(
        &group,
        tr("Local threads (0 automatic)", "الخيوط المحلية (0 تلقائي)"),
        &threads,
    );
    advanced_body.append(&label(tr("Confidence policies differ between native Decisions and generated chat output. Changing decision settings does not rebuild the file index.", "تختلف سياسة الثقة بين Decisions الأصلية ومخرجات Chat المولدة. تغيير إعدادات القرار لا يعيد بناء فهرس الملفات.")));
    advanced.set_child(Some(&advanced_body));
    controls.append(&advanced);
    let fields = Rc::new(Fields {
        base: current,
        enabled: enabled.clone(),
        semantic_filters,
        source: source.clone(),
        provider,
        endpoint,
        model,
        local_model,
        protocol,
        auth,
        credential,
        chat,
        device,
        gpu_layers,
        context,
        threads,
        deadline,
        idle,
        threshold,
    });
    {
        let fields = fields.clone();
        retry_setup.connect_clicked(move |_| {
            // Retrying operates only on the saved selection. Unsaved edits
            // must not silently start a download or change the running engine.
            if let Ok(saved) = std::fs::read(snapx::paths::settings_file()).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).ok_or(()) {
                if let Ok(saved) = DecisionSettings::from_settings(&saved) {
                    if saved.enabled && saved.source == Source::Managed && saved.signature() == fields.draft().signature() {
                        crate::search_controller::retry_decision_setup(&saved);
                    }
                }
            }
        });
    }
    {
        let chat = fields.chat.clone();
        let threshold = fields.threshold.clone();
        fields.protocol.connect_selected_notify(move |protocol| {
            let generated = protocol.selected() == 3;
            if generated {
                chat.set_active(true);
            }
            threshold.set_sensitive(!generated);
        });
        fields
            .threshold
            .set_sensitive(fields.protocol.selected() != 3);
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let test = gtk::Button::with_label(tr("Test synthetic decision", "اختبار قرار مصطنع"));
    test.set_widget_name("decision-test");
    let start = gtk::Button::with_label(tr("Start local", "تشغيل المحلي"));
    start.set_widget_name("decision-start");
    let stop = gtk::Button::with_label(tr("Stop local", "إيقاف المحلي"));
    stop.set_widget_name("decision-stop");
    let cancel = gtk::Button::with_label(tr("Cancel test", "إلغاء الاختبار"));
    cancel.set_sensitive(false);
    for button in [&test, &cancel] {
        buttons.append(button);
    }
    root.append(&buttons);
    let status = label(parsed.err().as_deref().unwrap_or(tr(
        "Not tested. Test uses synthetic text, not your files. Save applies the choice.",
        "لم يُختبر. يستخدم الاختبار نصًا مصطنعًا لا ملفاتك. يُطبّق الحفظ الاختيار.",
    )));
    status.set_widget_name("decision-test-status");
    status.set_selectable(true);
    root.append(&status);
    let busy = Rc::new(Cell::new(false));
    let job_generation = Rc::new(Cell::new(0u64));
    let active_cancel = Rc::new(RefCell::new(Arc::new(AtomicBool::new(false))));
    let refresh = {
        let controls = controls.clone();
        let fields = fields.clone();
        let api = api.clone();
        let managed = managed.clone();
        let buttons = buttons.clone();
        let runtime_status = runtime_status.clone();
        let test = test.clone();
        let start = start.clone();
        let busy = busy.clone();
        Rc::new(move || {
            let on = fields.enabled.is_active();
            let local = fields.source.selected() == 1;
            controls.set_sensitive(on);
            api.set_visible(!local);
            managed.set_visible(local);
            buttons.set_visible(!local);
            runtime_status.set_visible(local);
            test.set_sensitive(on && !busy.get());
            start.set_sensitive(on && local && !busy.get());
        })
    };
    refresh();
    {
        let refresh = refresh.clone();
        enabled.connect_active_notify(move |_| refresh());
    }
    {
        let refresh = refresh.clone();
        source.connect_selected_notify(move |_| refresh());
    }
    let last_fields = Rc::new(RefCell::new(fields.raw()));
    {
        let weak_fields = Rc::downgrade(&fields);
        fields.model.set_context(Rc::new(move || {
            weak_fields.upgrade().map(|fields| {
                let mut config = fields.draft();
                config.source = Source::Api;
                config.api.model = fields.model.api_id();
                model_picker::Request { config, folder: PathBuf::new() }
            })
        }));
        for input in [&fields.endpoint, &fields.credential] {
            let picker = fields.model.clone();
            input.connect_changed(move |_| picker.invalidate());
        }
        for input in [&fields.provider, &fields.protocol, &fields.auth] {
            let picker = fields.model.clone();
            input.connect_selected_notify(move |_| picker.invalidate());
        }
        for input in [&fields.chat] {
            let picker = fields.model.clone();
            input.connect_active_notify(move |_| picker.invalidate());
        }
        let picker = fields.model.clone();
        fields.enabled.connect_active_notify(move |enabled| {
            picker.invalidate();
            if !enabled.is_active() {
                if let Some(popup) = picker.widget().popover() {
                    popup.popdown();
                }
            }
        });
    }
    for (button, action) in [
        (&test, Action::Test),
        (&start, Action::Start),
        (&stop, Action::Stop),
    ] {
        let fields = fields.clone();
        let busy = busy.clone();
        let active_cancel = active_cancel.clone();
        let execute = execute.clone();
        let status = status.clone();
        let cancel_button = cancel.clone();
        let refresh = refresh.clone();
        let weak = window.downgrade();
        let job_generation = job_generation.clone();
        let last_fields = last_fields.clone();
        button.connect_clicked(move |_| {
            if !matches!(action, Action::Stop) && busy.replace(true) {
                return;
            }
            if matches!(action, Action::Stop) {
                active_cancel.borrow().store(true, Ordering::Relaxed);
            }
            busy.set(true);
            let config = if matches!(action, Action::Stop) {
                Ok(fields.base.clone())
            } else {
                fields.read()
            };
            let config = match config {
                Ok(config) if config.enabled || matches!(action, Action::Stop) => config,
                Ok(_) => {
                    busy.set(false);
                    refresh();
                    return;
                }
                Err(error) => {
                    status.set_text(&error);
                    busy.set(false);
                    refresh();
                    return;
                }
            };
            let snapshot = fields.raw();
            let cancellation = Arc::new(AtomicBool::new(false));
            *active_cancel.borrow_mut() = cancellation.clone();
            *last_fields.borrow_mut() = snapshot.clone();
            let generation = job_generation.get().wrapping_add(1);
            job_generation.set(generation);
            let (sender, receiver) = mpsc::channel();
            let execute = execute.clone();
            status.set_text(tr("Working…", "جارٍ التنفيذ…"));
            cancel_button.set_sensitive(true);
            refresh();
            std::thread::spawn(move || {
                let _ = sender.send(execute(config, action, cancellation));
            });
            let fields = fields.clone();
            let busy = busy.clone();
            let status = status.clone();
            let cancel_button = cancel_button.clone();
            let refresh = refresh.clone();
            let weak = weak.clone();
            let active_cancel = active_cancel.clone();
            let job_generation = job_generation.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || {
                if job_generation.get() != generation {
                    return glib::ControlFlow::Break;
                }
                if weak.upgrade().is_none_or(|window| !window.is_visible()) {
                    active_cancel.borrow().store(true, Ordering::Relaxed);
                    return glib::ControlFlow::Break;
                }
                match receiver.try_recv() {
                    Ok(result) => {
                        busy.set(false);
                        cancel_button.set_sensitive(false);
                        refresh();
                        if fields.raw() == snapshot {
                            status.set_text(&result.unwrap_or_else(|e| e));
                        } else {
                            status.set_text(tr(
                                "Settings changed; test the current values again.",
                                "تغيرت الإعدادات؛ اختبر القيم الحالية مجددًا.",
                            ));
                        }
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => {
                        busy.set(false);
                        cancel_button.set_sensitive(false);
                        refresh();
                        status.set_text(tr(
                            "Background test stopped unexpectedly.",
                            "توقف الاختبار الخلفي دون نتيجة.",
                        ));
                        glib::ControlFlow::Break
                    }
                }
            });
        });
    }
    {
        let active_cancel = active_cancel.clone();
        let status = status.clone();
        cancel.connect_clicked(move |button| {
            active_cancel.borrow().store(true, Ordering::Relaxed);
            button.set_sensitive(false);
            status.set_text(tr(
                "Cancel requested; the active request is bounded by its deadline.",
                "طُلب الإلغاء؛ الطلب الجاري محدود بمهلته.",
            ));
        });
    }
    // Poll lightweight owned-runtime state in a worker, never on GTK's main context.
    let alive = Arc::new(AtomicBool::new(true));
    let alive_worker = alive.clone();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        while alive_worker.load(Ordering::Relaxed) {
            if sender.send(ManagedDecision::global().snapshot()).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    });
    {
        let weak = window.downgrade();
        let alive = alive.clone();
        let fields = fields.clone();
        let status = status.clone();
        let active_cancel = active_cancel.clone();
        glib::timeout_add_local(Duration::from_millis(120), move || {
            if weak.upgrade().is_none_or(|window| !window.is_visible()) {
                alive.store(false, Ordering::Relaxed);
                active_cancel.borrow().store(true, Ordering::Relaxed);
                return glib::ControlFlow::Break;
            }
            while let Ok(snapshot) = receiver.try_recv() {
                let config = fields.draft();
                retry_setup.set_visible(crate::search_controller::decision_setup_failed(&config));
                let setup_status = crate::search_controller::decision_setup_status(&config);
                runtime_status.set_text(&setup_status.unwrap_or_else(|| format!(
                    "{}: {}{}",
                    tr("Local runtime", "التشغيل المحلي"),
                    snapshot.state,
                    snapshot
                        .error
                        .as_ref()
                        .map(|e| format!(" — {e}", e = e))
                        .unwrap_or_default()
                )));
            }
            let raw = fields.raw();
            if *last_fields.borrow() != raw {
                *last_fields.borrow_mut() = raw;
                active_cancel.borrow().store(true, Ordering::Relaxed);
                status.set_text(tr("Not tested after changes.", "لم يُختبر بعد التغييرات."));
            }
            glib::ControlFlow::Continue
        });
    }
    let snapshot = {
        let fields = fields.clone();
        Rc::new(move || fields.raw())
    };
    let config = {
        let fields = fields.clone();
        Rc::new(move || fields.read())
    };
    {
        let alive = alive.clone();
        let cancellation = active_cancel.clone();
        window.connect_hide(move |_| {
            alive.store(false, Ordering::Relaxed);
            cancellation.borrow().store(true, Ordering::Relaxed);
        });
    }
    let picker = fields.model.clone();
    let cancel = Rc::new(move || {
        active_cancel.borrow().store(true, Ordering::Relaxed);
        picker.cancel();
    });
    Page {
        root,
        snapshot,
        config,
        cancel,
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn pump(milliseconds: u64) {
        let until = std::time::Instant::now() + Duration::from_millis(milliseconds);
        let context = glib::MainContext::default();
        while std::time::Instant::now() < until {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn capture(_window: &gtk::Window, widget: &impl IsA<gtk::Widget>, name: &str) {
        let Ok(directory) = std::env::var("SNAPX_UI_CAPTURE_DIR") else {
            return;
        };
        let directory = PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        let widget = widget.as_ref();
        let paintable = gtk::WidgetPaintable::new(Some(widget));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let node = loop {
            widget.queue_draw();
            pump(30);
            if widget.is_mapped() && widget.width() > 0 && widget.height() > 0 {
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
                if let Some(node) = snapshot.to_node() {
                    break node;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "settings render frame was not ready for {name}"
            );
        };
        let renderer = gtk::gsk::CairoRenderer::new();
        renderer.realize(None::<&gtk::gdk::Surface>).unwrap();
        renderer
            .render_texture(&node, None)
            .save_to_png(directory.join(name))
            .unwrap();
        renderer.unrealize();
    }
    fn find(root: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Widget> {
        let root = root.as_ref();
        if root.widget_name() == name {
            return Some(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, name) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn decision_page_is_off_nonblocking_dirty_and_ignores_stale_probe_results() {
        if let Ok(language) = std::env::var("SNAPX_DECISION_UI_LANGUAGE") {
            crate::localization::initialize(Some(&language));
        }
        gtk::init().unwrap();
        let window = gtk::Window::new();
        window.set_direction(if crate::localization::rtl() {
            gtk::TextDirection::Rtl
        } else {
            gtk::TextDirection::Ltr
        });
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        let runner: Run = Arc::new(move |_, _, cancel| {
            observed.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(180));
            if cancel.load(Ordering::Relaxed) {
                Err("Cancelled".into())
            } else {
                Ok("READY_OLD_CONFIG".into())
            }
        });
        let page = build_with(&window, &serde_json::json!({}), runner.clone());
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&page.root));
        window.set_default_size(760, 680);
        window.set_child(Some(&scroll));
        window.present();
        pump(60);
        assert!(!(page.config)().unwrap().enabled);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let original = (page.snapshot)();
        let semantic_filters = find(&page.root, "decision-semantic-filters")
            .unwrap()
            .downcast::<gtk::Switch>()
            .unwrap();
        assert!(!semantic_filters.is_active());
        assert_eq!(
            (page.config)().unwrap().search_profile,
            SearchProfile::Balanced
        );
        semantic_filters.set_active(true);
        assert_eq!(
            (page.config)().unwrap().search_profile,
            SearchProfile::FirstHit
        );
        assert!(
            !(page.config)().unwrap().enabled,
            "Semantic filters work independently of the decision model"
        );
        assert_ne!((page.snapshot)(), original);
        semantic_filters.set_active(false);
        assert_eq!((page.snapshot)(), original);
        let help = find(&page.root, "decision-semantic-filters-help")
            .unwrap()
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let popup = help.popover().expect("Help icon opens its explanation");
        let explanation = find(&popup, "decision-semantic-filters-help-text")
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        assert!(explanation.text().contains(tr(
            "Filters you select manually still apply.",
            "الفلاتر التي تختارها بنفسك تُطبّق دائمًا."
        )));
        assert!(explanation.text().contains("PDF"));
        assert!(explanation.text().contains("JPG"));
        assert!(!explanation.text().contains(tr(
            "Works with the decision model turned off.",
            "يعمل الخيار حتى لو كان نموذج القرار متوقفًا."
        )));
        capture(&window, &scroll, "semantic-filters-page.png");
        help.popup();
        pump(80);
        assert!(popup.is_visible());
        assert_eq!(
            (page.snapshot)(),
            original,
            "Reading help must not change settings"
        );
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "Reading help must not contact a model"
        );
        capture(&window, &popup, "semantic-filters-help.png");
        popup.popdown();
        let previous = build_with(
            &window,
            &serde_json::json!({"search_profile":"first_hit"}),
            runner,
        );
        assert!(find(&previous.root, "decision-semantic-filters")
            .unwrap()
            .downcast::<gtk::Switch>()
            .unwrap()
            .is_active());
        assert_eq!(
            (previous.config)().unwrap().search_profile,
            SearchProfile::FirstHit,
            "Existing saved preferences retain their behavior"
        );
        (previous.cancel)();
        let enabled = find(&page.root, "decision-enabled")
            .unwrap()
            .downcast::<gtk::Switch>()
            .unwrap();
        enabled.set_active(true);
        assert_ne!((page.snapshot)(), original);
        assert!((page.config)().unwrap().enabled);
        let test = find(&page.root, "decision-test")
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        let started = std::time::Instant::now();
        test.emit_clicked();
        assert!(started.elapsed() < Duration::from_millis(100));
        let endpoint = find(&page.root, "decision-endpoint")
            .unwrap()
            .downcast::<gtk::Entry>()
            .unwrap();
        endpoint.set_text("http://127.0.0.1:1234");
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + Duration::from_millis(400);
        while std::time::Instant::now() < until {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let status = find(&page.root, "decision-test-status")
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        assert!(!status.text().contains("READY_OLD_CONFIG"));
        let source = find(&page.root, "decision-source")
            .unwrap()
            .downcast::<gtk::DropDown>()
            .unwrap();
        source.set_selected(1);
        assert!((page.config)().unwrap().managed_model().is_some(),
            "Built-in selections can be saved before installation; opening settings must not start a process");
        for name in ["decision-executable", "decision-projector", "decision-find-executable", "decision-catalog-folder"] {
            assert!(find(&page.root, name).is_none(), "Manual runtime controls must not be exposed");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        enabled.set_active(false);
        assert!(!(page.config)().unwrap().enabled);
        source.set_selected(0);
        endpoint.set_text("http://127.0.0.1:8080");
        assert_eq!((page.snapshot)(), original);
        (page.cancel)();
        window.close();
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn model_picker_search_select_persist_retry_and_ignore_stale_catalogs() {
        if let Ok(language) = std::env::var("SNAPX_DECISION_UI_LANGUAGE") {
            crate::localization::initialize(Some(&language));
        }
        gtk::init().unwrap();
        let window = gtk::Window::new();
        window.set_direction(if crate::localization::rtl() {
            gtk::TextDirection::Rtl
        } else {
            gtk::TextDirection::Ltr
        });
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        let failing = Arc::new(AtomicBool::new(true));
        let fail = failing.clone();
        let loader: model_picker::Loader = Arc::new(move |request, _cancel| {
            observed.fetch_add(1, Ordering::Relaxed);
            if request.config.api.base_url.ends_with(":8080") {
                std::thread::sleep(Duration::from_millis(180));
                return Ok(vec![model_picker::Model {
                    id: "STALE-OLD-CATALOG".into(),
                    label: "Old".into(),
                }]);
            }
            if request.config.api.base_url.ends_with(":5678") {
                if fail.load(Ordering::Relaxed) {
                    return Err("Synthetic catalog error; retry".into());
                }
                return Ok(vec![model_picker::Model {
                    id: "another-model".into(),
                    label: "another-model".into(),
                }]);
            }
            std::thread::sleep(Duration::from_millis(15));
            Ok(["org/D3-lite-Q8", "d3-wide-q8", "d3-lite-f16"]
                .into_iter()
                .map(|id| model_picker::Model {
                    id: id.into(),
                    label: id.into(),
                })
                .collect())
        });
        let execute: Run = Arc::new(|_, _, _| {
            panic!("Catalog selection must not invoke model inference or start a runtime")
        });
        let page = build_with_catalog(
            &window,
            &serde_json::json!({"decision":{"enabled":true,"api":{"model":"saved-unlisted"}}}),
            execute,
            loader,
        );
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&page.root));
        window.set_default_size(760, 680);
        window.set_child(Some(&scroll));
        window.present();
        pump(60);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "Page opening must not fetch a catalog"
        );
        assert!(find(&page.root, "decision-model").is_none());
        assert!(find(&page.root, "decision-discover-models").is_none());
        assert!(find(&page.root, "decision-model-file").is_none());
        let picker = find(&page.root, "decision-model-picker")
            .unwrap()
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let popup = picker.popover().unwrap();
        picker.popup();
        pump(20);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let endpoint = find(&page.root, "decision-endpoint")
            .unwrap()
            .downcast::<gtk::Entry>()
            .unwrap();
        endpoint.set_text("http://127.0.0.1:1234");
        pump(260);
        let list = find(&popup, "decision-model-results")
            .unwrap()
            .downcast::<gtk::ListBox>()
            .unwrap();
        let mut row = list.first_child();
        while let Some(widget) = row {
            assert_ne!(widget.tooltip_text().as_deref(), Some("STALE-OLD-CATALOG"));
            row = widget.next_sibling();
        }
        assert_eq!(
            (page.config)().unwrap().api.model,
            "saved-unlisted",
            "An unlisted saved model remains selected"
        );
        let search = find(&popup, "decision-model-search")
            .unwrap()
            .downcast::<gtk::SearchEntry>()
            .unwrap();
        search.set_text("D3 Q8");
        pump(30);
        assert_eq!(
            list.row_at_index(0).unwrap().tooltip_text().as_deref(),
            Some("org/D3-lite-Q8")
        );
        capture(&window, &popup, "model-picker-search.png");
        assert!(
            !find(&popup, "decision-model-use-exact-id")
                .unwrap()
                .is_visible(),
            "Matching models are selected directly without a competing manual-name option"
        );
        let controllers = search.observe_controllers();
        let mut keyboard = None;
        for i in 0..controllers.n_items() {
            if let Some(controller) = controllers
                .item(i)
                .and_then(|x| x.downcast::<gtk::EventControllerKey>().ok())
            {
                if controller.name().as_deref() == Some("decision-model-navigation") {
                    keyboard = Some(controller);
                }
            }
        }
        let keyboard = keyboard.expect("Search popup has keyboard navigation");
        let press = |key: gtk::gdk::Key| {
            use glib::translate::IntoGlib;
            keyboard.emit_by_name::<bool>(
                "key-pressed",
                &[&key.into_glib(), &0u32, &gtk::gdk::ModifierType::empty()],
            )
        };
        assert!(press(gtk::gdk::Key::Down));
        assert_eq!(list.selected_row().unwrap().index(), 1);
        assert!(press(gtk::gdk::Key::Up));
        assert_eq!(list.selected_row().unwrap().index(), 0);
        search.set_text("d3-ltie-q8");
        pump(20);
        assert!(press(gtk::gdk::Key::Return));
        pump(50);
        let chosen = (page.config)().unwrap();
        assert_eq!(chosen.api.model, "org/D3-lite-Q8");
        assert_eq!(
            DecisionSettings::from_settings(&Value::Object(chosen.changes()))
                .unwrap()
                .api
                .model,
            "org/D3-lite-Q8"
        );
        endpoint.set_text("http://127.0.0.1:5678");
        picker.popup();
        pump(70);
        let catalog_status = find(&popup, "decision-model-catalog-status")
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        assert!(catalog_status.text().contains("Synthetic catalog error"));
        failing.store(false, Ordering::Relaxed);
        find(&popup, "decision-model-retry")
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        pump(70);
        assert_eq!(
            (page.config)().unwrap().api.model,
            "org/D3-lite-Q8",
            "Retry/temporary omission must not replace the exact selection"
        );
        search.set_text("d3q8");
        pump(20);
        capture(&window, &popup, "model-picker-unlisted.png");
        assert!(press(gtk::gdk::Key::Escape));
        pump(30);
        let enabled = find(&page.root, "decision-enabled")
            .unwrap()
            .downcast::<gtk::Switch>()
            .unwrap();
        enabled.set_active(false);
        let source = find(&page.root, "decision-source")
            .unwrap()
            .downcast::<gtk::DropDown>()
            .unwrap();
        source.set_selected(1);
        assert_eq!((page.config)().unwrap().api.model, "d3-lite-q8");
        assert!(!find(&popup, "decision-model-browse")
            .unwrap()
            .property::<bool>("visible"));
        source.set_selected(0);
        assert_eq!(
            (page.config)().unwrap().api.model,
            "org/D3-lite-Q8",
            "Switching source retains the independent API ID"
        );
        let saved_local = build_with_catalog(
            &window,
            &serde_json::json!({"decision":{"source":"managed","api":{"model":"saved-local-alias"},"managed":{"model_file":"/models/saved-model.gguf"}}}),
            Arc::new(|_, _, _| panic!("No inference")),
            Arc::new(|_, _| panic!("No catalog fetch before opening")),
        );
        assert_eq!(
            (saved_local.config)().unwrap().api.model,
            "d3-lite-q8"
        );
        assert!((saved_local.config)().unwrap().managed_model().is_some());
        (saved_local.cancel)();
        (page.cancel)();
        window.close();
    }
}
