#!/usr/bin/env bash
# Tear down the Snapx validation lane: stop the Incus VMs, sweep any QEMU
# process an ad-hoc run left behind, and optionally delete the instances and
# their host scratch files.
#
# Stopped VMs consume no RAM. Deleted VMs must be recreated (10-30 min each) and
# re-snapshotted, so --delete is explicit.
#
# Usage:
#   scripts/validate/vm/teardown-vms.sh                  # stop every Snapx VM
#   scripts/validate/vm/teardown-vms.sh --delete         # stop, then delete them
#   scripts/validate/vm/teardown-vms.sh --purge          # ... plus host scratch
#   scripts/validate/vm/teardown-vms.sh --only snapx-ubuntu-gnome
#   scripts/validate/vm/teardown-vms.sh --with-arch --delete
#   scripts/validate/vm/teardown-vms.sh --dry-run
set -Eeuo pipefail

LOG_TAG=teardown-vms
# shellcheck source=lib.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

ROOT=$(repo_root)
OUT_DIR="$ROOT/target/validate/vm"

DELETE=0
PURGE=0
DRY_RUN=0
WITH_ARCH=0
declare -a ONLY=()

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --all) ONLY=() ;;
        --delete) DELETE=1 ;;
        --purge) PURGE=1 ;;
        --dry-run) DRY_RUN=1 ;;
        --with-arch) WITH_ARCH=1 ;;
        --only)
            shift
            [ "$#" -gt 0 ] || die "--only needs a VM name"
            ONLY+=("$1")
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "Unknown argument: $1 (use --help)"
            ;;
    esac
    shift
done

run() {
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '  would run: %s\n' "$*"
    else
        "$@"
    fi
}

# ---------- ad-hoc QEMU sweep ---------------------------------------------
# The Incus lane runs qemu as the `incus` user; anything named snapx-* owned by
# the invoking user is a leftover manual/scripted qemu launch. Only touch those,
# and only ones whose -name starts with snapx.
sweep_orphan_qemu() {
    local uid pids pid attempt alive
    uid=$(id -u)
    pids=$(pgrep -u "$uid" -f 'qemu-system.*-name snapx-' 2>/dev/null || true)
    if [ -z "$pids" ]; then
        log "no orphan qemu process for uid $uid"
    else
        log "stopping orphan qemu: $(printf '%s' "$pids" | tr '\n' ' ')"
        if [ "$DRY_RUN" -eq 0 ]; then
            # shellcheck disable=SC2086
            kill -TERM $pids 2>/dev/null || true
            attempt=0
            while [ "$attempt" -lt 20 ]; do
                alive=""
                for pid in $pids; do
                    kill -0 "$pid" 2>/dev/null && alive="$alive $pid"
                done
                [ -z "$alive" ] && break
                attempt=$((attempt + 1))
                sleep 1
            done
            for pid in $pids; do
                if kill -0 "$pid" 2>/dev/null; then
                    warn "qemu $pid ignored SIGTERM; sending SIGKILL"
                    kill -KILL "$pid" 2>/dev/null || true
                fi
            done
        fi
    fi

    local pidfile
    for pidfile in /var/tmp/snapx-*-qemu*.pid /var/tmp/snapx-fedora-qemu.pid; do
        [ -f "$pidfile" ] || continue
        pid=$(cat "$pidfile" 2>/dev/null || true)
        if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
            continue
        fi
        log "removing stale pidfile ${pidfile}"
        run rm -f "$pidfile"
    done
}

# ---------- Incus instances ------------------------------------------------
# Enumerate by prefix so instances created by hand (for example a one-off
# `snapx-ubuntu-manual`) are cleaned up too, not only the matrix names.
target_vms() {
    if [ "${#ONLY[@]}" -gt 0 ]; then
        printf '%s\n' "${ONLY[@]}"
        return
    fi
    local -a known=("${SNAPX_VM_REQUIRED[@]}")
    if [ "$WITH_ARCH" -eq 1 ]; then
        known+=("${SNAPX_VM_OPTIONAL[@]}")
    fi
    {
        printf '%s\n' "${known[@]}"
        incus list --format csv -c n 2>/dev/null | grep -E '^snapx-' || true
    } | awk 'NF && !seen[$0]++'
}

require_incus
if ! incus_ok; then
    warn "cannot talk to the Incus daemon; only sweeping orphan qemu processes"
    sweep_orphan_qemu
    exit 0
fi

mapfile -t VMS < <(target_vms)
if [ "${#VMS[@]}" -eq 0 ]; then
    log "no Snapx VM instances found"
else
    log "teardown targets: ${VMS[*]}"
    for vm in "${VMS[@]}"; do
        if ! vm_exists "$vm"; then
            warn "$vm: not defined, skipping"
            continue
        fi
        if vm_running "$vm"; then
            log "$vm: stopping"
            if [ "$DRY_RUN" -eq 1 ]; then
                printf '  would run: incus stop %s --timeout 120\n' "$vm"
            else
                vm_stop "$vm"
            fi
        else
            log "$vm: already stopped"
        fi
        if [ "$DELETE" -eq 1 ]; then
            log "$vm: deleting"
            run incus delete --force "$vm"
        fi
    done
fi

sweep_orphan_qemu

if [ "$PURGE" -eq 1 ]; then
    log "purging host scratch"
    run rm -rf \
        /var/tmp/snapx-*-vars.fd \
        /var/tmp/snapx-*-seed.iso \
        /var/tmp/snapx-*-seed-meta-data \
        /var/tmp/snapx-*-seed-user-data \
        /var/tmp/snapx-*-serial.log \
        /var/tmp/snapx-out-fedora \
        /var/tmp/snapx-out-ubuntu \
        /var/tmp/snapx-seed \
        /var/tmp/snapx-seed.iso \
        /var/tmp/snapx-*-meta.tar.gz \
        /var/tmp/snapx-ubuntu-export.tar.gz \
        /var/tmp/ubuntu-export
    run rm -f /var/tmp/snapx-*.qcow2
    run rm -rf "$OUT_DIR"
fi

if [ "$DRY_RUN" -eq 1 ]; then
    log "dry run complete; nothing changed"
else
    log "done: ${#VMS[@]} instance(s) handled, delete=$DELETE purge=$PURGE"
fi
