#!/usr/bin/env bash
# Host orchestrator for the real-session lane.
#
# Per VM: restore the snapx-ready snapshot, install the pushed package, push the
# guest harness and a trigger file, wait for result.json, then pull the result,
# logs and screenshots into target/validate/vm/<vm>/.
#
# Every selected VM is stopped when its turn ends, pass or fail, and an
# interrupt or fatal error stops the VM in flight: a finished run never leaves
# RAM resident. Use --keep (always) or --keep-on-fail (failures only) to inspect
# a guest, and scripts/validate/vm/teardown-vms.sh to sweep leftovers.
#
# Usage:
#   scripts/validate/vm/run-session.sh --all --package /path/to/snapx.rpm
#   scripts/validate/vm/run-session.sh snapx-fedora-gnome --package /path/to/snapx.rpm
#   scripts/validate/vm/run-session.sh snapx-ubuntu-gnome --skip-install --keep
#   scripts/validate/vm/run-session.sh --all --skip-install --keep-on-fail
#
# Exit status: 0 only when every selected VM wrote a result.json with ok=true.
set -Eeuo pipefail

LOG_TAG=run-session
# shellcheck source=lib.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

ROOT=$(repo_root)
HARNESS="$ROOT/scripts/validate/vm/guest/session-test.sh"
OUT_ROOT="$ROOT/target/validate/vm"
RESULT_TIMEOUT="${SNAPX_VM_RESULT_TIMEOUT:-900}"

PACKAGE=""
SKIP_INSTALL=0
NO_RESTORE=0
KEEP=0
KEEP_ON_FAIL=0
ALLOW_CLOUD_INIT_ERRORS=0
declare -a TARGETS=()

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --all)
            TARGETS+=("${SNAPX_VM_REQUIRED[@]}")
            ;;
        --with-arch)
            TARGETS+=("${SNAPX_VM_OPTIONAL[@]}")
            ;;
        --only)
            shift
            [ "$#" -gt 0 ] || die "--only needs a VM name"
            TARGETS+=("$1")
            ;;
        --package)
            shift
            [ "$#" -gt 0 ] || die "--package needs a path"
            PACKAGE=$1
            ;;
        --skip-install) SKIP_INSTALL=1 ;;
        --no-restore) NO_RESTORE=1 ;;
        --keep) KEEP=1 ;;
        --keep-on-fail) KEEP_ON_FAIL=1 ;;
        --allow-cloud-init-errors) ALLOW_CLOUD_INIT_ERRORS=1 ;;
        --timeout)
            shift
            [ "$#" -gt 0 ] || die "--timeout needs seconds"
            RESULT_TIMEOUT=$1
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            die "Unknown argument: $1 (use --help)"
            ;;
        *)
            TARGETS+=("$1")
            ;;
    esac
    shift
done

require_incus
require_jq

[ -f "$HARNESS" ] || die "Missing harness: ${HARNESS#"$ROOT"/}"

if [ -n "$PACKAGE" ] && [ ! -f "$PACKAGE" ]; then
    die "Package not found: $PACKAGE"
fi
if [ "$SKIP_INSTALL" -eq 0 ] && [ "$NO_RESTORE" -eq 0 ] && [ -z "$PACKAGE" ]; then
    die "Provide --package <rpm|deb|pkg.tar.zst>, or pass --skip-install when the snapshot already contains it."
fi

if [ "${#TARGETS[@]}" -eq 0 ]; then
    die "No VM selected. Pass a VM name, --all or --only <vm>."
fi

# ---------- per-VM helpers -------------------------------------------------

guest_ids() {
    local vm=$1
    incus exec "$vm" -- sh -c 'id -u test; id -g test' 2>/dev/null | tr -d '\r'
}

ensure_state_dir() {
    local vm=$1
    incus exec "$vm" -- sh -c "
        mkdir -p '$SNAPX_VM_STATE_DIR/pkg' '$SNAPX_VM_STATE_DIR/screenshots'
        chmod 0777 '$SNAPX_VM_STATE_DIR' '$SNAPX_VM_STATE_DIR/screenshots'
    "
}

push_trigger() {
    local vm=$1 uid=$2 gid=$3 trigger_file=$4
    incus file push --create-dirs --uid "$uid" --gid "$gid" --mode 0644 "$trigger_file" "$vm$SNAPX_VM_STATE_DIR/trigger"
}

guest_has_harness() {
    local vm=$1
    incus exec "$vm" -- test -x "$SNAPX_VM_STATE_DIR/session-test.sh" >/dev/null 2>&1
}

guest_result_ready() {
    local vm=$1
    incus exec "$vm" -- test -s "$SNAPX_VM_STATE_DIR/result.json" >/dev/null 2>&1
}

