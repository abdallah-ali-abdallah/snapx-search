// Host Quick Look in our own panel. QLPreviewPanel requires ownership of the
// AppKit responder chain, which belongs to GDK in the GTK launcher.
#import <AppKit/AppKit.h>
#import <QuickLookUI/QuickLookUI.h>
#include <string.h>

@interface SnapxQuickLook : NSObject <NSWindowDelegate>
@property (strong) NSWindow *panel;
@property (strong) QLPreviewView *view;
@end
@implementation SnapxQuickLook
- (void)windowWillClose:(NSNotification *)notification {
    self.view.previewItem = nil;
    [self.view close];
    self.view = nil;
    self.panel = nil;
}
@end

static SnapxQuickLook *preview;

void snapx_macos_quicklook_close(void) {
    if (![NSThread isMainThread] || !preview) return;
    [preview.panel close];
}

int snapx_macos_quicklook_open(const char *path) {
    if (![NSThread isMainThread] || !path) return 0;
    NSString *name = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:path length:strlen(path)];
    if (![[NSFileManager defaultManager] fileExistsAtPath:name]) return 0;
    snapx_macos_quicklook_close();
    if (!preview) preview = [SnapxQuickLook new];
    NSWindow *panel = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 760, 650)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    panel.title = name.lastPathComponent;
    panel.releasedWhenClosed = NO;
    panel.hidesOnDeactivate = YES;
    panel.excludedFromWindowsMenu = NO;
    panel.level = MAX(NSFloatingWindowLevel, NSApp.keyWindow.level);
    panel.delegate = preview;
    panel.minSize = NSMakeSize(360, 280);
    QLPreviewView *view = [[QLPreviewView alloc] initWithFrame:panel.contentView.bounds style:QLPreviewViewStyleNormal];
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    view.autostarts = NO;
    view.previewItem = [NSURL fileURLWithPath:name];
    panel.contentView = view;
    preview.panel = panel;
    preview.view = view;
    [panel center];
    [panel makeKeyAndOrderFront:nil];
    return panel.isVisible ? 1 : 0;
}
