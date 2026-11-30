#!/usr/bin/env bash
# Create the Snapx validation VMs on Incus.
#
# Images are resolved to amd64 fingerprints through `incus image list images:` so
# a run uses a fixed image even if the alias later moves. The resolved pins are
# written to target/validate/vm/image-pins.txt and can be overridden with
# SNAPX_IMAGE_<VM> (for example SNAPX_IMAGE_SNAPX_FEDORA_GNOME=<fingerprint>).
#
# Usage:
#   scripts/validate/vm/create-vms.sh                # three required VMs
#   scripts/validate/vm/create-vms.sh --with-arch    # plus snapx-arch-hyprland
#   scripts/validate/vm/create-vms.sh --only snapx-fedora-kde --recreate
#   scripts/validate/vm/create-vms.sh --dry-run
set -Eeuo pipefail

LOG_TAG=create-vms
# shellcheck source=lib.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

ROOT=$(repo_root)
CLOUD_INIT_DIR="$ROOT/scripts/validate/vm/cloud-init"
OUT_DIR="$ROOT/target/validate/vm"

WITH_ARCH=0
RECREATE=0
START=1
DRY_RUN=0
declare -a ONLY=()

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --with-arch) WITH_ARCH=1 ;;
        --recreate) RECREATE=1 ;;
        --no-start) START=0 ;;
        --dry-run) DRY_RUN=1 ;;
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

require_incus
incus_ok || die "Cannot talk to the Incus daemon. Run bootstrap-incus.sh and check 'incus info'."

# Fedora publishes fedora/<release>/cloud images. Pick the highest release so the
# lane tracks "current Fedora" without editing the script every six months.
fedora_alias() {
    local alias
    alias=$(incus image list images: --format json 2>/dev/null |
        jq -r '.[].aliases[]?.name' |
        grep -E '^fedora/[0-9]+/cloud$' |
        sort -t/ -k2,2n |
        tail -1)
    [ -n "$alias" ] || return 1
    printf '%s\n' "$alias"
}

# Image alias per VM. TODO(validate): if the desktop variant is preferred later,
# ubuntu/24.04/desktop exists on images: and carries a GNOME session; the plan
# pins the cloud image plus a cloud-init desktop install, so that is what is used.
image_alias_for() {
    case "$1" in
        snapx-fedora-gnome|snapx-fedora-kde)
            fedora_alias
            ;;
        snapx-ubuntu-gnome)
            printf '%s\n' 'ubuntu/24.04/cloud'
            ;;
        snapx-arch-hyprland)
            printf '%s\n' 'archlinux/cloud'
            ;;
        *)
            return 1
            ;;
    esac
}

cloud_init_for() {
    case "$1" in
        snapx-fedora-gnome) printf '%s\n' "$CLOUD_INIT_DIR/fedora-gnome.yaml" ;;
        snapx-fedora-kde) printf '%s\n' "$CLOUD_INIT_DIR/fedora-kde.yaml" ;;
        snapx-ubuntu-gnome) printf '%s\n' "$CLOUD_INIT_DIR/ubuntu-gnome.yaml" ;;
        snapx-arch-hyprland) printf '%s\n' "$CLOUD_INIT_DIR/arch-hyprland.yaml" ;;
        *) return 1 ;;
    esac
}

desktop_for() {
    case "$1" in
        *gnome*) printf 'gnome\n' ;;
        *kde*) printf 'kde\n' ;;
        *arch*) printf 'hyprland\n' ;;
        *) printf 'unknown\n' ;;
    esac
}

image_override() {
    local vm=$1 name
    name="SNAPX_IMAGE_$(printf '%s' "$vm" | tr '[:lower:]-' '[:upper:]_')"
    printf '%s' "${!name:-}"
}

declare -a TARGETS=("${SNAPX_VM_REQUIRED[@]}")
if [ "$WITH_ARCH" -eq 1 ]; then
    TARGETS+=("${SNAPX_VM_OPTIONAL[@]}")
fi
if [ "${#ONLY[@]}" -gt 0 ]; then
    TARGETS=("${ONLY[@]}")
fi

mkdir -p "$OUT_DIR"
PINS_FILE="$OUT_DIR/image-pins.txt"
: >"$PINS_FILE"
{
    printf '# Snapx VM image pins, %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf '# Resolved with: incus image list images:\n'
} >>"$PINS_FILE"

log "Creating ${#TARGETS[@]} VM(s); pins go to ${PINS_FILE#"$ROOT"/}"

