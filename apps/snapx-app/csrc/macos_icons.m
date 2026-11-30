// Public AppKit APIs only. No app/extension code is loaded or executed to obtain an icon.
#import <AppKit/AppKit.h>
#include <string.h>

static NSColor *icon_color(NSString *name, NSColor *fallback) {
    if (![name isKindOfClass:NSString.class]) return fallback;
    NSDictionary *colors = @{@"blue": NSColor.systemBlueColor, @"cyan": NSColor.systemCyanColor,
        @"gray": NSColor.systemGrayColor, @"grey": NSColor.systemGrayColor, @"white": NSColor.whiteColor,
        @"black": NSColor.blackColor, @"pink": NSColor.systemPinkColor, @"red": NSColor.systemRedColor,
        @"green": NSColor.systemGreenColor, @"orange": NSColor.systemOrangeColor,
        @"purple": NSColor.systemPurpleColor, @"yellow": NSColor.systemYellowColor};
    return colors[name.lowercaseString] ?: fallback;
}

static NSImage *resource_icon(NSBundle *bundle, NSString *name) {
    if (![name isKindOfClass:NSString.class] || !name.length) return nil;
    // Read loose images afresh, including ICNS. imageForResource also resolves asset catalogs.
    NSString *path = [bundle pathForResource:name ofType:nil];
    if (!path && !name.pathExtension.length) path = [bundle pathForResource:name ofType:@"icns"];
    NSImage *image = path ? [[NSImage alloc] initWithContentsOfFile:path] : nil;
    return image ?: [bundle imageForResource:name];
}

