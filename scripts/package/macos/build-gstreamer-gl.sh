#!/bin/bash
# Replace only the pinned Cocoa GL integration library; keep the Conda ABI and
# all shipped codecs. An embedded player must preserve its host's Dock policy.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
work=${SNAPX_PREVIEW_BUILD_DIR:-$root/Vendor/preview-build}
version=1.28.8
checksum=ade70e3381fcbb024f1f20aa9ede9b5654aeed39d5bd70b1a98f53015e501117
patch_file=$root/packaging/macos/gstreamer-accessory-app.patch
recipe=$(cat "$0" "$patch_file" | shasum -a 256 | awk '{print $1}')
if [[ -f $prefix/.snapx-gstreamer-gl-v1 && $(cat "$prefix/.snapx-gstreamer-gl-v1") == "$recipe" ]]; then
  echo "build-gstreamer-gl.sh: using $prefix"
  exit 0
fi
mkdir -p "$work"
archive=$work/gst-plugins-base-$version.tar.xz
url=https://gstreamer.freedesktop.org/src/gst-plugins-base/gst-plugins-base-$version.tar.xz
[[ -f $archive ]] || curl -fL --retry 3 --max-time 120 "$url" -o "$archive"
echo "$checksum  $archive" | shasum -a 256 -c -
source=$work/gst-plugins-base-$version
[[ -d $source ]] || tar -xf "$archive" -C "$work"
if ! grep -Fq 'if (NSApp.activationPolicy != NSApplicationActivationPolicyAccessory)' "$source/gst-libs/gst/gl/cocoa/gstglwindow_cocoa.m"; then
  patch --batch --forward -d "$source" -p1 < "$patch_file"
fi
export PATH="$prefix/bin:$PATH"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export PKG_CONFIG_LIBDIR="$PKG_CONFIG_PATH"
export MACOSX_DEPLOYMENT_TARGET=13.0
export CC=clang CXX=clang++
build=$work/gstreamer-gl-build
meson setup --reconfigure "$build" "$source" --prefix="$prefix" --libdir=lib \
  --buildtype=release --wrap-mode=nofallback -Dauto_features=disabled \
  -Dgl=enabled -Dgl_api=opengl -Dgl_platform=cgl -Dgl_winsys=cocoa
meson compile -C "$build" -j "${SNAPX_BUILD_JOBS:-4}" gstgl-1.0
install -m 0755 "$build/gst-libs/gst/gl/libgstgl-1.0.0.dylib" "$prefix/lib/libgstgl-1.0.0.dylib"
mkdir -p "$prefix/share/licenses/snapx-gstreamer-gl"
cp "$source/COPYING" "$patch_file" "$prefix/share/licenses/snapx-gstreamer-gl/"
cat > "$prefix/snapx-gstreamer-gl.json" <<EOF
{"version":"$version","source":"$url","sha256":"$checksum","patch_sha256":"$(shasum -a 256 "$patch_file" | awk '{print $1}')","library":"libgstgl-1.0.0.dylib","license":"LGPL-2.0-or-later"}
EOF
printf '%s\n' "$recipe" > "$prefix/.snapx-gstreamer-gl-v1"
