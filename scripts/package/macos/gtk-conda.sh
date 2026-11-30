#!/bin/bash
# Historical entry point for the complete macOS 13 GTK/preview runtime.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
exec bash "$root/scripts/package/macos/preview-runtime.sh"
