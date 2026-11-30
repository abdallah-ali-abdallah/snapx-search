//! Live network details retain their widgets, filter, and scroll position across samples.
use super::*;
use snapx_app::quick::network::{AppNetwork, Connection, Rates};
use std::collections::BTreeMap;

struct SocketWidgets {
    root: gtk::Box,
    heading: gtk::Label,
    endpoints: gtk::Label,
    rates: gtk::Label,
    path: gtk::Label,
}

fn text(value: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(value));
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label
}

impl SocketWidgets {
    fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.set_margin_top(8);
        root.set_margin_bottom(8);
        let heading = text("", "preview-meta");
        let endpoints = text("", "preview-text");
        let rates = text("", "preview-text");
        let path = text("", "preview-meta");
        root.append(&heading);
        root.append(&endpoints);
        root.append(&rates);
        root.append(&path);
        Self {
            root,
            heading,
            endpoints,
            rates,
            path,
        }
    }

    fn update(&self, socket: &Connection, filter: &str) {
        self.root.set_visible(socket.matches(filter));
        self.heading.set_text(&format!(
            "{} · PID {} · {} · {}{}",
            socket.process,
            socket.pid,
            socket.protocol.to_uppercase(),
            if socket.state.is_empty() {
                if socket.protocol.starts_with("udp") {
                    "UDP socket"
                } else {
                    "State unavailable"
                }
            } else {
                &socket.state
            },
            if socket.interface.is_empty() {
                String::new()
            } else {
                format!(" · {}", socket.interface)
            }
        ));
        self.endpoints
            .set_text(&format!("{}  ↔  {}", socket.local, socket.remote));
        self.rates.set_text(&format!(
            "↓ {}     ↑ {}",
            Rates::display(socket.rates.download),
            Rates::display(socket.rates.upload)
        ));
        self.path.set_text(
            socket
                .executable
                .as_deref()
                .unwrap_or("Executable location unavailable"),
        );
    }
}

fn metric(title: &str) -> (gtk::Box, gtk::Label) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.set_hexpand(true);
    column.append(&text(title, "preview-meta"));
    let value = text("Sampling…", "resource-reading");
    column.append(&value);
    (column, value)
}

struct View {
    current: AppNetwork,
    download: gtk::Label,
    upload: gtk::Label,
    today_download: gtk::Label,
    today_upload: gtk::Label,
    status: gtk::Label,
    count: gtk::Label,
    locations: gtk::Label,
    list: gtk::Box,
    sockets: BTreeMap<String, SocketWidgets>,
}

impl View {
    fn update(&mut self, data: AppNetwork, filter: &str) {
        self.download.set_text(&Rates::display(data.rates.download));
        self.upload.set_text(&Rates::display(data.rates.upload));
        let today = snapx_app::quick::network_history::today();
        self.today_download.set_text(
            &today
                .map(|t| snapx_app::quick::kill::format_ram(t.download))
                .unwrap_or_else(|| "Unavailable".into()),
        );
        self.today_upload.set_text(
            &today
                .map(|t| snapx_app::quick::kill::format_ram(t.upload))
                .unwrap_or_else(|| "Unavailable".into()),
        );
        self.status.set_text(if data.warming_up {
            "Sampling live speeds…"
        } else if data.partial {
            "Live · some process details or counters are unavailable"
        } else {
            "Live · refreshed every second"
        });
        let visible = data
            .connections
            .iter()
            .filter(|s| s.matches(filter))
            .count();
        self.count.set_text(&format!(
            "{visible} of {} connections · TCP / UDP",
            data.connections.len()
        ));
        let mut paths: Vec<_> = data
            .connections
            .iter()
            .filter_map(|s| s.executable.clone())
            .collect();
        paths.sort();
        paths.dedup();
        let bundles = snapx_app::quick::resource::application_bundles(&paths);
        self.locations.set_text(&if bundles.is_empty() {
            String::new()
        } else {
            format!("Application bundle\n{}", bundles.join("\n"))
        });
        self.locations
            .set_visible(!bundles.is_empty() && !data.all_connections);
        let ids: std::collections::HashSet<_> = data
            .connections
            .iter()
            .map(|socket| socket.id.as_str())
            .collect();
        self.sockets.retain(|id, widgets| {
            let keep = ids.contains(id.as_str());
            if !keep {
                self.list.remove(&widgets.root);
            }
            keep
        });
        for socket in &data.connections {
            let widgets = self.sockets.entry(socket.id.clone()).or_insert_with(|| {
                let widgets = SocketWidgets::new();
                self.list.append(&widgets.root);
                widgets
            });
            widgets.update(socket, filter);
        }
        self.current = data;
    }
}

