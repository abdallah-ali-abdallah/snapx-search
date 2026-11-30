#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
checkout="$tmp/checkout with spaces & percent%"
mkdir -p "$checkout/app" "$checkout/ocr" "$checkout/target/release" "$tmp/home/data/snapx/ocr/bin" "$tmp/home/config/autostart"
cp -a "$root/app/install.sh" "$root/app/snapx-quick" "$root/app/snapx-app" "$root/app/data" "$checkout/app/"
cp -a "$root/ocr/snapx_ocr.py" "$checkout/ocr/"
printf '#!/bin/sh\nexit 0\n' > "$checkout/target/release/snapx"
cat > "$checkout/target/release/snapx-quick" <<'EOF'
#!/bin/sh
if [ "$1" = "--status" ]; then printf '{"running":true}\n'; exit 0; fi
printf '%s\n' "$@" > "$SNAPX_TEST_ARGS"
EOF
chmod +x "$checkout/target/release/snapx" "$checkout/target/release/snapx-quick"
touch "$tmp/home/data/snapx/ocr/bin/snapx-ocr"
chmod +x "$tmp/home/data/snapx/ocr/bin/snapx-ocr"
mkdir -p "$checkout/Vendor/decision-linux/runtime/bin"
printf '#!/bin/sh\nexit 0\n' > "$checkout/Vendor/decision-linux/runtime/bin/llama-server"
chmod +x "$checkout/Vendor/decision-linux/runtime/bin/llama-server"
printf 'fixture license\n' > "$checkout/Vendor/decision-linux/runtime/LICENSE"
export HOME="$tmp/home" XDG_DATA_HOME="$tmp/home/data" XDG_CONFIG_HOME="$tmp/home/config" SNAPX_TEST_ARGS="$tmp/args"
export SNAPX_INSTALL_SKIP_HELPERS=1 SNAPX_INSTALL_START=0
unset DISPLAY WAYLAND_DISPLAY
autostart="$XDG_CONFIG_HOME/autostart/org.snapxsearch.Snapx.desktop"
printf '[Desktop Entry]\nExec=old --background\n' > "$autostart"
"$checkout/app/install.sh"
desktop="$XDG_DATA_HOME/applications/org.snapxsearch.Snapx.desktop"
[[ -f "$desktop" ]]
[[ -x "$XDG_DATA_HOME/snapx/lib/DecisionRuntime/bin/llama-server" ]]
[[ -s "$XDG_DATA_HOME/snapx/lib/DecisionRuntime/LICENSE" ]]
rg -F 'snapx-quick"' "$desktop" >/dev/null
rg -F 'snapx-quick" background' "$autostart" >/dev/null
"$checkout/app/snapx-quick" --background
[[ $(cat "$SNAPX_TEST_ARGS") == background ]]
"$checkout/app/snapx-app" --search 'كتاب;$(literal) with spaces'
{ IFS= read -r first; IFS= read -r second; } < "$SNAPX_TEST_ARGS"
[[ $first == --search && $second == 'كتاب;$(literal) with spaces' ]]
"$checkout/app/snapx-app" --background
[[ $(cat "$SNAPX_TEST_ARGS") == background ]]

# The default start mode opens the panel; background mode must pass --background
# and an invalid mode must be rejected before anything is written.
if SNAPX_INSTALL_START=bogus "$checkout/app/install.sh" > /dev/null 2>&1; then
  echo "install.sh accepted an invalid SNAPX_INSTALL_START" >&2
  exit 1
fi
DISPLAY=:0 SNAPX_INSTALL_START=background "$checkout/app/install.sh" > /dev/null
[[ $(cat "$SNAPX_TEST_ARGS") == background ]]

"$checkout/app/install.sh" --uninstall
[[ ! -e "$desktop" && ! -e "$autostart" ]]
