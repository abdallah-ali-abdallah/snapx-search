//! AppKit backdrop lifecycle. All native objects stay in the Objective-C shim,
//! and all access runs on GTK's main thread. GDK retains its original content view.
use gtk4::{self as gtk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
};

use super::appearance::Preferences;

extern "C" {
    fn snapx_macos_backdrop_available() -> i32;
    fn snapx_macos_backdrop_configure_launcher(window: *mut c_void, radius: f64) -> i32;
    fn snapx_macos_backdrop_update(
        window: *mut c_void,
        enabled: i32,
        light: i32,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: f64,
    ) -> i32;
    fn snapx_macos_backdrop_remove(window: *mut c_void);
}

#[derive(Clone)]
struct Surface {
    window: glib::WeakRef<gtk::Window>,
    target: glib::WeakRef<gtk::Widget>,
    radius: f64,
}

thread_local! {
    static STYLE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static SURFACES: RefCell<Vec<Surface>> = const { RefCell::new(Vec::new()) };
}

fn native_window(window: &gtk::Window) -> Option<*mut c_void> {
    let surface = window.surface()?;
    if !surface.type_().name().starts_with("GdkMacos") {
        return None;
    }
    // This public GDK entry point exists since GTK 4.8. Runtime lookup keeps
    // older GTK installations working with the solid fallback.
    unsafe {
        let symbol = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"gdk_macos_surface_get_native_window".as_ptr(),
        );
        if symbol.is_null() {
            return None;
        }
        let get: unsafe extern "C" fn(*mut gtk::gdk::ffi::GdkSurface) -> *mut c_void =
            std::mem::transmute(symbol);
        let native = get(surface.as_ptr());
        (!native.is_null()).then_some(native)
    }
}

pub(super) fn available() -> bool {
    unsafe {
        !libc::dlsym(
            libc::RTLD_DEFAULT,
            c"gdk_macos_surface_get_native_window".as_ptr(),
        )
        .is_null()
            && snapx_macos_backdrop_available() != 0
    }
}

impl Surface {
    fn update(&self) {
        let (Some(window), Some(target)) = (self.window.upgrade(), self.target.upgrade()) else {
            return;
        };
        let Some(native) = native_window(&window) else {
            return;
        };
        if window.has_css_class("quick-window")
            && unsafe { snapx_macos_backdrop_configure_launcher(native, self.radius) } == 0
        {
            window.add_css_class("macos-backdrop-unavailable");
            return;
        }
        let (enabled, light) = STYLE.with(Cell::get);
        let bounds = target.compute_bounds(&window);
        let bounds = bounds.unwrap_or_else(|| gtk::graphene::Rect::new(0.0, 0.0, 0.0, 0.0));
        let ok = unsafe {
            snapx_macos_backdrop_update(
                native,
                enabled.into(),
                light.into(),
                bounds.x().into(),
                bounds.y().into(),
                bounds.width().into(),
                bounds.height().into(),
                self.radius,
            ) != 0
        };
        if ok {
            window.remove_css_class("macos-backdrop-unavailable");
        } else {
            window.add_css_class("macos-backdrop-unavailable");
        }
    }

    fn after_layout(&self) {
        let surface = self.clone();
        glib::idle_add_local_once(move || surface.update());
    }
}

pub(super) fn install(window: &impl IsA<gtk::Window>, target: &impl IsA<gtk::Widget>, radius: f64) {
    let window = window.as_ref();
    let surface = Surface {
        window: window.downgrade(),
        target: target.as_ref().downgrade(),
        radius,
    };
    SURFACES.with(|surfaces| surfaces.borrow_mut().push(surface.clone()));
    let realized = surface.clone();
    window.connect_realize(move |window| {
        if let Some(native) = window.surface() {
            let resized = realized.clone();
            native.connect_layout(move |_, _, _| resized.after_layout());
        }
        realized.after_layout();
    });
    window.connect_map(move |_| surface.after_layout());
    window.connect_unrealize(|window| {
        if let Some(native) = native_window(window) {
            unsafe {
                snapx_macos_backdrop_remove(native);
            }
        }
    });
}

pub(super) fn set_style(preferences: Preferences, light: bool, supported: bool) {
    STYLE.with(|style| {
        style.set((
            supported && preferences.transparency > 0 && preferences.glass_strength > 0,
            light,
        ))
    });
    let surfaces = SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        surfaces.retain(|surface| surface.window.upgrade().is_some());
        surfaces.clone()
    });
    for surface in surfaces {
        surface.update();
    }
}