pub(super) fn show(ui: &Rc<Ui>, pane: &gtk::Box, media: &gtk::Box, data: &AppNetwork) {
    // This preview owns its complete scroll layout instead of the media surface.
    media.set_visible(false);
    if let Some(frame) = pane.first_child() {
        frame.set_visible(false);
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_hexpand(true);
    content.set_vexpand(true);
    let heading = text(
        if data.all_connections {
            "ALL CONNECTIONS · SOCKET ACTIVITY"
        } else {
            "SELECTED APP · LIVE SPEED"
        },
        "preview-meta",
    );
    content.append(&heading);
    let live = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    let (column, download) = metric("↓ Download");
    live.append(&column);
    let (column, upload) = metric("↑ Upload");
    live.append(&column);
    content.append(&live);
    let status = text("", "preview-meta");
    content.append(&status);
    content.append(&text("DEVICE · RECORDED TODAY", "preview-meta"));
    let totals = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    let (column, today_download) = metric("↓ Download");
    totals.append(&column);
    let (column, today_upload) = metric("↑ Upload");
    totals.append(&column);
    content.append(&totals);
    content.append(&text(
        "Physical interfaces · since tracking began; may be incomplete",
        "preview-meta",
    ));
    if data.all_connections {
        content.append(&text("Socket activity includes local traffic and VPN layers; device totals have a different scope.", "preview-meta"));
    }
    let locations = text("", "preview-meta");
    content.append(&locations);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let filter = gtk::SearchEntry::new();
    filter.set_placeholder_text(Some("Filter by app, PID, address, port or path"));
    filter.set_hexpand(true);
    controls.append(&filter);
    let copy = gtk::Button::with_label("Copy locations");
    controls.append(&copy);
    content.append(&controls);
    let count = text("", "preview-meta");
    content.append(&count);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    scroll.set_hexpand(true);
    scroll.set_min_content_height(150);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scroll.set_child(Some(&list));
    content.append(&scroll);
    content.append(&text(
        "TCP/UDP sockets visible to macOS · short-lived connections can fall between samples",
        "preview-meta",
    ));
    pane.append(&content);
    pane.set_vexpand(true);
    let view = Rc::new(RefCell::new(View {
        current: data.clone(),
        download,
        upload,
        today_download,
        today_upload,
        status,
        count,
        locations,
        list,
        sockets: BTreeMap::new(),
    }));
    view.borrow_mut().update(data.clone(), "");
    let filtered = view.clone();
    filter.connect_search_changed(move |entry| {
        let data = filtered.borrow().current.clone();
        filtered.borrow_mut().update(data, &entry.text());
    });
    let copied = view.clone();
    let copy_ui = Rc::downgrade(ui);
    let copy_generation = ui.preview_generation.get();
    let selected_action = Action::InspectProcesses {
        processes: Vec::new(),
        executable_paths: Vec::new(),
        network: None,
    };
    copy.connect_clicked(move |_| {
        let Some(ui) = copy_ui.upgrade() else { return };
        if ui.preview_generation.get() != copy_generation
            || !ui.launcher.action_allowed(
                &selected_action,
                "resource",
                query_session::snapshot().value(),
            )
        {
            return;
        }
        let mut paths: Vec<_> = copied
            .borrow()
            .current
            .connections
            .iter()
            .filter_map(|socket| socket.executable.clone())
            .collect();
        paths.sort();
        paths.dedup();
        if !paths.is_empty() {
            if let Some(display) = gtk::gdk::Display::default() {
                display.clipboard().set_text(&paths.join("\n"));
            }
        }
    });
    let weak = Rc::downgrade(ui);
    let generation = ui.preview_generation.get();
    let key = data.key.clone();
    glib::timeout_add_local(Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if ui.preview_generation.get() != generation {
            return glib::ControlFlow::Break;
        }
        if !ui.window.is_visible() {
            return glib::ControlFlow::Continue;
        }
        let data = {
            let state = ui.state.borrow();
            state
                .rows
                .get(state.selected)
                .and_then(|row| match &row.target {
                    Target::Quick(Action::InspectProcesses {
                        network: Some(data),
                        ..
                    }) if data.key == key => Some(data.clone()),
                    _ => None,
                })
        };
        let Some(data) = data else {
            return glib::ControlFlow::Break;
        };
        if view.borrow().current.sequence != data.sequence {
            view.borrow_mut().update(data, &filter.text());
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn fixture(sequence: u64, download: f64) -> AppNetwork {
        AppNetwork {
            key: "fixture-app".into(),
            sequence,
            all_connections: false,
            warming_up: false,
            partial: false,
            rates: Rates {
                download: Some(download),
                upload: Some(0.0),
            },
            connections: vec![Connection {
                id: "socket".into(),
                pid: 42,
                process: "Fixture".into(),
                protocol: "tcp4".into(),
                local: "127.0.0.1:1234".into(),
                remote: "127.0.0.1:8080".into(),
                interface: "lo0".into(),
                state: "Established".into(),
                executable: Some("/tmp/fixture".into()),
                rates: Rates {
                    download: Some(download),
                    upload: Some(0.0),
                },
            }],
        }
    }

    fn row(data: AppNetwork) -> RowData {
        panel_history::row_data(&snapx_app::quick::launcher::Row {
            kind: "resource".into(),
            title: "Fixture".into(),
            subtitle: format!("sequence {}", data.sequence),
            icon: "network-workgroup-symbolic".into(),
            score: 1000.0,
            action: Action::InspectProcesses {
                processes: vec![(42, 1)],
                executable_paths: vec!["/tmp/fixture".into()],
                network: Some(data),
            },
        })
    }

    #[test]
    fn refresh_key_uses_app_identity_instead_of_rates() {
        assert_eq!(
            previews::preview_key(&row(fixture(1, 10.0))),
            previews::preview_key(&row(fixture(2, 20.0)))
        );
    }

    fn widgets(root: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(root.clone());
        let mut child = root.first_child();
        while let Some(current) = child {
            widgets(&current, found);
            child = current.next_sibling();
        }
    }

    #[test]
    #[ignore = "requires an isolated desktop session"]
    fn refresh_preserves_filter_scroll_widget_and_live_reading() {
        feature_ui_tests::with_ui(|ui, _| {
            ui.window.present();
            {
                let mut state = ui.state.borrow_mut();
                state.quick_rows = vec![row(fixture(1, 1024.0))];
                state.rebuild();
                state.selected = 0;
            }
            previews::show_preview(ui);
            let mut children = Vec::new();
            widgets(ui.preview.upcast_ref(), &mut children);
            let filter = children
                .iter()
                .find_map(|w| w.clone().downcast::<gtk::SearchEntry>().ok())
                .unwrap();
            let scroll = children
                .iter()
                .find_map(|w| w.clone().downcast::<gtk::ScrolledWindow>().ok())
                .unwrap();
            filter.set_text("8080");
            {
                let mut state = ui.state.borrow_mut();
                state.quick_rows = vec![row(fixture(2, 2048.0))];
                state.rebuild();
                state.selected = 0;
            }
            previews::show_preview(ui);
            let until = Instant::now() + Duration::from_millis(600);
            while Instant::now() < until {
                while glib::MainContext::default().pending() {
                    glib::MainContext::default().iteration(false);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut refreshed = Vec::new();
            widgets(ui.preview.upcast_ref(), &mut refreshed);
            assert!(refreshed
                .iter()
                .any(|w| w == scroll.upcast_ref::<gtk::Widget>()));
            assert_eq!(filter.text().as_str(), "8080");
            assert!(refreshed
                .iter()
                .filter_map(|w| w.clone().downcast::<gtk::Label>().ok())
                .any(|l| l.text().contains("2 KB/s")));
        });
    }
}
