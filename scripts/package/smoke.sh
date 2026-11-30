#!/bin/bash
# Verifies a Snapx install root without root privileges.
#
#   smoke.sh                 stage into a temporary DESTDIR, then verify it
#   smoke.sh --destdir DIR   stage into DIR, then verify it
#   smoke.sh --root DIR      verify an already extracted package root (no staging)
#
# Checks the binaries, the desktop entry and its Exec path, the icon, RUNPATH=$ORIGIN on both
# binaries, and that ldd resolves the pinned llama.cpp libraries from the installed directory.
# `snapx --help` runs from the staged tree. --desktop also starts `snapx-quick --background`
# under Xvfb for a bounded time.
set -euo pipefail

die() { echo "smoke.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: smoke.sh [--root DIR | --destdir DIR] [--prefix /usr] [--bindir DIR] [--llama-dir DIR] [--desktop]

  --root DIR       verify this install root instead of staging a new one
  --destdir DIR    stage into this package root, then verify it
  --prefix DIR     install prefix inside the root (default /usr)
  --bindir DIR     release binaries for staging (default target/release)
  --llama-dir DIR  pinned llama.cpp libraries for staging (default Vendor/llama/lib)
  --desktop        also launch snapx-quick --background under Xvfb for 15 seconds
EOF
}

