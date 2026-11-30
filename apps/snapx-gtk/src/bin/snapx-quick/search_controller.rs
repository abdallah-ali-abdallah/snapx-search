//! Search orchestration: transport, delayed work and delivery to the panel model.
use super::*;
use std::sync::Arc;

use snapx::launcher_runtime::{decision_runtime::{ManagedDecision, RuntimeState}, decision_settings::{DecisionSettings, Source}};

#[derive(Default)]
struct DecisionWarm { signature: String, generation: u64, running: bool, runtime_signature: Option<String>, error: Option<String>, cancel: Option<Arc<std::sync::atomic::AtomicBool>> }
static DECISION_WARM: std::sync::OnceLock<std::sync::Mutex<DecisionWarm>> = std::sync::OnceLock::new();

fn managed_ready(settings: &DecisionSettings) -> Option<snapx::launcher_runtime::decision_runtime::RuntimeSnapshot> {
    if !settings.enabled || settings.source != Source::Managed { return None; }
    let warm=DECISION_WARM.get_or_init(Default::default).lock().unwrap();
    // UI Test/Start can configure the runtime before the first search. A matching
    // filename-free settings signature is learned by prepare_decision's worker.
    if warm.signature != settings.signature() { return None; }
    let expected=warm.runtime_signature.as_ref()?;
    let snapshot = ManagedDecision::global().snapshot();
    (snapshot.state == RuntimeState::Ready && snapshot.signature.as_deref() == Some(expected.as_str())).then_some(snapshot)
}

fn source_signature(settings: &snapx::settings::SettingsSnapshot) -> String {
    match DecisionSettings::from_settings(settings.value()) {
        Ok(decision) => {
            let ready = managed_ready(&decision);
            source_signature_for(settings,&decision,ready.as_ref())
        }
        Err(error) => serde_json::json!([embedding_settings::Embedding::from_settings(settings.value()).signature(), "invalid decision settings", error, format!("{:?}", settings.index())]).to_string(),
    }
}

fn source_signature_for(settings:&snapx::settings::SettingsSnapshot, decision:&DecisionSettings,
    ready:Option<&snapx::launcher_runtime::decision_runtime::RuntimeSnapshot>)->String {
    serde_json::json!([embedding_settings::Embedding::from_settings(settings.value()).signature(), decision.signature(),
        ready.map(|r|(&r.endpoint,r.pid)), format!("{:?}", settings.index())]).to_string()
}

/// Loading is independent of the search child, and never runs on GTK's thread.
fn prepare_decision(settings: &DecisionSettings, load: bool) {
    let state = DECISION_WARM.get_or_init(Default::default);
    let signature = settings.signature();
    let managed = settings.enabled && settings.source == Source::Managed;
    let mut warm = state.lock().unwrap();
    let changed = warm.signature != signature;
    let stopped = matches!(ManagedDecision::global().snapshot().state, RuntimeState::Stopped | RuntimeState::Unavailable);
    if !changed && (warm.running || warm.error.is_some() || !managed || !load || !stopped) { return; }
    warm.signature = signature;
    warm.generation = warm.generation.wrapping_add(1);
    let generation = warm.generation;
    warm.running = true;
    warm.error = None;
    let cancel=Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some(old)=warm.cancel.replace(cancel.clone()) {old.store(true,std::sync::atomic::Ordering::Release);}
    if changed {warm.runtime_signature=None;}
    let settings = settings.clone();
    drop(warm);
    std::thread::spawn(move || {
        let manager = ManagedDecision::global();
        if state.lock().unwrap().generation != generation { return; }
        let result = if managed {
            settings.start_runtime(&manager, &cancel).map_err(anyhow::Error::msg).and_then(|(configured, _)| {
                let mut warm=state.lock().unwrap();
                if warm.generation!=generation{return Err(anyhow::anyhow!("Decision configuration superseded"))}
                warm.runtime_signature=configured.signature;
                Ok(())
            })
        } else { manager.configure_cancellable(None,&cancel).map(|_| ()) };
        // Readiness/errors are exposed by the shared runtime snapshot in Settings.
        let mut warm = state.lock().unwrap();
        if warm.generation == generation {
            warm.running = false;
            warm.error = result.err().map(|error| error.to_string());
            if warm.error.is_some() { warm.runtime_signature = None; }
        }
    });
}

pub(super) fn decision_settings_changed(settings:&DecisionSettings) {prepare_decision(settings,true);}

pub(super) fn retry_decision_setup(settings: &DecisionSettings) {
    DECISION_WARM.get_or_init(Default::default).lock().unwrap().signature.clear();
    prepare_decision(settings, true);
}

pub(super) fn decision_setup_failed(settings: &DecisionSettings) -> bool {
    let warm = DECISION_WARM.get_or_init(Default::default).lock().unwrap();
    warm.signature == settings.signature() && warm.error.is_some()
}

pub(super) fn decision_setup_status(settings: &DecisionSettings) -> Option<String> {
    let warm = DECISION_WARM.get_or_init(Default::default).lock().unwrap();
    if warm.signature != settings.signature() { return None; }
    if let Some(error) = &warm.error { return Some(error.clone()); }
    if warm.running {
        if let Some(model) = settings.managed_model() {
            if let Some(job) = snapx::launcher_runtime::provisioning::Coordinator::global()
                .snapshot(model.alias(), &DecisionSettings::model_folder(model))
                .filter(|job| !job.state.is_terminal())
            {
                return Some(format!("{}: {:.0}%", job.display_name,
                    100.0 * job.received_bytes as f64 / job.total_bytes.max(1) as f64));
            }
        }
        return Some(if crate::localization::current() == 4 { "جارٍ تجهيز النموذج والتحقق منه…" } else { "Preparing and checking the model…" }.into());
    }
    None
}

/// The live search child, its replies, and the request they answer.
pub(super) struct Search {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) lines: Receiver<String>,
    pub(super) next_id: u64,
    configuration: Configuration,
    source: String,
    capabilities: search_capabilities::Capabilities,
}

impl Search {
    /// Ask the index for `query` (and/or `image`), keeping only kinds `kinds`; `None` when the child stopped answering.
    #[cfg(test)]
    pub(super) fn request(&mut self, settings:&snapx::settings::SettingsSnapshot, query: &str, kinds: Option<&[&str]>, extensions: Option<&std::collections::HashSet<String>>, document_scope: bool, meaning: bool, image: Option<&Path>) -> Option<u64> {
        self.request_filtered(settings,query,kinds,extensions,document_scope,meaning,image,None,SEARCH_LIMIT)
    }

    fn request_filtered(&mut self, settings:&snapx::settings::SettingsSnapshot, query:&str, kinds:Option<&[&str]>, extensions:Option<&std::collections::HashSet<String>>, document_scope:bool, meaning:bool, image:Option<&Path>, filters:Option<&filter_controls::FileQuery>, limit: u64)->Option<u64>{
        self.next_id += 1;
        let id=self.next_id;
        let mut request=snapx::protocol::SearchRequest::panel(id,query,limit,meaning,image,kinds,extensions,document_scope);
        if meaning { request.decision_async=Some(true); }
        if let Some(filters)=filters { request.filters=filters.spec.as_ref().and_then(|spec| serde_json::to_value(spec).ok()); if filters.metadata { request.mode=Some("metadata".into()); } }
        let mut value = request.into_value();
        if meaning && image.is_none() && value["mode"] != "metadata" {
            value["rescue"] = serde_json::json!("both");
            value["rescue_progress"] = Value::Bool(true);
        }
        write_search(&mut self.stdin,&mut self.configuration,settings,&value).ok()?;
        Some(id)
    }

    fn request_location(&mut self, settings: &snapx::settings::SettingsSnapshot, query: &str,
        kinds: Option<&[&str]>, filters: Option<&filter_controls::FileQuery>, offset: u64, limit: u64, meaning: bool) -> Option<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = serde_json::json!({"id":id,"op":"geo_photos","query":query,"offset":offset,"limit":limit,"meaning":meaning});
        if let Some(kinds) = kinds { request["kinds"] = serde_json::json!(kinds); }
        if let Some(filters) = filters {
            if let Some(spec) = &filters.spec { request["filters"] = serde_json::to_value(spec).ok()?; }
            if let Some(extensions) = &filters.extensions { request["extensions"] = serde_json::json!(extensions); }
        }
        write_search(&mut self.stdin, &mut self.configuration, settings, &request).ok()?;
        Some(id)
    }

    pub(super) fn ensure_capabilities(&mut self) {
        if matches!(self.capabilities,search_capabilities::Capabilities::Unknown){
            self.next_id+=1;
            if let Some(request)=self.capabilities.start(self.next_id){
                if writeln!(self.stdin,"{request}").and_then(|()|self.stdin.flush()).is_err(){
                    self.capabilities=search_capabilities::Capabilities::Unavailable("The search engine stopped before confirming metadata filter support.".into());
                }
            }
        }
    }
    fn filter_support(&mut self,filters:&filter_controls::FileQuery)->search_capabilities::Support{
        self.ensure_capabilities();self.capabilities.requirements(filters.spec.is_some(),filters.metadata,filters.extensions.is_some())
    }
    pub(super) fn extension_support(&mut self,metadata_filters:bool)->search_capabilities::Support{
        self.ensure_capabilities();self.capabilities.requirements(metadata_filters,false,true)
    }
    pub(super) fn extensions(&mut self,settings:&snapx::settings::SettingsSnapshot,query:&str,filter:Filter,spec:Option<&snapx::search_filters::FilterSpec>)->Option<u64>{
        self.next_id+=1;let id=self.next_id;let mut request=serde_json::json!({"id":id,"op":"extensions","query":query});
        if let Some(kinds)=filter.kinds(){request["kinds"]=serde_json::json!(kinds);}
        if filter==Filter::Docs{request["document_scope"]=Value::Bool(true);}
        if let Some(spec)=spec{request["filters"]=serde_json::to_value(spec).ok()?;}
        write_search(&mut self.stdin,&mut self.configuration,settings,&request).ok()?;Some(id)
    }

    pub(super) fn compatible(&self,settings:&snapx::settings::SettingsSnapshot)->bool {
        self.source==source_signature(settings)
    }

    /// Whether the engine process is still running. A dead child is replaced on the next request.
    pub(super) fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    #[cfg(test)]
    pub(super) fn fixture(child:Child,stdin:ChildStdin,lines:Receiver<String>)->Self{
        let settings=query_session::snapshot();
        Self{child,stdin,lines,next_id:0,configuration:Configuration::default(),capabilities:Default::default(),source:source_signature(&settings)}
    }

    /// Ask this same engine connection for one photo's faces. The reply is routed by `WorkerSupervisor`.
    pub(super) fn face_matches(&mut self, image: &Path) -> Option<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let request = serde_json::json!({"id":id,"op":"face_matches","image":image});
        writeln!(self.stdin,"{request}").and_then(|()|self.stdin.flush()).ok()?;
        Some(id)
    }

    /// Rank preview sentences using the already warm engine, with its normal response IDs.
    pub(super) fn rank(&mut self, generation: u64, query: &str, texts: &[String]) -> Option<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let request = serde_json::json!({"id":id,"op":"rank","preview_generation":generation,"query":query,"texts":texts});
        writeln!(self.stdin,"{request}").and_then(|()|self.stdin.flush()).ok()?;
        Some(id)
    }

    pub(super) fn invalidate_preview(&mut self, generation: u64) {
        let request = serde_json::json!({"op":"invalidate_preview","preview_generation":generation});
        let _ = writeln!(self.stdin, "{request}").and_then(|()| self.stdin.flush());
    }

    /// Load the vectors and start the encoder before the first keystroke needs them.
    pub(super) fn prewarm(&mut self, settings: &snapx::settings::SettingsSnapshot) -> bool {
        self.next_id += 1;
        let request = serde_json::json!({"id": self.next_id, "op": "prewarm"});
        write_search(&mut self.stdin, &mut self.configuration, settings, &request).is_ok()
    }

    /// Free the vector matrix and encoder while the panel is hidden. `prewarm` reloads them on reveal.
    /// This is a shared-state notification: the engine acknowledges it on its foreground connection, not here.
    pub(super) fn release(&mut self) {
        let _ = write_control(&mut self.stdin, "release");
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}


