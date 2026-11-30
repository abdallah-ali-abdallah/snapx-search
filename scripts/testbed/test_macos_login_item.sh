#!/bin/bash
# Register/unregister an isolated bundle through the production native shim.
# Never changes Snapx's real login-item preference.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
[[ $(uname -s) == Darwin ]] || { echo 'macOS is required' >&2; exit 2; }
scratch=$(mktemp -d /tmp/snapx-login-item.XXXXXX)
app=$scratch/SnapxLoginTest.app
probe=$app/Contents/MacOS/login-item-probe
mkdir -p "$app/Contents/MacOS"
cleanup() {
    if [[ -x $probe ]]; then
        if ! env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH "$probe" disable; then
            echo "Could not unregister test login item; preserved $app for cleanup." >&2
            return
        fi
    fi
    rm -rf "$scratch"
}
trap cleanup EXIT
python3 - "$app/Contents/Info.plist" <<'PY'
import plistlib, sys, uuid
with open(sys.argv[1], 'wb') as stream:
    plistlib.dump({'CFBundleIdentifier': 'org.snapxsearch.Snapx.LoginItemTest.' + uuid.uuid4().hex,
                  'CFBundleExecutable': 'login-item-probe', 'CFBundlePackageType': 'APPL',
                  'CFBundleName': 'Snapx Login Item Test', 'CFBundleVersion': '1',
                  'CFBundleShortVersionString': '1.0', 'LSUIElement': True,
                  'LSMinimumSystemVersion': '13.0'}, stream)
PY
clang -fobjc-arc -mmacosx-version-min=13.0 -Wall -Wextra -Werror \
    "$root/scripts/testbed/macos_login_item_probe.m" "$root/apps/snapx-gtk/csrc/macos_services.m" \
    -framework AppKit -framework Carbon -framework ServiceManagement -framework UserNotifications -o "$probe"
codesign --force --sign - "$app"
env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH python3 - "$probe" <<'PY'
import json, subprocess, sys, time
probe = sys.argv[1]
def run(command):
    result = subprocess.run([probe, command], capture_output=True, text=True, check=True)
    return json.loads(result.stdout)
before = run('status')
print('Initial native status:', before['status'], flush=True)
assert before['status'] in (0, 3), before
run('enable')
run('enable') # Saving an already enabled preference is idempotent.
enabled = run('status') # A fresh process must see the registered preference.
assert enabled['status'] in (1, 2), enabled
print('PASS real native registration persists across processes:', enabled['status'], flush=True)
run('disable')
for _ in range(50):
    disabled = run('status')
    if disabled['status'] in (0, 3): break
    time.sleep(0.1)
assert disabled['status'] in (0, 3), disabled
run('disable')
print('PASS real native removal persists across processes', flush=True)
PY
