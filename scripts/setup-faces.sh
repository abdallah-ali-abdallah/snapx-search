#!/bin/bash
# Install the bundled models and a CPU-only inference worker.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
dir="$data/snapx/faces"
mkdir -p "$dir"
if [[ ! -x "$dir/venv/bin/python" ]]; then
    uv venv "$dir/venv"
fi
uv pip install --python "$dir/venv/bin/python" opencv-python-headless==5.1.0.95
install -m 0644 "$repo/app/data/faces/"{*.onnx,*.LICENSE,worker.py} "$dir/"
