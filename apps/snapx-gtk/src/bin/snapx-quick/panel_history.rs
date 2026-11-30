//! History, recents and result-row construction shared by the panel and the tests.
use super::*;

pub(super) fn set_document_facets(ui: &Rc<Ui>, mut extensions: Vec<String>) {
    extensions.sort_unstable();
    extensions.dedup();
    let mut layout_changed=false;
    for extension in &extensions {
        if ui.document_checks.borrow().iter().any(|(name, _)| name == extension) { continue; }
        layout_changed=true;
        let check = gtk::CheckButton::with_label(&format!(".{extension}"));
        check.set_active(ui.state.borrow().document_extensions.contains(extension));
        let name = extension.clone();
        let extension = extension.clone();
        let weak = Rc::downgrade(ui);
        check.connect_toggled(move |check| {
            let Some(panel) = weak.upgrade() else { return };
            if panel.extension_sync.get(){return;}
            let (changed, count) = {
                let mut state = panel.state.borrow_mut();
                let changed = if check.is_active() { state.document_extensions.insert(extension.clone()) }
                    else { state.document_extensions.remove(&extension) };
                (changed, state.document_extensions.len())
            };
            if changed {
                panel.document_menu_label.set_label(&if count == 0 { "All extensions".to_string() } else { format!("Extensions ({count})") });
                refresh(&panel);
            }
        });
        check.set_tooltip_text(Some(&format!(".{name}")));
        if let Some(label)=check.last_child().and_then(|child|child.downcast::<gtk::Label>().ok()) {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_width_chars(1);label.set_max_width_chars(12);
        }
        ui.document_extension_list.insert(&check,-1);
        ui.document_checks.borrow_mut().push((name, check));
    }
    let mut checks = ui.document_checks.borrow_mut();
    checks.sort_by(|a, b| a.0.cmp(&b.0));
    layout_changed|=checks.iter().any(|(extension,check)|check.property::<bool>("visible")!=extensions.binary_search(extension).is_ok());
    if layout_changed {
    for (_,check) in checks.iter() {
        if let Some(parent)=check.parent(){ui.document_extension_list.remove(&parent);}
    }
    for (extension,check) in checks.iter() {
        let visible=extensions.binary_search(extension).is_ok();
        check.set_visible(visible);
        // Keep unavailable saved selections out of layout while retaining their state.
        if visible {ui.document_extension_list.insert(check,-1);}
    }
    }
    ui.document_empty_extensions.set_text("No indexed extensions match this category and scope");
    ui.document_empty_extensions.set_visible(extensions.is_empty());
}

pub(super) fn flash_button(button: &gtk::Button, feedback: &str, restore: &str) {
    shortcuts::set_label(button, feedback);
    let button = button.clone();
    let restore = restore.to_string();
    glib::timeout_add_local_once(Duration::from_secs(2), move || shortcuts::set_label(&button, &restore));
}

/// Always configure the server, including empty roots, so an empty selection searches nothing.
#[cfg(test)]
pub(super) fn search_configuration(id: u64) -> Value {
    snapx::protocol::ConfigureRequest::from_settings(serde_json::json!(id), &read_settings()).into_value()
}

pub(super) fn read_settings() -> Value { query_session::snapshot().value().clone() }

/// Remember the current query when the user acted on it or hid the panel.
pub(super) fn remember_query(ui: &Rc<Ui>) {
    let query = ui.entry.text().trim().to_string();
    let filter = ui.state.borrow().filter;
    if filter_controls::query(ui,filter,&query,ui.state.borrow().query_image.is_some()).is_err(){return;}
    let context=filter_controls::context(ui,filter,&query,ui.state.borrow().query_image.is_some());
    // A picture can't be replayed from a line of text, so a picture query isn't history material.
    if (query.is_empty() && context.is_none()) || filter == Filter::History || ui.state.borrow().query_image.is_some() {
        return;
    }
    let mut history = ui.history.borrow_mut();
    history.record_context(&query, filter.mode(), context.as_ref());
    let _ = history.save_default();
}