#[derive(Default)]
struct Configuration { scope_revision:Option<u64> }
fn write_search(writer:&mut impl Write,configuration:&mut Configuration,settings:&snapx::settings::SettingsSnapshot,request:&Value)->std::io::Result<()> {
    let changed=configuration.scope_revision!=Some(settings.scope_revision());
    if changed {writeln!(writer,"{}",settings.configure_request(serde_json::json!(0)))?;}
    writeln!(writer,"{request}")?;writer.flush()?;
    if changed {configuration.scope_revision=Some(settings.scope_revision());}
    Ok(())
}

/// One request that changes the engine's shared state and has no reply of its own.
fn write_control(writer: &mut impl Write, op: &str) -> std::io::Result<()> {
    writeln!(writer, "{}", serde_json::json!({ "op": op }))?;
    writer.flush()
}

/// `snapx serve` for the index, as a child: searches by words never wait for the encoder.
pub(super) fn spawn_search(settings:&snapx::settings::SettingsSnapshot, wake: Option<reply_wake::Wake>) -> Option<Search> {
    let program=snapx_program();
    #[cfg(test)]let program=TEST_PROGRAM.with(|slot|slot.borrow().clone()).unwrap_or(program);
    let mut command = Command::new(program);
    command.arg("serve");
    embedding_settings::Embedding::from_settings(settings.value()).apply(&mut command);
    let source;
    match DecisionSettings::from_settings(settings.value()) {
        Ok(decision) => {
            decision.apply(&mut command);
            if !decision.enabled || decision.source == Source::Api { prepare_decision(&decision,false); }
            let ready=managed_ready(&decision);
            source=source_signature_for(settings,&decision,ready.as_ref());
            if decision.enabled && decision.source == Source::Managed {
                command.env("SNAPX_DECISION_MANAGED_OWNER", "parent");
                if let Some(ready) = ready {
                    if let Some(endpoint) = ready.endpoint { command.env("SNAPX_DECISION_RESOLVED_URL", endpoint); }
                }
            }
        }
        Err(_) => { DecisionSettings::default().apply(&mut command);source=source_signature(settings); }
    }
    let mut child = command
        .arg("--index")
        .arg(settings.index())
        .arg("--idle")
        .arg("600")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
            if let Some(wake) = &wake { wake.notify(); }
        }
        drop(sender);
        if let Some(wake) = &wake { wake.notify(); }
    });
    Some(Search { child, stdin, lines, next_id: 0, configuration:Configuration::default(),capabilities:Default::default(),source })
}


/// Re-run the quick lanes on every keystroke, then ask the index a beat later.
pub(super) fn refresh(ui: &Rc<Ui>) {
    if image_faces::refresh(ui) { return; }
    ui.name_cache.borrow().cancel_search();
    let previous_source=source_signature(&ui.settings_snapshot.borrow());
    let snapshot=query_session::capture(ui);
    let settings=snapshot.value();
    let launcher_config = snapx_app::quick::launcher::settings::Config::from_settings(settings);
    let mode_limit = |id: &str, existing: usize| launcher_config.configured_limit(id).map_or(existing, |limit| existing.min(limit));
    if previous_source!=source_signature(&snapshot){
        let mut state=ui.state.borrow_mut();state.search=None;state.search_off=false;
    }
    let _usage=ui.launcher.query_session();
    sync_stock_view(ui);
    // A package can be installed while the panel lives; the scan is throttled inside.
    ui.launcher.rescan_apps();
    let query = ui.entry.text().to_string();
    let filter = ui.state.borrow().filter;
    let has_image = ui.state.borrow().query_image.is_some();
    let filters=filter_controls::query(ui,filter,&query,has_image);
    let ordinary = filter_controls::applicable(filter) && !has_image && !query.trim().is_empty()
        && !browse::is_path_query(&query) && !matches!(filter, Filter::Notes | Filter::Code)
        && snapx::model::code_query::text(&query).is_none() && snapx::model::note_query::text(&query).is_none();
    let natural = ordinary.then(|| {
        let context = serde_json::json!({"reference_now":chrono::Utc::now().to_rfc3339(),"timezone":"UTC","week_start":"monday"});
        // Only route the UI here. The host resolves folder names against its scoped index.
        snapx::natural_query::interpret(query.trim(), &context, |_| Vec::new())
    }).filter(|plan| plan.applies(DecisionSettings::from_settings(settings).is_ok_and(|d| d.search_profile.as_str() == "first_hit")));
    let constrained = natural.is_some();
    let filtered=matches!(&filters,Ok(Some(_))) || filters.is_err() || constrained;
    let suggestion = history_completion(ui);
    ui.completion.set_text(&suggestion.as_ref().map(|value| format!("↹  {value}")).unwrap_or_default());
    ui.completion.set_visible(suggestion.is_some());
    let modes = QueryModes::new(filter, &query, has_image);
    let folders_mode = filter == Filter::Folders;
    let bundle = !has_image && matches!(filter, Filter::All | Filter::Docs)
        && snapx::decision::bundle::company(&query).is_some();
    let (file_mode, document_mode, notes_mode) = (bundle || modes.file || filtered || folders_mode, modes.document, modes.notes && !filtered);
    let (apps_mode, clipboard_mode, history_mode) = (modes.apps, modes.clipboard, modes.history);
    let empty_recents = modes.empty_recents && (!filter_controls::applicable(filter) || ui.file_filters.borrow().spec.is_none()) && filters.is_ok();
    let container_mode = if launcher_config.commands && filter == Filter::All && !filtered && !notes_mode && !has_image { snapx_app::quick::containers::parse_query(&query) } else { None };
    let resource_mode = if launcher_config.commands && filter == Filter::All && !filtered && !notes_mode { snapx_app::quick::resource::parse_query(&query) } else { None };
    let browsing = filter == Filter::All && !filtered && !notes_mode && browse::is_path_query(&query);
    let note_query = if launcher_config.enabled("notes") && matches!(filter, Filter::All | Filter::Notes) && !filtered && !notes_mode { snapx_app::quick::launcher::note_search_query(&query) } else { None };
    let recent_query = filter == Filter::All && !filtered && !notes_mode && is_picker_recent(&query)
        && if query.trim().to_ascii_lowercase().starts_with("emoji") { launcher_config.enabled("emoji") } else { launcher_config.enabled("symbols") };
    let semantic_query = if launcher_config.enabled("emoji") && filter == Filter::All && !filtered && !notes_mode && !recent_query && !bundle { semantic_emoji_query(&query) } else { None };
    let mut context=snapx_app::quick::launcher::QueryContext::new(&query,ui.state.borrow().debounce_generation.wrapping_add(1),false);
    context.mode=filter.mode().into();context.settings=Some(snapshot.clone());
    context.file_filters=filters.as_ref().ok().and_then(|query|query.as_ref().and_then(|query|query.spec.clone()));
    let plan=(!file_mode && !notes_mode && !history_mode && !apps_mode || note_query.is_some()).then(||ui.launcher.query_plan(&context));
    *ui.note_work.borrow_mut()=plan.as_ref().and_then(|plan|plan.deferred.iter().find(|work|work.note_query().is_some()).cloned());
    *ui.provider_context.borrow_mut()=Some(context);
    let coordinate_row = (!has_image).then(|| snapx_app::quick::launcher::providers::coordinate_row(&query)).flatten();
    let mut reply=if file_mode || notes_mode || history_mode || apps_mode {
        snapx_app::quick::launcher::Reply{exclusive:false,rows:Vec::new(),intent:snapx_app::quick::intent::analyze(&query)}
    }else{plan.expect("unfiltered quick query has a provider plan").reply};
    // A coordinate is a location result, not an exclusive command, even if
    // an unrelated quick provider happened to claim its textual format.
    if coordinate_row.is_some() { reply.exclusive = false; }
    let quick_rows: Vec<RowData> = if empty_recents && apps_mode {
        let mut recent = recent_rows_in_settings(&ui.history.borrow(), &ui.launcher, filter,None,settings);
        let ids: std::collections::HashSet<_> = recent.iter().filter_map(|row| history_target(&row.target)).collect();
        if launcher_config.enabled("apps") { recent.extend(ui.launcher.app_rows("", mode_limit("apps", APPS_TAB_LIMIT)).iter().map(|row| {
            let mut data = row_data(row);
            data.group = Group::Apps;
            data
        }).filter(|row| history_target(&row.target).is_none_or(|id| !ids.contains(&id)))); }
        recent
    } else if empty_recents {
        recent_rows_in_settings(&ui.history.borrow(), &ui.launcher, filter, Some(&ui.state.borrow().document_extensions),settings)
    } else if apps_mode {
        if launcher_config.enabled("apps") { ui.launcher.app_rows(&query, mode_limit("apps", APPS_TAB_LIMIT)).iter().map(|row| {
            let mut data = row_data(row);
            data.group = Group::Apps;
            data
        }).collect() } else { Vec::new() }
    } else if history_mode {
        history_rows(ui, &query)
    } else if clipboard_mode {
        if launcher_config.enabled("clipboard") { ui.launcher.clipboard_rows(&query, mode_limit("clipboard", CLIPBOARD_FILTER_LIMIT)).iter().map(row_data).collect() } else { Vec::new() }
    } else if browsing { Vec::new() } else if recent_query {
        ui.picker_recents.borrow().items().iter().map(|item| RowData {
            group: Group::Quick, other_match: false, kind: item.kind.clone(), icon: "accessories-character-map-symbolic".into(),
            title: item.value.clone(), subtitle: item.name.clone(), badge: String::new(),
            target: Target::Quick(Action::Copy { text: item.value.clone() }),
        }).collect()
    } else { reply.rows.iter().map(row_data).collect() };
    let mut quick_rows = quick_rows_under(quick_rows, filter, has_image, notes_mode);
    // Coordinate queries remain useful in every text-search filter, even when
    // that mode does not run the general quick-provider registry.
    if !quick_rows.iter().any(|row| row.kind == "coordinates") {
        if let Some(row) = coordinate_row.as_ref() {
            quick_rows.insert(0, row_data(row));
        }
    }
    if filtered { quick_rows.retain(|row| row.kind == "coordinates" || matches!(row.target, Target::File(_))); }
    let exclusive = !document_mode && !notes_mode && (apps_mode || history_mode || clipboard_mode || recent_query || (!browsing && reply.exclusive));
    let local_query = query.trim().to_string();
    // A pasted picture is a query of its own: the empty panel is only for nothing typed and nothing pasted.
    let empty = query.trim().is_empty() && !has_image && !filtered;
    let catalog_enabled = launcher_config.enabled("apps") && !filtered && !bundle && matches!(filter, Filter::All | Filter::Apps) && !has_image && !notes_mode
        && !browsing && (apps_mode || (!reply.exclusive && !reply.intent.question && !reply.intent.media));
    for row in ui.launcher.request_catalog(&query, catalog_enabled) {
        let mut data = row_data(&row);
        if apps_mode { data.group = Group::Apps; }
        quick_rows.push(data);
    }
    if launcher_config.enabled("settings") && launcher_config.commands && launcher_config.actions
        && filter == Filter::All && !empty && !filtered && !has_image && !bundle && !notes_mode && !browsing && !exclusive
        && ui.integration.actions.is_some()
    {
        let available = launcher_config.limit("settings").saturating_sub(
            quick_rows.iter().filter(|row| row.kind == "omarchy").count(),
        );
        if available > 0 {
            let matches = ui.launcher.with_omarchy_entries(|entries| {
                omarchy_history_matches(entries, &query, filter, &ui.history.borrow(), |id| {
                    quick_rows.iter().any(|row| matches!(&row.target,
                        Target::Quick(Action::OmarchyMenu { id: current, .. }) if current == id))
                })
            });
            quick_rows.extend(matches.iter().take(available)
                .map(|entry| row_data(&snapx_app::quick::omarchy::row(entry))));
        }
    }
    if !history_mode && !clipboard_mode && !has_image && !empty_recents {
        rank_history_rows(&ui.history.borrow(), &query, filter, &mut quick_rows);
    }
    quick_rows.retain(|row| match &row.target {
        Target::Quick(action) => launcher_config.action_allowed(action, &row.kind),
        Target::File(_) => true,
    });
    let mut category_counts = std::collections::HashMap::new();
    quick_rows.retain(|row| {
        if !matches!(&row.target, Target::Quick(_)) { return true; }
        let Some(category) = snapx_app::quick::launcher::settings::row_category(&row.kind) else { return true };
        let Some(limit) = launcher_config.configured_limit(category) else { return true };
        let count = category_counts.entry(category).or_insert(0usize);
        *count += 1; *count <= limit
    });
    if !exclusive && launcher_config.has_custom_order() {
        quick_rows.sort_by_key(|row| snapx_app::quick::launcher::settings::row_category(&row.kind)
            .and_then(|id| launcher_config.order.iter().position(|candidate| candidate == id))
            .unwrap_or(launcher_config.order.len()));
    }
    let intent_kinds = if notes_mode || history_mode || clipboard_mode || apps_mode { Vec::new() } else { reply.intent.kinds.clone() };
    // Keep type words for the searcher's multilingual soft ranking. It derives
    // the subject itself; stripping the prefix here would lose the preference.

    let debounce_generation = ui.state.borrow_mut().begin_query(
        quick_rows, exclusive, intent_kinds, local_query, note_query.is_some(), semantic_query.is_some());
    {
        let mut state=ui.state.borrow_mut();
        state.typed_constraints = natural.as_ref().is_some_and(|p| p.filters.has_constraints()
            || p.unresolved.iter().any(|issue| issue.requires_clarification) || p.target.as_ref().is_some_and(|t| t.extensions.is_some() || !t.excluded_extensions.is_empty()));
        state.natural_browse = natural.as_ref().is_some_and(|p| p.metadata_only);
        state.file_query=filters.as_ref().ok().cloned().flatten();
        state.filter_error=filters.err();state.filter_support_pending=false;
    }
    filter_controls::sync(ui);
    if ui.state.borrow().filter_error.is_some(){render(ui);return;}

    // Keep names as a separate, asynchronous lane. It is deliberately absent
    // for filtered, image, explicit mode and question queries: those must obey
    // the engine's precise scope and ranking without extra name-only results.
    if filter == Filter::All && !filtered && !notes_mode && !has_image && !browsing
        && !exclusive && !empty && !reply.intent.question && !reply.intent.explicit_web
        && !query.contains(':') && !query.contains('?') && !query.contains('؟')
        && !query.trim_start().starts_with("code ") {
        schedule_names(ui, &snapshot, debounce_generation, &query);
    }
    if folders_mode && !has_image {
        schedule_names(ui, &snapshot, debounce_generation, &query);
    }

    if let Some(container_query) = container_mode {
        if container_query.engine.enabled(settings) {
            let later = ui.clone();
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                if later.window.is_visible() && later.state.borrow().debounce_generation == debounce_generation {
                    sample_containers(&later, debounce_generation, container_query);
                }
            });
        } else {
            let mut state = ui.state.borrow_mut();
            state.quick_rows = snapx_app::quick::containers::disabled(container_query.engine).iter().map(row_data).collect();
            state.rebuild();
        }
    }

    if let Some(resource) = resource_mode {
        let later = ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            if later.window.is_visible() && later.state.borrow().debounce_generation == debounce_generation {
                sample_resources(&later, debounce_generation, resource);
            }
        });
    }

    if let Some(emoji_query) = semantic_query {
        schedule_semantic_emoji(ui, debounce_generation, emoji_query);
    }

    if let Some(note_query) = note_query {
        let later = ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MILLIS), move || {
            if later.state.borrow().debounce_generation != debounce_generation { return; }
            start_note_page(&later, debounce_generation, Some(note_query), None);
        });
    } else if browsing {
        ui.state.borrow_mut().file_search_scheduled = true;
        let later = ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MILLIS), move || {
            if later.state.borrow().debounce_generation != debounce_generation { return; }
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let _ = sender.send(browse::list(&query, home.as_deref()));
            });
            glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                if later.state.borrow().debounce_generation != debounce_generation { return glib::ControlFlow::Break; }
                match receiver.try_recv() {
                    Ok(result) => {
                        let error = result.as_ref().err().map(ToString::to_string);
                        let mut state = later.state.borrow_mut();
                        state.file_search_scheduled = false;
                        state.file_rows = result.unwrap_or_default().into_iter().filter_map(browse_row).collect();
                        state.rebuild();
                        drop(state);
                        render(&later);
                        if let Some(error) = error { later.count.set_text(&format!("Cannot browse folder: {error}")); }
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(TryRecvError::Disconnected) => {
                        later.state.borrow_mut().file_search_scheduled = false;
                        render(&later);
                        glib::ControlFlow::Break
                    }
                }
            });
        });
    } else if !folders_mode && !exclusive && !empty {
        let online = {
            let mut state = ui.state.borrow_mut();
            state.file_search_requested = true;
            state.file_search_scheduled = !state.search_off;
            !state.search_off
        };
        if online {
            let later = ui.clone();
            glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MILLIS), move || {
                if later.state.borrow().debounce_generation == debounce_generation {
                    issue_search(&later);
                }
            });
        }
    }

    render(ui);
    if ui.document_menu.popover().is_some_and(|popover|popover.is_visible()){extension_controls::request(ui,false);}
}

