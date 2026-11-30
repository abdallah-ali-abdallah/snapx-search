#!/bin/bash
# Regression: every Mach-O, including resource loaders, must be signed.
#
# Run: bash scripts/package/macos/tests/30-signature-coverage.sh
#
# sign.sh signs Frameworks and MacOS recursively but used to skip
# Contents/Resources/lib. `codesign --verify --deep` also ignores that directory,
# so an unsigned loader could ship. The fixture signs every Mach-O except the
# resource loaders and expects --require-signatures to fail.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

new_workspace
app=$workspace/Snapx.app
make_fixture_app "$app"
loaders=$app/Contents/Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders

sign_file() {
  codesign --force --sign - "$1" > /dev/null 2>&1
}

# Strip the linker-provided signatures so only explicit signing counts.
codesign --remove-signature "$app/Contents/MacOS/snapx-quick" 2>/dev/null || true
codesign --remove-signature "$app/Contents/MacOS/snapx" 2>/dev/null || true
codesign --remove-signature "$app/Contents/Frameworks/libfixture.dylib" 2>/dev/null || true
codesign --remove-signature "$loaders/libpixbufloader-svg.dylib" 2>/dev/null || true
codesign --remove-signature "$loaders/libpixbufloader-gif.dylib" 2>/dev/null || true

sign_file "$app/Contents/MacOS/snapx-quick"
sign_file "$app/Contents/MacOS/snapx"
sign_file "$app/Contents/Frameworks/libfixture.dylib"

expect_fail "unsigned resource loaders were not detected" \
  "$verify_script" --check-bundle --require-signatures --app "$app"

sign_file "$loaders/libpixbufloader-svg.dylib"
sign_file "$loaders/libpixbufloader-gif.dylib"

expect_pass "signed fixture bundle should pass signature coverage" \
  "$verify_script" --check-bundle --require-signatures --app "$app"

echo "PASS: 30-signature-coverage"
