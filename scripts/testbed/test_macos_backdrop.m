// Display-dependent native contract test. Run using test_macos_backdrop.sh.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>
#include <gtk/gtk.h>
#include <gdk/macos/gdkmacos.h>
#include <assert.h>
#include <math.h>
#include <string.h>
#include <stdlib.h>

extern int snapx_macos_backdrop_available(void);
extern int snapx_macos_backdrop_configure_launcher(void *, double);
extern int snapx_macos_backdrop_update(void *, int, int, double, double, double, double, double);
extern void snapx_macos_backdrop_remove(void *);

static void pump(void) {
    for (int i = 0; i < 25; i++) {
        while (g_main_context_iteration(NULL, FALSE)) {}
        g_usleep(4000);
    }
}

static NSVisualEffectView *effect(NSView *content) {
    for (NSView *view in content.superview.subviews)
        if ([view isKindOfClass:NSClassFromString(@"SnapxBackdropView")]) return (NSVisualEffectView *)view;
    return nil;
}

static BOOL reduced_transparency(id object, SEL selector) {
    (void)object;
    (void)selector;
    return YES;
}

static void stable_transparent_backing(NSView *content) {
    // Scrolling changes opaque regions. A transparent root must not split
    // the IOSurface into moving opaque tiles with stale texture coordinates.
    if ([content.layer isKindOfClass:NSClassFromString(@"GdkMacosLayer")])
        assert(content.layer.sublayers.count > 0);
    for (CALayer *tile in content.layer.sublayers)
        assert(!tile.opaque);
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        int enabled = argc < 2 || strcmp(argv[1], "--no-effect") != 0;
        gtk_init();
        GtkCssProvider *css = gtk_css_provider_new();
        gtk_css_provider_load_from_string(css,
            "window.quick-window { background: transparent; } .panel { margin: 10px; border: 1px solid gray; border-radius: 20px; box-shadow: 0 5px 20px black; }");
        gtk_style_context_add_provider_for_display(gdk_display_get_default(), GTK_STYLE_PROVIDER(css), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
        GtkCssProvider *macos_css = gtk_css_provider_new();
        const char *css_path = getenv("SNAPX_MACOS_BACKDROP_CSS");
        assert(css_path != NULL);
        gtk_css_provider_load_from_path(macos_css, css_path);
        gtk_style_context_add_provider_for_display(gdk_display_get_default(), GTK_STYLE_PROVIDER(macos_css), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        GtkWidget *window = gtk_window_new();
        gtk_widget_add_css_class(window, "quick-window");
        gtk_window_set_default_size(GTK_WINDOW(window), 480, 320);
        gtk_window_set_decorated(GTK_WINDOW(window), FALSE);
        GtkWidget *button = gtk_button_new_with_label("GTK remains interactive above native glass");
        GtkWidget *panel = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_widget_add_css_class(panel, "panel");
        gtk_box_append(GTK_BOX(panel), button);
        gtk_window_set_child(GTK_WINDOW(window), panel);
        gtk_window_present(GTK_WINDOW(window));
        pump();
        NSWindow *native = (__bridge NSWindow *)gdk_macos_surface_get_native_window(GDK_MACOS_SURFACE(gtk_native_get_surface(GTK_NATIVE(window))));
        assert(native != nil);
        NSView *content = native.contentView;
        CALayer *layer = content.layer;
        // Reproduce the launcher contract, not an ordinary decorated window:
        // GTK's undecorated flag retains the native titled frame on macOS.
        assert(native.styleMask & NSWindowStyleMaskTitled);
        NSRect frame = native.frame;
        assert(snapx_macos_backdrop_configure_launcher((__bridge void *)native, 20));
        assert(!(native.styleMask & NSWindowStyleMaskTitled));
        assert(NSEqualRects(native.frame, frame));
        assert(native.contentView == content && content.layer == layer);
        assert(content.layer.masksToBounds && content.layer.cornerRadius == 20);
        assert(snapx_macos_backdrop_configure_launcher((__bridge void *)native, 20));
        assert(native.canBecomeKeyWindow);
        pump();
        graphene_rect_t panel_bounds;
        assert(gtk_widget_compute_bounds(panel, window, &panel_bounds));
        assert(panel_bounds.origin.x == 0 && panel_bounds.origin.y == 0);
        assert(panel_bounds.size.width == gtk_widget_get_width(window));
        assert(panel_bounds.size.height == gtk_widget_get_height(window));
        stable_transparent_backing(content);
        BOOL opaque = native.opaque;
        NSColor *background = native.backgroundColor;
        assert(!snapx_macos_backdrop_update(NULL, 1, 0, 0, 0, 10, 10, 0));
        assert(!snapx_macos_backdrop_update((__bridge void *)native, 1, 0, NAN, 0, 10, 10, 0)
               || !snapx_macos_backdrop_available());
        assert(snapx_macos_backdrop_update((__bridge void *)native, enabled, 0, 10, 20, 420, 260, 20));
        if (enabled && snapx_macos_backdrop_available()) {
            NSVisualEffectView *view = effect(content);
            assert(view != nil && view.superview == content.superview);
            assert(view.blendingMode == NSVisualEffectBlendingModeBehindWindow);
            assert(view.layer.cornerRadius == 20);
            assert(view.maskImage != nil && view.maskImage.capInsets.top == 20);
            assert([view hitTest:NSMakePoint(1, 1)] == nil);
            assert([view.appearance.name isEqual:NSAppearanceNameDarkAqua]);
            CGFloat y = content.isFlipped ? 20 : NSHeight(content.bounds) - 20 - 260;
            assert(NSEqualRects(view.frame, [content convertRect:NSMakeRect(10, y, 420, 260) toView:content.superview]));
            assert(!native.opaque);
            for (int i = 0; i < 5; i++) {
                assert(snapx_macos_backdrop_update((__bridge void *)native, 1, 1, 12, 15, 400 + i, 240, 12));
                gtk_button_set_label(GTK_BUTTON(button), i % 2 ? "Repaint after adding native blur" : "GTK render layer still works");
                gtk_window_set_default_size(GTK_WINDOW(window), 500 + i * 10, 340 + i * 5);
                pump();
                stable_transparent_backing(content);
                assert(effect(content) == view); // updates do not accumulate views
                assert(native.contentView == content && content.layer == layer);
                assert([view.appearance.name isEqual:NSAppearanceNameAqua]);
            }
        }
        for (int i = 0; i < 3; i++) {
            assert(snapx_macos_backdrop_update((__bridge void *)native, 0, 0, 0, 0, 0, 0, 0));
            assert(effect(content) == nil);
            assert(!(native.styleMask & NSWindowStyleMaskTitled));
            assert(native.opaque == opaque && [native.backgroundColor isEqual:background]);
            assert(snapx_macos_backdrop_update((__bridge void *)native, enabled, 0, 10, 10, 400, 240, 20));
            gtk_widget_set_visible(window, FALSE);
            pump();
            gtk_window_present(GTK_WINDOW(window));
            pump();
            assert(!(native.styleMask & NSWindowStyleMaskTitled));
        }
        // Mock the public accessibility query in this test process only;
        // never modify the user's system preference.
        Method query = class_getInstanceMethod(NSWorkspace.class, @selector(accessibilityDisplayShouldReduceTransparency));
        IMP original = method_setImplementation(query, (IMP)reduced_transparency);
        assert(!snapx_macos_backdrop_available());
        assert(snapx_macos_backdrop_update((__bridge void *)native, 1, 0, 10, 10, 400, 240, 20));
        assert(effect(content) == nil);
        assert(native.opaque == opaque && [native.backgroundColor isEqual:background]);
        method_setImplementation(query, original);
        snapx_macos_backdrop_remove((__bridge void *)native);
        snapx_macos_backdrop_remove((__bridge void *)native);
        assert(effect(content) == nil && native.contentView == content);
        gtk_window_destroy(GTK_WINDOW(window));
        pump();
        puts(enabled ? "PASS: borderless launcher frame, shared clipping, native backdrop geometry, mask, themes, stable transparent backing, GDK view/layer preservation, repaint/resize, input passthrough, off/on, reopen, Reduce Transparency and cleanup"
                     : "PASS: no-effect GTK lifecycle baseline");
    }
    return 0;
}
