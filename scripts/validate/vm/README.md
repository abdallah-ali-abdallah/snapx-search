# Incus VM real-session validation

Real GNOME/KDE/Hyprland Wayland sessions, one VM per lane, driven from the host
and asserting the packaged `snapx-quick` through its own CLI. Nothing here edits
product code; the lane installs a package, triggers the shortcut from inside the
session and writes `result.json`.

## One command to start

```sh
sudo scripts/validate/vm/bootstrap-incus.sh
```

It installs `incus qemu-system-x86 edk2-ovmf jq`, enables `incus`, runs
`incus admin init --minimal` once, adds `$SUDO_USER` to `incus-admin`, prints the
pool driver and the next steps. It never stores, echoes or prompts for a
password: sudo authenticates you, the script runs as root. Re-running it is
safe.

Then, in a **new login** (group membership needs it):

```sh
incus info
scripts/validate/vm/create-vms.sh --with-arch
```

## Matrix

| VM | Image (resolved alias) | Session | What it proves |
|---|---|---|---|
| `snapx-fedora-gnome` | `fedora/<current>/cloud` | GNOME / GDM, Wayland | portal shortcut, activation/focus, gsettings fallback, clipboard is capability-only, app catalog without Snap |
| `snapx-fedora-kde` | `fedora/<current>/cloud` + Plasma stack | Plasma / SDDM, Wayland | KDE portal, KGlobalAccel path, tray, clipboard if supported, window placement |
| `snapx-ubuntu-gnome` | `ubuntu/24.04/cloud` (`ubuntu/noble/cloud` is the same image) | GNOME / GDM, Wayland | portal/focus, Snap app discovery, `.desktop`/icon install, clipboard limitation |
| `snapx-arch-hyprland` | host session (**authoritative**) or `archlinux/cloud` (`--with-arch`, optional) | Hyprland, Wayland | hyprctl/window rules, data-control clipboard, activation/focus |

Each VM is created with `--vm`, 4 vCPU, 8 GiB RAM and a 40 GiB root disk, and
gets its cloud-init from `cloud-init/<vm>.yaml` (`snapx-arch-hyprland` only when
the optional Arch VM is requested). Names are fixed; the scripts never invent
names.

### Image pinning

`create-vms.sh` resolves the alias with `incus image list images:` and creates
from the **amd64 fingerprint**, so a moving alias cannot silently change a run:

```
SNAPX_IMAGE_SNAPX_FEDORA_GNOME=<fingerprint>   # per-VM override, same for _KDE/_UBUNTU_GNOME/_ARCH_HYPRLAND
```

Resolved pins are written to `target/validate/vm/image-pins.txt` (gitignored via
`/target/`). Fedora's release is found by taking the highest
`fedora/<N>/cloud` alias. If the fingerprint cannot be resolved the script warns
and falls back to the alias — never silently.

## Prerequisites and blockers

| Blocker | Symptom | Resolution |
|---|---|---|
| sudo password | bootstrap cannot run unattended | run `sudo scripts/validate/vm/bootstrap-incus.sh` once interactively |
| KVM absent | `incus start` fails or VMs crawl | enable VT-x/AMD-V; `/dev/kvm` must exist. Record as a blocker, never a pass |
| `incus` not installed | `incus: command not found` | the bootstrap above |
| Storage pool | `btrfs` pools are discouraged for VMs upstream; `dir` works but restores copy the disk | keep `dir` (default from `--minimal`) or use `zfs`/`lvm`; `snapshot-vms.sh` names a snapshot failure as a storage problem |
| VM snapshots | `incus snapshot create` on a running VM | all snapshot/restore paths stop the VM first (`snapshot-vms.sh`, `run-session.sh`) |
| `virt-viewer` | no GUI console for portal consent | install it only if you need `incus console --type=vga`; the harness itself is headless |
| Package | no `.rpm`/`.deb`/`.pkg.tar.zst` | build/locate the artifact first; every install command takes `--package <path>` |
| **`--status --json`** | harness reports `PREREQUISITE: snapx-quick --status --json is not implemented` and `result.json` says `ok:false` | run with a package that supports the status command. |
| First portal consent | panel never opens on GNOME/KDE | approve the GlobalShortcuts dialog once in `incus console <vm> --type=vga`, then re-run `snapshot-vms.sh` so the approval is inside `snapx-ready` |

### Guest credentials

Every guest uses the user **`test`** with password **`snapx`** and passwordless
sudo (`NOPASSWD:ALL`). These are throwaway validation VMs on an isolated Incus
bridge; do not reuse the image or password outside the lane.

### Guest tooling / cloud-init TODOs

Fedora has no package literally named `dbus`: the daemon and tools are
`dbus-daemon` and `dbus-tools`, which is what the Fedora cloud-init files
install. Ubuntu uses `dbus` and `dbus-user-session`.

Installed by cloud-init: `test` user with passwordless sudo inside the guest,
GDM/SDDM autologin, suspend/hibernate masked, `uinput` + udev `uaccess` rule for
`ydotool`, `/var/lib/snapx-test` shared result directory, and a user-unit watcher.
Package names that can change between releases carry `TODO(validate)` in the
YAML; each is installed one-by-one so a rename cannot fail first boot, and the
failure is written to `/var/log/snapx-cloud-init.log` in the guest and surfaced
by `snapshot-vms.sh` (missing tools counter). Resolve a TODO with:

```sh
incus exec snapx-fedora-gnome -- dnf group list --hidden -v | grep -iE 'workstation|kde'
incus exec snapx-fedora-gnome -- dnf info wtype ydotool grim gnome-screenshot
incus exec snapx-ubuntu-gnome  -- apt-cache policy wtype ydotool grim wl-clipboard
incus exec snapx-ubuntu-gnome  -- dpkg -L gdm3 | grep custom.conf
incus exec snapx-fedora-kde    -- sh -c 'sddm --version; ls /usr/share/wayland-sessions'
incus exec snapx-arch-hyprland -- sh -c 'ls -l /dev/dri; cat /etc/greetd/config.toml'
```

