#!/bin/bash
# Exercises real GTK widgets and reads the result through AppKit, as Finder does.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
[[ $(uname -s) == Darwin ]] || { echo 'macOS and a logged-in display are required' >&2; exit 2; }
scratch=$(mktemp -d /tmp/snapx-file-actions.XXXXXX)
probe=$scratch/pasteboard-probe
cleanup() {
    if [[ -f $scratch/clipboard.plist ]]; then env -u DYLD_LIBRARY_PATH "$probe" restore "$scratch/clipboard.plist"; fi
    rm -rf "$scratch"
}
trap cleanup EXIT
clang -fobjc-arc -mmacosx-version-min=13.0 -Wall -Wextra -Werror \
    "$root/scripts/testbed/macos_pasteboard_probe.m" -framework AppKit -o "$probe"
env -u DYLD_LIBRARY_PATH "$probe" save "$scratch/clipboard.plist"
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-conda}
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
export DYLD_LIBRARY_PATH="$prefix/lib:${DYLD_LIBRARY_PATH:-}"
export SNAPX_ROOT="$scratch/profile"
export SNAPX_PASTEBOARD_PROBE="$probe"
cd "$root"
"${CARGO:-cargo}" test --locked --no-default-features --features macos-ui-tests \
    -p snapx-gtk --test macos-file-actions
env -u DYLD_LIBRARY_PATH "$probe" verify-persisted
