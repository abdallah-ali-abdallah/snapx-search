#!/bin/bash
# Stages one install tree for a distro package or the install smoke test.
#
# Layout (prefix defaults to /usr):
#   <prefix>/bin/snapx              -> ../lib/snapx/snapx
#   <prefix>/bin/snapx-quick        -> ../lib/snapx/snapx-quick
#   <prefix>/lib/snapx/             the two binaries and the pinned llama.cpp libraries
#   <prefix>/share/applications/    the desktop entry, Exec points at <prefix>/bin/snapx-quick
#   <prefix>/share/icons/hicolor/scalable/apps/
#   <prefix>/share/snapx/resources/{ocr,faces}  assets for explicit helper setup
#   <prefix>/share/licenses/snapx/LICENSE
#
# The ELF binaries are installed beside the llama.cpp libraries and both get RUNPATH=$ORIGIN, so the
# package works from any prefix without LD_LIBRARY_PATH and without a build-tree path in the rpath.
# `patchelf` is required; a staging run without it fails instead of producing a package that cannot start.
set -euo pipefail

die() { echo "stage.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: stage.sh --destdir DIR [--prefix /usr] [--bindir DIR] [--llama-dir DIR]

  --destdir DIR    package root (DESTDIR); required
  --prefix DIR     install prefix inside DIR, absolute (default /usr)
  --bindir DIR     directory with the release snapx and snapx-quick binaries (default target/release)
  --llama-dir DIR  directory with the pinned llama.cpp shared libraries (default Vendor/llama/lib)
EOF
}

prefix=/usr
destdir=
bindir=
llama_dir=
while (( $# )); do
  case $1 in
    --destdir) [[ $# -ge 2 ]] || die "--destdir needs a value"; destdir=$2; shift 2 ;;
    --prefix) [[ $# -ge 2 ]] || die "--prefix needs a value"; prefix=$2; shift 2 ;;
    --bindir) [[ $# -ge 2 ]] || die "--bindir needs a value"; bindir=$2; shift 2 ;;
    --llama-dir) [[ $# -ge 2 ]] || die "--llama-dir needs a value"; llama_dir=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ -n $destdir ]] || die "--destdir is required"
[[ $prefix == /* ]] || die "--prefix must be absolute: $prefix"
[[ $prefix != / ]] || die "--prefix must not be /; use a prefix such as /usr"
prefix=${prefix%/}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bindir=${bindir:-$root/target/release}
llama_dir=${llama_dir:-$root/Vendor/llama/lib}
decision_prefix=${SNAPX_DECISION_PREFIX:-$root/Vendor/decision-linux/runtime}
[[ -x $decision_prefix/bin/llama-server && -f $decision_prefix/LICENSE ]] \
  || die "missing built-in decision engine; run bash scripts/build-decision-runtime.sh"
app_id=org.snapxsearch.Snapx
desktop_src=$root/app/data/$app_id.desktop
icon_src=$root/app/data/$app_id.svg

command -v patchelf > /dev/null 2>&1 \
  || die "patchelf is required to set RUNPATH=\$ORIGIN on the installed binaries"
command -v readelf > /dev/null 2>&1 \
  || die "readelf is required to check that the staged binaries link the pinned llama.cpp runtime"

for binary in snapx snapx-quick; do
  [[ -f $bindir/$binary ]] || die "missing $bindir/$binary; build the release binaries first"
  [[ -x $bindir/$binary ]] || die "not executable: $bindir/$binary"
  readelf -d "$bindir/$binary" | grep -q 'NEEDED.*libllama\.so\.0' \
    || die "$bindir/$binary was built without the native feature (no libllama.so.0 dependency); build target/release/snapx and snapx-quick with the default features"
done
for library in libllama.so.0 libmtmd.so.0 libggml.so.0 libggml-base.so.0; do
  [[ -e $llama_dir/$library ]] \
    || die "missing $llama_dir/$library; run scripts/build-llama.sh first"
done
[[ -f $desktop_src ]] || die "missing desktop template: $desktop_src"
[[ -f $icon_src ]] || die "missing icon: $icon_src"
[[ -f $root/LICENSE ]] || die "missing LICENSE"

libdir=$destdir$prefix/lib/snapx
bindest=$destdir$prefix/bin
apps=$destdir$prefix/share/applications
icons=$destdir$prefix/share/icons/hicolor/scalable/apps
licenses=$destdir$prefix/share/licenses/snapx
resources=$destdir$prefix/share/snapx/resources

install -d "$libdir" "$bindest" "$apps" "$icons" "$licenses"
install -d "$resources/ocr" "$resources/faces"
install -m 0644 "$root/ocr/snapx_ocr.py" "$resources/ocr/"
install -m 0644 "$root/app/data/faces/"{*.onnx,*.LICENSE,worker.py} "$resources/faces/"

install -m 0755 "$bindir/snapx" "$libdir/snapx"
install -m 0755 "$bindir/snapx-quick" "$libdir/snapx-quick"
install -d "$libdir/DecisionRuntime/bin"
install -m 0755 "$decision_prefix/bin/llama-server" "$libdir/DecisionRuntime/bin/llama-server"
install -m 0644 "$decision_prefix/LICENSE" "$licenses/DecisionRuntime.LICENSE"
# The CLI binary does not inherit the engine build script's rpath; both binaries get the same
# self-relative one, which also drops the absolute Vendor/llama path recorded at build time.
# shellcheck disable=SC2016  # $ORIGIN is the literal ELF token, not a shell variable
patchelf --set-rpath '$ORIGIN' "$libdir/snapx" "$libdir/snapx-quick"

ln -sfn "../lib/snapx/snapx" "$bindest/snapx"
ln -sfn "../lib/snapx/snapx-quick" "$bindest/snapx-quick"

cp -a "$llama_dir"/. "$libdir"/

install -m 0644 "$icon_src" "$icons/$app_id.svg"
install -m 0644 "$root/LICENSE" "$licenses/LICENSE"

exec_path=$prefix/bin/snapx-quick
escaped=${exec_path//\\/\\\\}
escaped=${escaped//&/\\&}
escaped=${escaped//|/\\|}
sed "s|@EXEC@|$escaped|g" "$desktop_src" > "$apps/$app_id.desktop"
chmod 0644 "$apps/$app_id.desktop"
grep -Fq 'Exec="' "$apps/$app_id.desktop" || die "generated desktop entry has no Exec"
! grep -Fq '@EXEC@' "$apps/$app_id.desktop" || die "desktop entry still contains @EXEC@"

echo "Staged $prefix/bin/snapx and $prefix/bin/snapx-quick under $destdir"
