// SDK-backed physical interface selection and 64-bit counters. No private APIs.
#include <SystemConfiguration/SystemConfiguration.h>
#include <errno.h>
#include <net/if.h>
#include <net/route.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/sysctl.h>

struct snapx_network_interface {
    char name[IFNAMSIZ];
    uint64_t download;
    uint64_t upload;
};

// Returns an entry count, or negative errno. A small output buffer is an error,
// never a successful partial snapshot that would silently lose an interface.
ptrdiff_t snapx_network_interfaces(struct snapx_network_interface *output, size_t capacity) {
    CFArrayRef hardware = SCNetworkInterfaceCopyAll();
    if (hardware == NULL) return -EIO;
    int mib[] = {CTL_NET, PF_ROUTE, 0, 0, NET_RT_IFLIST2, 0};
    size_t length = 0;
    void *buffer = NULL;
    ptrdiff_t result = -EIO;
    for (int attempt = 0; attempt < 3; attempt++) {
        if (sysctl(mib, 6, NULL, &length, NULL, 0) != 0) { result = -errno; goto done; }
        if (length == 0) { result = 0; goto done; }
        void *allocation = realloc(buffer, length);
        if (allocation == NULL) { result = -ENOMEM; goto done; }
        buffer = allocation;
        if (sysctl(mib, 6, buffer, &length, NULL, 0) == 0) break;
        result = -errno;
        if (errno != ENOMEM || attempt == 2) goto done;
    }
    result = 0;
    size_t offset = 0;
    while (offset < length) {
        // Address messages have shorter headers than interface messages. Only
        // their common routing-message prefix can be read before checking type.
        struct { uint16_t length; uint8_t version; uint8_t type; } header;
        if (length - offset < sizeof(header)) { result = -EINVAL; goto done; }
        memcpy(&header, (char *)buffer + offset, sizeof(header));
        if (header.length < sizeof(header) || header.length > length - offset) { result = -EINVAL; goto done; }
        if (header.type == RTM_IFINFO2) {
            if (header.length < sizeof(struct if_msghdr2)) { result = -EINVAL; goto done; }
            struct if_msghdr2 info;
            memcpy(&info, (char *)buffer + offset, sizeof(info));
            char name[IFNAMSIZ];
            if (if_indextoname(info.ifm_index, name) == NULL) { result = -errno; goto done; }
            if (!(info.ifm_flags & IFF_LOOPBACK)) {
                int physical = 0;
                for (CFIndex i = 0; i < CFArrayGetCount(hardware); i++) {
                    SCNetworkInterfaceRef interface = (SCNetworkInterfaceRef)CFArrayGetValueAtIndex(hardware, i);
                    CFStringRef type = SCNetworkInterfaceGetInterfaceType(interface);
                    if (type == NULL || (!CFEqual(type, kSCNetworkInterfaceTypeEthernet)
                        && !CFEqual(type, kSCNetworkInterfaceTypeIEEE80211))) continue;
                    CFStringRef bsd = SCNetworkInterfaceGetBSDName(interface);
                    char candidate[IFNAMSIZ];
                    if (bsd != NULL && CFStringGetCString(bsd, candidate, sizeof(candidate), kCFStringEncodingUTF8)
                        && strcmp(name, candidate) == 0) { physical = 1; break; }
                }
                if (physical) {
                    if ((size_t)result >= capacity) { result = -ENOBUFS; goto done; }
                    memset(&output[result], 0, sizeof(output[result]));
                    memcpy(output[result].name, name, strlen(name));
                    output[result].download = info.ifm_data.ifi_ibytes;
                    output[result].upload = info.ifm_data.ifi_obytes;
                    result++;
                }
            }
        }
        offset += header.length;
    }
done:
    free(buffer);
    CFRelease(hardware);
    return result;
}
