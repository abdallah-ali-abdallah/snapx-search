//! Reuse unchanged result widgets while keeping clicks bound to the current result order.
//! The cache contains only the displayed list; disappeared rows and old note controls are released.
use super::{Action, Group, RowData, Target, Ui};
use gtk4::{self as gtk, prelude::*};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct IconIdentity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}
impl IconIdentity {
    fn read(icon: &str) -> Option<Self> {
        let path = std::path::Path::new(icon.trim());
        if !path.is_absolute() {
            return None;
        }
        let file = std::fs::metadata(path).ok()?;
        Some(Self {
            device: file.dev(),
            inode: file.ino(),
            size: file.len(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
            mode: file.mode(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Presentation {
    icon: String,
    icon_identity: Option<IconIdentity>,
    title: String,
    subtitle: String,
    badge: String,
    file: bool,
}
impl Presentation {
    fn of(row: &RowData) -> Self {
        Self {
            icon: row.icon.clone(),
            icon_identity: IconIdentity::read(&row.icon),
            title: row.title.clone(),
            subtitle: row.subtitle.clone(),
            badge: row.badge.clone(),
            file: matches!(row.target, Target::File(_)),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Header {
        key: String,
        group: Group,
        count: usize,
        title: &'static str,
    },
    Other,
    Result {
        key: String,
        index: usize,
        presentation: Presentation,
    },
}
impl Item {
    fn key(&self) -> &str {
        match self {
            Self::Header { key, .. } | Self::Result { key, .. } => key,
            Self::Other => "other-matches",
        }
    }
}
fn identity(row: &RowData) -> String {
    let target = match &row.target {
        Target::File(hit) => serde_json::json!([
            "file",
            hit.path,
            hit.kind,
            hit.segment,
            hit.loc,
            hit.loc_end,
            hit.segment_id
        ]),
        Target::Quick(Action::LaunchApp { id, .. }) => serde_json::json!(["app", id]),
        Target::Quick(Action::CopyClipboard { id, .. }) => {
            serde_json::json!(["clipboard-text", id])
        }
        Target::Quick(Action::RestoreClipboardImage { id, .. }) => {
            serde_json::json!(["clipboard-image", id])
        }
        Target::Quick(Action::RestoreClipboardFiles { id, .. }) => {
            serde_json::json!(["clipboard-files", id])
        }
        Target::Quick(action) => serde_json::to_value(action).expect("launcher actions serialize"),
    };
    format!("{:?}\u{1f}{}\u{1f}{target}", row.group, row.kind)
}
fn plan(rows: &[RowData]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut counts = HashMap::<String, usize>::new();
    let mut other = false;
    for (start, end, group) in super::section_runs(rows) {
        let title = section_title(group, &rows[start..end]);
        // The title is part of the key: the same-size section can change from
        // folders to files while a widget remains in the cache.
        let header = format!("header:{group:?}:{title}:{}", end - start);
        let count = counts.entry(header.clone()).or_default();
        items.push(Item::Header {
            key: format!("{header}:{}", *count),
            group,
            count: end - start,
            title,
        });
        *count += 1;
        for (index, row) in rows.iter().enumerate().take(end).skip(start) {
            if row.other_match && !other {
                items.push(Item::Other);
                other = true;
            }
            let key = identity(row);
            let count = counts.entry(key.clone()).or_default();
            items.push(Item::Result {
                key: format!("result:{key}:{}", *count),
                index,
                presentation: Presentation::of(row),
            });
            *count += 1;
        }
    }
    items
}
fn section_title(group: Group, rows: &[RowData]) -> &'static str {
    if group != Group::Name { return group.title(); }
    let folders = rows.iter().any(|row| row.kind == "folder");
    let files = rows.iter().any(|row| row.kind != "folder");
    match (folders, files) {
        (true, true) => "FOLDERS AND FILES",
        (true, false) => "FOLDERS",
        _ => "FILES",
    }
}
struct Entry {
    row: gtk::ListBoxRow,
    index: Option<Rc<Cell<usize>>>,
    presentation: Option<Presentation>,
}
#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<String, Entry>,
}
impl Cache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
    pub(super) fn sync(&mut self, ui: &Rc<Ui>, rows: &[RowData]) -> Vec<i32> {
        let mut previous = std::mem::take(&mut self.entries);
        let mut desired = Vec::new();
        let mut positions = vec![-1; rows.len()];
        for item in plan(rows) {
            let key = item.key().to_string();
            let previous = previous.remove(&key);
            let entry = match item {
                Item::Header { group, count, title, .. } => previous.unwrap_or_else(|| Entry {
                    row: super::section_row(group, count, title),
                    index: None,
                    presentation: None,
                }),
                Item::Other => previous.unwrap_or_else(|| Entry {
                    row: super::text_section_row("OTHER MATCHES"),
                    index: None,
                    presentation: None,
                }),
                Item::Result {
                    index,
                    presentation,
                    ..
                } => {
                    let entry = previous
                        .filter(|entry| entry.presentation.as_ref() == Some(&presentation))
                        .unwrap_or_else(|| {
                            let binding = Rc::new(Cell::new(index));
                            let row = super::build_row(ui, binding.clone(), &rows[index]);
                            Entry {
                                row,
                                index: Some(binding),
                                presentation: Some(presentation),
                            }
                        });
                    entry.index.as_ref().unwrap().set(index);
                    entry.row.remove_css_class("selected");
                    positions[index] = desired.len() as i32;
                    entry
                }
            };
            desired.push(entry.row.clone());
            self.entries.insert(key, entry);
        }
        // Remove obsolete rows/headers and transient note controls before positioning retained widgets.
        let wanted: HashSet<_> = desired.iter().map(|row| row.as_ptr() as usize).collect();
        let mut child = ui.list.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if !wanted.contains(&(widget.as_ptr() as usize)) {
                ui.list.remove(&widget);
            }
        }
        for (index, row) in desired.iter().enumerate() {
            if ui.list.row_at_index(index as i32).as_ref() == Some(row) {
                continue;
            }
            if row.parent().is_some() {
                ui.list.remove(row);
            }
            ui.list.insert(row, index as i32);
        }
        positions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(title: &str) -> RowData {
        RowData {
            group: Group::Quick,
            other_match: false,
            kind: "command".into(),
            icon: "utilities-terminal-symbolic".into(),
            title: title.into(),
            subtitle: "fixture".into(),
            badge: String::new(),
            target: Target::Quick(Action::SetSearch {
                text: format!("from row {title}"),
            }),
        }
    }
    fn keys(rows: &[RowData]) -> Vec<String> {
        plan(rows)
            .into_iter()
            .filter_map(|item| match item {
                Item::Result { key, .. } => Some(key),
                _ => None,
            })
            .collect()
    }
    #[test]
    fn name_headers_describe_actual_visible_rows_and_invalidate_cached_title() {
        let mut folder=row("folder"); folder.group=Group::Name; folder.kind="folder".into();
        let mut file=row("file"); file.group=Group::Name; file.kind="doc".into();
        let folder_plan=plan(&[folder.clone()]);
        let file_plan=plan(&[file.clone()]);
        let mixed_plan=plan(&[folder,file]);
        assert!(matches!(&folder_plan[0], Item::Header {title:"FOLDERS",count:1,..}));
        assert!(matches!(&file_plan[0], Item::Header {title:"FILES",count:1,..}));
        assert!(matches!(&mixed_plan[0], Item::Header {title:"FOLDERS AND FILES",count:2,..}));
        assert_ne!(folder_plan[0].key(),file_plan[0].key());
    }
    #[test]
    fn identities_follow_actions_across_reordering_and_duplicate_rows_remain_distinct() {
        let a = row("A");
        let b = row("B");
        let first = keys(&[a.clone(), b.clone()]);
        let reversed = keys(&[b, a.clone()]);
        assert_eq!(first, [reversed[1].clone(), reversed[0].clone()]);
        let duplicate = keys(&[a.clone(), a]);
        assert_ne!(duplicate[0], duplicate[1]);
    }
    #[test]
    fn presentation_changes_replace_the_view_without_changing_its_identity() {
        let a = row("A");
        let mut edited = a.clone();
        edited.subtitle = "new text".into();
        assert_eq!(keys(&[a.clone()]), keys(&[edited.clone()]));
        assert_ne!(Presentation::of(&a), Presentation::of(&edited));
        edited.target = Target::Quick(Action::SetSearch {
            text: "another action".into(),
        });
        assert_ne!(keys(&[a]), keys(&[edited]));
    }
    #[test]
    fn same_path_icon_create_replace_modify_and_remove_invalidate_the_presentation() {
        let directory = tempfile::tempdir().unwrap();
        let icon = directory.path().join("icon.png");
        let mut data = row("A");
        data.icon = icon.to_string_lossy().into_owned();
        let missing = Presentation::of(&data);
        std::fs::write(&icon, b"same-size-a").unwrap();
        let created = Presentation::of(&data);
        assert_ne!(missing, created);
        let replacement = directory.path().join("replacement.png");
        std::fs::write(&replacement, b"same-size-b").unwrap();
        std::fs::rename(replacement, &icon).unwrap();
        let replaced = Presentation::of(&data);
        assert_ne!(created, replaced);
        std::fs::write(&icon, b"same-size-c").unwrap();
        let modified = Presentation::of(&data);
        assert_ne!(replaced, modified);
        std::fs::remove_file(icon).unwrap();
        assert_eq!(Presentation::of(&data), missing);
        assert!(IconIdentity::read("application-x-executable-symbolic").is_none());
    }
    #[test]
    fn headings_preserve_interleaved_relevance_order_and_the_first_weak_boundary() {
        let a = row("A");
        let mut b = row("B");
        b.group = Group::Apps;
        b.other_match = true;
        let mut c = row("C");
        c.other_match = true;
        let projection = plan(&[a, b, c]);
        assert_eq!(projection.len(), 7);
        assert!(matches!(
            projection[0],
            Item::Header {
                group: Group::Quick,
                ..
            }
        ));
        assert!(matches!(
            projection[2],
            Item::Header {
                group: Group::Apps,
                ..
            }
        ));
        assert_eq!(
            projection
                .iter()
                .filter(|item| matches!(item, Item::Other))
                .count(),
            1
        );
        assert!(matches!(projection[3], Item::Other));
        assert!(plan(&[]).is_empty());
    }
    #[test]
    #[ignore = "requires a graphical GTK session and private session bus"]
    fn reused_widgets_keep_current_click_targets_and_replace_only_changed_presentations() {
        assert!(
            std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .unwrap_or_default()
                .contains("/tmp/"),
            "use isolated desktop runner"
        );
        gtk::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let launcher = super::super::Launcher::new(
            Vec::new(),
            None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let app = gtk::Application::builder()
            .application_id("com.example.SnapxRowReuseTest")
            .build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(snapx::launcher_runtime::index_supervisor::Supervisor::new(
            super::super::snapx_program(),
            directory.path().join("settings.json"),
            directory.path().join("index"),
            std::process::Stdio::null,
        ));
        let ui = super::super::build_ui(&app, Rc::new(launcher), super::super::WorkerSupervisor::from_index(supervisor.clone()));
        let paint = |rows: Vec<RowData>| {
            {
                let mut state = ui.state.borrow_mut();
                state.rows = rows;
                state.selected = usize::MAX;
                state.search_off = true;
            }
            super::super::render(&ui);
        };
        paint(vec![row("A"), row("B")]);
        let a = ui.list.row_at_index(1).unwrap();
        let b = ui.list.row_at_index(2).unwrap();
        paint(vec![row("A"), row("B")]);
        assert_eq!(ui.list.row_at_index(1).as_ref(), Some(&a));
        assert_eq!(ui.list.row_at_index(2).as_ref(), Some(&b));
        let mut changed = row("B");
        changed.subtitle = "changed".into();
        paint(vec![row("A"), changed.clone()]);
        assert_eq!(ui.list.row_at_index(1).as_ref(), Some(&a));
        assert_ne!(ui.list.row_at_index(2).as_ref(), Some(&b));
        paint(vec![changed, row("A")]);
        assert_eq!(ui.list.row_at_index(2).as_ref(), Some(&a));
        let controllers = a.observe_controllers();
        let click = (0..controllers.n_items())
            .filter_map(|index| {
                controllers
                    .item(index)?
                    .downcast::<gtk::GestureClick>()
                    .ok()
            })
            .next()
            .unwrap();
        click.emit_by_name::<()>("pressed", &[&2i32, &0.0f64, &0.0f64]);
        assert_eq!(
            ui.entry.text(),
            "from row A",
            "reordered row must activate the current target, not its former index"
        );
        ui.window.close();
    }
}

#[cfg(test)]
mod graphical_state_tests {
    use super::*;
    fn ui(directory: &std::path::Path, name: &str) -> Rc<Ui> {
        assert!(
            std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .unwrap_or_default()
                .contains("/tmp/"),
            "use isolated desktop runner"
        );
        gtk::init().unwrap();
        let launcher = super::super::Launcher::new(
            Vec::new(),
            None,
            snapx_app::quick::snippets::Snippets::load(&directory.join("snippets.json")),
            Default::default(),
            Default::default(),
            None,
        );
        let app = gtk::Application::builder().application_id(name).build();
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor = Rc::new(snapx::launcher_runtime::index_supervisor::Supervisor::new(
            super::super::snapx_program(),
            directory.join("settings.json"),
            directory.join("index"),
            std::process::Stdio::null,
        ));
        super::super::build_ui(&app, Rc::new(launcher), super::super::WorkerSupervisor::from_index(supervisor.clone()))
    }
    fn children(list: &gtk::ListBox) -> usize {
        let mut count = 0;
        let mut child = list.first_child();
        while let Some(widget) = child {
            count += 1;
            child = widget.next_sibling();
        }
        count
    }
    #[test]
    #[ignore = "requires a graphical GTK session and private session bus"]
    fn reranking_preserves_selection_widgets_and_refreshes_the_semantic_preview() {
        let directory = tempfile::tempdir().unwrap();
        let ui = ui(directory.path(), "com.example.SnapxRowSelectionTest");
        let a=super::super::file_row(&serde_json::json!({"path":directory.path().join("a.txt"),"kind":"doc","segment":"chunk","segment_id":1,"loc":1,"excerpt":"A fixture passage with searchable content."})).unwrap();
        let b=super::super::file_row(&serde_json::json!({"path":directory.path().join("b.txt"),"kind":"doc","segment":"chunk","segment_id":2,"loc":2,"excerpt":"Another fixture passage with searchable content."})).unwrap();
        {
            let mut state = ui.state.borrow_mut();
            state.file_rows = vec![a, b];
            state.rebuild();
            state.selected = 1;
            state.search_off = true;
        }
        super::super::render(&ui);
        let selected = ui.list.row_at_index(2).unwrap();
        let previous_generation = ui.preview_generation.get();
        {
            let mut state = ui.state.borrow_mut();
            state.file_rows.reverse();
            state.meaning_ready = true;
            state.rebuild();
        }
        super::super::render(&ui);
        assert_eq!(ui.state.borrow().selected, 0);
        assert_eq!(ui.list.row_at_index(1).as_ref(), Some(&selected));
        assert!(selected.has_css_class("selected"));
        assert!(!ui.list.row_at_index(2).unwrap().has_css_class("selected"));
        assert!(ui.preview_generation.get() > previous_generation);
        assert!(ui.preview_key.borrow().contains("meaning"));
        assert!(ui.preview_key.borrow().contains("b.txt"));
        ui.window.close();
    }
    #[test]
    #[ignore = "requires a graphical GTK session and private session bus"]
    fn interleaved_sections_and_note_controls_do_not_accumulate_when_rows_are_reused() {
        let directory = tempfile::tempdir().unwrap();
        let ui = ui(directory.path(), "com.example.SnapxRowControlsTest");
        let row = |group, title: &str, other_match| RowData {
            group,
            other_match,
            kind: "fixture".into(),
            icon: "edit-paste-symbolic".into(),
            title: title.into(),
            subtitle: String::new(),
            badge: String::new(),
            target: Target::Quick(Action::None),
        };
        {
            let mut state = ui.state.borrow_mut();
            state.rows = vec![
                row(Group::Quick, "A", false),
                row(Group::Apps, "B", true),
                row(Group::Quick, "C", true),
            ];
            state.selected = usize::MAX;
            state.note_pending = true;
            state.note_truncated = true;
            state.note_error = Some("fixture note failure".into());
            state.search_off = true;
        }
        super::super::render(&ui);
        assert_eq!(children(&ui.list), 10);
        assert_eq!(*ui.row_positions.borrow(), [1, 4, 6]);
        let first = ui.list.row_at_index(1).unwrap();
        super::super::render(&ui);
        assert_eq!(children(&ui.list), 10);
        assert_eq!(ui.list.row_at_index(1).as_ref(), Some(&first));
        let button = ui
            .list
            .row_at_index(7)
            .unwrap()
            .child()
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(crate::shortcuts::button_text(&button).as_deref(), Some("Searching notes…"));
        assert!(!button.is_sensitive());
        {
            let mut state = ui.state.borrow_mut();
            state.note_pending = false;
            state.note_truncated = false;
            state.note_error = None;
        }
        super::super::render(&ui);
        assert_eq!(children(&ui.list), 7);
        assert_eq!(*ui.row_positions.borrow(), [1, 4, 6]);
        ui.window.close();
    }
}
