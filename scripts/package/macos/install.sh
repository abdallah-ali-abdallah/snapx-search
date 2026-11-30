#!/bin/bash
# Installs or removes the signed macOS bundle for the current user.
#
#   scripts/package/macos/install.sh [--app PATH] [--destination PATH] [--no-start]
#   scripts/package/macos/install.sh --uninstall [--destination PATH]
#
# SNAPX_INSTALL_START selects startup: 1 opens Snapx, background starts it in the
# menu bar, 0 leaves it stopped. --no-start is the same as 0.
#
# The destination must end in Snapx.app. User settings, indexes, models and
# other application data are deliberately preserved during uninstall.
set -euo pipefail

die() { echo "install.sh: $*" >&2; exit 1; }
usage() { sed -n '2,9p' "${BASH_SOURCE[0]}"; exit 0; }

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
app=$root/target/package/macos/Snapx.app
destination=${HOME}/Applications/Snapx.app
app_id=org.snapxsearch.Snapx
operation=install
start_mode=visible
case ${SNAPX_INSTALL_START:-1} in
  0|no|false|off) start_mode=none ;;
  background|tray|hidden) start_mode=background ;;
  1|yes|true|on|visible|open) start_mode=visible ;;
  *) die "SNAPX_INSTALL_START must be 0, 1 or background" ;;
esac

while (( $# )); do
  case $1 in
    --app)
      (( $# >= 2 )) || die "--app needs a path"
      app=$2
      shift 2
      ;;
    --destination)
      (( $# >= 2 )) || die "--destination needs a path"
      destination=$2
      shift 2
      ;;
    --uninstall)
      operation=uninstall
      shift
      ;;
    --no-start)
      start_mode=none
      shift
      ;;
    -h|--help) usage ;;
    *) die "unknown argument: $1" ;;
  esac
done

[[ $destination == /* ]] || die "destination must be an absolute path"
[[ ${destination##*/} == Snapx.app ]] || die "destination must end in Snapx.app"
[[ $app == /* ]] || app=$root/$app
command -v plutil > /dev/null 2>&1 || die "plutil is required"

verify_bundle() {
  local bundle=$1
  local bundle_id
  [[ -d $bundle && ! -L $bundle ]] || die "$bundle is not a regular app-bundle directory"
  bundle_id=$(plutil -extract CFBundleIdentifier raw -o - "$bundle/Contents/Info.plist" 2> /dev/null) \
    || die "$bundle has no readable bundle identifier"
  [[ $bundle_id == "$app_id" ]] || die "$bundle belongs to '$bundle_id', not $app_id"
  [[ -x $bundle/Contents/MacOS/snapx-quick ]] || die "$bundle has no executable snapx-quick"
}

runtime_directory() {
  if [[ ${SNAPX_ROOT:-} == /* ]]; then
    printf '%s\n' "$SNAPX_ROOT/run"
    return
  fi
  local temporary=${TMPDIR:-/tmp}
  [[ $temporary == /* ]] || temporary=/tmp
  printf '%s\n' "$temporary/Snapx-$(id -u)"
}

remove_runtime_socket() {
  local runtime
  runtime=$(runtime_directory)
  rm -f "$runtime/control.sock"
  rmdir "$runtime" 2> /dev/null || true
}

wait_until_stopped() {
  local quick=$1
  local status
  for (( attempt = 0; attempt < 50; attempt++ )); do
    status=$("$quick" --status 2> /dev/null || true)
    [[ $status == *'"running":false'* ]] && return 0
    sleep 0.1
  done
  die "Snapx did not stop within 5 seconds; close it and retry"
}

# A just-started bundle answers --status once its GTK loop owns the control
# socket; allow first-launch schema/font cache work a little longer than stop.
wait_until_running() {
  local quick=$1
  local status
  for (( attempt = 0; attempt < 100; attempt++ )); do
    status=$("$quick" --status 2> /dev/null || true)
    [[ $status == *'"running":true'* ]] && return 0
    sleep 0.1
  done
  return 1
}

launch_installed() {
  local quick=$destination/Contents/MacOS/snapx-quick
  case $start_mode in
    none) return 0 ;;
    background)
      nohup "$quick" --background > /dev/null 2>&1 &
      ;;
    visible)
      # LaunchServices is how a user opens the bundle: it registers the app and
      # shows the search panel exactly like a double-click.
      if ! open "$destination"; then
        echo "Snapx installed, but LaunchServices could not open it; open $destination from Finder." >&2
        return 0
      fi
      ;;
  esac
  if wait_until_running "$quick"; then
    echo "Launched: Snapx is running."
  else
    echo "Snapx installed but has not reported running yet; open $destination from Finder." >&2
  fi
}

stop_launcher() {
  local prepare=$1
  local quick=$destination/Contents/MacOS/snapx-quick
  [[ -x $quick ]] || return 0
  if [[ $prepare == 1 ]]; then
    "$quick" --prepare-uninstall
  fi
  "$quick" --quit > /dev/null 2>&1 || true
  wait_until_stopped "$quick"
  remove_runtime_socket
}

remove_autostart_entries() {
  local autostart=${XDG_CONFIG_HOME:-$HOME/.config}/autostart
  local entry
  for entry in \
    "$autostart/$app_id.desktop" \
    "$autostart/org.snapxsearch.SnapxQuick.desktop"; do
    # Match the launcher's ownership convention: never remove links or edited,
    # foreign entries merely because they use Snapx's well-known filename.
    if [[ -f $entry && ! -L $entry ]] \
      && grep -Eq '^Exec=.*snapx-quick.*[[:space:]]+-*background[[:space:]]*$' "$entry"; then
      rm -f "$entry"
    fi
  done
}

if [[ $operation == uninstall ]]; then
  if [[ -e $destination || -L $destination ]]; then
    verify_bundle "$destination"
    stop_launcher 1
    rm -rf "$destination"
  fi
  remove_autostart_entries
  echo "Snapx is uninstalled. Settings, indexes, models and other user data were preserved."
  exit 0
fi

verify_bundle "$app"
if [[ -e $destination || -L $destination ]]; then
  verify_bundle "$destination"
fi
stop_launcher 0

parent=${destination%/*}
mkdir -p "$parent" || die "could not create $parent"
[[ -w $parent ]] || die "$parent is not writable; choose another directory with MACOS_INSTALL_DIR or --destination"
staging=$(mktemp -d "$parent/.snapx-install.XXXXXX")
cleanup() { rm -rf "$staging"; }
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

ditto "$app" "$staging/Snapx.app"
verify_bundle "$staging/Snapx.app"
codesign --verify --deep --strict "$staging/Snapx.app" \
  || die "$app must be signed before installation"

previous=
if [[ -e $destination ]]; then
  mv "$destination" "$staging/previous.app"
  previous=$staging/previous.app
fi
if ! mv "$staging/Snapx.app" "$destination"; then
  [[ -z $previous ]] || mv "$previous" "$destination"
  die "could not move the new bundle into $destination"
fi
rm -rf "$staging"
trap - EXIT HUP INT TERM

if [[ $start_mode != none ]]; then
  launch_installed
fi
echo "Installed: $destination"
