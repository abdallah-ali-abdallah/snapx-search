// Runs the production ServiceManagement shim inside an isolated test bundle.
#import <Foundation/Foundation.h>
#include <stdio.h>
#include <string.h>

extern int snapx_login_item_status(void);
extern int snapx_login_item_set(int enabled, char *error, size_t capacity);
void snapx_status_event(int32_t event) { (void)event; }

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        NSString *identifier = NSBundle.mainBundle.bundleIdentifier;
        if (![identifier hasPrefix:@"org.snapxsearch.Snapx.LoginItemTest."] || argc != 2) return 2;
        char error[512] = {0};
        int ok = 1;
        if (strcmp(argv[1], "enable") == 0) ok = snapx_login_item_set(1, error, sizeof(error));
        else if (strcmp(argv[1], "disable") == 0) ok = snapx_login_item_set(0, error, sizeof(error));
        else if (strcmp(argv[1], "status") != 0) return 2;
        NSDictionary *result = @{@"ok": @(ok), @"status": @(snapx_login_item_status()),
                                 @"bundle": identifier, @"error": @(error)};
        NSData *data = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
        fwrite(data.bytes, 1, data.length, stdout);
        fputc('\n', stdout);
        return ok ? 0 : 1;
    }
}
