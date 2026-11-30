//! The launcher's in-app search and command guide.
use super::*;
use shortcuts::*;

#[cfg(target_os = "macos")]
const RESOURCE_HELP: &str = "Show application resource usage. net: shows all visible TCP/UDP connections with live download/upload speeds, endpoints and executable locations. Select All connections or an app, then filter its connections in the preview.";
#[cfg(not(target_os = "macos"))]
const RESOURCE_HELP: &str = "Show the highest-consuming application groups. Enter sends SIGTERM to the selected processes. Network attribution needs netHogs and capture permissions.";

const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    ("Find anything", &[
        ("Search by name or meaning", "Type a filename, words in a document, or a description such as ‘a beach at sunset’. Snapx searches the folders you have indexed as well as launcher results."),
        ("Choose a category", "Use the chips below the search box to narrow results. Use the filter button to select document extensions. Apps, Clipboard and History have their own views."),
        ("Add your files", "Open Settings → Search folders and indexing to choose folders and index them. Add Obsidian or Joplin sources in Settings → Notes."),
        ("Search with a picture", "Paste an image with Ctrl+V or Shift+Insert to find similar indexed images, PDF pages and video frames. Add words to narrow the results."),
        ("Browse a folder", "Type an absolute path or a home-relative path, such as ~/Documents/. Press Enter on a folder to continue browsing, even outside the index."),
        ("Open a result", "Use ↑ and ↓ to select a result, then Enter to open it. Matches can open at a PDF page, video moment or code line; the preview offers more actions."),
    ]),
    ("Search prefixes and commands", &[
        ("code: retry", "Search indexed code only. Configure code folders in Settings → Search folders and indexing."),
        ("note: meeting  ·  notes:  ·  nt:", "Search indexed Obsidian and Joplin notes. The Notes chip also narrows the search to notes."),
        ("cpu:  ·  ram:  ·  disk:  ·  net:", RESOURCE_HELP),
        ("docker: web  ·  dk:  ·  podman: web  ·  pd:", "Find running containers by name, image or ID. Enable Docker or Podman in Settings → Containers; select a result for logs, shell, stop and restart actions."),
        ("tm: Cairo  ·  time: Europe/London", "Find the current time in a city, region or time zone. Enter copies the displayed time."),
        ("stocks: AAPL  ·  st: NASDAQ:AAPL  ·  st: gold", "Look up stocks on major exchanges, indices and spot metals. Use VENUE:TICKER (NASDAQ, NYSE, LSE, XETR, TSE, TADAWUL…) or a country code such as US:AAPL. Use the preview tabs or Ctrl+1, Ctrl+2 and Ctrl+3 to change the chart period."),
        ("cb  ·  clipboard  ·  cb recent", "Browse or search clipboard history. Use cb pause, cb resume or cb status to control capture."),
        ("notes  ·  notes meeting  ·  note new text", "List or search Snapx local notes, or create one. These are separate from indexed notes searched with note:."),
        ("snip signature  ·  snippet  ·  snippets edit", "Find a saved snippet to copy, or open the snippet editor."),
        ("links  ·  links name  ·  links edit", "Open saved file, folder, app and website quicklinks, or edit them."),
        (":smile  ·  emoji heart  ·  symbols  ·  emoticons", "Find emoji, symbols and emoticons. Add words to search; Enter copies the selected item."),
        ("timer 5m tea  ·  timer status  ·  timer cancel tea", "Start, inspect or cancel timers. Activate the result to apply the action; timers end when Snapx exits."),
        ("calendar 2026-11  ·  date in 2 days", "Show a monthly calendar or calculate a date. Enter copies the result."),
        ("events  ·  event add 2026-11-30 Meeting  ·  reminders", "Browse events and reminders or add an event. Open an event to add a reminder."),
        ("2 + 2  ·  calc 10 / 2  ·  5 km to miles", "Calculate or convert units and currencies. Enter copies the answer; currency rates may be unavailable or stale."),
        ("base 255 to hex  ·  graph x^2 - 4 = 0", "Convert integer bases or graph an equation. Graph previews support panning, zooming and copying or saving the image."),
        ("buffer", "Open the session file buffer. Add or remove the selected file with Ctrl+B."),
        ("kill  ·  kill cpu  ·  kill app-name", "Find processes by resource use, name or PID and select one for a termination action."),
        ("sh: command", "Run a shell command in a terminal. Shell queries are saved in local search history."),
        ("ag: prompt  ·  agent: prompt", "Open the default Omarchy agent in a terminal. This requires Omarchy and saves the query in local search history."),
        ("backup export /path  ·  backup restore /path", "Export launcher data or review a backup before restoring it. Use an absolute path."),
        ("Web shortcuts and system actions", "Type a configured web shortcut followed by your query, or search for a system action. Omarchy menu actions appear automatically when an Omarchy session with its menu is detected."),
    ]),
];

