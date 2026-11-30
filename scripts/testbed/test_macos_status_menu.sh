#!/bin/bash
# Native menu dispatch and portable startup/tray regressions on a logged-in Mac.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
[[ $(uname -s) == Darwin ]] || { echo 'macOS and a logged-in display are required' >&2; exit 2; }
scratch=$(mktemp -d /tmp/snapx-status-menu.XXXXXX)
trap 'rm -rf "$scratch"' EXIT
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export LIBRARY_PATH="$prefix/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
# A global override interposes runtime libraries into Apple's ImageIO PNG
# decoder when NSImage loads the status icon. Match the bundle's clean loader.
unset DYLD_LIBRARY_PATH
export DYLD_FALLBACK_LIBRARY_PATH="$prefix/lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
export GSETTINGS_SCHEMA_DIR="$prefix/share/glib-2.0/schemas"
export XDG_DATA_DIRS="$prefix/share"
export FONTCONFIG_PATH="$prefix/etc/fonts"
export SNAPX_ROOT="$scratch/profile"
cd "$root"
SNAPX_MACOS_UI_SUITE=status-menu "${CARGO:-cargo}" test --locked --no-default-features \
    --features maps,macos-ui-tests -p snapx-gtk --test macos-file-actions
for suite in login_settings::tests tray::tests macos_services::tests; do
    "${CARGO:-cargo}" test --locked --no-default-features --features maps \
        -p snapx-gtk --bin snapx-quick "$suite" -- --test-threads=1
done
bash "$root/scripts/testbed/test_macos_login_item.sh"
