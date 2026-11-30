"""Compare paired filtered searches; tolerates only sub-micro floating point changes.

Usage: python scripts/bench/name_filter/compare_vectors.py BEFORE.json AFTER.json
"""
import json
import math
import sys
from pathlib import Path

before, after = (json.loads(Path(path).read_text()) for path in sys.argv[1:3])
checked = 0
mismatches = []
for group in before:
    first, second = before[group], after[group]
    if 'cases' in first:
        pairs = [(a['query'], a['hits'], b['hits']) for a, b in zip(first['cases'], second['cases'])]
        if len(first['cases']) != len(second['cases']) or any(a['query'] != b['query'] for a, b in zip(first['cases'], second['cases'])):
            raise ValueError('distinct-query sequences differ')
    else:
        pairs = [('warm', first['first_hits'], second['first_hits'])]
    for query, a, b in pairs:
        checked += 1
        if len(a) != len(b):
            mismatches.append((group, query, 'length', len(a), len(b)))
            continue
        for rank, (x, y) in enumerate(zip(a, b), 1):
            for key in ('path', 'segment_id', 'segment', 'kind'):
                if x.get(key) != y.get(key):
                    mismatches.append((group, query, rank, key, x.get(key), y.get(key)))
            for key in ('score', 'z', 'cosine'):
                xx, yy = x.get(key), y.get(key)
                if isinstance(xx, (int, float)) and isinstance(yy, (int, float)):
                    if not math.isclose(xx, yy, rel_tol=1e-6, abs_tol=1e-6):
                        mismatches.append((group, query, rank, key, xx, yy))
                elif xx != yy:
                    mismatches.append((group, query, rank, key, xx, yy))
    print(f"{group}%: p50 {first['p50_ms']:.3f} → {second['p50_ms']:.3f} ms; p95 {first['p95_ms']:.3f} → {second['p95_ms']:.3f} ms")
print(f'Compared {checked} result lists; mismatches={len(mismatches)}')
for item in mismatches[:20]:
    print(item)
raise SystemExit(bool(mismatches))