guest_harness_running() {
    local vm=$1
    incus exec "$vm" -- sh -c "pgrep -u test -f '$SNAPX_VM_STATE_DIR/session-test.sh' >/dev/null" >/dev/null 2>&1
}

guest_user_shell() {
    local vm=$1 command=$2
    incus exec "$vm" -- su - test -c "XDG_RUNTIME_DIR=/run/user/\$(id -u) $command"
}

guest_watcher_failed() {
    local vm=$1
    guest_user_shell "$vm" 'systemctl --user is-failed snapx-session-watch.service' 2>/dev/null |
        grep -q '^failed$'
}

wait_for_result() {
    local vm=$1 deadline
    deadline=$(($(date +%s) + RESULT_TIMEOUT))
    while [ "$(date +%s)" -lt "$deadline" ]; do
        if guest_result_ready "$vm"; then
            if ! guest_harness_running "$vm"; then
                printf 'complete\n'
                return 0
            fi
        fi
        if ! guest_harness_running "$vm" && guest_watcher_failed "$vm"; then
            printf 'harness-failed\n'
            return 1
        fi
        sleep 5
    done
    printf 'timeout\n'
    return 1
}

pull_artifacts() {
    local vm=$1 out=$2 file
    mkdir -p "$out"
    for file in result.json session-test.log app-journal.log app-cli.log status.json status.err ydotoold.log desktop-integration.json; do
        incus file pull "$vm$SNAPX_VM_STATE_DIR/$file" "$out/$file" >/dev/null 2>&1 || true
    done
    if incus exec "$vm" -- test -d "$SNAPX_VM_STATE_DIR/screenshots" >/dev/null 2>&1; then
        incus file pull -r "$vm$SNAPX_VM_STATE_DIR/screenshots/" "$out/" >/dev/null 2>&1 || true
    fi

    incus info "$vm" >"$out/incus-info.txt" 2>&1 || true
    incus config show "$vm" >"$out/incus-config.yaml" 2>&1 || true
    incus exec "$vm" -- journalctl -b --no-pager -n 500 >"$out/journal-system.log" 2>&1 || true
    guest_user_shell "$vm" 'journalctl --user --no-pager -n 500' >"$out/journal-user.log" 2>&1 || true
    guest_user_shell "$vm" 'systemctl --user status snapx-session-watch snapx-quick --no-pager -l --all' \
        >>"$out/journal-user.log" 2>&1 || true
    incus exec "$vm" -- sh -c 'loginctl list-sessions --no-legend; loginctl show-user test' \
        >"$out/session.txt" 2>&1 || true
}

result_ok() {
    local out=$1
    if [ ! -s "$out/result.json" ]; then
        printf 'false\n'
        return
    fi
    jq -r 'if .ok == true then "true" else "false" end' "$out/result.json" 2>/dev/null || printf 'false\n'
}

result_failures() {
    local out=$1
    [ -s "$out/result.json" ] || return 0
    jq -r '(.failures // [])[]' "$out/result.json" 2>/dev/null || true
}

# The VM in flight, stopped by the EXIT trap unless the run opted to keep it.
# Without this, a die/interrupt mid-run leaves a full 8 GiB guest resident.
CURRENT_VM=""
CURRENT_KEEP=0

stop_current_vm() {
    local vm=$CURRENT_VM
    [ -n "$vm" ] || return 0
    CURRENT_VM=""
    if [ "$CURRENT_KEEP" -eq 1 ]; then
        warn "$vm: left running (keep requested)"
        return 0
    fi
    if vm_running "$vm"; then
        vm_stop "$vm"
        log "$vm: stopped"
    fi
}
trap stop_current_vm EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

declare -a SUMMARY=()
FAILED=0