prefix=/usr
destdir=
existing_root=
bindir=
llama_dir=
run_desktop=0
while (( $# )); do
  case $1 in
    --root) [[ $# -ge 2 ]] || die "--root needs a value"; existing_root=$2; shift 2 ;;
    --destdir) [[ $# -ge 2 ]] || die "--destdir needs a value"; destdir=$2; shift 2 ;;
    --prefix) [[ $# -ge 2 ]] || die "--prefix needs a value"; prefix=$2; shift 2 ;;
    --bindir) [[ $# -ge 2 ]] || die "--bindir needs a value"; bindir=$2; shift 2 ;;
    --llama-dir) [[ $# -ge 2 ]] || die "--llama-dir needs a value"; llama_dir=$2; shift 2 ;;
    --desktop) run_desktop=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ $prefix == /* ]] || die "--prefix must be absolute: $prefix"
prefix=${prefix%/}
[[ -n $existing_root || -n $destdir ]] || :
if [[ -n $existing_root && -n $destdir ]]; then
  die "--root and --destdir are exclusive"
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
temporary=
cleanup() { [[ -z $temporary ]] || rm -rf "$temporary"; }
trap cleanup EXIT

if [[ -n $existing_root ]]; then
  destdir=$(cd "$existing_root" && pwd)
else
  if [[ -z $destdir ]]; then
    temporary=$(mktemp -d "${TMPDIR:-/tmp}/snapx-smoke.XXXXXX")
    destdir=$temporary/root
  fi
  args=(--destdir "$destdir" --prefix "$prefix")
  [[ -z $bindir ]] || args+=(--bindir "$bindir")
  [[ -z $llama_dir ]] || args+=(--llama-dir "$llama_dir")
  "$root/scripts/package/stage.sh" "${args[@]}"
fi

for tool in readelf ldd desktop-file-validate; do
  command -v "$tool" > /dev/null 2>&1 || die "$tool is required for the install smoke test"
done

app_id=org.snapxsearch.Snapx
libdir=$destdir$prefix/lib/snapx
bindest=$destdir$prefix/bin
desktop=$destdir$prefix/share/applications/$app_id.desktop
icon=$destdir$prefix/share/icons/hicolor/scalable/apps/$app_id.svg
license=$destdir$prefix/share/licenses/snapx/LICENSE
decision=$libdir/DecisionRuntime/bin/llama-server
[[ -x $decision ]] || die "missing built-in decision engine"
[[ -s $destdir$prefix/share/licenses/snapx/DecisionRuntime.LICENSE ]] || die "missing decision engine license"
env -u LD_LIBRARY_PATH "$decision" --version >/dev/null 2>&1 || die "built-in decision engine cannot start"

for binary in snapx snapx-quick; do
  [[ -x $libdir/$binary ]] || die "missing executable: $prefix/lib/snapx/$binary"
  [[ -L $bindest/$binary ]] || die "missing symlink: $prefix/bin/$binary"
  resolved=$(readlink -f "$bindest/$binary")
  expected=$(readlink -f "$libdir/$binary")
  [[ $resolved == "$expected" ]] \
    || die "$prefix/bin/$binary resolves to $resolved, expected $expected"
  [[ $(readelf -h "$libdir/$binary" 2> /dev/null | sed -n 's/^ *Type: *//p') == *EXEC* \
     || $(readelf -h "$libdir/$binary" 2> /dev/null | sed -n 's/^ *Type: *//p') == *DYN* ]] \
    || die "not an ELF executable: $prefix/lib/snapx/$binary"
  runpath=$(readelf -d "$libdir/$binary" | sed -n 's/.*(RUNPATH).*\[\(.*\)\]/\1/p')
  [[ -n $runpath ]] || die "$prefix/lib/snapx/$binary has no RUNPATH"
  # shellcheck disable=SC2016  # compare the literal ELF token, not a shell variable
  [[ $runpath == '$ORIGIN' ]] || die "$prefix/lib/snapx/$binary RUNPATH is $runpath, expected \$ORIGIN"
done

[[ -s $desktop ]] || die "missing desktop entry: $prefix/share/applications/$app_id.desktop"
grep -Fxq "Exec=\"$prefix/bin/snapx-quick\"" "$desktop" \
  || die "desktop entry Exec is not Exec=\"$prefix/bin/snapx-quick\""
desktop-file-validate "$desktop"
[[ -s $icon ]] || die "missing icon: $prefix/share/icons/hicolor/scalable/apps/$app_id.svg"
[[ -s $license ]] || die "missing license: $prefix/share/licenses/snapx/LICENSE"
for asset in ocr/snapx_ocr.py faces/worker.py faces/face_detection_yunet_2023mar.onnx faces/face_recognition_sface_2021dec.onnx; do
  [[ -s $destdir$prefix/share/snapx/resources/$asset ]] || die "missing helper asset: $asset"
done

for binary in snapx snapx-quick; do
  output=$(env -u LD_LIBRARY_PATH ldd "$libdir/$binary")
  if grep -q 'not found' <<< "$output"; then
    printf '%s\n' "$output" >&2
    die "$prefix/lib/snapx/$binary has unresolved libraries"
  fi
  for library in libllama.so.0 libmtmd.so.0 libggml.so.0 libggml-base.so.0; do
    grep -Fq "=> $libdir/$library" <<< "$output" \
      || die "$binary does not resolve $library from $prefix/lib/snapx"
  done
done

xdg=$(mktemp -d "${TMPDIR:-/tmp}/snapx-xdg.XXXXXX")
mkdir -p "$xdg/config" "$xdg/data" "$xdg/cache" "$xdg/runtime"
chmod 700 "$xdg/runtime"
run_installed() {
  env XDG_CONFIG_HOME="$xdg/config" XDG_DATA_HOME="$xdg/data" XDG_CACHE_HOME="$xdg/cache" \
    XDG_RUNTIME_DIR="$xdg/runtime" HOME="$xdg" "$@"
}
run_installed "$bindest/snapx" --help > "$xdg/help.txt" 2>&1 \
  || { cat "$xdg/help.txt" >&2; die "snapx --help failed from the install root"; }
grep -qi 'search your files' "$xdg/help.txt" || die "snapx --help printed no command summary"

# Exercise the installed executable as an MCP client will launch it.
run_installed timeout 10 "$bindest/snapx" mcp > "$xdg/mcp.log" 2>&1 <<'MCP'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"package-smoke","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
MCP
for tool in search read_passage indexed_folders; do
  grep -Fq "\"name\":\"$tool\"" "$xdg/mcp.log" \
    || { cat "$xdg/mcp.log" >&2; die "packaged MCP did not list $tool"; }
done


if (( run_desktop )); then
  command -v xvfb-run > /dev/null 2>&1 || die "xvfb-run is required for --desktop"
  status=0
  run_installed timeout 15 xvfb-run -a "$bindest/snapx-quick" --background > "$xdg/quick.log" 2>&1 \
    || status=$?
  case $status in
    0) ;;
    124) ;; # still running after 15s: it started and stayed in the background
    *) cat "$xdg/quick.log" >&2; die "snapx-quick --background exited with status $status" ;;
  esac
fi

echo "Install smoke passed: $prefix/bin/snapx, $prefix/bin/snapx-quick, desktop entry, icon, rpath, ldd"