fn schedule_names(ui: &Rc<Ui>, settings: &snapx::settings::SettingsSnapshot, generation: u64, query: &str) {
    let Some(index) = ui.name_cache.borrow_mut().get(settings.scope(), ui.indexed_generation.get()) else { return };
    let text = query.to_string();
    let later=ui.clone();
    glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MILLIS), move || {
        if !later.window.is_visible() || later.state.borrow().debounce_generation != generation { return; }
        let folders_only = later.state.borrow().filter == Filter::Folders;
        let receiver=if folders_only {later.name_cache.borrow_mut().search_folders(index, text)}
            else {later.name_cache.borrow_mut().search(index, text)};
        glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
            if !later.window.is_visible() || later.state.borrow().debounce_generation != generation {
                return glib::ControlFlow::Break;
            }
            match receiver.try_recv() {
                Ok(hits) => {
                    let mut state=later.state.borrow_mut();
                    state.name_rows=hits.into_iter().filter_map(|hit| {
                        let mut row=browse_row(browse::Entry {path:hit.path,directory:hit.directory})?;
                        // Name hits open directories normally; path browsing retains
                        // its existing Enter-to-descend behavior.
                        if let Target::File(file)=&mut row.target {file.segment="fuzzy_name".into();}
                        row.group=Group::Name;
                        row.badge="Name".into();
                        Some(row)
                    }).collect();
                    let filter=state.filter;
                    rank_history_rows(&later.history.borrow(), &state.local_query.clone(), filter, &mut state.name_rows);
                    state.rebuild(); drop(state); render(&later);
                    let suggestion=history_completion(&later);
                    later.completion.set_text(&suggestion.as_ref().map(|value|format!("↹  {value}")).unwrap_or_default());
                    later.completion.set_visible(suggestion.is_some());
                    glib::ControlFlow::Break
                }
                Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    });
}

// Keep selection stable as usage changes, and discard results after a query change.
pub(super) fn sample_containers(ui: &Rc<Ui>, generation: u64, query: snapx_app::quick::containers::Query) {
    let Some(snapshot) = query_session::current(ui) else { return };
    if !snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value()).commands || !query.engine.enabled(snapshot.value()) { return; }
    let (sender, receiver) = mpsc::channel();
    let work = query.clone();
    std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::containers::sample(&work)); });
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
        let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
        if !ui.window.is_visible() || ui.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
        let Some(snapshot) = query_session::current(&ui) else { return glib::ControlFlow::Break };
        let config = snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value());
        if !config.commands || !query.engine.enabled(snapshot.value()) { return glib::ControlFlow::Break; }
        match receiver.try_recv() {
            Ok(rows) => {
                let mut state = ui.state.borrow_mut();
                let deselected = state.selected == usize::MAX;
                let selected = state.rows.get(state.selected).and_then(|row| match &row.target {
                    Target::Quick(Action::Container { engine, id, .. }) => Some((*engine, id.clone())), _ => None,
                });
                state.quick_rows = rows.iter().filter(|row| config.action_allowed(&row.action, &row.kind)).map(row_data).collect();
                state.rebuild();
                if deselected { state.selected = usize::MAX; }
                if let Some((engine, id)) = selected {
                    state.selected = state.rows.iter().position(|row| matches!(&row.target, Target::Quick(Action::Container { engine: current, id: current_id, .. }) if *current == engine && *current_id == id)).unwrap_or(usize::MAX);
                }
                drop(state);
                render(&ui);
                let weak = Rc::downgrade(&ui); let query = query.clone();
                glib::timeout_add_local_once(Duration::from_secs(3), move || {
                    if let Some(ui) = weak.upgrade() {
                        if ui.window.is_visible() && ui.state.borrow().debounce_generation == generation { sample_containers(&ui, generation, query); }
                    }
                });
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
        }
    });
}

// One sampler per active query; results and scheduled refreshes are discarded after any edit or close.
pub(super) fn sample_resources(ui: &Rc<Ui>, generation: u64, resource: snapx_app::quick::resource::Resource) {
    #[cfg(target_os = "macos")]
    if resource == snapx_app::quick::resource::Resource::Net {
        sample_network(ui, generation);
        return;
    }
    let Some(snapshot) = query_session::current(ui) else { return };
    if !snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value()).commands { return; }
    let apps = ui.launcher.resource_apps();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || { let _ = sender.send(snapx_app::quick::resource::sample(resource, &apps)); });
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
        let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
        if !ui.window.is_visible() || ui.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
        let Some(snapshot) = query_session::current(&ui) else { return glib::ControlFlow::Break };
        let config = snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value());
        if !config.commands { return glib::ControlFlow::Break; }
        match receiver.try_recv() {
            Ok(rows) => {
                let mut state = ui.state.borrow_mut();
                let deselected = state.selected == usize::MAX;
                let selected = state.rows.get(state.selected).and_then(|row| match &row.target {
                    Target::Quick(action) => action.process_details().map(|(processes, _)| (row.title.clone(), processes.to_vec())),
                    _ => None,
                });
                let retry_delay = if rows.iter().any(|row| row.action.process_details().is_some()) { 800 } else { 5000 };
                state.quick_rows = rows.iter().filter(|row| config.action_allowed(&row.action, &row.kind)).map(row_data).collect();
                state.rebuild();
                if deselected { state.selected = usize::MAX; }
                if let Some((name, processes)) = selected {
                    // Never silently replace a selected process with a different one as rankings change.
                    state.selected = state.rows.iter().position(|row| row.title == name && match &row.target {
                        Target::Quick(action) => action.process_details().is_some_and(|(current, _)| current.iter().any(|pid| processes.contains(pid))),
                        _ => false,
                    }).unwrap_or(usize::MAX);
                }
                drop(state);
                render(&ui);
                let weak = Rc::downgrade(&ui);
                glib::timeout_add_local_once(Duration::from_millis(retry_delay), move || {
                    if let Some(ui) = weak.upgrade() {
                        if ui.window.is_visible() && ui.state.borrow().debounce_generation == generation { sample_resources(&ui, generation, resource); }
                    }
                });
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
        }
    });
}

