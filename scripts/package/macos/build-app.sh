#!/bin/bash
# Builds and assembles Snapx.app for direct distribution on Apple Silicon.
#
#   scripts/package/macos/build-app.sh [--skip-build] [--output DIR]
#
# The bundle is assembled but not signed; run scripts/package/macos/sign.sh
# afterwards. This script is deliberately strict: it fails rather than produce
# an app whose Mach-O load commands still point at the checkout, Homebrew or a
# user home directory. `--skip-build` reuses target/release binaries.
#
# Layout:
#   Snapx.app/Contents/Info.plist
#   Snapx.app/Contents/MacOS/{snapx-quick,snapx,versatiles}
#   Snapx.app/Contents/Helpers/DecisionRuntime/{bin,lib}
#   Snapx.app/Contents/Frameworks/{libllama*.dylib,libggml*,libmtmd*,GTK/GLib closure}
#   Snapx.app/Contents/Resources/{Snapx.icns,LICENSE,THIRD_PARTY_NOTICES.md,share/...,etc/fonts/...}
#
# Environment overrides:
#   SNAPX_LLAMA_DIR, SNAPX_DECISION_PREFIX, SNAPX_VERSION, SNAPX_BUILD_NUMBER, CARGO, CARGO_TARGET_DIR.
set -euo pipefail

