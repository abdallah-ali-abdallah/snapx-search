#!/usr/bin/env bash
# Snapx real-session harness. Runs INSIDE the guest desktop session as the test
# user (pushed to /var/lib/snapx-test/session-test.sh by the host scripts, started
# by snapx-session-watch at login).
#
# It never talks to the host: all evidence is written under /var/lib/snapx-test
# and pulled back by run-session.sh.
#
# Flow: wait for the trigger file -> start `snapx-quick --background` -> read the
# configured binding from `snapx-quick --status --json` -> send the shortcut with
# wtype/ydotool -> assert the panel is visible and focused -> search/settings/quit
# smoke -> result.json.
#
# Stage 2 prerequisite: `snapx-quick --status --json` does not exist yet. The
# harness fails loudly (result.json with a PREREQUISITE failure) instead of
# passing an unverifiable lane.
#
# Host lane (Hyprland): same script, run as your user with
#   SNAPX_SKIP_TRIGGER=1 SNAPX_TEST_DIR="$PWD/target/validate/vm/snapx-arch-hyprland" \
#     scripts/validate/vm/guest/session-test.sh
# It starts and quits its own snapx-quick instance.
set -Eeuo pipefail

APP="${SNAPX_QUICK:-snapx-quick}"
STATE_DIR="${SNAPX_TEST_DIR:-/var/lib/snapx-test}"
TRIGGER="$STATE_DIR/trigger"
RESULT="$STATE_DIR/result.json"
LOG="$STATE_DIR/session-test.log"
SHOT_DIR="$STATE_DIR/screenshots"
FIELDS="$STATE_DIR/status.fields"
TRIGGER_TIMEOUT="${SNAPX_TRIGGER_TIMEOUT:-1800}"
STATUS_TIMEOUT="${SNAPX_STATUS_TIMEOUT:-180}"
POSITION_TIMEOUT="${SNAPX_POSITION_TIMEOUT:-30}"
SKIP_TRIGGER="${SNAPX_SKIP_TRIGGER:-0}"
STARTED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)

mkdir -p "$STATE_DIR" "$SHOT_DIR" || {
    printf 'snapx harness: cannot create %s\n' "$STATE_DIR" >&2
    exit 1
}

CHECKS_FILE=$(mktemp)
FAILS_FILE=$(mktemp)
ARTIFACTS_FILE=$(mktemp)
DETAILS_FILE=$(mktemp)

FAILURES=()
MODS=()
CANON_MODS=()
KEY=""
BINDING=""
INJECTORS=()
INJECTOR_USED=""
APP_UNIT=""
APP_PID=""
DESKTOP_KIND=unknown
SESSION_TYPE=unknown
DISTRO="unknown"
PORTAL_BUS=unknown
SCREENSHOT_TAKEN=0

# Direct redirect, not `tee`: the log must survive the finalizer, and the host
# pulls this file as the primary evidence.
exec >>"$LOG" 2>&1

log() {
    printf '%s %s\n' "$(date -u +%H:%M:%SZ)" "$*"
}

record() {
    printf '%s\t%s\t%s\n' "$1" "$2" "${3:-}" >>"$CHECKS_FILE"
}

detail() {
    printf '%s\t%s\n' "$1" "$2" >>"$DETAILS_FILE"
}

fail() {
    FAILURES+=("$1")
    printf '%s\n' "$1" >>"$FAILS_FILE"
    record "$2" fail "$1"
    log "FAIL: $1"
}

die() {
    fail "$*" abort
    exit 1
}

# ---------------------------------------------------------------------------
# Evidence
# ---------------------------------------------------------------------------

screenshot() {
    local name=$1 path="$SHOT_DIR/$1.png"
    mkdir -p "$SHOT_DIR"
    case "$DESKTOP_KIND" in
        hyprland)
            if command -v grim >/dev/null 2>&1 && grim "$path" 2>>"$LOG"; then
                printf '%s\n' "screenshots/$name.png" >>"$ARTIFACTS_FILE"
                return 0
            fi
            ;;
        gnome)
            if command -v gnome-screenshot >/dev/null 2>&1 && gnome-screenshot -f "$path" 2>>"$LOG"; then
                printf '%s\n' "screenshots/$name.png" >>"$ARTIFACTS_FILE"
                return 0
            fi
            ;;
        kde)
            if command -v spectacle >/dev/null 2>&1 && spectacle -b -n -o "$path" 2>>"$LOG"; then
                printf '%s\n' "screenshots/$name.png" >>"$ARTIFACTS_FILE"
                return 0
            fi
            ;;
    esac
    if command -v grim >/dev/null 2>&1 && grim "$path" 2>>"$LOG"; then
        printf '%s\n' "screenshots/$name.png" >>"$ARTIFACTS_FILE"
        return 0
    fi
    log "no usable screenshot tool for $DESKTOP_KIND; skipping $name.png"
    record "screenshot_$name" skip "no grim/gnome-screenshot/spectacle"
    return 1
}

