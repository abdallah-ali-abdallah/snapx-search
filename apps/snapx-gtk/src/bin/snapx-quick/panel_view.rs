//! Result rendering: sections, rows, selection, polling and status text.
use super::*;

pub(super) fn render(ui: &Rc<Ui>) {
    if image_faces::show(ui) { return; }
    ui.result_shortcuts.clear();
    let filter = ui.state.borrow().filter;
    let has_image = ui.state.borrow().query_image.is_some();
    ui.body.set_visible_child_name("results");

    let (rows, pending, file_failure) = {
        let state = ui.state.borrow();
        (state.rows.clone(), is_searching(&state), file_search_failure(&state).map(str::to_owned))
    };

    if rows.is_empty() {
        while let Some(child)=ui.list.first_child(){ui.list.remove(&child);}
        ui.row_cache.borrow_mut().clear();ui.row_positions.borrow_mut().clear();
        let message = if let Some(error) = ui.state.borrow().filter_error.as_ref() {
            error.clone()
        } else if let Some(error) = file_failure {
            error
        } else if ui.state.borrow().filter_support_pending {
            crate::localization::text("Checking metadata filter support…").into()
        } else if ui.state.borrow().file_query.is_some() {
            if pending { "Searching filtered files…".into() } else { no_filtered_files().into() }
        } else if filter == Filter::Folders {
            if ui.entry.text().trim().is_empty() { crate::localization::text("No folders to show").into() } else { crate::localization::text("No matching folders").into() }
        } else if filter == Filter::Apps {
            localization::tr("no_matches").to_string()
        } else if filter == Filter::Clipboard {
            if ui.entry.text().trim().is_empty() {
                crate::localization::text("No clipboard history yet").to_string()
            } else {
                localization::tr("no_matches").to_string()
            }
        } else if filter == Filter::History {
            if ui.entry.text().trim().is_empty() {
                crate::localization::text("No history yet").to_string()
            } else {
                "No matching history".to_string()
            }
        } else if ui.entry.text().trim().is_empty() && !has_image {
            crate::localization::text("No recent items yet").to_string()
        } else if let Some(error) = ui.state.borrow().image_error.clone() {
            error
        } else if ui.state.borrow().query_image.is_some() {
            if pending { crate::localization::text("Searching by picture…").to_string() } else { crate::localization::text("No pictures match this one").to_string() }
        } else if let Some(error) = ui.state.borrow().note_error.as_ref() {
            error.clone()
        } else if ui.state.borrow().emoji_pending {
            crate::localization::text("Finding related emoji…").to_string()
        } else if snapx::model::note_query::text(&ui.entry.text()).is_some() {
            if pending { "Searching your notes…".to_string() } else { "No matching notes".to_string() }
        } else if is_picker_recent(&ui.entry.text()) {
            crate::localization::text("No recent emoji or symbols this session").to_string()
        } else if snapx_app::quick::launcher::note_search_query(&ui.entry.text()).is_some() {
            if pending { crate::localization::text("Searching notes…").to_string() } else { crate::localization::text("No matching notes in this page").to_string() }
        } else if browse::is_path_query(&ui.entry.text()) {
            if pending { "Browsing folder…".into() } else { crate::localization::text("No matching entries").into() }
        } else if pending {
            launcher_text("Searching your files…", "جارٍ البحث في ملفاتك…").into()
        } else {
            localization::tr("no_matches").to_string()
        };
        ui.list.append(&plain_row(&message, "no-results"));
        append_note_controls(ui);
        append_file_controls(ui);
        clear_preview(ui);
        update_status(ui);
        typography::apply_tree(&ui.list);
        return;
    }

    let positions=ui.row_cache.borrow_mut().sync(ui,&rows);
    ui.row_positions.replace(positions);
    append_note_controls(ui);
    append_file_controls(ui);

    let (selected, preserve_scroll) = {
        let mut state = ui.state.borrow_mut();
        if state.selected >= rows.len() && state.selected != usize::MAX {
            state.selected = 0;
        }
        let preserve_scroll = state.location_active || state.metadata_browse();
        (state.selected, preserve_scroll)
    };
    if selected == usize::MAX { clear_preview(ui); } else { select_index(ui, selected, !preserve_scroll); }
    update_status(ui);
    typography::apply_tree(&ui.list);
}

