//! A StatusNotifier item for opening the quick panel from desktop trays.
use gtk4::{gio, glib, prelude::*};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::cell::RefCell;
use std::rc::Rc;

const ITEM_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
  <property name="Category" type="s" access="read"/>
  <property name="Id" type="s" access="read"/>
  <property name="Title" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="WindowId" type="i" access="read"/>
  <property name="IconName" type="s" access="read"/>
  <property name="IconPixmap" type="a(iiay)" access="read"/>
  <property name="OverlayIconName" type="s" access="read"/>
  <property name="AttentionIconName" type="s" access="read"/>
  <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <signal name="NewToolTip"/>
  <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"#;

const MENU_XML: &str = r#"<node><interface name="com.canonical.dbusmenu">
  <property name="Version" type="u" access="read"/><property name="TextDirection" type="s" access="read"/>
  <property name="Status" type="s" access="read"/><property name="IconThemePath" type="as" access="read"/>
  <method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/></method>
  <method name="GetGroupProperties"><arg type="ai" direction="in"/><arg type="as" direction="in"/><arg type="a(ia{sv})" direction="out"/></method>
  <method name="GetProperty"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="u" direction="in"/></method>
  <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
  <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
</interface></node>"#;

const STATUS_LINE_WIDTH: usize = 28;

fn elide_middle(text: &str, width: usize) -> String {
    let chars: Vec<_> = text.chars().collect();
    if chars.len() <= width { return text.into(); }
    let left = width / 2;
    let right = width - left - 1;
    chars[..left].iter().chain(std::iter::once(&'…')).chain(chars[chars.len() - right..].iter()).collect()
}

// DBusMenu hosts often paint each item as a single narrow row. Keep filenames to
// one row so they cannot consume the menu or push progress information out of it.
fn status_lines(status: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in status.lines() {
        if paragraph.starts_with("File: ") {
            lines.push(elide_middle(paragraph, STATUS_LINE_WIDTH));
            continue;
        }
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let word = elide_middle(word, STATUS_LINE_WIDTH);
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > STATUS_LINE_WIDTH {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() { line.push(' '); }
            line.push_str(&word);
        }
        if !line.is_empty() { lines.push(line); }
    }
    if lines.is_empty() { lines.push("Index status unavailable".into()); }
    lines.truncate(8);
    lines
}

fn menu_properties(id: i32, status: &str, paused: bool) -> Option<std::collections::HashMap<String, glib::Variant>> {
    let mut props = std::collections::HashMap::new();
    match id {
        0 => { props.insert("children-display".into(), "submenu".to_variant()); },
        // Summary rows use normal contrast. Clicks on these informational IDs are no-ops.
        1..=8 => { let lines = status_lines(status); props.insert("label".into(), lines.get((id - 1) as usize)?.to_variant()); props.insert("enabled".into(), (id <= 3).to_variant()); },
        20 | 24 => { props.insert("type".into(), "separator".to_variant()); },
        21 => { props.insert("label".into(), if paused { "Resume automatic indexing".to_variant() } else { "Pause automatic indexing (this session)".to_variant() }); },
        22 => { props.insert("label".into(), "Search".to_variant()); },
        23 => { props.insert("label".into(), "Settings…".to_variant()); },
        25 => { props.insert("label".into(), "Quit Snapx".to_variant()); },
        26 => { props.insert("label".into(), "Restart Snapx".to_variant()); },
        _ => return None,
    }
    Some(props)
}
fn menu_layout(status: &str, paused: bool) -> glib::Variant {
    let ids = (1..=status_lines(status).len() as i32).chain([20, 21, 22, 23, 24, 26, 25]);
    let children: Vec<glib::Variant> = ids.map(|id| (id, menu_properties(id, status, paused).unwrap(), Vec::<glib::Variant>::new()).to_variant()).collect();
    (0i32, menu_properties(0, status, paused).unwrap(), children).to_variant()
}

type IconPixmap = Vec<(i32, i32, Vec<u8>)>;

// StatusNotifier pixmaps are unpremultiplied ARGB in network byte order.
fn icon_pixmaps() -> IconPixmap {
    let png = glib::Bytes::from_static(include_bytes!("../../../../../app/data/snapx-status.png"));
    [16, 22, 32, 44, 64].into_iter().filter_map(|side| {
        let stream = gio::MemoryInputStream::from_bytes(&png);
        let icon = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
            &stream, side, side, true, gio::Cancellable::NONE,
        ).ok()?;
        let data = icon.read_pixel_bytes();
        let channels = icon.n_channels() as usize;
        let stride = icon.rowstride() as usize;
        let mut argb = Vec::with_capacity((side * side * 4) as usize);
        for y in 0..side as usize {
            for x in 0..side as usize {
                let i = y * stride + x * channels;
                argb.extend_from_slice(&[if icon.has_alpha() { data[i + 3] } else { 255 }, data[i], data[i + 1], data[i + 2]]);
            }
        }
        Some((side, side, argb))
    }).collect()
}

