#!/bin/bash
# Real GTK language controls; use a private profile and keep AppKit on the main thread.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
[[ $(uname -s) == Darwin ]] || { echo 'macOS and a logged-in display are required' >&2; exit 2; }
scratch=$(mktemp -d /tmp/snapx-language.XXXXXX)
trap 'rm -rf "$scratch"' EXIT
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export LIBRARY_PATH="$prefix/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
unset DYLD_LIBRARY_PATH
export DYLD_FALLBACK_LIBRARY_PATH="$prefix/lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
export GSETTINGS_SCHEMA_DIR="$prefix/share/glib-2.0/schemas"
export XDG_DATA_DIRS="$prefix/share"
export FONTCONFIG_PATH="$prefix/etc/fonts"
export SNAPX_ROOT="$scratch/profile"
export LC_ALL=en_US.UTF-8
cd "$root"
python3 scripts/check_settings_translations.py
"${CARGO:-cargo}" test --locked --no-default-features -p snapx-app --lib quick::locale::tests
"${CARGO:-cargo}" test --locked --no-default-features --features maps \
    -p snapx-gtk --bin snapx-quick localization::tests
"${CARGO:-cargo}" test --locked --no-default-features --features maps \
    -p snapx-gtk --bin snapx-quick settings_ -- --test-threads=1
SNAPX_MACOS_UI_SUITE=language "${CARGO:-cargo}" test --locked --no-default-features \
    --features maps,macos-ui-tests -p snapx-gtk --test macos-file-actions
# Keep gettext on the UI thread so live changes also reach toolkit widgets.
unset LANGUAGE
SNAPX_MACOS_UI_SUITE=language-live "${CARGO:-cargo}" test --locked --no-default-features \
    --features maps,macos-ui-tests -p snapx-gtk --test macos-file-actions
for code in en zh es hi ar pt bn ru ja de fr id ur tr ko; do
    SNAPX_LANGUAGE_AUDIT_CODE="$code" SNAPX_MACOS_UI_SUITE=language-locale \
        "${CARGO:-cargo}" test --locked --no-default-features \
        --features maps,macos-ui-tests -p snapx-gtk --test macos-file-actions
done