for vm in "${TARGETS[@]}"; do
    if ! vm_exists "$vm"; then
        die "$vm does not exist. Run scripts/validate/vm/create-vms.sh."
    fi

    out="$OUT_ROOT/$vm"
    mkdir -p "$out"
    log "===== $vm ====="
    CURRENT_VM="$vm"

    if [ "$NO_RESTORE" -eq 1 ]; then
        log "$vm: --no-restore; using the current VM state"
        if ! vm_running "$vm"; then
            vm_start "$vm"
        fi
    else
        snapshot_exists "$vm" "$SNAPX_VM_READY_SNAPSHOT" ||
            die "$vm has no $SNAPX_VM_READY_SNAPSHOT snapshot. Run scripts/validate/vm/snapshot-vms.sh first."
        log "$vm: restoring $SNAPX_VM_READY_SNAPSHOT"
        vm_stop "$vm"
        incus snapshot restore "$vm" "$SNAPX_VM_READY_SNAPSHOT" >/dev/null
        vm_start "$vm"
    fi

    if ! vm_wait_cloud_init "$vm"; then
        if [ "$ALLOW_CLOUD_INIT_ERRORS" -eq 1 ]; then
            warn "$vm: cloud-init errored (allowed)"
        else
            die "$vm: cloud-init errored after restore. Inspect: incus exec $vm -- cloud-init status --long"
        fi
    fi

    desktop=$(incus config get "$vm" user.snapx.validation.desktop 2>/dev/null || true)
    if ! vm_wait_user_session "$vm" test; then
        pull_artifacts "$vm" "$out"
        die "$vm: the test user's session bus never appeared (no autologin?)."
    fi
    if ! vm_wait_desktop "$vm" "${desktop:-unknown}"; then
        warn "$vm: compositor not seen yet; continuing, the harness waits for its trigger"
    fi

    ensure_state_dir "$vm"

    if [ "$SKIP_INSTALL" -eq 0 ]; then
        guest_pkg=$(vm_push_package "$vm" "$PACKAGE")
        log "$vm: installing ${PACKAGE##*/}"
        if ! vm_install_package "$vm" "$guest_pkg"; then
            pull_artifacts "$vm" "$out"
            die "$vm: package installation failed"
        fi
    else
        log "$vm: --skip-install"
    fi

    log "$vm: pushing the session harness"
    vm_push_file "$vm" "$HARNESS" "$SNAPX_VM_STATE_DIR/session-test.sh" 0755 >/dev/null

    {
        read -r uid || true
        read -r gid || true
    } < <(guest_ids "$vm")
    [ -n "${uid:-}" ] && [ -n "${gid:-}" ] || die "$vm: cannot resolve the test user's uid/gid"

    trigger_file=$(mktemp)
    {
        printf 'vm=%s\n' "$vm"
        printf 'created=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        printf 'package=%s\n' "${PACKAGE:-none}"
        printf 'NOTE=the harness only needs this file to exist; content is diagnostic\n'
    } >"$trigger_file"

    incus exec "$vm" -- rm -f "$SNAPX_VM_STATE_DIR/result.json" "$SNAPX_VM_STATE_DIR/trigger" >/dev/null 2>&1 || true
    log "$vm: pushing the trigger"
    push_trigger "$vm" "$uid" "$gid" "$trigger_file"
    rm -f "$trigger_file"

    if ! guest_has_harness "$vm"; then
        warn "$vm: harness not visible in the guest; the watcher will not run"
    fi

    log "$vm: waiting up to ${RESULT_TIMEOUT}s for result.json"
    if wait_reason=$(wait_for_result "$vm"); then
        log "$vm: harness finished ($wait_reason)"
    else
        warn "$vm: no result.json ($wait_reason); collecting diagnostics"
        FAILED=1
    fi

    pull_artifacts "$vm" "$out"

    ok=$(result_ok "$out")
    if [ "$ok" != "true" ]; then
        FAILED=1
        log "$vm: RESULT=FAIL"
        result_failures "$out" | while IFS= read -r line; do
            printf '    - %s\n' "$line"
        done
        if [ -s "$out/result.json" ]; then
            jq -r '.checks | to_entries[] | select(.value.status != "pass") | "    check \(.key): \(.value.status // "?") \(.value.detail // "")"' \
                "$out/result.json" 2>/dev/null || true
        else
            printf '    result.json missing; see %s/journal-user.log\n' "${out#"$ROOT"/}"
        fi
    else
        log "$vm: RESULT=PASS"
    fi

    screenshots=$(find "$out/screenshots" -name '*.png' -type f 2>/dev/null | wc -l || true)
    SUMMARY+=("$(printf '%-24s %-6s screenshots=%s dir=%s' "$vm" "$([ "$ok" = true ] && echo PASS || echo FAIL)" "${screenshots:-0}" "${out#"$ROOT"/}")")

    if [ "$KEEP" -eq 1 ]; then
        CURRENT_KEEP=1
        log "$vm: leaving the VM running (--keep)"
    elif [ "$ok" != "true" ] && [ "$KEEP_ON_FAIL" -eq 1 ]; then
        CURRENT_KEEP=1
        log "$vm: left running for inspection (--keep-on-fail); stop it with 'incus stop $vm'"
    else
        vm_stop "$vm"
        log "$vm: stopped; the next run restores $SNAPX_VM_READY_SNAPSHOT"
    fi
    CURRENT_VM=""
    CURRENT_KEEP=0
done

printf '\n================ summary ================\n'
for row in "${SUMMARY[@]}"; do
    printf '%s\n' "$row"
done
printf '=========================================\n'

if [ "$FAILED" -ne 0 ]; then
    die "One or more VMs failed. Artifacts are under target/validate/vm/."
fi

log "All selected VMs passed"