for vm in "${TARGETS[@]}"; do
    cloud_init=$(cloud_init_for "$vm") || die "No cloud-init file mapped for $vm"
    [ -f "$cloud_init" ] || die "Missing cloud-init file: $cloud_init"

    alias=$(image_alias_for "$vm") || die "No image alias mapped for $vm"
    override=$(image_override "$vm")
    fingerprint=""
    image_spec=""

    if [ -n "$override" ]; then
        # `local:<alias>` uses an image already imported on this host; the
        # default keeps the historical remote fingerprint/image alias behavior.
        case "$override" in
            local:*) image_spec=${override#local:}; fingerprint="local:${image_spec}" ;;
            *) image_spec="images:$override"; fingerprint=$override ;;
        esac
        log "$vm: using override image $image_spec"
    else
        log "$vm: resolving $alias on the images: remote"
        fingerprint=$(image_fingerprint "$alias" || true)
        if [ -n "$fingerprint" ]; then
            image_spec="images:$fingerprint"
        else
            die "$vm: no amd64 virtual-machine image for alias '$alias'. Set SNAPX_IMAGE_$(printf '%s' "$vm" | tr '[:lower:]-' '[:upper:]_') to a VM fingerprint."
        fi
    fi

    printf '%s %s %s\n' "$vm" "$alias" "${fingerprint:-unresolved}" >>"$PINS_FILE"

    # Secure Boot is not part of what these lanes validate, and the Arch cloud
    # image is not signed for it. Keeping it off makes every cloud image boot the
    # same way; the guest still boots the stock distro kernel.
    secureboot=false

    if vm_exists "$vm"; then
        if [ "$RECREATE" -eq 1 ]; then
            log "$vm exists; deleting (--recreate)"
            if [ "$DRY_RUN" -eq 1 ]; then
                printf '  would run: incus delete --force %s\n' "$vm"
            else
                incus delete --force "$vm"
            fi
        else
            warn "$vm already exists; skipping (use --recreate to rebuild)"
            continue
        fi
    fi

    if [ "$DRY_RUN" -eq 1 ]; then
        printf '  would run: incus init %s %s --vm --storage %s\n' "$image_spec" "$vm" "$SNAPX_VM_POOL"
        printf '  would run: incus config set %s limits.cpu %s\n' "$vm" "$SNAPX_VM_VCPUS"
        printf '  would run: incus config set %s limits.memory %s\n' "$vm" "$SNAPX_VM_MEMORY"
        printf '  would run: incus config set %s security.secureboot %s\n' "$vm" "$secureboot"
        printf '  would run: incus config device override %s root size=%s\n' "$vm" "$SNAPX_VM_DISK"
        printf '  would run: incus config set %s cloud-init.user-data "$(cat %s)"\n' "$vm" "${cloud_init#"$ROOT"/}"
        continue
    fi

    log "$vm: creating VM from $image_spec on pool $SNAPX_VM_POOL"
    incus init "$image_spec" "$vm" --vm --storage "$SNAPX_VM_POOL"
    incus config set "$vm" "limits.cpu=$SNAPX_VM_VCPUS"
    incus config set "$vm" "limits.memory=$SNAPX_VM_MEMORY"
    incus config set "$vm" "security.secureboot=$secureboot"
    # `incus init --storage` creates a local root device; an inherited root
    # device needs `device override` instead.
    if ! incus config device set "$vm" root "size=$SNAPX_VM_DISK" >/dev/null 2>&1; then
        incus config device override "$vm" root "size=$SNAPX_VM_DISK"
    fi
    # cloud-init user-data must be set before the first start.
    incus config set "$vm" "cloud-init.user-data=$(cat "$cloud_init")"
    incus config set "$vm" "user.snapx.validation.matrix=$alias"
    incus config set "$vm" "user.snapx.validation.desktop=$(desktop_for "$vm")"
    incus config set "$vm" "user.snapx.validation.image.fingerprint=${fingerprint:-unknown}"

    if [ "$START" -eq 1 ]; then
        log "$vm: starting (first boot runs cloud-init; this takes minutes)"
        incus start "$vm"
    else
        log "$vm: created but not started (--no-start)"
    fi
done

log "Image pins:"
cat "$PINS_FILE"

if [ "$DRY_RUN" -eq 1 ]; then
    log "Dry run complete; nothing was created"
    exit 0
fi

cat <<'NEXT'

Next steps
  1. Watch first boot (desktop install happens here):
       incus exec snapx-fedora-gnome -- cloud-init status --wait --long
  2. Optional GUI console for portal consent dialogs:
       incus console snapx-fedora-gnome --type=vga     # needs virt-viewer on the host
  3. When all VMs are green, install the Stage 6 package and snapshot:
       scripts/validate/vm/snapshot-vms.sh --package /path/to/snapx-<ver>.rpm
NEXT
