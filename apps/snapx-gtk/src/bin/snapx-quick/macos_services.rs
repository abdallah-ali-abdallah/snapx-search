//! macOS AppKit/UserNotifications/Carbon services.
//!
//! The Objective-C shim owns the NSStatusItem, SMAppService, UNUserNotificationCenter
//! and RegisterEventHotKey objects. Each native event schedules its own GTK action
//! after AppKit finishes dispatching the menu or hotkey callback.
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;

const EVENT_TOGGLE: i32 = 1;
const EVENT_SETTINGS: i32 = 2;
const EVENT_QUIT: i32 = 3;
const EVENT_CLIPBOARD: i32 = 5;
const EVENT_SEARCH: i32 = 6;
const EVENT_RESTART: i32 = 7;
const STATUS_ICON: &[u8] = include_bytes!("../../../../../app/data/snapx-status-template.png");

thread_local! {
    static APPLICATION: std::cell::RefCell<glib::WeakRef<gtk::Application>> = Default::default();
}
static STATUS_ITEM: AtomicBool = AtomicBool::new(false);

struct HotkeyBindings {
    panel: Option<String>,
    clipboard: Option<String>,
}
static HOTKEY_BINDINGS: std::sync::Mutex<HotkeyBindings> = std::sync::Mutex::new(HotkeyBindings { panel: None, clipboard: None });

extern "C" {
    fn snapx_configure_accessory_app() -> i32;
    fn snapx_activation_policy() -> i32;
    fn snapx_install_status_item(icon: *const u8, icon_len: usize) -> i32;
    fn snapx_login_item_set(enabled: i32, error: *mut std::os::raw::c_char, capacity: usize) -> i32;
    fn snapx_login_item_status() -> i32;
    fn snapx_notify(
        title: *const std::os::raw::c_char,
        body: *const std::os::raw::c_char,
        completion: NotifyCompletion,
    ) -> i32;
    fn snapx_register_hotkey(keycode: u32, modifiers: u32, event: i32) -> i32;
    fn snapx_unregister_hotkey(event: i32);
    fn snapx_poll_hotkeys();
    fn snapx_activate_app();
    fn snapx_present_window(title: *const std::os::raw::c_char);
    fn snapx_present_main_window();
}

#[cfg(test)]
extern "C" {
    fn snapx_notifications_available() -> i32;
    fn snapx_notification_center_uses() -> i32;
}

/// Test-only view of the bundle guard without exposing the raw C symbol.
#[cfg(test)]
pub(super) fn notifications_available_for_test() -> i32 {
    unsafe { snapx_notifications_available() }
}

/// Test-only view of the UNUserNotificationCenter access counter.
#[cfg(test)]
pub(super) fn notification_center_uses_for_test() -> i32 {
    unsafe { snapx_notification_center_uses() }
}

type NotifyCompletion = extern "C" fn(i32, *const std::os::raw::c_char);

/// Map a UserNotifications completion to the failure text we log. Success is
/// ignored (`None`), and a null/empty failure message becomes the generic text.
pub(super) fn notification_failure_message(result: i32, message: *const std::os::raw::c_char) -> Option<String> {
    if result != 0 {
        return None;
    }
    let message = if message.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(message) }.to_string_lossy().into_owned()
    };
    Some(if message.is_empty() { "macOS did not deliver the notification".to_string() } else { message })
}

/// UserNotifications calls this on its own queue after authorization/delivery.
/// It never blocks GTK: a failure is marshalled to the main context and logged.
extern "C" fn notification_completed(result: i32, message: *const std::os::raw::c_char) {
    let Some(message) = notification_failure_message(result, message) else {
        return;
    };
    // `idle_add_once` schedules on the default GTK context without waiting for
    // the main loop, so a denial never blocks UserNotifications' callback queue.
    glib::idle_add_once(move || eprintln!("Snapx notification: {message}"));
}