pub(super) fn launcher_text(en: &'static str, ar: &'static str) -> &'static str {
    if localization::LANGUAGES[localization::current()].0 == "ar" { ar } else { crate::localization::text(en) }
}

pub(super) fn no_filtered_files() -> &'static str {
    launcher_text("No files match these filters", "لا توجد ملفات تطابق هذه الفلاتر")
}

pub(super) fn file_search_failure(state: &State) -> Option<&str> {
    if state.file_search_requested && state.search_off {
        Some(launcher_text("File search is unavailable", "البحث في الملفات غير متاح"))
    } else if is_searching(state) {
        None
    } else {
        state.file_search_error.as_deref()
    }
}

pub(super) fn append_file_controls(ui: &Rc<Ui>) {
    let state = ui.state.borrow();
    let can_expand_location = state.location_more_available && !state.search_off && state.filter_error.is_none();
    let can_expand = can_expand_location || (state.file_more_available && !state.search_off && state.filter_error.is_none()
        && state.metadata_browse()
        && state.metadata_limit < METADATA_LIMIT);
    let retry = file_search_failure(&state).is_some();
    if !can_expand && !retry { return; }

    let caption = if is_searching(&state) && can_expand {
        launcher_text("Loading more files…", "جارٍ تحميل المزيد من الملفات…").to_owned()
    } else if retry {
        launcher_text("Try again", "حاول مرة أخرى").to_owned()
    } else {
        let count = if can_expand_location { SEARCH_LIMIT } else { (METADATA_LIMIT - state.metadata_limit).min(SEARCH_LIMIT) };
        crate::localization::format!("Show {count} more files", count = count)
    };
    let button = ui.result_shortcuts.button(shortcuts::MORE_FILES, &caption);
    button.set_widget_name(if can_expand { "load-more-files" } else { "retry-file-search" });
    button.set_sensitive(!is_searching(&state));
    button.set_halign(gtk::Align::Center);
    drop(state);
    let panel = Rc::downgrade(ui);
    button.connect_clicked(move |_| {
        if let Some(panel) = panel.upgrade() {
            if can_expand { load_more_files(&panel); } else { retry_file_search(&panel); }
        }
    });
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_child(Some(&button));
    ui.list.append(&row);
}

pub(super) fn append_note_controls(ui: &Rc<Ui>) {
    let (pending, more, truncated, error) = {
        let state = ui.state.borrow();
        (state.note_pending, state.note_cursor.is_some(), state.note_truncated, state.note_error.is_some())
    };
    if pending || more {
        let button = ui.result_shortcuts.button(
            shortcuts::MORE_NOTES,
            if pending { "Searching notes…" } else { "Load more notes" },
        );
        button.set_sensitive(!pending); button.set_halign(gtk::Align::Center);
        let panel = ui.clone(); button.connect_clicked(move |_| load_more_notes(&panel));
        let row = gtk::ListBoxRow::new(); row.set_selectable(false); row.set_activatable(false); row.set_child(Some(&button));
        ui.list.append(&row);
    }
    if truncated {
        ui.list.append(&plain_row(crate::localization::text("Note list was limited to 8,192 directory entries; some notes may be unavailable."), "no-results"));
    }
    if error && !ui.state.borrow().rows.is_empty() {
        let message = ui.state.borrow().note_error.clone().unwrap_or_default();
        ui.list.append(&plain_row(&message, "no-results"));
    }
}

/// A section header row: `QUICK`, `SCREENSHOTS · 4`, …
pub(super) fn section_row(group: Group, count: usize, title: &str) -> gtk::ListBoxRow {
    let text = if group == Group::Quick {
        title.to_string()
    } else {
        format!("{title} · {count}")
    };
    text_section_row(&text)
}

