//! Applied file filters are immutable query inputs; the editor keeps its separate draft.
use super::*;
use snapx::search_filters::{DateRange, FilterSpec, SizeRange};
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub(super) struct Draft {
    pub folders: String,
    pub from: String,
    pub before: String,
    pub min: String,
    pub max: String,
    pub timezone: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Applied {
    pub spec: Option<FilterSpec>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct FileQuery {
    pub spec: Option<FilterSpec>,
    pub extensions: Option<std::collections::HashSet<String>>,
    pub metadata: bool,
}

pub(super) fn applicable(filter: Filter) -> bool {
    !matches!(filter, Filter::Folders | Filter::Apps | Filter::Clipboard | Filter::History)
}

/// Removable query fragments are derived from the host reply for this query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TypedFilter {
    query: String,
    label: String,
    detail: String,
    without: String,
}

pub(super) fn typed_filters(query: &str, trace: &Value) -> Vec<TypedFilter> {
    let plan = &trace["natural_query"];
    let Some(items) = plan["evidence"].as_array() else { return Vec::new() };
    let mut filters = Vec::new();
    for item in items {
        let Some(field) = item["field"].as_str() else { continue };
        if trace["manual_overrides"][field] == true { continue; }
        let unresolved = plan["unresolved"].as_array().and_then(|items| items.iter()
            .find(|issue| issue["field"] == field && issue["span"] == item["span"]));
        if unresolved.is_some_and(|issue| issue["requires_clarification"] == false) { continue; }
        let span: Option<snapx::query_target::SourceSpan> = serde_json::from_value(item["span"].clone()).ok();
        let Some(span) = span else { continue };
        let Some(label) = query.get(span.start..span.end).map(str::trim) else { continue };
        let mut spans = if field == "type" {
            serde_json::from_value(plan["target"]["removal_spans"].clone()).unwrap_or_default()
        } else { Vec::new() };
        if spans.is_empty() { spans.push(span); }
        spans.sort_by_key(|s| s.start);
        let mut remaining = query.to_owned();
        for span in spans.iter().rev() {
            if remaining.get(span.start..span.end).is_some() { remaining.replace_range(span.start..span.end, ""); }
        }
        if !label.is_empty() && remaining != query {
            let reason = unresolved.and_then(|issue| issue["reason"].as_str());
            let detail = reason.map_or_else(|| label.to_owned(), |why| format!("{label} ({why})"));
            let label = reason.map_or_else(|| label.to_owned(), |_| format!("⚠ {label}"));
            filters.push(TypedFilter { query: query.into(), label, detail, without: remaining.trim().into() });
        }
    }
    filters
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AppliedFilter {
    Typed(TypedFilter),
    Extension(String),
    Folder(String),
    Modified(DateRange),
    Size(SizeRange),
}

impl AppliedFilter {
    fn current(filter: Filter, applied: &Applied, extensions: &HashSet<String>) -> Vec<Self> {
        if !applicable(filter) || applied.error.is_some() {
            return Vec::new();
        }
        let mut extensions: Vec<_> = extensions.iter().cloned().collect();
        extensions.sort_unstable();
        let mut filters: Vec<_> = extensions.into_iter().map(Self::Extension).collect();
        if let Some(spec) = &applied.spec {
            filters.extend(spec.folders.iter().flatten().cloned().map(Self::Folder));
            if let Some(range) = &spec.modified {
                if range.from.is_some() || range.before.is_some() {
                    filters.push(Self::Modified(range.clone()));
                }
            }
            if let Some(range) = &spec.size {
                if range.min_bytes.is_some() || range.max_bytes.is_some() {
                    filters.push(Self::Size(range.clone()));
                }
            }
        }
        filters
    }

    fn text(&self) -> (String, String) {
        let remove = crate::localization::text("Remove filter");
        let modified = crate::localization::text("Modified");
        let size = crate::localization::text("Size");
        let range = |name, from: Option<String>, from_op, to: Option<String>, to_op| {
            let bounds = match (from, to) {
                (Some(from), Some(to)) => format!("{from_op} {from} · {to_op} {to}"),
                (Some(from), None) => format!("{from_op} {from}"),
                (None, Some(to)) => format!("{to_op} {to}"),
                (None, None) => return String::new(),
            };
            if localization::rtl() {
                format!("{name} \u{2066}{bounds}\u{2069}")
            } else {
                format!("{name} {bounds}")
            }
        };
        let (label, detail) = match self {
            Self::Typed(filter) => (filter.label.clone(), filter.detail.clone()),
            Self::Extension(extension) => (format!(".{extension}"), format!(".{extension}")),
            Self::Folder(folder) => {
                let label = Path::new(folder)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.clone());
                (label, folder.clone())
            }
            Self::Modified(date) => {
                // Display the applied instants with their offset, regardless of the
                // display timezone or any unapplied change in the editor.
                let stamp = |value: &String| value.replace(['T', 't'], " ");
                let exact = range(
                    modified,
                    date.from.as_ref().map(stamp),
                    "≥",
                    date.before.as_ref().map(stamp),
                    "<",
                );
                (exact.clone(), exact)
            }
            Self::Size(bytes) => (
                range(
                    size,
                    bytes.min_bytes.map(rough_size),
                    "≥",
                    bytes.max_bytes.map(rough_size),
                    "≤",
                ),
                range(
                    size,
                    bytes.min_bytes.map(|n| format!("{n} B")),
                    "≥",
                    bytes.max_bytes.map(|n| format!("{n} B")),
                    "≤",
                ),
            ),
        };
        (label, format!("{remove} — {detail}"))
    }

    fn remove(
        &self,
        applied: &mut Applied,
        draft: &mut Draft,
        extensions: &mut HashSet<String>,
    ) -> bool {
        if applied.error.is_some() {
            return false;
        }
        let changed = match (self, applied.spec.as_mut()) {
            (Self::Extension(extension), _) => extensions.remove(extension),
            (Self::Folder(folder), Some(spec)) => {
                let Some(folders) = spec.folders.as_mut() else {
                    return false;
                };
                if !folders.contains(folder) {
                    return false;
                }
                folders.retain(|path| path != folder);
                if folders.is_empty() {
                    spec.folders = None;
                }
                // Draft paths may still contain aliases or spellings that validation normalized.
                let retained: Vec<_> = draft
                    .folders
                    .lines()
                    .filter(|line| {
                        let path = FilterSpec {
                            folders: Some(vec![line.trim().to_owned()]),
                            ..Default::default()
                        };
                        !path
                            .validate()
                            .ok()
                            .and_then(|value| value.folders)
                            .is_some_and(|paths| paths.contains(folder))
                    })
                    .collect();
                draft.folders = retained.join("\n");
                true
            }
            (Self::Modified(range), Some(spec)) if spec.modified.as_ref() == Some(range) => {
                spec.modified = None;
                draft.from.clear();
                draft.before.clear();
                true
            }
            (Self::Size(range), Some(spec)) if spec.size.as_ref() == Some(range) => {
                spec.size = None;
                draft.min.clear();
                draft.max.clear();
                true
            }
            _ => false,
        };
        // A metadata browse with extension constraints stays a browse. A search
        // with all constraints removed falls back to the normal tab behavior.
        if changed
            && extensions.is_empty()
            && applied
                .spec
                .as_ref()
                .is_some_and(|spec| !spec.has_constraints())
        {
            applied.spec = None;
        }
        changed
    }
}

pub(super) struct ActiveFilters {
    strip: gtk::ScrolledWindow,
    row: gtk::Box,
    displayed: RefCell<Vec<AppliedFilter>>,
    language: Cell<usize>,
}

impl ActiveFilters {
    pub(super) fn new() -> Self {
        let strip = gtk::ScrolledWindow::new();
        strip.set_widget_name("active-file-filters");
        strip.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
        strip.set_overlay_scrolling(false);
        strip.set_propagate_natural_height(true);
        strip.set_hexpand(true);
        strip.set_margin_top(6);
        strip.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        strip.set_child(Some(&row));
        Self {
            strip,
            row,
            displayed: RefCell::new(Vec::new()),
            language: Cell::new(localization::current()),
        }
    }

    pub(super) fn widget(&self) -> &gtk::ScrolledWindow {
        &self.strip
    }

    fn sync(&self, ui: &Rc<Ui>) {
        let filters = {
            let state = ui.state.borrow();
            let mut filters = AppliedFilter::current(
                state.filter,
                &ui.file_filters.borrow(),
                &state.document_extensions,
            );
            filters.extend(state.typed_filters.iter().cloned().map(AppliedFilter::Typed));
            filters
        };
        let language_changed = self.language.replace(localization::current()) != localization::current();
        if !language_changed && *self.displayed.borrow() == filters {
            return;
        }
        while let Some(child) = self.row.first_child() {
            self.row.remove(&child);
        }
        for filter in &filters {
            let (text, description) = filter.text();
            let button = gtk::Button::new();
            button.add_css_class("active-file-filter");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            let label = gtk::Label::new(Some(&text));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let max_chars = if matches!(filter, AppliedFilter::Modified(_)) {
                68
            } else {
                30
            };
            label.set_max_width_chars(max_chars);
            content.append(&label);
            let close = gtk::Image::from_icon_name("window-close-symbolic");
            close.set_pixel_size(12);
            content.append(&close);
            content.append(&shortcuts::keycaps(shortcuts::FOCUSED));
            button.set_child(Some(&content));
            shortcuts::describe_focused(&button, &description);
            let weak = Rc::downgrade(ui);
            let filter = filter.clone();
            button.connect_clicked(move |_| {
                let Some(ui) = weak.upgrade() else { return };
                if let AppliedFilter::Typed(typed) = &filter {
                    if ui.entry.text().trim() == typed.query {
                        ui.entry.set_text(&typed.without);
                        ui.entry.set_position(-1);
                        ui.entry.grab_focus();
                    }
                    return;
                }
                let changed = {
                    let mut state = ui.state.borrow_mut();
                    applicable(state.filter)
                        && filter.remove(
                            &mut ui.file_filters.borrow_mut(),
                            &mut ui.file_filter_draft.borrow_mut(),
                            &mut state.document_extensions,
                        )
                };
                if changed {
                    ui.history_counted.set(false);
                    refresh(&ui);
                    ui.entry.grab_focus();
                }
            });
            self.row.append(&button);
        }
        self.strip.set_visible(!filters.is_empty());
        self.displayed.replace(filters);
    }
}

impl Draft {
    pub fn parse(&self) -> Result<Option<FilterSpec>, String> {
        let mut folders: Vec<String> = self
            .folders
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        folders.sort();
        folders.dedup();
        let timezone = if self.timezone.trim().is_empty() {
            snapx::search_filters::default_timezone()
        } else {
            self.timezone.trim().to_string()
        };
        let date = |text: &str| {
            if text.trim().is_empty() {
                Ok(None)
            } else {
                snapx::search_filters::normalize_datetime(text.trim(), &timezone).map(Some)
            }
        };
        let bytes = |text: &str| {
            if text.trim().is_empty() {
                Ok(None)
            } else {
                snapx::search_filters::parse_bytes(text.trim()).map(Some)
            }
        };
        let modified = DateRange {
            from: date(&self.from)?,
            before: date(&self.before)?,
        };
        let size = SizeRange {
            min_bytes: bytes(&self.min)?,
            max_bytes: bytes(&self.max)?,
        };
        let mut spec = FilterSpec {
            version: 1,
            folders: (!folders.is_empty()).then_some(folders),
            modified: (modified.from.is_some() || modified.before.is_some()).then_some(modified),
            size: (size.min_bytes.is_some() || size.max_bytes.is_some()).then_some(size),
        };
        let validated = spec.validate()?;
        spec.folders = validated.folders.map(|mut folders| {
            folders.sort();
            folders.dedup();
            folders
        });
        Ok(spec.has_constraints().then_some(spec))
    }

    fn from_spec(spec: &FilterSpec) -> Self {
        Self {
            folders: spec
                .folders
                .as_ref()
                .map(|v| v.join("\n"))
                .unwrap_or_default(),
            from: spec
                .modified
                .as_ref()
                .and_then(|v| v.from.clone())
                .unwrap_or_default(),
            before: spec
                .modified
                .as_ref()
                .and_then(|v| v.before.clone())
                .unwrap_or_default(),
            min: spec
                .size
                .as_ref()
                .and_then(|v| v.min_bytes)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            max: spec
                .size
                .as_ref()
                .and_then(|v| v.max_bytes)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            timezone: "UTC".into(),
        }
    }
}

impl Applied {
    #[cfg(test)]
    pub fn query(
        &self,
        filter: Filter,
        text: &str,
        has_image: bool,
    ) -> Result<Option<FileQuery>, String> {
        if !applicable(filter) {
            return Ok(None);
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.query_with_extensions(filter, text, has_image, &Default::default())
    }

    pub fn query_with_extensions(
        &self,
        filter: Filter,
        text: &str,
        has_image: bool,
        extensions: &std::collections::HashSet<String>,
    ) -> Result<Option<FileQuery>, String> {
        if !applicable(filter) {
            return Ok(None);
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(
            (self.spec.is_some() || !extensions.is_empty()).then(|| FileQuery {
                spec: self.spec.clone(),
                extensions: (!extensions.is_empty()).then(|| extensions.clone()),
                metadata: self.spec.is_some() && text.trim().is_empty() && !has_image,
            }),
        )
    }

    #[cfg(test)]
    pub fn context(&self, filter: Filter, text: &str, has_image: bool) -> Option<Value> {
        self.context_with_extensions(filter, text, has_image, &Default::default())
    }
    pub fn context_with_extensions(
        &self,
        filter: Filter,
        text: &str,
        has_image: bool,
        extensions: &std::collections::HashSet<String>,
    ) -> Option<Value> {
        let query = self
            .query_with_extensions(filter, text, has_image, extensions)
            .ok()
            .flatten()?;
        let mut context = serde_json::json!({"version":if query.extensions.is_some(){2}else{1},"mode":if query.metadata{"metadata"}else{"search"}});
        if let Some(spec) = query.spec {
            context["filters"] = serde_json::to_value(spec).ok()?;
        }
        if let Some(extensions) = query.extensions {
            let mut extensions: Vec<_> = extensions.into_iter().collect();
            extensions.sort();
            context["extensions"] = serde_json::json!(extensions);
        }
        Some(context)
    }

    pub fn restore_context(
        context: Option<&Value>,
    ) -> Result<(Self, std::collections::HashSet<String>), String> {
        let Some(context) = context else {
            return Ok((Self::default(), Default::default()));
        };
        let object = context
            .as_object()
            .ok_or("Saved file search context is invalid.")?;
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "version" | "mode" | "filters" | "extensions"))
        {
            return Err("This saved search uses unsupported filter context fields.".into());
        }
        let version = context.get("version").and_then(Value::as_u64);
        if !matches!(version, Some(1 | 2)) {
            return Err("This saved search uses an unsupported filter context version.".into());
        }
        if !matches!(
            context.get("mode").and_then(Value::as_str),
            Some("search" | "metadata")
        ) {
            return Err("This saved search uses an unsupported search mode.".into());
        }
        let spec = context
            .get("filters")
            .map(|value| {
                serde_json::from_value::<FilterSpec>(value.clone())
                    .map_err(|error| format!("Saved search filters are invalid: {error}"))
            })
            .transpose()?;
        if let Some(spec) = &spec {
            spec.validate()?;
        }
        let mut extensions = std::collections::HashSet::new();
        if let Some(value) = context.get("extensions") {
            if version != Some(2) {
                return Err(
                    "This saved search uses unsupported version1 extension filters.".into(),
                );
            }
            let values = value
                .as_array()
                .ok_or("Saved search extensions are invalid.")?;
            if values.is_empty() {
                return Err("Saved search extensions cannot be an empty list.".into());
            }
            for value in values {
                let extension = value
                    .as_str()
                    .ok_or("Saved search extensions are invalid.")?;
                if extension.is_empty()
                    || extension.len() > 128
                    || extension.trim() != extension
                    || extension.contains(['/', '\\', '.', '\0'])
                {
                    return Err("Saved search extensions are invalid.".into());
                }
                extensions.insert(extension.to_lowercase());
            }
        }
        if spec.is_none() && extensions.is_empty() {
            return Err("Saved search filters are missing.".into());
        }
        Ok((Self { spec, error: None }, extensions))
    }

    fn restore_for_query(
        context: Option<&Value>,
        query: &str,
    ) -> Result<(Self, std::collections::HashSet<String>), String> {
        let (mut applied, extensions) = Self::restore_context(context)?;
        match context
            .and_then(|context| context.get("mode"))
            .and_then(Value::as_str)
        {
            Some("metadata") => {
                if !query.trim().is_empty() {
                    return Err("Saved metadata browsing requires an empty query.".into());
                }
                // An explicit metadata run with only extensions must not reopen as recent items.
                if applied.spec.is_none() {
                    applied.spec = Some(FilterSpec::default());
                }
            }
            Some("search") if query.trim().is_empty() && applied.spec.is_some() => {
                return Err("Saved file search mode does not match its empty query.".into());
            }
            _ => {}
        }
        Ok((applied, extensions))
    }
    #[cfg(test)]
    pub fn restore(context: Option<&Value>) -> Result<Self, String> {
        Self::restore_context(context).map(|(applied, _)| applied)
    }
}

pub(super) fn query(
    ui: &Rc<Ui>,
    filter: Filter,
    text: &str,
    has_image: bool,
) -> Result<Option<FileQuery>, String> {
    ui.file_filters.borrow().query_with_extensions(
        filter,
        text,
        has_image,
        &ui.state.borrow().document_extensions,
    )
}
pub(super) fn context(ui: &Rc<Ui>, filter: Filter, text: &str, has_image: bool) -> Option<Value> {
    ui.file_filters.borrow().context_with_extensions(
        filter,
        text,
        has_image,
        &ui.state.borrow().document_extensions,
    )
}

pub(super) fn sync(ui: &Rc<Ui>) {
    ui.active_file_filters.sync(ui);
    let applied = ui.file_filters.borrow();
    let exists = applied.spec.is_some() || applied.error.is_some();
    let active = exists && applicable(ui.state.borrow().filter);
    let extensions = ui.state.borrow().document_extensions.clone();
    ui.extension_sync.set(true);
    for (extension, check) in ui.document_checks.borrow().iter() {
        check.set_active(extensions.contains(extension));
    }
    ui.extension_sync.set(false);
    let active = (active || !extensions.is_empty()) && applicable(ui.state.borrow().filter);
    ui.document_menu.set_visible(true);
    ui.document_menu
        .set_sensitive(applicable(ui.state.borrow().filter));
    ui.document_menu
        .set_tooltip_text(Some(crate::localization::text(if !applicable(ui.state.borrow().filter) {
            "File filters are saved but inactive in Apps, Clipboard and History"
        } else if active {
            "File filters are active; All searches indexed files"
        } else {
            "Filter indexed files by extension, folder, modification date and size"
        })));
    if active {
        ui.document_menu.add_css_class("suggested-action");
    } else {
        ui.document_menu.remove_css_class("suggested-action");
    }
    let mut selected: Vec<_> = extensions.iter().map(|value| format!(".{value}")).collect();
    selected.sort();
    ui.document_menu_label.set_tooltip_text(
        (!selected.is_empty())
            .then(|| selected.join(", "))
            .as_deref(),
    );
    ui.document_menu_label.set_text(&if selected.is_empty() {
        crate::localization::text("All indexed extensions").into()
    } else if selected.len() == 1 {
        crate::localization::text("1 file type selected").into()
    } else {
        crate::localization::format!("{} file types selected", selected.len())
    });
}

pub(super) fn reopen(ui: &Rc<Ui>, query: &str, mode: &str, id: Option<&str>) {
    let entry = ui
        .history
        .borrow()
        .entries
        .iter()
        .find(|entry| match id {
            Some(id) => entry.id.as_deref() == Some(id),
            None => entry.query == query && entry.mode == mode && entry.context.is_none(),
        })
        .cloned();
    let restored = if id.is_some() && entry.is_none() {
        Err("This saved search is no longer available; its filters cannot be restored.".into())
    } else {
        Applied::restore_for_query(
            entry.as_ref().and_then(|entry| entry.context.as_ref()),
            query,
        )
    };
    let invalid_mode = entry.as_ref().is_some_and(|entry| entry.context.is_some())
        && Filter::from_mode(mode).is_none_or(|filter| !applicable(filter));
    let restored = if invalid_mode {
        Err("This saved file search has an unsupported filter mode.".into())
    } else {
        restored
    };
    let (applied, extensions) = match restored {
        Ok(restored) => restored,
        Err(error) => (
            Applied {
                spec: None,
                error: Some(error),
            },
            Default::default(),
        ),
    };
    ui.state.borrow_mut().document_extensions = extensions;
    *ui.file_filter_draft.borrow_mut() = applied
        .spec
        .as_ref()
        .map(Draft::from_spec)
        .unwrap_or_default();
    *ui.file_filters.borrow_mut() = applied;
    let filter = if invalid_mode {
        Filter::All
    } else {
        Filter::from_mode(mode).unwrap_or(Filter::All)
    };
    apply_filter(ui, filter);
    ui.entry.set_text(query);
    // set_text may be a no-op when reopening the same text in the same chip.
    refresh(ui);
    ui.entry.set_position(-1);
    ui.entry.grab_focus();
}

fn section(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text(text)));
    label.set_xalign(0.0);
    label.add_css_class("filter-section");
    label
}

