#!/bin/bash
# A coherent macOS 13 preview runtime. Conda GTK disables media playback;
# rebuild the same GTK release with its GStreamer backend enabled.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
prefix=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
version=4.24.1
checksum=e98abe720e16129c8c0f50761dee0a2e9ae2478055e31018f6cf977fcf6513e9
die() { echo "preview-runtime.sh: $*" >&2; exit 1; }
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die 'requires an Apple Silicon Mac'
lock=$root/packaging/macos/preview-runtime-osx-arm64.lock
recipe=$(cat "$lock" "$0" "$root/scripts/package/macos/build-gstreamer-gl.sh" "$root/packaging/macos/"*.patch | shasum -a 256 | awk '{print $1}')
if [[ -f $prefix/.snapx-preview-runtime-v1 && $(cat "$prefix/.snapx-preview-runtime-v1") == "$recipe" ]]; then
  echo "preview-runtime.sh: using $prefix"
  exit 0
fi
command -v conda >/dev/null || die 'conda is required'
deps=$(shasum -a 256 "$lock" | awk '{print $1}')
if [[ ! -f $prefix/.snapx-preview-deps-v1 || $(cat "$prefix/.snapx-preview-deps-v1") != "$deps" ]]; then
  if [[ -f $prefix/conda-meta/history ]]; then
    conda install -y -p "$prefix" --file "$lock"
  else
    conda create -y -p "$prefix" --file "$lock"
  fi
  printf '%s\n' "$deps" > "$prefix/.snapx-preview-deps-v1"
fi
export PATH="$prefix/bin:$PATH"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export PKG_CONFIG_LIBDIR="$PKG_CONFIG_PATH"
export MACOSX_DEPLOYMENT_TARGET=13.0
export CC=clang CXX=clang++
bash "$root/scripts/package/macos/build-gstreamer-gl.sh"
work=${SNAPX_PREVIEW_BUILD_DIR:-$root/Vendor/preview-build}
mkdir -p "$work"
archive=$work/gtk-$version.tar.xz
if [[ ! -f $archive ]]; then
  curl -fL --retry 3 "https://download.gnome.org/sources/gtk/4.24/gtk-$version.tar.xz" -o "$archive"
fi
echo "$checksum  $archive" | shasum -a 256 -c -
[[ -d $work/gtk-$version ]] || tar -xf "$archive" -C "$work"
if ! grep -Fq 'g_clear_object (&self->src);' "$work/gtk-$version/gtk/media/gtkgstmediafile.c"; then
  patch --batch --forward -d "$work/gtk-$version" -p1 < "$root/packaging/macos/gtk-media-cleanup.patch"
fi
build=$work/gtk-build
meson setup --reconfigure "$build" "$work/gtk-$version" --prefix="$prefix" --libdir=lib \
  --buildtype=release --wrap-mode=nofallback \
  -Dmedia-gstreamer=enabled -Dmacos-backend=true -Dx11-backend=false \
  -Dwayland-backend=false -Dbroadway-backend=false -Dvulkan=disabled \
  -Dprint-cups=disabled -Dintrospection=disabled -Ddocumentation=false \
  -Dbuild-demos=false -Dbuild-examples=false -Dbuild-tests=false -Dbuild-testsuite=false
meson compile -C "$build" -j "${SNAPX_BUILD_JOBS:-4}"
meson install -C "$build"
# The map renderer only needs protobuf-c's C runtime, not protoc or the C++
# protobuf/Abseil dependency family used by unrelated multimedia plugins.
proto_archive=$work/protobuf-c-1.5.2.tar.gz
[[ -f $proto_archive ]] || curl -fL --retry 3 https://github.com/protobuf-c/protobuf-c/releases/download/v1.5.2/protobuf-c-1.5.2.tar.gz -o "$proto_archive"
echo "e2c86271873a79c92b58fef7ebf8de1aa0df4738347a8bd5d4e65a80a16d0d24  $proto_archive" | shasum -a 256 -c -
[[ -d $work/protobuf-c-1.5.2 ]] || tar -xf "$proto_archive" -C "$work"
clang -O2 -dynamiclib -mmacosx-version-min=13.0 -I"$work/protobuf-c-1.5.2" \
  "$work/protobuf-c-1.5.2/protobuf-c/protobuf-c.c" -o "$prefix/lib/libprotobuf-c.1.dylib" \
  -install_name @rpath/libprotobuf-c.1.dylib
