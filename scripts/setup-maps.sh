#!/bin/bash
# Install the official VersaTiles converter for country-map downloads, without root.
# --destination FILE also prepares the converter for a self-contained app bundle.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
source "$here/versatiles-release.env"
case "$(uname -s)" in
    Darwin) platform=macos; data="$HOME/Library/Application Support/Snapx" ;;
    Linux)
        platform=linux-musl
        data=${XDG_DATA_HOME:-}
        [[ $data == /* ]] || data="$HOME/.local/share"
        data="$data/snapx"
        ;;
    *) echo "Unsupported operating system for VersaTiles: $(uname -s)" >&2; exit 1 ;;
esac
[[ ${SNAPX_ROOT:-} != /* ]] || data="$SNAPX_ROOT/data"
destination="$data/bin/versatiles"
if (( $# )); then
    [[ $# == 2 && $1 == --destination ]] || { echo "Usage: setup-maps.sh [--destination /absolute/path/versatiles]" >&2; exit 2; }
    destination=$2
fi
[[ $destination == /* ]] || { echo "VersaTiles destination must be absolute" >&2; exit 2; }
case "$(uname -m)" in
    x86_64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) echo "Unsupported architecture for VersaTiles: $(uname -m)" >&2; exit 1 ;;
esac
case "$platform/$arch" in
    linux-musl/aarch64) expected=$VERSATILES_LINUX_AARCH64_SHA256 ;;
    linux-musl/x86_64) expected=$VERSATILES_LINUX_X86_64_SHA256 ;;
    macos/aarch64) expected=$VERSATILES_MACOS_AARCH64_SHA256 ;;
    macos/x86_64) expected=$VERSATILES_MACOS_X86_64_SHA256 ;;
esac
license="$here/../assets/geography/VersaTiles.LICENSE"
[[ -s $license ]] || { echo "Missing VersaTiles license: $license" >&2; exit 1; }
parent=$(dirname "$destination")
if [[ -x $destination ]] && [[ $("$destination" --version 2>/dev/null || true) == "versatiles ${VERSATILES_VERSION#v}" ]]; then
    install -m 644 "$license" "$parent/versatiles.LICENSE"
    echo "VersaTiles $VERSATILES_VERSION is already installed: $destination"
    exit 0
fi
command -v curl >/dev/null || { echo "curl is required to install VersaTiles" >&2; exit 1; }
if command -v sha256sum >/dev/null; then
    checksum=(sha256sum)
elif command -v shasum >/dev/null; then
    checksum=(shasum -a 256)
else
    echo "sha256sum or shasum is required to verify VersaTiles" >&2; exit 1
fi
mkdir -p "$parent"
# Stage on the destination filesystem; failed downloads never replace a working converter.
work=$(mktemp -d "$parent/.versatiles-setup.XXXXXX")
trap 'rm -rf "$work"' EXIT
package="versatiles-${platform}-${arch}.tar.gz"
base="https://github.com/versatiles-org/versatiles-rs/releases/download/$VERSATILES_VERSION"
curl -fLsS --retry 2 "$base/$package" -o "$work/$package"
actual=$("${checksum[@]}" "$work/$package")
[[ ${actual%% *} == "$expected" ]] || { echo "VersaTiles archive checksum mismatch: $package" >&2; exit 1; }
tar -xzf "$work/$package" -C "$work" versatiles
chmod 755 "$work/versatiles"
[[ $("$work/versatiles" --version) == "versatiles ${VERSATILES_VERSION#v}" ]] || { echo "Unexpected VersaTiles version" >&2; exit 1; }
install -m 644 "$license" "$parent/versatiles.LICENSE"
mv -f "$work/versatiles" "$destination"
echo "Installed VersaTiles $VERSATILES_VERSION: $destination"
