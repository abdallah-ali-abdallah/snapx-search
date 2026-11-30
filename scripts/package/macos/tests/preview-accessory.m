#import <AppKit/AppKit.h>
#import <objc/runtime.h>

static BOOL (*original_policy)(id, SEL, NSApplicationActivationPolicy);
static unsigned promotions;
static BOOL check_policy(id self, SEL selector, NSApplicationActivationPolicy policy) {
    if (policy == NSApplicationActivationPolicyRegular) promotions++;
    return original_policy(self, selector, policy);
}

int snapx_preview_begin_accessory(void) {
    if (![NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory]) return 0;
    Method method = class_getInstanceMethod([NSApp class], @selector(setActivationPolicy:));
    original_policy = (void *)method_setImplementation(method, (IMP)check_policy);
    return 1;
}

int snapx_preview_accessory_ok(void) {
    return promotions == 0 && NSApp.activationPolicy == NSApplicationActivationPolicyAccessory;
}