pub(super) fn remember_history_visit(ui: &Rc<Ui>) {
    let query = ui.entry.text().to_string();
    let state = ui.state.borrow();
    if filter_controls::query(ui,state.filter,&query,state.query_image.is_some()).is_err(){return;}
    let context=filter_controls::context(ui,state.filter,&query,state.query_image.is_some());
    if (query.trim().is_empty() && context.is_none()) || matches!(state.filter, Filter::History | Filter::Clipboard) || state.query_image.is_some() { return; }
    let mut history = ui.history.borrow_mut();
    history.record_use_context(&query, state.filter.mode(), None, context.as_ref());
    let _ = history.save_default();
}

pub(super) fn history_completion(ui: &Rc<Ui>) -> Option<String> {
    let state = ui.state.borrow();
    if matches!(state.filter, Filter::History | Filter::Clipboard) || state.query_image.is_some() { return None; }
    if filter_controls::query(ui,state.filter,&ui.entry.text(),state.query_image.is_some()).is_err(){return None;}
    let context=filter_controls::context(ui,state.filter,&ui.entry.text(),state.query_image.is_some());
    let history=ui.history.borrow();
    history.completion_context(&ui.entry.text(), state.filter.mode(),context.as_ref()).map(str::to_owned)
        .or_else(|| {
            if !matches!(state.filter,Filter::All | Filter::Folders) || context.is_some() { return None; }
            name_history_completion(&history, &ui.entry.text(), &state.name_rows, ui.settings_snapshot.borrow().scope())
        })
}

/// Complete only an opened name that is also a live candidate in the current
/// scope. A history record alone must not resurrect an excluded/deleted path.
pub(super) fn name_history_completion(history:&snapx_app::quick::history::History, prefix:&str, rows:&[RowData], scope:&snapx::protocol::SearchScope)->Option<String> {
    let needle=snapx::text::normalized(prefix.trim()).to_lowercase();
    if needle.is_empty() {return None;}
    history.recents.iter().find_map(|recent| {
        let row=rows.iter().find(|row|matches!(&row.target, Target::File(hit) if hit.path==recent.id))?;
        if !snapx_app::quick::name_search::live_path_in_scope(&recent.id,scope,row.kind=="folder") {return None;}
        let name=snapx::text::normalized(&row.title).to_lowercase();
        (name.starts_with(&needle) && name.chars().count()>needle.chars().count()).then(||row.title.clone())
    })
}

pub(super) fn complete_history(ui: &Rc<Ui>) -> bool {
    let Some(suggestion) = history_completion(ui) else { return false };
    ui.entry.set_text(&suggestion);
    ui.entry.set_position(-1);
    true
}

pub(super) fn accepts_history_completion(key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType, cursor: i32, length: usize, selection: bool) -> bool {
    shortcuts::COMPLETE.matches(key, modifiers)
        && !selection && cursor >= 0 && cursor as usize == length
}

