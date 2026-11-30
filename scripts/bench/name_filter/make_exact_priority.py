"""Controlled exact-name vs content relevance stress fixture, not real engine output.

Some queries deliberately have an exact filename which is *not* the judged
answer; this models ambiguity and measures the tradeoff of exact-name priority.
The ranked content lists are hand-authored; files and folders exist on disk.
"""
import hashlib
import json
import os
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
ROOT = BASE / 'exact-priority'
if (ROOT / 'suite.json').exists():
    raise SystemExit('fixture already exists; choose a fresh SNAPX_COMPARISON_DIR')
(ROOT / 'assets').mkdir(parents=True, exist_ok=True)
queries, assets, results, name_cases = [], [], [], []
names = ['tax-invoice-2025.txt', 'spring-travel-itinerary.txt',
         'family-medical-notes.txt', 'final-budget-proposal.txt',
         'Client Agreements', 'Family Vacation Photos',
         'Home Renovation Records', 'Quarterly Project Files',
         'insurance-renewal.txt', 'employment-contract.txt',
         'team-planning-notes.txt', 'electricity-statement.txt',
         'garden-design.txt', 'warranty-certificate.txt',
         'school-calendar.txt', 'meeting-summary.txt']
for i in range(16):
    folder = ROOT / 'assets' / f'case_{i:02d}'
    folder.mkdir(exist_ok=True)
    is_folder = 4 <= i < 8
    query = names[i]
    exact = folder / query
    if is_folder:
        exact.mkdir(exist_ok=True)
    else:
        if i < 4:
            exact.write_text(f'Final original {query}. This is the signed and approved document, with the details requested for case {i}.\n')
        else:
            exact.write_text(f'Unrelated preliminary notes. The name {query} was assigned incorrectly; this text does not contain the desired facts.\n')
    distractors=[]
    for j in range(4):
        p = folder / f'content-unrelated-{i:02d}-{j}.txt'
        p.write_text(f'Draft {j} for {query}. This is a background note and does not contain the requested final content.\n'); distractors.append(str(p))
    if i < 4:
        target = exact
        position = 2 + (i % 3)
        engine = distractors.copy(); engine.insert(position, str(target))
    elif i < 8:
        target = exact
        engine = distractors.copy()
    elif i < 12:
        # The exact name is an unrelated/hard-negative file; the relevant
        # content result has a different name and is already first.
        target = folder / f'true-content-answer-{i:02d}.txt'
        target.write_text(f'Authoritative final content for {query}; this is the verified answer to the content-seeking interpretation.\n'); engine = [str(target)] + distractors
    else:
        target = None
        engine = []
    asset_id = f'target-{i:02d}'
    if target is not None:
        assets.append({'id': asset_id, 'path': str(target.relative_to(ROOT))})
    item = {'id': f'exact-{i:02d}', 'text': query,
            'behavior': 'retrieve' if target is not None else 'no_answer',
            'judgment_type': ('exact_named_file' if i < 4 else 'exact_named_folder' if i < 8 else 'hypothetical_content_intent' if i < 12 else 'hypothetical_no_answer_content_intent'),
            'qrels': [{'asset_id': asset_id, 'grade': 3}] if target is not None else []}
    queries.append(item)
    results.append({'query_id': item['id'], 'hits': [{'path': p} for p in engine]})
    name_cases.append({'id': item['id'], 'query': query, 'class': 'exact-priority', 'expected': None})
(ROOT / 'suite.json').write_text(json.dumps({'queries': queries, 'assets': assets}, ensure_ascii=False, indent=2))
(ROOT / 'engine-report.json').write_text(json.dumps({'results': results}, ensure_ascii=False, indent=2))
(ROOT / 'name-cases.json').write_text(json.dumps(name_cases, ensure_ascii=False, indent=2))
frozen={str(p.relative_to(ROOT)):hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(ROOT.rglob('*')) if p.is_file() and p.name!='frozen-sha256.json'}
(ROOT / 'frozen-sha256.json').write_text(json.dumps(frozen,ensure_ascii=False,indent=2))
print(ROOT)