collect_journal() {
    if ! command -v journalctl >/dev/null 2>&1; then
        return 0
    fi
    {
        printf '== journalctl --user -n 300 ==\n'
        journalctl --user --no-pager -n 300 2>&1 || true
        printf '\n== systemctl --user status snapx-quick ==\n'
        systemctl --user status snapx-quick --no-pager -l --all 2>&1 || true
        printf '\n== systemctl --user status snapx-session-watch ==\n'
        systemctl --user status snapx-session-watch --no-pager -l --all 2>&1 || true
    } >"$STATE_DIR/app-journal.log" 2>&1
    printf '%s\n' 'app-journal.log' >>"$ARTIFACTS_FILE"
}

write_result() {
    local ok=$1
    if ! command -v python3 >/dev/null 2>&1; then
        # The harness already failed loudly if python3 was missing; still leave a
        # parseable marker so the host does not report "no result at all".
        printf '{"schema":1,"ok":false,"failures":["python3 missing in guest; result.json incomplete"]}\n' >"$RESULT"
        return 0
    fi
    SNAPX_OK="$ok" \
        SNAPX_VM="${SNAPX_VM:-$(hostname)}" \
        SNAPX_DESKTOP="$DESKTOP_KIND" \
        SNAPX_SESSION_TYPE="$SESSION_TYPE" \
        SNAPX_WAYLAND="${WAYLAND_DISPLAY:-}" \
        SNAPX_BINDING="$BINDING" \
        SNAPX_INJECTOR="$INJECTOR_USED" \
        SNAPX_PORTAL_BUS="$PORTAL_BUS" \
        SNAPX_STARTED="$STARTED_AT" \
        python3 - "$RESULT" "$CHECKS_FILE" "$FAILS_FILE" "$ARTIFACTS_FILE" "$DETAILS_FILE" <<'PY'
import datetime
import json
import os
import sys

result_path, checks_path, fails_path, artifacts_path, details_path = sys.argv[1:6]


def read_lines(path):
    try:
        with open(path) as handle:
            return [line.rstrip("\n") for line in handle if line.strip()]
    except FileNotFoundError:
        return []


checks = {}
for line in read_lines(checks_path):
    parts = line.split("\t")
    if len(parts) < 2:
        continue
    entry = {"status": parts[1]}
    if len(parts) > 2 and parts[2]:
        entry["detail"] = parts[2]
    checks[parts[0]] = entry

failures = read_lines(fails_path)
artifacts = read_lines(artifacts_path)

details = {}
for line in read_lines(details_path):
    key, _, value = line.partition("\t")
    details[key] = value

os_release = {}
try:
    with open("/etc/os-release") as handle:
        for line in handle:
            key, _, value = line.strip().partition("=")
            if not value:
                continue
            os_release[key] = value.strip('"')
except OSError:
    pass

# Clipboard is a capability, not a pass/fail condition: GNOME denies the
# data-control protocol, so `false` is the documented result on that lane.
caps = {
    "clipboard_capture": details.get("clipboard_capture", "unknown"),
    "portal_bus": os.environ.get("SNAPX_PORTAL_BUS", "unknown"),
    "injector": os.environ.get("SNAPX_INJECTOR", ""),
}

result = {
    "schema": 1,
    "ok": os.environ.get("SNAPX_OK") == "true",
    "vm": os.environ.get("SNAPX_VM", ""),
    "hostname": details.get("hostname", ""),
    "distro": details.get("distro", os_release.get("PRETTY_NAME", "")),
    "distro_id": os_release.get("ID", ""),
    "desktop": os.environ.get("SNAPX_DESKTOP", ""),
    "session_type": os.environ.get("SNAPX_SESSION_TYPE", ""),
    "desktop_env": details.get("desktop_env", ""),
    "wayland_display": os.environ.get("SNAPX_WAYLAND", ""),
    "injector_used": os.environ.get("SNAPX_INJECTOR", ""),
    "shortcut_binding": os.environ.get("SNAPX_BINDING", ""),
    "started_at": os.environ.get("SNAPX_STARTED", ""),
    "finished_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "checks": checks,
    "capabilities": caps,
    "failures": failures,
    "artifacts": artifacts,
    "details": details,
}

tmp_path = result_path + ".tmp"
with open(tmp_path, "w") as handle:
    json.dump(result, handle, indent=2, sort_keys=True)
    handle.write("\n")
os.replace(tmp_path, result_path)
PY
}

FINALIZED=0

# Runs once, from the explicit call at the end of main or from the EXIT trap
# (whichever fires first). Keeping it idempotent means result.json is written
# even if a shell does not run EXIT traps the same way on every path.
finalize() {
    local status=$1
    if [ "$FINALIZED" -eq 1 ]; then
        return 0
    fi
    FINALIZED=1
    set +e
    if [ "$status" -ne 0 ] && [ "$SCREENSHOT_TAKEN" -eq 0 ]; then
        screenshot failure
        SCREENSHOT_TAKEN=1
    fi
    collect_journal
    local ok=true
    if [ "${#FAILURES[@]}" -gt 0 ] || [ "$status" -ne 0 ]; then
        ok=false
    fi
    write_result "$ok" || log "could not write $RESULT"
    if [ "$ok" = false ] && [ "$status" -eq 0 ]; then
        status=1
    fi
    log "harness exit: status=$status ok=$ok failures=${#FAILURES[@]}"
    exit "$status"
}

on_exit() {
    finalize "$?"
}

trap on_exit EXIT

# ---------------------------------------------------------------------------
# Session discovery
# ---------------------------------------------------------------------------

