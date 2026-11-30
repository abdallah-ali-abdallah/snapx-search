// Native consumer for the GTK file-action tests. Never reads source file contents.
#import <AppKit/AppKit.h>

int main(int argc, const char **argv) {
    @autoreleasepool {
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        NSString *mode = argc > 1 ? @(argv[1]) : @"read";
        if ([mode isEqualToString:@"save"] && argc == 3) {
            NSMutableArray *items = [NSMutableArray array];
            for (NSPasteboardItem *item in board.pasteboardItems) {
                NSMutableDictionary *data = [NSMutableDictionary dictionary];
                for (NSPasteboardType type in item.types) {
                    NSData *value = [item dataForType:type];
                    if (value) data[type] = value;
                }
                [items addObject:data];
            }
            return [items writeToFile:@(argv[2]) atomically:YES] ? 0 : 1;
        }
        if ([mode isEqualToString:@"restore"] && argc == 3) {
            NSArray *saved = [NSArray arrayWithContentsOfFile:@(argv[2])];
            if (!saved) return 1;
            NSMutableArray *items = [NSMutableArray array];
            for (NSDictionary *data in saved) {
                NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
                for (NSString *type in data) [item setData:data[type] forType:type];
                [items addObject:item];
            }
            [board clearContents];
            return items.count == 0 || [board writeObjects:items] ? 0 : 1;
        }
        BOOL verifyPersisted = [mode isEqualToString:@"verify-persisted"];
        if ((!verifyPersisted && ![mode isEqualToString:@"read"]) || argc != 2) return 2;
        NSMutableArray *paths = [NSMutableArray array];
        NSArray *urls = [board readObjectsForClasses:@[NSURL.class]
            options:@{NSPasteboardURLReadingFileURLsOnlyKey: @YES}];
        for (NSURL *url in urls) if (url.path) [paths addObject:url.path];
        NSData *png = [board dataForType:NSPasteboardTypePNG];
        NSBitmapImageRep *pixels = png ? [NSBitmapImageRep imageRepWithData:png] : nil;
        BOOL validImage = pixels.pixelsWide > 0 && pixels.pixelsHigh > 0;
        if (verifyPersisted) {
            if (paths.count != 1 || !validImage) return 1;
            puts("PASS native file and image clipboard survived launcher process exit");
            return 0;
        }
        NSDictionary *result = @{
            @"text": [board stringForType:NSPasteboardTypeString] ?: NSNull.null,
            @"files": paths,
            @"image": @(validImage),
            @"image_size": @[@(pixels.pixelsWide), @(pixels.pixelsHigh)],
            @"types": board.types ?: @[]
        };
        NSData *json = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
        if (!json) return 1;
        fwrite(json.bytes, 1, json.length, stdout);
        return 0;
    }
}
