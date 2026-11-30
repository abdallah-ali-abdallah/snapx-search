// The quick panel: a native GTK launcher over the launcher lanes and the index, on Super+E.
//
// Left, the rows: quick commands first, then the indexed files grouped by kind, with section headers.
// Right, a preview of the selected row: a picture, a rendered page or frame, or the passage that matched.
// The panel renders its own chrome: one rounded card, no window decorations, chips for the kinds.

#[path = "snapx-quick/localization.rs"]
mod localization;

#[path = "snapx-quick/ui_language.rs"]
mod ui_language;

use std::cell::{Cell, OnceCell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
#[cfg(test)]
use std::sync::mpsc::Sender;
use std::time::Duration;

use gtk4 as gtk;

#[cfg(any(target_os = "linux", test))]
#[path = "snapx-quick/tray.rs"]
mod tray;
#[cfg(target_os = "macos")]
#[path = "snapx-quick/macos_control.rs"]
mod macos_control;
#[cfg(target_os = "macos")]
#[path = "snapx-quick/macos_services.rs"]
mod macos_services;
#[cfg(target_os = "macos")]
#[path = "snapx-quick/macos_backdrop.rs"]
mod macos_backdrop;
#[cfg(target_os = "macos")]
#[path = "snapx-quick/macos_clipboard.rs"]
mod macos_clipboard;
#[path = "snapx-quick/graph.rs"]
mod graph;
#[path = "snapx-quick/rate_history.rs"]
mod rate_history;
#[path = "snapx-quick/stock_chart.rs"]
mod stock_chart;
#[path = "snapx-quick/graph3d.rs"]
mod graph3d;
#[path = "snapx-quick/math_display.rs"]
mod math_display;
#[path = "snapx-quick/math_layout.rs"]
mod math_layout;
#[path = "snapx-quick/browse.rs"]
mod browse;
#[path = "snapx-quick/file_actions.rs"]
mod file_actions;
#[path = "snapx-quick/window_actions.rs"]
mod window_actions;
#[path = "snapx-quick/appearance.rs"]
mod appearance;
#[path = "snapx-quick/typography.rs"]
mod typography;
#[path = "snapx-quick/omarchy_colors.rs"]
mod omarchy_colors;
#[path = "snapx-quick/theme.rs"]
mod theme;
#[path = "snapx-quick/motion.rs"]
mod motion;
#[path = "snapx-quick/motion_trace.rs"]
mod motion_trace;
use snapx::launcher_runtime::settings_store;
#[path = "snapx-quick/search_focus.rs"]
mod search_focus;
#[path = "snapx-quick/shortcuts.rs"]
mod shortcuts;
#[path = "snapx-quick/book_preview.rs"]
mod book_preview;
#[path = "snapx-quick/snippet_manager.rs"]
mod snippet_manager;
#[path = "snapx-quick/snippet_manager_ui.rs"]
mod snippet_manager_ui;
#[path = "snapx-quick/file_buffer.rs"]
mod file_buffer;
use snapx::launcher_runtime::folder_settings;
use snapx::launcher_runtime::note_settings;
use snapx::launcher_runtime::index_activity;
#[path = "snapx-quick/note_tracker.rs"]
mod note_tracker;
#[path = "snapx-quick/folder_picker.rs"]
mod folder_picker;
#[path = "snapx-quick/settings_overview.rs"]
mod settings_overview;
#[path = "snapx-quick/login_settings.rs"]
mod login_settings;
#[path = "snapx-quick/settings_stats.rs"]
mod settings_stats;
#[path = "snapx-quick/settings_database.rs"]
mod settings_database;
#[path = "snapx-quick/settings_backup.rs"]
mod settings_backup;
#[path = "snapx-quick/settings_embedding.rs"]
mod settings_embedding;
#[path = "snapx-quick/settings_ocr.rs"]
mod settings_ocr;
#[path = "snapx-quick/settings_launcher.rs"]
mod settings_launcher;
#[path = "snapx-quick/settings_mcp.rs"]
mod settings_mcp;
#[path = "snapx-quick/settings_microsoft.rs"]
mod settings_microsoft;
#[path = "snapx-quick/settings_source_stats.rs"]
mod settings_source_stats;
#[path = "snapx-quick/settings_theme.rs"]
mod settings_theme;
#[path = "snapx-quick/settings_decision.rs"]
mod settings_decision;
#[path = "snapx-quick/database_stats.rs"]
mod database_stats;
use snapx::launcher_runtime::embedding_settings;
#[path = "snapx-quick/model_download.rs"]
mod model_download;
#[path = "snapx-quick/audio_preview.rs"]
mod audio_preview;
#[path = "snapx-quick/media_plugins.rs"]
mod media_plugins;
#[path = "snapx-quick/media_preview.rs"]
mod media_preview;
use snapx::launcher_runtime::index_supervisor;
#[path = "snapx-quick/note_editor.rs"]
mod note_editor;
use gtk::glib;
use gtk::prelude::*;
use snapx::paths;
use regex::Regex;
use snapx_app::quick::launcher::{Action, Launcher, Row};
use serde_json::Value;

#[path = "snapx-quick/result_status.rs"]
mod result_status;
#[path = "snapx-quick/file_open.rs"]
mod file_open;
#[cfg(test)]
#[path = "snapx-quick/legacy_parity_tests.rs"]
mod legacy_parity_tests;
#[path = "snapx-quick/preview_highlight.rs"]
mod preview_highlight;
#[path = "snapx-quick/reply_wake.rs"]
mod reply_wake;
#[path = "snapx-quick/media_timeline.rs"]
mod media_timeline;
#[path = "snapx-quick/image_zoom.rs"]
mod image_zoom;
#[path = "snapx-quick/face_boxes.rs"]
mod face_boxes;
#[path = "snapx-quick/x11_window.rs"]
mod x11_window;
#[path = "snapx-quick/wayland_activation.rs"]
mod wayland_activation;
#[path = "snapx-quick/global_shortcut.rs"]
mod global_shortcut;
#[path = "snapx-quick/shortcut_setup.rs"]
mod shortcut_setup;
#[path = "snapx-quick/window_rules.rs"]
mod window_rules;
#[path = "snapx-quick/legacy_cli.rs"]
mod legacy_cli;
#[path = "snapx-quick/onboarding.rs"]
mod onboarding;
#[path = "snapx-quick/setup_wizard.rs"]
mod setup_wizard;
#[path = "snapx-quick/row_reuse.rs"]
mod row_reuse;
#[path = "snapx-quick/query_session.rs"]
mod query_session;
#[path = "snapx-quick/filter_controls.rs"]
mod filter_controls;
#[path = "snapx-quick/filter_dates.rs"]
mod filter_dates;
#[path = "snapx-quick/filter_calendar.rs"]
mod filter_calendar;
#[path = "snapx-quick/extension_controls.rs"]
mod extension_controls;
#[path = "snapx-quick/search_capabilities.rs"]
mod search_capabilities;
#[path = "snapx-quick/diagnostics_ui.rs"]
mod diagnostics_ui;
#[cfg(test)]
#[path = "snapx-quick/performance_bench.rs"]
mod performance_bench;
#[path = "snapx-quick/panel_model.rs"]
mod panel_model;
use panel_model::*;
#[path = "snapx-quick/search_controller.rs"]
mod search_controller;
use search_controller::*;
#[path = "snapx-quick/settings_faces.rs"]
mod settings_faces;
#[path = "snapx-quick/settings_locations.rs"]
mod settings_locations;
#[path = "snapx-quick/settings_maps.rs"]
mod settings_maps;
#[cfg(feature = "maps")]
#[path = "snapx-quick/map_view.rs"]
mod map_view;
#[cfg(feature = "maps")]
#[path = "snapx-quick/map_capture.rs"]
mod map_capture;
#[path = "snapx-quick/image_faces.rs"]
mod image_faces;
#[path = "snapx-quick/settings_navigation.rs"]
mod settings_navigation;
#[path = "snapx-quick/settings_ui.rs"]
mod settings_ui;
#[path = "snapx-quick/help_ui.rs"]
mod help_ui;
use settings_ui::*;
#[path = "snapx-quick/actions_ui.rs"]
mod actions_ui;
use actions_ui::*;
#[path = "snapx-quick/gtk_ports.rs"]
mod gtk_ports;
#[path = "snapx-quick/preview_cancel.rs"]
mod preview_cancel;
#[path = "snapx-quick/preview_workers.rs"]
mod preview_workers;
#[path = "snapx-quick/previews.rs"]
mod previews;
#[path = "snapx-quick/network_preview.rs"]
mod network_preview;
use previews::*;

/// The panel's model. The serve child itself lives in `WorkerSupervisor`; the model only tracks whether it is up.
type State = panel_model::State<()>;

/// One identity for GApplication, the desktop file, the icon, notifications and autostart.
const APP_ID: &str = "org.snapxsearch.Snapx";
const WINDOW_WIDTH: i32 = 1050;
const WINDOW_HEIGHT: i32 = 620;
const ROW_HEIGHT: i32 = 64;
const SEARCH_LIMIT: u64 = 30;
/// The Clipboard chip searches the whole saved history rather than the five-row quick lane.
const CLIPBOARD_FILTER_LIMIT: usize = 500;
/// The Apps tab lists more than the four-row quick lane: everything installed, ranked.
const APPS_TAB_LIMIT: usize = 300;
const POLL_MILLIS: u64 = 50;
const DEBOUNCE_MILLIS: u64 = 60;
/// The words pass answers at once; the meaning pass follows a beat later and replaces it.
const MEANING_DELAY_MILLIS: u64 = 110;
const ANIMATION_MILLIS: u32 = 90;
const PREVIEW_MEDIA_HEIGHT: i32 = 300;
const EXCERPT_LIMIT: usize = 1200;
/// The build's commit and version, shown in the footer before the result counter.
const BUILD_ID: &str = concat!(env!("SNAPX_COMMIT"), " · v", env!("CARGO_PKG_VERSION"));

struct Ui {
    window: gtk::ApplicationWindow,
    language_bindings: RefCell<ui_language::Bindings>,
    theme_draft: RefCell<Option<std::rc::Weak<settings_theme::Controls>>>,
    backdrop_blur: Cell<bool>,
    previous_window: RefCell<Option<String>>,
    file_buffer: RefCell<file_buffer::FileBuffer>,
    picker_recents: RefCell<snapx_app::quick::symbols::Recents>,
    /// The one owner of every child this panel keeps alive.
    workers: Rc<WorkerSupervisor>,
    index_supervisor: Rc<index_supervisor::Supervisor>,
    face_scanner: settings_faces::Scanner,
    indexed_generation: Cell<u64>,
    name_cache: RefCell<snapx_app::quick::name_search::Cache>,
    compact: Cell<bool>,
    layout_size: Cell<(i32, i32)>,
    result_column: gtk::Box,
    chips_row: gtk::Box,
    file_filter_draft: RefCell<filter_controls::Draft>,
    file_filters: RefCell<filter_controls::Applied>,
    active_file_filters: filter_controls::ActiveFilters,
    extension_scan:RefCell<extension_controls::Scan>,
    extension_sync:Cell<bool>,
    document_menu: gtk::MenuButton,
    document_menu_label: gtk::Label,
    document_extension_list: gtk::FlowBox,
    document_empty_extensions: gtk::Label,
    document_checks: RefCell<Vec<(String, gtk::CheckButton)>>,
    image_query_bar: gtk::Box,
    image_query_picture: gtk::Picture,
    image_query_label: gtk::Label,
    image_query_request: Cell<u64>,
    image_faces: image_faces::View,
    empty_subtitle: gtk::Label,
    empty_examples: gtk::Box,
    hint: gtk::Box,
    panel_motion: motion::Motion,
    entry: gtk::Entry,
    completion: gtk::Label,
    list: gtk::ListBox,
    result_shortcuts: shortcuts::Controls,
    scroller: gtk::ScrolledWindow,
    body: gtk::Stack,
    preview: gtk::Box,
    preview_actions: gtk::Box,
    preview_shortcuts: shortcuts::Controls,
    file_menu: RefCell<Option<gtk::MenuButton>>,
    file_actions: RefCell<Option<(gtk::Box, Rc<shortcuts::Controls>)>>,
    media_slot: RefCell<Option<gtk::Box>>,
    media_preview: RefCell<Option<Rc<media_preview::MediaPreview>>>,
    image_details: RefCell<Option<gtk::Label>>,
    face_boxes: RefCell<Option<face_boxes::View>>,
    preview_generation: Cell<u64>,
    /// The current preview generation's cancellation token; replaced on every selection change.
    preview_cancel: RefCell<preview_cancel::Cancel>,
    preview_key: RefCell<String>,
    highlight_pending: RefCell<std::collections::HashMap<u64, preview_highlight::Pending>>,
    stock_view: Cell<snapx_app::quick::stocks::View>,
    stock_symbol: RefCell<String>,
    row_positions: RefCell<Vec<i32>>,
    row_cache: RefCell<row_reuse::Cache>,
    spinner: gtk::Spinner,
    status: gtk::Label,
    count: gtk::Label,
    chips: RefCell<Vec<(Filter, gtk::ToggleButton)>>,
    history: RefCell<snapx_app::quick::history::History>,
    history_counted: Cell<bool>,
    launcher: Rc<Launcher>,
    integration: snapx_platform_api::integration::IntegrationPlan,
    omarchy_pending: Cell<bool>,
    state: RefCell<State>,
    settings_snapshot: RefCell<snapx::settings::SettingsSnapshot>,
    provider_context: RefCell<Option<snapx_app::quick::launcher::QueryContext>>,
    note_work: RefCell<Option<snapx_app::quick::launcher::providers::WorkRequest>>,
    previews: RefCell<Receiver<PreviewMsg>>,
    preview_sender: reply_wake::Sender<PreviewMsg>,
    reply_wake: reply_wake::Wake,
}

thread_local! {
    /// The portal activation token for the next presentation, consumed once.
    static ACTIVATION_TOKEN: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The temp file counter behind rendered pages and frames.
static PREVIEW_FILES: AtomicU64 = AtomicU64::new(0);

#[path = "snapx-quick/worker_supervisor.rs"]
mod worker_supervisor;
#[path = "snapx-quick/app.rs"]
mod app;
#[path = "snapx-quick/panel_chrome.rs"]
mod panel_chrome;
#[path = "snapx-quick/panel_actions.rs"]
mod panel_actions;
#[path = "snapx-quick/panel_query.rs"]
mod panel_query;
#[path = "snapx-quick/panel_history.rs"]
mod panel_history;
#[path = "snapx-quick/panel_view.rs"]
mod panel_view;
#[path = "snapx-quick/panel_details.rs"]
mod panel_details;
#[cfg(test)]
#[path = "snapx-quick/ui_tests.rs"]
mod ui_tests;
use worker_supervisor::*;
use app::*;
use panel_chrome::*;
use panel_actions::*;
use panel_query::*;
use panel_history::*;
use panel_view::*;
use panel_details::*;

/// The GTK shell's entry point: the composition root lives in `app`.
fn main() -> glib::ExitCode {
    #[cfg(all(test, feature = "macos-ui-tests"))]
    {
        #[cfg(target_os = "macos")]
        match std::env::var("SNAPX_MACOS_UI_SUITE").as_deref() {
            Ok("status-menu") => macos_services::status_menu_tests::run(),
            Ok("language") => settings_language_tests::run(),
            Ok("language-ar") => settings_language_tests::run_arabic(),
            Ok("language-live") => settings_language_tests::run_live(),
            Ok("language-locale") => settings_language_tests::run_locale(),
            Ok("media") => {
                media_preview::tests::media_preview_plays_seeks_recovers_and_stops_with_selection();
                media_preview::tests::successful_playback_skips_discovery_and_preserves_accessory_mode();
            }
            Ok("media-missing-demuxer") => media_preview::tests::media_preview_reports_a_real_missing_demuxer(),
            _ => feature_ui_tests::macos_file_actions::run(),
        }
        #[cfg(not(target_os = "macos"))]
        eprintln!("macos-file-actions requires macOS");
        return glib::ExitCode::SUCCESS;
    }
    #[cfg(not(all(test, feature = "macos-ui-tests")))]
    app::run()
}

#[cfg(test)]
#[path = "../../../../tests/unit/gtk.rs"]
mod contract_tests;

#[cfg(test)]
#[path = "snapx-quick/feature_ui_tests.rs"]
mod feature_ui_tests;

#[cfg(all(test, target_os = "macos", feature = "macos-ui-tests"))]
#[path = "snapx-quick/settings_language_tests.rs"]
mod settings_language_tests;