pub(super) fn fit_sheet(
    ui: &Rc<Ui>,
    popover: &gtk::Popover,
    scroll: &gtk::ScrolledWindow,
    footer: &gtk::Box,
    title: &gtk::Label,
    status: &gtk::Label,
) {
    let weak = Rc::downgrade(ui);
    let scroll = scroll.downgrade();
    let footer = footer.downgrade();
    let title = title.downgrade();
    let fit: Rc<dyn Fn()> = Rc::new(move || {
        let (Some(ui), Some(scroll), Some(footer), Some(title)) = (
            weak.upgrade(),
            scroll.upgrade(),
            footer.upgrade(),
            title.upgrade(),
        ) else {
            return;
        };
        let display = gtk::prelude::WidgetExt::display(&ui.window);
        let monitor = ui
            .window
            .surface()
            .and_then(|surface| display.monitor_at_surface(&surface))
            .or_else(|| {
                display
                    .monitors()
                    .item(0)
                    .and_then(|item| item.downcast::<gtk::gdk::Monitor>().ok())
            });
        let (width, height) = monitor
            .map(|monitor| {
                let area = monitor.geometry();
                (area.width(), area.height())
            })
            .unwrap_or((800, 600));
        // Monitor geometry is already in logical pixels, including at HiDPI scales.
        let width = (width - 40).clamp(1, 400);
        if scroll.min_content_width() != width || scroll.max_content_width() != width {
            scroll.set_min_content_width(-1);
            scroll.set_max_content_width(width);
            scroll.set_min_content_width(width);
        }
        let fixed = footer.measure(gtk::Orientation::Vertical, width).1
            + title.measure(gtk::Orientation::Vertical, width).1
            + 110;
        scroll.set_max_content_height((height - fixed).clamp(1, 360));
    });
    fit();
    {
        let fit = fit.clone();
        popover.connect_visible_notify(move |popover| {
            if popover.is_visible() {
                fit();
            }
        });
    }
    status.connect_visible_notify(move |_| fit());
}

