//! GTK adapter for the read-only doctor service; probes run only after an explicit click.
use super::*;
use snapx::diagnostics::{DiagnosticContext, DiagnosticOptions, DiagnosticReport};

pub(super) fn build() -> gtk::Box {
    build_with(std::sync::Arc::new(|options| {
        snapx::diagnostics::run(&DiagnosticContext::from_environment("gtk"), &options)
    }))
}

fn build_with(
    run: std::sync::Arc<dyn Fn(DiagnosticOptions) -> DiagnosticReport + Send + Sync>,
) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
    page.set_margin_top(18);
    page.set_margin_bottom(18);
    page.set_margin_start(18);
    page.set_margin_end(18);
    let note = gtk::Label::new(Some(
        crate::localization::text("Doctor checks settings, index metadata and installed helpers without repairing or upgrading data. Runtime probes can start a model or contact your configured embedding endpoint."),
    ));
    note.set_wrap(true);
    note.set_xalign(0.0);
    page.append(&note);
    let buttons = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let light = gtk::Button::with_label(crate::localization::text("Run lightweight checks"));
    let deep = gtk::Button::with_label(crate::localization::text("Run deep index and model checks"));
    let embedding = gtk::Button::with_label(crate::localization::text("Probe embedding endpoint (may start model)"));
    let tools = gtk::Button::with_label(crate::localization::text("Probe installed tools"));
    for button in [&light, &deep, &embedding, &tools] {
        buttons.append(button);
    }
    page.append(&buttons);
    let status = gtk::Label::new(Some(crate::localization::text("Not checked. Choose a check above.")));
    status.set_xalign(0.0);
    status.set_wrap(true);
    page.append(&status);
    let report = gtk::TextView::new();
    report.set_editable(false);
    report.set_cursor_visible(false);
    report.set_wrap_mode(gtk::WrapMode::WordChar);
    report.set_monospace(true);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_min_content_height(250);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&report));
    page.append(&scroll);
    let busy = Rc::new(Cell::new(false));
    let cancellation = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let cancellation = cancellation.clone();
        page.connect_unmap(move |_| {
            cancellation.store(true, Ordering::Relaxed);
        });
    }
    for (button, options) in [
        (&light, DiagnosticOptions::default()),
        (
            &deep,
            DiagnosticOptions {
                deep: true,
                ..Default::default()
            },
        ),
        (
            &embedding,
            DiagnosticOptions {
                probe_embedding: true,
                ..Default::default()
            },
        ),
        (
            &tools,
            DiagnosticOptions {
                probe_tools: true,
                ..Default::default()
            },
        ),
    ] {
        let run = run.clone();
        let busy = busy.clone();
        let status = status.clone();
        let buttons = buttons.downgrade();
        let text = report.downgrade();
        let page = page.downgrade();
        let cancellation = cancellation.clone();
        button.connect_clicked(move |_| {
            if busy.replace(true) {
                return;
            }
            status.set_text(crate::localization::text("Checking…"));
            if let Some(buttons) = buttons.upgrade() {
                buttons.set_sensitive(false);
            }
            let (sender, receiver) = mpsc::channel();
            let run = run.clone();
            let mut options = options.clone();
            cancellation.store(false, Ordering::Relaxed);
            options.cancellation = cancellation.clone();
            std::thread::spawn(move || {
                let _ = sender.send(run(options));
            });
            let busy = busy.clone();
            let status = status.clone();
            let buttons = buttons.clone();
            let text = text.clone();
            let page = page.clone();
            glib::timeout_add_local(Duration::from_millis(50), move || {
                if page.upgrade().is_none() {
                    return glib::ControlFlow::Break;
                }
                match receiver.try_recv() {
                    Ok(report) => {
                        busy.set(false);
                        if let Some(buttons) = buttons.upgrade() {
                            buttons.set_sensitive(true);
                        }
                        status.set_text(crate::localization::text(if report.exit_code() == 0 {
                            "Checks finished. Review warnings and checks not performed below."
                        } else {
                            "Checks found errors. Review suggested steps below."
                        }));
                        if let Some(text) = text.upgrade() {
                            text.buffer().set_text(&report.human());
                        }
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Disconnected) => {
                        busy.set(false);
                        if let Some(buttons) = buttons.upgrade() {
                            buttons.set_sensitive(true);
                        }
                        status.set_text(crate::localization::text("Diagnostic worker stopped before returning a report."));
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                }
            });
        });
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn doctor_worker_is_explicit_nonblocking_and_does_not_report_unchecked_probes_as_healthy() {
        assert!(
            std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .unwrap_or_default()
                .contains("/tmp/")
        );
        gtk::init().unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        let page = build_with(std::sync::Arc::new(move |options| {
            assert!(!options.deep && !options.probe_embedding && !options.probe_tools);
            observed.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(100));
            DiagnosticReport {
                schema_version: 1,
                context: "gtk".into(),
                checks: vec![snapx::diagnostics::CheckResult {
                    id: "embedding.runtime".into(),
                    status: snapx::diagnostics::Status::NotChecked,
                    severity: snapx::diagnostics::Severity::Info,
                    evidence: snapx::diagnostics::Evidence::None,
                    message: "Runtime probe was not requested".into(),
                    remediation: None,
                }],
            }
        }));
        let window = gtk::Window::new();
        window.set_child(Some(&page));
        window.present();
        let controls = page
            .first_child()
            .unwrap()
            .next_sibling()
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap();
        let button = controls
            .first_child()
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let start = std::time::Instant::now();
        button.emit_clicked();
        button.emit_clicked();
        assert!(start.elapsed() < Duration::from_millis(50));
        assert!(!controls.is_sensitive());
        let beats = Rc::new(Cell::new(0));
        let ticks = beats.clone();
        glib::timeout_add_local_once(Duration::from_millis(10), move || {
            ticks.set(ticks.get() + 1)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !controls.is_sensitive() && std::time::Instant::now() < deadline {
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(controls.is_sensitive());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(beats.get(), 1);
        let scroll = page
            .last_child()
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let text = scroll.child().unwrap().downcast::<gtk::TextView>().unwrap();
        let buffer = text.buffer();
        let report = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        assert!(report.contains("not_checked"));
        assert!(report.contains("Runtime probe was not requested"));
        window.close();
    }
}
