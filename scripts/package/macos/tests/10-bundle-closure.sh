#!/bin/bash
# Regression: Mach-O closure/audit must include resource loaders.
#
# Run: bash scripts/package/macos/tests/10-bundle-closure.sh
#
# The fixture puts a loadable Mach-O below Contents/Resources/lib. An absolute
# LC_RPATH (or LC_ID_DYLIB) on that file used to pass verification because the
# audit only walked Contents/MacOS and Contents/Frameworks. The bundle-wide
# audit must reject it and accept the executable-relative form again.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

new_workspace
app=$workspace/Snapx.app
make_fixture_app "$app"
loader=$app/Contents/Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-svg.dylib

expect_pass "clean fixture bundle should pass" \
  "$verify_script" --check-bundle --app "$app"

install_name_tool -add_rpath /Users/ci/checkout/Snapx/lib "$loader"
install_name_tool -add_rpath /opt/homebrew/lib "$loader"
expect_fail "absolute LC_RPATH on a resource loader was not audited" \
  "$verify_script" --check-bundle --app "$app"

install_name_tool -delete_rpath /Users/ci/checkout/Snapx/lib "$loader"
install_name_tool -delete_rpath /opt/homebrew/lib "$loader"
install_name_tool -id /Users/ci/checkout/Snapx/lib/libpixbufloader-svg.dylib "$loader"
expect_fail "absolute LC_ID_DYLIB on a resource loader was not audited" \
  "$verify_script" --check-bundle --app "$app"

install_name_tool -id @rpath/libpixbufloader-svg.dylib "$loader"
expect_pass "repaired fixture bundle should pass again" \
  "$verify_script" --check-bundle --app "$app"

echo "PASS: 10-bundle-closure"
