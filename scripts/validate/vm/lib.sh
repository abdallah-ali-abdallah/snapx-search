# shellcheck shell=bash
# Shared helpers for the Snapx Incus VM validation lane (Stage 0 assets, Stage 7 runner).
#
# Sourced by the scripts in this directory. It never runs sudo, never installs
# packages and never touches product code. All paths are relative to the repo.

set -o pipefail

SNAPX_VM_STATE_DIR="${SNAPX_VM_STATE_DIR:-/var/lib/snapx-test}"
SNAPX_VM_READY_SNAPSHOT="${SNAPX_VM_READY_SNAPSHOT:-snapx-ready}"
SNAPX_VM_VCPUS="${SNAPX_VM_VCPUS:-4}"
SNAPX_VM_MEMORY="${SNAPX_VM_MEMORY:-8GiB}"
SNAPX_VM_DISK="${SNAPX_VM_DISK:-40GiB}"
SNAPX_VM_POOL="${SNAPX_VM_POOL:-snapx-vm}"

# Required lanes first, then the optional lane.
SNAPX_VM_REQUIRED=(snapx-fedora-gnome snapx-fedora-kde snapx-ubuntu-gnome)
SNAPX_VM_OPTIONAL=(snapx-arch-hyprland)

log() {
    printf '\033[1;34m[%s]\033[0m %s\n' "${LOG_TAG:-snapx-vm}" "$*"
}

warn() {
    printf '\033[1;33m[%s] warn:\033[0m %s\n' "${LOG_TAG:-snapx-vm}" "$*" >&2
}

die() {
    printf '\033[1;31m[%s] error:\033[0m %s\n' "${LOG_TAG:-snapx-vm}" "$*" >&2
    exit 1
}

repo_root() {
    local here
    here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
    cd -- "$here/../../.." && pwd
}

require_incus() {
    command -v incus >/dev/null 2>&1 ||
        die "incus is not installed. Run: sudo scripts/validate/vm/bootstrap-incus.sh"
}

require_jq() {
    command -v jq >/dev/null 2>&1 ||
        die "jq is required by the VM scripts (image pins, result parsing). Install jq or rerun the bootstrap."
}

incus_ok() {
    incus info >/dev/null 2>&1
}

vm_exists() {
    incus info "$1" >/dev/null 2>&1
}

vm_running() {
    [ "$(incus info "$1" 2>/dev/null | sed -n 's/^Status: //p' | head -1)" = "RUNNING" ]
}

snapshot_exists() {
    incus snapshot list "$1" --format csv -c n 2>/dev/null | grep -Fxq "$2"
}

# Poll `incus exec` until the VM's Incus agent answers (the agent only runs once
# the guest has booted far enough).
vm_wait_agent() {
    local vm=$1 attempt
    for attempt in $(seq 1 90); do
        if incus exec "$vm" -- true >/dev/null 2>&1; then
            return 0
        fi
        sleep 2
    done
    return 1
}

vm_wait_cloud_init() {
    local vm=$1
    # cloud-init status --wait blocks until the first-boot modules are done.
    if incus exec "$vm" -- cloud-init status --wait >/dev/null 2>&1; then
        return 0
    fi
    # The cloud image may not have cloud-init data on later boots; only treat a
    # reported error as failure.
    if incus exec "$vm" -- cloud-init status 2>/dev/null | grep -q 'status: error'; then
        return 1
    fi
    return 0
}

# Wait until the test user's systemd user instance and session bus exist.
vm_wait_user_session() {
    local vm=$1 user=${2:-test} uid attempt
    uid=$(incus exec "$vm" -- id -u "$user" 2>/dev/null || true)
    if [ -z "$uid" ]; then
        return 1
    fi
    for attempt in $(seq 1 120); do
        if incus exec "$vm" -- test -S "/run/user/$uid/bus" >/dev/null 2>&1; then
            return 0
        fi
        sleep 2
    done
    return 1
}

# Wait until a compositor of the expected family is actually running.
vm_wait_desktop() {
    local vm=$1 desktop=$2 attempt
    for attempt in $(seq 1 150); do
        case "$desktop" in
            gnome)
                if incus exec "$vm" -- pgrep -x gnome-shell >/dev/null 2>&1; then return 0; fi
                ;;
            kde)
                if incus exec "$vm" -- pgrep -x plasmashell >/dev/null 2>&1; then return 0; fi
                ;;
            hyprland)
                if incus exec "$vm" -- pgrep -x Hyprland >/dev/null 2>&1; then return 0; fi
                ;;
            *)
                if incus exec "$vm" -- sh -c 'pgrep -x gnome-shell >/dev/null || pgrep -x plasmashell >/dev/null || pgrep -x Hyprland >/dev/null' >/dev/null 2>&1; then
                    return 0
                fi
                ;;
        esac
        sleep 2
    done
    return 1
}

# Push a host file into the guest. Prints the guest path.
vm_push_file() {
    local vm=$1 source=$2 guest_path=$3 mode=${4:-0644} uid=${5:-0} gid=${6:-0}
    incus file push --create-dirs --uid "$uid" --gid "$gid" --mode "$mode" "$source" "$vm$guest_path"
    printf '%s\n' "$guest_path"
}

# Push a package into /var/lib/snapx-test/pkg and print the guest path.
vm_push_package() {
    local vm=$1 package=$2 guest_path
    guest_path="$SNAPX_VM_STATE_DIR/pkg/${package##*/}"
    vm_push_file "$vm" "$package" "$guest_path" 0644 >/dev/null
    printf '%s\n' "$guest_path"
}

# Install a pushed package with the guest's native package manager.
vm_install_package() {
    local vm=$1 guest_path=$2
    case "$guest_path" in
        *.rpm)
            incus exec "$vm" -- dnf install -y --setopt=install_weak_deps=False "$guest_path"
            ;;
        *.deb)
            incus exec "$vm" -- env DEBIAN_FRONTEND=noninteractive apt-get install -y "$guest_path"
            ;;
        *.pkg.tar.zst|*.tar.zst)
            incus exec "$vm" -- pacman -U --noconfirm "$guest_path"
            ;;
        *)
            die "Unsupported package type: $guest_path (expected .rpm, .deb or .pkg.tar.zst)"
            ;;
    esac
}

# Stop a VM if it runs; VMs cannot be snapshotted while running.
vm_stop() {
    local vm=$1
    if vm_running "$vm"; then
        if ! incus stop "$vm" --timeout 120 >/dev/null 2>&1; then
            log "graceful stop of $vm failed; forcing"
            incus stop "$vm" --force >/dev/null 2>&1 || true
        fi
    fi
}

vm_start() {
    local vm=$1
    incus start "$vm" >/dev/null
    vm_wait_agent "$vm" || die "$vm did not bring up the Incus agent after start"
}

vm_storage_driver() {
    local pool=${1:-$SNAPX_VM_POOL}
    incus storage show "$pool" 2>/dev/null | sed -n 's/^driver: //p' | head -1
}

# Resolve an image alias to its amd64 fingerprint from the images: remote.
# Prints nothing when the alias cannot be resolved; callers fall back to the alias.
image_fingerprint() {
    local alias=$1
    incus image list images: --format json 2>/dev/null | jq -r --arg alias "$alias" '
        [ .[]
          | select(.type == "virtual-machine")
          | select(.architecture == "x86_64" or .architecture == "amd64")
          | select(any(.aliases[]?; .name == $alias))
          | .fingerprint
        ] | first // empty'
}
