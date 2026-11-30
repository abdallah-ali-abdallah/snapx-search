//! Connected-source counts are distinct from file-kind totals. All reads run off GTK.
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use snapx_app::quick::source_stats::{self, MicrosoftSources};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

pub struct Panel {
    pub root: gtk::Box,
    pub refresh: Rc<dyn Fn()>,
}
fn label(name: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_widget_name(name);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_max_width_chars(58);
    label.set_selectable(true);
    label
}
fn card(group: &gtk::ListBox, title: &str, prefix: &str) -> (gtk::Label, gtk::Label) {
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 4);
    box_.set_margin_top(10);
    box_.set_margin_bottom(10);
    box_.set_margin_start(12);
    box_.set_margin_end(12);
    let title = gtk::Label::new(Some(crate::localization::text(title)));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    let summary = label(&format!("{prefix}-source-summary", prefix = prefix));
    summary.set_text(crate::localization::text("Reading source statistics…"));
    let detail = label(&format!("{prefix}-source-detail", prefix = prefix));
    detail.add_css_class("dim-label");
    for widget in [&title, &summary, &detail] {
        box_.append(widget);
    }
    group.append(&box_);
    (summary, detail)
}

pub fn build() -> Panel {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.set_widget_name("microsoft-source-statistics");
    crate::settings_heading(
        &root,
        "Connected sources",
        "Source counts overlap the file types below. A OneDrive PDF is also included in PDFs.",
    );
    let group = crate::settings_group(&root);
    let onedrive = card(&group, "OneDrive", "onedrive");
    let button = gtk::Button::with_label(crate::localization::text("Refresh source counts"));
    button.set_halign(gtk::Align::Start);
    root.append(&button);
    let busy = Rc::new(Cell::new(false));
    let last = Rc::new(RefCell::new(None::<(std::path::PathBuf, u64, Instant)>));
    let weak = root.downgrade();
    let refresh: Rc<dyn Fn()> = {
        let last = last.clone();
        let busy = busy.clone();
        Rc::new(move || {
            if busy.get() || weak.upgrade().is_none() {
                return;
            }
            let snapshot = crate::query_session::snapshot();
            if let Some(error) = snapshot.status() {
                onedrive.0.set_text(crate::localization::text("Source settings unavailable"));
                onedrive.1.set_text(error);
                return;
            }
            let index = snapshot.index();
            let revision = snapshot.revision();
            if last.borrow().as_ref().is_some_and(|(path, saved, at)| {
                path == &index && *saved == revision && at.elapsed() < Duration::from_secs(30)
            }) {
                return;
            }
            busy.set(true);
            let (send, received) = mpsc::channel();
            let value = snapshot.value().clone();
            let directory = index.clone();
            std::thread::spawn(move || {
                let _ = send.send(source_stats::read(&directory, &value));
            });
            let busy = busy.clone();
            let last = last.clone();
            let weak = weak.clone();
            let onedrive = onedrive.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if weak.upgrade().is_none() {
                    busy.set(false);
                    return glib::ControlFlow::Break;
                }
                match received.try_recv() {
                    Ok(stats) => {
                        busy.set(false);
                        let current = crate::query_session::snapshot();
                        if current.status().is_none()
                            && current.revision() == revision
                            && current.index() == index
                        {
                            let (text, note) = display(&stats);
                            onedrive.0.set_text(&text);
                            onedrive.1.set_text(&note);
                            *last.borrow_mut() = Some((index.clone(), revision, Instant::now()));
                        }
                        glib::ControlFlow::Break
                    }
                    Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        busy.set(false);
                        onedrive.0.set_text(crate::localization::text("Source statistics unavailable"));
                        glib::ControlFlow::Break
                    }
                }
            });
        })
    };
    {
        let refresh = refresh.clone();
        button.connect_clicked(move |_| {
            last.borrow_mut().take();
            refresh();
        });
    }
    Panel { root, refresh }
}

fn display(stats: &MicrosoftSources) -> (String, String) {
    if !stats.supported {
        return (
            snapx::launcher_runtime::macos_sources::UNSUPPORTED.into(),
            crate::localization::text("This integration is available on macOS only.").into(),
        );
    }
    if !stats.onedrive_enabled {
        (
            crate::localization::text("Disabled").into(),
            crate::localization::text("Enable OneDrive in Remote cloud server settings.").into(),
        )
    } else if let Some(error) = &stats.onedrive_error {
        (crate::localization::text("OneDrive statistics unavailable").into(), error.clone())
    } else if let Some(cloud) = &stats.onedrive {
        let mut detail = crate::localization::format!("{} online-only files · {} downloaded files available for indexing. Download online-only files in OneDrive to index their contents.",
            crate::database_stats::number(cloud.online_only as u64), crate::database_stats::number(cloud.downloaded as u64));
        if cloud.inaccessible > 0 {
            detail.push_str(&crate::localization::format!(
                " {} paths could not be inspected.",
                cloud.inaccessible
            ));
        }
        (
            crate::localization::format!(
                "{} indexed · {} waiting · {} failed · {} skipped",
                crate::database_stats::number(cloud.files.indexed),
                crate::database_stats::number(cloud.files.pending),
                crate::database_stats::number(cloud.files.failed),
                crate::database_stats::number(cloud.files.skipped)
            ),
            detail,
        )
    } else {
        ("Reading OneDrive statistics…".into(), String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_card_distinguishes_cloud_skips_and_online_only_files() {
        let stats = MicrosoftSources {
            supported: true,
            onedrive_enabled: true,
            onedrive: Some(source_stats::CloudStats {
                files: source_stats::FileCounts {
                    indexed: 1,
                    ..Default::default()
                },
                online_only: 854,
                downloaded: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let (summary, detail) = display(&stats);
        assert!(summary.starts_with("1 indexed"));
        assert!(detail.contains("854 online-only"));
    }
    #[test]
    fn unsupported_disabled_and_unavailable_are_not_reported_as_zero_indexed() {
        assert_eq!(
            display(&Default::default()).0,
            snapx::launcher_runtime::macos_sources::UNSUPPORTED
        );
        let mut stats = MicrosoftSources {
            supported: true,
            ..Default::default()
        };
        assert_eq!(display(&stats).0, "Disabled");
        stats.onedrive_enabled = true;
        stats.onedrive_error = Some("unavailable".into());
        assert_eq!(
            display(&stats),
            ("OneDrive statistics unavailable".into(), "unavailable".into())
        );
    }
}