resolve_session() {
    : "${XDG_RUNTIME_DIR:=/run/user/$(id -u)}"
    export XDG_RUNTIME_DIR

    if [ -z "${WAYLAND_DISPLAY:-}" ]; then
        local socket
        for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
            [ -S "$socket" ] || continue
            case "$socket" in
                *.lock) continue ;;
            esac
            WAYLAND_DISPLAY=${socket##*/}
            break
        done
    fi
    case "${WAYLAND_DISPLAY:-}" in
        "$XDG_RUNTIME_DIR"/*) WAYLAND_DISPLAY=${WAYLAND_DISPLAY##*/} ;;
    esac
    export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-}"

    if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -S "$XDG_RUNTIME_DIR/bus" ]; then
        export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
    fi

    [ -n "${WAYLAND_DISPLAY:-}" ] || die "no Wayland socket under $XDG_RUNTIME_DIR (X11 is out of scope for this lane)"
    [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || die "no session D-Bus address (DBUS_SESSION_BUS_ADDRESS unset and $XDG_RUNTIME_DIR/bus missing)"

    detail "xdg_runtime_dir" "$XDG_RUNTIME_DIR"
    detail "dbus_session_bus" "$DBUS_SESSION_BUS_ADDRESS"
    record wayland_socket pass "$WAYLAND_DISPLAY"
    record session_bus pass
}

detect_desktop() {
    local desktop="${XDG_CURRENT_DESKTOP:-}:${DESKTOP_SESSION:-}"
    case "${desktop,,}" in
        *hyprland*) DESKTOP_KIND=hyprland ;;
        *kde*|*plasma*) DESKTOP_KIND=kde ;;
        *gnome*) DESKTOP_KIND=gnome ;;
        *)
            if pgrep -x plasmashell >/dev/null 2>&1; then
                DESKTOP_KIND=kde
            elif pgrep -x gnome-shell >/dev/null 2>&1; then
                DESKTOP_KIND=gnome
            elif pgrep -x Hyprland >/dev/null 2>&1; then
                DESKTOP_KIND=hyprland
            fi
            ;;
    esac
    detail "desktop_env" "$desktop"
    detail "desktop_kind" "$DESKTOP_KIND"
    record desktop_detected pass "$DESKTOP_KIND"
}

detect_session_type() {
    local session_id=""
    SESSION_TYPE="${XDG_SESSION_TYPE:-}"
    if [ -z "$SESSION_TYPE" ] && command -v loginctl >/dev/null 2>&1; then
        session_id=$(loginctl list-sessions --no-legend 2>/dev/null | awk -v u="$(id -un)" '$3 == u { print $1; exit }')
        if [ -n "$session_id" ]; then
            SESSION_TYPE=$(loginctl show-session "$session_id" -p Type --value 2>/dev/null || true)
        fi
    fi
    if [ -z "$SESSION_TYPE" ]; then
        SESSION_TYPE=wayland
    fi
    detail "session_type" "$SESSION_TYPE"
    detail "session_id" "$session_id"
    if [ "$SESSION_TYPE" != "wayland" ]; then
        fail "session type is '$SESSION_TYPE', the lane requires Wayland" wayland_session
    else
        record wayland_session pass
    fi
}

vcs_details() {
    detail "hostname" "$(hostname)"
    detail "user" "$(id -un)"
    detail "uid" "$(id -u)"
    if [ -r /etc/os-release ]; then
        # shellcheck disable=SC1091
        DISTRO=$(. /etc/os-release && printf '%s %s' "${NAME:-}" "${VERSION_ID:-}")
    fi
    detail "distro" "$DISTRO"
    local binary
    binary=$(command -v "$APP" 2>/dev/null || true)
    detail "app_path" "${binary:-missing}"
    if [ -n "$binary" ] && [ -f "$binary" ]; then
        detail "app_sha256" "$(sha256sum "$binary" | awk '{print $1}')"
    fi
    if [ -n "$binary" ]; then
        if command -v rpm >/dev/null 2>&1; then
            detail "package" "$(rpm -qf "$binary" 2>/dev/null | head -1 || true)"
        elif command -v dpkg-query >/dev/null 2>&1; then
            detail "package" "$(dpkg-query -S "$binary" 2>/dev/null | head -1 || true)"
        elif command -v pacman >/dev/null 2>&1; then
            detail "package" "$(pacman -Qo "$binary" 2>/dev/null | head -1 || true)"
        fi
    fi
    detail "wayland_display" "${WAYLAND_DISPLAY:-}"
    detail "xdg_current_desktop" "${XDG_CURRENT_DESKTOP:-}"
}

configure_session() {
    if [ "$DESKTOP_KIND" = gnome ] && command -v gsettings >/dev/null 2>&1; then
        gsettings set org.gnome.desktop.session idle-delay 0 >/dev/null 2>&1 ||
            record gsettings_idle warn "could not disable idle blanking"
        gsettings set org.gnome.desktop.screensaver lock-enabled false >/dev/null 2>&1 ||
            record gsettings_lock warn "could not disable the lock screen"
    fi
    if [ "$DESKTOP_KIND" = kde ] && command -v kwriteconfig6 >/dev/null 2>&1; then
        kwriteconfig6 --file kscreenlockerrc --group Daemon --key Autolock false >/dev/null 2>&1 ||
            record kscreenlocker warn "could not disable the KDE lock screen"
    fi
}

