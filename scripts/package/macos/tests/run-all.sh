#!/bin/bash
# Runs every packaging regression test. Optional SNAPX_APP adds the built-bundle
# audit; SNAPX_VERIFY_FULL=1 also runs full verification against it.
#
#   bash scripts/package/macos/tests/run-all.sh
#
# Tests are deterministic, do not use the network, and write only under $TMPDIR.
set -euo pipefail

tests_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
status=0
for test in "$tests_dir"/[0-9][0-9]-*.sh; do
  echo "== $(basename "$test")"
  if ! bash "$test"; then
    status=1
  fi
done
exit "$status"
