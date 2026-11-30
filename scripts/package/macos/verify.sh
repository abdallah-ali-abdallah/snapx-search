#!/bin/bash
# Verifies a packed Snapx.app without running the build again.
#
#   scripts/package/macos/verify.sh [--adhoc] [--smoke] [--arch arm64]
#   scripts/package/macos/verify.sh --check-bundle --app PATH [--require-signatures]
#
# The default is the release contract: every Mach-O in the bundle (including
# gdk-pixbuf resource loaders below Contents/Resources/lib) is self-contained
# and signed, the loader cache is relocatable, a strict code signature is
# present, Gatekeeper accepts the app, a stapled notarization ticket exists, and
# SVG/GIF decoding works from a copy of the bundle at a different path. Use
# `--adhoc` for pull-request builds (no Gatekeeper/stapler check) and
# `--no-gatekeeper` for a Developer ID build that has not been notarized yet.
#
# `--check-bundle` is the internal fixture mode used by
# scripts/package/macos/tests: it runs only the bundle-wide Mach-O/cache audit
# and does not require an Info.plist, a signature, or a decode runtime. Add
# `--require-signatures` to also demand a valid signature on every Mach-O.
# The relocated decode check needs the Xcode command-line tools (clang); pass
# `--skip-decode` on hosts where only the signed app can be inspected.
set -euo pipefail

die() { echo "verify.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: verify.sh [--app PATH] [--adhoc | --no-gatekeeper] [--smoke] [--arch ARCH]
                 [--minimum-os VERSION] [--skip-decode]
usage: verify.sh --check-bundle --app PATH [--require-signatures]

  --app PATH            Snapx.app (default target/package/macos/Snapx.app)
  --adhoc               skip Gatekeeper and stapler checks (ad-hoc signature)
  --no-gatekeeper       skip Gatekeeper and stapler checks (signed, pre-notarization)
  --smoke               also launch snapx-quick --background for a bounded time
  --arch ARCH           require this architecture in the main executable (e.g. arm64)
  --minimum-os V        bundle deployment target (default 13.0)
  --skip-decode         skip the relocated SVG/GIF decode check
  --check-bundle        audit an existing bundle without plist/signature/decode checks
  --require-signatures  with --check-bundle, require each Mach-O to be signed
EOF
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
app=$root/target/package/macos/Snapx.app
gatekeeper=1
smoke_gui=0
required_arch=
minimum_os=13.0
decode=1
check_bundle=0
require_signatures=0
while (( $# )); do
  case $1 in
    --app) [[ $# -ge 2 ]] || die "--app needs a value"; app=$2; shift 2 ;;
    --adhoc) gatekeeper=0; shift ;;
    --no-gatekeeper) gatekeeper=0; shift ;;
    --smoke) smoke_gui=1; shift ;;
    --arch) [[ $# -ge 2 ]] || die "--arch needs a value"; required_arch=$2; shift 2 ;;
    --minimum-os) [[ $# -ge 2 ]] || die "--minimum-os needs a value"; minimum_os=$2; shift 2 ;;
    --skip-decode) decode=0; shift ;;
    --check-bundle) check_bundle=1; shift ;;
    --require-signatures) require_signatures=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

contents=$app/Contents
macos=$contents/MacOS
frameworks=$contents/Frameworks
resources=$contents/Resources
decision=$contents/Helpers/DecisionRuntime
plist=$contents/Info.plist
loader_dir_rel=Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders
loader_cache_rel=Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache
[[ -d $app ]] || die "no app bundle at $app"
for path in "$macos/snapx-quick" "$macos/snapx" "$frameworks" "$resources"; do
  [[ -e $path ]] || die "missing bundle member: $path"
done
[[ -x $macos/snapx-quick ]] || die "$macos/snapx-quick is not executable"
[[ -x $macos/snapx ]] || die "$macos/snapx is not executable"
command -v otool > /dev/null 2>&1 || die "otool is required"
command -v codesign > /dev/null 2>&1 || die "codesign is required"

# Both native executables must resolve @rpath/libmtmd.dylib from the app bundle,
# even on a clean Mac with no DYLD_LIBRARY_PATH or checkout paths.
require_main_framework_rpaths() {
  local executable rel framework_rpath
  for executable in "$macos/snapx-quick" "$macos/snapx"; do
    framework_rpath=0
    while IFS= read -r rel; do
      case $rel in
        @loader_path/../Frameworks|@executable_path/../Frameworks) framework_rpath=1; break ;;
      esac
    done < <(otool -l "$executable" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}')
    (( framework_rpath )) || die "$executable lacks a bundle-local Frameworks LC_RPATH"
  done
}
require_main_framework_rpaths
if (( ! check_bundle )); then
  command -v plutil > /dev/null 2>&1 || die "plutil is required"
  [[ -f $plist ]] || die "$app has no Contents/Info.plist"