pub(super) fn text_section_row(text: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_focusable(false);
    row.add_css_class("section-row");
    let label = gtk::Label::new(Some(text));
    label.set_use_markup(false);
    label.set_xalign(0.0);
    label.add_css_class("section");
    row.set_child(Some(&label));
    row
}

pub(super) fn plain_row(text: &str, class: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_focusable(false);
    row.add_css_class("plain-row");
    let label = gtk::Label::new(Some(text));
    label.set_use_markup(false);
    label.set_xalign(0.5);
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    label.add_css_class(class);
    row.set_child(Some(&label));
    row
}

/// Keep the filename extension on the right while allowing RTL text to render naturally.
pub(super) fn filename_display(name: &str) -> String {
    format!("\u{2066}{name}\u{2069}")
}

/// One result row: icon tile, title and excerpt, place badge.
pub(super) fn build_row(ui: &Rc<Ui>, index: Rc<Cell<usize>>, data: &RowData) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.add_css_class("result");
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_focusable(false);
    row.set_size_request(-1, ROW_HEIGHT);

    let line = gtk::Box::new(gtk::Orientation::Horizontal, 11);
    line.set_margin_start(8);
    line.set_margin_end(10);
    line.set_margin_top(8);
    line.set_margin_bottom(8);
    line.set_valign(gtk::Align::Center);
    line.add_css_class("result-line");

    let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tile.add_css_class("row-icon");
    tile.set_size_request(38, 38);
    tile.set_hexpand(false);
    tile.set_halign(gtk::Align::Center);
    tile.set_valign(gtk::Align::Center);
    let image = row_icon_widget(&data.icon);
    tile.append(&image);
    line.append(&tile);

    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let display_title = if matches!(data.target, Target::File(_)) { filename_display(&data.title) } else { data.title.clone() };
    let title = gtk::Label::new(Some(&display_title));
    title.set_use_markup(false);
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.add_css_class("row-title");
    text.append(&title);
    if !data.subtitle.trim().is_empty() {
        let subtitle = gtk::Label::new(Some(&data.subtitle));
        subtitle.set_use_markup(false);
        subtitle.set_xalign(0.0);
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subtitle.add_css_class("row-subtitle");
        text.append(&subtitle);
    }
    line.append(&text);

    if !data.badge.trim().is_empty() {
        let badge = gtk::Label::new(Some(&data.badge));
        badge.set_use_markup(false);
        badge.set_valign(gtk::Align::Center);
        badge.set_margin_start(6);
        badge.add_css_class("badge");
        line.append(&badge);
    }

    row.set_child(Some(&line));

    let gesture = gtk::GestureClick::new();
    gesture.set_button(1);
    let clicked = Rc::downgrade(ui);
    gesture.connect_pressed(move |_, presses, _, _| {
        let Some(clicked)=clicked.upgrade()else{return};let index=index.get();
        clicked.state.borrow_mut().select_manually();
        select_index(&clicked, index, false);
        clicked.entry.grab_focus();
        if presses >= 2 {
            activate_index(&clicked, index, false);
        }
    });
    row.add_controller(gesture);

    row
}

/// Select one row: classes, preview and scroll.
pub(super) fn select_index(ui: &Rc<Ui>, index: usize, scroll: bool) {
    let (previous, length) = {
        let state = ui.state.borrow();
        (state.selected, state.rows.len())
    };
    if length == 0 {
        return;
    }
    let index = index.min(length - 1);
    ui.state.borrow_mut().selected = index;

    let positions = ui.row_positions.borrow().clone();
    if let Some(position) = positions.get(previous).copied() {
        if position >= 0 {
            if let Some(row) = ui.list.row_at_index(position) {
                row.remove_css_class("selected");
            }
        }
    }
    if let Some(position) = positions.get(index).copied() {
        if position >= 0 {
            if let Some(row) = ui.list.row_at_index(position) {
                row.add_css_class("selected");
            }
        }
    }

    show_preview(ui);
    if scroll {
        scroll_into_view(ui, index);
    }
    update_status(ui);
}

