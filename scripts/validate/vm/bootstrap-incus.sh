#!/usr/bin/env bash
# Arch host bootstrap for the Snapx Incus VM lane.
#
# Installs incus, qemu-system-x86 and edk2-ovmf, enables the daemon and runs the
# non-interactive initialisation once. Idempotent: safe to re-run.
#
# This script NEVER asks for or embeds a password. It must be started with sudo:
#   sudo scripts/validate/vm/bootstrap-incus.sh
set -Eeuo pipefail

LOG_TAG=bootstrap
# shellcheck source=lib.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

SNAPX_INCUS_PACKAGES=(incus qemu-system-x86 edk2-ovmf jq)

log "Checking privileges and host"
if [ "$(id -u)" -ne 0 ]; then
    die "This script must run as root because pacman and systemctl need it. Use: sudo $0"
fi

if [ ! -f /etc/arch-release ]; then
    warn "This bootstrap targets Arch Linux; /etc/arch-release is missing."
fi

if [ ! -e /dev/kvm ]; then
    warn "/dev/kvm is missing. Incus VMs need hardware virtualisation; the lane will not run."
    warn "Enable VT-x/AMD-V in firmware and load the kvm module on the host."
fi

if [ -n "${SUDO_USER:-}" ]; then
    log "Installing packages for user ${SUDO_USER}"
else
    warn "SUDO_USER is empty; skipping the incus-admin group membership step."
fi

log "Installing packages: ${SNAPX_INCUS_PACKAGES[*]}"
missing=()
for package in "${SNAPX_INCUS_PACKAGES[@]}"; do
    if ! pacman -Q "$package" >/dev/null 2>&1; then
        missing+=("$package")
    fi
done

if [ "${#missing[@]}" -gt 0 ]; then
    pacman -S --needed --noconfirm "${missing[@]}"
else
    log "All packages already installed"
fi

log "Enabling the Incus daemon"
systemctl enable --now incus

# The daemon must answer before initialisation or storage checks make sense.
for attempt in $(seq 1 30); do
    if incus info >/dev/null 2>&1; then
        break
    fi
    if [ "$attempt" -eq 30 ]; then
        die "Incus daemon did not answer. Inspect: systemctl status incus; journalctl -u incus -n 100"
    fi
    sleep 1
done

if [ -n "${SUDO_USER:-}" ]; then
    join_group=""
    if getent group incus-admin >/dev/null 2>&1; then
        join_group=incus-admin
    elif getent group incus >/dev/null 2>&1; then
        join_group=incus
    fi
    if [ -n "$join_group" ]; then
        if id -nG "$SUDO_USER" | tr ' ' '\n' | grep -Fxq "$join_group"; then
            log "$SUDO_USER is already in the $join_group group"
        else
            usermod -aG "$join_group" "$SUDO_USER"
            log "Added $SUDO_USER to $join_group (log out and back in to pick it up)"
        fi
    else
        warn "Neither incus-admin nor incus group exists; check the installed incus package."
    fi
fi

log "Checking Incus initialisation"
if [ -z "$(incus storage list --format csv 2>/dev/null || true)" ]; then
    log "Running non-interactive initialisation (incus admin init --minimal)"
    if [ -n "${SNAPX_INCUS_STORAGE_BACKEND:-}" ]; then
        incus admin init --minimal --storage-backend "$SNAPX_INCUS_STORAGE_BACKEND"
    else
        incus admin init --minimal
    fi
else
    log "Incus already initialised; leaving the existing pools untouched"
fi

log "Storage pools:"
incus storage list || true

# Keep VM root disks off the btrfs pool Incus may create by default. The dir
# driver is slower on snapshots but behaves predictably with qcow2 VM disks.
if ! incus storage show "$SNAPX_VM_POOL" >/dev/null 2>&1; then
    log "Creating VM storage pool '$SNAPX_VM_POOL' (dir)"
    incus storage create "$SNAPX_VM_POOL" dir
fi

driver=$(vm_storage_driver "$SNAPX_VM_POOL" || true)
if [ -z "$driver" ]; then
    die "No usable pool named '$SNAPX_VM_POOL'. Set SNAPX_VM_POOL to the pool Incus created."
fi
log "Default pool '$SNAPX_VM_POOL' uses driver '$driver'"
if [ "$driver" = "btrfs" ]; then
    # Upstream guidance: never put VM root disks on btrfs unless size.state is
    # doubled; the dir driver is slow but behaves predictably for VM snapshots.
    warn "btrfs pools are discouraged for VMs by the Incus docs (see 'never use VMs with Btrfs storage pools')."
    warn "Prefer a dir, lvm or zfs pool for $SNAPX_VM_POOL; the scripts will surface snapshot failures."
fi

log "Host readiness summary"
printf '  kernel      : %s\n' "$(uname -r)"
printf '  /dev/kvm    : %s\n' "$([ -e /dev/kvm ] && echo present || echo MISSING)"
printf '  incus       : %s\n' "$(incus version 2>/dev/null | head -1)"
printf '  pool        : %s (%s)\n' "$SNAPX_VM_POOL" "$driver"
printf '  free space  : %s\n' "$(df -h /var/lib/incus 2>/dev/null | awk 'NR==2 {print $4}' || echo unknown)"

cat <<'NEXT'

Next steps
  1. If the script added you to a group, log out and back in (or run: newgrp incus-admin).
  2. Verify access without sudo:            incus info
  3. Create the VMs (first boot installs desktops, 10-30 min each):
       scripts/validate/vm/create-vms.sh --with-arch
  4. Build/obtain the Stage 6 package, install it into each VM and snapshot:
       scripts/validate/vm/snapshot-vms.sh --package /path/to/snapx-<ver>.rpm
  5. Run the real-session lane:
       scripts/validate/vm/run-session.sh --all --package /path/to/snapx-<ver>.rpm
  6. Hyprland host lane (no VM): scripts/validate/vm/README.md, "Host lane".

If firmware blocks KVM (common in some VMs/containers), that is a recorded blocker,
not a pass: the lane must not be skipped silently.
NEXT