const KEYBOARD: &[(&[Binding], &str)] = &[
    (&[UP, DOWN, OPEN, DISMISS], "Move through results, activate the selection, or close the launcher."),
    (&[REVEAL, ACTIONS, COPY], "Show the selected file in its folder, open its Actions menu, or copy its path when no query text is selected."),
    (&[COPY_NAME, COPY_URI], "Copy the filename or file URI while file Actions is open."),
    (&[FILE_COPY, PLAY], "Copy the file or play its media preview when available."),
    (&[BUFFER, REVIEW_BUFFER], "Add or remove the selected file from the buffer, or open the buffer."),
    (&[CLIP_PIN, CLIP_DELETE, CLIP_CLEAR], "Pin or unpin a clipboard item, delete it, or clear unpinned clipboard history. Deletion asks for confirmation."),
    (&[NEXT_CATEGORY, PREVIOUS_CATEGORY], "Move to the next or previous search category while the search field has focus."),
    (&[COMPLETE, MORE_NOTES, MORE_FILES], "Accept a completion at the end of the query, load more notes, or use the available file search controls."),
    (&[STOCK_DAY, STOCK_WEEK, STOCK_MONTH], "Change the selected stock chart to 1D, 1W or 1M."),
    (&[HELP, SETTINGS, FILTERS], "Open Help, Settings, or the file filters."),
    (&[IMAGE_PASTE, IMAGE_PASTE_ALTERNATE, CLEAR_IMAGE], "Paste a clipboard image to search by it, or remove the pasted picture."),
];

pub(super) fn show(parent: &gtk::Window, size: (i32, i32)) {
    let dialog = gtk::Window::builder().title(localization::tr("help"))
        .transient_for(parent).modal(true)
        .default_width(720.min(size.0)).default_height(680.min(size.1)).build();
    let titlebar = gtk::HeaderBar::new();
    titlebar.add_css_class("snapx-settings-header");
    titlebar.set_show_title_buttons(false);
    let title = gtk::Label::new(Some(localization::tr("help")));
    title.add_css_class("title");
    titlebar.set_title_widget(Some(&title));
    let close = gtk::Button::new();
    close.add_css_class("snapx-settings-close");
    decorate(&close, "Close", Some("window-close-symbolic"), DISMISS, None, false);
    Controls::attach(&dialog).add(&close, DISMISS);
    let weak = dialog.downgrade();
    close.connect_clicked(move |_| { if let Some(window) = weak.upgrade() { window.close(); } });
    titlebar.pack_end(&close);
    dialog.set_titlebar(Some(&titlebar));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.add_css_class("snapx-settings-window");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_margin_top(24); content.set_margin_bottom(28);
    content.set_margin_start(28); content.set_margin_end(28);
    let intro = gtk::Label::new(Some("Search faster with Snapx"));
    intro.set_xalign(0.0);
    intro.add_css_class("help-intro");
    content.append(&intro);
    let subtitle = gtk::Label::new(Some("Type a search or command in the launcher. Select a result to see its preview and available actions."));
    subtitle.set_wrap(true); subtitle.set_xalign(0.0); subtitle.add_css_class("dim-label");
    content.append(&subtitle);
    for (heading, rows) in SECTIONS {
        let section = gtk::Label::new(Some(heading));
        section.set_xalign(0.0); section.add_css_class("help-section");
        content.append(&section);
        for (command, description) in *rows {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 3);
            row.add_css_class("help-row");
            let label = gtk::Label::new(Some(command));
            label.set_xalign(0.0); label.set_wrap(true); label.set_selectable(true);
            label.add_css_class("help-command");
            let detail = gtk::Label::new(Some(description));
            detail.set_xalign(0.0); detail.set_wrap(true); detail.set_selectable(true);
            detail.add_css_class("help-detail");
            row.append(&label); row.append(&detail); content.append(&row);
        }
    }
    let heading = label("Keyboard shortcuts", "help-section");
    content.append(&heading);
    for (bindings, description) in KEYBOARD {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 5);
        row.add_css_class("help-row");
        let keys = action_flow();
        keys.set_halign(gtk::Align::Start);
        for binding in *bindings {
            keys.insert(&keycaps(*binding), -1);
        }
        let detail = label(description, "help-detail");
        detail.set_wrap(true);
        detail.set_selectable(true);
        row.append(&keys);
        row.append(&detail);
        content.append(&row);
    }
    scroll.set_child(Some(&content));
    dialog.set_child(Some(&scroll));
    dialog.present();
}
