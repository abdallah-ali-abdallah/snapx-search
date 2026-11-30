#!/bin/bash
# Installs Snapx for Linux, including read-only OCR/face resources for explicit first-run setup.
# OCR, face and decision models are provisioned by the wizard, never implicitly during installation.
# Both Rust binaries must be built first (see the README).
# ./install.sh --uninstall takes it out again (your index, settings and the model stay in $XDG_DATA_HOME/snapx).
# SNAPX_INSTALL_START selects startup: 1 opens Snapx, background starts it in the tray, 0 leaves it stopped.
# SNAPX_INSTALL_SKIP_HELPERS=1 skips the optional helper setup.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
app_id=org.snapxsearch.Snapx
data=${XDG_DATA_HOME:-$HOME/.local/share}
bin=$data/snapx/bin
lib=$data/snapx/lib
desktop=$data/applications/$app_id.desktop
icon=$data/icons/hicolor/scalable/apps/$app_id.svg
autostart=${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$app_id.desktop
legacy_autostart=${XDG_CONFIG_HOME:-$HOME/.config}/autostart/org.snapxsearch.SnapxQuick.desktop

refresh() {
  command -v update-desktop-database > /dev/null && update-desktop-database -q "$data/applications" || true
  command -v gtk-update-icon-cache > /dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" 2> /dev/null || true
  command -v kbuildsycoca5 > /dev/null && kbuildsycoca5 > /dev/null 2>&1 || true
  command -v kbuildsycoca6 > /dev/null && kbuildsycoca6 > /dev/null 2>&1 || true
}

if [[ "${1:-}" == "--uninstall" ]]; then
  if [[ -x "$bin/snapx-quick" ]]; then
    "$bin/snapx-quick" --quit > /dev/null 2>&1 || true
    sleep 1
  fi
  rm -f "$desktop" "$icon" "$autostart" "$legacy_autostart"
  rm -rf "$bin" "$lib"
  refresh
  echo "Snapx is uninstalled. Your index, settings and the model are still in $data/snapx and ~/.config/snapx."
  exit 0
fi

if [[ ! -x "$here/../target/release/snapx" || ! -x "$here/../target/release/snapx-quick" ]]; then
  echo "Build both Rust binaries first: cargo build --release (see the README's Build and install)" >&2
  exit 1
fi

case ${SNAPX_INSTALL_START:-1} in
  0|no|false|off) start_mode=none ;;
  background|tray|hidden) start_mode=background ;;
  1|yes|true|on|visible|open) start_mode=visible ;;
  *) echo "install.sh: SNAPX_INSTALL_START must be 0, 1 or background" >&2; exit 2 ;;
esac

decision_prefix=${SNAPX_DECISION_PREFIX:-$here/../Vendor/decision-linux/runtime}
if [[ ! -x $decision_prefix/bin/llama-server || ! -f $decision_prefix/LICENSE ]]; then
  bash "$here/../scripts/build-decision-runtime.sh"
fi
[[ -x $decision_prefix/bin/llama-server && -f $decision_prefix/LICENSE ]] || {
  echo "The built-in decision engine could not be prepared." >&2; exit 1;
}

# Stop a running launcher first: replacing the binaries under a live process
# leaves the old build running until the next login.
if [[ -x "$bin/snapx-quick" ]]; then
  "$bin/snapx-quick" --quit > /dev/null 2>&1 || true
  sleep 1
fi

mkdir -p "$(dirname "$desktop")" "$(dirname "$icon")" "$bin" "$lib" "$data/snapx/resources/ocr" "$data/snapx/resources/faces"
install -m 0644 "$here/../ocr/snapx_ocr.py" "$data/snapx/resources/ocr/snapx_ocr.py"
install -m 0644 "$here/data/faces/"{*.onnx,*.LICENSE,worker.py} "$data/snapx/resources/faces/"
install -m 0755 "$here/../target/release/snapx" "$bin/snapx"
install -m 0755 "$here/../target/release/snapx-quick" "$bin/snapx-quick"
mkdir -p "$lib/DecisionRuntime/bin"
install -m 0755 "$decision_prefix/bin/llama-server" "$lib/DecisionRuntime/bin/llama-server"
install -m 0644 "$decision_prefix/LICENSE" "$lib/DecisionRuntime/LICENSE"
# The engine's rpath is $ORIGIN/../lib; keep the pinned llama.cpp libraries beside it.
if [[ -d "$here/../Vendor/llama/lib" ]]; then
  cp -a "$here/../Vendor/llama/lib/." "$lib/"
fi
# Desktop Exec uses double-quote escaping; % is a field-code marker even in quotes.
exec_path=$bin/snapx-quick
exec_path=${exec_path//%/%%}
exec_path=${exec_path//\\/\\\\}
exec_path=${exec_path//\"/\\\"}
exec_path=${exec_path//\$/\\\$}
exec_path=${exec_path//\`/\\\`}
escaped=${exec_path//&/\\&}
escaped=${escaped//|/\\|}
sed "s|@EXEC@|$escaped|g" "$here/data/$app_id.desktop" > "$desktop"
cp "$here/data/$app_id.svg" "$icon"
# Preserve an existing opt-in login entry while switching it to the Rust tray.
# Rewrite through a temporary file: `sed -i` needs an argument on BSD/macOS.
if [[ -f "$autostart" ]]; then
  sed "s|^Exec=.*|Exec=\"$escaped\" background|" "$autostart" > "$autostart.tmp"
  mv -f "$autostart.tmp" "$autostart"
fi
refresh
echo "Installed: Snapx is in the applications menu."

if [[ "${SNAPX_INSTALL_SKIP_HELPERS:-0}" != "1" ]]; then
  if [[ ! -x "$data/snapx/bin/versatiles" ]]; then
    echo "Setting up the offline-map converter…"
    "$here/../scripts/setup-maps.sh" || echo "Offline map downloads need VersaTiles: retry scripts/setup-maps.sh." >&2
  fi
fi

# make install passes INSTALL_START; the default opens the search panel so a new
# install visibly works. A GUI launcher cannot start without a display, and
# failing silently would look like a broken install, so say why it was skipped.
if [[ $start_mode != none ]]; then
  if [[ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]]; then
    echo "No graphical session detected (DISPLAY and WAYLAND_DISPLAY are unset); start Snapx from the applications menu." >&2
  else
    launch=()
    [[ $start_mode == background ]] && launch+=(--background)
    nohup "$bin/snapx-quick" ${launch[@]+"${launch[@]}"} > /dev/null 2>&1 &
    launched=0
    for (( attempt = 0; attempt < 100; attempt++ )); do
      if [[ $("$bin/snapx-quick" --status 2> /dev/null || true) == *'"running":true'* ]]; then
        launched=1
        break
      fi
      sleep 0.1
    done
    if [[ $launched == 1 ]]; then
      echo "Launched: Snapx is running."
    else
      echo "Snapx installed but has not reported running yet; start it from the applications menu." >&2
    fi
  fi
fi