die() { echo "build-app.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: build-app.sh [--skip-build] [--output DIR] [--llama-dir DIR]

  --skip-build     use target/release/snapx-quick and snapx instead of building
  --output DIR     directory that receives Snapx.app (default target/package/macos)
  --llama-dir DIR  llama.cpp prefix with lib/ and bin/ (default Vendor/llama)
EOF
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
app_id=org.snapxsearch.Snapx
# Prefer the macOS 11-targeted conda GTK closure when it is present. Homebrew's
# current bottles target the host OS and cannot satisfy LSMinimumSystemVersion=13.
gtk_runtime=${SNAPX_GTK_PREFIX:-$root/Vendor/gtk-preview}
[[ -f $gtk_runtime/.snapx-preview-runtime-v1 ]] \
  || die "missing preview runtime; run scripts/package/macos/preview-runtime.sh first"
[[ -f $gtk_runtime/.snapx-gstreamer-gl-v1 ]] \
  || die "missing accessory-safe GL runtime; run scripts/package/macos/preview-runtime.sh first"
if [[ -d $gtk_runtime/lib/pkgconfig ]]; then
  export PKG_CONFIG_PATH="$gtk_runtime/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
  export PKG_CONFIG_LIBDIR="$gtk_runtime/lib/pkgconfig:$gtk_runtime/share/pkgconfig"
  export LIBRARY_PATH="$gtk_runtime/lib:${LIBRARY_PATH:-}"
  export DYLD_LIBRARY_PATH="$gtk_runtime/lib:${DYLD_LIBRARY_PATH:-}"
fi
output=
skip_build=0
llama_prefix=
while (( $# )); do
  case $1 in
    --skip-build) skip_build=1; shift ;;
    --output) [[ $# -ge 2 ]] || die "--output needs a value"; output=$2; shift 2 ;;
    --llama-dir) [[ $# -ge 2 ]] || die "--llama-dir needs a value"; llama_prefix=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ $(uname -s) == Darwin ]] || die "the macOS bundle can only be assembled on macOS"
[[ $app_id == org.snapxsearch.Snapx ]] || die "unexpected bundle identity"
for tool in install_name_tool otool plutil file ditto; do
  command -v "$tool" > /dev/null 2>&1 || die "$tool is required"
done

output=${output:-$root/target/package/macos}
[[ $output == /* ]] || output=$root/$output
app=$output/Snapx.app
contents=$app/Contents
macos=$contents/MacOS
frameworks=$contents/Frameworks
resources=$contents/Resources
decision_prefix=${SNAPX_DECISION_PREFIX:-${SNAPX_DECISION_BUILD_DIR:-$root/Vendor/decision-macos}/runtime}
llama_prefix=${llama_prefix:-${SNAPX_LLAMA_DIR:-$root/Vendor/llama}}
[[ $llama_prefix == /* ]] || llama_prefix=$root/$llama_prefix
llama_lib=$llama_prefix/lib
[[ -d $llama_lib ]] || die "missing $llama_lib; run scripts/build-llama.sh first"
[[ -x $decision_prefix/bin/llama-server && -f $decision_prefix/LICENSE ]] \
  || die "missing managed Decision runtime; run bash scripts/package/macos/build-decision-runtime.sh first"

cargo=${CARGO:-cargo}
target_dir=${CARGO_TARGET_DIR:-$root/target}
[[ $target_dir == /* ]] || target_dir=$root/$target_dir
bin_dir=$target_dir/release

# Downloads must work from Finder on a clean Mac, without a converter on PATH.
maps_prefix=${SNAPX_VERSATILES_PREFIX:-$root/Vendor/versatiles-macos}
bash "$root/scripts/setup-maps.sh" --destination "$maps_prefix/bin/versatiles"

if (( skip_build )); then
  [[ -x $bin_dir/snapx-quick && -x $bin_dir/snapx ]] \
    || die "--skip-build needs $bin_dir/snapx-quick and $bin_dir/snapx"
else
  command -v "$cargo" > /dev/null 2>&1 || die "cargo is required; pass --skip-build to reuse release binaries"
  echo "build-app.sh: building release binaries (native features, offline maps and previews)"
  export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
  cd "$root"
  "$cargo" build --release --locked --no-default-features --features native \
    -p snapx-app --bin snapx
  "$cargo" build --release --locked --no-default-features --features native,maps \
    -p snapx-gtk --bin snapx-quick
  [[ -x $bin_dir/snapx-quick && -x $bin_dir/snapx ]] \
    || die "cargo did not produce $bin_dir/snapx-quick and $bin_dir/snapx"
fi

# Release builds can supply a monotonically increasing build number.
version=${SNAPX_VERSION:-}
if [[ -z $version ]]; then
  version=$(awk '/^\[package\]/{inside=1; next} /^\[/{inside=0} inside && /^version[[:space:]]*=/ {gsub(/["[:space:]]/, "", $3); print $3; exit}' "$root/Cargo.toml")
fi
[[ $version =~ ^[0-9]+(\.[0-9]+)*$ ]] || die "invalid version: '$version'"
build_number=${SNAPX_BUILD_NUMBER:-1}
[[ $build_number =~ ^[1-9][0-9]*$ ]] || die "SNAPX_BUILD_NUMBER must be a positive integer"

# Start from a clean bundle so a removed resource cannot survive a rebuild.
rm -rf "$app"
mkdir -p "$macos" "$frameworks" "$resources"
install -m 0755 "$bin_dir/snapx-quick" "$macos/snapx-quick"
install -m 0755 "$bin_dir/snapx" "$macos/snapx"
install -m 0755 "$maps_prefix/bin/versatiles" "$macos/versatiles"
install -m 0644 "$maps_prefix/bin/versatiles.LICENSE" "$resources/VersaTiles.LICENSE"

# Executables and plugins are loaded dynamically, so the ordinary dylib closure
# cannot discover them. Seed it before the closure walk and sign every member.
for tool in ffmpeg ffprobe ffplay pdftoppm pdftotext pdfinfo pdfimages ddjvu bsdtar gst-inspect-1.0 gst-discoverer-1.0; do
  [[ -x $gtk_runtime/bin/$tool ]] || die "preview runtime lacks $tool"
  install -m 0755 "$gtk_runtime/bin/$tool" "$macos/$tool"
done
# The upstream CLI embeds the build prefix for CMaps. The indexer uses the
# same Poppler with an explicit bundle-relative data directory.
mkdir -p "$resources/share"
ditto "$gtk_runtime/share/poppler" "$resources/share/poppler"
clang++ -std=c++20 -O2 -mmacosx-version-min=13.0 -I"$gtk_runtime/include/poppler" \
  "$root/scripts/package/macos/pdf-text.cpp" -L"$gtk_runtime/lib" -lpoppler \
  -Wl,-rpath,"$gtk_runtime/lib" -o "$macos/snapx-pdf-text"
scanner=$(find "$gtk_runtime" -name gst-plugin-scanner -type f -print -quit)
[[ -n $scanner ]] || die 'preview runtime lacks gst-plugin-scanner'
install -m 0755 "$scanner" "$macos/gst-plugin-scanner"
mkdir -p "$resources/lib/gstreamer-1.0"
while IFS= read -r plugin; do
  [[ -z $plugin || $plugin == \#* ]] && continue
  module=$gtk_runtime/lib/gstreamer-1.0/libgst$plugin.dylib
  [[ -f $module ]] || die "missing local preview plugin: $plugin"
  install -m 0755 "$module" "$resources/lib/gstreamer-1.0/"
done < "$root/packaging/macos/preview-gstreamer-plugins.txt"
install -m 0644 "$root/packaging/macos/preview-gstreamer-plugins.txt" "$resources/preview-gstreamer-plugins.txt"
# SDL2-compat (used by FFplay) dlopens SDL3 by this unversioned sibling
# name. It is absent from otool -L and must seed the closure explicitly.
[[ -f $gtk_runtime/lib/libSDL3.0.dylib ]] || die 'preview runtime lacks SDL3 for audio playback'
install -m 0755 "$gtk_runtime/lib/libSDL3.0.dylib" "$frameworks/libSDL3.0.dylib"
ln -sfn libSDL3.0.dylib "$frameworks/libSDL3.dylib"
if [[ -d $gtk_runtime/lib/gio/modules ]]; then
  mkdir -p "$resources/lib/gio/modules"
  cp -R "$gtk_runtime/lib/gio/modules/." "$resources/lib/gio/modules/"
fi
clang -O2 -fobjc-arc -mmacosx-version-min=13.0 \
  "$root/apps/snapx-gtk/csrc/macos_preview_render.m" -o "$macos/snapx-preview-render" \
  -framework AppKit -framework ImageIO -framework PDFKit -framework QuickLookThumbnailing -framework Vision
install -m 0644 "$gtk_runtime/snapx-preview-packages.txt" "$resources/preview-packages.txt"
install -m 0644 "$gtk_runtime/snapx-preview-manifest.json" "$resources/preview-manifest.json"
install -m 0644 "$gtk_runtime/snapx-gstreamer-gl.json" "$resources/preview-gstreamer-gl.json"
install -m 0644 "$gtk_runtime/snapx-ffmpeg-build.txt" "$resources/preview-ffmpeg-build.txt"
mkdir -p "$resources/preview-licenses"
for package in "$gtk_runtime/share/licenses/"*; do
  [[ -e $package ]] || continue
  cp -R "$package" "$resources/preview-licenses/"
done

# Embedding libraries and the separate managed Decision runtime. Its private
# libraries must never take part in the app's Frameworks dependency closure.
llama_files=0
llama_symlinks=()
for src in "$llama_lib"/*; do
  [[ -e $src || -L $src ]] || continue
  name=${src##*/}
  case $name in
    *.dylib|*.so) ;;
    *) continue ;;
  esac
  if [[ -L $src ]]; then
    llama_symlinks+=("$src")
  else
    rm -f "$frameworks/$name"
    cp -p "$src" "$frameworks/$name"
    chmod u+w "$frameworks/$name"
  fi
  llama_files=$((llama_files + 1))
done
# Recreate the version symlinks after every regular file exists; this keeps
# both @rpath/libfoo.dylib and @rpath/libfoo.0.dylib resolvable.
if (( ${#llama_symlinks[@]} > 0 )); then
  for src in "${llama_symlinks[@]}"; do
    ln -sfn "$(readlink "$src")" "$frameworks/${src##*/}"
  done
fi
(( llama_files > 0 )) || die "no .dylib or .so files in $llama_lib"
decision=$contents/Helpers/DecisionRuntime
mkdir -p "$decision/bin"
install -m 0755 "$decision_prefix/bin/llama-server" "$decision/bin/llama-server"
install -m 0644 "$decision_prefix/LICENSE" "$resources/DecisionRuntime.LICENSE"

plist=$contents/Info.plist
sed -e "s|@VERSION@|$version|g" -e "s|@BUILD_NUMBER@|$build_number|g" \
  "$root/packaging/macos/Info.plist.in" > "$plist"
plutil -lint "$plist" > /dev/null || die "generated Info.plist is not valid"
[[ $(plutil -extract CFBundleIdentifier raw -o - "$plist") == "$app_id" ]] \
  || die "Info.plist bundle identifier does not match $app_id"
printf 'APPL????' > "$contents/PkgInfo"

icon_src=$root/packaging/macos/Snapx.icns
# Snapx.icns is generated from the app icon SVG by scripts/render-brand-assets.sh.
if [[ -f $icon_src ]]; then
  install -m 0644 "$icon_src" "$resources/Snapx.icns"
else
  # Keep the plist honest when the icon asset is not available.
  /usr/libexec/PlistBuddy -c 'Delete :CFBundleIconFile' "$plist" > /dev/null 2>&1 || true
  echo "build-app.sh: warning: packaging/macos/Snapx.icns is absent; building without an icon" >&2
fi

# Notices and licence are part of the signed bundle.
[[ -f $root/LICENSE ]] || die "missing LICENSE"
install -m 0644 "$root/LICENSE" "$resources/LICENSE"
if [[ -f $root/THIRD_PARTY_NOTICES.md ]]; then
  install -m 0644 "$root/THIRD_PARTY_NOTICES.md" "$resources/THIRD_PARTY_NOTICES.md"
fi

# Setup downloads/installations are explicit; these are the read-only helper and
# face-model resources discovered from the finished application bundle.
mkdir -p "$resources/ocr" "$resources/faces"
install -m 0644 "$root/ocr/snapx_ocr.py" "$resources/ocr/snapx_ocr.py"
install -m 0644 "$root/app/data/faces/"{*.onnx,*.LICENSE,worker.py} "$resources/faces/"

pkg_prefix() { pkg-config --variable=prefix "$1" 2> /dev/null || true; }
brew_prefix=
if command -v brew > /dev/null 2>&1; then
  brew_prefix=$(brew --prefix 2> /dev/null || true)
fi
gtk_prefix=$(pkg_prefix gtk4)
glib_prefix=$(pkg_prefix glib-2.0)
fontconfig_prefix=$(pkg_prefix fontconfig)
if [[ -z $gtk_prefix && -n $brew_prefix && -d $brew_prefix/opt/gtk4 ]]; then
  gtk_prefix=$brew_prefix/opt/gtk4
fi
if [[ -z $glib_prefix && -n $brew_prefix && -d $brew_prefix/opt/glib ]]; then
  glib_prefix=$brew_prefix/opt/glib
fi
if [[ -z $fontconfig_prefix && -n $brew_prefix && -d $brew_prefix/opt/fontconfig ]]; then
  fontconfig_prefix=$brew_prefix/opt/fontconfig
fi

# Copy a share subtree from the first prefix that has it. Homebrew's GTK data
# lives in the global prefix while pkg-config's prefix points at the keg.
copy_share_tree() {
  local rel=$1 dest=$2 prefix
  for prefix in "$gtk_prefix" "$glib_prefix" "$fontconfig_prefix" "$brew_prefix"; do
    [[ -n $prefix && -e $prefix/$rel ]] || continue
    mkdir -p "$dest"
    # Homebrew's share tree is full of absolute symlinks into Cellar; following
    # them is what keeps the bundle self-contained on a clean machine.
    if command -v rsync > /dev/null 2>&1; then
      rsync -aL "$prefix/$rel/" "$dest/"
    else
      cp -RL "$prefix/$rel/." "$dest/"
    fi
    return 0
  done
  return 1
}

copy_share_tree share/icons/hicolor "$resources/share/icons/hicolor" || true
# Snapx's minimal symbolic theme: no system Adwaita/icon-theme dependency.
mkdir -p "$resources/share/icons"
ditto "$root/app/data/icons/" "$resources/share/icons/"
copy_share_tree share/locale "$resources/share/locale" || true
copy_share_tree share/gtk-4.0 "$resources/share/gtk-4.0" || true
copy_share_tree share/mime "$resources/share/mime" || true
copy_share_tree share/fontconfig "$resources/share/fontconfig" || true
copy_share_tree etc/fonts "$resources/etc/fonts" || true

# GSettings schemas from every GLib/GTK prefix, compiled for the bundle. A GTK
# build without schemas cannot start; fail instead of shipping it.
schemas=$resources/share/glib-2.0/schemas
for prefix in "$gtk_prefix" "$glib_prefix" "$brew_prefix"; do
  [[ -n $prefix && -d $prefix/share/glib-2.0/schemas ]] || continue
  mkdir -p "$schemas"
  if command -v rsync > /dev/null 2>&1; then
    rsync -aL "$prefix/share/glib-2.0/schemas/" "$schemas/"
  else
    cp -RL "$prefix/share/glib-2.0/schemas/." "$schemas/"
  fi
done
if [[ -d $schemas ]]; then
  rm -f "$schemas/gschemas.compiled"
  if ls "$schemas"/*.gschema.xml > /dev/null 2>&1; then
    compiler=$(pkg-config --variable=glib_compile_schemas glib-2.0 2> /dev/null || true)
    [[ -n $compiler && -x $compiler ]] || compiler=$(command -v glib-compile-schemas || true)
    [[ -n $compiler ]] || die "glib-compile-schemas is required to compile $schemas"
    "$compiler" --strict --targetdir="$schemas" "$schemas"
  fi
elif [[ -n $gtk_prefix ]]; then
  die "GTK is installed but no GSettings schemas were found for the bundle"
fi

# GDK pixbuf loaders (SVG, GIF, ...) are plugins, not part of libgdk_pixbuf.
pixbuf_libdir=$(pkg-config --variable=libdir gdk-pixbuf-2.0 2> /dev/null || true)
pixbuf_moduledir=$(pkg-config --variable=gdk_pixbuf_moduledir gdk-pixbuf-2.0 2> /dev/null || true)
[[ -n $pixbuf_moduledir ]] || pixbuf_moduledir=$pixbuf_libdir/gdk-pixbuf-2.0/2.10.0/loaders
if [[ -d $pixbuf_moduledir ]]; then
  bundle_pixbuf=$resources/lib/gdk-pixbuf-2.0/2.10.0/loaders
  bundle_pixbuf_rel=Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders
  loader_cache=$resources/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache
  mkdir -p "$bundle_pixbuf"
  # Loaders are shared objects on Linux and dylibs on macOS; librsvg's SVG
  # loader in particular is a .dylib. Copy every loadable module, not just *.so.
  loader_modules=()
  for src in "$pixbuf_moduledir"/*; do
    [[ -e $src || -L $src ]] || continue
    case ${src##*/} in
      *.so|*.dylib) ;;
      *) continue ;;
    esac
    dest=$bundle_pixbuf/${src##*/}
    cp -Lf "$src" "$dest"
    chmod u+w "$dest"
    loader_modules+=("$dest")
  done
  (( ${#loader_modules[@]} > 0 )) \
    || die "no gdk-pixbuf loader modules in $pixbuf_moduledir"
  query=$(pkg-config --variable=gdk_pixbuf_query_loaders gdk-pixbuf-2.0 2> /dev/null || true)
  [[ -n $query && -x $query ]] || query=$(command -v gdk-pixbuf-query-loaders || true)
  [[ -n $query ]] || die "gdk-pixbuf-query-loaders is required to build the loader cache"
  # query-loaders always records absolute paths. gdk-pixbuf's relocatable macOS
  # build resolves a relative cache entry against the directory containing the
  # running executable (Contents/), so store loader paths below Contents instead
  # of the checkout/build directory. This also keeps decoding working after the
  # bundle is moved.
  "$query" "${loader_modules[@]}" > "$loader_cache.tmp"
  awk -v prefix="\"$bundle_pixbuf/" -v rel="\"$bundle_pixbuf_rel/" '
    index($0, prefix) == 1 { print rel substr($0, length(prefix) + 1); next }
    { print }
  ' "$loader_cache.tmp" > "$loader_cache"
  rm -f "$loader_cache.tmp"
  if grep -Fq "$root" "$loader_cache" || grep -Fq "$bundle_pixbuf" "$loader_cache"; then
    die "gdk-pixbuf loader cache contains a checkout or build path"
  fi
  # Validate the cache structure rather than raw lines: an XPM loader signature
  # is the literal string "/*", not an absolute path.
  cache_modules=0
  while IFS= read -r module; do
    [[ -n $module ]] || continue
    cache_modules=$((cache_modules + 1))
    case $module in
      /*) die "gdk-pixbuf loader cache has an absolute module path: $module" ;;
      "$bundle_pixbuf_rel"/*) ;;
      *) die "gdk-pixbuf loader cache module escapes the loader dir: $module" ;;
    esac
    # A relative path can start inside the loader directory and still escape via
    # ".." components; reject that lexically so the cache cannot point elsewhere.
    case "/$module/" in
      */../*) die "gdk-pixbuf loader cache module contains a parent traversal: $module" ;;
    esac
  done < <(awk '
    function quoted(line,    s, out, i, c) {
      if (substr(line, 1, 1) != "\"") return ""
      s = substr(line, 2)
      out = ""
      for (i = 1; i <= length(s); i++) {
        c = substr(s, i, 1)
        if (c == "\\") { i++; out = out substr(s, i, 1); continue }
        if (c == "\"") break
        out = out c
      }
      return out
    }
    /^[[:space:]]*$/ { field = 0; next }
    /^[[:space:]]*#/ { next }
    {
      line = $0
      sub(/^[[:space:]]+/, "", line)
      if (substr(line, 1, 1) != "\"") next
      val = quoted(line)
      if (field == 0) { print val; field = 1; next }
      if (field == 1) { field = 2; next }
    }
  ' "$loader_cache")
  [[ $cache_modules -eq ${#loader_modules[@]} ]] \
    || die "gdk-pixbuf loader cache lists $cache_modules of ${#loader_modules[@]} modules"
  # The GUI renders SVG icons and animated GIFs; a bundle without these decoders
  # silently loses UI assets on a clean machine, so fail the build here.
  awk -F'"' '$2 == "svg" { found = 1 } $2 == "gif" { found_gif = 1 } END { exit !(found && found_gif) }' \
    "$loader_cache" \
    || die "gdk-pixbuf build lacks SVG or GIF loader modules"
fi

# --- Mach-O closure -------------------------------------------------------
# Walk every bundled Mach-O, copy absolute non-system dependencies into
# Frameworks, rewrite them to @rpath, and remove stale LC_RPATH entries. The
# loop repeats because a copied dylib can bring more dependencies.
is_macho() { file -b "$1" 2> /dev/null | grep -q 'Mach-O'; }
# Audit and normalize the whole payload. Resource loaders under
# Contents/Resources/lib are loadable Mach-O and must participate in the
# dependency closure just like Frameworks dylibs.
bundle_roots=("$macos" "$frameworks" "$resources")
allowed_dep() {
  # Only system paths are already satisfied. @rpath/@loader_path/@executable_path
  # still need the closure walk to resolve or copy their target.
  case $1 in
    /System/Library/*|/usr/lib/*|/Library/Apple/*) return 0 ;;
  esac
  return 1
}
search_dirs=("$llama_lib")
gtk_libdir=$(pkg-config --variable=libdir gtk4 2> /dev/null || true)
glib_libdir=$(pkg-config --variable=libdir glib-2.0 2> /dev/null || true)
[[ -z $gtk_libdir ]] || search_dirs+=("$gtk_libdir")
[[ -z $glib_libdir ]] || search_dirs+=("$glib_libdir")
[[ -z $pixbuf_moduledir ]] || search_dirs+=("$pixbuf_moduledir")
[[ -z $brew_prefix ]] || search_dirs+=("$brew_prefix/lib")
[[ ! -d /usr/local/lib ]] || search_dirs+=("/usr/local/lib")

# Rewriting a load command invalidates any existing signature. Every bundled
# Mach-O is re-signed by sign.sh afterwards, so install_name_tool's notice is
# expected; filter just that line and keep real diagnostics.
install_name_edit() {
  local diagnostics status=0
  diagnostics=$(install_name_tool "$@" 2>&1) || status=$?
  if [[ -n $diagnostics ]]; then printf '%s\n' "$diagnostics" | sed '/will invalidate the code signature/d' >&2; fi
  return "$status"
}

normalize_macho() {
  local file=$1 dep rel base dest id prefix found
  otool -L "$file" > /dev/null 2>&1 || die "otool cannot read $file"
  # A dylib's own install name must not be an absolute build path. Resource
  # loader dylibs (librsvg's SVG loader) carry the CI build directory as their
  # LC_ID_DYLIB even though nothing links them by name.
  id=$(otool -D "$file" 2> /dev/null | sed -n '2p' || true)
  case $id in
    ''|@rpath/*|@loader_path/*|@executable_path/*) ;;
    *)
      id="@rpath/${file##*/}"
      install_name_edit -id "$id" "$file"
      ;;
  esac

  # otool -L repeats a dylib's own LC_ID_DYLIB as its first entry; it is not a
  # dependency of the file itself.
  while IFS= read -r dep; do
    [[ -n $dep && $dep != "$id" ]] || continue
    allowed_dep "$dep" && continue
    case $dep in
      @rpath/*)
        rel=${dep#@rpath/}
        if [[ ! -e $frameworks/$rel ]]; then
          found=0
          for prefix in "${search_dirs[@]}"; do
            if [[ -e $prefix/$rel ]]; then
              mkdir -p "$(dirname "$frameworks/$rel")"
              cp -L "$prefix/$rel" "$frameworks/$rel"
              chmod u+w "$frameworks/$rel"
              found=1
              break
            fi
          done
          (( found )) || die "$file references $dep, which is not in the bundle"
        fi
        ;;
      @loader_path/*)
        rel=${dep#@loader_path/}
        [[ -e $(dirname "$file")/$rel ]] \
          || die "$file references $dep, which is not next to it"
        ;;
      @executable_path/*)
        rel=${dep#@executable_path/}
        [[ -e $macos/$rel ]] || die "$file references $dep, which is not in Contents/MacOS"
        ;;
      *.framework/*)
        die "non-system framework dependency is not supported by this bundler: $dep"
        ;;
      *)
        [[ -e $dep ]] || die "$file references missing dependency $dep"
        base=${dep##*/}
        dest=$frameworks/$base
        if [[ ! -e $dest ]]; then
          cp -L "$dep" "$dest"
          chmod u+w "$dest"
        fi
        install_name_edit -change "$dep" "@rpath/$base" "$file"
        ;;
    esac
  done < <(otool -L "$file" | awk 'NR > 1 { print $1 }')

  # Any absolute LC_RPATH is a build/Homebrew leak.
  while IFS= read -r rel; do
    [[ -n $rel ]] || continue
    case $rel in
      @executable_path|@loader_path|@executable_path/*|@loader_path/*) ;;
      *) install_name_tool -delete_rpath "$rel" "$file" 2> /dev/null || true ;;
    esac
  done < <(otool -l "$file" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}')
}

pass=0
while (( pass < 20 )); do
  pass=$((pass + 1))
  before=$(find "$frameworks" -type f | wc -l | tr -d ' ')
  while IFS= read -r file; do
    [[ -L $file ]] && continue
    is_macho "$file" || continue
    normalize_macho "$file"
  done < <(python3 "$root/scripts/package/macos/macho-files.py" "${bundle_roots[@]}")
  after=$(find "$frameworks" -type f | wc -l | tr -d ' ')
  [[ $after -eq $before ]] && break
done
(( pass < 20 )) || die "dependency closure did not settle after 20 passes"

ensure_rpath() {
  local file=$1 rpath=$2
  if otool -l "$file" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}' | grep -Fxq "$rpath"; then
    return 0
  fi
  install_name_edit -add_rpath "$rpath" "$file"
}
prune_rpaths() {
  local file=$1 keep=$2 rpath
  while IFS= read -r rpath; do
    [[ -n $rpath && $rpath != "$keep" ]] || continue
    install_name_tool -delete_rpath "$rpath" "$file" 2> /dev/null || true
  done < <(otool -l "$file" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}')
}
while IFS= read -r file; do
  [[ -L $file ]] && continue
  is_macho "$file" || continue
  case $file in
    "$macos"/*)
      prune_rpaths "$file" '@executable_path/../Frameworks'
      ensure_rpath "$file" '@executable_path/../Frameworks'
      ;;
    "$frameworks"/*)
      prune_rpaths "$file" '@loader_path'
      ensure_rpath "$file" '@loader_path'
      ;;
    *)
      # Loadable resource modules live below Contents/Resources/lib. Their
      # @rpath dependencies (librsvg, libgdk_pixbuf, ...) are in
      # Contents/Frameworks, so anchor the rpath to the app executable rather
      # than their own deeply nested directory.
      prune_rpaths "$file" '@executable_path/../Frameworks'
      ensure_rpath "$file" '@executable_path/../Frameworks'
      ;;
  esac
done < <(python3 "$root/scripts/package/macos/macho-files.py" "${bundle_roots[@]}")

# Final build-time audit: verify.sh repeats this against the signed bundle.
audit_macho() {
  local file=$1 dep rel id
  otool -L "$file" > /dev/null 2>&1 || die "otool cannot read $file"
  id=$(otool -D "$file" 2> /dev/null | sed -n '2p' || true)
  case $id in
    ''|@rpath/*|@loader_path/*|@executable_path/*) ;;
    *) die "$file still has an external install name: $id" ;;
  esac
  while IFS= read -r dep; do
    [[ -n $dep && $dep != "$id" ]] || continue
    case $dep in
      @rpath/*)
        rel=${dep#@rpath/}
        [[ -e $frameworks/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      @loader_path/*)
        rel=${dep#@loader_path/}
        [[ -e $(dirname "$file")/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      @executable_path/*)
        rel=${dep#@executable_path/}
        [[ -e $macos/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      /System/Library/*|/usr/lib/*|/Library/Apple/*) ;;
      *) die "$file still has an external dependency: $dep" ;;
    esac
  done < <(otool -L "$file" | awk 'NR > 1 { print $1 }')
  while IFS= read -r rel; do
    [[ -n $rel ]] || continue
    case $rel in
      @executable_path|@loader_path|@executable_path/*|@loader_path/*) ;;
      *) die "$file still has an external LC_RPATH: $rel" ;;
    esac
  done < <(otool -l "$file" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}')
}
while IFS= read -r file; do
  [[ -L $file ]] && continue
  is_macho "$file" || continue
  audit_macho "$file"
done < <(python3 "$root/scripts/package/macos/macho-files.py" "${bundle_roots[@]}")

echo "Built $app (version $version, build $build_number, $llama_files llama files)"
echo "Next: scripts/package/macos/sign.sh --app \"$app\""
