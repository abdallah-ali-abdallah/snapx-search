//! Server-test feedback belongs to the exact configuration the user tested.
use super::*;
use std::sync::atomic::Ordering;

#[derive(Clone)]
struct Feedback {
    status: glib::WeakRef<gtk::Label>,
    button: glib::WeakRef<gtk::Button>,
    request: Rc<RefCell<Option<Arc<AtomicBool>>>>,
}

impl Feedback {
    fn new(status: &gtk::Label, button: &gtk::Button) -> Self {
        status.set_visible(false);
        let feedback = Self {
            status: status.downgrade(),
            button: button.downgrade(),
            request: Rc::default(),
        };
        let pending = feedback.clone();
        status.connect_destroy(move |_| pending.cancel());
        feedback
    }

    fn cancel(&self) {
        if let Some(request) = self.request.take() {
            request.store(true, Ordering::Relaxed);
        }
    }

    fn watch(&self, input: &impl IsA<glib::Object>, property: &str) {
        let feedback = self.clone();
        input.connect_notify_local(Some(property), move |_, _| {
            feedback.cancel();
            if let Some(status) = feedback.status.upgrade() {
                status.set_text("");
                status.set_visible(false);
            }
            if let Some(button) = feedback.button.upgrade() {
                button.set_sensitive(true);
            }
        });
    }

    fn display(&self, message: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(message);
            status.set_visible(true);
        }
    }

    fn run(&self, test: impl FnOnce(&AtomicBool) -> Result<String, String> + Send + 'static) {
        self.cancel();
        let cancelled = Arc::new(AtomicBool::new(false));
        *self.request.borrow_mut() = Some(cancelled.clone());
        self.display(tr("Testing connection…", "جارٍ اختبار الاتصال…"));
        if let Some(button) = self.button.upgrade() {
            button.set_sensitive(false);
        }

        let (send, receive) = std::sync::mpsc::channel();
        let worker_cancel = cancelled.clone();
        std::thread::spawn(move || {
            if !worker_cancel.load(Ordering::Relaxed) {
                let _ = send.send(test(&worker_cancel));
            }
        });
        let feedback = self.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if cancelled.load(Ordering::Relaxed) {
                return glib::ControlFlow::Break;
            }
            let message = match receive.try_recv() {
                Ok(Ok(message)) => message,
                Ok(Err(error)) => format!(
                    "{} {error}",
                    tr("Connection test failed.", "تعذّر اختبار الاتصال.")
                ),
                Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => tr(
                    "The connection test stopped. Try again.",
                    "توقف اختبار الاتصال. حاول مرة أخرى.",
                )
                .into(),
            };
            feedback.request.take();
            feedback.display(&message);
            if let Some(button) = feedback.button.upgrade() {
                button.set_sensitive(true);
            }
            glib::ControlFlow::Break
        });
    }
}

pub(super) fn bind_embedding_test(
    endpoint: &gtk::Entry,
    model: &gtk::Entry,
    local: &gtk::CheckButton,
    status: &gtk::Label,
    button: &gtk::Button,
) {
    status.set_widget_name("setup-embedding-test-result");
    let feedback = Feedback::new(status, button);
    feedback.watch(endpoint, "text");
    feedback.watch(model, "text");
    feedback.watch(local, "active");
    let endpoint = endpoint.clone();
    let model = model.clone();
    button.connect_clicked(move |_| {
        let endpoint = endpoint.text().to_string();
        let model = model.text().to_string();
        let arabic = crate::localization::current() == 4;
        feedback.run(move |_| {
            let probe = embedding_settings::probe(&endpoint, &model)?;
            let dimensions = probe.dimensions;
            Ok(if arabic {
                format!("تم الاتصال. أعاد النموذج {dimensions} بُعدًا. ستتحقق الفهرسة من هوية النموذج.")
            } else {
                format!("Connected. The model returned {dimensions} dimensions. Indexing will verify its identity.")
            })
        });
    });
}

pub(super) fn bind_decision_test(
    fields: &DecisionApiFields,
    original: &DecisionSettings,
    local: &gtk::CheckButton,
    enabled: &gtk::Switch,
    status: &gtk::Label,
    button: &gtk::Button,
) {
    status.set_widget_name("setup-decision-test-result");
    let feedback = Feedback::new(status, button);
    feedback.watch(&fields.endpoint, "text");
    feedback.watch(&fields.model, "text");
    feedback.watch(&fields.key, "text");
    feedback.watch(&fields.chat, "active");
    feedback.watch(local, "active");
    feedback.watch(enabled, "active");
    let fields = fields.clone();
    let original = original.clone();
    button.connect_clicked(move |_| {
        let (config, key) = match fields.config(&original) {
            Ok(values) => values,
            Err(error) => {
                feedback.display(&error);
                return;
            }
        };
        let connected = tr("Connected using", "تم الاتصال باستخدام");
        feedback.run(move |cancel| {
            let _key = key;
            let mut transport = config.transport(None, None)?;
            transport.timeout_ms = transport.timeout_ms.max(10_000);
            snapx::decision::backend::probe(&transport, cancel)
                .map(|result| format!("{connected} {}.", result.protocol))
                .map_err(|error| error.to_string())
        });
    });
}
