#!/bin/bash
# Main-thread GTK contracts, isolated profile/registry and the shipped plugins.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
work=$(mktemp -d /tmp/snapx-media-contracts.XXXXXX)
trap 'rm -rf "$work"' EXIT
export PATH="$prefix/bin:$PATH"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export PKG_CONFIG_LIBDIR="$PKG_CONFIG_PATH"
export DYLD_LIBRARY_PATH="$prefix/lib"
export LIBRARY_PATH="$prefix/lib:${LIBRARY_PATH:-}"
export SNAPX_ROOT="$work/profile"
export GTK_MEDIA=gstreamer
export G_DEBUG=fatal-criticals
export GSETTINGS_SCHEMA_DIR="$prefix/share/glib-2.0/schemas"
export XDG_DATA_DIRS="$prefix/share"
export FONTCONFIG_PATH="$prefix/etc/fonts"
export GST_PLUGIN_SCANNER_1_0="$prefix/libexec/gstreamer-1.0/gst-plugin-scanner"
mkdir -p "$work/plugins"
while IFS= read -r plugin; do
  [[ -z $plugin || $plugin == \#* ]] && continue
  ln -s "$prefix/lib/gstreamer-1.0/libgst$plugin.dylib" "$work/plugins/"
done < "$root/packaging/macos/preview-gstreamer-plugins.txt"
export GST_PLUGIN_PATH_1_0="$work/plugins"
export GST_PLUGIN_SYSTEM_PATH_1_0="$work/plugins"
export GST_REGISTRY_1_0="$work/registry.bin"
cd "$root"
SNAPX_MACOS_UI_SUITE=media "${CARGO:-cargo}" test --locked --no-default-features --features maps,macos-ui-tests \
  -p snapx-gtk --test macos-file-actions
rm "$work/plugins/libgstisomp4.dylib" "$work/registry.bin"
SNAPX_MACOS_UI_SUITE=media-missing-demuxer "${CARGO:-cargo}" test --locked --no-default-features --features maps,macos-ui-tests \
  -p snapx-gtk --test macos-file-actions
echo 'PASS: media play/seek/retry/stop, stale callbacks, active-player seek reuse, fresh streams after stop, no discovery on success, accessory policy and real missing-demuxer diagnostics'
