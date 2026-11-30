#!/bin/bash
# Deterministic package build driver for Snapx.
#
#   scripts/package/build.sh smoke               build release binaries, stage a temporary root, verify it
#   scripts/package/build.sh stage               build and stage target/package/stage, then verify
#   scripts/package/build.sh arch                build with makepkg, extract the package, verify its contents
#   scripts/package/build.sh fedora              build with rpmbuild, extract the RPM, verify its contents
#   scripts/package/build.sh debian              build with dpkg-buildpackage, extract the .deb, verify its contents
#
# `arch`, `fedora` and `debian` need the host's native package tool. A missing tool is an error, never
# a skipped lane. Package contents are verified from the produced artifact with scripts/package/smoke.sh,
# without root and without installing into /usr.
set -euo pipefail

die() { echo "build.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: build.sh <smoke|stage|arch|fedora|debian> [--skip-build] [--out DIR]

  smoke        build release binaries, stage and verify a temporary install root
  stage        build release binaries and stage target/package/stage, then verify it
  arch         makepkg package, then verify the extracted package contents
  fedora       rpmbuild package, then verify the extracted RPM contents
  debian       dpkg-buildpackage package, then verify the extracted .deb contents
  --skip-build reuse target/release binaries (smoke and stage only)
  --out DIR    artifact directory (default target/package)
EOF
}

format=${1:-}
case $format in
  smoke|stage|arch|fedora|debian) shift ;;
  -h|--help) usage; exit 0 ;;
  '') usage >&2; die "choose smoke, stage, arch, fedora or debian" ;;
  *) usage >&2; die "unknown format: $format" ;;
esac