pub(super) fn append_editor(
    ui: &Rc<Ui>,
    parent: &gtk::Box,
    footer: &gtk::Box,
    popover: &gtk::Popover,
    keys: &shortcuts::Controls,
) -> gtk::Label {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let draft = ui.file_filter_draft.borrow().clone();
    let folders = gtk::TextView::new();
    folders.set_widget_name("filter-folders");
    folders.set_monospace(true);
    folders.set_wrap_mode(gtk::WrapMode::WordChar);
    folders.buffer().set_text(&draft.folders);
    let mut fields = Vec::new();
    for (name, value, placeholder) in [
        ("filter-from", draft.from, "From date"),
        ("filter-before", draft.before, "Before date"),
        ("filter-min-size", draft.min, "10MiB"),
        ("filter-max-size", draft.max, "50MB"),
        ("filter-timezone", draft.timezone, "Africa/Cairo"),
    ] {
        let entry = gtk::Entry::new();
        entry.set_widget_name(name);
        entry.set_hexpand(true);
        entry.set_width_chars(1);
        entry.set_max_width_chars(16);
        entry.set_text(&value);
        entry.set_placeholder_text(Some(crate::localization::text(placeholder)));
        fields.push(entry);
    }
    content.append(&section("Modified"));
    let presets = shortcuts::action_flow();
    presets.add_css_class("filter-presets");
    use gtk::gdk::Key;
    use filter_dates::QuickRange;
    for (range, key) in [
        (QuickRange::Day, Key::_1),
        (QuickRange::Week, Key::_2),
        (QuickRange::Month, Key::_3),
    ] {
        let binding = shortcuts::Binding::alt(key);
        let button = keys.button(binding, crate::localization::text(range.label()));
        shortcuts::tooltip(&button, crate::localization::text("Fill this rolling range, then Apply filters"), binding);
        let from = fields[0].downgrade();
        let before = fields[1].downgrade();
        button.connect_clicked(move |_| {
            let bounds = range.bounds_at(chrono::Utc::now());
            if let (Some(from), Some(before)) = (from.upgrade(), before.upgrade()) {
                from.set_text(bounds.from.as_deref().unwrap_or(""));
                before.set_text(bounds.before.as_deref().unwrap_or(""));
                from.set_position(0);
                before.set_position(0);
            }
        });
        presets.insert(&button, -1);
    }
    let anytime = keys.button(shortcuts::Binding::alt(Key::_0), crate::localization::text("Any time"));
    {
        let from = fields[0].downgrade();
        let before = fields[1].downgrade();
        anytime.connect_clicked(move |_| {
            if let (Some(from), Some(before)) = (from.upgrade(), before.upgrade()) {
                from.set_text("");
                before.set_text("");
            }
        });
    }
    presets.insert(&anytime, -1);
    content.append(&presets);
    let dates = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    dates.set_homogeneous(true);
    for (index, label, tooltip) in [
        (0, "From (inclusive)", "Choose start date"),
        (1, "Before (exclusive)", "Choose end date"),
    ] {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let caption = section(label);
        caption.add_css_class("filter-caption");
        column.append(&caption);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        fields[index].set_tooltip_text(Some(
            crate::localization::text("Enter YYYY-MM-DD, or an exact RFC3339 timestamp with an offset"),
        ));
        row.append(&fields[index]);
        row.append(&filter_calendar::button(
            &fields[index],
            &fields[4],
            crate::localization::text(tooltip),
        ));
        column.append(&row);
        dates.append(&column);
    }
    content.append(&dates);
    let sizes = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    sizes.set_homogeneous(true);
    for (index, label) in [(2, "Min size"), (3, "Max size")] {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let caption = section(label);
        caption.add_css_class("filter-caption");
        column.append(&caption);
        fields[index].set_tooltip_text(Some(
            crate::localization::text("Inclusive size in bytes, MB (decimal), or MiB (binary)"),
        ));
        column.append(&fields[index]);
        sizes.append(&column);
    }
    content.append(&sizes);
    let folder_section = gtk::Expander::new(Some(crate::localization::text("Folders")));
    folder_section.set_expanded(!draft.folders.is_empty());
    let folder_content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let folder_hint = gtk::Label::new(Some(crate::localization::text("One path per line; includes subfolders")));
    folder_hint.set_xalign(0.0);
    folder_hint.set_wrap(true);
    folder_hint.set_max_width_chars(40);
    folder_hint.add_css_class("dim-label");
    folder_content.append(&folder_hint);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_min_content_height(56);
    scroll.set_max_content_height(72);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&folders));
    folder_content.append(&scroll);
    folder_section.set_child(Some(&folder_content));
    content.append(&folder_section);
    let advanced = gtk::Expander::new(Some(crate::localization::text("Advanced")));
    advanced.set_expanded(!fields[4].text().is_empty());
    let advanced_content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    advanced_content.append(&section("Timezone"));
    advanced_content.append(&fields[4]);
    let hint=gtk::Label::new(Some(crate::localization::text("Calendar dates use this timezone. Exact timestamps keep their offset. Values come from indexed file metadata.")));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    hint.set_max_width_chars(40);
    hint.add_css_class("dim-label");
    advanced_content.append(&hint);
    advanced.set_child(Some(&advanced_content));
    content.append(&advanced);
    let restoring = Rc::new(Cell::new(false));
    let weak_fields: Vec<_> = fields.iter().map(|field| field.downgrade()).collect();
    let weak_buffer = folders.buffer().downgrade();
    let save_draft: Rc<dyn Fn()> = {
        let weak = Rc::downgrade(ui);
        let fields = weak_fields.clone();
        let buffer = weak_buffer.clone();
        let restoring = restoring.clone();
        Rc::new(move || {
            if restoring.get() {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            let Some(buffer) = buffer.upgrade() else {
                return;
            };
            let Some(fields) = fields
                .iter()
                .map(|field| field.upgrade())
                .collect::<Option<Vec<_>>>()
            else {
                return;
            };
            *ui.file_filter_draft.borrow_mut() = Draft {
                folders: buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string(),
                from: fields[0].text().to_string(),
                before: fields[1].text().to_string(),
                min: fields[2].text().to_string(),
                max: fields[3].text().to_string(),
                timezone: fields[4].text().to_string(),
            };
        })
    };
    for field in &fields {
        let save = save_draft.clone();
        field.connect_changed(move |_| save());
    }
    {
        let save = save_draft.clone();
        folders.buffer().connect_changed(move |_| save());
    }
    {
        let weak = Rc::downgrade(ui);
        let fields = weak_fields;
        let buffer = weak_buffer;
        popover.connect_visible_notify(move |popover| {
            if !popover.is_visible() {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            let Some(buffer) = buffer.upgrade() else {
                return;
            };
            let Some(fields) = fields
                .iter()
                .map(|field| field.upgrade())
                .collect::<Option<Vec<_>>>()
            else {
                return;
            };
            let draft = ui.file_filter_draft.borrow().clone();
            restoring.set(true);
            buffer.set_text(&draft.folders);
            for (entry, value) in fields.iter().zip([
                &draft.from,
                &draft.before,
                &draft.min,
                &draft.max,
                &draft.timezone,
            ]) {
                entry.set_text(value);
            }
            restoring.set(false);
        });
    }
    let status = gtk::Label::new(ui.file_filters.borrow().error.as_deref());
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    status.set_max_width_chars(40);
    status.set_lines(3);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.add_css_class("error");
    status.set_visible(ui.file_filters.borrow().error.is_some());
    footer.append(&status);
    {
        let weak = Rc::downgrade(ui);
        let status = status.clone();
        popover.connect_visible_notify(move |popover| {
            if popover.is_visible() {
                if let Some(ui) = weak.upgrade() {
                    let error = ui.file_filters.borrow().error.clone().unwrap_or_default();
                    status.set_text(&error);
                    status.set_tooltip_text(Some(&error));
                    status.set_visible(!error.is_empty());
                }
            }
        });
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let apply = keys.button(shortcuts::APPLY_FILTERS, crate::localization::text("Apply filters"));
    let clear = keys.button(shortcuts::Binding::alt(Key::r), crate::localization::text("Clear filters"));
    apply.add_css_class("suggested-action");
    buttons.append(&clear);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    buttons.append(&spacer);
    buttons.append(&apply);
    footer.append(&buttons);
    parent.append(&content);
    let weak = Rc::downgrade(ui);
    let window = popover.downgrade();
    let error = status.clone();
    apply.connect_clicked(move |_| {
        let Some(ui) = weak.upgrade() else { return };
        let buffer = folders.buffer();
        let draft = Draft {
            folders: buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string(),
            from: fields[0].text().to_string(),
            before: fields[1].text().to_string(),
            min: fields[2].text().to_string(),
            max: fields[3].text().to_string(),
            timezone: fields[4].text().to_string(),
        };
        let parsed = draft.parse();
        *ui.file_filter_draft.borrow_mut() = draft;
        match parsed {
            Ok(spec) => {
                error.set_text("");
                error.set_visible(false);
                *ui.file_filters.borrow_mut() = Applied { spec, error: None };
                refresh(&ui);
                if let Some(window) = window.upgrade() {
                    window.popdown();
                }
            }
            Err(message) => {
                error.set_text(&message);
                error.set_tooltip_text(Some(&message));
                error.set_visible(true);
                *ui.file_filters.borrow_mut() = Applied {
                    spec: None,
                    error: Some(message),
                };
                refresh(&ui);
            }
        }
    });
    let weak = Rc::downgrade(ui);
    let window = popover.downgrade();
    clear.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            *ui.file_filter_draft.borrow_mut() = Draft::default();
            *ui.file_filters.borrow_mut() = Applied::default();
            ui.state.borrow_mut().document_extensions.clear();
            for (_, check) in ui.document_checks.borrow().iter() {
                check.set_active(false);
            }
            refresh(&ui);
        }
        if let Some(window) = window.upgrade() {
            window.popdown();
        }
    });
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn active_date_bound_labels_keep_time_precision_and_offset() {
        let (label, tooltip) = AppliedFilter::Modified(DateRange {
            from: Some("2026-03-22T12:48:29.123+02:00".into()),
            before: Some("2026-03-22T12:50:01.456+02:00".into()),
        }).text();
        assert!(label.contains("≥ 2026-03-22 12:48:29.123+02:00"));
        assert!(label.contains("< 2026-03-22 12:50:01.456+02:00"));
        assert!(tooltip.ends_with(&label));
    }

    #[test]
    fn removing_a_filter_preserves_other_constraints_and_extension_browsing() {
        let directory = tempfile::tempdir().unwrap();
        let work = directory.path().join("Work%_ العربية");
        let personal = directory.path().join("Personal");
        let draft_folder = directory.path().join("Draft folder");
        let mut draft = Draft {
            folders: format!("{}\n{}", work.join(".").display(), personal.display()),
            from: "2026-01-01".into(),
            before: "2026-02-01".into(),
            min: "10MiB".into(),
            max: "50MB".into(),
            timezone: "Africa/Cairo".into(),
        };
        let mut applied = Applied {
            spec: draft.parse().unwrap(),
            error: None,
        };
        draft.folders.push('\n');
        draft.folders.push_str(draft_folder.to_str().unwrap());
        let mut extensions = HashSet::from(["png".into(), "pdf".into()]);
        let chips = AppliedFilter::current(Filter::All, &applied, &extensions);
        assert_eq!(chips.len(), 6);
        assert_eq!(
            chips[..2],
            [
                AppliedFilter::Extension("pdf".into()),
                AppliedFilter::Extension("png".into())
            ]
        );
        assert!(AppliedFilter::current(Filter::Apps, &applied, &extensions).is_empty());

        let folder = AppliedFilter::Folder(work.to_str().unwrap().into());
        assert!(folder.remove(&mut applied, &mut draft, &mut extensions));
        assert_eq!(
            applied.spec.as_ref().unwrap().folders.as_ref().unwrap(),
            &[personal.to_str().unwrap()]
        );
        assert_eq!(
            draft.folders,
            format!("{}\n{}", personal.display(), draft_folder.display())
        );
        assert_eq!(draft.min, "10MiB");
        assert_eq!(draft.before, "2026-02-01");
        assert_eq!(draft.timezone, "Africa/Cairo");

        let old_date = chips[4].clone();
        applied
            .spec
            .as_mut()
            .unwrap()
            .modified
            .as_mut()
            .unwrap()
            .before = None;
        assert!(!old_date.remove(&mut applied, &mut draft, &mut extensions));
        for chip in AppliedFilter::current(Filter::All, &applied, &extensions)
            .into_iter()
            .skip(2)
        {
            assert!(chip.remove(&mut applied, &mut draft, &mut extensions));
        }
        assert!(
            applied
                .query_with_extensions(Filter::All, "", false, &extensions)
                .unwrap()
                .unwrap()
                .metadata
        );
        for chip in &chips[..2] {
            assert!(chip.remove(&mut applied, &mut draft, &mut extensions));
        }
        assert!(applied
            .query_with_extensions(Filter::All, "", false, &extensions)
            .unwrap()
            .is_none());
        assert_eq!(draft.folders, draft_folder.to_str().unwrap());
        assert_eq!(draft.timezone, "Africa/Cairo");
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn active_filter_strip_removes_only_the_clicked_filter() {
        super::super::feature_ui_tests::with_ui(|ui, _| {
            assert!(!ui.active_file_filters.widget().get_visible());
            ui.entry.set_text("quarterly report");
            *ui.file_filter_draft.borrow_mut() = Draft {
                folders: "/allowed/Work%_ العربية".into(),
                min: "10MiB".into(),
                ..Default::default()
            };
            ui.file_filters.borrow_mut().spec = ui.file_filter_draft.borrow().parse().unwrap();
            ui.state.borrow_mut().document_extensions = HashSet::from(["pdf".into(), "txt".into()]);
            set_document_facets(ui, vec!["pdf".into(), "txt".into()]);
            sync(ui);
            let strip = &ui.active_file_filters;
            assert!(strip.widget().get_visible());
            let first = strip
                .row
                .first_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            assert!(first.tooltip_text().unwrap().contains(".pdf"));
            first.emit_clicked();
            assert_eq!(
                ui.state.borrow().document_extensions,
                HashSet::from(["txt".into()])
            );
            assert!(!ui
                .document_checks
                .borrow()
                .iter()
                .find(|(kind, _)| kind == "pdf")
                .unwrap()
                .1
                .is_active());
            assert_eq!(ui.entry.text(), "quarterly report");
            assert_eq!(
                ui.file_filter_draft.borrow().folders,
                "/allowed/Work%_ العربية"
            );
            assert_eq!(ui.file_filter_draft.borrow().min, "10MiB");

            apply_filter(ui, Filter::Apps);
            assert!(!strip.widget().get_visible());
            apply_filter(ui, Filter::Docs);
            assert!(strip.widget().get_visible());
            let first = strip
                .row
                .first_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            let folder = first
                .next_sibling()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            assert!(folder
                .tooltip_text()
                .unwrap()
                .contains("/allowed/Work%_ العربية"));
            folder.emit_clicked();
            assert!(ui
                .file_filters
                .borrow()
                .spec
                .as_ref()
                .unwrap()
                .folders
                .is_none());
            assert_eq!(ui.file_filter_draft.borrow().min, "10MiB");
        });
    }

    #[test]
    #[ignore = "requires isolated GTK display and private D-Bus session"]
    fn active_filter_strip_fits_and_scrolls_in_an_rtl_layout() {
        super::super::feature_ui_tests::with_ui(|ui, _| {
            let strip = &ui.active_file_filters;
            strip.row.set_direction(gtk::TextDirection::Rtl);
            ui.state.borrow_mut().document_extensions = (0..24)
                .map(|i| format!("example-extension-{i:02}"))
                .collect();
            sync(ui);
            ui.window.set_default_size(500, 360);
            ui.window.present();
            let scroll = strip.widget().hadjustment();
            let context = glib::MainContext::default();
            let deadline = Instant::now() + Duration::from_secs(2);
            while scroll.page_size() < 1.0 && Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(scroll.page_size() > 0.0);
            assert!(strip.widget().width() <= ui.window.width());
            assert!(scroll.upper() > scroll.page_size());
            scroll.set_value(scroll.upper() - scroll.page_size());
            assert!(scroll.value() > 0.0);
            let button = strip.row.first_child().unwrap().downcast::<gtk::Button>().unwrap();
            assert!(button.tooltip_text().unwrap().contains(".example-extension-00"));
            assert_eq!(strip.row.direction(), gtk::TextDirection::Rtl);
        });
    }

    #[test]
    fn draft_normalizes_once_and_retains_literal_folder_characters() {
        let draft = Draft {
            folders: " /tmp/Work%_ العربية\n/tmp/Work%_ العربية\n/tmp/Other ".into(),
            from: "2026-01-01".into(),
            before: "2026-02-01".into(),
            min: "10MiB".into(),
            max: "50MB".into(),
            timezone: "Africa/Cairo".into(),
        };
        let spec = draft.parse().unwrap().unwrap();
        assert_eq!(spec.folders.unwrap(), ["/tmp/Other", "/tmp/Work%_ العربية"]);
        assert_eq!(spec.size.unwrap().min_bytes, Some(10 * 1024 * 1024));
        assert!(spec.modified.unwrap().from.unwrap().ends_with('Z'));
    }
    #[test]
    fn invalid_drafts_block_files_but_are_inactive_in_other_tabs() {
        assert!(Draft {
            min: "invalid".into(),
            ..Default::default()
        }
        .parse()
        .is_err());
        let applied = Applied {
            spec: None,
            error: Some("Invalid date".into()),
        };
        for filter in [Filter::All, Filter::Docs, Filter::Notes, Filter::Code] {
            assert!(applied.query(filter, "sh: echo unsafe", false).is_err());
        }
        for filter in [Filter::Folders, Filter::Apps, Filter::Clipboard, Filter::History] {
            assert!(applied.query(filter, "query", false).unwrap().is_none());
        }
        assert!(Draft::default().parse().unwrap().is_none());
    }
    #[test]
    fn history_context_versions_fail_closed_and_metadata_is_explicit() {
        let applied = Applied {
            spec: Draft {
                min: "0".into(),
                ..Default::default()
            }
            .parse()
            .unwrap(),
            error: None,
        };
        assert!(
            applied
                .query(Filter::All, "", false)
                .unwrap()
                .unwrap()
                .metadata
        );
        assert!(
            !applied
                .query(Filter::All, "", true)
                .unwrap()
                .unwrap()
                .metadata
        );
        let context = applied.context(Filter::All, "", false).unwrap();
        assert!(Applied::restore(Some(&context)).unwrap().spec.is_some());
        for bad in [
            serde_json::json!({"version":2}),
            serde_json::json!({"version":1,"mode":"future","filters":{}}),
            serde_json::json!({"version":1,"mode":"search","filters":{"version":99}}),
        ] {
            assert!(Applied::restore(Some(&bad)).is_err());
        }
        assert!(Applied::restore(None).unwrap().spec.is_none());
    }
}

