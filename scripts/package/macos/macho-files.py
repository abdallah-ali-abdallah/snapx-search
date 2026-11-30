#!/usr/bin/env python3
"""Enumerate Mach-O candidates once, including plugins below Resources.

Read magic bytes instead of spawning `file` for every font, model and license
in each closure pass. The caller still validates every candidate with otool or
codesign. Symlinks are audited through their regular target inside the bundle.
"""
import os
import sys
from pathlib import Path

MAGIC = {
    bytes.fromhex(value)
    for value in ("feedface", "cefaedfe", "feedfacf", "cffaedfe",
                  "cafebabe", "bebafeca", "cafebabf", "bfbafeca")
}

for root in sys.argv[1:]:
    for directory, _, names in os.walk(root, followlinks=False):
        for name in sorted(names):
            path = Path(directory) / name
            if path.is_symlink() or not path.is_file():
                continue
            with path.open("rb") as stream:
                if stream.read(4) in MAGIC:
                    print(path)
