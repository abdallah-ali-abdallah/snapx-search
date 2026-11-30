#!/usr/bin/env bash
# Run with librsvg and Python 3 installed after editing the brand SVGs.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
icon="$root/app/data/org.snapxsearch.Snapx.svg"
status="$root/app/data/snapx-status.svg"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

rsvg-convert -w 512 -h 512 "$icon" -o "$root/app/data/snapx-logo.png"
rsvg-convert -w 96 -h 96 "$status" -o "$root/app/data/snapx-status.png"
# AppKit supplies the foreground color, so only the white glyph contributes to the alpha mask.
printf '#mark { stroke: none !important; }\n' > "$work/status.css"
rsvg-convert -w 54 -h 54 -s "$work/status.css" "$status" -o "$root/app/data/snapx-status-template.png"

python3 - "$icon" "$root/packaging/macos/Snapx.icns" <<'PY'
from pathlib import Path
import struct
import subprocess
import sys

source, output = sys.argv[1:]
sizes = {
    b"icp4": 16, b"icp5": 32, b"ic07": 128, b"ic08": 256, b"ic09": 512,
    b"ic11": 32, b"ic12": 64, b"ic13": 256, b"ic14": 512, b"ic10": 1024,
}


def chunk(kind, payload):
    return struct.pack(">4sI", kind, len(payload) + 8) + payload


# ICNS stores PNG payloads in sized chunks, with distinct identifiers for Retina icons.
icons = []
for kind, side in sizes.items():
    png = subprocess.check_output(["rsvg-convert", "-w", str(side), "-h", str(side), source])
    icons.append(chunk(kind, png))
Path(output).write_bytes(chunk(b"icns", b"".join(icons)))
PY
