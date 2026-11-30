#!/bin/bash
# Optional regression against an already built bundle.
#
# Run: SNAPX_APP=/path/to/Snapx.app bash scripts/package/macos/tests/40-built-bundle.sh
#      SNAPX_APP=... SNAPX_VERIFY_FULL=1 bash scripts/package/macos/tests/40-built-bundle.sh
#
# Without SNAPX_APP the test is skipped. The default run only audits the bundle
# layout and loader cache (fast, no signature requirement). Set
# SNAPX_VERIFY_FULL=1 to run the complete ad-hoc verification, including the
# relocated SVG/GIF decode check and the minimal-PATH smoke test.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

if [[ -z ${SNAPX_APP:-} ]]; then
  echo "SKIP: 40-built-bundle (set SNAPX_APP to a built Snapx.app)"
  exit 0
fi
[[ -d $SNAPX_APP ]] || fail "SNAPX_APP is not a directory: $SNAPX_APP"
[[ -x $SNAPX_APP/Contents/MacOS/versatiles && -s $SNAPX_APP/Contents/Resources/VersaTiles.LICENSE ]] \
  || fail "built bundle is missing the map converter or license"
new_workspace

expect_pass "bundle-wide audit of $SNAPX_APP" \
  "$verify_script" --check-bundle --app "$SNAPX_APP"

if [[ ${SNAPX_VERIFY_FULL:-0} == 1 ]]; then
  expect_pass "full ad-hoc verification of $SNAPX_APP" \
    "$verify_script" --adhoc --app "$SNAPX_APP"
fi

echo "PASS: 40-built-bundle"