wait_for_trigger() {
    if [ "$SKIP_TRIGGER" = "1" ] || [ "$TRIGGER_TIMEOUT" = "0" ]; then
        log "trigger wait skipped (SNAPX_SKIP_TRIGGER/TRIGGER_TIMEOUT)"
        record trigger skip "skipped by configuration"
        return 0
    fi
    log "waiting up to ${TRIGGER_TIMEOUT}s for $TRIGGER"
    local deadline
    deadline=$(($(date +%s) + TRIGGER_TIMEOUT))
    while [ ! -f "$TRIGGER" ]; do
        if [ "$(date +%s)" -ge "$deadline" ]; then
            die "trigger file never appeared: $TRIGGER (host orchestration never started the run)"
        fi
        sleep 2
    done
    record trigger pass
    log "trigger seen:"
    sed -n '1,10p' "$TRIGGER" || true
}

assert_prerequisites() {
    command -v "$APP" >/dev/null 2>&1 || die "$APP is not installed in the guest"
    command -v python3 >/dev/null 2>&1 || die "python3 is missing; the harness cannot write result.json"
    if ! command -v wtype >/dev/null 2>&1 && ! command -v ydotool >/dev/null 2>&1; then
        die "neither wtype nor ydotool is installed; cannot trigger the shortcut"
    fi
}

# ---------------------------------------------------------------------------
# App control
# ---------------------------------------------------------------------------

start_app() {
    local -a envs=(
        "--setenv=XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR"
        "--setenv=WAYLAND_DISPLAY=$WAYLAND_DISPLAY"
        "--setenv=XDG_SESSION_TYPE=$SESSION_TYPE"
        "--setenv=DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS"
    )
    if [ -n "${XDG_CURRENT_DESKTOP:-}" ]; then
        envs+=("--setenv=XDG_CURRENT_DESKTOP=$XDG_CURRENT_DESKTOP")
    fi
    if [ -n "${DISPLAY:-}" ]; then
        envs+=("--setenv=DISPLAY=$DISPLAY")
    fi
    if [ -n "${SNAPX_DISABLE_PORTAL:-}" ]; then
        envs+=("--setenv=SNAPX_DISABLE_PORTAL=$SNAPX_DISABLE_PORTAL")
    fi
    if [ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]; then
        envs+=("--setenv=HYPRLAND_INSTANCE_SIGNATURE=$HYPRLAND_INSTANCE_SIGNATURE")
    fi
    if [ -n "${SWAYSOCK:-}" ]; then
        envs+=("--setenv=SWAYSOCK=$SWAYSOCK")
    fi

    if command -v systemd-run >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
        systemctl --user reset-failed snapx-quick >/dev/null 2>&1 || true
        if systemd-run --user --unit=snapx-quick --collect --quiet "${envs[@]}" -- "$APP" --background; then
            APP_UNIT=snapx-quick
            detail "app_start" "systemd-run --user unit=$APP_UNIT"
            log "started $APP --background as systemd user unit $APP_UNIT"
            return 0
        fi
        log "systemd-run failed; falling back to a plain background start"
    fi
    APP_UNIT=""
    nohup "$APP" --background >>"$STATE_DIR/app-cli.log" 2>&1 &
    APP_PID=$!
    detail "app_start" "background pid $APP_PID"
    log "started $APP --background as pid $APP_PID"
}

status_probe() {
    local out="$STATE_DIR/status.json" err="$STATE_DIR/status.err"
    "$APP" --status --json >"$out" 2>"$err"
}

status_flag_present() {
    local out="$STATE_DIR/status-probe.json" err="$STATE_DIR/status-probe.err" code=0
    "$APP" --status --json >"$out" 2>"$err" || code=$?
    if [ "$code" -ne 0 ] && grep -Eqi 'unknown argument|unexpected argument|invalid option|unrecognized option|unknown option' "$err"; then
        die "PREREQUISITE: snapx-quick --status --json is not implemented (Stage 2). CLI said: $(tr '\n' ' ' <"$err")"
    fi
    record status_flag pass
    return 0
}

status_fields() {
    python3 - "$1" <<'PY'
import json
import sys

try:
    data = json.load(open(sys.argv[1]))
except Exception as exc:  # noqa: BLE001 - malformed JSON is a reported failure
    print(f"INVALID={exc}", file=sys.stderr)
    raise SystemExit(3)


def dig(*keys):
    current = data
    for key in keys:
        if not isinstance(current, dict) or key not in current:
            return None
        current = current[key]
    return current


missing = []

visible = data.get("panel_visible")
if not isinstance(visible, bool):
    missing.append("panel_visible")
focused = data.get("panel_focused")
if not isinstance(focused, bool):
    missing.append("panel_focused")

binding = dig("shortcut", "binding")
if not isinstance(binding, str) or not binding.strip():
    alternate = data.get("shortcut_binding")
    binding = alternate if isinstance(alternate, str) else binding
if not isinstance(binding, str) or not binding.strip():
    missing.append("shortcut.binding")
else:
    binding = binding.strip()

clipboard = data.get("clipboard_capture")
clipboard_known = False
clipboard_value = False
if isinstance(clipboard, dict):
    for key in ("available", "supported"):
        if isinstance(clipboard.get(key), bool):
            clipboard_value = clipboard[key]
            clipboard_known = True
            break
elif isinstance(clipboard, bool):
    clipboard_value = clipboard
    clipboard_known = True
if not clipboard_known:
    missing.append("clipboard_capture")

tray = data.get("tray")
tray_value = "unknown"
if isinstance(tray, dict) and isinstance(tray.get("available"), bool):
    tray_value = "true" if tray["available"] else "false"
elif isinstance(tray, bool):
    tray_value = "true" if tray else "false"

if missing:
    print("MISSING=" + ",".join(missing), file=sys.stderr)
    raise SystemExit(3)


def as_bool(value):
    return "true" if value else "false"


print("panel_visible=" + as_bool(visible))
print("panel_focused=" + as_bool(focused))
print("shortcut_binding=" + binding)
print("clipboard_capture=" + as_bool(clipboard_value))
print("tray=" + tray_value)
PY
}

