#!/usr/bin/env python3
"""Regenerate assets/geography/versatiles_country_sizes.json.

The map downloader reads one planet VersaTiles container and keeps the tiles
that intersect a country's extents. The container block index stores the byte
length of every tile, so a country's network size can be summed without
downloading the tiles themselves. Only the block indexes for blocks that touch
a country are fetched.

Country extents are checked in at assets/geography/versatiles_country_bounds.json
and come from snapx::geo_location::countries(). Regenerate that file if the
Natural Earth clustering changes.

Requires the Python `brotli` module:
    python3 -m pip install brotli

Usage:
    python3 scripts/generate-map-sizes.py
    python3 scripts/generate-map-sizes.py --workers 8
"""

import argparse
import concurrent.futures
import json
import math
import re
import struct
import sys
import threading
import time
import urllib.request

import brotli

FEED = "https://download.versatiles.org/osm-vector/feed.xml"
ROOT = "https://download.versatiles.org/osm-vector/"
USER_AGENT = "snapx-map-size-generator/1.0"
MERCATOR_LIMIT = 85.0511287798066


def http(url, byte_range=None, retries=6):
    headers = {"User-Agent": USER_AGENT}
    if byte_range is not None:
        headers["Range"] = f"bytes={byte_range[0]}-{byte_range[1]}"
    for attempt in range(retries):
        try:
            request = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(request, timeout=120) as response:
                return response.read()
        except Exception:
            if attempt == retries - 1:
                raise
            time.sleep(min(30, 1.5 * (2 ** attempt)))


def release_url():
    versions = re.findall(r"osm-vector\.([0-9]{8})\.versatiles", http(FEED).decode("utf-8", "replace"))
    if not versions:
        raise SystemExit("no dated VersaTiles release in the feed")
    release = max(versions)
    return release, f"{ROOT}osm-vector.{release}.versatiles"


def fetch_block_index(url):
    header = http(url, (0, 65))
    if len(header) != 66 or header[:14] != b"versatiles_v02":
        raise SystemExit("not a VersaTiles v02 container")
    tile_format, precompression, min_zoom, max_zoom = header[14:18]
    meta_offset, meta_length, index_offset, index_length = struct.unpack(">QQQQ", header[34:66])
    print(f"release format={tile_format} precompression={precompression} zoom={min_zoom}-{max_zoom}", file=sys.stderr)
    raw = brotli.decompress(http(url, (index_offset, index_offset + index_length - 1)))
    if len(raw) % 33 != 0:
        raise SystemExit("block index is not 33-byte aligned")
    blocks = []
    for offset in range(0, len(raw), 33):
        entry = raw[offset:offset + 33]
        level = entry[0]
        column, row = struct.unpack(">II", entry[1:9])
        column_min, row_min, column_max, row_max = entry[9:13]
        block_offset, blob_length, tile_index_length = struct.unpack(">QQI", entry[13:33])
        blocks.append((
            level,
            column * 256 + column_min,
            column * 256 + column_max,
            row * 256 + row_min,
            row * 256 + row_max,
            block_offset,
            blob_length,
            tile_index_length,
        ))
    return min_zoom, max_zoom, blocks, tile_format, precompression


def tile_range(zoom, west, south, east, north):
    size = 1 << zoom
    x0 = max(0, min(size - 1, math.floor((west + 180.0) / 360.0 * size)))
    x1 = max(0, min(size - 1, math.ceil((east + 180.0) / 360.0 * size) - 1))

    def y(latitude):
        latitude = max(-MERCATOR_LIMIT, min(MERCATOR_LIMIT, latitude))
        radians = math.radians(latitude)
        return (1.0 - math.log(math.tan(radians) + 1.0 / math.cos(radians)) / math.pi) / 2.0 * size

    y0 = max(0, min(size - 1, math.floor(y(north))))
    y1 = max(0, min(size - 1, math.ceil(y(south)) - 1))
    if x0 > x1 or y0 > y1:
        return None
    return x0, x1, y0, y1


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bounds", default="assets/geography/versatiles_country_bounds.json")
    parser.add_argument("--output", default="assets/geography/versatiles_country_sizes.json")
    parser.add_argument("--workers", type=int, default=16)
    args = parser.parse_args()

    with open(args.bounds, encoding="utf-8") as source:
        bounds = json.load(source)

    release, url = release_url()
    print(f"release {release}: {url}", file=sys.stderr)
    min_zoom, max_zoom, blocks, tile_format, precompression = fetch_block_index(url)

    ranges = {}
    for code, extents in bounds.items():
        per_level = {}
        for zoom in range(min_zoom, max_zoom + 1):
            per_level[zoom] = [
                rectangle
                for extent in extents
                if (rectangle := tile_range(zoom, extent["min_lon"], extent["min_lat"], extent["max_lon"], extent["max_lat"]))
            ]
        ranges[code] = per_level

    needed = []
    for block in blocks:
        level, x0, x1, y0, y1, _, _, _ = block
        for per_level in ranges.values():
            if any(not (bx1 < x0 or bx0 > x1 or by1 < y0 or by0 > y1) for bx0, bx1, by0, by1 in per_level[level]):
                needed.append(block)
                break

    index_bytes = sum(block[7] for block in needed)
    print(f"blocks={len(blocks)} needed={len(needed)} tile-index-bytes={index_bytes / 1e6:.1f} MB", file=sys.stderr)

    sums = {code: 0 for code in bounds}
    lock = threading.Lock()
    finished = 0

    def work(block):
        nonlocal finished
        level, x0, x1, y0, y1, block_offset, blob_length, index_length = block
        raw = brotli.decompress(http(url, (block_offset + blob_length, block_offset + blob_length + index_length - 1)))
        width = x1 - x0 + 1
        height = y1 - y0 + 1
        if len(raw) != width * height * 12:
            raise RuntimeError(f"tile index size mismatch at level {level}: {raw}")
        prefix = [[0] * (width + 1) for _ in range(height + 1)]
        for row in range(height):
            running = 0
            base = row * width
            current = prefix[row + 1]
            previous = prefix[row]
            for column in range(width):
                length = struct.unpack_from(">I", raw, (base + column) * 12 + 8)[0]
                running += length
                current[column + 1] = previous[column + 1] + running
        for code, per_level in ranges.items():
            for ax, bx, ay, by in per_level[level]:
                left = max(ax, x0)
                right = min(bx, x1)
                top = max(ay, y0)
                bottom = min(by, y1)
                if left > right or top > bottom:
                    continue
                lx = left - x0
                rx = right - x0 + 1
                ty = top - y0
                byi = bottom - y0 + 1
                sums[code] += prefix[byi][rx] - prefix[ty][rx] - prefix[byi][lx] + prefix[ty][lx]
        with lock:
            finished += 1
            if finished % 200 == 0:
                print(f"  {finished}/{len(needed)} blocks", file=sys.stderr)

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as executor:
        list(executor.map(work, needed))

    catalog = {
        "release": release,
        "source": url,
        "max_zoom": max_zoom,
        "countries": {code: size for code, size in sorted(sums.items()) if size > 0},
    }
    with open(args.output, "w", encoding="utf-8") as target:
        json.dump(catalog, target, indent=1)
        target.write("\n")
    print(f"wrote {args.output}: {len(catalog['countries'])} countries", file=sys.stderr)
    for code in ("EG", "DE", "FR", "US", "LU"):
        if code in sums:
            print(f"  {code}: {sums[code] / 1e6:.1f} MB", file=sys.stderr)


if __name__ == "__main__":
    main()