pub fn start(app: &gtk4::Application, status: Arc<Mutex<String>>, paused: Arc<AtomicBool>) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let interface = gio::DBusNodeInfo::for_xml(ITEM_XML)?
        .lookup_interface("org.kde.StatusNotifierItem").expect("tray interface");
    let app = app.downgrade();
    let tooltip = Rc::new(RefCell::new(String::from("Automatic indexing off")));
    let property_tooltip = tooltip.clone();
    let menu_interface = gio::DBusNodeInfo::for_xml(MENU_XML)?.lookup_interface("com.canonical.dbusmenu").expect("menu interface");
    let revision = Rc::new(std::cell::Cell::new(1u32));
    let menu_revision = revision.clone();
    let menu_state = status.clone(); let menu_pause = paused.clone(); let menu_app = app.clone();
    bus.register_object("/SnapxMenu", &menu_interface)
        .property(|_, _, _, _, property| match property {
            "Version" => 3u32.to_variant(), "TextDirection" => "ltr".to_variant(), "Status" => "normal".to_variant(), "IconThemePath" => Vec::<String>::new().to_variant(), _ => unreachable!(),
        })
        .method_call(move |connection, _, _, _, method, args, invocation| {
            let status = menu_state.lock().map(|s| s.clone()).unwrap_or_else(|_| "Index status unavailable".into());
            let paused = menu_pause.load(Ordering::SeqCst);
            match method {
                "GetLayout" => { let id = args.child_get::<i32>(0); if id == 0 { invocation.return_value(Some(&glib::Variant::tuple_from_iter([menu_revision.get().to_variant(), menu_layout(&status, paused)]))); } else if let Some(props) = menu_properties(id, &status, paused) { let layout = (id, props, Vec::<glib::Variant>::new()).to_variant(); invocation.return_value(Some(&glib::Variant::tuple_from_iter([menu_revision.get().to_variant(), layout]))); } else { invocation.return_dbus_error("com.canonical.dbusmenu.Error.UnknownId", "Unknown menu item"); } },
                "GetGroupProperties" => { let ids = args.child_get::<Vec<i32>>(0); let rows: Vec<_> = ids.into_iter().filter_map(|id| menu_properties(id, &status, paused).map(|props| (id, props))).collect(); invocation.return_value(Some(&(rows,).to_variant())); },
                "GetProperty" => { let id = args.child_get::<i32>(0); let key = args.child_get::<String>(1); if let Some(value) = menu_properties(id, &status, paused).and_then(|p| p.get(&key).cloned()) { invocation.return_value(Some(&(value,).to_variant())); } else { invocation.return_dbus_error("com.canonical.dbusmenu.Error.UnknownProperty", "Unknown property"); } },
                "AboutToShow" => invocation.return_value(Some(&(false,).to_variant())),
                "Event" => { let id = args.child_get::<i32>(0); let event = args.child_get::<String>(1); if event == "clicked" { if id == 21 { menu_pause.fetch_xor(true, Ordering::SeqCst); menu_revision.set(menu_revision.get().wrapping_add(1)); let _ = connection.emit_signal(None, "/SnapxMenu", "com.canonical.dbusmenu", "LayoutUpdated", Some(&(menu_revision.get(), 0i32).to_variant())); } else if let Some(app) = menu_app.upgrade() { match id { 22 => app.activate_action("search", None), 23 => app.activate_action("settings", None), 25 => app.activate_action("quit", None), 26 => app.activate_action("restart", None), _ => {} } } } invocation.return_value(None); },
                _ => invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", "Unknown menu method"),
            }
        }).build()?;
    let menu_status = status.clone();
    let menu_paused = paused.clone();
    let icons = icon_pixmaps();
    bus.register_object("/StatusNotifierItem", &interface)
        .method_call(move |_, _, _, _, method, _, invocation| {
            if method == "Activate" {
                if let Some(app) = app.upgrade() { app.activate(); }
            } else if method == "ContextMenu" {
                if let Some(app) = app.upgrade() { show_menu(&app, menu_status.clone(), menu_paused.clone()); }
            }
            invocation.return_value(None);
        })
        .property(move |_, _, _, _, name| match name {
            "Category" => "ApplicationStatus".to_variant(),
            "Id" => "snapx-quick".to_variant(),
            "Title" => "Snapx".to_variant(),
            "Status" => "Active".to_variant(),
            "WindowId" => 0i32.to_variant(),
            "IconName" => (if icons.is_empty() { crate::APP_ID } else { "" }).to_variant(),
            "IconPixmap" => icons.to_variant(),
            "OverlayIconName" | "AttentionIconName" => "".to_variant(),
            "ToolTip" => ("", icons.clone(), "Snapx", property_tooltip.borrow().as_str()).to_variant(),
            "ItemIsMenu" => false.to_variant(),
            "Menu" => glib::variant::ObjectPath::try_from("/SnapxMenu").expect("menu path").to_variant(),
            _ => unreachable!(),
        })
        .build()?;
    let signal_bus = bus.clone();
    glib::timeout_add_local(std::time::Duration::from_secs(1), move || {
        let current = status.lock().map(|value| value.clone()).unwrap_or_else(|_| "Index status unavailable".into());
        if *tooltip.borrow() != current {
            *tooltip.borrow_mut() = current;
            let _ = signal_bus.emit_signal(None, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "NewToolTip", None);
            revision.set(revision.get().wrapping_add(1));
            let _ = signal_bus.emit_signal(None, "/SnapxMenu", "com.canonical.dbusmenu", "LayoutUpdated", Some(&(revision.get(), 0i32).to_variant()));
        }
        glib::ControlFlow::Continue
    });
    gio::bus_watch_name_on_connection(&bus, "org.kde.StatusNotifierWatcher", gio::BusNameWatcherFlags::NONE,
        |bus, _, _| {
            if let Some(name) = bus.unique_name() {
                bus.call(Some("org.kde.StatusNotifierWatcher"), "/StatusNotifierWatcher",
                    "org.kde.StatusNotifierWatcher", "RegisterStatusNotifierItem",
                    Some(&(name.as_str(),).to_variant()), None, gio::DBusCallFlags::NONE, -1,
                    gio::Cancellable::NONE, |result| {
                        if let Err(error) = result { eprintln!("Snapx tray registration: {error}"); }
                    });
            }
        }, |_, _| {});
    Ok(())
}

