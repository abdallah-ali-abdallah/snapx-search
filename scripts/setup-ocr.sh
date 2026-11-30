#!/bin/bash
# Sets up Snapx's OCR: PaddleOCR's PP-OCR models on ONNX Runtime, through RapidOCR, in a Python environment at
# ~/.local/share/snapx/ocr (or $1), with `bin/snapx-ocr` to run it. Downloads the models
# once, so indexing never goes online. Uses ONNX Runtime's CUDA build when there's an NVIDIA GPU. Needs uv.
set -euo pipefail
cd "$(dirname "$0")/.."
DEST=${1:-${XDG_DATA_HOME:-$HOME/.local/share}/snapx/ocr}
command -v uv > /dev/null || { echo "needs uv: https://docs.astral.sh/uv/" >&2; exit 1; }
RUNTIME=onnxruntime
if command -v nvidia-smi > /dev/null && nvidia-smi -L > /dev/null 2>&1; then RUNTIME=onnxruntime-gpu; fi

uv venv --quiet --allow-existing --python 3.12 "$DEST"
uv pip install --quiet --python "$DEST/bin/python" "rapidocr>=3.4" "$RUNTIME"
cp ocr/snapx_ocr.py "$DEST/snapx_ocr.py"
cat > "$DEST/bin/snapx-ocr" <<WRAPPER
#!/bin/sh
exec "$DEST/bin/python" -I "$DEST/snapx_ocr.py" "\$@"
WRAPPER
chmod +x "$DEST/bin/snapx-ocr"

# This explicit setup may download models. Set SNAPX_OCR_MODEL=v5 or v6 to install that variant.
SNAPX_OCR_OFFLINE=0 "$DEST/bin/snapx-ocr" --verify
echo "Installed $DEST/bin/snapx-ocr"