#[cfg(target_os = "macos")]
fn sample_network(ui: &Rc<Ui>, generation: u64) {
    use snapx_app::quick::network::{Monitor, unavailable};
    let monitor = Monitor::start();
    let weak = Rc::downgrade(ui);
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
        if !ui.window.is_visible() || ui.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
        let Some(snapshot) = query_session::current(&ui) else { return glib::ControlFlow::Break };
        let config = snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value());
        if !config.commands { return glib::ControlFlow::Break; }
        let result = match &monitor {
            Ok(monitor) => match monitor.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => Err("macOS network monitoring stopped".into()),
            },
            Err(error) => Err(error.clone()),
        };
        let failed = result.is_err();
        let rows = result.unwrap_or_else(|error| unavailable(&error));
        let mut state = ui.state.borrow_mut();
        let deselected = state.selected == usize::MAX;
        let key = state.rows.get(state.selected).and_then(|row| match &row.target {
            Target::Quick(Action::InspectProcesses { network: Some(data), .. }) => Some(data.key.clone()), _ => None,
        });
        state.quick_rows = rows.iter().filter(|row| config.action_allowed(&row.action, &row.kind)).map(row_data).collect();
        state.rebuild();
        if deselected { state.selected = usize::MAX; }
        if let Some(key) = key {
            state.selected = state.rows.iter().position(|row| matches!(&row.target,
                Target::Quick(Action::InspectProcesses { network: Some(data), .. }) if data.key == key)).unwrap_or(usize::MAX);
        }
        drop(state);
        render(&ui);
        if failed {
            let weak = Rc::downgrade(&ui);
            glib::timeout_add_local_once(Duration::from_secs(5), move || {
                if let Some(ui) = weak.upgrade() {
                    if ui.window.is_visible() && ui.state.borrow().debounce_generation == generation { sample_network(&ui, generation); }
                }
            });
            glib::ControlFlow::Break
        } else { glib::ControlFlow::Continue }
    });
}

// Only one embedding request runs at a time, including requests whose query has since changed.
static EMOJI_MODEL_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn semantic_emoji_query(query: &str) -> Option<String> {
    let query = query.trim();
    let text = if let Some(rest) = query.strip_prefix(':') { rest.trim() }
        else if query.len() >= 6 && query.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("emoji ")) { query[6..].trim() }
        else { return None };
    (!text.is_empty() && text.len() <= 256 && !snapx_app::quick::emoji::is_exact_query(text)).then(|| text.to_string())
}

#[cfg(test)]
mod semantic_emoji_routing_tests {
    use super::semantic_emoji_query;

    #[test]
    fn only_ambiguous_emoji_queries_use_the_model() {
        assert_eq!(semantic_emoji_query(":correctly"), Some("correctly".into()));
        assert_eq!(semantic_emoji_query("Emoji feeling joyful"), Some("feeling joyful".into()));
        assert_eq!(semantic_emoji_query(":heart"), None);
        assert_eq!(semantic_emoji_query("ordinary search"), None);
        assert_eq!(semantic_emoji_query(":"), None);
    }
}

pub(super) fn finish_semantic_emoji(ui: &Rc<Ui>, generation: u64) {
    let mut state = ui.state.borrow_mut();
    if state.debounce_generation != generation { return; }
    state.emoji_pending = false;
    drop(state);
    render(ui);
}

pub(super) fn schedule_semantic_emoji(ui: &Rc<Ui>, generation: u64, query: String) {
    let later = ui.clone();
    glib::timeout_add_local_once(Duration::from_millis(700), move || {
        let panel = later.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if panel.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
            if !panel.window.is_visible() {
                finish_semantic_emoji(&panel, generation);
                return glib::ControlFlow::Break;
            }
            let Some(snapshot)=query_session::current(&panel) else { finish_semantic_emoji(&panel,generation);return glib::ControlFlow::Break; };
            let launcher = snapx_app::quick::launcher::settings::Config::from_settings(snapshot.value());
            if !launcher.enabled("emoji") { finish_semantic_emoji(&panel,generation); return glib::ControlFlow::Break; }
            let emoji_limit = launcher.limit("emoji");
            if EMOJI_MODEL_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
                return glib::ControlFlow::Continue;
            }
            let config = embedding_settings::Embedding::from_settings(snapshot.value());
            let emoji = panel.workers.emoji_pool();
            let (sender, receiver) = mpsc::channel();
            let text = query.clone();
            std::thread::spawn(move || {
                struct Release;
                impl Drop for Release { fn drop(&mut self) { EMOJI_MODEL_BUSY.store(false, Ordering::Release); } }
                let _release = Release;
                let _ = sender.send(emoji.search(&text, &config));
            });
            let result_panel = panel.clone();
            glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
                if result_panel.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
                if !result_panel.window.is_visible() {
                    finish_semantic_emoji(&result_panel, generation);
                    return glib::ControlFlow::Break;
                }
                if query_session::current(&result_panel).is_none() { refresh(&result_panel); return glib::ControlFlow::Break; }
                match receiver.try_recv() {
                    Ok(Ok(semantic)) if !semantic.is_empty() => {
                        let mut state = result_panel.state.borrow_mut();
                        state.emoji_pending = false;
                        let selected = state.rows.get(state.selected).map(|row| row.title.clone());
                        let lexical: Vec<_> = state.quick_rows.iter().filter(|row| row.kind == "emoji").map(|row| snapx_app::quick::emoji::Emoji { character: row.title.clone(), name: row.subtitle.clone() }).collect();
                        let merged = snapx_app::quick::emoji_semantic::merge(&lexical, &semantic, emoji_limit);
                        state.quick_rows = merged.into_iter().map(|emoji| RowData { group: Group::Quick, other_match: false, kind: "emoji".into(), icon: "face-smile-symbolic".into(), title: emoji.character.clone(), subtitle: emoji.name, badge: String::new(), target: Target::Quick(Action::Copy { text: emoji.character }) }).collect();
                        state.rebuild();
                        if let Some(selected) = selected { state.selected = state.rows.iter().position(|row| row.title == selected).unwrap_or(0); }
                        drop(state);
                        render(&result_panel);
                        glib::ControlFlow::Break
                    }
                    Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
                    _ => { finish_semantic_emoji(&result_panel, generation); glib::ControlFlow::Break },
                }
            });
            glib::ControlFlow::Break
        });
    });
}

pub(super) fn is_picker_recent(query: &str) -> bool {
    matches!(query.trim().to_ascii_lowercase().as_str(), "symbols recent" | "symbol recent" | "emoticons recent" | "emoticon recent" | "emoji recent")
}

pub(super) fn remember_picker_selection(ui: &Rc<Ui>, text: &str) {
    let item = {
        let state = ui.state.borrow();
        state.rows.get(state.selected).filter(|row| matches!(row.kind.as_str(), "emoji" | "symbol" | "emoticon"))
            .and_then(|row| match &row.target {
                Target::Quick(Action::Copy { text: selected }) if selected == text => Some((row.kind.clone(), row.title.clone(), row.subtitle.clone())),
                _ => None,
            })
    };
    if let Some((kind, value, name)) = item { ui.picker_recents.borrow_mut().record(&kind, &value, &name); }
}

pub(super) fn browse_row(entry: browse::Entry) -> Option<RowData> {
    let ext = Path::new(&entry.path).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let kind = if entry.directory { "folder" } else { match ext.as_str() {
        "pdf" => "pdf", "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" => "image",
        "mp4" | "mkv" | "webm" | "mov" => "video", "mp3" | "wav" | "flac" | "ogg" | "m4a" => "audio",
        _ => "doc",
    }};
    let mut row = file_row(&serde_json::json!({"path": entry.path, "kind": kind, "segment": "browse"}))?;
    row.group = Group::Document;
    Some(row)
}

pub(super) fn load_more_notes(ui: &Rc<Ui>) {
    let (generation, cursor) = {
        let mut state = ui.state.borrow_mut();
        if state.note_pending { return; }
        let Some(cursor) = state.note_cursor.take() else { return };
        state.note_pending = true;
        (state.debounce_generation, cursor)
    };
    render(ui);
    start_note_page(ui, generation, None, Some(cursor));
}

pub(super) fn start_note_page(ui: &Rc<Ui>, generation: u64, query: Option<String>, cursor: Option<snapx_app::quick::notes::SearchCursor>) {
    if query_session::current(ui).is_none() { refresh(ui); return; }
    let Some(work)=ui.note_work.borrow().clone() else{
        let mut state=ui.state.borrow_mut();state.note_pending=false;state.note_error=Some("Note provider did not supply a search context.".into());drop(state);render(ui);return;
    };
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = match query {
            Some(query) => snapx_app::quick::notes::SearchCursor::open(&snapx_app::quick::notes::directory(), &query),
            None => Ok(cursor),
        }.map(|mut cursor| {
            let rows = cursor.as_mut().map(|cursor| cursor.next_page()).unwrap_or_default();
            let truncated = cursor.as_ref().is_some_and(|cursor| cursor.truncated());
            if cursor.as_ref().is_some_and(|cursor| !cursor.has_more()) { cursor = None; }
            let rows=rows.into_iter().map(snapx_app::quick::launcher::note_row).collect();
            let completion=work.complete_rows(rows,snapx_app::quick::launcher::providers::Claim::Contribute);
            (cursor, completion, truncated)
        }).map_err(|error| format!("{error:#}"));
        let _ = sender.send(result);
    });
    let later = ui.clone();
    glib::timeout_add_local(Duration::from_millis(POLL_MILLIS), move || {
        if later.state.borrow().debounce_generation != generation { return glib::ControlFlow::Break; }
        if query_session::current(&later).is_none(){refresh(&later);return glib::ControlFlow::Break;}
        match receiver.try_recv() {
            Ok(result) => {
                let mut state = later.state.borrow_mut();
                state.note_pending = false;
                match result {
                    Ok((cursor, completion, truncated)) => {
                        let context=later.provider_context.borrow();
                        let Some(outcome)=context.as_ref().and_then(|context|completion.accept(context)) else {return glib::ControlFlow::Break;};
                        let config = snapx_app::quick::launcher::settings::Config::from_settings(query_session::snapshot().value());
                        let limit = config.configured_limit("notes").unwrap_or(usize::MAX);
                        let remaining = limit.saturating_sub(state.quick_rows.len());
                        state.quick_rows.extend(outcome.rows.iter().take(remaining).map(row_data));
                        state.note_cursor = if state.quick_rows.len() < limit { cursor } else { None };
                        state.note_truncated = truncated;
                    }
                    Err(error) => state.note_error = Some(format!("Could not search notes: {error}")),
                }
                state.rebuild(); drop(state); render(&later);
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => {
                let mut state = later.state.borrow_mut(); state.note_pending = false;
                state.note_error = Some("Note search stopped unexpectedly".into());
                drop(state); render(&later); glib::ControlFlow::Break
            }
        }
    });
}

