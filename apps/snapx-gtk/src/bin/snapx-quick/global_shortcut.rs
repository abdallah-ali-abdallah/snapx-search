//! Desktop-owned global shortcut registration, with an X11 fallback on X11 sessions only.
//! No compositor or desktop configuration files are changed.
//! macOS registers shortcuts through `macos_services`, so the portal and X11 backends
//! below are intentionally unreachable there; keep them compiled for the shared tests.
#![cfg_attr(target_os = "macos", allow(dead_code))]
use std::{cell::{Cell, RefCell}, collections::{HashMap,HashSet}, ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void}, rc::{Rc, Weak}, sync::atomic::{AtomicBool, AtomicU64, Ordering}, time::Duration};
use gtk4::{gio, glib, prelude::*};
pub use snapx_platform_api::capabilities::{Activation, ActivationEvent};
use snapx_platform_api::capabilities::{self as platform_capabilities, ShortcutBackend};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const ID: &str = "toggle-panel";
const CLIPBOARD_ID: &str = "search-clipboard";
static REGISTRATION: AtomicU64 = AtomicU64::new(0);
pub const DEFAULT: &str = "<Shift><Super>space";
pub const CLIPBOARD_DEFAULT: &str = "<Super>m";

/// Which panel opening a global shortcut asked for.
/// Convert GTK accelerator spelling to the portal's standardized trigger spelling.
pub fn trigger(accelerator: &str) -> Result<String, String> {
    let (mods, key) = parts(accelerator)?;
    let modifiers = mods.iter().map(|name| match name.as_str() {
        "shift" => "SHIFT", "control" | "primary" | "ctrl" => "CTRL", "alt" => "ALT", "super" | "meta" => "LOGO", _ => unreachable!(),
    });
    Ok(modifiers.chain(std::iter::once(key.as_str())).collect::<Vec<_>>().join("+"))
}
pub(super) fn parts(accelerator: &str) -> Result<(Vec<String>, String), String> {
    let mut text = accelerator.trim(); let mut mods = Vec::new();
    while let Some(rest) = text.strip_prefix('<') {
        let Some((name, remaining)) = rest.split_once('>') else { return Err("Unclosed shortcut modifier".into()) };
        let name = name.to_ascii_lowercase();
        if !matches!(name.as_str(), "shift" | "control" | "primary" | "ctrl" | "alt" | "super" | "meta") { return Err(format!("Unknown shortcut modifier: {name}")); }
        mods.push(name); text = remaining;
    }
    if mods.is_empty() || text.is_empty() || text.chars().any(|ch| ch.is_control() || "<>+ ".contains(ch)) {
        return Err("Use a modified GTK accelerator, such as <Shift><Super>space".into());
    }
    Ok((mods, text.to_string()))
}
pub fn configured(settings: &serde_json::Value) -> String {
    settings.get("hotkey").and_then(serde_json::Value::as_str)
        .filter(|value| trigger(value).is_ok()).unwrap_or(DEFAULT).to_string()
}
/// The clipboard search shortcut, or `None` when the General switch is off.
pub fn configured_clipboard(settings: &serde_json::Value) -> Option<String> {
    settings.get("clipboard_hotkey_enabled").and_then(serde_json::Value::as_bool).unwrap_or(true)
        .then(|| CLIPBOARD_DEFAULT.to_string())
}

