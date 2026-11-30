// One native pasteboard item per file. URI-list bytes are not an AppKit file URL.
#import <AppKit/AppKit.h>
#include <stddef.h>
#include <stdint.h>

int snapx_macos_copy_files(const char *const *paths, size_t count,
                         const uint8_t *png, size_t png_length) {
    if (![NSThread isMainThread] || !paths || count == 0) return 0;
    @autoreleasepool {
        NSMutableArray<NSPasteboardItem *> *items = [NSMutableArray arrayWithCapacity:count];
        NSMutableArray<NSString *> *names = [NSMutableArray arrayWithCapacity:count];
        for (size_t i = 0; i < count; i++) {
            if (!paths[i]) return 0;
            NSString *path = [NSString stringWithUTF8String:paths[i]];
            if (!path.isAbsolutePath || ![NSFileManager.defaultManager fileExistsAtPath:path]) return 0;
            NSURL *url = [NSURL fileURLWithPath:path];
            NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
            if (![item setString:url.absoluteString forType:NSPasteboardTypeFileURL]) return 0;
            [items addObject:item];
            [names addObject:path];
        }
        // Text fields get paths; image editors can consume the same picture as PNG.
        if (![items[0] setString:[names componentsJoinedByString:@"\n"] forType:NSPasteboardTypeString]) return 0;
        if (png && png_length > 0 &&
            ![items[0] setData:[NSData dataWithBytes:png length:png_length] forType:NSPasteboardTypePNG]) return 0;
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        [board clearContents];
        return [board writeObjects:items] ? 1 : 0;
    }
}