ln -sfn libprotobuf-c.1.dylib "$prefix/lib/libprotobuf-c.dylib"
mkdir -p "$prefix/include/protobuf-c" "$prefix/share/licenses/protobuf-c"
cp "$work/protobuf-c-1.5.2/protobuf-c/protobuf-c.h" "$prefix/include/protobuf-c/"
cp "$work/protobuf-c-1.5.2/LICENSE" "$prefix/share/licenses/protobuf-c/"
cat > "$prefix/lib/pkgconfig/libprotobuf-c.pc" <<EOF
prefix=$prefix
libdir=\${prefix}/lib
includedir=\${prefix}/include
Name: protobuf-c
Description: Protocol Buffers C runtime
Version: 1.5.2
Libs: -L\${libdir} -lprotobuf-c
Cflags: -I\${includedir}
EOF
shumate_archive=$work/libshumate-1.7.1.tar.xz
[[ -f $shumate_archive ]] || curl -fL --retry 3 https://download.gnome.org/sources/libshumate/1.7/libshumate-1.7.1.tar.xz -o "$shumate_archive"
echo "5316878f7d6a2124d8d53bdd3a34b3656f1c2337b2082aa59ed667969c0bd8f4  $shumate_archive" | shasum -a 256 -c -
[[ -d $work/libshumate-1.7.1 ]] || tar -xf "$shumate_archive" -C "$work"
meson setup --reconfigure "$work/shumate-build" "$work/libshumate-1.7.1" \
  --prefix="$prefix" --libdir=lib --buildtype=release --wrap-mode=nofallback \
  -Dgir=false -Dvapi=false -Dgtk_doc=false -Ddemos=false
meson compile -C "$work/shumate-build" -j "${SNAPX_BUILD_JOBS:-4}"
meson install -C "$work/shumate-build"
mkdir -p "$prefix/share/licenses/gtk" "$prefix/share/licenses/libshumate"
cp "$work/gtk-$version/COPYING" "$prefix/share/licenses/gtk/"
cp "$root/packaging/macos/gtk-media-cleanup.patch" "$prefix/share/licenses/gtk/"
cp "$work/libshumate-1.7.1/COPYING" "$prefix/share/licenses/libshumate/"
conda list -p "$prefix" --explicit > "$prefix/snapx-preview-packages.txt"
# Conda keeps upstream licence texts in its package cache, not in the prefix.
# Copy them while that exact cache is available, before assembling the app.
python3 - "$prefix" "$work" <<'PY_LICENSES'
import json, shutil, sys
from pathlib import Path
prefix = Path(sys.argv[1])
manifest = []
for metadata in sorted((prefix / "conda-meta").glob("*.json")):
    item = json.loads(metadata.read_text())
    source = Path(item.get("link", {}).get("source", "")) / "info/licenses"
    target = prefix / "share/licenses" / ("conda-" + item["name"])
    if source.is_dir():
        shutil.copytree(source, target, dirs_exist_ok=True, ignore_dangling_symlinks=True)
        for link in source.rglob("*"):
            if link.is_symlink() and not link.exists():
                # json-glib's Conda package contains a dangling COPYING link
                # to the standard LGPL text. GTK ships that same full text.
                if Path(link.readlink()).name != "LGPL-2.1-or-later.txt":
                    raise RuntimeError(f"Unresolved upstream license: {link}")
                destination = target / link.relative_to(source)
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(Path(sys.argv[2]) / "gtk-4.24.1/COPYING", destination)
    manifest.append({key: item.get(key) for key in ("name", "version", "build", "license", "url", "sha256")})
(prefix / "snapx-preview-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
PY_LICENSES
"$prefix/bin/ffmpeg" -buildconf > "$prefix/snapx-ffmpeg-build.txt" 2>&1
printf '%s\n' "$recipe" > "$prefix/.snapx-preview-runtime-v1"
echo "preview-runtime.sh: ready at $prefix"
