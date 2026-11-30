// Native macOS services for the GTK shell: status item, login item,
// notifications and the global hotkey. Kept as a small C/Objective-C shim so
// the Rust side stays free of AppKit object lifetimes.
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <ServiceManagement/ServiceManagement.h>
#import <UserNotifications/UserNotifications.h>

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdatomic.h>

extern void snapx_status_event(int32_t event);

@class SnapxStatusTarget;

static NSStatusItem *snapx_status_item;
// NSMenuItem.target is weak: one shared target must outlive every menu item.
static SnapxStatusTarget *snapx_status_target;
static EventHotKeyRef snapx_hotkey_refs[2];
static uint32_t snapx_hotkey_keycodes[2];
static uint32_t snapx_hotkey_modifiers[2];
static const int32_t snapx_hotkey_events[2] = {1, 5};
static EventHandlerRef snapx_hotkey_handler;

@interface SnapxStatusTarget : NSObject
@end

@implementation SnapxStatusTarget
- (void)activate:(NSMenuItem *)sender {
    snapx_status_event((int32_t)sender.tag);
}
@end

int snapx_configure_accessory_app(void) {
    if (![NSThread isMainThread] || NSApp == nil) return 0;
    // GDK promotes the process to a foreground app while opening its display,
    // overriding LSUIElement. Restore the menu-bar-only policy after GTK starts.
    if (NSApp.activationPolicy == NSApplicationActivationPolicyAccessory) return 1;
    return [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory] ? 1 : 0;
}

int snapx_activation_policy(void) {
    if (![NSThread isMainThread] || NSApp == nil) return -1;
    return (int)NSApp.activationPolicy;
}

int snapx_install_status_item(const uint8_t *icon, size_t icon_len) {
    if (snapx_status_item != nil) {
        return 1;
    }
    NSStatusBar *bar = [NSStatusBar systemStatusBar];
    snapx_status_item = [bar statusItemWithLength:NSVariableStatusItemLength];
    if (snapx_status_item == nil) {
        return 0;
    }
    NSData *data = [NSData dataWithBytes:icon length:icon_len];
    NSImage *image = [[NSImage alloc] initWithData:data];
    NSStatusBarButton *button = snapx_status_item.button;
    [button setAccessibilityLabel:@"Snapx"];
    if (image != nil) {
        image.size = NSMakeSize(18, 18);
        image.template = YES;
        button.image = image;
    } else {
        button.title = @"Snapx";
    }
    NSMenu *menu = [[NSMenu alloc] init];
    snapx_status_target = [[SnapxStatusTarget alloc] init];
    NSArray *entries = @[
        @[@"Search", @6],
        @[@"Settings…", @2],
        @[@"Restart Snapx", @7],
        @[@"Quit Snapx", @3],
    ];
    for (NSArray *entry in entries) {
        NSString *title = entry[0];
        NSInteger event = [entry[1] integerValue];
        if (event == 7) {
            [menu addItem:[NSMenuItem separatorItem]];
        }
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:@selector(activate:) keyEquivalent:@""];
        item.tag = event;
        item.target = snapx_status_target;
        [menu addItem:item];
    }
    snapx_status_item.menu = menu;
    return 1;
}

#ifdef SNAPX_MACOS_UI_TESTS
static int snapx_test_login_status = -1;
void snapx_test_login_item_override(int status) { snapx_test_login_status = status; }
// Exercise the actual NSMenu/target wiring in the main-thread GTK test runner.
int snapx_test_status_menu_count(void) { return (int)snapx_status_item.menu.numberOfItems; }
const char *snapx_test_status_menu_title(int index) {
    return [snapx_status_item.menu itemAtIndex:index].title.UTF8String;
}
void snapx_test_status_menu_activate(int index) {
    [snapx_status_item.menu performActionForItemAtIndex:index];
}
#endif

int snapx_login_item_set(int enabled, char *error, size_t capacity) {
#ifdef SNAPX_MACOS_UI_TESTS
    if (snapx_test_login_status >= 0) {
        snapx_test_login_status = enabled ? 1 : 0;
        return 1;
    }
#endif
    if (@available(macOS 13.0, *)) {
        NSError *failure = nil;
        SMAppService *service = [SMAppService mainAppService];
        BOOL registered = service.status == SMAppServiceStatusEnabled ||
                          service.status == SMAppServiceStatusRequiresApproval;
        if (registered == (enabled != 0)) return 1;
        BOOL ok = enabled ? [service registerAndReturnError:&failure]
                          : [service unregisterAndReturnError:&failure];
        if (!ok && error != NULL && capacity > 0) {
            const char *message = failure.localizedDescription.UTF8String;
            snprintf(error, capacity, "%s", message != NULL ? message : "login item update failed");
        }
        return ok ? 1 : 0;
    }
    if (error != NULL && capacity > 0) {
        snprintf(error, capacity, "Login items require macOS 13");
    }
    return 0;
}

