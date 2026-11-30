#!/bin/bash
# Engine layering guard: the `snapx` crate must stay usable without GTK or libshumate, and the
# engine sources must not reference the launcher. Cheap and deterministic (no compile).
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

fail() { echo "engine-deps: $*" >&2; exit 1; }

command -v cargo > /dev/null 2>&1 || fail "cargo is required"

engine_tree=$(cargo tree --locked -p snapx -e normal)
if grep -Eq '(^|[^a-z0-9_-])(gtk4|libshumate) v' <<< "$engine_tree"; then
  printf '%s\n' "$engine_tree" >&2
  fail "the snapx engine depends on GTK or libshumate"
fi
if grep -Eq '(^|[^a-z0-9_-])(arboard|wl-clipboard-rs) v' <<< "$engine_tree"; then
  printf '%s\n' "$engine_tree" >&2
  fail "the snapx engine depends on a clipboard/platform crate"
fi

launcher_tree=$(cargo tree --locked -p snapx-gtk -e normal)
grep -Eq '(^|[^a-z0-9_-])gtk4 v' <<< "$launcher_tree" \
  || fail "guard is blind: cargo tree -p snapx-gtk shows no gtk4 dependency"

if grep -RInE 'crate::quick|crate::actions|snapx::quick|snapx::actions' src; then
  fail "engine sources reference the launcher"
fi

echo "Engine dependency guard passed: snapx has no gtk4/libshumate and no launcher references"
