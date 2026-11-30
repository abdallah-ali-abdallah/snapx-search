#!/bin/bash
# Signs Snapx.app from the inside out with the hardened runtime.
#
#   SNAPX_SIGN_IDENTITY="Developer ID Application: … (TEAMID)" \
#     scripts/package/macos/sign.sh --app target/package/macos/Snapx.app
#
# Order: dylibs and loadable bundles in Contents/Frameworks, Mach-O resource
# loaders and loadable bundles in Contents/Resources, helper executables in
# Contents/MacOS, then the app bundle. The main executable and Info.plist are
# sealed by the final app signature. Never use `codesign --deep` to sign; it
# hides missing nested signatures and does not descend into Resources/lib.
#
# `--adhoc` produces a signature for pull-request verification only. It is not
# distributable and is not notarizable.
#
# Environment:
#   SNAPX_SIGN_IDENTITY  Developer ID Application identity (or SHA-1 hash)
#   SNAPX_KEYCHAIN       optional keychain path
#   SNAPX_ENTITLEMENTS   entitlements plist (default packaging/macos/entitlements.plist)
set -euo pipefail

die() { echo "sign.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: sign.sh [--app PATH] [--identity IDENTITY | --adhoc] [--keychain PATH] [--entitlements PATH]

  --app PATH           Snapx.app (default target/package/macos/Snapx.app)
  --identity IDENTITY  codesign identity; defaults to SNAPX_SIGN_IDENTITY
  --adhoc              sign with "-" for local/PR verification (no timestamp)
  --keychain PATH      keychain holding the identity; defaults to SNAPX_KEYCHAIN
  --entitlements PATH  app entitlements (default packaging/macos/entitlements.plist)
EOF
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
app=$root/target/package/macos/Snapx.app
identity=${SNAPX_SIGN_IDENTITY:-}
keychain=${SNAPX_KEYCHAIN:-}
entitlements=${SNAPX_ENTITLEMENTS:-$root/packaging/macos/entitlements.plist}
adhoc=0
while (( $# )); do
  case $1 in
    --app) [[ $# -ge 2 ]] || die "--app needs a value"; app=$2; shift 2 ;;
    --identity) [[ $# -ge 2 ]] || die "--identity needs a value"; identity=$2; shift 2 ;;
    --adhoc) adhoc=1; shift ;;
    --keychain) [[ $# -ge 2 ]] || die "--keychain needs a value"; keychain=$2; shift 2 ;;
    --entitlements) [[ $# -ge 2 ]] || die "--entitlements needs a value"; entitlements=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ -d $app ]] || die "no app bundle at $app; run build-app.sh first"
[[ -f $app/Contents/Info.plist ]] || die "$app has no Contents/Info.plist"
[[ -x $app/Contents/MacOS/snapx-quick ]] || die "$app has no Contents/MacOS/snapx-quick"
command -v codesign > /dev/null 2>&1 || die "codesign is required"

if (( adhoc )); then
  identity=-
fi
[[ -n $identity ]] || die "set SNAPX_SIGN_IDENTITY, pass --identity, or use --adhoc"

sign_args=(--force --sign "$identity")
# Ad-hoc signatures have no Team ID, so hardened runtime's library validation
# rejects every nested dylib. Keep the hardened runtime for Developer ID only.
if (( ! adhoc )); then
  sign_args+=(--options runtime)
fi
timestamp=1
if [[ $identity == - ]]; then
  timestamp=0
fi
if (( timestamp )); then
  sign_args+=(--timestamp)
fi
if (( timestamp )) && [[ -n $keychain ]]; then
  sign_args+=(--keychain "$keychain")
fi

sign_macho() {
  local file=$1
  [[ -f $file && ! -L $file ]] || return 0
  file -b "$file" 2> /dev/null | grep -q 'Mach-O' || return 0
  codesign "${sign_args[@]}" "$file"
}

echo "sign.sh: signing with ${identity} (timestamp=$timestamp)"
frameworks=$app/Contents/Frameworks
macos=$app/Contents/MacOS
resources=$app/Contents/Resources
helpers=$app/Contents/Helpers

# Nested dylibs and loadable modules first. Signing a framework directory after
# its executable keeps the framework's CodeResources valid.
if [[ -d $frameworks ]]; then
  while IFS= read -r file; do
    sign_macho "$file"
  done < <(python3 "$root/scripts/package/macos/macho-files.py" "$frameworks")
  while IFS= read -r bundle; do
    codesign "${sign_args[@]}" "$bundle"
  done < <(find "$frameworks" -type d \( -name '*.framework' -o -name '*.bundle' \) -print)
fi

# gdk-pixbuf resource loaders are Mach-O shared objects/dylibs inside
# Contents/Resources/lib. `codesign --deep` does not consider that location
# nested code, so sign them explicitly (and any loadable bundles) before the
# app seal hashes them as resources.
if [[ -d $resources ]]; then
  while IFS= read -r file; do
    sign_macho "$file"
  done < <(python3 "$root/scripts/package/macos/macho-files.py" "$resources")
  while IFS= read -r bundle; do
    codesign "${sign_args[@]}" "$bundle"
  done < <(find "$resources" -depth -type d \( -name '*.framework' -o -name '*.bundle' \) -print)
fi

# Decision's private libraries and helper before sealing the app bundle.
if [[ -d $helpers ]]; then
  while IFS= read -r file; do sign_macho "$file"; done <<< "$(python3 "$root/scripts/package/macos/macho-files.py" "$helpers")"
fi

# Helper executables, then the app's main executable (sealed by the app).
while IFS= read -r file; do
  [[ $file == "$macos/snapx-quick" ]] && continue
  sign_macho "$file"
done < <(python3 "$root/scripts/package/macos/macho-files.py" "$macos")
sign_macho "$macos/snapx-quick"

app_args=("${sign_args[@]}")
if [[ -f $entitlements ]]; then
  plutil -lint "$entitlements" > /dev/null || die "invalid entitlements plist: $entitlements"
  app_args+=(--entitlements "$entitlements")
else
  die "entitlements plist not found: $entitlements"
fi
codesign "${app_args[@]}" "$app"

codesign --verify --deep --strict --verbose=2 "$app"
echo "Signed $app"
