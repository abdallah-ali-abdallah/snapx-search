#!/usr/bin/env python3
"""Snapshot unambiguous Wikidata coordinates for bundled GeoNames neighborhoods.

The extra CC0 points are approximate centers, never administrative boundaries.
Live Wikidata may change; the TSV records its retrieval date and input checksum.
"""
import argparse
import datetime as dt
import hashlib
import json
import math
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INPUT = ROOT / "assets/geography/cities500.zip"
ENDPOINT = "https://query.wikidata.org/sparql"
AGENT = "Snapx-OfflineGeography/1.0 (Wikidata neighborhood coordinates)"
QID = re.compile(r"http://www\.wikidata\.org/entity/(Q[1-9][0-9]*)\Z")
ID = re.compile(r"[1-9][0-9]*\Z")
POINT = re.compile(r"Point\(\s*([-+0-9.eE]+)\s+([-+0-9.eE]+)\s*\)\Z")


def neighborhood_ids(path):
    with zipfile.ZipFile(path) as archive, archive.open("cities500.txt") as source:
        selected = set()
        for raw in source:
            fields = raw.decode("utf-8").rstrip("\r\n").split("\t")
            if len(fields) < 19 or not ID.fullmatch(fields[0]):
                raise ValueError("Invalid GeoNames row")
            if fields[7] == "PPLX":
                selected.add(fields[0])
    return sorted(selected, key=int)


def fetch(ids, timeout, attempts):
    values = " ".join('"' + value + '"' for value in ids)
    query = """SELECT ?id ?item ?other ?coordinate WHERE {
  VALUES ?id { %s }
  ?item wdt:P1566 ?id.
  OPTIONAL { ?item wdt:P1566 ?other FILTER(?other != ?id) }
  OPTIONAL { ?item wdt:P625 ?coordinate }
}""" % values
    params = urllib.parse.urlencode({"query": query, "format": "json"})
    request = urllib.request.Request(ENDPOINT + "?" + params, headers={
        "User-Agent": AGENT, "Accept": "application/sparql-results+json"})
    for attempt in range(attempts):
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                return json.load(response)["results"]["bindings"]
        except (urllib.error.URLError, TimeoutError) as exc:
            if isinstance(exc, urllib.error.HTTPError) and exc.code not in (429, 500, 502, 503, 504):
                raise
            if attempt + 1 == attempts:
                raise
            delay = min(60, 2 ** (attempt + 1))
            if isinstance(exc, urllib.error.HTTPError) and exc.headers.get("Retry-After", "").isdigit():
                delay = max(delay, int(exc.headers["Retry-After"]))
            print(f"WDQS request failed ({exc}); retrying in {delay}s", file=sys.stderr)
            time.sleep(delay)


def generate(path, batch_size, delay, timeout, attempts):
    ids = neighborhood_ids(path)
    id_to_qids = defaultdict(set)
    qid_to_ids = defaultdict(set)
    points = defaultdict(set)
    batches = (len(ids) + batch_size - 1) // batch_size
    for offset in range(0, len(ids), batch_size):
        batch = ids[offset:offset + batch_size]
        for row in fetch(batch, timeout, attempts):
            identifier = row.get("id", {}).get("value", "")
            match = QID.fullmatch(row.get("item", {}).get("value", ""))
            if identifier not in batch or not match:
                raise ValueError("WDQS returned an invalid P1566/QID mapping")
            qid = match.group(1)
            id_to_qids[identifier].add(qid)
            qid_to_ids[qid].add(identifier)
            other = row.get("other", {}).get("value")
            if other is not None:
                qid_to_ids[qid].add(other)
            raw = row.get("coordinate", {}).get("value")
            if raw is not None:
                match = POINT.fullmatch(raw)
                if not match:
                    raise ValueError(f"Invalid Wikidata point for {identifier}")
                lon, lat = map(float, match.groups())
                if math.isfinite(lat) and math.isfinite(lon) and -90 <= lat <= 90 and -180 <= lon <= 180:
                    points[(identifier, qid)].add((lat, lon))
        print(f"WDQS batches: {offset // batch_size + 1}/{batches}", file=sys.stderr, flush=True)
        if offset + batch_size < len(ids):
            time.sleep(delay)
    rows = []
    for (identifier, qid), choices in points.items():
        if len(id_to_qids[identifier]) == len(qid_to_ids[qid]) == len(choices) == 1:
            lat, lon = next(iter(choices))
            rows.append((int(identifier), lat, lon))
    date = dt.datetime.now(dt.timezone.utc).date().isoformat()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    header = [
        "# Wikidata neighborhood centers; CC0 1.0: https://creativecommons.org/publicdomain/zero/1.0/",
        "# Source: https://query.wikidata.org/ ; Wikidata P1566 and best-ranked P625",
        f"# Retrieved UTC: {date}; GeoNames cities500.zip SHA-256: {digest}",
        f"# Selection: bundled GeoNames PPLX; {len(ids)} selected IDs, {len(rows)} unambiguous points",
        "# Columns: geonames_id\\tlatitude\\tlongitude",
    ]
    return "\n".join(header + [f"{identifier}\t{lat:.8f}\t{lon:.8f}" for identifier, lat, lon in sorted(rows)]) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, default=INPUT)
    parser.add_argument("--output", type=Path, help="write TSV instead of stdout")
    parser.add_argument("--batch-size", type=int, default=250)
    parser.add_argument("--delay", type=float, default=1.0)
    parser.add_argument("--timeout", type=float, default=90.0)
    parser.add_argument("--attempts", type=int, default=5)
    args = parser.parse_args()
    if not 1 <= args.batch_size <= 500 or args.delay < 1 or args.timeout <= 0 or args.attempts < 1:
        parser.error("batch-size must be 1-500, delay >= 1, timeout > 0 and attempts >= 1")
    data = generate(args.input, args.batch_size, args.delay, args.timeout, args.attempts)
    if args.output:
        args.output.write_text(data, encoding="utf-8", newline="\n")
    else:
        sys.stdout.write(data)


if __name__ == "__main__":
    main()
