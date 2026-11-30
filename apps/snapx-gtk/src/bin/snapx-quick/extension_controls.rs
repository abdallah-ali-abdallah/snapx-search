//! Extension choices come only from an authorized indexed-metadata scan.
use super::*;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Scan {
    key: String,
    pending: Option<(u64, Instant)>,
    capabilities_pending: bool,
}
impl Scan {
    pub fn waiting(&self) -> bool {
        self.capabilities_pending
    }
}

fn key(ui: &Rc<Ui>, snapshot: &snapx::settings::SettingsSnapshot) -> String {
    let state = ui.state.borrow();
    serde_json::json!([
        snapshot.scope_revision(),
        embedding_settings::Embedding::from_settings(snapshot.value()).signature(),
        ui.indexed_generation.get(),
        state.filter.mode(),
        ui.entry.text().as_str(),
        ui.file_filters.borrow().spec
    ])
    .to_string()
}
fn message(ui: &Rc<Ui>, text: &str) {
    set_document_facets(ui, Vec::new());
    ui.document_empty_extensions.set_text(text);
    ui.document_empty_extensions.set_visible(true);
}

pub(super) fn request(ui: &Rc<Ui>, force: bool) {
    let filter = ui.state.borrow().filter;
    if !filter_controls::applicable(filter) {
        return;
    }
    let Some(snapshot) = query_session::current(ui) else {
        return;
    };
    let key = key(ui, &snapshot);
    {
        let scan = ui.extension_scan.borrow();
        if !force && scan.key == key && !scan.capabilities_pending {
            return;
        }
    }
    let applied = ui.file_filters.borrow().clone();
    if let Some(error) = applied.error {
        message(
            ui,
            &format!("Correct file filters before scanning extensions: {error}"),
        );
        return;
    }
    let mut state = ui.state.borrow_mut();
    if state.search_off {
        drop(state);
        message(
            ui,
            "The search engine is unavailable. Indexed extensions have not been checked.",
        );
        return;
    }
    if ui.workers.serve_present() && !ui.workers.serve_compatible(&snapshot) {
        ui.workers.close_serve();
        state.search.take();
    }
    if state.search.is_none() && ui.workers.ensure_serve(&snapshot, Some(ui.reply_wake.clone())) {
        state.search = Some(());
    }
    let support = ui.workers.with_serve(|search| search.extension_support(applied.spec.is_some()));
    let Some(support) = support else {
        drop(state);
        message(ui, "Could not start the indexed extension scan.");
        return;
    };
    match support {
        search_capabilities::Support::Waiting => {
            drop(state);
            *ui.extension_scan.borrow_mut() = Scan {
                key,
                pending: None,
                capabilities_pending: true,
            };
            message(ui, "Checking indexed extension support…");
        }
        search_capabilities::Support::Error(error) => {
            drop(state);
            *ui.extension_scan.borrow_mut() = Scan {
                key,
                ..Default::default()
            };
            message(ui, &error);
        }
        search_capabilities::Support::Ready => {
            let id = ui.workers.with_serve(|search| search.extensions(&snapshot, &ui.entry.text(), filter, applied.spec.as_ref())).flatten();
            drop(state);
            *ui.extension_scan.borrow_mut() = Scan {
                key,
                pending: id.map(|id| (id, Instant::now())),
                capabilities_pending: false,
            };
            message(
                ui,
                if id.is_some() {
                    "Reading extensions from the index…"
                } else {
                    "The indexed extension scan could not be sent."
                },
            );
        }
    }
}

pub(super) fn accept(ui: &Rc<Ui>, value: &Value) -> bool {
    let Some(id) = value.get("id").and_then(Value::as_u64) else {
        return false;
    };
    let mut scan = ui.extension_scan.borrow_mut();
    if scan.pending.as_ref().map(|(pending, _)| *pending) != Some(id) {
        return false;
    }
    scan.pending = None;
    let current = query_session::current(ui);
    let valid = current
        .as_ref()
        .is_some_and(|snapshot| scan.key == key(ui, snapshot));
    drop(scan);
    if !valid {
        return true;
    }
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        message(ui, &format!("Could not read indexed extensions: {error}"));
        return true;
    }
    let parsed = value
        .get("available_extensions")
        .and_then(Value::as_array)
        .and_then(|values| {
            values
                .iter()
                .map(|value| {
                    let value = value.as_str()?;
                    (!value.is_empty()
                        && value.len() <= 128
                        && !value.contains(['/', '\\', '.', '\0'])
                        && value.trim() == value)
                        .then(|| value.to_lowercase())
                })
                .collect::<Option<Vec<_>>>()
        });
    match parsed {
        Some(extensions) => set_document_facets(ui, extensions),
        None => message(ui, "The engine returned an invalid indexed extension list."),
    };
    true
}

pub(super) fn expire(ui: &Rc<Ui>) {
    let expired = ui
        .extension_scan
        .borrow()
        .pending
        .as_ref()
        .is_some_and(|(_, started)| started.elapsed() >= Duration::from_secs(2));
    if expired {
        ui.extension_scan.borrow_mut().pending = None;
        message(ui, "The indexed extension scan did not finish in time.");
    }
}
pub(super) fn disconnected(ui: &Rc<Ui>) {
    let mut scan = ui.extension_scan.borrow_mut();
    let pending = scan.pending.take().is_some() || scan.capabilities_pending;
    scan.capabilities_pending = false;
    drop(scan);
    if pending {
        message(
            ui,
            "The search engine stopped before returning indexed extensions.",
        );
    }
}