bool snapx_macos_bundle_icon(const char *bundle_path, const char *output_path, unsigned int size) {
    @autoreleasepool {
        @try {
            NSString *path = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:bundle_path length:strlen(bundle_path)];
            NSString *output = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:output_path length:strlen(output_path)];
            NSBundle *bundle = [NSBundle bundleWithPath:path];
            NSDictionary *info = [NSDictionary dictionaryWithContentsOfURL:[NSURL fileURLWithPath:[path stringByAppendingPathComponent:@"Contents/Info.plist"]] error:nil];
            if (!bundle || !info || !size || size > 1024) return false;
            NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
                pixelsWide:size pixelsHigh:size bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES
                isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
            bitmap = [bitmap bitmapImageRepByRetaggingWithColorSpace:NSColorSpace.sRGBColorSpace];
            if (!bitmap) return false;
            memset(bitmap.bitmapData, 0, bitmap.bytesPerRow * bitmap.pixelsHigh);
            NSGraphicsContext *context = [NSGraphicsContext graphicsContextWithBitmapImageRep:bitmap];
            if (!context) return false;
            [NSGraphicsContext saveGraphicsState];
            @try {
                // Resolve and draw images in an explicit offscreen context, including when
                // discovery runs on a worker without a window graphics context.
                NSGraphicsContext.currentContext = context;
                context.imageInterpolation = NSImageInterpolationHigh;
                NSDictionary *settings = info[@"EXAppExtensionAttributes"][@"SettingsExtensionAttributes"];
                NSImage *image = nil;

                NSColor *background = nil;
                NSColor *foreground = nil;
                if (!image) {
                    NSDictionary *graphic = info[@"CFBundleIcons"][@"ISGraphicIconConfiguration"];
                    NSString *symbol = graphic[@"ISSymbolName"];
                    // Newer settings panes declare a system graphic type instead of a resource.
                    // Use the corresponding public SF Symbol when no image asset is supplied.
                    NSDictionary *types = @{
                        @"keyboard": @[@"keyboard", @"gray"], @"accessibility": @[@"accessibility", @"blue"],
                        @"airdrop": @[@"airdrop", @"blue"], @"sound": @[@"speaker.wave.3.fill", @"red"],
                        @"screen-time": @[@"hourglass", @"purple"], @"focus": @[@"moon.fill", @"purple"],
                        @"privacy": @[@"hand.raised.fill", @"blue"], @"desktop": @[@"menubar.dock.rectangle", @"blue"],
                        @"bluetooth": @[@"antenna.radiowaves.left.and.right", @"blue"], @"display": @[@"display", @"blue"],
                        @"notifications": @[@"bell.badge.fill", @"red"],
                        @"background-security-improvements": @[@"checkmark.shield.fill", @"gray"]};
                    NSString *type = graphic[@"ISTypeIdentifier"];
                    NSArray *preset = [type hasPrefix:@"com.apple.graphic-icon."] ? types[[type substringFromIndex:@"com.apple.graphic-icon.".length]] : nil;
                    if (!symbol) symbol = preset.firstObject;
                    if ([symbol isEqualToString:@"ISCurrentDevice"]) symbol = @"desktopcomputer";
                    if ([symbol isEqualToString:@"apple.logo"]) symbol = @"applelogo";
                    if (symbol) {
                        image = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
                        if (image) {
                            background = icon_color(graphic[@"ISEnclosureColor"] ?: preset.lastObject, NSColor.systemGrayColor);
                            foreground = icon_color(graphic[@"ISSymbolColor"], NSColor.whiteColor);
                        }
                    }
                }
                // System Settings can retain an older ICNS resource beside its current sidebar
                // graphic (Network does this). Prefer the declared graphic, then legacy images.
                // The named asset can contain Retina representations absent from the legacy
                // ICNS (Notes ships a 256px ICNS alongside a 1024px AppIcon asset).
                NSString *iconName = info[@"CFBundleIconName"];
                if (!image && [iconName isKindOfClass:NSString.class] && iconName.length) {
                    if ([bundle pathForResource:@"Assets" ofType:@"car"])
                        image = [bundle imageForResource:iconName];
                    // Without a catalog, keep reading loose resources afresh on discovery.
                    if (!image) image = resource_icon(bundle, iconName);
                }
                if (!image) image = resource_icon(bundle, info[@"CFBundleIconFile"]);
                if (!image) image = resource_icon(bundle, settings[@"IconName"]);
                // Launch Services also covers bundles without a declared loose image (e.g. custom icons).
                if (!image) image = [[NSWorkspace sharedWorkspace] iconForFile:path];
                if (!image) return false;

                NSRect rect = NSMakeRect(0, 0, size, size);
                NSRect target = rect;
                if (background) {
                    [background setFill];
                    [[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(rect, size * .06, size * .06)
                        xRadius:size * .2 yRadius:size * .2] fill];
                    target = NSInsetRect(rect, size * .24, size * .24);
                    image = [image imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPaletteColors:@[foreground]]];
                }
                NSSize original = image.size;
                if (original.width > 0 && original.height > 0) {
                    CGFloat scale = MIN(target.size.width / original.width, target.size.height / original.height);
                    NSSize fitted = NSMakeSize(original.width * scale, original.height * scale);
                    target = NSMakeRect(NSMidX(target) - fitted.width / 2, NSMidY(target) - fitted.height / 2, fitted.width, fitted.height);
                }
                [image drawInRect:target fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1 respectFlipped:NO hints:nil];
                // Icon Services can return an empty placeholder when an icon is unavailable.
                // Keep the caller's symbolic fallback instead of caching an invisible PNG.
                bool visible = false;
                for (NSUInteger y = 0; y < size && !visible; y++) {
                    for (NSUInteger x = 0; x < size; x++) {
                        if (bitmap.bitmapData[y * bitmap.bytesPerRow + x * 4 + 3]) { visible = true; break; }
                    }
                }
                if (!visible) return false;
                NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                return png && [png writeToFile:output options:NSDataWritingAtomic error:nil];
            } @finally {
                [NSGraphicsContext restoreGraphicsState];
            }
        } @catch (NSException *exception) {
            // A malformed third-party icon must not take down discovery.
            return false;
        }
    }
}
