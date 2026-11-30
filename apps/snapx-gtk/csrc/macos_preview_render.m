// A bounded native renderer, isolated from the launcher and invoked without a shell.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <Vision/Vision.h>
#import <PDFKit/PDFKit.h>
#import <QuickLookThumbnailing/QuickLookThumbnailing.h>
#include <math.h>

static BOOL writePNG(CGImageRef image, NSString *path) {
    if (!image) return NO;
    CGImageDestinationRef dest = CGImageDestinationCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:path], CFSTR("public.png"), 1, NULL);
    if (!dest) return NO;
    CGImageDestinationAddImage(dest, image, NULL);
    BOOL ok = CGImageDestinationFinalize(dest);
    CFRelease(dest);
    return ok;
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc == 2 && strcmp(argv[1], "--version") == 0) {
            puts("snapx-preview-render 1 (ImageIO/PDFKit/QuickLookThumbnailing)"); return 0;
        }
        if (argc == 3 && strcmp(argv[1], "ocr") == 0) {
            NSURL *url = [NSURL fileURLWithFileSystemRepresentation:argv[2] isDirectory:NO relativeToURL:nil];
            VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            request.recognitionLanguages = @[@"zh-Hans", @"en-US"];
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithURL:url options:@{}];
            NSError *error = nil;
            if (![handler performRequests:@[request] error:&error]) {
                fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
                return 1;
            }
            for (VNRecognizedTextObservation *observation in request.results) {
                NSString *text = [observation topCandidates:1].firstObject.string;
                if (text.length) puts(text.UTF8String);
            }
            return 0;
        }
        if (argc < 4) { fputs("usage: snapx-preview-render image|pdf|document INPUT OUTPUT [PAGE]\n", stderr); return 2; }
        NSString *mode = @(argv[1]);
        NSString *input = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:argv[2] length:strlen(argv[2])];
        NSString *output = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:argv[3] length:strlen(argv[3])];
        NSURL *url = [NSURL fileURLWithPath:input];
        if ([mode isEqualToString:@"image"]) {
            CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
            if (!source) return 1;
            NSDictionary *options = @{(id)kCGImageSourceCreateThumbnailFromImageAlways:@YES,
                (id)kCGImageSourceCreateThumbnailWithTransform:@YES,
                (id)kCGImageSourceThumbnailMaxPixelSize:@1200};
            CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
            BOOL ok = writePNG(image, output);
            if (image) CGImageRelease(image);
            CFRelease(source);
            return ok ? 0 : 1;
        }
        if ([mode isEqualToString:@"pdf"]) {
            PDFDocument *document = [[PDFDocument alloc] initWithURL:url];
            if (!document || document.isLocked || document.pageCount == 0) return 1;
            long pageNumber = argc > 4 ? strtol(argv[4], NULL, 10) : 1;
            PDFPage *page = [document pageAtIndex:MIN((NSUInteger)MAX(pageNumber, 1), document.pageCount) - 1];
            NSRect rect = [page boundsForBox:kPDFDisplayBoxCropBox];
            if (!isfinite(rect.size.width) || !isfinite(rect.size.height) || rect.size.width <= 0 || rect.size.height <= 0) return 1;
            NSSize size = NSMakeSize(900 * rect.size.width / MAX(rect.size.width, rect.size.height),
                                     900 * rect.size.height / MAX(rect.size.width, rect.size.height));
            NSImage *image = [page thumbnailOfSize:size forBox:kPDFDisplayBoxCropBox];
            return writePNG([image CGImageForProposedRect:NULL context:nil hints:nil], output) ? 0 : 1;
        }
        if ([mode isEqualToString:@"document"]) {
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
            QLThumbnailGenerationRequest *request = [[QLThumbnailGenerationRequest alloc]
                initWithFileAtURL:url size:NSMakeSize(900, 900) scale:1
                representationTypes:QLThumbnailGenerationRequestRepresentationTypeThumbnail];
            __block BOOL finished = NO, ok = NO;
            [[QLThumbnailGenerator sharedGenerator] generateBestRepresentationForRequest:request
                completionHandler:^(QLThumbnailRepresentation *thumbnail, NSError *error) {
                    dispatch_async(dispatch_get_main_queue(), ^{
                        ok = thumbnail && !error && writePNG(thumbnail.CGImage, output);
                        finished = YES;
                    });
                }];
            NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:15];
            while (!finished && deadline.timeIntervalSinceNow > 0)
                [[NSRunLoop currentRunLoop] runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.025]];
            if (!finished) [[QLThumbnailGenerator sharedGenerator] cancelRequest:request];
            return ok ? 0 : 1;
        }
        return 2;
    }
}
