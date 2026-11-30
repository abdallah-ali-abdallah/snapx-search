#!/usr/bin/env bash
# Freeze the validation baseline: install the package into each VM, verify the
# desktop/test tooling, clean run state and take the snapx-ready snapshot.
#
# A VM snapshot needs the VM stopped (VM checkpoints are not available), so this
# script stops the instance, snapshots and starts it again. Restore with:
#   incus stop <vm> && incus snapshot restore <vm> snapx-ready && incus start <vm>
#
# Usage:
#   scripts/validate/vm/snapshot-vms.sh --package /path/to/snapx.rpm
#   scripts/validate/vm/snapshot-vms.sh --only snapx-ubuntu-gnome --package /path/to/snapx.deb
#   scripts/validate/vm/snapshot-vms.sh --all --skip-install --allow-missing-app
set -Eeuo pipefail

LOG_TAG=snapshot-vms
# shellcheck source=lib.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

ROOT=$(repo_root)
HARNESS="$ROOT/scripts/validate/vm/guest/session-test.sh"
OUT_DIR="$ROOT/target/validate/vm"

PACKAGE=""
WITH_ARCH=0
SKIP_INSTALL=0
ALLOW_MISSING_APP=0
ALLOW_CLOUD_INIT_ERRORS=0
declare -a ONLY=()

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --package)
            shift
            [ "$#" -gt 0 ] || die "--package needs a path"
            PACKAGE=$1
            ;;
        --skip-install) SKIP_INSTALL=1 ;;
        --allow-missing-app) ALLOW_MISSING_APP=1 ;;
        --allow-cloud-init-errors) ALLOW_CLOUD_INIT_ERRORS=1 ;;
        --only)
            shift
            [ "$#" -gt 0 ] || die "--only needs a VM name"
            ONLY+=("$1")
            ;;
        --all)
            ONLY=("${SNAPX_VM_REQUIRED[@]}")
            ;;
        --with-arch)
            WITH_ARCH=1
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

require_incus
[ -f "$HARNESS" ] || die "Missing harness: ${HARNESS#"$ROOT"/}"

if [ -n "$PACKAGE" ] && [ ! -f "$PACKAGE" ]; then
    die "Package not found: $PACKAGE"
fi
if [ "$SKIP_INSTALL" -eq 0 ] && [ -z "$PACKAGE" ]; then
    die "Provide --package <rpm|deb|pkg.tar.zst> (Stage 6 artifact) or pass --skip-install deliberately."
fi

if [ "${#ONLY[@]}" -eq 0 ]; then
    ONLY=("${SNAPX_VM_REQUIRED[@]}")
    if [ "$WITH_ARCH" -eq 1 ]; then
        ONLY+=("${SNAPX_VM_OPTIONAL[@]}")
    fi
fi

push_harness() {
    local vm=$1
    vm_push_file "$vm" "$HARNESS" "$SNAPX_VM_STATE_DIR/session-test.sh" 0755 >/dev/null
}

clean_state() {
    local vm=$1
    incus exec "$vm" -- sh -c "
        rm -f '$SNAPX_VM_STATE_DIR/trigger' \
              '$SNAPX_VM_STATE_DIR/result.json' \
              '$SNAPX_VM_STATE_DIR/session-test.log' \
              '$SNAPX_VM_STATE_DIR/app-journal.log' \
              '$SNAPX_VM_STATE_DIR/app-cli.log' \
              '$SNAPX_VM_STATE_DIR/status.json' \
              '$SNAPX_VM_STATE_DIR/status.err' \
              '$SNAPX_VM_STATE_DIR/ydotoold.log'
        rm -rf '$SNAPX_VM_STATE_DIR/screenshots'
        mkdir -p '$SNAPX_VM_STATE_DIR/screenshots'
        chmod 0777 '$SNAPX_VM_STATE_DIR' '$SNAPX_VM_STATE_DIR/screenshots'
    "
}

MISSING_TOOLS=0