/// Modified Tab cycles chips while ordinary arrows remain available to edit text.
pub(super) fn filter_navigation(key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> Option<isize> {
    if shortcuts::NEXT_CATEGORY.matches(key, modifiers) { Some(1) }
    else if shortcuts::PREVIOUS_CATEGORY.matches(key, modifiers) { Some(-1) }
    else { None }
}

pub(super) fn cycle_filter(current: Filter, delta: isize) -> Filter {
    let index = Filter::ALL.iter().position(|&filter| filter == current).unwrap_or(0) as isize;
    Filter::ALL[(index + delta).rem_euclid(Filter::ALL.len() as isize) as usize]
}

pub(super) fn handle_category_or_completion(ui: &Rc<Ui>, key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> bool {
    if let Some(delta) = filter_navigation(key, modifiers) {
        let filter = cycle_filter(ui.state.borrow().filter, delta);
        apply_filter(ui, filter);
        return true;
    }
    accepts_history_completion(key, modifiers, ui.entry.position(), ui.entry.text().chars().count(),
        ui.entry.selection_bounds().is_some()) && complete_history(ui)
}

/// Stable identities deliberately exclude changing presentation and executable fingerprints.
pub(super) fn history_target(target: &Target) -> Option<String> {
    let (kind, id) = match target {
        Target::Quick(Action::OpenSetting { source, id }) => {
            return Some(serde_json::json!(["setting", source.key(), id]).to_string());
        }
        Target::File(hit) => ("file", hit.path.as_str()),
        Target::Quick(Action::OmarchyMenu { id, .. }) => ("omarchy", id.as_str()),
        Target::Quick(Action::LaunchApp { id, .. }) => ("app", id.as_str()),
        Target::Quick(Action::System { id }) => ("system", id.as_str()),
        Target::Quick(Action::OpenPath { path, .. }) => ("path", path.as_str()),
        Target::Quick(Action::OpenUrl { url }) => ("url", url.as_str()),
        Target::Quick(Action::OpenNote { id }) => ("note", id.as_str()),
        _ => return None,
    };
    Some(serde_json::json!([kind, id]).to_string())
}

/// Build live, actionable rows from the bounded history and the installed app list.
#[cfg(test)]
pub(super) fn recent_rows(history: &snapx_app::quick::history::History, launcher: &Launcher, filter: Filter) -> Vec<RowData> {
    recent_rows_with_extensions(history, launcher, filter, None)
}

#[cfg(test)]
pub(super) fn recent_rows_with_extensions(history: &snapx_app::quick::history::History, launcher: &Launcher, filter: Filter, extensions: Option<&std::collections::HashSet<String>>) -> Vec<RowData> {
    recent_rows_in_settings(history,launcher,filter,extensions,&read_settings())
}

pub(super) fn recent_rows_in_settings(history: &snapx_app::quick::history::History, launcher: &Launcher, filter: Filter, extensions: Option<&std::collections::HashSet<String>>,settings:&Value) -> Vec<RowData> {
    let mut rows: Vec<(i64, RowData)> = Vec::new();
    let joplin_db = if matches!(filter, Filter::All | Filter::Notes) && history.recents.iter().any(|item| item.info.get("source").and_then(Value::as_str) == Some("joplin")) {
        note_settings::joplin_enabled(settings).then(|| note_settings::joplin_database(settings)).flatten()
            .and_then(|path| snapx::notes::joplin::open(Path::new(&path)).ok())
    } else { None };
    if matches!(filter, Filter::All | Filter::Apps) && extensions.is_none_or(|extensions|extensions.is_empty()) {
        rows.extend(launcher.recent_app_rows(APPS_TAB_LIMIT).into_iter().map(|(row, at)| {
            let mut row = row_data(&row);
            row.group = Group::Recent;
            (at, row)
        }));
    }
    if filter != Filter::Apps {
        for item in &history.recents {
            let kind = if item.category == "local_note" { "note" } else { &item.category };
            if filter == Filter::Folders && kind != "folder" { continue; }
            if !matches!(filter, Filter::All | Filter::Folders) && !filter.kinds().is_some_and(|kinds| kinds.contains(&kind)) { continue; }
            if filter != Filter::Folders && extensions.is_some_and(|extensions| !extensions.is_empty() && !extensions.contains(&snapx::rules::extension(Path::new(&item.id)))) { continue; }
            let row = if item.category == "local_note" {
                if !matches!(filter, Filter::All | Filter::Notes) { continue; }
                let Ok(text) = snapx_app::quick::notes::read(&snapx_app::quick::notes::directory(), &item.id) else { continue };
                let title = text.lines().next().unwrap_or("Note").chars().take(120).collect();
                Some(RowData { group: Group::Recent, other_match: false, kind: "note".into(), icon: icon_for("note").into(), title,
                    subtitle: "Local note".into(), badge: String::new(), target: Target::Quick(Action::OpenNote { id: item.id.clone() }) })
            } else {
                if item.category == "folder" {
                    if !matches!(filter, Filter::All | Filter::Folders) || (filter == Filter::All && extensions.is_some_and(|exts| !exts.is_empty())) { continue; }
                    let request=snapx::protocol::ConfigureRequest::from_settings(serde_json::json!(0),settings).into_value();
                    let scope=snapx::protocol::SearchScope::from_request(&request);
                    if !snapx_app::quick::name_search::live_folder_in_scope(&item.id,&scope) {continue;}
                    file_row(&serde_json::json!({"path":item.id,"kind":"folder","segment":"fuzzy_name"}))
                } else {
                let name_lane=item.info.get("name_lane").and_then(Value::as_bool)==Some(true);
                if name_lane {
                    let request=snapx::protocol::ConfigureRequest::from_settings(serde_json::json!(0),settings).into_value();
                    let scope=snapx::protocol::SearchScope::from_request(&request);
                    if !snapx_app::quick::name_search::live_path_in_scope(&item.id,&scope,false) {continue;}
                }
                let is_joplin = item.info.get("source").and_then(Value::as_str) == Some("joplin");
                if is_joplin {
                    let id = snapx::notes::joplin::note_id(&item.id).unwrap_or("");
                    let exists = joplin_db.as_ref().is_some_and(|db| db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM notes WHERE id = ?1 AND (deleted_time IS NULL OR deleted_time = 0))",
                        [id], |row| row.get::<_, bool>(0),
                    ).unwrap_or(false));
                    if !exists { continue; }
                }
                if !is_joplin && !Path::new(&item.id).is_file() { continue; }
                file_row(&serde_json::json!({"path": item.id, "kind": item.category, "info": item.info, "segment":if name_lane {"fuzzy_name"} else {""}}))
                }
            };
            if let Some(mut row) = row { row.group = Group::Recent; rows.push((item.at, row)); }
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter().take(20).map(|(_, row)| row).collect()
}

pub(super) fn record_recent_file(ui: &Rc<Ui>, hit: &FileHit) {
    if !matches!(hit.kind.as_str(), "folder" | "pdf" | "image" | "screenshot" | "doc" | "note" | "audio" | "video" | "code") { return; }
    let mut info = serde_json::Map::new();
    for key in ["source", "title", "notebook", "note_id"] {
        if let Some(value) = hit.info.get(key).and_then(Value::as_str) { info.insert(key.into(), value.into()); }
    }
    if hit.segment == "fuzzy_name" {info.insert("name_lane".into(),Value::Bool(true));}
    let mut history = ui.history.borrow_mut();
    history.record_recent(&hit.kind, &hit.path, Value::Object(info));
    let _ = history.save_default();
}

pub(super) fn omarchy_history_matches(
    entries: &[snapx_app::quick::omarchy::Entry],
    query: &str,
    filter: Filter,
    history: &snapx_app::quick::history::History,
    shown: impl Fn(&str) -> bool,
) -> Vec<snapx_app::quick::omarchy::Entry> {
    if filter != Filter::All || !snapx_app::quick::omarchy::query_allows_actions(query) {
        return Vec::new();
    }
    entries.iter().filter(|entry| {
        if shown(&entry.id) || !snapx_app::quick::omarchy::history_matches(entry, query) {
            return false;
        }
        let target = Target::Quick(Action::OmarchyMenu { id: entry.id.clone(), fingerprint: entry.fingerprint.clone() });
        history_target(&target).is_some_and(|id| history.preference(query, filter.mode(), &id) > 0)
    }).cloned().collect()
}

#[cfg(test)]
pub(super) fn omarchy_matches_with_history(
    entries: &[snapx_app::quick::omarchy::Entry],
    query: &str,
    filter: Filter,
    history: &snapx_app::quick::history::History,
) -> Vec<snapx_app::quick::omarchy::Entry> {
    if filter != Filter::All { return Vec::new(); }
    let mut matches = snapx_app::quick::omarchy::search(entries, query);
    let recovered = omarchy_history_matches(entries, query, filter, history, |id| matches.iter().any(|entry| entry.id == id));
    matches.extend(recovered);
    matches
}

pub(super) fn record_history_use(ui: &Rc<Ui>, query: &str, filter: Filter, target: &Target) {
    if matches!(filter, Filter::History | Filter::Clipboard) || ui.state.borrow().query_image.is_some() { return; }
    if filter_controls::query(ui,filter,query,ui.state.borrow().query_image.is_some()).is_err(){return;}
    let context=filter_controls::context(ui,filter,query,ui.state.borrow().query_image.is_some());
    record_history_use_in_context(ui,query,filter,target,context.as_ref());
}

pub(super) fn record_history_use_in_context(ui:&Rc<Ui>,query:&str,filter:Filter,target:&Target,context:Option<&Value>){
    if matches!(filter,Filter::History|Filter::Clipboard){return;}
    let mut history=ui.history.borrow_mut();let identity=history_target(target);
    history.record_use_context(query,filter.mode(),identity.as_deref(),context);
    let _=history.save_default();
    if ui.entry.text().as_str()==query && ui.state.borrow().filter==filter
        && filter_controls::context(ui,filter,query,ui.state.borrow().query_image.is_some()).as_ref()==context {
        ui.history_counted.set(true);
    }
}

pub(super) fn rank_history_rows(history: &snapx_app::quick::history::History, query: &str, filter: Filter, rows: &mut [RowData]) {
    // Keep section boundaries intact and leave unrecognized targets in their original order.
    let mut start = 0;
    while start < rows.len() {
        let mut end = start + 1;
        while end < rows.len() && rows[end].group == rows[start].group { end += 1; }
        rows[start..end].sort_by_cached_key(|row| std::cmp::Reverse(history_target(&row.target)
            .map_or(0, |target| history.preference(query, filter.mode(), &target))));
        start = end;
    }
}

pub(super) fn history_rows(ui: &Rc<Ui>, query: &str) -> Vec<RowData> {
    ui.history.borrow().search(query).map(|entry| {
        let mode = Filter::from_mode(&entry.mode).unwrap_or(Filter::All);
        let subtitle = if entry.context.is_some() {format!("{} · File filters",history_time(entry.at))} else {history_time(entry.at)};
        RowData {
            group: Group::History,
            other_match: false,
            kind: "history".into(),
            icon: "document-open-recent-symbolic".into(),
            title: if entry.query.is_empty() && entry.context.is_some(){"Files matching saved filters".into()}else{entry.query.clone()},
            subtitle,
            badge: mode.label().into(),
            target: Target::Quick(Action::ReopenHistory { query: entry.query.clone(), mode: entry.mode.clone(), id: entry.id.clone() }),
        }
    }).collect()
}

pub(super) fn history_time(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "Unknown time".into())
}

pub(super) fn row_data(row: &Row) -> RowData {
    let (group, badge) = match &row.action {
        Action::OpenSetting { source, .. } => (Group::Settings, source.label()),
        Action::OmarchyMenu { .. } => (Group::Quick, "Omarchy"),
        _ if row.kind == "clipboard" => (Group::Clipboard, ""),
        _ => (Group::Quick, ""),
    };
    RowData {
        group,
        other_match: false,
        kind: row.kind.clone(),
        icon: row.icon.clone(),
        title: row.title.clone(),
        subtitle: if row.kind == "coordinates" {
            launcher_text("Location · Enter copies coordinates", "الموقع · اضغط Enter لنسخ الإحداثيات").into()
        } else { row.subtitle.clone() },
        badge: badge.into(),
        target: Target::Quick(row.action.clone()),
    }
}

/// A search hit as a panel row; malformed hits are skipped, never trusted. The index reports how many of the
/// leading hits are strong matches, and those stay ahead of the weaker ones without any extra reordering.
pub(super) fn file_rows(value: &Value) -> Vec<RowData> {
    if let Some(bundle) = value.get("bundle") {
        return bundle_rows(bundle);
    }
    let Some(hits) = value.get("hits").and_then(Value::as_array) else { return Vec::new() };
    let strong = value.get("strong").and_then(Value::as_u64)
        .map(|n| n as usize).unwrap_or(hits.len());
    hits.iter().enumerate().filter_map(|(index, hit)| {
        let mut row = file_row(hit)?;
        row.other_match = index >= strong;
        if hit["uncertain"] == true {
            row.badge = "Possible match".into();
        }
        Some(row)
    }).collect()
}

pub(super) fn bundle_rows(bundle: &Value) -> Vec<RowData> {
    let notice = |title: &str, subtitle: &str, action| RowData {
        group: Group::Quick, other_match: false, kind: "bundle".into(),
        icon: "folder-documents-symbolic".into(), title: title.into(),
        subtitle: subtitle.into(), badge: String::new(), target: Target::Quick(action),
    };
    match bundle["status"].as_str() {
        Some("checked") => {},
        Some("needs_company") => return vec![notice("Enter a company name", "Example · bundle: Acme", Action::None)],
        _ => return vec![notice("Bundle verification unavailable", "Check the decision model in Search Engine settings", Action::None)],
    }
    let Some(slots) = bundle["slots"].as_array() else { return Vec::new(); };
    let mut confirmed = 0;
    let mut rows: Vec<_> = slots.iter().filter_map(|slot| {
        let label = match slot["role"].as_str()? {
            "contract" => "Signed contract",
            "invoice" => "Latest invoice",
            "receipt" => "Proof of payment",
            _ => return None,
        };
        if let Some(mut row) = file_row(&slot["match"]) {
            confirmed += 1;
            row.title = format!("{label} · {}", row.title);
            row.group = Group::Quick;
            Some(row)
        } else {
            Some(notice(label, "No verified match", Action::None))
        }
    }).collect();
    if confirmed > 0 {
        rows.push(notice("Add confirmed files to buffer", &format!("{confirmed} of {} files verified", slots.len()), Action::AddBundleToBuffer));
    }
    rows
}

#[cfg(test)]
mod bundle_ui_tests {
    use super::*;

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn a_partial_bundle_adds_only_confirmed_files_to_the_buffer() {
        feature_ui_tests::with_ui(|ui, root| {
            let path = root.join("invoice.pdf");
            std::fs::write(&path, "").unwrap();
            ui.entry.set_text("bundle: Acme");
            let response = serde_json::json!({"status":"checked","slots":[
                {"role":"contract","match":null},
                {"role":"invoice","match":{"path":path,"kind":"pdf","loc":2,"excerpt":"Invoice INV-123"}},
                {"role":"receipt","match":null}
            ]});
            let rows = bundle_rows(&response);
            assert_eq!(rows.len(), 4);
            assert!(matches!(&rows[0].target, Target::Quick(Action::None)));
            assert!(matches!(&rows[1].target, Target::File(hit) if hit.loc == Some(2.0)));
            assert!(matches!(&rows[2].target, Target::Quick(Action::None)));
            assert!(matches!(&rows[3].target, Target::Quick(Action::AddBundleToBuffer)));
            ui.state.borrow_mut().file_rows = rows;
            execute_quick(ui, &Action::AddBundleToBuffer);
            assert_eq!(ui.file_buffer.borrow().paths(), &[path.to_string_lossy().into_owned()]);
        });
    }
}

pub(super) fn file_row(hit: &Value) -> Option<RowData> {
    let path = hit.get("path").and_then(Value::as_str)?.trim();
    if path.is_empty() {
        return None;
    }
    let kind = hit.get("kind").and_then(Value::as_str).unwrap_or("doc").to_string();
    let file = FileHit {
        path: path.to_string(),
        kind: kind.clone(),
        segment: hit.get("segment").and_then(Value::as_str).unwrap_or("").to_string(),
        segment_id: hit.get("segment_id").and_then(Value::as_i64),
        loc: hit.get("loc").and_then(Value::as_f64),
        loc_end: hit.get("loc_end").and_then(Value::as_f64),
        excerpt: hit.get("excerpt").and_then(Value::as_str).unwrap_or("").to_string(),
        phrase_match: hit.get("phrase_match").and_then(|evidence| Some(PhraseMatch {
            loc: evidence.get("loc").and_then(Value::as_f64),
            excerpt: evidence.get("excerpt")?.as_str()?.to_string(),
        })).filter(|evidence| !evidence.excerpt.trim().is_empty()),
        info: hit.get("info").cloned().unwrap_or(Value::Null),
        modified: hit.get("modified").and_then(Value::as_f64),
        size: hit.get("size").and_then(Value::as_u64),
        focus: hit.get("focus").and_then(Value::as_f64),
        cosine: hit.get("cosine").and_then(Value::as_f64),
        index_state: hit.get("index_state").and_then(Value::as_str).map(str::to_string),
        index_detail: hit.get("index_detail").and_then(Value::as_str).map(str::to_string),
        content_searchable: hit.get("content_searchable").and_then(Value::as_bool),
    };
    let excerpt = excerpt_one_line(&file.excerpt);
    let place = file.info.get("notebook").and_then(Value::as_str).map(str::trim).filter(|place| !place.is_empty());
    let locations = hit["locations"].as_array().map(|locations| locations.iter().filter_map(|location| {
        let label = location["label"].as_str()?;
        let relation = match location["relation"].as_str()? {
            "inside" => "Inside",
            "near_approximate" => launcher_text("Near approximate location", "بالقرب من موقع تقريبي"),
            "nearby" => "Near street (100 m)",
            _ => return None,
        };
        Some(format!("{relation} · {label}"))
    }).collect::<Vec<_>>().join(" · ")).filter(|text| !text.is_empty());
    let subtitle = locations.unwrap_or_else(|| if excerpt.is_empty() {
        place.map(str::to_string).unwrap_or_else(|| folder_of(path))
    } else { excerpt });
    Some(RowData {
        group: Group::from_kind(&kind),
        other_match: false,
        kind: kind.clone(),
        icon: icon_for(&kind).to_string(),
        title: note_title(&file).unwrap_or_else(|| basename(path)),
        subtitle,
        badge: place_badge(&file),
        target: Target::File(file),
    })
}