refresh_status() {
    status_probe || return 1
    if ! status_fields "$STATE_DIR/status.json" >"$FIELDS" 2>"$STATE_DIR/status-schema.err"; then
        return 2
    fi
    return 0
}

status_value() {
    local value
    value=$(grep -m1 "^$1=" "$FIELDS" 2>/dev/null || true)
    printf '%s' "${value#*=}"
}

wait_for_status_command() {
    local deadline code=0
    deadline=$(($(date +%s) + STATUS_TIMEOUT))
    while :; do
        code=0
        refresh_status || code=$?
        if [ "$code" -eq 0 ]; then
            record status_json pass
            log "status json: $(tr '\n' ' ' <"$FIELDS")"
            return 0
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            if [ "$code" -eq 2 ]; then
                die "snapx-quick --status --json is missing required keys after ${STATUS_TIMEOUT}s: $(tr '\n' ' ' <"$STATE_DIR/status-schema.err")"
            fi
            die "snapx-quick --status --json did not answer for ${STATUS_TIMEOUT}s: $(tr '\n' ' ' <"$STATE_DIR/status.err" 2>/dev/null || true)"
        fi
        sleep 1
    done
}

# ---------------------------------------------------------------------------
# Shortcut parsing and injection
# ---------------------------------------------------------------------------

parse_binding() {
    local raw=$1 rest token count
    raw=${raw// /}
    raw=${raw#Press}
    MODS=()
    KEY=""
    if [[ $raw == *'<'* ]]; then
        rest=$raw
        while [[ $rest == '<'* ]]; do
            rest=${rest#<}
            token=${rest%%>*}
            MODS+=("$token")
            rest=${rest#*>}
        done
        KEY=$rest
    else
        local -a parts=()
        IFS='+' read -r -a parts <<<"$raw"
        count=${#parts[@]}
        if [ "$count" -lt 2 ]; then
            fail "'$raw' has no modifier; the lane needs a real global shortcut" shortcut_binding
            return 1
        fi
        KEY=${parts[count-1]}
        MODS=("${parts[@]:0:count-1}")
    fi
    KEY=${KEY,,}
    case "$KEY" in
        space|return|enter|escape|esc|tab) ;;
        [a-z0-9]) ;;
        f[1-9]|f1[0-2]) ;;
        *) KEY=${KEY,,} ;;
    esac
    case "$KEY" in
        enter) KEY=return ;;
        esc) KEY=escape ;;
    esac
    [ -n "$KEY" ] || return 1
}

canonical_mods() {
    local modifier
    CANON_MODS=()
    for modifier in "${MODS[@]}"; do
        case "${modifier,,}" in
            shift) CANON_MODS+=(shift) ;;
            ctrl|control|primary) CANON_MODS+=(ctrl) ;;
            alt) CANON_MODS+=(alt) ;;
            super|meta|logo|mod4|win) CANON_MODS+=(logo) ;;
            *)
                fail "unsupported modifier '$modifier' in binding '$BINDING'" shortcut_binding
                return 1
                ;;
        esac
    done
    return 0
}

choose_injectors() {
    INJECTORS=()
    if [ -n "${SNAPX_INJECTOR:-}" ]; then
        INJECTORS=("$SNAPX_INJECTOR")
        return 0
    fi
    case "$DESKTOP_KIND" in
        hyprland) INJECTORS=(wtype ydotool) ;;
        *) INJECTORS=(ydotool wtype) ;;
    esac
}

wtype_key() {
    case "$KEY" in
        return) printf 'Return' ;;
        escape) printf 'Escape' ;;
        tab) printf 'Tab' ;;
        f[1-9]|f1[0-2]) printf '%s' "${KEY^^}" ;;
        *) printf '%s' "$KEY" ;;
    esac
}

send_wtype() {
    local -a args=()
    local modifier index
    for modifier in "${CANON_MODS[@]}"; do
        args+=(-M "$modifier")
    done
    args+=(-k "$(wtype_key)")
    for ((index = ${#CANON_MODS[@]} - 1; index >= 0; index--)); do
        args+=(-m "${CANON_MODS[index]}")
    done
    timeout 10 wtype "${args[@]}"
}

modifier_keycode() {
    case "$1" in
        shift) printf '42' ;;
        ctrl) printf '29' ;;
        alt) printf '56' ;;
        logo) printf '125' ;;
        *) return 1 ;;
    esac
}