/// Convert the shared GTK accelerator syntax to Carbon's virtual key codes.
fn carbon_hotkey(accelerator: &str) -> Result<(u32, u32), String> {
    let (names, key) = crate::global_shortcut::parts(accelerator)?;
    let modifiers = names.iter().fold(0_u32, |mask, name| mask | match name.as_str() {
        "shift" => 1 << 9,
        "control" | "ctrl" => 1 << 12,
        "primary" | "super" | "meta" => 1 << 8,
        "alt" => 1 << 11,
        _ => unreachable!("the shared parser validates modifiers"),
    });
    let keycode = match key.to_ascii_lowercase().as_str() {
        "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6,
        "x" => 7, "c" => 8, "v" => 9, "b" => 11, "q" => 12, "w" => 13, "e" => 14,
        "r" => 15, "y" => 16, "t" => 17, "1" => 18, "2" => 19, "3" => 20, "4" => 21,
        "6" => 22, "5" => 23, "equal" | "=" => 24, "9" => 25, "7" => 26, "minus" | "-" => 27,
        "8" => 28, "0" => 29, "bracketright" | "]" => 30, "o" => 31, "u" => 32,
        "bracketleft" | "[" => 33, "i" => 34, "p" => 35, "return" | "enter" => 36,
        "l" => 37, "j" => 38, "apostrophe" | "'" => 39, "k" => 40, "semicolon" | ";" => 41,
        "backslash" | "\\" => 42, "comma" | "," => 43, "slash" | "/" => 44, "n" => 45,
        "m" => 46, "period" | "." => 47, "tab" => 48, "space" => 49, "grave" | "`" => 50,
        "backspace" => 51, "escape" | "esc" => 53, "delete" => 117,
        "f1" => 122, "f2" => 120, "f3" => 99, "f4" => 118, "f5" => 96, "f6" => 97,
        "f7" => 98, "f8" => 100, "f9" => 101, "f10" => 109, "f11" => 103, "f12" => 111,
        "left" => 123, "right" => 124, "down" => 125, "up" => 126,
        _ => return Err(format!("Unsupported macOS shortcut key: {key}")),
    };
    Ok((keycode, modifiers))
}

pub(super) fn hotkeys_enabled(settings: &serde_json::Value) -> bool {
    snapx::launcher_runtime::setup::SetupRecord::restore_macos_shortcut(settings)
}

pub(super) fn search_hotkey_registered() -> bool {
    HOTKEY_BINDINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).panel.is_some()
}

fn register_hotkey(accelerator: &str, event: i32) -> Result<(), String> {
    let (keycode, modifiers) = carbon_hotkey(accelerator)?;
    if unsafe { snapx_register_hotkey(keycode, modifiers, event) } == 0 {
        return Err(format!("Shortcut {accelerator} could not be registered. It may be in use by another app."));
    }
    Ok(())
}

/// Register the search shortcut and return a warning if the optional clipboard shortcut failed.
pub(super) fn configure_hotkeys(panel: &str, clipboard: Option<&str>) -> Result<Option<String>, String> {
    let mut bindings = HOTKEY_BINDINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // Free the old clipboard binding first so the user can reuse its key for search in the same save.
    let previous_clipboard = if clipboard.is_none() {
        unsafe { snapx_unregister_hotkey(EVENT_CLIPBOARD); }
        bindings.clipboard.take()
    } else {
        None
    };
    if let Err(error) = register_hotkey(panel, EVENT_TOGGLE) {
        if let Some(accelerator) = previous_clipboard {
            if register_hotkey(&accelerator, EVENT_CLIPBOARD).is_ok() {
                bindings.clipboard = Some(accelerator);
            }
        }
        return Err(error);
    }
    bindings.panel = Some(panel.to_string());
    if let Some(accelerator) = clipboard {
        match register_hotkey(accelerator, EVENT_CLIPBOARD) {
            Ok(()) => bindings.clipboard = Some(accelerator.to_string()),
            Err(error) => return Ok(Some(error)),
        }
    }
    Ok(None)
}