pub(super) fn move_selection(ui: &Rc<Ui>, delta: i32) {
    let (length, selected) = {
        let state = ui.state.borrow();
        (state.rows.len(), state.selected)
    };
    let Some(next) = next_selection(selected, length, delta) else { return };
    ui.state.borrow_mut().select_manually();
    select_index(ui, next, true);
}

/// Keep the selected row inside the viewport once the list has laid out.
pub(super) fn scroll_into_view(ui: &Rc<Ui>, index: usize) {
    let Some(position) = ui.row_positions.borrow().get(index).copied() else { return };
    if position < 0 {
        return;
    }
    let Some(row) = ui.list.row_at_index(position) else { return };
    let scroller = ui.scroller.clone();
    glib::timeout_add_local_once(Duration::from_millis(10), move || {
        let Some(bounds) = row.compute_bounds(&scroller) else { return };
        let adjustment = scroller.vadjustment();
        let top = f64::from(bounds.y());
        let bottom = top + f64::from(bounds.height());
        let value = adjustment.value();
        let page = adjustment.page_size();
        if top < 0.0 {
            adjustment.set_value((value + top - 6.0).max(adjustment.lower()));
        } else if bottom > page {
            adjustment.set_value(value + bottom - page + 6.0);
        }
    });
}

/// Enter, Ctrl+Enter, a double click, a button: do what the row does.
pub(super) fn apply_filter(ui: &Rc<Ui>, filter: Filter) {
    if ui.state.borrow().filter == filter {
        return;
    }
    // These tabs have no pictures to look through: a picture pasted in one of them would only confuse the list.
    if matches!(filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History | Filter::Code) {
        clear_query_image(ui);
    }
    {
        let mut state = ui.state.borrow_mut();
        state.invalidate_delays();
    }
    {
        let mut state = ui.state.borrow_mut();
        state.filter = filter;
        state.file_rows.clear();
        state.rows.clear();
        state.selected = 0;
        state.pending = None;
        state.pending_meaning = None;
        state.rebuild();
    }
    for (chip_filter, chip) in ui.chips.borrow().iter() {
        chip.set_active(*chip_filter == filter);
    }
    // Keyboard cycling must also expose the active chip in the scrollable row.
    let selected_chip = ui.chips.borrow().iter().find(|(kind,_)| *kind == filter).map(|(_,chip)| chip.clone());
    if let (Some(chip), Some(scroller)) = (selected_chip, ui.chips_row.ancestor(gtk::ScrolledWindow::static_type())
        .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())) {
        glib::idle_add_local_once(move || {
            if let Some(point) = chip.compute_point(&scroller, &gtk::graphene::Point::new(0.0,0.0)) {
                let adjustment = scroller.hadjustment();
                let left = point.x() as f64;
                let right = left + chip.width() as f64;
                let visible = scroller.width() as f64;
                let shift = if left < 0.0 {left} else if right > visible {right-visible} else {0.0};
                let maximum = (adjustment.upper()-adjustment.page_size()).max(adjustment.lower());
                adjustment.set_value((adjustment.value()+shift).clamp(adjustment.lower(), maximum));
            }
        });
    }
    filter_controls::sync(ui);
    let placeholder = match filter {
        Filter::Folders => "Search folders…",
        Filter::Apps => "Search apps…",
        Filter::Clipboard => "Search clipboard history…",
        Filter::History => "Search history…",
        _ => localization::tr("search"),
    };
    ui.entry.set_placeholder_text(Some(placeholder));
    ui.empty_subtitle.set_text(placeholder);
    ui.empty_examples.set_visible(!matches!(filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History) && !ui.compact.get());
    refresh(ui);
}

/// Periodic settings, index and model checks. Worker replies arrive through the main-loop source.
pub(super) fn poll(ui: &Rc<Ui>) {
    update_monitor_layout(ui);
    if ui.window.is_visible() && query_session::changed(ui) { refresh(ui); }
    // A completed background name walk upgrades the current query; its scope is
    // checked by the cache before the snapshot can be exposed.
    let names_updated = ui.name_cache.borrow_mut().poll();
    if names_updated && ui.window.is_visible() { refresh(ui); }
    let generation = ui.index_supervisor.generation.load(Ordering::Relaxed);
    if generation != ui.indexed_generation.get() {
        ui.indexed_generation.set(generation);
        ui.workers.with_serve(|search| {
            let _ = writeln!(search.stdin, "{{\"id\":0,\"op\":\"reload\"}}").and_then(|()| search.stdin.flush());
        });
        if ui.window.is_visible() { refresh(ui); }
    }
    search_controller::maintain_search(ui);
    update_busy(ui);
}