key_keycode() {
    case "$KEY" in
        a) printf '30' ;; b) printf '48' ;; c) printf '46' ;; d) printf '32' ;;
        e) printf '18' ;; f) printf '33' ;; g) printf '34' ;; h) printf '35' ;;
        i) printf '23' ;; j) printf '36' ;; k) printf '37' ;; l) printf '38' ;;
        m) printf '50' ;; n) printf '49' ;; o) printf '24' ;; p) printf '25' ;;
        q) printf '16' ;; r) printf '19' ;; s) printf '31' ;; t) printf '20' ;;
        u) printf '22' ;; v) printf '47' ;; w) printf '17' ;; x) printf '45' ;;
        y) printf '21' ;; z) printf '44' ;;
        0) printf '11' ;; 1) printf '2' ;; 2) printf '3' ;; 3) printf '4' ;;
        4) printf '5' ;; 5) printf '6' ;; 6) printf '7' ;; 7) printf '8' ;;
        8) printf '9' ;; 9) printf '10' ;;
        space) printf '57' ;;
        return) printf '28' ;;
        escape) printf '1' ;;
        tab) printf '15' ;;
        f1) printf '59' ;; f2) printf '60' ;; f3) printf '61' ;; f4) printf '62' ;;
        f5) printf '63' ;; f6) printf '64' ;; f7) printf '65' ;; f8) printf '66' ;;
        f9) printf '67' ;; f10) printf '68' ;; f11) printf '87' ;; f12) printf '88' ;;
        *) return 1 ;;
    esac
}

ydotool_probe() {
    local socket=$1
    [ -S "$socket" ] || return 1
    YDOTOOL_SOCKET="$socket" timeout 3 ydotool key 0:0 >/dev/null 2>&1
}

ensure_ydotoold() {
    command -v ydotool >/dev/null 2>&1 || return 1
    if ! command -v ydotoold >/dev/null 2>&1; then
        # Ubuntu's 0.1.x package writes uinput directly and has no daemon.
        if timeout 3 ydotool key 0:0 >/dev/null 2>&1; then
            YDOTOOL_SOCKET=""
            detail "ydotool_socket" "direct uinput (no daemon)"
            return 0
        fi
        return 1
    fi

    local socket candidate
    for candidate in \
        "${YDOTOOL_SOCKET:-}" \
        "$XDG_RUNTIME_DIR/.ydotool_socket" \
        /tmp/.ydotool_socket \
        /run/ydotoold.socket \
        /run/ydotool.socket; do
        [ -n "$candidate" ] || continue
        if ydotool_probe "$candidate"; then
            export YDOTOOL_SOCKET="$candidate"
            detail "ydotool_socket" "$candidate"
            return 0
        fi
    done

    # Start a distro daemon first; Fedora/Ubuntu package units use their own socket
    # path, which the probe above picks up if it works.
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user start ydotoold.service >/dev/null 2>&1 || true
        systemctl --user start ydotool.service >/dev/null 2>&1 || true
        sudo -n systemctl start ydotoold.service >/dev/null 2>&1 || true
    fi
    for candidate in "$XDG_RUNTIME_DIR/.ydotool_socket" /tmp/.ydotool_socket /run/ydotoold.socket /run/ydotool.socket; do
        if ydotool_probe "$candidate"; then
            export YDOTOOL_SOCKET="$candidate"
            detail "ydotool_socket" "$candidate"
            return 0
        fi
    done

    socket="$XDG_RUNTIME_DIR/.ydotool_socket"
    rm -f "$socket"
    nohup ydotoold --socket-path "$socket" --socket-perm 0600 >>"$STATE_DIR/ydotoold.log" 2>&1 &
    local attempt
    for attempt in $(seq 1 50); do
        if ydotool_probe "$socket"; then
            export YDOTOOL_SOCKET="$socket"
            detail "ydotool_socket" "$socket (started by harness)"
            return 0
        fi
        sleep 0.2
    done
    log "ydotoold did not become usable; see ydotoold.log (needs /dev/uinput access)"
    return 1
}