fn show_menu(app: &gtk4::Application, status: Arc<Mutex<String>>, paused: Arc<AtomicBool>) {
    use gtk4::gdk::Key;
    use super::shortcuts::{self, Binding, Controls, DISMISS, SETTINGS};
    let window = gtk4::Window::builder().application(app).title("Snapx indexing").default_width(340).build();
    let keys = Controls::attach(&window);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content.set_margin_top(16); content.set_margin_bottom(16); content.set_margin_start(16); content.set_margin_end(16);
    let label = gtk4::Label::new(None); label.set_xalign(0.0); label.set_wrap(true);
    let hint = gtk4::Label::new(Some("Pause applies only until Snapx exits. Existing index data is kept."));
    hint.set_wrap(true); hint.set_xalign(0.0);
    let toggle = keys.button(Binding::alt(Key::p), "Pause automatic indexing");
    let paused_for_click = paused.clone();
    toggle.connect_clicked(move |_| { paused_for_click.fetch_xor(true, Ordering::SeqCst); });
    let open = keys.button(Binding::alt(Key::o), "Search");
    let app = app.downgrade(); let weak_window = window.downgrade();
    let open_app = app.clone();
    open.connect_clicked(move |_| { if let Some(window) = weak_window.upgrade() { window.close(); } if let Some(app) = open_app.upgrade() { app.activate_action("search", None); } });
    let settings = keys.button(SETTINGS, "Settings…");
    let settings_app = app.clone(); let settings_window = window.downgrade();
    settings.connect_clicked(move |_| { if let Some(window) = settings_window.upgrade() { window.close(); } if let Some(app) = settings_app.upgrade() { app.activate_action("settings", None); } });
    let restart = keys.button(Binding::alt(Key::r), "Restart Snapx");
    let restart_app = app.clone();
    restart.connect_clicked(move |_| { if let Some(app) = restart_app.upgrade() { app.activate_action("restart", None); } });
    let quit = keys.button(Binding::alt(Key::q), "Quit Snapx");
    let quit_app = app.clone();
    quit.connect_clicked(move |_| { if let Some(app) = quit_app.upgrade() { app.activate_action("quit", None); } });
    let close = keys.button(DISMISS, "Close"); let weak_window = window.downgrade();
    close.connect_clicked(move |_| { if let Some(window) = weak_window.upgrade() { window.close(); } });
    content.append(&label); content.append(&hint); content.append(&toggle); content.append(&open); content.append(&settings);
    content.append(&restart); content.append(&quit); content.append(&close);
    window.set_child(Some(&content)); window.present();
    let weak_label = label.downgrade(); let weak_toggle = toggle.downgrade();
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        let (Some(label), Some(toggle)) = (weak_label.upgrade(), weak_toggle.upgrade()) else { return glib::ControlFlow::Break };
        label.set_text(&status.lock().map(|value| value.clone()).unwrap_or_else(|_| "Index status unavailable".into()));
        shortcuts::set_label(&toggle, if paused.load(Ordering::SeqCst) { "Resume automatic indexing" } else { "Pause automatic indexing" });
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbus_menu_layout_has_status_and_session_pause_actions() {
        let layout = menu_layout("Files indexed: 40.0%", false);
        assert_eq!(layout.type_().as_str(), "(ia{sv}av)");
        assert_eq!(layout.child_get::<i32>(0), 0);
        assert_eq!(layout.child_value(2).n_children(), 8);
        assert_eq!(menu_properties(1, "Indexing", false).unwrap()["enabled"].get::<bool>(), Some(true));
        assert_eq!(menu_properties(21, "Indexing", true).unwrap()["label"].get::<String>().as_deref(), Some("Resume automatic indexing"));
        assert!(menu_properties(99, "Indexing", false).is_none());
        let lines = status_lines("Current file: 40.0%\nFile: report.pdf");
        assert_eq!(lines, ["Current file: 40.0%", "File: report.pdf"]);
        assert_eq!(menu_properties(2, "Indexing\nFile: report.pdf", false).unwrap()["label"].get::<String>().as_deref(), Some("File: report.pdf"));
        assert_eq!(menu_properties(23, "Indexing", false).unwrap()["label"].get::<String>().as_deref(), Some("Settings…"));
        assert_eq!(menu_properties(22, "Indexing", false).unwrap()["label"].get::<String>().as_deref(), Some("Search"));
        assert_eq!(menu_properties(26, "Indexing", false).unwrap()["label"].get::<String>().as_deref(), Some("Restart Snapx"));
    }

    #[test]
    fn progress_and_eta_remain_at_the_top_with_a_long_unicode_filename() {
        let status = format!("Files indexed: 75.0%\nETA: ~15 min\n6/8 files indexed\nCurrent file: 40.0%\n2/5 pages indexed\nFile: {}.pdf", "رسم_Illustrated book ".repeat(20));
        let lines = status_lines(&status);
        assert_eq!(lines.len(), 6);
        assert_eq!(&lines[..3], ["Files indexed: 75.0%", "ETA: ~15 min", "6/8 files indexed"]);
        assert!(lines[5].starts_with("File: ") && lines[5].ends_with(".pdf") && lines[5].contains('…'));
        assert!(lines.iter().all(|line| line.chars().count() <= STATUS_LINE_WIDTH));
        for id in 1..=3 {
            assert_eq!(menu_properties(id, &status, false).unwrap()["enabled"].get::<bool>(), Some(true));
        }
        let children = menu_layout(&status, false).child_value(2);
        assert_eq!(children.n_children(), 13);
        for (offset, label) in lines.iter().enumerate() {
            let row = children.child_get::<glib::Variant>(offset);
            assert_eq!(row.child_get::<i32>(0), offset as i32 + 1);
            assert_eq!(menu_properties(offset as i32 + 1, &status, false).unwrap()["label"].get::<String>().as_ref(), Some(label));
        }
    }

    #[test]
    fn embedding_request_count_stays_visible_in_tray_menu() {
        let status = "Files indexed: 31.6%\nETA: ~2 hr 15 min\nEmbedding: 12/20\n1436/4544 files indexed\n0 failed · 2 skipped\nPreparing or indexing…\nFile: picture.jpg";
        let lines = status_lines(status);
        assert_eq!(lines[2], "Embedding: 12/20");
        assert_eq!(menu_properties(3, status, false).unwrap()["enabled"].get::<bool>(), Some(true));
        assert_eq!(menu_properties(3, status, false).unwrap()["label"].get::<String>().as_deref(), Some("Embedding: 12/20"));
    }

    #[test]
    fn embedded_icon_has_multiple_argb_sizes() {
        let icons = icon_pixmaps();
        assert_eq!(icons.iter().map(|(width, _, _)| *width).collect::<Vec<_>>(), [16, 22, 32, 44, 64]);
        for (width, height, bytes) in icons {
            assert_eq!(width, height);
            assert_eq!(bytes.len(), (width * height * 4) as usize);
            assert!(bytes.chunks_exact(4).any(|pixel| pixel[0] == 255 && pixel[1] >= 240));
            assert!(bytes.chunks_exact(4).any(|pixel| pixel[0] >= 160 && pixel[1] <= 40));
            assert_eq!(bytes[0], 0);
        }
    }
}
