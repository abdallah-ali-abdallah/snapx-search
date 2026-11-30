#!/bin/bash
# Native GTK/AppKit integration contract; requires a logged-in macOS display.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
[[ $(uname -s) == Darwin ]] || { echo 'SKIP: macOS display required'; exit 0; }
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-conda}
if [[ -f $prefix/lib/glib-2.0/include/glibconfig.h ]]; then
    export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
fi
scratch=$(mktemp -d /tmp/snapx-backdrop-test.XXXXXX)
trap 'rm -rf "$scratch"' EXIT
read -r -a cflags <<< "$(pkg-config --cflags gtk4)"
read -r -a libs <<< "$(pkg-config --libs gtk4)"
clang -fobjc-arc -mmacosx-version-min=13.0 -Wall -Wextra -Werror \
    "${cflags[@]}" "$root/scripts/testbed/test_macos_backdrop.m" \
    "$root/apps/snapx-gtk/csrc/macos_backdrop.m" "${libs[@]}" \
    -framework AppKit -framework QuartzCore -Wl,-rpath,"$(pkg-config --variable=libdir gtk4)" \
    -o "$scratch/backdrop-test"
SNAPX_MACOS_BACKDROP_CSS="${SNAPX_MACOS_BACKDROP_CSS:-$root/apps/snapx-gtk/src/bin/snapx-quick/macos_backdrop.css}" \
    "$scratch/backdrop-test" "$@"