send_ydotool() {
    ensure_ydotoold || return 1
    local keycode modifier index
    local -a sequence=()
    keycode=$(key_keycode) || {
        log "no ydotool keycode for '$KEY'"
        return 1
    }
    for modifier in "${CANON_MODS[@]}"; do
        sequence+=("$(modifier_keycode "$modifier"):1")
    done
    sequence+=("$keycode:1" "$keycode:0")
    for ((index = ${#CANON_MODS[@]} - 1; index >= 0; index--)); do
        sequence+=("$(modifier_keycode "${CANON_MODS[index]}"):0")
    done
    if [ -n "${YDOTOOL_SOCKET:-}" ]; then
        timeout 10 ydotool key "${sequence[@]}"
    else
        ( unset YDOTOOL_SOCKET; timeout 10 ydotool key "${sequence[@]}" )
    fi
}

# ---------------------------------------------------------------------------
# Assertions
# ---------------------------------------------------------------------------

poll_visible() {
    local seconds=$1 deadline
    deadline=$(($(date +%s) + seconds))
    while :; do
        if refresh_status; then
            if [ "$(status_value panel_visible)" = "true" ]; then
                return 0
            fi
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            return 1
        fi
        sleep 0.5
    done
}

open_panel() {
    local injector
    if [ "${SNAPX_EXTERNAL_INJECTOR:-0}" = "1" ]; then
        log "waiting for host-side VNC shortcut injection"
        if poll_visible "$POSITION_TIMEOUT"; then
            INJECTOR_USED=vnc
            record shortcut_injection pass "host VNC sent '$BINDING'"
            return 0
        fi
        fail "host VNC did not open the panel within ${POSITION_TIMEOUT}s" shortcut_injection_vnc
        return 1
    fi
    for injector in "${INJECTORS[@]}"; do
        if ! command -v "$injector" >/dev/null 2>&1; then
            record "injector_$injector" skip "$injector is not installed"
            continue
        fi
        log "sending '$BINDING' with $injector"
        if "send_$injector"; then
            if poll_visible "$POSITION_TIMEOUT"; then
                INJECTOR_USED=$injector
                record shortcut_injection pass "$injector opened the panel"
                return 0
            fi
            fail "$injector sent '$BINDING' but panel_visible stayed false for ${POSITION_TIMEOUT}s" "shortcut_injection_$injector"
        else
            fail "$injector could not inject '$BINDING'" "shortcut_injection_$injector"
        fi
    done
    return 1
}

assert_focused() {
    local deadline
    deadline=$(($(date +%s) + POSITION_TIMEOUT))
    while :; do
        if refresh_status && [ "$(status_value panel_focused)" = "true" ]; then
            record panel_focused pass "$INJECTOR_USED activation"
            return 0
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            break
        fi
        sleep 0.5
    done
    fail "panel is visible but panel_focused stayed false for ${POSITION_TIMEOUT}s: activation/focus never reached the compositor (Stage 2 activation token path)" panel_focused
    return 1
}

assert_capabilities() {
    local clipboard tray
    clipboard=$(status_value clipboard_capture)
    tray=$(status_value tray)
    if [ "$clipboard" = "true" ]; then
        record clipboard_capture pass "available"
    else
        record clipboard_capture cap "reported false"
        log "clipboard_capture=false (expected on GNOME: no data-control protocol)"
    fi
    detail "clipboard_capture" "$clipboard"
    detail "tray" "$tray"
    record tray_capability info "$tray"

    if [ -n "${SNAPX_EXPECTED_BINDING:-}" ] && [ "$BINDING" != "$SNAPX_EXPECTED_BINDING" ]; then
        fail "shortcut.binding is '$BINDING', expected '$SNAPX_EXPECTED_BINDING'" shortcut_binding
    else
        record shortcut_binding pass "$BINDING"
    fi
}

portal_owner() {
    if ! command -v gdbus >/dev/null 2>&1; then
        printf 'unknown'
        return
    fi
    if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.portal.Desktop 2>/dev/null | grep -q true; then
        printf 'true'
    else
        printf 'false'
    fi
}

# ---------------------------------------------------------------------------
# Smoke checks
# ---------------------------------------------------------------------------

smoke_search() {
    local code=0
    "$APP" --search "snapx validation" >>"$STATE_DIR/app-cli.log" 2>&1 || code=$?
    if [ "$code" -ne 0 ]; then
        fail "snapx-quick --search exited $code; see app-cli.log" search_command
        return 1
    fi
    record search_command pass
    if poll_visible "$POSITION_TIMEOUT"; then
        record search_panel pass
    else
        fail "search did not leave the panel visible within ${POSITION_TIMEOUT}s" search_panel
    fi
}

smoke_desktop_integration() {
    local cli="${SNAPX_CLI:-snapx}" source query target expected deadline
    if ! refresh_status; then
        fail "could not read the active integration plan" desktop_integration
        return 1
    fi
    read -r source expected < <(python3 - "$STATE_DIR/status.json" <<'PYTHON'
import json
import sys
with open(sys.argv[1]) as stream:
    providers = json.load(stream)["integrations"]
print(providers["settings"] or "none", providers["apps"])
PYTHON
    ) || {
        fail "status did not report desktop integrations" desktop_integration
        return 1
    }
    if [ "$expected" != xdg_desktop_entries ]; then
        fail "expected an XDG application catalog, found $expected" desktop_integration
        return 1
    fi
    case "$DESKTOP_KIND:$source" in
        gnome:gnome) query="Display"; target=gnome-display-panel ;;
        kde:kde) query="Screen Edges"; target=kcm_kwinscreenedges ;;
        hyprland:omarchy) query="change wallpaper"; target=appearance.background ;;
        hyprland:none) query="Display"; target="" ;;
        *)
            fail "unexpected integration $source in $DESKTOP_KIND" desktop_integration
            return 1
            ;;
    esac
    if ! SNAPX_ROOT="$STATE_DIR/native-integration" python3 - "$cli" "$source" "$query" "$target" "$STATE_DIR" <<'PYTHON'
import json
import pathlib
import subprocess
import sys

cli, source, query, target, state = sys.argv[1:]
state = pathlib.Path(state)
index = state / "native-integration" / "index"

def direct(query):
    return json.loads(subprocess.check_output([cli, "launcher", query, "--json"], timeout=15))

def serve(**request):
    payload = json.dumps({"id": 1, **request}) + "\n"
    reply = subprocess.check_output([cli, "serve", "--index", str(index)], input=payload, text=True, timeout=15)
    return json.loads(reply)