int snapx_login_item_status(void) {
#ifdef SNAPX_MACOS_UI_TESTS
    if (snapx_test_login_status >= 0) return snapx_test_login_status;
#endif
    if (@available(macOS 13.0, *)) {
        switch ([SMAppService mainAppService].status) {
            case SMAppServiceStatusEnabled: return 1;
            case SMAppServiceStatusRequiresApproval: return 2;
            case SMAppServiceStatusNotFound: return 3;
            case SMAppServiceStatusNotRegistered: return 0;
        }
    }
    return 0;
}

// UserNotifications throws NSInternalInconsistencyException when
// currentNotificationCenter is touched without a packaged bundle proxy.
typedef void (*snapx_notify_completion)(int32_t result, const char *message);

static atomic_int snapx_notification_center_use_count;

static int snapx_bundle_is_packaged(void) {
    NSBundle *bundle = [NSBundle mainBundle];
    if (bundle == nil) {
        return 0;
    }
    NSString *identifier = bundle.bundleIdentifier;
    NSString *path = bundle.bundlePath;
    return identifier.length > 0 && path != nil && [path hasSuffix:@".app"];
}

int snapx_notifications_available(void) {
    return snapx_bundle_is_packaged() ? 1 : 0;
}

int snapx_notification_center_uses(void) {
    // Test observability only: the unpackaged path must leave this at zero.
    int uses = atomic_load(&snapx_notification_center_use_count);
    return uses;
}

static void snapx_notification_finish(snapx_notify_completion completion, int32_t result, NSString *message) {
    if (completion != NULL) {
        completion(result, message != nil ? message.UTF8String : NULL);
    }
}

static void snapx_deliver_notification(UNUserNotificationCenter *center, UNNotificationRequest *request,
                                       snapx_notify_completion completion) {
    [center addNotificationRequest:request withCompletionHandler:^(NSError *error) {
        if (error != nil) {
            snapx_notification_finish(completion, 0, error.localizedDescription);
        } else {
            snapx_notification_finish(completion, 1, nil);
        }
    }];
}

int snapx_notify(const char *title, const char *body, snapx_notify_completion completion) {
    if (title == NULL) {
        return 0;
    }
    if (!snapx_bundle_is_packaged()) {
        return 0;
    }
    UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
    content.title = [NSString stringWithUTF8String:title];
    content.body = body != NULL ? [NSString stringWithUTF8String:body] : @"";
    content.sound = [UNNotificationSound defaultSound];
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:[[NSUUID UUID] UUIDString]
                                                                          content:content
                                                                          trigger:nil];
    // Single counted access point: every packaged notification crosses here,
    // and the unpackaged path returns before it.
    atomic_fetch_add(&snapx_notification_center_use_count, 1);
    UNUserNotificationCenter *center = [UNUserNotificationCenter currentNotificationCenter];
    // Authorization is requested lazily on the first accepted notification,
    // never at startup.
    [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        UNAuthorizationStatus authorization = settings.authorizationStatus;
        if (authorization == UNAuthorizationStatusDenied) {
            snapx_notification_finish(completion, 0, @"notifications are disabled in System Settings");
            return;
        }
        if (authorization == UNAuthorizationStatusNotDetermined) {
            [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound)
                                  completionHandler:^(BOOL granted, NSError *error) {
                if (!granted) {
                    snapx_notification_finish(completion, 0, error != nil ? error.localizedDescription
                                                                          : @"notifications are not authorized");
                    return;
                }
                snapx_deliver_notification(center, request, completion);
            }];
        } else {
            snapx_deliver_notification(center, request, completion);
        }
    }];
    // Accepted for asynchronous authorization/delivery. The completion reports
    // denial or delivery errors to Rust without blocking the GTK thread.
    return 1;
}

static int snapx_hotkey_slot(int32_t event) {
    for (int slot = 0; slot < 2; slot++) {
        if (snapx_hotkey_events[slot] == event) {
            return slot;
        }
    }
    return -1;
}

