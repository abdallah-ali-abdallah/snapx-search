// Native behind-window blur for GTK. Keep GDK's contentView and rendering layer
// intact: GDK sends its own drawing/input messages directly to that view.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>
#include <math.h>

@interface SnapxBackdropView : NSVisualEffectView
@property BOOL previousOpaque;
@property (copy) NSColor *previousBackground;
@end

@implementation SnapxBackdropView
- (NSView *)hitTest:(NSPoint)point { return nil; }
- (BOOL)acceptsFirstResponder { return NO; }
@end

static char backdrop_key;

int snapx_macos_backdrop_available(void) {
    return [NSThread isMainThread]
        && !NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
}

void snapx_macos_backdrop_remove(void *native_window) {
    if (native_window == NULL || ![NSThread isMainThread]) return;
    NSWindow *window = (__bridge NSWindow *)native_window;
    SnapxBackdropView *view = objc_getAssociatedObject(window, &backdrop_key);
    if (view == nil) return;
    [view removeFromSuperview];
    window.opaque = view.previousOpaque;
    window.backgroundColor = view.previousBackground;
    objc_setAssociatedObject(window, &backdrop_key, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

int snapx_macos_backdrop_configure_launcher(void *native_window, double radius) {
    if (native_window == NULL || ![NSThread isMainThread] || !isfinite(radius) || radius < 0) return 0;
    NSWindow *window = (__bridge NSWindow *)native_window;
    NSView *content = window.contentView;
    if (content == nil) return 0;
    if (window.styleMask & NSWindowStyleMaskTitled) {
        // GTK's set_decorated(false) only enables FullSizeContentView; it
        // retains a titled NSWindow and its native frame/bezel. The launcher
        // supplies its own chrome, so use a genuinely borderless window.
        snapx_macos_backdrop_remove(native_window);
        NSRect frame = window.frame;
        window.styleMask = NSWindowStyleMaskBorderless;
        [window setFrame:frame display:NO];
        if (window.contentView != content) return 0;
    }
    // Clip GTK and AppKit to the same outline. There is no separate inset
    // card/shadow on macOS; NSWindow supplies the one outer drop shadow.
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    content.layer.cornerRadius = radius;
    content.layer.masksToBounds = YES;
    window.opaque = NO;
    window.backgroundColor = NSColor.clearColor;
    [CATransaction commit];
    return 1;
}

int snapx_macos_backdrop_update(void *native_window, int enabled, int light,
                              double x, double y, double width, double height,
                              double radius) {
    if (native_window == NULL || ![NSThread isMainThread]) return 0;
    NSWindow *window = (__bridge NSWindow *)native_window;
    NSView *content = window.contentView;
    NSView *container = content.superview;
    if (content == nil || container == nil) return 0;
    if (!enabled || !snapx_macos_backdrop_available()) {
        snapx_macos_backdrop_remove(native_window);
        return 1;
    }
    if (!isfinite(x) || !isfinite(y) || !isfinite(width) || !isfinite(height)
        || width <= 0 || height <= 0 || !isfinite(radius) || radius < 0) return 0;

    SnapxBackdropView *view = objc_getAssociatedObject(window, &backdrop_key);
    if (view == nil || view.superview != container) {
        [view removeFromSuperview];
        view = [[SnapxBackdropView alloc] initWithFrame:NSZeroRect];
        view.previousOpaque = window.opaque;
        view.previousBackground = window.backgroundColor;
        view.material = NSVisualEffectMaterialHUDWindow;
        view.blendingMode = NSVisualEffectBlendingModeBehindWindow;
        view.state = NSVisualEffectStateActive;
        view.wantsLayer = YES;
        view.layer.masksToBounds = YES;
        // GDK draws into its contentView's own tile/Metal layer. A child blur
        // view cannot reliably sit behind that layer's contents. Put the
        // material behind the entire GDK view instead; keep the contentView,
        // its layer and all of GDK's private drawing/input entry points intact.
        [container addSubview:view positioned:NSWindowBelow relativeTo:content];
        objc_setAssociatedObject(window, &backdrop_key, view, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    NSRect frame = NSMakeRect(x, content.isFlipped ? y : NSHeight(content.bounds) - y - height,
                             width, height);
    frame = [content convertRect:frame toView:container];
    NSAppearanceName appearance = light ? NSAppearanceNameAqua : NSAppearanceNameDarkAqua;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    if (!NSEqualRects(view.frame, frame)) view.frame = frame;
    if (view.layer.cornerRadius != radius || view.maskImage == nil) {
        view.layer.cornerRadius = radius;
        // NSVisualEffectView's backdrop is composited outside its ordinary
        // layer. A layer cornerRadius alone does not clip that material.
        // Use AppKit's material mask as well, including the transparent corners.
        CGFloat size = MAX(1, radius * 2 + 1);
        NSImage *mask = [NSImage imageWithSize:NSMakeSize(size, size) flipped:NO
                               drawingHandler:^BOOL(NSRect rect) {
            [NSColor.whiteColor setFill];
            [[NSBezierPath bezierPathWithRoundedRect:rect xRadius:radius yRadius:radius] fill];
            return YES;
        }];
        mask.capInsets = NSEdgeInsetsMake(radius, radius, radius, radius);
        view.maskImage = mask;
    }
    if (![view.appearance.name isEqualToString:appearance])
        view.appearance = [NSAppearance appearanceNamed:appearance];
    window.opaque = NO;
    window.backgroundColor = NSColor.clearColor;
    [CATransaction commit];
    return 1;
}