def setting(reply):
    if source == "omarchy":
        return next(row["action"] for row in reply["rows"] if row["kind"] == "omarchy" and row["action"]["id"] == target)
    return next(row["action"] for row in reply["rows"] if row["kind"] == "setting" and row["action"]["id"] == target)

apps = direct("Snapx")
assert any(row["kind"] == "app" for row in apps["rows"]), apps
launcher = direct(query)
ipc = serve(op="launcher", query=query)
(state / "desktop-integration.json").write_text(json.dumps({"source": source, "cli": launcher, "serve": ipc}, indent=2))
if source == "none":
    for result in (launcher, ipc):
        assert all(row["kind"] not in {"setting", "omarchy"} for row in result["rows"]), result
else:
    action = setting(launcher)
    assert action == setting(ipc), (launcher, ipc)
    launched = serve(op="launcher_execute", mode="engine", action=action)
    assert launched.get("ok"), launched
PYTHON
    then
        fail "$source search or activation failed; see desktop-integration.json and session-test.log" desktop_integration
        return 1
    fi
    if [ "$source" = none ]; then
        record desktop_integration pass "application catalog, no foreign settings results"
        return 0
    fi
    deadline=$(($(date +%s) + POSITION_TIMEOUT))
    while [ "$(date +%s)" -lt "$deadline" ]; do
        case "$source" in
            gnome) pgrep -u "$(id -u)" -f 'gnome-control-center.*display' >/dev/null && break ;;
            kde) pgrep -u "$(id -u)" -f '(kcmshell[56]|systemsettings[5]?).*kcm_kwinscreenedges' >/dev/null && break ;;
            omarchy) hyprctl activewindow -j | python3 -c 'import json, sys; w = json.load(sys.stdin); sys.exit(0 if "walker" in (w.get("class", "") + " " + w.get("title", "")).lower() else 1)' && break ;;
        esac
        sleep 0.3
    done
    if [ "$(date +%s)" -ge "$deadline" ]; then
        fail "$source did not show the expected settings destination" desktop_integration
        return 1
    fi
    record desktop_integration pass "$source CLI/IPC matched and opened $target"
    screenshot native-settings || true
}

smoke_settings() {
    local code=0 deadline
    "$APP" --settings >>"$STATE_DIR/app-cli.log" 2>&1 || code=$?
    if [ "$code" -ne 0 ]; then
        fail "snapx-quick --settings exited $code; see app-cli.log" settings_command
        return 1
    fi
    record settings_command pass
    deadline=$(($(date +%s) + POSITION_TIMEOUT))
    while :; do
        if refresh_status; then
            record settings_status pass "instance still answers after --settings"
            return 0
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            fail "instance stopped answering --status --json after --settings" settings_status
            return 1
        fi
        sleep 0.5
    done
}

app_gone() {
    if [ -n "$APP_UNIT" ] && systemctl --user is-active --quiet "$APP_UNIT" 2>/dev/null; then
        return 1
    fi
    if [ -n "$APP_PID" ] && kill -0 "$APP_PID" 2>/dev/null; then
        return 1
    fi
    if pgrep -u "$(id -u)" -f "snapx-quick.*--background" >/dev/null 2>&1; then
        return 1
    fi
    return 0
}

smoke_quit() {
    local code=0 deadline
    "$APP" --quit >>"$STATE_DIR/app-cli.log" 2>&1 || code=$?
    if [ "$code" -ne 0 ]; then
        fail "snapx-quick --quit exited $code; see app-cli.log" quit_command
        return 1
    fi
    record quit_command pass
    deadline=$(($(date +%s) + 20))
    while :; do
        if app_gone; then
            record quit_exited pass "background instance exited"
            return 0
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            fail "snapx-quick --background was still running 20s after --quit" quit_exited
            return 1
        fi
        sleep 0.5
    done
}

# ---------------------------------------------------------------------------

main() {
    log "harness start: user=$(id -un) uid=$(id -u) host=$(hostname)"
    resolve_session
    detect_desktop
    detect_session_type
    vcs_details
    configure_session
    wait_for_trigger
    assert_prerequisites

    status_flag_present
    if [ "${SNAPX_SKIP_START:-0}" = "1" ]; then
        record app_start pass "external instance"
    else
        start_app
    fi
    wait_for_status_command

    BINDING=$(status_value shortcut_binding)
    [ -n "$BINDING" ] || die "shortcut.binding is empty; cannot know which shortcut to send"
    detail "shortcut_binding" "$BINDING"
    parse_binding "$BINDING" || die "could not parse shortcut '$BINDING'"
    canonical_mods || die "unsupported modifiers in '$BINDING'"
    choose_injectors
    log "binding '$BINDING' -> modifiers [${CANON_MODS[*]}] key '$KEY'"

    PORTAL_BUS=$(portal_owner)
    detail "portal_bus" "$PORTAL_BUS"
    record portal_bus info "$PORTAL_BUS"

    open_panel || die "none of the injectors could open the panel: ${INJECTORS[*]}"
    assert_focused || true
    assert_capabilities

    screenshot panel-open || true
    SCREENSHOT_TAKEN=1

    smoke_search || true
    smoke_desktop_integration || true
    smoke_settings || true
    smoke_quit || true

    log "harness done"
}

main "$@"
finalize "$?"