static OSStatus snapx_hotkey_handler_fn(EventHandlerCallRef next, EventRef event, void *user) {
    (void)next;
    (void)user;
    EventHotKeyID identifier;
    OSStatus status = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL,
                                        sizeof(identifier), NULL, &identifier);
    if (status != noErr) {
        return status;
    }
    if (identifier.signature == 'SnXp' && snapx_hotkey_slot((int32_t)identifier.id) >= 0) {
        snapx_status_event((int32_t)identifier.id);
    }
    return noErr;
}

int snapx_register_hotkey(uint32_t keycode, uint32_t modifiers, int32_t event) {
    int slot = snapx_hotkey_slot(event);
    if (slot < 0) {
        return 0;
    }
    if (snapx_hotkey_refs[slot] != NULL && snapx_hotkey_keycodes[slot] == keycode &&
        snapx_hotkey_modifiers[slot] == modifiers) {
        return 1;
    }
    if (snapx_hotkey_handler == NULL) {
        EventTypeSpec type = {kEventClassKeyboard, kEventHotKeyPressed};
        OSStatus status = InstallEventHandler(GetApplicationEventTarget(), snapx_hotkey_handler_fn, 1, &type,
                                              NULL, &snapx_hotkey_handler);
        if (status != noErr) {
            return 0;
        }
    }
    EventHotKeyID identifier = {'SnXp', (UInt32)event};
    EventHotKeyRef replacement = NULL;
    OSStatus status = RegisterEventHotKey(keycode, modifiers, identifier, GetApplicationEventTarget(), 0,
                                          &replacement);
    if (status != noErr) {
        if (snapx_hotkey_refs[0] == NULL && snapx_hotkey_refs[1] == NULL) {
            RemoveEventHandler(snapx_hotkey_handler);
            snapx_hotkey_handler = NULL;
        }
        return 0;
    }
    if (snapx_hotkey_refs[slot] != NULL) {
        UnregisterEventHotKey(snapx_hotkey_refs[slot]);
    }
    snapx_hotkey_refs[slot] = replacement;
    snapx_hotkey_keycodes[slot] = keycode;
    snapx_hotkey_modifiers[slot] = modifiers;
    return 1;
}

void snapx_unregister_hotkey(int32_t event) {
    for (int slot = 0; slot < 2; slot++) {
        if ((event == 0 || snapx_hotkey_events[slot] == event) && snapx_hotkey_refs[slot] != NULL) {
            UnregisterEventHotKey(snapx_hotkey_refs[slot]);
            snapx_hotkey_refs[slot] = NULL;
            snapx_hotkey_keycodes[slot] = 0;
            snapx_hotkey_modifiers[slot] = 0;
        }
    }
    if (snapx_hotkey_refs[0] == NULL && snapx_hotkey_refs[1] == NULL && snapx_hotkey_handler != NULL) {
        RemoveEventHandler(snapx_hotkey_handler);
        snapx_hotkey_handler = NULL;
    }
}

void snapx_poll_hotkeys(void) {
    // GTK drives CFRunLoop without NSApp.run, so queued Carbon hotkeys must be
    // dispatched explicitly. Filter strictly to hotkeys; Cocoa owns all other input.
    EventTypeSpec type = {kEventClassKeyboard, kEventHotKeyPressed};
    EventRef event = NULL;
    while (ReceiveNextEvent(1, &type, 0.0, true, &event) == noErr) {
        SendEventToEventTarget(event, GetApplicationEventTarget());
        ReleaseEvent(event);
    }
}

void snapx_activate_app(void) {
    snapx_configure_accessory_app();
    [NSApp activateIgnoringOtherApps:YES];
}

void snapx_present_window(const char *title) {
    if (title == NULL) {
        return;
    }
    snapx_activate_app();
    NSString *wanted = [NSString stringWithUTF8String:title];
    for (NSWindow *window in NSApp.windows) {
        if (![window.title isEqualToString:wanted]) {
            continue;
        }
        NSPoint mouse = NSEvent.mouseLocation;
        NSScreen *screen = nil;
        for (NSScreen *candidate in NSScreen.screens) {
            if (NSPointInRect(mouse, candidate.frame)) {
                screen = candidate;
                break;
            }
        }
        if (screen == nil) {
            screen = NSScreen.mainScreen;
        }
        if (screen != nil) {
            NSRect frame = window.frame;
            NSRect visible = screen.visibleFrame;
            frame.origin.x = NSMidX(visible) - frame.size.width / 2.0;
            frame.origin.y = NSMidY(visible) - frame.size.height / 2.0;
            [window setFrame:frame display:YES];
        }
        [window makeKeyAndOrderFront:nil];
        break;
    }
}

void snapx_present_main_window(void) {
    snapx_present_window("Snapx");
}