pub(super) fn drain_replies(ui: &Rc<Ui>) {
    drain_search(ui);
    drain_previews(ui);
    update_busy(ui);
}

pub(super) fn update_busy(ui: &Rc<Ui>) {
    if image_faces::active(ui) { return; }
    let (searching, rendering) = {
        let state = ui.state.borrow();
        (is_searching(&state), state.preview_pending)
    };
    let busy = searching || rendering;
    if busy != ui.spinner.is_visible() {
        if busy {
            ui.spinner.start();
            ui.spinner.set_visible(true);
        } else {
            ui.spinner.stop();
            ui.spinner.set_visible(false);
        }
    }
}

/// Follow the monitor chosen by the compositor for this window. GTK cannot know
/// that monitor until the window has a surface, so the initial size is provisional.
pub(super) fn update_monitor_layout(ui: &Rc<Ui>) {
    if !ui.window.is_visible() { return; }
    let Some(surface) = ui.window.surface() else { return };
    let Some(monitor) = gtk::gdk::Display::default().and_then(|display| display.monitor_at_surface(&surface)) else { return };
    let geometry = monitor.geometry();
    let size = (geometry.width(), geometry.height());
    if size.0 <= 0 || size.1 <= 0 || ui.layout_size.get() == size { return; }
    ui.layout_size.set(size);
    let compact = size.0 < 700 || size.1 < 500;
    let compact_changed = ui.compact.replace(compact) != compact;
    ui.result_column.set_width_request(if compact { 140 } else { 360 });
    if compact { ui.chips_row.add_css_class("compact"); } else { ui.chips_row.remove_css_class("compact"); }
    ui.empty_examples.set_visible(!compact && !matches!(ui.state.borrow().filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History));
    ui.status.set_visible(!compact);
    if compact_changed { update_footer_shortcuts(&ui.hint, compact); }
    ui.window.set_default_size(WINDOW_WIDTH.min(size.0), WINDOW_HEIGHT.min(size.1));
    if compact_changed {
        ui.preview_key.borrow_mut().clear();
        show_preview(ui);
    }
}