fi

is_macho() { file -b "$1" 2> /dev/null | grep -q 'Mach-O'; }

# --- bundle-wide Mach-O audit ---------------------------------------------
# Deliberately not limited to Contents/MacOS and Contents/Frameworks:
# gdk-pixbuf loaders are loadable Mach-O modules under Resources/lib and
# `codesign --deep` does not treat that directory as nested code.
audit_macho() {
  local file=$1 dep rel id minos lib_root=$frameworks executable_dir=$macos
  if [[ $file == "$decision/"* ]]; then
    lib_root=$decision/lib
    executable_dir=$decision/bin
  fi
  otool -L "$file" > /dev/null 2>&1 || die "otool cannot read $file"
  # The plist advertises macOS 13.0; a Mach-O built for a newer SDK would
  # launch on the build host and fail on the minimum OS.
  minos=$(otool -l "$file" | awk '/minos /{print $2; exit}')
  if [[ -z $minos ]]; then
    minos=$(otool -l "$file" | awk '/LC_VERSION_MIN_MACOSX/{seen=1} seen && /version /{print $2; exit}')
  fi
  if [[ -n $minos ]]; then
    awk -v v="$minos" -v max="$minimum_os" 'BEGIN { split(v, a, "."); split(max, m, "."); if (a[1] > m[1] || (a[1] == m[1] && a[2] > m[2])) exit 1 }' \
      || die "$file requires macOS $minos, but the bundle advertises $minimum_os"
  fi
  # Any LC_ID_DYLIB that still names a checkout/Homebrew/CI directory is a
  # build-path leak, whether the file is a Framework or a resource loader.
  # otool -L repeats that id as the first entry; do not treat it as a dep.
  id=$(otool -D "$file" 2> /dev/null | sed -n '2p' || true)
  case $id in
    ''|@rpath/*|@loader_path/*|@executable_path/*) ;;
    *) die "$file has an external install name: $id" ;;
  esac
  while IFS= read -r dep; do
    [[ -n $dep && $dep != "$id" ]] || continue
    case $dep in
      @rpath/*)
        rel=${dep#@rpath/}
        [[ -e $lib_root/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      @loader_path/*)
        rel=${dep#@loader_path/}
        [[ -e $(dirname "$file")/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      @executable_path/*)
        rel=${dep#@executable_path/}
        [[ -e $executable_dir/$rel ]] || die "$file has unresolved dependency $dep"
        ;;
      /System/Library/*|/usr/lib/*|/Library/Apple/*) ;;
      *) die "$file has an external dependency: $dep" ;;
    esac
  done < <(otool -L "$file" | awk 'NR > 1 { print $1 }')

  while IFS= read -r rel; do
    [[ -n $rel ]] || continue
    case $rel in
      @executable_path|@loader_path|@executable_path/*|@loader_path/*) ;;
      *) die "$file has an external LC_RPATH: $rel" ;;
    esac
  done < <(otool -l "$file" | awk '/cmd LC_RPATH/{seen=1} seen && /path /{print $2; seen=0}')
}

audit_bundle() {
  local found=0 file
  while IFS= read -r file; do
    [[ -L $file ]] && continue
    is_macho "$file" || continue
    found=1
    audit_macho "$file"
  done < <(python3 "$root/scripts/package/macos/macho-files.py" "$app")
  (( found )) || die "no Mach-O files found in $app"
}

# Parse the loader cache the same way gdk-pixbuf does: a blank line ends a
# record, a quoted first line is the module path, the next quoted token is the
# format name. Relative module paths are resolved by gdk-pixbuf against the
# directory containing the executable (Contents/ for an app bundle).
audit_loader_cache() {
  local cache=$contents/$loader_cache_rel rel name saw_svg=0 saw_gif=0
  [[ -f $cache ]] || die "missing gdk-pixbuf loader cache: $cache"
  if grep -Fq "$root" "$cache"; then
    die "gdk-pixbuf loader cache references the build checkout"
  fi
  while IFS=$'\t' read -r rel name; do
    [[ -n $rel ]] || continue
    case $rel in
      /*) die "gdk-pixbuf loader cache has absolute module path: $rel" ;;
      "$loader_dir_rel"/*) ;;
      *) die "gdk-pixbuf loader cache path is not relocation-safe: $rel" ;;
    esac
    # A relative path can start inside the loader directory and still escape via
    # ".." components; reject that lexically before touching the filesystem.
    case "/$rel/" in
      */../*) die "gdk-pixbuf loader cache path contains a parent traversal: $rel" ;;
    esac
    [[ -f $contents/$rel ]] || die "loader cache references missing module: $rel"
    is_macho "$contents/$rel" || die "loader cache module is not Mach-O: $rel"
    case $name in
      svg) saw_svg=1 ;;
      gif) saw_gif=1 ;;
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
      if (field == 0) { path = val; field = 1; next }
      if (field == 1) { print path "\t" val; field = 2; next }
    }
  ' "$cache")
  (( saw_svg )) || die "gdk-pixbuf loader cache has no SVG decoder"
  (( saw_gif )) || die "gdk-pixbuf loader cache has no GIF decoder"
}

require_macho_signatures() {
  local file
  while IFS= read -r file; do
    [[ -L $file ]] && continue
    is_macho "$file" || continue
    codesign --verify --strict --verbose=2 "$file" > /dev/null 2>&1 \
      || die "$file is not signed"
  done < <(python3 "$root/scripts/package/macos/macho-files.py" "$app")
}

audit_bundle
audit_loader_cache

if (( check_bundle )); then
  if (( require_signatures )); then
    require_macho_signatures
  fi
  echo "Verified bundle layout at $app"
  exit 0
fi

# --- release bundle metadata ----------------------------------------------
plist_get() { plutil -extract "$1" raw -o - "$plist" 2> /dev/null; }
expect() {
  local key=$1 expected=$2 actual
  actual=$(plist_get "$key" || true)
  [[ $actual == "$expected" ]] || die "$key is '$actual', expected '$expected'"
}
expect_bool() {
  local key=$1 actual
  actual=$(plist_get "$key" || true)
  case $actual in true|1) ;; *) die "$key is '$actual', expected true" ;; esac
}
expect_text() {
  local key=$1 actual
  actual=$(plist_get "$key" || true)
  [[ -n $actual ]] || die "$key is missing or empty"
}
absent() {
  if plutil -extract "$1" raw -o - "$plist" > /dev/null 2>&1; then
    die "$1 is present but no current provider uses that permission"
  fi
}

plutil -lint "$plist" > /dev/null || die "Info.plist is not valid"
expect CFBundleIdentifier org.snapxsearch.Snapx
expect CFBundleExecutable snapx-quick
expect CFBundleName Snapx
expect CFBundlePackageType APPL
expect_text CFBundleShortVersionString
expect_text CFBundleVersion
expect LSMinimumSystemVersion "$minimum_os"
expect NSPrincipalClass NSApplication
expect_bool NSHighResolutionCapable
expect_bool LSUIElement
expect_text NSDesktopFolderUsageDescription
expect_text NSDocumentsFolderUsageDescription
expect_text NSDownloadsFolderUsageDescription
absent NSMicrophoneUsageDescription
absent NSAppleEventsUsageDescription
version=$(plist_get CFBundleShortVersionString)
build=$(plist_get CFBundleVersion)
if [[ -n ${SNAPX_VERSION:-} && $version != "$SNAPX_VERSION" ]]; then
  die "bundle version $version does not match SNAPX_VERSION=$SNAPX_VERSION"
fi
[[ $version =~ ^[0-9]+(\.[0-9]+)*$ ]] || die "CFBundleShortVersionString is not a dotted version: $version"
[[ $build =~ ^[0-9]+(\.[0-9]+)*$ ]] || die "CFBundleVersion is not numeric: $build"
[[ -x $macos/$(plist_get CFBundleExecutable) ]] || die "CFBundleExecutable does not exist in Contents/MacOS"

icon=$(plist_get CFBundleIconFile || true)
if [[ -n $icon ]]; then
  [[ -f $resources/$icon || -f $resources/$icon.icns ]] || die "CFBundleIconFile $icon is missing from Resources"
fi

# The GTK/GLib resource tree must be in the bundle; a GUI cannot rely on the
# Homebrew prefix on a clean machine.
[[ -f $resources/share/glib-2.0/schemas/gschemas.compiled ]] \
  || die "missing compiled GSettings schemas; the bundle is not self-contained"
[[ -f $resources/LICENSE ]] || die "missing Resources/LICENSE"
[[ -f $resources/THIRD_PARTY_NOTICES.md ]] || die "missing Resources/THIRD_PARTY_NOTICES.md"
[[ -s $resources/preview-manifest.json && -s $resources/preview-packages.txt ]] || die "missing preview runtime manifest"
[[ -d $resources/preview-licenses && -d $resources/lib/gstreamer-1.0 ]] || die "missing preview licenses or codecs"
[[ -f $frameworks/libSDL3.0.dylib && -f $frameworks/libSDL3.dylib ]] || die "missing SDL3 audio runtime or its loader alias"
[[ -L $frameworks/libSDL3.dylib && $(readlink "$frameworks/libSDL3.dylib") == libSDL3.0.dylib ]] || die "SDL3 loader alias must resolve inside Frameworks"
for tool in ffmpeg ffprobe ffplay pdftoppm pdftotext pdfinfo pdfimages ddjvu bsdtar gst-plugin-scanner gst-inspect-1.0 gst-discoverer-1.0 snapx-preview-render; do
  [[ -x $macos/$tool ]] || die "missing preview helper: $tool"
done
[[ -x $decision/bin/llama-server && -f $resources/DecisionRuntime.LICENSE ]] || die "missing bundled managed Decision runtime"
[[ -x $macos/versatiles && -s $resources/VersaTiles.LICENSE ]] || die "missing bundled VersaTiles map converter or license"
# Check the actual helper with the minimal Finder PATH, not a globally installed converter.
source "$root/scripts/versatiles-release.env"
[[ $(env -i PATH=/usr/bin:/bin "$macos/versatiles" --version) == "versatiles ${VERSATILES_VERSION#v}" ]] \
  || die "bundled VersaTiles does not match the pinned release"
for asset in ocr/snapx_ocr.py faces/worker.py faces/face_detection_yunet_2023mar.onnx faces/face_recognition_sface_2021dec.onnx; do
  [[ -s $resources/$asset ]] || die "missing helper asset: $asset"
done
[[ -f $app/Contents/_CodeSignature/CodeResources ]] || die "app is not signed (no CodeResources)"

if [[ -n $required_arch ]]; then
  archs=$(lipo -archs "$macos/snapx-quick" 2> /dev/null || true)
  case " $archs " in
    *" $required_arch "*) ;;
    *) die "$macos/snapx-quick is $archs, expected $required_arch" ;;
  esac
fi

# Every nested Mach-O must have its own signature. `--deep` alone does not
# descend into Contents/Resources/lib, where the gdk-pixbuf loaders live.
require_macho_signatures
codesign --verify --deep --strict --verbose=2 "$app"
if (( gatekeeper )); then
  command -v spctl > /dev/null 2>&1 || die "spctl is required for Gatekeeper verification"
  spctl --assess --type execute --verbose=4 "$app"
  xcrun stapler validate "$app"
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/snapx-verify.XXXXXX")
gui_pid=
cleanup() {
  if [[ -n ${gui_pid:-} ]] && kill -0 "$gui_pid" 2> /dev/null; then
    kill "$gui_pid" 2> /dev/null || true
    wait "$gui_pid" 2> /dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

# Decode SVG and GIF from a copy of the bundle at a different path. The helper
# is compiled without SDK headers and linked against the bundle's own
# libgdk_pixbuf; it uses only executable-relative rpaths, and the environment
# contains no checkout/build paths. Relative loaders.cache entries resolve
# against Contents/ because the helper lives in Contents/MacOS.
verify_decoders() {
  local src=$work/decode.c moved helper gdk_lib fixture out err
  command -v clang > /dev/null 2>&1 || die "clang is required to verify image decoders"
  mkdir -p "$work/reloc" "$work/home" "$work/tmp" "$work/decode"
  ditto "$app" "$work/reloc/Snapx.app"
  cat > "$src" <<'EOF'
#include <stdio.h>
typedef struct _GdkPixbuf GdkPixbuf;
typedef struct _GError GError;
extern GdkPixbuf *gdk_pixbuf_new_from_file(const char *filename, GError **error);
extern int gdk_pixbuf_get_width(const GdkPixbuf *pixbuf);
extern int gdk_pixbuf_get_height(const GdkPixbuf *pixbuf);
int main(int argc, char **argv) {
  GdkPixbuf *pixbuf;
  if (argc != 2) return 2;
  pixbuf = gdk_pixbuf_new_from_file(argv[1], NULL);
  if (pixbuf == NULL) { fputs("decode failed\n", stderr); return 1; }
  if (gdk_pixbuf_get_width(pixbuf) <= 0 || gdk_pixbuf_get_height(pixbuf) <= 0)
    return 1;
  printf("%dx%d\n", gdk_pixbuf_get_width(pixbuf), gdk_pixbuf_get_height(pixbuf));
  return 0;
}
EOF
  # The gdk-pixbuf dylib's install name is @rpath/..., so the helper needs an
  # executable-relative rpath to the copied Frameworks directory.
  gdk_lib=
  for candidate in "$work/reloc/Snapx.app/Contents/Frameworks"/libgdk_pixbuf-2.0*.dylib; do
    [[ -e $candidate ]] || continue
    gdk_lib=$candidate
    break
  done
  [[ -n $gdk_lib ]] || die "the bundle has no libgdk_pixbuf dylib"
  helper=$work/reloc/Snapx.app/Contents/MacOS/snapx-pixbuf-decode
  clang -O2 -o "$helper" "$src" "$gdk_lib" \
    -Wl,-rpath,@executable_path/../Frameworks > /dev/null
  # Move the copied bundle again after linking: every path the helper and the
  # loaders use must be executable-relative, not the build output path.
  mv "$work/reloc/Snapx.app" "$work/reloc/Moved.app"
  moved=$work/reloc/Moved.app

  printf '%s' '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="red"/></svg>' \
    > "$work/decode/test.svg"
  printf '%s' 'R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==' | base64 -D > "$work/decode/test.gif"

  for fixture in "$work/decode/test.svg" "$work/decode/test.gif"; do
    out=$work/decode/$(basename "$fixture").out
    err=$work/decode/$(basename "$fixture").err
    if ! (cd "$work/decode" && env -i \
        HOME="$work/home" TMPDIR="$work/tmp" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
        GDK_PIXBUF_MODULE_FILE="$moved/Contents/$loader_cache_rel" \
        GDK_PIXBUF_MODULEDIR="$moved/Contents/$loader_dir_rel" \
        "$moved/Contents/MacOS/snapx-pixbuf-decode" "$fixture") > "$out" 2> "$err"; then
      cat "$err" >&2
      die "failed to decode $(basename "$fixture") from a relocated bundle"
    fi
  done
}
if (( decode )); then
  verify_decoders
  SNAPX_APP="$app" bash "$root/scripts/package/macos/tests/50-preview-runtime.sh"
fi

# Minimal-PATH smoke: HOME, TMPDIR and PATH are all the app may rely on.
smoke_home=$work/smoke
mkdir -p "$smoke_home"
env -i HOME="$smoke_home" TMPDIR="$smoke_home" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  "$macos/snapx" --help > "$smoke_home/help.log" 2>&1 \
  || { cat "$smoke_home/help.log" >&2; die "snapx --help failed with a minimal PATH"; }
grep -qi 'search your files' "$smoke_home/help.log" \
  || die "snapx --help printed no command summary"

# Exercise the installed executable as an MCP client will launch it.
env -i HOME="$smoke_home" TMPDIR="$smoke_home" PATH=/usr/bin:/bin:/usr/sbin:/sbin "$macos/snapx" mcp > "$smoke_home/mcp.log" 2>&1 <<'MCP'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"package-smoke","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
MCP
for tool in search read_passage indexed_folders; do
  grep -Fq "\"name\":\"$tool\"" "$smoke_home/mcp.log" \
    || { cat "$smoke_home/mcp.log" >&2; die "packaged MCP did not list $tool"; }
done

env -i HOME="$smoke_home" TMPDIR="$smoke_home" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  "$decision/bin/llama-server" --version > "$smoke_home/decision.log" 2>&1 \
  || { cat "$smoke_home/decision.log" >&2; die "bundled llama-server failed with a minimal PATH"; }
grep -iq '8642541' "$smoke_home/decision.log" || die "bundled Decision runtime does not match the pinned b11960 revision"

if (( smoke_gui )); then
  env -i HOME="$smoke_home" TMPDIR="$smoke_home" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    "$macos/snapx-quick" --background > "$smoke_home/gui.log" 2>&1 &
  gui_pid=$!
  gui_status=0
  for ((i = 0; i < 20; i++)); do
    kill -0 "$gui_pid" 2> /dev/null || break
    sleep 0.5
  done
  if kill -0 "$gui_pid" 2> /dev/null; then
    kill "$gui_pid" 2> /dev/null || true
    wait "$gui_pid" 2> /dev/null || true
    gui_pid=
  else
    wait "$gui_pid" || gui_status=$?
    gui_pid=
    if (( gui_status != 0 )); then
      cat "$smoke_home/gui.log" >&2
      die "snapx-quick --background exited with status $gui_status"
    fi
  fi
fi

echo "Verified $app (version $version, build $build, gatekeeper=$gatekeeper)"