/// Confirm briefly on the button itself, then restore its label.

/// The query the index should see, and the intent that narrows it.
pub(super) fn search_text(ui: &Rc<Ui>) -> (String, (Filter, Vec<String>)) {
    let state = ui.state.borrow();
    let query = if state.local_query.is_empty() {
        ui.entry.text().trim().to_string()
    } else {
        state.local_query.clone()
    };
    (query, (state.filter, state.intent_kinds.clone()))
}

/// A chip is an explicit filter; inferred kinds are ranking hints, not filters.
pub(super) fn search_kinds(filter: Filter, _effective: &(Filter, Vec<String>)) -> Option<Vec<String>> {
    filter.kinds().map(|kinds| kinds.iter().map(|kind| (*kind).to_string()).collect())
}

pub(super) fn retry_file_search(ui: &Rc<Ui>) {
    ui.state.borrow_mut().search_off = false;
    refresh(ui);
    ui.entry.grab_focus();
}

fn location_candidate(query: &str) -> bool {
    snapx_app::location_query::is_candidate(query)
}

fn location_clocks(value: &Value, query: &str, quick_rows: &[RowData]) -> Vec<RowData> {
    let Some(parsed) = snapx_app::location_query::parse(query) else { return Vec::new() };
    if parsed.explicit { return Vec::new(); }
    let Some(places) = value["places"].as_array() else { return Vec::new() };
    let matched: std::collections::HashSet<&str> = value["hits"].as_array().into_iter().flatten()
        .flat_map(|hit| hit["locations"].as_array().into_iter().flatten())
        .filter_map(|location| location["label"].as_str()).collect();
    let now = chrono::Utc::now();
    let mut seen = std::collections::HashSet::new();
    places.iter().filter_map(|place| {
        if place["kind"] != "city" { return None; }
        let zone = place["timezone"].as_str()?;
        if quick_rows.iter().any(|row| row.kind == "city_time" && row.subtitle.contains(zone)) { return None; }
        let label = place["label"].as_str()?;
        if !matched.contains(label) { return None; }
        if !seen.insert((label.to_owned(), zone.to_owned())) { return None; }
        let timezone: chrono_tz::Tz = zone.parse().ok()?;
        let local = now.with_timezone(&timezone);
        let time = local.format("%H:%M").to_string();
        Some(RowData {
            group: Group::Quick, other_match: false, kind: "city_time".into(),
            icon: "preferences-system-time-symbolic".into(),
            title: format!("{label} · {time}"),
            subtitle: format!("{zone} · UTC{}", local.format("%:z")),
            badge: String::new(), target: Target::Quick(Action::Copy { text: time }),
        })
    }).collect()
}

fn issue_location(ui: &Rc<Ui>, offset: u64, limit: u64) {
    let Some(snapshot) = query_session::current(ui) else { return };
    let (query, filter, filters, meaning) = {
        let state = ui.state.borrow();
        if state.search_off || state.exclusive || state.query_image.is_some()
            || state.filter_error.is_some() || !matches!(state.filter, Filter::All | Filter::Images)
            || state.metadata_browse() || state.typed_constraints
            || !location_candidate(&state.local_query) { return; }
        (state.local_query.clone(), state.filter, state.file_query.clone(), state.location_meaning_ready)
    };
    let id = ui.workers.with_serve(|search| {
        search.request_location(&snapshot, &query, filter.kinds(), filters.as_ref(), offset, limit, meaning)
    }).flatten();
    let mut state = ui.state.borrow_mut();
    if let Some(id) = id {
        state.pending_location = Some((id, offset, limit));
        if offset == 0 {
            state.location_scope_revision = Some(snapshot.scope_revision());
            state.location_settings_revision = Some(snapshot.revision());
        }
        state.location_refresh = false;
    } else {
        ui.workers.close_serve();
        state.disconnect_search();
        state.file_search_error = Some("The search engine stopped before accepting the location query.".into());
    }
}

/// A second, scoped semantic pass never delays the initial GPS/word results.
fn issue_location_meaning(ui: &Rc<Ui>) {
    let Some(snapshot) = query_session::current(ui) else { return };
    let (query, filter, filters) = {
        let state = ui.state.borrow();
        if state.search_off || state.pending_location_meaning.is_some() || !state.location_constrained
            || state.location_scope_revision != Some(snapshot.scope_revision()) { return; }
        (state.local_query.clone(), state.filter, state.file_query.clone())
    };
    let id = ui.workers.with_serve(|search| {
        search.request_location(&snapshot, &query, filter.kinds(), filters.as_ref(), 0, SEARCH_LIMIT, true)
    }).flatten();
    if let Some(id) = id { ui.state.borrow_mut().pending_location_meaning = Some(id); }
}

/// The engine caps metadata results at 1,000. Request a larger prefix of the
/// same ordered results and keep the current page visible until it arrives.
pub(super) const METADATA_LIMIT: u64 = 1_000;

pub(super) fn load_more_files(ui: &Rc<Ui>) {
    {
        let state = ui.state.borrow();
        if state.location_more_available && !is_searching(&state) && !state.search_off && state.filter_error.is_none() {
            let offset = state.location_offset;
            drop(state);
            issue_location(ui, offset, SEARCH_LIMIT);
            render(ui);
            return;
        }
    }
    let limit = {
        let state = ui.state.borrow();
        if !state.file_more_available || is_searching(&state) || state.search_off || state.filter_error.is_some()
            || !state.metadata_browse()
            || state.metadata_limit >= METADATA_LIMIT {
            return;
        }
        (state.metadata_limit + SEARCH_LIMIT).min(METADATA_LIMIT)
    };
    ui.entry.grab_focus();
    issue_search_with_limit(ui, Some(limit));
}

/// The debounced search: spawn the child on first use, send the request, remember its id.
pub(super) fn issue_search(ui: &Rc<Ui>) {
    issue_search_with_limit(ui, None);
}

fn issue_search_with_limit(ui: &Rc<Ui>, expand_to: Option<u64>) {
    let Some(snapshot)=query_session::current(ui) else {refresh(ui);return};
    ui.state.borrow_mut().file_search_scheduled = false;
    let (query, effective) = search_text(ui);
    let image = image_faces::visual_path(ui);
    let file_query=ui.state.borrow().file_query.clone();
    if query.is_empty() && image.is_none() && !file_query.as_ref().is_some_and(|filters|filters.metadata) { return; }
    if ui.state.borrow().filter_error.is_some(){return;}
    let metadata=ui.state.borrow().metadata_browse();
    // A picture alone has no words to show first: its one meaning pass is the answer.
    let image_only = query.trim().is_empty() && image.is_some();
    let (exclusive, filter, search_off, has_search) = {
        let state = ui.state.borrow();
        (state.exclusive, state.filter, state.search_off, state.search.is_some())
    };
    if exclusive || search_off {
        return;
    }
    ui.state.borrow_mut().file_search_requested = true;
    let incompatible = ui.workers.serve_present() && !ui.workers.serve_compatible(&snapshot);
    if incompatible { ui.workers.close_serve(); ui.state.borrow_mut().search.take(); }
    if !has_search || incompatible {
        if ui.workers.ensure_serve(&snapshot, Some(ui.reply_wake.clone())) {
            ui.state.borrow_mut().search = Some(());
        } else {
            let mut state = ui.state.borrow_mut();
            state.disconnect_search();
            if state.file_query.is_some(){state.filter_error=Some("Could not start the search engine. File filters were not removed.".into());}
            drop(state);
            render(ui);
            return;
        }
    }
    if let Some(filters)=&file_query {
        let Some(support)=ui.workers.with_serve(|search| search.filter_support(filters)) else {
            ui.workers.close_serve();
            let mut state = ui.state.borrow_mut();
            state.disconnect_search();
            if state.file_query.is_some(){state.filter_error=Some("Could not start the search engine. File filters were not removed.".into());}
            drop(state);
            render(ui);
            return;
        };
        match support {
            search_capabilities::Support::Ready=>{ui.state.borrow_mut().filter_support_pending=false;},
            search_capabilities::Support::Waiting=>{ui.state.borrow_mut().filter_support_pending=true;render(ui);return;},
            search_capabilities::Support::Error(error)=>{let mut state=ui.state.borrow_mut();state.filter_support_pending=false;state.filter_error=Some(error);drop(state);render(ui);return;}
        }
    }
    let kinds = search_kinds(filter, &effective);
    let kind_refs: Vec<&str> = kinds.as_deref().unwrap_or(&[]).iter().map(String::as_str).collect();
    let kind_slice = kinds.as_ref().map(|_| kind_refs.as_slice());
    let extensions=file_query.as_ref().and_then(|query|query.extensions.clone());
    let limit = if metadata { expand_to.unwrap_or(ui.state.borrow().metadata_limit) } else { SEARCH_LIMIT };
    // Words first for a mixed query; the picture is attached by the meaning pass that follows. A picture alone
    // goes straight to its meaning pass.
    let id = ui.workers.with_serve(|search| {
        search.request_filtered(&snapshot,&query, kind_slice, extensions.as_ref(), filter == Filter::Docs, image_only, if image_only { image.as_deref() } else { None },file_query.as_ref(),limit)
    }).flatten();
    match id {
        Some(id) => {
            {
                let mut state = ui.state.borrow_mut();
                state.metadata_expansion = expand_to;
                state.file_search_error = None;
                if image_only {
                    state.pending_meaning = Some(id);
                    state.pending = None;
                } else {
                    state.pending = Some(id);
                    state.pending_meaning = None;
                }
            }
            if expand_to.is_none() && !metadata && !image_only {
                issue_location(ui, 0, SEARCH_LIMIT);
            }
            if !image_only && !metadata && snapx::faces::query(&query).is_none() {
                let generation = {
                    let mut state = ui.state.borrow_mut();
                    state.meaning_generation = state.meaning_generation.wrapping_add(1);
                    state.file_search_scheduled = true;
                    state.meaning_generation
                };
                let later = ui.clone();
                glib::timeout_add_local_once(Duration::from_millis(MEANING_DELAY_MILLIS), move || {
                    if later.state.borrow().meaning_generation == generation {
                        issue_meaning(&later);
                    }
                });
            }
            update_status(ui);
            render(ui);
        }
        None => {
            ui.workers.close_serve();
            let mut state = ui.state.borrow_mut();
            state.disconnect_search();
            if state.file_query.is_some(){state.filter_error=Some("The search engine stopped before accepting the filtered query.".into());}
            drop(state);
            render(ui);
        }
    }
}