skip_build=0
out=
while (( $# )); do
  case $1 in
    --skip-build) skip_build=1; shift ;;
    --out) [[ $# -ge 2 ]] || die "--out needs a value"; out=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
out=${out:-$root/target/package}
if (( skip_build )) && [[ $format != smoke && $format != stage ]]; then
  die "--skip-build applies only to the smoke and stage formats"
fi
mkdir -p "$out"
cd "$root"

require() {
  local tool=$1 reason=$2
  command -v "$tool" > /dev/null 2>&1 || die "$tool is required to build the $format lane ($reason)"
}

build_release() {
  [[ -x $root/scripts/build-llama.sh ]] || die "missing scripts/build-llama.sh"
  "$root/scripts/build-llama.sh"
  bash "$root/scripts/build-decision-runtime.sh"
  # Separate invocations keep the two ThinLTO package links deterministic; concurrent links of the
  # shared ring/libsqlite3 static archives have failed intermittently with the release profile.
  cargo build --locked --release -p snapx-app
  cargo build --locked --release -p snapx-gtk
  echo "Built target/release/snapx and target/release/snapx-quick"
}

verify_root() {
  local root_to_check=$1
  shift
  "$root/scripts/package/smoke.sh" --root "$root_to_check" "$@"
}

report_sizes() {
  local verify=$1
  shift
  local sizes=$out/sizes.txt
  {
    echo "format: $format"
    echo "built-utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "rust: $(rustc --version)"
    for binary in snapx snapx-quick; do
      local file=$verify/usr/lib/snapx/$binary
      [[ -f $file ]] || continue
      echo "installed-$binary-bytes: $(stat -c %s "$file")"
      echo "installed-$binary-size: $(du -h "$file" | cut -f1)"
    done
    echo "installed-lib-dir-bytes: $(du -sb "$verify/usr/lib/snapx" | cut -f1)"
    echo "installed-lib-dir-size: $(du -sh "$verify/usr/lib/snapx" | cut -f1)"
    for artifact in "$@"; do
      echo "artifact-bytes: $(stat -c %s "$artifact")  $artifact"
      echo "artifact-size: $(du -h "$artifact" | cut -f1)"
    done
  } | tee "$sizes"
  echo "Sizes recorded in $sizes"
}

verify_install_tree() {
  local tree=$1
  shift
  verify_root "$tree" "$@"
  report_sizes "$tree" "$@"
}

case $format in
  smoke|stage)
    if (( skip_build )); then
      [[ -x $root/target/release/snapx && -x $root/target/release/snapx-quick ]] \
        || die "--skip-build needs target/release/snapx and target/release/snapx-quick"
    else
      build_release
    fi
    if [[ $format == stage ]]; then
      stage=$out/stage
      rm -rf "$stage"
      "$root/scripts/package/stage.sh" --destdir "$stage"
      verify_install_tree "$stage"
    else
      verify_root_tmp=$(mktemp -d "${TMPDIR:-/tmp}/snapx-build-smoke.XXXXXX")
      trap 'rm -rf "$verify_root_tmp"' EXIT
      "$root/scripts/package/stage.sh" --destdir "$verify_root_tmp"
      verify_root "$verify_root_tmp"
      report_sizes "$verify_root_tmp"
    fi
    ;;

  arch)
    require makepkg "Arch package lane"
    require bsdtar "extracting the built package for verification"
    require patchelf "RUNPATH=\$ORIGIN in the staged binaries"
    require desktop-file-validate "desktop-entry validation"
    require readelf "RUNPATH inspection"
    require ldd "shared-library resolution"
    mkdir -p "$out/arch" "$out/arch-build"
    ( cd "$root/packaging/arch" \
        && PKGDEST="$out/arch" BUILDDIR="$out/arch-build" \
          makepkg --force --noconfirm --clean --nocheck )
    package=$(find "$out/arch" -maxdepth 1 -name 'snapx-[0-9]*.pkg.tar.*' -type f | sort | tail -1)
    [[ -n $package ]] || die "makepkg produced no package in $out/arch"
    extracted=$(mktemp -d "${TMPDIR:-/tmp}/snapx-arch-root.XXXXXX")
    trap 'rm -rf "$extracted"' EXIT
    bsdtar -xf "$package" -C "$extracted"
    verify_root "$extracted"
    report_sizes "$extracted" "$package"
    ;;

  fedora)
    require rpmbuild "Fedora package lane"
    require rpm2cpio "extracting the built RPM for verification"
    require cpio "extracting the built RPM for verification"
    require patchelf "RUNPATH=\$ORIGIN in the staged binaries"
    require desktop-file-validate "desktop-entry validation"
    require readelf "RUNPATH inspection"
    require ldd "shared-library resolution"
    mkdir -p "$out/rpm"
    rpmbuild -bb --define "_topdir $out/rpm" "$root/packaging/fedora/snapx.spec"
    package=$(find "$out/rpm/RPMS" -name 'snapx-[0-9]*.rpm' -type f ! -name '*debuginfo*' | sort | tail -1)
    [[ -n $package ]] || die "rpmbuild produced no snapx RPM under $out/rpm/RPMS"
    extracted=$(mktemp -d "${TMPDIR:-/tmp}/snapx-rpm-root.XXXXXX")
    trap 'rm -rf "$extracted"' EXIT
    ( cd "$extracted" && rpm2cpio "$package" | cpio -idm --quiet )
    verify_root "$extracted"
    report_sizes "$extracted" "$package"
    ;;

  debian)
    require dpkg-buildpackage "Debian package lane"
    require dpkg-deb "extracting the built .deb for verification"
    require rsync "assembling the source tree that debian/rules builds"
    require patchelf "RUNPATH=\$ORIGIN in the staged binaries"
    require desktop-file-validate "desktop-entry validation"
    require readelf "RUNPATH inspection"
    require ldd "shared-library resolution"
    work=$(mktemp -d "${TMPDIR:-/tmp}/snapx-deb-build.XXXXXX")
    trap 'rm -rf "$work"' EXIT
    mkdir -p "$work/source"
    rsync -a --link-dest="$root" \
      --exclude=.git --exclude=target --exclude=Vendor --exclude=face_dataset --exclude=benchmark-output \
      "$root/" "$work/source/"
    rm -rf "$work/source/debian"
    cp -a "$root/packaging/debian" "$work/source/debian"
    ( cd "$work/source" && dpkg-buildpackage -b -us -uc )
    package=$(find "$work" -maxdepth 1 -name 'snapx_*.deb' -type f | sort | tail -1)
    [[ -n $package ]] || die "dpkg-buildpackage produced no snapx_*.deb in $work"
    cp "$package" "$out/"
    package=$out/$(basename "$package")
    extracted=$(mktemp -d "${TMPDIR:-/tmp}/snapx-deb-root.XXXXXX")
    trap 'rm -rf "$extracted" "$work"' EXIT
    dpkg-deb -x "$package" "$extracted"
    verify_root "$extracted"
    report_sizes "$extracted" "$package"
    ;;
esac