/// Apply bindings and restore the previous ones if the settings write fails.
pub(super) fn save_hotkeys(
    panel: &str,
    clipboard: Option<&str>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<Option<String>, String> {
    let previous = {
        let bindings = HOTKEY_BINDINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (bindings.panel.clone(), bindings.clipboard.clone())
    };
    let message = configure_hotkeys(panel, clipboard)?;
    if let Err(error) = save() {
        shutdown();
        if let Some(panel) = previous.0 {
            let _ = configure_hotkeys(&panel, previous.1.as_deref());
        }
        return Err(error);
    }
    Ok(message)
}

/// Enable the configured shortcut from setup or the command line.
pub(super) fn enable_hotkeys(panel: &str, clipboard: Option<&str>) -> Result<String, String> {
    let changes = serde_json::Map::from_iter([
        ("hotkey".into(), serde_json::json!(panel)),
        ("macos_hotkey_enabled".into(), serde_json::json!(true)),
    ]);
    let message = save_hotkeys(panel, clipboard, || {
        snapx::launcher_runtime::settings_store::update(&snapx::paths::settings_file(), changes)
            .map_err(|error| format!("Could not save shortcut: {error}"))
    })?;
    Ok(match message {
        Some(error) => format!("Search shortcut registered. {error}"),
        None => "Shortcut registered.".into(),
    })
}

pub(super) fn present_main_window() {
    unsafe { snapx_present_main_window(); }
}

/// Center, raise and activate a GTK window after GTK maps it. Accessory apps
/// otherwise leave standalone windows at GTK's offscreen parking origin.
pub(super) fn present_window(title: &str) {
    let Ok(title) = std::ffi::CString::new(title) else { return };
    unsafe { snapx_present_window(title.as_ptr()); }
}

/// Called by the Objective-C status item and Carbon hotkeys.
#[no_mangle]
pub extern "C" fn snapx_status_event(event: i32) {
    // Both AppKit target/actions and Carbon handlers run on the GTK thread.
    // Never invoke GTK while AppKit is tracking a menu, and never collapse
    // separate clicks into a single atomic slot. DEFAULT priority also avoids
    // waiting behind GTK's resize/redraw work before responding to a click.
    APPLICATION.with(|application| {
        let app = application.borrow().clone();
        glib::idle_add_local_full(glib::Priority::DEFAULT, move || {
            if let Some(app) = app.upgrade() {
                match event {
                    EVENT_TOGGLE => app.activate(),
                    EVENT_SEARCH => app.activate_action("search", None),
                    EVENT_SETTINGS => {
                        unsafe { snapx_activate_app(); }
                        app.activate_action("settings", None);
                    }
                    EVENT_QUIT => app.quit(),
                    EVENT_RESTART => app.activate_action("restart", None),
                    EVENT_CLIPBOARD => app.activate_action("clipboard-search", None),
                    _ => {}
                }
            }
            glib::ControlFlow::Break
        });
    });
}

pub(super) fn start(app: gtk::Application) {
    APPLICATION.with(|application| *application.borrow_mut() = app.downgrade());
    unsafe {
        if snapx_configure_accessory_app() == 0 {
            eprintln!("Snapx: AppKit could not enable menu-bar-only mode");
        }
        let item = snapx_install_status_item(STATUS_ICON.as_ptr(), STATUS_ICON.len()) != 0;
        STATUS_ITEM.store(item, Ordering::Release);
        if !item {
            eprintln!("Snapx status item: AppKit did not create the item");
        }
        // Notifications are authorized lazily on the first notify. Touching
        // UNUserNotificationCenter before the app is packaged crashes.
    }
    glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
        unsafe { snapx_poll_hotkeys(); }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_login_registration_can_still_be_enabled() {
        use super::super::login_settings::Status;
        assert_eq!(login_status_from_native(3), Ok(Status::Disabled));
        assert_eq!(login_status_from_native(0), Ok(Status::Disabled));
        assert!(login_status_from_native(4).is_err());
    }

    #[test]
    fn only_preexisting_or_explicitly_enabled_shortcuts_are_restored() {
        use serde_json::json;
        for settings in [json!({}), json!({"setup":{"status":"deferred"}}), json!({"setup":{"status":"complete"}})] {
            assert!(!hotkeys_enabled(&settings), "{settings}");
        }
        for settings in [json!({"roots":["/legacy"]}), json!({"setup":{"status":"complete","flow_revision":1}}), json!({"hotkey":"<Alt>F12"}), json!({"macos_hotkey_enabled":true})] {
            assert!(hotkeys_enabled(&settings), "{settings}");
        }
    }

    #[test]
    fn carbon_hotkeys_match_the_configured_defaults() {
        assert_eq!(carbon_hotkey(crate::global_shortcut::DEFAULT), Ok((49, (1 << 9) | (1 << 8))));
        assert_eq!(carbon_hotkey(crate::global_shortcut::CLIPBOARD_DEFAULT), Ok((46, 1 << 8)));
        assert_eq!(carbon_hotkey("<Alt>F12"), Ok((111, 1 << 11)));
        assert_eq!(carbon_hotkey("<Primary><Control>k"), Ok((40, (1 << 8) | (1 << 12))));
    }

    #[test]
    fn carbon_hotkeys_reject_unmappable_keys() {
        assert!(carbon_hotkey("<Super>not-a-key").is_err());
        assert!(carbon_hotkey("space").is_err());
    }
}

pub(super) fn notify(title: &str, body: &str) -> Result<(), String> {
    let title = std::ffi::CString::new(title).map_err(|_| "notification title contains NUL".to_string())?;
    let body = std::ffi::CString::new(body).map_err(|_| "notification body contains NUL".to_string())?;
    // The C shim refuses to touch UNUserNotificationCenter outside a packaged
    // .app, so this is a synchronous, crash-free "unavailable" result there.
    let accepted = unsafe { snapx_notify(title.as_ptr(), body.as_ptr(), notification_completed) };
    if accepted == 0 {
        Err("macOS notifications are unavailable outside a packaged Snapx.app".into())
    } else {
        // Authorization and delivery complete asynchronously; `Ok` means the
        // request was accepted, and `notification_completed` logs a denial or
        // delivery failure without blocking the GTK loop.
        Ok(())
    }
}

pub(super) fn set_login_item(enabled: bool) -> Result<(), String> {
    let mut buffer = [0 as std::os::raw::c_char; 512];
    let ok = unsafe { snapx_login_item_set(i32::from(enabled), buffer.as_mut_ptr(), buffer.len()) };
    if ok == 0 {
        let message = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned();
        return Err(if message.is_empty() { "login item update failed".into() } else { message });
    }
    Ok(())
}

/// Explicit removal is required here: toggling RequiresApproval would register
/// the login item instead of removing it during uninstall.
pub(super) fn unregister_login_item() -> Result<(), String> {
    match unsafe { snapx_login_item_status() } {
        1 | 2 => set_login_item(false),
        _ => Ok(()),
    }
}

pub(super) fn login_item_status() -> Result<super::login_settings::Status, String> {
    login_status_from_native(unsafe { snapx_login_item_status() })
}

fn login_status_from_native(status: i32) -> Result<super::login_settings::Status, String> {
    use super::login_settings::Status;
    match status {
        // NotFound is recoverable: registration may not exist yet (or may
        // refer to an older bundle). Keep the switch usable so Save can
        // attempt registration and report any actual registration error.
        0 | 3 => Ok(Status::Disabled),
        1 => Ok(Status::Enabled),
        2 => Ok(Status::RequiresApproval),
        _ => Err("macOS returned an unknown login item status.".into()),
    }
}

#[cfg(all(test, feature = "macos-ui-tests"))]
#[path = "macos_status_menu_tests.rs"]
pub(super) mod status_menu_tests;

pub(super) fn shutdown() {
    unsafe { snapx_unregister_hotkey(0); }
    let mut bindings = HOTKEY_BINDINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    bindings.panel = None;
    bindings.clipboard = None;
}

pub(super) fn status_json() -> serde_json::Value {
    let login_status = unsafe { snapx_login_item_status() };
    let (panel, clipboard) = {
        let bindings = HOTKEY_BINDINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (bindings.panel.clone(), bindings.clipboard.clone())
    };
    serde_json::json!({
        "status_item": STATUS_ITEM.load(Ordering::Acquire),
        "activation_policy": match unsafe { snapx_activation_policy() } {
            0 => "regular",
            1 => "accessory",
            2 => "prohibited",
            _ => "unavailable",
        },
        "hotkey": panel.is_some(),
        "hotkey_binding": panel,
        "clipboard_hotkey": clipboard.is_some(),
        "clipboard_hotkey_binding": clipboard,
        "login_item": login_status == 1,
        "login_item_status": match login_status {
            0 => "not_registered",
            1 => "enabled",
            2 => "requires_approval",
            3 => "not_found",
            _ => "unknown",
        },
    })
}
