#!/usr/bin/env python3
"""Build an offline Wikidata place-label snapshot for the bundled GeoNames index.

Example: python scripts/update-wikidata-place-aliases.py --output /tmp/aliases.tsv
The live endpoint changes over time; the output records the UTC retrieval date and
GeoNames input hash. Standard output is reserved for TSV; progress goes to stderr.
"""

import argparse
import datetime as dt
import hashlib
import json
import re
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_INPUT = ROOT / "assets/geography/cities500.zip"
ENDPOINT = "https://query.wikidata.org/sparql"
LANGUAGES = ("en", "zh", "es", "hi", "ar", "pt", "bn", "ru", "ja", "de", "fr", "id", "ur", "tr", "ko", "arz")
USER_AGENT = "Snapx-OfflineGeography/1.0 (Wikidata place label snapshot)"
QID = re.compile(r"http://www\.wikidata\.org/entity/(Q[1-9][0-9]*)\Z")
ID = re.compile(r"[1-9][0-9]*\Z")
MAX_ALIAS_LENGTH = 128


def selected_ids(path):
    with zipfile.ZipFile(path) as archive, archive.open("cities500.txt") as source:
        selected = set()
        for raw in source:
            fields = raw.decode("utf-8").rstrip("\r\n").split("\t")
            if len(fields) < 19 or not ID.fullmatch(fields[0]):
                raise ValueError("Invalid GeoNames row")
            population = int(fields[14] or "0")
            if fields[7] in ("PPLX", "PPLC") or population >= 50_000:
                selected.add(fields[0])
    return sorted(selected, key=int)


def query(ids):
    values = " ".join('"' + value + '"' for value in ids)
    languages = ",".join('"' + lang + '"' for lang in LANGUAGES)
    return """SELECT ?id ?item ?other ?name WHERE {
  VALUES ?id { %s }
  ?item wdt:P1566 ?id.
  OPTIONAL { ?item wdt:P1566 ?other FILTER(?other != ?id) }
  OPTIONAL {
    VALUES ?property { rdfs:label skos:altLabel }
    ?item ?property ?name.
    FILTER(LANG(?name) IN (%s))
  }
}""" % (values, languages)


def fetch(ids, timeout, attempts):
    params = urllib.parse.urlencode({"query": query(ids), "format": "json"})
    request = urllib.request.Request(
        ENDPOINT + "?" + params,
        headers={"User-Agent": USER_AGENT, "Accept": "application/sparql-results+json"},
    )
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


def clean_name(value):
    # Reject overlong labels rather than silently turning them into invented names.
    value = unicodedata.normalize("NFC", value)
    value = "".join(" " if unicodedata.category(char) in ("Cc", "Cf", "Cs") else char for char in value)
    value = " ".join(value.split())
    return value if value and len(value) <= MAX_ALIAS_LENGTH else None


def generate(path, batch_size, delay, timeout, attempts):
    ids = selected_ids(path)
    id_to_qids = defaultdict(set)
    qid_to_ids = defaultdict(set)
    labels = defaultdict(set)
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
                # Any additional P1566 value, even one outside our input, makes
                # this entity's mapping ambiguous and therefore unusable.
                qid_to_ids[qid].add(other)
            name = row.get("name", {})
            lang = name.get("xml:lang", "")
            if lang in LANGUAGES:
                alias = clean_name(name.get("value", ""))
                if alias:
                    labels[(identifier, qid)].add((lang, alias))
        print(f"WDQS batches: {offset // batch_size + 1}/{batches}", file=sys.stderr, flush=True)
        if offset + batch_size < len(ids):
            time.sleep(delay)
    rows = set()
    for (identifier, qid), names in labels.items():
        if len(id_to_qids[identifier]) == 1 and len(qid_to_ids[qid]) == 1:
            rows.update((int(identifier), lang, alias) for lang, alias in names)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    date = dt.datetime.now(dt.timezone.utc).date().isoformat()
    header = [
        "# Wikidata place labels and aliases; CC0 1.0: https://creativecommons.org/publicdomain/zero/1.0/",
        "# Source: https://query.wikidata.org/ ; Wikidata P1566, rdfs:label and skos:altLabel",
        f"# Retrieved UTC: {date}; GeoNames cities500.zip SHA-256: {digest}",
        "# Selection: all bundled PPLX neighborhoods, PPLC capitals, and places with population >= 50000",
        "# Languages: " + ", ".join(LANGUAGES),
        f"# Selected GeoNames IDs: {len(ids)}; unambiguous labeled IDs: {len({row[0] for row in rows})}; alias rows: {len(rows)}",
        "# Columns: geonames_id\tlanguage\tlabel_or_alias",
    ]
    return "\n".join(header + [f"{identifier}\t{lang}\t{name}" for identifier, lang, name in sorted(rows)]) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, default=DEFAULT_INPUT, help="GeoNames cities500.zip")
    parser.add_argument("--output", type=Path, help="write TSV here instead of stdout")
    parser.add_argument("--batch-size", type=int, default=250, help="GeoNames IDs per bounded WDQS request (1-500)")
    parser.add_argument("--delay", type=float, default=1.0, help="minimum seconds between requests")
    parser.add_argument("--timeout", type=float, default=90.0, help="request timeout in seconds")
    parser.add_argument("--attempts", type=int, default=5, help="maximum attempts per request")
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