/// The second pass: the same query and kinds, now with meaning, replacing the words rows when it lands.
pub(super) fn issue_meaning(ui: &Rc<Ui>) {
    let Some(snapshot)=query_session::current(ui) else {refresh(ui);return};
    ui.state.borrow_mut().file_search_scheduled = false;
    let (query, effective) = search_text(ui);
    let image = image_faces::visual_path(ui);
    let file_query=ui.state.borrow().file_query.clone();
    if {
        let state = ui.state.borrow();
        state.face_count.is_some() || state.filter_error.is_some()
            || state.metadata_browse()
    } { return; }
    if query.is_empty() && image.is_none() {
        return;
    }
    let (exclusive, filter, search_off, has_search) = {
        let state = ui.state.borrow();
        (state.exclusive, state.filter, state.search_off, state.search.is_some())
    };
    if exclusive || search_off || !has_search {
        return;
    }
    if let Ok(decision)=DecisionSettings::from_settings(snapshot.value()) {
        prepare_decision(&decision,true);
        if managed_ready(&decision).is_some() {ManagedDecision::global().touch();}
    }
    let kinds = search_kinds(filter, &effective);
    let kind_refs: Vec<&str> = kinds.as_deref().unwrap_or(&[]).iter().map(String::as_str).collect();
    let kind_slice = kinds.as_ref().map(|_| kind_refs.as_slice());
    let extensions=file_query.as_ref().and_then(|query|query.extensions.clone());
    let id = ui.workers.with_serve(|search| {
        search.request_filtered(&snapshot,&query, kind_slice, extensions.as_ref(), filter == Filter::Docs, true, image.as_deref(),file_query.as_ref(),SEARCH_LIMIT)
    }).flatten();
    match id {
        Some(id) => {
            ui.state.borrow_mut().pending_meaning = Some(id);
            update_status(ui);
        }
        None => {
            ui.workers.close_serve();
            let mut state = ui.state.borrow_mut();
            state.disconnect_search();
            if state.file_query.is_some(){state.filter_error=Some("The search engine stopped before accepting the filtered query.".into());}
            drop(state);
            render(ui);
        }
    }
}


/// Take the index's answers: the words pass now, the meaning pass when it lands.
pub(super) fn maintain_search(ui: &Rc<Ui>) {
    // A cold model becoming ready upgrades the latest query; words remain visible
    // during loading, and the old child's pending IDs are retired together.
    let snapshot=ui.settings_snapshot.borrow().clone();
    let decision_ready=DecisionSettings::from_settings(snapshot.value()).ok().and_then(|s|managed_ready(&s)).is_some();
    if decision_ready && ui.workers.serve_present() && !ui.workers.serve_compatible(&snapshot) {
        ui.state.borrow_mut().search_off=false;
        issue_search(ui);
    }
    extension_controls::expire(ui);
    let capability_changed = ui.workers.with_serve(|search| search.capabilities.expire(std::time::Instant::now())).unwrap_or(false);
    if capability_changed {
        capabilities_changed(ui);
    }
}

fn capabilities_changed(ui: &Rc<Ui>) {
    if ui.extension_scan.borrow().waiting() {
        extension_controls::request(ui, false);
    }
    if ui.state.borrow().filter_support_pending {
        issue_search(ui);
    }
}

pub(super) fn drain_search(ui: &Rc<Ui>) {
    let mut words: Option<Option<Vec<RowData>>> = None;
    let mut meaning: Option<Option<Vec<RowData>>> = None;
    let mut provisional = None;
    let mut image_error = None;
    let mut meaning_ready = None;
    let mut encoder_error = None;
    let mut disconnected = false;
    let mut request_error = None;
    let mut more_available = None;
    let mut typed_filters = None;
    let mut natural_browse = None;
    let mut face_match = None;
    let mut verified_lead = None;
    let mut capability_changed=false;
    let mut location = None;
    let mut location_updated = false;
    let mut location_meaning = None;
    let mut location_suggestion = None;
    let mut request_location_meaning = false;
    let mut messages=Vec::new();
    let drained = ui.workers.with_serve(|search| loop {match search.lines.try_recv(){
        Ok(line)=>{let Ok(value)=serde_json::from_str::<Value>(&line) else{continue};
            if search.capabilities.accept(&value){capability_changed=true;}else{messages.push(value);}},
        Err(TryRecvError::Empty)=>break,
        Err(TryRecvError::Disconnected)=>{disconnected=true;break;}
    }});
    if drained.is_none() { return; }
    {
        let state=ui.state.borrow();
        for value in messages {
                    if value["event"] == "location_index_updated" { location_updated = true; continue; }
                    if value["event"] == "geo_suggestion" { location_suggestion = Some(value); continue; }
                    if extension_controls::accept(ui,&value){continue;}
                    if ui.workers.complete_face_reply(&value) { continue; }
                    if preview_highlight::accept_reply(ui, &value) { continue; }
                    let Some(id) = value.get("id").and_then(Value::as_u64) else { continue };
                    if state.pending_location_meaning == Some(id) { location_meaning = Some(value); continue; }
                    let Some(pass) = state.response_pass(id) else { continue };
                    if pass == SearchPass::Location { location = Some(value); continue; }
                    if let Some(count) = value["face_count"].as_u64() {
                        face_match = Some((count, file_rows(&value)));
                        continue;
                    }
                    if value["provisional"] == true && pass == SearchPass::Meaning {
                        provisional = Some(file_rows(&value));
                        meaning_ready = Some(value["meaning"] == true);
                        continue;
                    }
                    let skipped = value.get("skipped").and_then(Value::as_bool) == Some(true);
                    let error = value.get("error").and_then(Value::as_str);
                    if !skipped {
                        let clarification = value.pointer("/clarification/message").and_then(Value::as_str);
                        request_error = Some(error.or(clarification).map(str::to_owned));
                    }
                    if let Some(error) = value.get("image_error").and_then(Value::as_str) {
                        image_error = Some(error.to_string());
                    }
                    let rows = if skipped || error.is_some() {
                        None
                    } else {
                        typed_filters = Some(filter_controls::typed_filters(&state.local_query, &value["decision_trace"]));
                        natural_browse = Some(value["mode"] == "metadata");
                        more_available = Some(value["more_available"].as_bool().unwrap_or(false));
                        Some(file_rows(&value))
                    };
                    if pass == SearchPass::Words {
                        words = Some(rows);
                    } else {
                        if rows.is_some() {
                            meaning_ready = Some(value["meaning"] == true);
                            encoder_error = Some(value["encoder_error"].as_str().map(str::to_owned));
                            verified_lead = value.pointer("/decision_trace/rescue/verification/selected_index").and_then(Value::as_u64);
                        }
                        meaning = Some(rows);
                    }
        }
    }
    if capability_changed && !disconnected {
        capabilities_changed(ui);
    }

    if disconnected {
        ui.workers.close_serve();
        let mut state = ui.state.borrow_mut();
        state.disconnect_search();
        if state.file_query.is_some(){state.filter_error=Some("The search engine stopped. File filters were not removed.".into());}
        drop(state);
        preview_highlight::disconnected(ui);
        extension_controls::disconnected(ui);
        render(ui);
        return;
    }

    if let Some((count, rows)) = face_match {
        ui.name_cache.borrow().cancel_search();
        let mut state = ui.state.borrow_mut();
        state.invalidate_delays();
        state.complete_search(Some(Some(rows)), Some(None), None);
        state.face_count = Some(count);
        if state.location_active || state.pending_location.is_some() {
            state.quick_rows.retain(|row| row.kind == "city_time");
        } else {
            state.quick_rows.clear();
        }
        state.name_rows.clear();
        state.note_pending = false;
        state.note_cursor = None;
        state.emoji_pending = false;
        state.meaning_ready = false;
        state.file_search_error = None;
        state.rebuild();
        drop(state);
        ui.completion.set_visible(false);
        render(ui);
        if location.is_none() && location_meaning.is_none() && location_suggestion.is_none() && !location_updated { return; }
    }

    if words.is_none() && meaning.is_none() && provisional.is_none() && location.is_none()
        && location_meaning.is_none() && location_suggestion.is_none() && !location_updated {
        return;
    }
    let suggestion_snapshot = location_suggestion.as_ref().and_then(|_| query_session::current(ui));
    {
        let mut state = ui.state.borrow_mut();
        if location_updated && (state.location_active || state.pending_location.is_some()) {
            state.location_refresh = true;
        }
        if let Some(value) = location {
            if state.pending_location.is_some_and(|(id, _, _)| value["id"].as_u64() == Some(id)) {
                let (_, offset, _) = state.pending_location.take().unwrap();
                if value["skipped"] != true && value["error"].is_null() {
                    let rows = file_rows(&value);
                    let received = value["hits"].as_array().map_or(0, Vec::len) as u64;
                    if offset == 0 {
                        state.location_rows = rows;
                        state.location_clocks = location_clocks(&value, &state.local_query, &state.quick_rows);
                        state.location_suggestions.clear();
                        state.location_candidates = value["places"].as_array().and_then(|places| places.iter().map(|place| {
                            Some((place["label"].as_str()?.to_owned(), place["search_query"].as_str()?.to_owned()))
                        }).collect::<Option<Vec<_>>>()).unwrap_or_default();
                        state.location_place_span = value["place_span"].as_array().and_then(|span| {
                            Some((span.first()?.as_u64()? as usize, span.get(1)?.as_u64()? as usize))
                        });
                        state.location_assist_id = value["id"].as_u64();
                        state.location_constrained = !state.location_candidates.is_empty()
                            && value["residual"].as_str().is_some_and(|text| !text.trim().is_empty());
                        state.location_meaning_ready = value["meaning"] == true;
                        request_location_meaning = state.location_constrained && !state.location_meaning_ready;
                    } else {
                        let existing: std::collections::HashSet<String> = state.location_rows.iter().filter_map(|row| match &row.target {
                            Target::File(hit) => Some(hit.path.clone()), _ => None,
                        }).collect();
                        state.location_rows.extend(rows.into_iter().filter(|row| match &row.target {
                            Target::File(hit) => !existing.contains(&hit.path), _ => true,
                        }));
                    }
                    state.location_offset = offset.saturating_add(received);
                    state.location_more_available = value["more_available"] == true;
                    state.location_active = value["places"].as_array().is_some_and(|places| !places.is_empty());
                } else if let Some(error) = value["error"].as_str() {
                    state.file_search_error = Some(error.to_owned());
                }
            }
        }
        if let Some(value) = location_meaning {
            if state.pending_location_meaning == value["id"].as_u64() {
                state.pending_location_meaning = None;
                if value["skipped"] != true && value["error"].is_null() && value["meaning"] == true {
                    state.location_rows = file_rows(&value);
                    state.location_offset = value["hits"].as_array().map_or(0, Vec::len) as u64;
                    state.location_more_available = value["more_available"] == true;
                    state.location_meaning_ready = true;
                }
            }
        }
        if let Some(value) = location_suggestion {
            let current = suggestion_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.revision() == state.location_settings_revision.unwrap_or(u64::MAX)
                    && snapshot.scope_revision() == state.location_scope_revision.unwrap_or(u64::MAX)
                    && snapshot.value()["location_model_assist"] != false
            });
            if current && state.location_assist_id == value["id"].as_u64()
                && value["query"].as_str() == Some(state.local_query.as_str()) {
                let mut indices = Vec::new();
                if let Some(index) = value["choice"].as_u64() { indices.push(index as usize); }
                if let Some(ranked) = value["ranked"].as_array() {
                    indices.extend(ranked.iter().take(5).filter_map(Value::as_u64).map(|index| index as usize));
                }
                let mut seen = std::collections::HashSet::new();
                let candidates = state.location_candidates.clone();
                let original = state.local_query.clone();
                if let Some((start, end)) = state.location_place_span.filter(|(start, end)| {
                    start < end && original.is_char_boundary(*start) && original.is_char_boundary(*end) && *end <= original.len()
                }) {
                    state.location_suggestions = indices.into_iter().filter(|index| *index < 5 && seen.insert(*index))
                        .filter_map(|index| {
                            let (label, query) = candidates.get(index)?;
                            let search = format!("{}{}{}", &original[..start], query, &original[end..]);
                            (search != original).then(|| RowData {
                                group: Group::Quick, other_match: false, kind: "location_suggestion".into(),
                                icon: "mark-location-symbolic".into(), title: label.clone(),
                                subtitle: launcher_text("Suggested location · Enter to select", "موقع مقترح · اضغط Enter للاختيار").into(),
                                badge: String::new(), target: Target::Quick(Action::SetSearch { text: search }),
                            })
                        }).collect();
                }
            }
        }
        let expansion = words.as_ref().and_then(|_| state.metadata_expansion.take());
        if let Some(limit) = expansion.filter(|_| words.as_ref().is_some_and(Option::is_some)) {
            state.metadata_limit = limit;
        }
        let has_final_rows = meaning.as_ref().is_some_and(Option::is_some);
        state.complete_search(words, meaning, image_error);
        if let Some(rows) = provisional.filter(|_| !has_final_rows) {
            state.file_rows = rows;
        }
        if let Some(filters) = typed_filters { state.typed_filters = filters; }
        if let Some(browse) = natural_browse { state.natural_browse = browse; }
        if let Some(more) = more_available { state.file_more_available = more; }
        if let Some(error) = request_error {
            if state.file_query.is_some() && expansion.is_none() {
                if let Some(error) = error {
                    state.filter_error = Some(error);
                    state.file_rows.clear();
                }
            } else {
                state.file_search_error = error;
            }
        }
        if let Some(error) = encoder_error {
            if state.file_search_error.is_none() { state.file_search_error = error; }
        }
        if let Some(ready)=meaning_ready{state.meaning_ready=ready;}
        if verified_lead.is_none() && !state.metadata_browse() && state.file_query.is_none() && state.query_image.is_none() && !matches!(state.filter, Filter::History | Filter::Clipboard)
            && snapx::decision::bundle::company(&state.local_query).is_none() {
            let query = state.local_query.clone();
            let filter = state.filter;
            rank_history_rows(&ui.history.borrow(), &query, filter, &mut state.file_rows);
        }
        if verified_lead.is_some_and(|index| index > 0) {
            state.select_new_search_lead();
        }
        state.rebuild();
    }
    let refresh_location = {
        let state = ui.state.borrow();
        (state.location_refresh && state.location_active && state.pending_location.is_none())
            .then_some(state.location_offset.max(SEARCH_LIMIT).min(10_000))
    };
    filter_controls::sync(ui);
    if let Some(limit) = refresh_location { issue_location(ui, 0, limit); }
    else if request_location_meaning { issue_location_meaning(ui); }
    render(ui);
}