#[cfg(test)]
mod extension_tests {
    use super::*;
    #[test]
    fn extension_filters_apply_to_every_file_category_and_versioned_history_is_strict() {
        let selected = std::collections::HashSet::from(["png".into(), "rs".into()]);
        let applied = Applied::default();
        for filter in Filter::ALL {
            let query = applied
                .query_with_extensions(filter, "sh: do not run", false, &selected)
                .unwrap();
            assert_eq!(query.is_some(), applicable(filter));
            if let Some(query) = query {
                assert!(query.spec.is_none());
                assert_eq!(query.extensions.as_ref(), Some(&selected));
                assert!(!query.metadata);
            }
        }
        let context = applied
            .context_with_extensions(Filter::All, "", false, &selected)
            .unwrap();
        assert_eq!(context["version"], 2);
        assert!(context.get("filters").is_none());
        let (restored, extensions) = Applied::restore_context(Some(&context)).unwrap();
        assert!(restored.spec.is_none());
        assert_eq!(extensions, selected);
        for bad in [
            serde_json::json!({"version":1,"mode":"search","extensions":["png"]}),
            serde_json::json!({"version":2,"mode":"search","extensions":null}),
            serde_json::json!({"version":2,"mode":"search","extensions":[]}),
            serde_json::json!({"version":2,"mode":"search","extensions":[12]}),
            serde_json::json!({"version":2,"mode":"search","extensions":[".png"]}),
            serde_json::json!({"version":2,"mode":"search","extensions":["png"],"future":true}),
            serde_json::json!({"version":2,"mode":"search","filters":null}),
        ] {
            assert!(Applied::restore_context(Some(&bad)).is_err(), "{bad}");
        }
        let mixed = Applied {
            spec: Draft {
                min: "0".into(),
                ..Default::default()
            }
            .parse()
            .unwrap(),
            error: None,
        };
        let query = mixed
            .query_with_extensions(Filter::Images, "", false, &selected)
            .unwrap()
            .unwrap();
        assert!(query.metadata && query.spec.is_some());
        let context = mixed
            .context_with_extensions(Filter::Images, "", false, &selected)
            .unwrap();
        assert_eq!(context["version"], 2);
        assert!(Applied::restore_context(Some(&context))
            .unwrap()
            .0
            .spec
            .is_some());
    }
}
#[cfg(test)]
mod saved_mode_tests {
    use super::*;
    #[test]
    fn explicit_extension_browse_never_reopens_as_recents_and_mismatched_modes_fail_closed() {
        let context = serde_json::json!({"version":2,"mode":"metadata","extensions":["png"]});
        let (applied, extensions) = Applied::restore_for_query(Some(&context), "").unwrap();
        let query = applied
            .query_with_extensions(Filter::All, "", false, &extensions)
            .unwrap()
            .unwrap();
        assert!(query.metadata);
        assert!(Applied::restore_for_query(Some(&context), "words").is_err());
        let context = serde_json::json!({"version":1,"mode":"search","filters":{"version":1,"size":{"min_bytes":1}}});
        assert!(Applied::restore_for_query(Some(&context), "").is_err());
        assert!(Applied::restore_for_query(Some(&context), "words").is_ok());
    }
}