## Workflow

```sh
# 1. create (first boot installs the desktop; 10-30 min per VM)
scripts/validate/vm/create-vms.sh --with-arch
incus exec snapx-fedora-gnome -- cloud-init status --wait --long
incus exec snapx-fedora-kde   -- cloud-init status --wait --long
incus exec snapx-ubuntu-gnome -- cloud-init status --wait --long

# 2. install the package, verify tooling, mark snapx-ready (VM is stopped briefly)
scripts/validate/vm/snapshot-vms.sh --package /path/to/snapx-<ver>.rpm
scripts/validate/vm/snapshot-vms.sh --only snapx-ubuntu-gnome --package /path/to/snapx_<ver>_amd64.deb

# 3. run the real-session lane
scripts/validate/vm/run-session.sh --all --package /path/to/snapx-<ver>.rpm

# 4. stop everything (no VM stays resident after a run)
scripts/validate/vm/teardown-vms.sh            # or: make vm-teardown
```

`run-session.sh` per VM: `incus stop` → `incus snapshot restore <vm> snapx-ready` →
`incus start` → wait for cloud-init/session bus → install the pushed package →
push `guest/session-test.sh` → push the trigger → wait for `result.json` → pull
result, logs and screenshots into `target/validate/vm/<vm>/` → **stop the VM**.
The stop happens on pass, on fail, and on an interrupt or fatal error, so a
finished run never leaves a guest holding RAM. Exit status is 0 only when every
selected VM wrote `"ok": true`.

Useful flags:

```sh
scripts/validate/vm/run-session.sh snapx-fedora-gnome --package pkg.rpm --keep
scripts/validate/vm/run-session.sh --all --skip-install --keep-on-fail   # inspect failures
SNAPX_VM_RESULT_TIMEOUT=1800 scripts/validate/vm/run-session.sh --all --package pkg.rpm
scripts/validate/vm/run-session.sh --all --skip-install      # snapshot already has the package
```

`teardown-vms.sh` stops every `snapx-*` instance, kills any leftover
`qemu-system` process owned by you whose `-name` is `snapx-*` (the Incus lane
runs qemu as the `incus` user, so it is never touched), and removes stale
pidfiles. `--delete` also deletes the instances, `--purge` clears the host
scratch under `/var/tmp` and `target/validate/vm`.

### Restore the baseline by hand

```sh
incus stop <vm> && incus snapshot restore <vm> snapx-ready && incus start <vm>
```

`incus snapshot restore` (not `incus restore`) is the Incus 7 command; snapshots
themselves are managed with `incus snapshot create|list|restore|delete`.

## What the guest harness asserts

`guest/session-test.sh` runs as `test` inside the real session, never as root,
and never touches host D-Bus or the host display. It derives
`XDG_RUNTIME_DIR`/`WAYLAND_DISPLAY`/`DBUS_SESSION_BUS_ADDRESS` from the guest
session itself.

1. wait for the trigger file (`/var/lib/snapx-test/trigger`);
2. start `snapx-quick --background` as a systemd **user** unit (plain background
   fallback) with the session environment passed explicitly;
3. require `snapx-quick --status --json`; unknown-flag errors abort immediately
   with a `PREREQUISITE` failure, invalid JSON or missing
   `panel_visible`, `panel_focused`, `shortcut.binding`, `clipboard_capture`
   abort as failures;
4. read `shortcut.binding` from that JSON (GTK `<Shift><Super>space` and portal
   `SHIFT+LOGO+space` spellings both parse) and send it with `wtype` (wlroots)
   or `ydotool` (GNOME/KDE, via `uinput`; the harness starts `ydotoold` with an
   explicit socket if the distro daemon's socket is not usable);
5. assert `panel_visible` then `panel_focused` with polling; the harness reports a visible but
   unfocused panel as an activation failure;
6. record `clipboard_capture` as a **capability** (`false` is the documented
   GNOME result, data-control is not available there) and `portal_bus`;
7. smoke `--search`, `--settings`, `--quit`, asserting the instance exited;
8. write `result.json`, `session-test.log`, `app-journal.log` and screenshots;
   any failure makes the exit status nonzero.

Host lane (Arch/Hyprland, no VM), from the repo root:

```sh
mkdir -p target/validate/vm/snapx-arch-hyprland
SNAPX_SKIP_TRIGGER=1 SNAPX_TEST_DIR="$PWD/target/validate/vm/snapx-arch-hyprland" \
  scripts/validate/vm/guest/session-test.sh
```

This starts and quits its own `snapx-quick` instance; if you already run one at
login, the harness will drive and then stop that instance too.

## Files

| File | Purpose |
|---|---|
| `bootstrap-incus.sh` | sudo-only Arch host bootstrap (packages, daemon, init, group, readiness) |
| `create-vms.sh` | resolve/pin fingerprints, create the VMs, attach cloud-init |
| `cloud-init/*.yaml` | guest user, autologin, desktop, tools, suspend off, shared dir, watcher |
| `guest/session-test.sh` | in-session harness (also used for the Hyprland host lane) |
| `run-session.sh` | host orchestrator, restore → install → trigger → result → artifacts |
| `snapshot-vms.sh` | install package, verify guest, clean state, mark `snapx-ready` |
| `teardown-vms.sh` | stop/delete VMs, sweep leftover qemu, optionally purge host scratch |
| `lib.sh` | shared Incus helpers; no side effects on source |
