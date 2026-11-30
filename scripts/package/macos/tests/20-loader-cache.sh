#!/bin/bash
# Regression: loaders.cache must be relocatable.
#
# Run: bash scripts/package/macos/tests/20-loader-cache.sh
#
# A cache generated inside the bundle used to contain absolute build-output
# paths. This test rejects absolute module paths and paths outside the bundle's
# loader directory, then proves a Contents-relative cache is accepted.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

new_workspace
app=$workspace/Snapx.app
make_fixture_app "$app"
cache=$app/Contents/Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache
relative='Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-svg.dylib'

expect_pass "relative loader cache should pass" \
  "$verify_script" --check-bundle --app "$app"

# Simulate the old build output: query-loaders wrote the bundle-absolute path.
sed "s|^\"$relative\"|\"$app/Contents/$relative\"|" "$cache" > "$cache.absolute"
mv "$cache.absolute" "$cache"
expect_fail "absolute build/output path in loader cache was accepted" \
  "$verify_script" --check-bundle --app "$app"

# An arbitrary absolute path is equally bad.
sed "s|^\"$app/Contents/$relative\"|\"/Users/ci/checkout/Snapx/$relative\"|" "$cache" > "$cache.build"
mv "$cache.build" "$cache"
expect_fail "absolute checkout path in loader cache was accepted" \
  "$verify_script" --check-bundle --app "$app"

# Relative, but outside the loader directory: gdk-pixbuf would resolve it
# against Contents and fail or load an unintended file.
sed "s|^\"/Users/ci/checkout/Snapx/$relative\"|\"Resources/lib/../../../../evil.dylib\"|" \
  "$cache" > "$cache.escape"
mv "$cache.escape" "$cache"
expect_fail "loader cache path escaping the loader directory was accepted" \
  "$verify_script" --check-bundle --app "$app"

# Relative and lexically inside the loader prefix, but it walks back to a real
# Mach-O elsewhere in the bundle. Only the lexical component check rejects it.
sed 's|^"Resources/lib/../../../../evil.dylib"|"Resources/lib/gdk-pixbuf-2.0/2.10.0/loaders/../../../../../MacOS/snapx"|' \
  "$cache" > "$cache.traversal"
mv "$cache.traversal" "$cache"
expect_fail "loader cache path with a parent traversal under the loader directory was accepted" \
  "$verify_script" --check-bundle --app "$app"

# Restore a correct cache and confirm the fixture still passes.
write_fixture_cache "$app"
expect_pass "restored relative loader cache should pass" \
  "$verify_script" --check-bundle --app "$app"

echo "PASS: 20-loader-cache"