struct State {
    bus: Option<gio::DBusConnection>, accelerator: String, clipboard: Option<String>, session: RefCell<Option<String>>,
    subscriptions: RefCell<Vec<gio::SignalSubscriptionId>>, token: Cell<u64>, registration: u64,
    requests: RefCell<HashSet<String>>,
    press: Rc<dyn Fn(ActivationEvent)>, x11: RefCell<Vec<(X11Grab, Activation)>>, source: RefCell<Option<glib::SourceId>>,
    bound: RefCell<Option<String>>, clipboard_bound: Cell<bool>, fallback_done: Cell<bool>,
}
pub struct Hotkey { _state: Rc<State> }
impl Hotkey {
    /// The binding the desktop actually granted, and whether the clipboard shortcut was bound.
    pub fn status(&self) -> (Option<String>, bool) {
        (self._state.bound.borrow().clone(), self._state.clipboard_bound.get())
    }
    /// Call on GTK's main thread after startup. Portal activation can ask for desktop permission.
    pub fn start(accelerator: &str, clipboard: Option<String>, on_press: impl Fn(ActivationEvent) + 'static) -> Self {
        let state = Rc::new(State {
            bus: gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok(),
            accelerator: accelerator.to_string(), clipboard, session: RefCell::new(None), subscriptions: RefCell::new(Vec::new()),
            token: Cell::new(0), registration:REGISTRATION.fetch_add(1,Ordering::Relaxed),requests:RefCell::new(HashSet::new()), press: Rc::new(on_press), x11: RefCell::new(Vec::new()), source: RefCell::new(None), bound: RefCell::new(None), clipboard_bound: Cell::new(false), fallback_done: Cell::new(false),
        });
        let backend = super::shortcut_setup::shortcut_backend();
        if state.bus.is_some() && backend == ShortcutBackend::Portal {
            state.create();
        } else {
            state.fallback();
        }
        Self { _state: state }
    }
}
impl State {
    #[allow(deprecated)]
    fn request(self: &Rc<Self>, method: &str, build: impl FnOnce(String) -> glib::Variant,
               callback: impl FnOnce(&Rc<Self>, u32, HashMap<String, glib::Variant>) + 'static) {
        let Some(bus) = &self.bus else { self.fallback(); return };
        self.token.set(self.token.get().wrapping_add(1));
        let token = format!("snapx{}_{}_{}", std::process::id(), self.registration, self.token.get());
        let sender = bus.unique_name().map(|name| name.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
        let path = format!("{PATH}/request/{sender}/{token}");
        self.requests.borrow_mut().insert(path.clone());
        let response_path = path.clone();
        let weak = Rc::downgrade(self); let callback = RefCell::new(Some(callback));
        let subscription = bus.signal_subscribe(Some(PORTAL), Some("org.freedesktop.portal.Request"), Some("Response"), Some(&path), None,
            gio::DBusSignalFlags::NONE, move |_, _, _, _, _, parameters| {
                let Some(state) = weak.upgrade() else { return };
                let Some(callback) = callback.borrow_mut().take() else { return };
                state.requests.borrow_mut().remove(&response_path);
                let (code,values) = parameters.get::<(u32,HashMap<String,glib::Variant>)>().unwrap_or((2,HashMap::new()));
                callback(&state, code, values);
            });
        self.subscriptions.borrow_mut().push(subscription);
        let weak = Rc::downgrade(self);
        bus.call(Some(PORTAL), PATH, INTERFACE, method, Some(&build(token)), None,
            gio::DBusCallFlags::NONE, 10_000, None::<&gio::Cancellable>, move |result| {
                if let Err(error) = result {
                    eprintln!("Snapx global shortcut: {error}");
                    if let Some(state) = weak.upgrade() { state.fallback(); }
                }
            });
    }
    #[allow(deprecated)]
    fn create(self: &Rc<Self>) {
        let Some(bus) = &self.bus else { return };
        let weak = Rc::downgrade(self);
        let subscription = bus.signal_subscribe(Some(PORTAL), Some(INTERFACE), Some("Activated"), Some(PATH), None,
            gio::DBusSignalFlags::NONE, move |_, _, _, _, _, parameters| {
                let Some(state) = weak.upgrade() else { return };
                if parameters.n_children() < 3 { return; }
                let session = state.session.borrow();
                let Some(session) = session.as_deref() else { return };
                if parameters.child_value(0).str() != Some(session) { return; }
                let target = match parameters.child_value(1).str() {
                    Some(ID) => Activation::Panel,
                    Some(CLIPBOARD_ID) if state.clipboard.is_some() => Activation::Clipboard,
                    _ => return,
                };
                let Some(timestamp) = parameters.child_value(2).get::<u64>() else { return };
                let token = parameters.child_value(3)
                    .get::<HashMap<String, glib::Variant>>()
                    .and_then(|mut options| options.remove("activation_token"))
                    .and_then(|value| value.str().map(str::to_string));
                (state.press)(ActivationEvent { target, token, timestamp: timestamp as u32 });
            });
        self.subscriptions.borrow_mut().push(subscription);
        let registration = self.registration;
        self.request("CreateSession", move |token| {
            let options = HashMap::from([("handle_token", token.to_variant()),
                ("session_handle_token", format!("snapx{}_{}", std::process::id(),registration).to_variant())]);
            (options,).to_variant()
        }, |state, code, values| {
            let session = values.get("session_handle").and_then(|value| value.str()).and_then(|value| glib::variant::ObjectPath::try_from(value).ok());
            if code != 0 || session.is_none() { state.fallback(); return; }
            let session = session.unwrap(); *state.session.borrow_mut() = Some(session.as_str().to_string());
            let Ok(preferred) = trigger(&state.accelerator) else { return };
            let clipboard = state.clipboard.as_ref().and_then(|accelerator| trigger(accelerator).ok());
            state.request("BindShortcuts", move |token| {
                let mut shortcuts = vec![(ID, HashMap::from([
                    ("description", "Open the Snapx search panel".to_variant()), ("preferred_trigger", preferred.to_variant())]))];
                if let Some(preferred) = &clipboard {
                    shortcuts.push((CLIPBOARD_ID, HashMap::from([
                        ("description", "Search with what is on the clipboard".to_variant()), ("preferred_trigger", preferred.to_variant())])));
                }
                (session, shortcuts, "", HashMap::from([("handle_token", token.to_variant())])).to_variant()
            }, |state, code, values| {
                let shortcuts = values.get("shortcuts").and_then(|v| v.get::<Vec<(String, HashMap<String, glib::Variant>)>>()).unwrap_or_default();
                let bound = shortcuts.iter().find(|(id, _)| id == ID).and_then(|(_, properties)| properties.get("trigger_description"))
                    .and_then(|value| value.str()).filter(|text| !text.is_empty()).map(|description| {
                        // The portal reports a human description ("Press <Control><Alt>space");
                        // status and the VM harness need the accelerator itself.
                        description.trim().strip_prefix("Press ").unwrap_or(description.trim()).trim().to_string()
                    });
                if code != 0 { state.fallback(); return; }
                if let Some(bound) = bound { *state.bound.borrow_mut() = Some(bound); }
                else { state.fallback(); }
                state.clipboard_bound.set(shortcuts.iter().any(|(id, _)| id == CLIPBOARD_ID));
                if state.clipboard.is_some() && !state.clipboard_bound.get() {
                    eprintln!("Snapx global shortcut: the desktop did not bind the clipboard shortcut; assign snapx-quick --clipboard in keyboard settings");
                }
            });
        });
    }
    fn fallback(self: &Rc<Self>) {
        if !self.x11.borrow().is_empty() { return; }
        if self.fallback_done.replace(true) { return; }
        let mut capabilities = super::shortcut_setup::capabilities();
        // The portal is already refusing; choose the compositor fallback, never Portal again.
        capabilities.global_shortcuts_portal = platform_capabilities::Availability::Unsupported;
        match platform_capabilities::shortcut_backend(&capabilities) {
            ShortcutBackend::GnomeGsettings
            | ShortcutBackend::HyprlandBind
            | ShortcutBackend::SwayBind => {
                let accelerator = self.accelerator.clone();
                let clipboard = self.clipboard.clone();
                let executable = std::env::current_exe().unwrap_or_default();
                match super::shortcut_setup::apply_fallback(
                    &executable,
                    &accelerator,
                    clipboard.as_deref(),
                ) {
                    Ok(notes) => {
                        for note in notes { eprintln!("Snapx shortcut: {note}"); }
                        *self.bound.borrow_mut() = Some(accelerator);
                        if clipboard.is_some() { self.clipboard_bound.set(true); }
                    }
                    Err(error) => eprintln!("Snapx shortcut fallback failed: {error}"),
                }
                return;
            }
            _ => {
                eprintln!("Snapx global shortcut: the desktop portal refused; assign `snapx-quick --toggle` in keyboard settings");
            }
        }
        // Xwayland's DISPLAY must never cause an X11 grab in a Wayland GTK session.
        if !gtk4::gdk::Display::default().is_some_and(|display| display.type_().name().contains("X11")) { return; }
        let mut grabs = Vec::new();
        match X11Grab::open(&self.accelerator) {
            Ok(grab) => { grabs.push((grab, Activation::Panel)); *self.bound.borrow_mut() = Some(self.accelerator.clone()); }
            Err(error) => eprintln!("Snapx global shortcut: {error}; assign `snapx-quick --toggle` in desktop keyboard settings"),
        }
        if let Some(accelerator) = self.clipboard.as_deref() {
            match X11Grab::open(accelerator) {
                Ok(grab) => { grabs.push((grab, Activation::Clipboard)); self.clipboard_bound.set(true); }
                Err(error) => eprintln!("Snapx global shortcut: clipboard shortcut {accelerator}: {error}; assign `snapx-quick --clipboard` in desktop keyboard settings"),
            }
        }
        if grabs.is_empty() { return; }
        *self.x11.borrow_mut() = grabs;
        let weak: Weak<State> = Rc::downgrade(self);
        *self.source.borrow_mut() = Some(glib::timeout_add_local(Duration::from_millis(30), move || {
            let Some(state) = weak.upgrade() else { return glib::ControlFlow::Break };
            let events: Vec<ActivationEvent> = {
                let mut grabs = state.x11.borrow_mut();
                grabs.iter_mut().flat_map(|(grab, activation)| grab.poll().into_iter().map(move |timestamp| ActivationEvent { target: *activation, token: None, timestamp })).collect()
            };
            for event in events { (state.press)(event); }
            glib::ControlFlow::Continue
        }));
    }
}
impl Drop for State {
    #[allow(deprecated)]
    fn drop(&mut self) {
        if let Some(source) = self.source.get_mut().take() { source.remove(); }
        if let Some(bus) = &self.bus {
            for subscription in self.subscriptions.get_mut().drain(..) { bus.signal_unsubscribe(subscription); }
            for request in self.requests.get_mut().drain() {
                bus.call(Some(PORTAL),&request,"org.freedesktop.portal.Request","Close",None,None,
                    gio::DBusCallFlags::NONE,1000,None::<&gio::Cancellable>,|_|{});
            }
            if let Some(session) = self.session.get_mut().take() {
                bus.call(Some(PORTAL), &session, "org.freedesktop.portal.Session", "Close", None, None,
                    gio::DBusCallFlags::NONE, 1000, None::<&gio::Cancellable>, |_| {});
            }
        }
    }
}

static GRAB_FAILED: AtomicBool = AtomicBool::new(false);
unsafe extern "C" fn x_error(_: *mut c_void, _: *mut c_void) -> c_int { GRAB_FAILED.store(true, Ordering::SeqCst); 0 }
type Display = *mut c_void;
#[derive(Clone, Copy)]
struct Xlib {
    open: unsafe extern "C" fn(*const c_char) -> Display,
    close: unsafe extern "C" fn(Display) -> c_int,
    root: unsafe extern "C" fn(Display) -> c_ulong,
    keysym: unsafe extern "C" fn(*const c_char) -> c_ulong,
    keycode: unsafe extern "C" fn(Display, c_ulong) -> u8,
    grab: unsafe extern "C" fn(Display, c_int, c_uint, c_ulong, c_int, c_int, c_int) -> c_int,
    ungrab: unsafe extern "C" fn(Display, c_int, c_uint, c_ulong) -> c_int,
    sync: unsafe extern "C" fn(Display, c_int) -> c_int,
    pending: unsafe extern "C" fn(Display) -> c_int,
    next: unsafe extern "C" fn(Display, *mut XEvent) -> c_int,
    error: unsafe extern "C" fn(Option<unsafe extern "C" fn(Display, *mut c_void) -> c_int>) -> Option<unsafe extern "C" fn(Display, *mut c_void) -> c_int>,
}
#[repr(C)]
union XEvent { kind: c_int, key: std::mem::ManuallyDrop<XKeyEvent>, pad: [c_ulong; 24] }
#[repr(C)]
struct XKeyEvent { kind: c_int, serial: c_ulong, send_event: c_int, display: Display,
    window: c_ulong, root: c_ulong, subwindow: c_ulong, time: c_ulong,
    x: c_int, y: c_int, x_root: c_int, y_root: c_int, state: c_uint, keycode: c_uint, same_screen: c_int }
struct X11Grab { library: *mut c_void, api: Xlib, display: Display, root: c_ulong, keycode: u8, modifiers: u32 }
fn variants(modifiers: u32) -> [u32; 4] { [modifiers, modifiers | 2, modifiers | 16, modifiers | 18] }
fn x_modifiers(modifiers: &[String]) -> u32 {
    modifiers.iter().fold(0, |mask, name| mask | match name.as_str() { "shift" => 1, "control" | "primary" | "ctrl" => 4, "alt" => 8, "super" | "meta" => 64, _ => 0 })
}
impl X11Grab {
    fn open(accelerator: &str) -> Result<Self, String> {
        let (mods, key) = parts(accelerator)?; let key = CString::new(key).map_err(|_| "Invalid shortcut key")?;
        unsafe {
            let library = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if library.is_null() { return Err("X11 library is unavailable".into()); }
            macro_rules! load { ($name:literal) => {{
                let pointer = libc::dlsym(library, concat!($name, "\0").as_ptr().cast());
                if pointer.is_null() { libc::dlclose(library); return Err(format!("Missing X11 function {}", $name)); }
                std::mem::transmute_copy(&pointer)
            }}; }
            let api = Xlib { open: load!("XOpenDisplay"), close: load!("XCloseDisplay"), root: load!("XDefaultRootWindow"),
                keysym: load!("XStringToKeysym"), keycode: load!("XKeysymToKeycode"), grab: load!("XGrabKey"),
                ungrab: load!("XUngrabKey"), sync: load!("XSync"), pending: load!("XPending"), next: load!("XNextEvent"), error: load!("XSetErrorHandler") };
            let display = (api.open)(std::ptr::null());
            if display.is_null() { libc::dlclose(library); return Err("Cannot connect to X11".into()); }
            let root = (api.root)(display); let keycode = (api.keycode)(display, (api.keysym)(key.as_ptr()));
            let grab = Self { library, api, display, root, keycode, modifiers: x_modifiers(&mods) };
            if keycode == 0 { return Err("Shortcut key is not available on this keyboard".into()); }
            GRAB_FAILED.store(false, Ordering::SeqCst);
            let previous = (api.error)(Some(x_error));
            for variant in variants(grab.modifiers) { (api.grab)(display, keycode.into(), variant, root, 0, 1, 1); }
            (api.sync)(display, 0); (api.error)(previous);
            if GRAB_FAILED.load(Ordering::SeqCst) { return Err("Shortcut is already assigned to another application".into()); }
            Ok(grab)
        }
    }
    fn poll(&mut self) -> Vec<u32> {
        let mut timestamps = Vec::new();
        unsafe { while (self.api.pending)(self.display) > 0 {
            let mut event = XEvent { pad: [0; 24] }; (self.api.next)(self.display, &mut event);
            if event.kind == 2 { timestamps.push(event.key.time as u32); }
        } }
        timestamps
    }
}
impl Drop for X11Grab {
    fn drop(&mut self) { unsafe {
        if self.keycode != 0 { for variant in variants(self.modifiers) { (self.api.ungrab)(self.display, self.keycode.into(), variant, self.root); } }
        (self.api.sync)(self.display, 0); (self.api.close)(self.display); libc::dlclose(self.library);
    } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portal_trigger_and_x11_masks_preserve_legacy_accelerators() {
        assert_eq!(trigger(DEFAULT).unwrap(), "SHIFT+LOGO+space");
        assert_eq!(trigger(CLIPBOARD_DEFAULT).unwrap(), "LOGO+m");
        assert_eq!(trigger("<Primary><Alt>F12").unwrap(), "CTRL+ALT+F12");
        assert_eq!(x_modifiers(&parts("<Control><Super>space").unwrap().0), 4 | 64);
        assert_eq!(variants(64), [64, 66, 80, 82]);
        for invalid in ["", "space", "<Unknown>x", "<Super", "<Super>", "<Super>a b", "<Super>a\nb"] { assert!(trigger(invalid).is_err(), "{invalid}"); }
        assert_eq!(configured(&serde_json::json!({"hotkey":"bad"})), DEFAULT);
        assert_eq!(configured(&serde_json::json!({"hotkey":"<Alt>F12"})), "<Alt>F12");
        assert_eq!(configured_clipboard(&serde_json::json!({})), Some(CLIPBOARD_DEFAULT.to_string()));
        assert_eq!(configured_clipboard(&serde_json::json!({"clipboard_hotkey_enabled":false})), None);
    }
    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn x11_grab_detects_conflict_and_releases_on_drop() {
        assert_eq!(std::env::var("GDK_BACKEND").as_deref(), Ok("x11"), "run on the isolated Xvfb test display");
        let first = X11Grab::open("<Control><Alt>F11").expect("first X11 registration");
        assert!(X11Grab::open("<Control><Alt>F11").is_err(), "conflicting shortcut must fail");
        drop(first);
        let mut replacement = X11Grab::open("<Control><Alt>F11").expect("registration released");
        assert!(replacement.poll().is_empty());
    }
}

#[cfg(test)]
mod portal_tests {
    use super::*;
    fn pump_until(condition: impl Fn()->bool) {
        let context=glib::MainContext::ref_thread_default();let started=std::time::Instant::now();
        while !condition() {
            while context.pending(){context.iteration(false);}
            assert!(started.elapsed()<Duration::from_secs(5),"mock portal timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    #[ignore = "requires a graphical GTK session and private session bus"]
    fn portal_session_binding_activation_cancellation_and_close_are_compatible() {
        assert!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default().contains("/tmp/"),"run inside the isolated test bus");
        let bus=gio::bus_get_sync(gio::BusType::Session,None::<&gio::Cancellable>).unwrap();
        let owned=bus.call_sync(Some("org.freedesktop.DBus"),"/org/freedesktop/DBus","org.freedesktop.DBus","RequestName",
            Some(&(PORTAL,4u32).to_variant()),None,gio::DBusCallFlags::NONE,1000,None::<&gio::Cancellable>).unwrap();
        assert_eq!(owned.child_get::<u32>(0),1,"mock must own the portal name before registration");
        let info=gio::DBusNodeInfo::for_xml(r#"<node><interface name="org.freedesktop.portal.GlobalShortcuts">
          <method name="CreateSession"><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
          <method name="BindShortcuts"><arg type="o" direction="in"/><arg type="a(sa{sv})" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
          <signal name="Activated"><arg type="o"/><arg type="s"/><arg type="t"/><arg type="a{sv}"/></signal>
        </interface></node>"#).unwrap();
        let interface=info.lookup_interface(INTERFACE).unwrap();
        let calls=Rc::new(RefCell::new(Vec::new()));let mode=Rc::new(Cell::new(0u32));
        let request_closed=Rc::new(RefCell::new(Vec::<String>::new()));
        let request_registrations=Rc::new(RefCell::new(Vec::new()));
        let session_tokens=Rc::new(RefCell::new(Vec::<String>::new()));
        let bindings=Rc::new(RefCell::new(Vec::<Vec<(String,String)>>::new()));
        let session_path="/org/freedesktop/portal/desktop/session/mock/snapx";
        let calls_for_method=calls.clone();let mode_for_method=mode.clone();
        let closed_requests=request_closed.clone();let registrations=request_registrations.clone();let tokens=session_tokens.clone();let requested_bindings=bindings.clone();
        let registration=bus.register_object(PATH,&interface).method_call(move |connection,sender,_,_,method,parameters,invocation| {
            calls_for_method.borrow_mut().push(method.to_string());
            let options=parameters.child_value(if method=="CreateSession"{0}else{3}).get::<HashMap<String,glib::Variant>>().unwrap();
            let token=options.get("handle_token").unwrap().str().unwrap();
            let sender=sender.unwrap().trim_start_matches(':').replace('.',"_");
            let response_path=format!("{PATH}/request/{sender}/{token}");
            let request_info=gio::DBusNodeInfo::for_xml(r#"<node><interface name="org.freedesktop.portal.Request"><method name="Close"/></interface></node>"#).unwrap();
            let closed=closed_requests.clone();let closed_path=response_path.clone();
            let request=connection.register_object(&response_path,&request_info.lookup_interface("org.freedesktop.portal.Request").unwrap())
                .method_call(move |_,_,_,_,method,_,invocation|{assert_eq!(method,"Close");closed.borrow_mut().push(closed_path.clone());invocation.return_value(None);}).build().unwrap();
            registrations.borrow_mut().push(request);
            invocation.return_value(Some(&(glib::variant::ObjectPath::try_from(response_path.as_str()).unwrap(),).to_variant()));
            let values=if method=="CreateSession" {
                assert_eq!(parameters.type_().as_str(),"(a{sv})");
                tokens.borrow_mut().push(options["session_handle_token"].str().unwrap().to_string());
                HashMap::from([("session_handle".to_string(),session_path.to_variant())])
            }else{
                assert_eq!(parameters.type_().as_str(),"(oa(sa{sv})sa{sv})");
                assert_eq!(parameters.child_value(0).str(),Some(session_path));
                let shortcuts=parameters.child_value(1).get::<Vec<(String,HashMap<String,glib::Variant>)>>().unwrap();
                let requested:Vec<(String,String)>=shortcuts.iter().map(|(id,properties)|(id.clone(),properties["preferred_trigger"].str().unwrap_or_default().to_string())).collect();
                assert!(requested.len()<=2);
                requested_bindings.borrow_mut().push(requested.clone());
                let returned=requested.into_iter().map(|(id,trigger)|(id,HashMap::from([("trigger_description",trigger.to_variant())]))).collect::<Vec<_>>();
                HashMap::from([("shortcuts".to_string(),returned.to_variant())])
            };
            let connection=connection.clone();let mode=mode_for_method.get();
            if mode==4{return;}
            glib::idle_add_local_once(move || {
                let response=if mode==3 {("malformed",).to_variant()}else{(mode,values).to_variant()};
                connection.emit_signal(None,&response_path,"org.freedesktop.portal.Request","Response",Some(&response)).unwrap();
            });
        }).build().unwrap();
        let closed=Rc::new(Cell::new(false));let closed_method=closed.clone();
        let session_info=gio::DBusNodeInfo::for_xml(r#"<node><interface name="org.freedesktop.portal.Session"><method name="Close"/></interface></node>"#).unwrap();
        let session=bus.register_object(session_path,&session_info.lookup_interface("org.freedesktop.portal.Session").unwrap())
            .method_call(move |_,_,_,_,method,_,invocation| {assert_eq!(method,"Close");closed_method.set(true);invocation.return_value(None);}).build().unwrap();
        let pressed=Rc::new(RefCell::new(None::<ActivationEvent>));let pressed_callback=pressed.clone();
        let hotkey=Hotkey::start(DEFAULT,Some(CLIPBOARD_DEFAULT.to_string()),move |event| { pressed_callback.replace(Some(event)); });
        pump_until(||hotkey._state.bound.borrow().is_some());
        assert!(hotkey._state.clipboard_bound.get(),"the mock portal bound both shortcuts");
        assert_eq!(*bindings.borrow(), vec![vec![
            (ID.to_string(),"SHIFT+LOGO+space".to_string()),
            (CLIPBOARD_ID.to_string(),"LOGO+m".to_string())]]);
        assert_eq!(*calls.borrow(),["CreateSession","BindShortcuts"]);
        let options=HashMap::<String,glib::Variant>::new();
        let clipboard_options=HashMap::from([("activation_token".to_string(),"token-43".to_variant())]);
        let panel_options=HashMap::from([("activation_token".to_string(),"token-42".to_variant())]);
        let wrong=glib::variant::ObjectPath::try_from("/wrong/session").unwrap();
        bus.emit_signal(None,PATH,INTERFACE,"Activated",Some(&(wrong,ID,10u64,options.clone()).to_variant())).unwrap();
        let correct=glib::variant::ObjectPath::try_from(session_path).unwrap();
        bus.emit_signal(None,PATH,INTERFACE,"Activated",Some(&(correct.clone(),"different",11u64,options.clone()).to_variant())).unwrap();
        bus.emit_signal(None,PATH,INTERFACE,"Activated",Some(&(correct.clone(),CLIPBOARD_ID,43u64,clipboard_options).to_variant())).unwrap();
        pump_until(||pressed.borrow().as_ref().is_some_and(|event| event.target==Activation::Clipboard && event.timestamp==43));
        assert_eq!(pressed.borrow().as_ref().and_then(|event| event.token.as_deref()), Some("token-43"));
        bus.emit_signal(None,PATH,INTERFACE,"Activated",Some(&(correct,ID,42u64,panel_options).to_variant())).unwrap();
        pump_until(||pressed.borrow().as_ref().is_some_and(|event| event.target==Activation::Panel && event.timestamp==42));
        assert_eq!(pressed.borrow().as_ref().and_then(|event| event.token.as_deref()), Some("token-42"));
        drop(hotkey);pump_until(||closed.get());
        // Cancelled and malformed CreateSession responses must not bind or activate anything.
        for response in [1u32,3] {
            calls.borrow_mut().clear();mode.set(response);
            let hotkey=Hotkey::start(DEFAULT,None,|_|panic!("cancelled portal cannot activate"));
            pump_until(||!calls.borrow().is_empty());
            let deadline=std::time::Instant::now()+Duration::from_millis(80);
            pump_until(||std::time::Instant::now()>=deadline);
            assert_eq!(*calls.borrow(),["CreateSession"]);assert!(hotkey._state.session.borrow().is_none());
            drop(hotkey);
        }
        mode.set(4);calls.borrow_mut().clear();
        let delayed=Hotkey::start(DEFAULT,None,|_|panic!("dropped request cannot activate"));
        pump_until(||calls.borrow_mut().iter().any(|method|method=="CreateSession"));
        let pending_path=delayed._state.requests.borrow().iter().next().unwrap().clone();
        drop(delayed);pump_until(||request_closed.borrow().contains(&pending_path));
        mode.set(0);closed.set(false);
        let replacement=Hotkey::start(DEFAULT,None,|_|{});pump_until(||replacement._state.bound.borrow().is_some());
        assert_eq!(bindings.borrow().len(),2,"the disabled clipboard shortcut is not requested");
        assert_eq!(bindings.borrow()[1], vec![(ID.to_string(),"SHIFT+LOGO+space".to_string())]);
        let tokens=session_tokens.borrow();assert_eq!(tokens.iter().collect::<HashSet<_>>().len(),tokens.len(),"registrations must not reuse session tokens");drop(tokens);
        drop(replacement);pump_until(||closed.get());
        for request in request_registrations.borrow_mut().drain(..){bus.unregister_object(request).unwrap();}
        bus.unregister_object(registration).unwrap();bus.unregister_object(session).unwrap();
        bus.call_sync(Some("org.freedesktop.DBus"),"/org/freedesktop/DBus","org.freedesktop.DBus","ReleaseName",
            Some(&(PORTAL,).to_variant()),None,gio::DBusCallFlags::NONE,1000,None::<&gio::Cancellable>).unwrap();
    }
}