#[cfg(test)]
mod configuration_tests {
    use super::*;
    use snapx::settings::SettingsCache;
    fn messages(bytes:&[u8])->Vec<Value>{String::from_utf8_lossy(bytes).lines().map(|line|serde_json::from_str(line).unwrap()).collect()}
    #[test]
    fn a_session_configures_once_per_effective_scope_and_again_for_new_child(){
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("settings.json");
        std::fs::write(&path,r#"{"roots":["/docs"],"excluded_types":["PDF"]}"#).unwrap();
        let mut cache=SettingsCache::new(&path);let first=cache.snapshot();let mut configuration=Configuration::default();let mut wire=Vec::new();
        write_search(&mut wire,&mut configuration,&first,&serde_json::json!({"id":1,"op":"search","meaning":false})).unwrap();
        write_search(&mut wire,&mut configuration,&first,&serde_json::json!({"id":2,"op":"search","meaning":true})).unwrap();
        std::fs::write(&path,r#"{"roots":["/docs","/docs"],"excluded_types":["pdf"],"launcher_appearance":"light"}"#).unwrap();
        let appearance=cache.snapshot();assert_ne!(first.revision(),appearance.revision());assert_eq!(first.scope_revision(),appearance.scope_revision());
        write_search(&mut wire,&mut configuration,&appearance,&serde_json::json!({"id":3,"op":"search"})).unwrap();
        let lines=messages(&wire);assert_eq!(lines.iter().filter(|line|line["op"]=="configure").count(),1);
        assert_eq!(lines.iter().filter(|line|line["op"]=="search").map(|line|line["id"].as_u64().unwrap()).collect::<Vec<_>>(),[1,2,3]);
        std::fs::write(&path,r#"{"roots":["/restricted"]}"#).unwrap();
        let restricted=cache.snapshot();write_search(&mut wire,&mut configuration,&restricted,&serde_json::json!({"id":4,"op":"search"})).unwrap();
        let lines=messages(&wire);assert_eq!(lines.iter().filter(|line|line["op"]=="configure").count(),2);assert_eq!(lines[4]["roots"],serde_json::json!(["/restricted"]));
        let mut restarted=Configuration::default();let mut restarted_wire=Vec::new();
        write_search(&mut restarted_wire,&mut restarted,&restricted,&serde_json::json!({"id":1,"op":"search"})).unwrap();
        assert_eq!(messages(&restarted_wire)[0]["op"],"configure");
    }
    #[test]
    fn malformed_removed_and_recreated_settings_never_keep_the_expanded_scope(){
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("settings.json");
        std::fs::write(&path,r#"{"roots":["/expanded"]}"#).unwrap();let mut cache=SettingsCache::new(&path);
        let mut configuration=Configuration::default();let mut wire=Vec::new();
        write_search(&mut wire,&mut configuration,&cache.snapshot(),&serde_json::json!({"op":"search"})).unwrap();
        std::fs::write(&path,"{broken").unwrap();write_search(&mut wire,&mut configuration,&cache.snapshot(),&serde_json::json!({"op":"search"})).unwrap();
        std::fs::remove_file(&path).unwrap();write_search(&mut wire,&mut configuration,&cache.snapshot(),&serde_json::json!({"op":"search"})).unwrap();
        let configs:Vec<_>=messages(&wire).into_iter().filter(|line|line["op"]=="configure").collect();
        assert_eq!(configs.len(),2);assert_eq!(configs[1]["roots"],serde_json::json!([]));assert_eq!(configs[1]["code_roots"],serde_json::json!([]));
        std::fs::write(&path,r#"{"roots":["/new"]}"#).unwrap();write_search(&mut wire,&mut configuration,&cache.snapshot(),&serde_json::json!({"op":"search"})).unwrap();
        assert_eq!(messages(&wire).iter().rev().find(|line|line["op"]=="configure").unwrap()["roots"],serde_json::json!(["/new"]));
    }
    #[test]
    fn release_is_a_shared_state_notification_without_an_id() {
        let mut wire = Vec::new();
        write_control(&mut wire, "release").unwrap();
        assert_eq!(messages(&wire), vec![serde_json::json!({"op":"release"})]);
        assert!(wire.ends_with(b"\n"));
    }

    #[test]
    fn a_failed_flush_cannot_mark_a_configuration_as_delivered(){
        struct Failure(Vec<u8>);
        impl Write for Failure{fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{self.0.extend(bytes);Ok(bytes.len())}fn flush(&mut self)->std::io::Result<()>{Err(std::io::Error::other("closed pipe"))}}
        let directory=tempfile::tempdir().unwrap();let mut cache=SettingsCache::new(directory.path().join("settings.json"));
        let snapshot=cache.snapshot();let mut configuration=Configuration::default();let mut failed=Failure(Vec::new());
        assert!(write_search(&mut failed,&mut configuration,&snapshot,&serde_json::json!({"op":"search"})).is_err());assert!(configuration.scope_revision.is_none());
        let mut retry=Vec::new();write_search(&mut retry,&mut configuration,&snapshot,&serde_json::json!({"op":"search"})).unwrap();assert_eq!(messages(&retry)[0]["op"],"configure");
    }
}

#[cfg(test)]
mod location_tests {
    use super::*;
    #[test]
    fn location_commands_do_not_capture_time_or_other_modes() {
        assert!(location_candidate("Cairo"));
        assert!(location_candidate("PHOTOS-IN: Berlin"));
        assert!(location_candidate("photos in Berlin"));
        assert!(location_candidate("موقع: القاهرة"));
        assert!(!location_candidate("time: Cairo"));
        assert!(!location_candidate("note: Cairo"));
        assert!(!location_candidate("location: "));
    }
    #[test]
    fn city_clocks_and_photo_relations_remain_separate() {
        let reply = serde_json::json!({
            "places":[{"label":"Cairo, Egypt","kind":"city","timezone":"Africa/Cairo"},
                      {"label":"Cairo, Georgia","kind":"city","timezone":"America/New_York"}],
            "hits":[{"path":"/photos/a.jpg","kind":"image","locations":[
                {"label":"Cairo, Egypt","relation":"near_approximate"}]}]
        });
        let clocks = location_clocks(&reply, "Cairo", &[]);
        assert_eq!(clocks.len(), 1);
        assert!(clocks[0].subtitle.contains("Africa/Cairo"));
        assert!(location_clocks(&reply, "location: Cairo", &[]).is_empty());
        let rows = file_rows(&reply);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].subtitle.contains("approximate"));
        assert!(matches!(&rows[0].target, Target::File(hit) if hit.loc.is_none()));
        let unrelated = serde_json::json!({
            "places":[{"label":"Holiday, Florida","kind":"city","timezone":"America/New_York"}],
            "hits":[]
        });
        assert!(location_clocks(&unrelated, "holiday", &[]).is_empty());
    }
}

#[cfg(test)]
thread_local!{static TEST_PROGRAM:RefCell<Option<PathBuf>>=const{RefCell::new(None)};}

/// Install a fake `snapx` for one test scope; `spawn_search` reads it instead of the real binary.
#[cfg(test)]
pub(super) fn with_test_program<T>(path: PathBuf, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore { fn drop(&mut self) { TEST_PROGRAM.with(|slot| *slot.borrow_mut() = self.0.take()); } }
    let _restore = Restore(TEST_PROGRAM.with(|slot| slot.replace(Some(path))));
    run()
}

#[cfg(test)]
mod session_tests{
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn with_program<T>(path:PathBuf,run:impl FnOnce()->T)->T{
        struct Restore(Option<PathBuf>);impl Drop for Restore{fn drop(&mut self){TEST_PROGRAM.with(|slot|*slot.borrow_mut()=self.0.take());}}
        let _restore=Restore(TEST_PROGRAM.with(|slot|slot.replace(Some(path))));run()
    }
    fn program(directory:&Path)->PathBuf{
        let program=directory.join("fake-snapx");std::fs::write(&program,"#!/bin/sh\nexec cat\n").unwrap();
        std::fs::set_permissions(&program,std::fs::Permissions::from_mode(0o700)).unwrap();program
    }
    #[test]
    fn a_changed_index_restarts_search_with_the_current_path() {
        let directory = tempfile::tempdir().unwrap();
        let settings_path = directory.path().join("settings.json");
        let first_index = directory.path().join("first index");
        let next_index = directory.path().join("next index");
        let save = |index: &Path| {
            let staged = settings_path.with_extension("tmp");
            let contents = serde_json::json!({"roots":["/docs"],"index_directory":index});
            std::fs::write(&staged, contents.to_string()).unwrap();
            std::fs::rename(staged, &settings_path).unwrap();
        };
        let fake = directory.path().join("print-arguments");
        std::fs::write(&fake, "#!/bin/sh\nprintf '%s\\n' \"$@\"\nexec cat\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let arguments = |search: &Search, index: &Path| {
            let args: Vec<_> = (0..5)
                .map(|_| search.lines.recv_timeout(Duration::from_secs(3)).unwrap())
                .collect();
            assert_eq!(args, ["serve", "--index", index.to_str().unwrap(), "--idle", "600"]);
        };
        save(&first_index);
        query_session::with_file(settings_path.clone(), || with_program(fake, || {
            let first = query_session::snapshot();
            let search = spawn_search(&first, None).unwrap();
            assert_eq!(first.index(), first_index);
            assert!(search.compatible(&first));
            arguments(&search, &first_index);
            save(&next_index);
            let next = query_session::snapshot();
            assert_eq!(first.scope_revision(), next.scope_revision());
            assert!(!search.compatible(&next));
            drop(search);
            let restarted = spawn_search(&next, None).unwrap();
            arguments(&restarted, &next_index);
        }));
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn a_face_name_result_replaces_generic_hits_and_retires_pending_meaning() {
        feature_ui_tests::with_ui(|ui, root| {
            ui.entry.set_text("Eva");
            let photo = root.join("photo.jpg");
            let unrelated = root.join("unrelated.pdf");
            let mut child = Command::new("cat")
                .stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            let (sender, replies) = mpsc::channel();
            {
                ui.workers.install_fixture(Search::fixture(child, stdin, replies));
                let mut state = ui.state.borrow_mut();
                state.search = Some(());
                state.search_off = false;
                state.pending = Some(101);
                state.pending_meaning = Some(102);
                state.file_search_scheduled = true;
                let generic = serde_json::json!({"path": unrelated, "kind":"pdf"});
                state.quick_rows.push(file_row(&generic).unwrap());
                state.name_rows.push(file_row(&generic).unwrap());
                state.rebuild();
            }
            sender.send(serde_json::json!({"id":101,"face_count":1,
                "hits":[{"path":photo,"kind":"image"}] }).to_string()).unwrap();
            sender.send(serde_json::json!({"id":102,"meaning":true,
                "hits":[{"path":unrelated,"kind":"pdf"}] }).to_string()).unwrap();
            drain_search(ui);
            let state = ui.state.borrow();
            assert_eq!(state.face_count, Some(1));
            assert!(state.pending.is_none() && state.pending_meaning.is_none());
            assert!(!is_searching(&state));
            assert_eq!(state.rows.len(), 1);
            assert!(matches!(&state.rows[0].target, Target::File(hit) if Path::new(&hit.path) == photo));
        });
    }

    #[test]
    fn restarted_transport_resends_scope_and_uses_the_new_embedding_signature(){
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("settings.json");
        std::fs::write(&path,r#"{"roots":["/docs"],"embedding_endpoint":"http://127.0.0.1:10001"}"#).unwrap();
        query_session::with_file(path.clone(),||with_program(program(directory.path()),||{
            let first=query_session::snapshot();let mut search=spawn_search(&first, None).unwrap();assert!(search.compatible(&first));
            search.request(&first,"first",None,None,false,false,None).unwrap();assert_eq!(search.configuration.scope_revision,Some(first.scope_revision()));
            std::fs::write(&path,r#"{"roots":["/docs"],"embedding_endpoint":"http://127.0.0.1:10002"}"#).unwrap();
            let second=query_session::snapshot();assert_eq!(first.scope_revision(),second.scope_revision());assert!(!search.compatible(&second));
            drop(search);let mut restarted=spawn_search(&second, None).unwrap();assert!(restarted.compatible(&second));assert!(restarted.configuration.scope_revision.is_none());
            restarted.request(&second,"second",None,None,false,false,None).unwrap();assert_eq!(restarted.configuration.scope_revision,Some(second.scope_revision()));
        }));
    }
    #[test]#[ignore="requires a graphical GTK session and private session bus"]
    fn scope_changes_between_debounced_passes_revoke_old_rows_and_never_send_old_scope(){
        assert!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default().contains("/tmp/"),"use isolated desktop runner");gtk::init().unwrap();
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("settings.json");std::fs::write(&path,r#"{"roots":["/expanded"]}"#).unwrap();
        query_session::with_file(path.clone(),||with_program(program(directory.path()),||{
            let launcher=Launcher::new(Vec::new(),None,snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),Default::default(),Default::default(),None);
            let app=gtk::Application::builder().application_id("com.example.SnapxSettingsSessionTest").build();app.register(None::<&gtk::gio::Cancellable>).unwrap();
            let supervisor=Rc::new(index_supervisor::Supervisor::new(snapx_program(),directory.path().join("absent-supervisor.json"),directory.path().join("index"),Stdio::null));
            let ui=build_ui(&app,Rc::new(launcher),WorkerSupervisor::from_index(supervisor.clone()));ui.entry.set_text("contract clause");
            let generation=ui.state.borrow().debounce_generation;
            std::fs::write(&path,r#"{"roots":["/restricted"]}"#).unwrap();
            issue_search(&ui);assert!(ui.state.borrow().search.is_none(),"obsolete delayed search must not start a child");
            assert!(ui.state.borrow().debounce_generation>generation);
            assert_eq!(ui.settings_snapshot.borrow().value()["roots"],serde_json::json!(["/restricted"]));
            issue_search(&ui);let first_id=ui.state.borrow().pending.unwrap();
            let pid=ui.workers.serve_ref().as_ref().unwrap().child.id();
            let last_request_id=ui.workers.serve_ref().as_ref().unwrap().next_id;
            std::fs::write(&path,"{broken").unwrap();issue_meaning(&ui);
            assert!(ui.state.borrow().pending.is_none()&&ui.state.borrow().pending_meaning.is_none());
            assert_eq!(ui.workers.serve_ref().as_ref().unwrap().next_id,last_request_id,"stale meaning pass must not send");
            assert!(ui.settings_snapshot.borrow().scope().roots.is_empty());assert!(ui.state.borrow().file_rows.is_empty());
            issue_search(&ui);let serve=ui.workers.serve_ref();let search=serve.as_ref().unwrap();
            assert_eq!(search.child.id(),pid);assert_eq!(search.configuration.scope_revision,Some(ui.settings_snapshot.borrow().scope_revision()));drop(serve);
            let invalid_id=ui.state.borrow().pending.unwrap();assert_ne!(invalid_id,first_id);
            assert_eq!(ui.state.borrow().response_pass(first_id),None,"prior scope replies must be ignored");
            ui.state.borrow_mut().search_off=true;
            std::fs::write(&path,r#"{"roots":["/restricted"],"embedding_endpoint":"http://127.0.0.1:10002"}"#).unwrap();
            refresh(&ui);assert!(!ui.state.borrow().search_off,"changed endpoint allows retry after an earlier transport failure");issue_search(&ui);assert_ne!(ui.workers.serve_ref().as_ref().unwrap().child.id(),pid,"embedding changes restart the transport");
            ui.workers.close_serve();ui.state.borrow_mut().search.take();ui.window.close();
        }));
    }
}

#[cfg(test)]
mod decision_session_tests {
    use super::*;
    use snapx::settings::SettingsCache;
    use std::os::unix::fs::PermissionsExt;

    fn fixture_program(directory: &Path) -> PathBuf {
        let executable = directory.join("decision-env-fixture");
        std::fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' \"${SNAPX_DECISION_ENABLED-unset}\" \"${SNAPX_DECISION_URL-unset}\" \"${SNAPX_DECISION_MODEL-unset}\" \"${SNAPX_SEARCH_PROFILE-unset}\"\nexec cat\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        executable
    }
    fn with_program<T>(program: PathBuf, run: impl FnOnce() -> T) -> T {
        struct Restore(Option<PathBuf>);
        impl Drop for Restore { fn drop(&mut self) { TEST_PROGRAM.with(|slot| *slot.borrow_mut() = self.0.take()); } }
        let _restore = Restore(TEST_PROGRAM.with(|slot| slot.replace(Some(program))));
        run()
    }
    fn environment(search: &Search) -> Vec<String> {
        (0..4).map(|_| search.lines.recv_timeout(Duration::from_secs(3)).unwrap()).collect()
    }
    fn json_line(search: &Search) -> Value {
        serde_json::from_str(&search.lines.recv_timeout(Duration::from_secs(3)).unwrap()).unwrap()
    }

    #[test]
    fn decision_changes_retire_transport_without_changing_embedding_scope_or_index_options() {
        let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("settings.json");
        let index = directory.path().join("index"); std::fs::create_dir(&index).unwrap();
        let marker = index.join("untouched-vector-fixture"); std::fs::write(&marker, b"existing vectors").unwrap();
        let baseline = serde_json::json!({"roots":[directory.path()],"embedding_source":"local"});
        std::fs::write(&path, baseline.to_string()).unwrap();
        query_session::with_file(path.clone(), || with_program(fixture_program(directory.path()), || {
            let first = query_session::snapshot(); let search = spawn_search(&first, None).unwrap();
            assert_eq!(environment(&search), ["0", "unset", "unset", "balanced"]);
            let first_pid = search.child.id(); let before_embedding = embedding_settings::Embedding::from_settings(first.value()).signature();
            let index_args = snapx::launcher_runtime::folder_settings::args(first.value(), &index).unwrap();
            let mut selected = baseline.clone(); selected["search_profile"] = serde_json::json!("first_hit");
            selected["decision"] = serde_json::json!({"enabled":true,"api":{"base_url":"http://127.0.0.1:10002","model":"fixture-decision","protocol":"systemone_typed"}});
            std::fs::write(&path, selected.to_string()).unwrap(); let next = query_session::snapshot();
            assert_eq!(first.scope_revision(), next.scope_revision());
            assert_eq!(before_embedding, embedding_settings::Embedding::from_settings(next.value()).signature());
            assert_eq!(index_args, snapx::launcher_runtime::folder_settings::args(next.value(), &index).unwrap());
            assert!(!search.compatible(&next)); drop(search);
            let mut replacement = spawn_search(&next, None).unwrap(); assert_ne!(replacement.child.id(), first_pid);
            assert_eq!(environment(&replacement), ["1", "http://127.0.0.1:10002", "fixture-decision", "first_hit"]);
            replacement.request(&next, "fresh words", None, None, false, false, None).unwrap();
            assert_eq!(json_line(&replacement)["op"], "configure"); let words = json_line(&replacement);
            assert_eq!(words["meaning"], false); assert!(words.get("decision_async").and_then(Value::as_bool).is_none());
            replacement.request(&next, "fresh words", None, None, false, true, None).unwrap();
            assert_eq!(json_line(&replacement)["decision_async"], true);
            selected["decision"]["enabled"] = serde_json::json!(false); std::fs::write(&path, selected.to_string()).unwrap();
            let off = query_session::snapshot(); assert!(!replacement.compatible(&off)); drop(replacement);
            let disabled = spawn_search(&off, None).unwrap(); assert_eq!(environment(&disabled), ["0", "unset", "unset", "first_hit"]);
            assert_eq!(std::fs::read(&marker).unwrap(), b"existing vectors");
        }));
    }

    #[test]
    fn unrelated_and_unknown_settings_do_not_restart_decision_transport() {
        let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("settings.json");
        let initial = serde_json::json!({"roots":[directory.path()],"decision":{"enabled":false}});
        std::fs::write(&path, initial.to_string()).unwrap(); let mut cache = SettingsCache::new(&path); let first = cache.snapshot();
        let mut changed = initial; changed["launcher_appearance"] = serde_json::json!("light"); changed["decision"]["future_ui_preference"] = serde_json::json!(3);
        std::fs::write(&path, changed.to_string()).unwrap(); let next = cache.snapshot();
        assert_ne!(first.revision(), next.revision()); assert_eq!(first.scope_revision(), next.scope_revision());
        assert_eq!(source_signature(&first), source_signature(&next));
        assert_ne!(DecisionSettings::from_settings(first.value()).unwrap().signature(), {
            let mut selected = DecisionSettings::from_settings(next.value()).unwrap(); selected.search_profile = snapx::launcher_runtime::decision_settings::SearchProfile::FirstHit; selected.signature()
        });
    }
}