/// What the header and footer say about the current answer.
pub(super) fn update_status(ui: &Rc<Ui>) {
    if image_faces::active(ui) { return; }
    let filter = ui.state.borrow().filter;
    let clipboard_mode = filter == Filter::Clipboard;
    let history_mode = filter == Filter::History;
    let (has_image, image_error) = {
        let state = ui.state.borrow();
        (state.query_image.is_some(), state.image_error.clone())
    };
    let filtered=ui.state.borrow().file_query.is_some();
    let filter_error=ui.state.borrow().filter_error.clone();
    let query_empty = ui.entry.text().trim().is_empty() && !clipboard_mode && !history_mode && !has_image && !filtered;
    let browsing = !filtered && !clipboard_mode && !history_mode && browse::is_path_query(&ui.entry.text());
    let (searching, emoji_pending, offline, exclusive, files, rows, preview_pending, note_more, note_truncated, file_failure) = {
        let state = ui.state.borrow();
        (
            is_searching(&state),
            state.emoji_pending,
            state.search_off,
            state.exclusive,
            state.file_rows.len(),
            state.rows.len(),
            state.preview_pending,
            state.note_cursor.is_some(),
            state.note_truncated,
            file_search_failure(&state).map(str::to_owned),
        )
    };
    let status = if file_failure.is_some() {
        launcher_text("File search issue", "مشكلة في البحث عن الملفات").into()
    } else if filter_error.is_some(){crate::localization::text("File filters need attention").into()} else if filtered && !searching {crate::localization::text("Filtered files").into()} else if emoji_pending {
        crate::localization::text("Finding related emoji…").to_string()
    } else if searching {
        if has_image { crate::localization::text("Searching by picture…").to_string() } else { localization::tr("searching").to_string() }
    } else if browsing {
        crate::localization::text("Browsing folder").to_string()
    } else if clipboard_mode {
        crate::localization::text("Clipboard history").to_string()
    } else if filter == Filter::Folders {
        crate::localization::text("Folders").to_string()
    } else if history_mode {
        crate::localization::text("History").to_string()
    } else if image_error.is_some() {
        crate::localization::text("Picture search failed").to_string()
    } else if exclusive {
        crate::localization::text("Command").to_string()
    } else if offline {
        crate::localization::text("Commands only").to_string()
    } else if files > 0 {
        crate::localization::format!("{files} files", files = files)
    } else {
        String::new()
    };
    ui.status.set_text(&status);
    ui.status.set_tooltip_text(image_error.as_deref());

    let face_count = ui.state.borrow().face_count;
    let count = if let Some(error) = filter_error.or(file_failure) { error }
    else if let Some(count) = face_count {
        if count == 1 { crate::localization::format!("{count} matching file", count = count) } else { crate::localization::format!("{count} matching files", count = count) }
    } else if filter == Filter::Folders {
        if rows == 0 { if query_empty {crate::localization::text("No folders to show").into()} else {crate::localization::text("No matching folders").into()} }
        else {if rows == 1 { crate::localization::format!("{rows} folder", rows = rows) } else { crate::localization::format!("{rows} folders", rows = rows) }}
    } else if ui.state.borrow().file_more_available {
        let limit = ui.state.borrow().metadata_limit;
        if limit >= METADATA_LIMIT {
            crate::localization::format!("First {files} files · Narrow the filters for more", files = files)
        } else {
            crate::localization::format!("{files} files · More files match", files = files)
        }
    } else if query_empty {
        localization::tr("type").to_string()
    } else if rows == 0 {
        if emoji_pending { crate::localization::text("Finding related emoji…").to_string() }
        else if clipboard_mode && ui.entry.text().trim().is_empty() { crate::localization::text("No clipboard history yet").to_string() }
        else if history_mode && ui.entry.text().trim().is_empty() { crate::localization::text("No history yet").to_string() }
        else if is_picker_recent(&ui.entry.text()) { crate::localization::text("No recent emoji or symbols this session").to_string() }
        else if snapx_app::quick::launcher::note_search_query(&ui.entry.text()).is_some() { if searching { crate::localization::text("Searching notes…").to_string() } else { crate::localization::text("No matching notes in this page").to_string() } }
        else if exclusive && !searching { localization::tr("no_matches").to_string() }
        else if browsing && !searching { crate::localization::text("No matching entries").to_string() }
        else if searching {
            localization::tr("searching").to_string()
        } else if filtered {
            no_filtered_files().into()
        } else {
            localization::tr("no_results").to_string()
        }
    } else {
        let mut count = if history_mode {
            if rows == 1 { crate::localization::format!("{rows} history entry", rows = rows) } else { crate::localization::format!("{rows} history entries", rows = rows) }
        } else if clipboard_mode {
            if rows == 1 { crate::localization::format!("{rows} entry", rows = rows) } else { crate::localization::format!("{rows} entries", rows = rows) }
        } else {
            if rows == 1 { crate::localization::format!("{rows} result", rows = rows) } else { crate::localization::format!("{rows} results", rows = rows) }
        };
        if note_more { count.push_str(crate::localization::text(" · Ctrl+N for more")); }
        if note_truncated { count.push_str(crate::localization::text(" · 8,192-entry limit")); }
        count
    };
    ui.count.set_text(&count);
    ui.count.set_tooltip_text(None);

    let busy = searching || emoji_pending || preview_pending;
    if busy != ui.spinner.is_visible() {
        if busy {
            ui.spinner.start();
            ui.spinner.set_visible(true);
        } else {
            ui.spinner.stop();
            ui.spinner.set_visible(false);
        }
    }
}


