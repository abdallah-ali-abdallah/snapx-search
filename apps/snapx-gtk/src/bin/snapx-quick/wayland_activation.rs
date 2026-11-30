//! Wayland activation-token handoff to GTK/GDK.
//!
//! GTK4 does not expose the Wayland setter in its Rust bindings, so call the GDK symbol
//! that carries the xdg-activation token into the next toplevel presentation. X11 uses the
//! existing timestamp path instead.

use std::ffi::{CString, c_char, c_void};

use gtk4::{self as gtk};
use gtk4::prelude::*;

pub fn apply(window: &impl IsA<gtk::Window>, token: Option<&str>) {
    let Some(token) = token.filter(|token| !token.is_empty()) else { return };
    let Some(display) = gtk::gdk::Display::default() else { return };
    if !display.type_().name().contains("Wayland") {
        return;
    }
    let Ok(token) = CString::new(token) else { return };
    unsafe {
        let library = libc::dlopen(c"libgtk-4.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if library.is_null() {
            return;
        }
        let symbol = libc::dlsym(library, c"gdk_wayland_display_set_startup_notification_id".as_ptr());
        if !symbol.is_null() {
            let set: unsafe extern "C" fn(*mut c_void, *const c_char) = std::mem::transmute_copy(&symbol);
            let display_ptr: *mut c_void = display.as_ptr().cast();
            set(display_ptr, token.as_ptr());
        }
        libc::dlclose(library);
    }
    // Keep the window alive for the caller; the token is consumed by the following present.
    let _ = window;
}