check_guest() {
    local vm=$1 name desktop ok=1
    name=$(incus config get "$vm" user.snapx.validation.matrix 2>/dev/null || true)
    desktop=$(incus config get "$vm" user.snapx.validation.desktop 2>/dev/null || true)
    printf 'guest checks for %s (image alias %s)\n' "$vm" "${name:-unknown}"

    if ! vm_wait_agent "$vm"; then
        die "$vm: Incus agent is not answering"
    fi
    if ! vm_wait_cloud_init "$vm"; then
        if [ "$ALLOW_CLOUD_INIT_ERRORS" -eq 1 ]; then
            warn "$vm: cloud-init reported an error (allowed by flag)"
        else
            die "$vm: cloud-init reported an error. Inspect: incus exec $vm -- cloud-init status --long"
        fi
    fi
    printf '  cloud-init : ok\n'

    if ! vm_wait_user_session "$vm" test; then
        printf '  session bus: missing\n'
        ok=0
    else
        printf '  session bus: ok\n'
    fi

    if vm_wait_desktop "$vm" "${desktop:-unknown}"; then
        printf '  desktop    : %s running\n' "${desktop:-unknown}"
    else
        printf '  desktop    : NOT running (%s)\n' "${desktop:-unknown}"
        ok=0
    fi

    if incus exec "$vm" -- test -x /usr/bin/snapx-quick >/dev/null 2>&1 ||
        incus exec "$vm" -- sh -c 'command -v snapx-quick >/dev/null' >/dev/null 2>&1; then
        printf '  snapx-quick: installed\n'
    else
        printf '  snapx-quick: MISSING\n'
        if [ "$ALLOW_MISSING_APP" -eq 0 ]; then
            die "$vm: snapx-quick is not installed; pass --package or --allow-missing-app"
        fi
        ok=0
    fi

    for tool in wtype ydotool grim wl-copy jq python3; do
        if incus exec "$vm" -- sh -c "command -v $tool >/dev/null" >/dev/null 2>&1; then
            printf '  %-11s: ok\n' "$tool"
        else
            printf '  %-11s: MISSING (cloud-init tool list; see README TODO)\n' "$tool"
            MISSING_TOOLS=$((MISSING_TOOLS + 1))
        fi
    done

    if incus exec "$vm" -- sh -c 'test -S /dev/uinput || test -e /dev/uinput' >/dev/null 2>&1; then
        printf '  /dev/uinput: present\n'
    else
        printf '  /dev/uinput: MISSING (ydotool injection will fail)\n'
        MISSING_TOOLS=$((MISSING_TOOLS + 1))
    fi

    printf '  session type: %s\n' \
        "$(incus exec "$vm" -- sh -c 'loginctl show-user test -p State --value' 2>/dev/null | tr -d '\r' || echo unknown)"
    printf '  image pin  : %s\n' \
        "$(incus config get "$vm" user.snapx.validation.image.fingerprint 2>/dev/null || echo unknown)"

    [ "$ok" -eq 1 ]
}

for vm in "${ONLY[@]}"; do
    if ! vm_exists "$vm"; then
        die "$vm does not exist. Run scripts/validate/vm/create-vms.sh first."
    fi

    log "Preparing $vm"
    mkdir -p "$OUT_DIR/$vm"

    if [ "$SKIP_INSTALL" -eq 0 ]; then
        guest_pkg=$(vm_push_package "$vm" "$PACKAGE")
        log "$vm: installing ${PACKAGE##*/}"
        vm_install_package "$vm" "$guest_pkg"
    else
        log "$vm: --skip-install; assuming the package is already installed"
    fi

    log "$vm: pushing the session harness"
    push_harness "$vm"
    log "$vm: cleaning run state"
    clean_state "$vm"

    if ! check_guest "$vm"; then
        warn "$vm: guest checks reported problems; inspect before trusting the snapshot"
    fi

    driver=$(vm_storage_driver)
    if [ "$driver" = "dir" ]; then
        log "$vm: pool driver is dir; snapshots work but each restore copies the disk (slow)"
    fi

    log "$vm: stopping for the snapshot (VM snapshots require a stopped instance)"
    vm_stop "$vm"

    if snapshot_exists "$vm" "$SNAPX_VM_READY_SNAPSHOT"; then
        log "$vm: replacing existing $SNAPX_VM_READY_SNAPSHOT"
        if ! incus snapshot create "$vm" "$SNAPX_VM_READY_SNAPSHOT" --reuse; then
            die "$vm: snapshot failed. If the pool driver is 'dir'/'btrfs', see README storage note."
        fi
    else
        if ! incus snapshot create "$vm" "$SNAPX_VM_READY_SNAPSHOT"; then
            die "$vm: snapshot failed. If the pool driver is 'dir'/'btrfs', see README storage note."
        fi
    fi

    log "$vm: starting from the new baseline"
    incus start "$vm"

    {
        printf 'vm: %s\n' "$vm"
        printf 'snapshot: %s\n' "$SNAPX_VM_READY_SNAPSHOT"
        printf 'created_utc: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        printf 'package: %s\n' "${PACKAGE:-none}"
        printf 'image_fingerprint: %s\n' "$(incus config get "$vm" user.snapx.validation.image.fingerprint 2>/dev/null || echo unknown)"
        printf 'storage_driver: %s\n' "$driver"
        printf 'restore: incus stop %s && incus snapshot restore %s %s && incus start %s\n' "$vm" "$vm" "$SNAPX_VM_READY_SNAPSHOT" "$vm"
    } >"$OUT_DIR/$vm/snapshot.txt"

    log "$vm: snapx-ready marked; report at target/validate/vm/$vm/snapshot.txt"
done

if [ "$MISSING_TOOLS" -gt 0 ]; then
    warn "$MISSING_TOOLS guest tool(s) missing across the run; fix cloud-init package names before trusting results"
fi

cat <<'NEXT'

Restore the baseline before every validation run:
  incus stop <vm> && incus snapshot restore <vm> snapx-ready && incus start <vm>

Then, from the repo:
  scripts/validate/vm/run-session.sh --all --package /path/to/snapx-<ver>.rpm
NEXT
