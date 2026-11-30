"""Offline retrieval metrics and shareable reports; no external dependencies."""
import csv
from contextlib import closing
import html
import hashlib
import json
from itertools import combinations
import math
from pathlib import Path
import statistics
import sqlite3

from . import natural_metrics


def interval_match(hit, loc):
    kind = loc.get('kind')
    if kind == 'file':
        return True
    if kind not in ('time', 'page'):
        return False
    a = hit.get('loc')
    b = hit.get('loc_end')
    start, end = loc.get('start'), loc.get('end', loc.get('start'))
    if not isinstance(a, (int, float)) or not isinstance(start, (int, float)) or not isinstance(end, (int, float)):
        return False
    if not isinstance(b, (int, float)):
        b = a
    if not all(math.isfinite(x) for x in (a,b,start,end)) or b < a or end < start:
        return False
    return a <= end and start <= b


def interval_iou(hit, loc):
    if not interval_match(hit, loc):
        return 0.0
    a, b = hit['loc'], hit.get('loc_end')
    b = a if not isinstance(b, (int, float)) else b
    start, end = loc['start'], loc.get('end', loc['start'])
    if a == b and start == end:
        return float(a == start)
    union = max(b, end) - min(a, start)
    return max(0.0, min(b, end) - max(a, start)) / union if union else 0.0


def point_match(hit, loc):
    a = hit.get('loc')
    start = loc.get('start')
    if loc.get('kind') not in ('time', 'page') or not isinstance(a, (int,float)) or not isinstance(start, (int,float)):
        return False
    return math.isfinite(a) and math.isfinite(start) and abs(a-start) <= (1.0 if loc['kind'] == 'time' else 0.0)


def calculate(query, hits, path_to_id):
    positive = [r for r in query['qrels'] if r['grade'] > 0]
    all_relevant = {r['asset_id'] for r in positive}
    if not all_relevant:
        return None
    relevant = {r['asset_id'] for r in positive if r['grade'] >= 2}
    forbidden = {r['asset_id'] for r in query['qrels'] if r['grade'] == 0}
    first_ids = [path_to_id.get(str(Path(h.get('path', '')).resolve())) for h in hits[:5]]
    grades = {asset: max(r['grade'] for r in positive if r['asset_id'] == asset) for asset in all_relevant}
    seen, gains, ranks = set(), [], []
    localized = False
    window_hit = False
    point_hit = False
    best_iou = 0.0
    localizable = any(r.get('locator', {}).get('kind') in ('time','page') for r in positive if r['grade'] >= 2)
    for rank, hit in enumerate(hits[:10], 1):
        asset = path_to_id.get(str(Path(hit.get('path', '')).resolve()))
        grade = grades.get(asset, 0) if asset not in seen else 0
        if grade:
            if asset in relevant: ranks.append(rank)
            seen.add(asset)
        gains.append((2 ** grade - 1) / math.log2(rank + 1))
        if rank <= 5:
            for rel in positive:
                loc = rel.get('locator', {})
                if rel['grade'] >= 2 and rel['asset_id'] == asset and loc.get('kind') in ('time','page'):
                    window_hit |= interval_match(hit, loc)
                    point_hit |= point_match(hit, loc)
                    best_iou = max(best_iou, interval_iou(hit, loc))
                    localized |= interval_iou(hit, loc) >= 0.5
    ideal = sorted(grades.values(), reverse=True)[:10]
    idcg = sum((2 ** g - 1) / math.log2(i + 2) for i,g in enumerate(ideal))
    return {'hit@1': float(bool(ranks and ranks[0] <= 1)), 'hit@5': float(bool(ranks and ranks[0] <= 5)),
            'hit@10': float(bool(ranks)), 'mrr@10': 1 / ranks[0] if ranks else 0.,
            'recall@10': len(seen & relevant) / len(relevant) if relevant else None, 'ndcg@10': sum(gains) / idcg if idcg else 0.,
            'hard_negative@5': float(any(a in forbidden for a in first_ids)),
            'precision@5': len(set(first_ids) & relevant) / len(first_ids) if first_ids else 0.,
            'precision@5_fixed': len(set(first_ids) & relevant) / 5,
            'localized_hit@5': float(localized) if localizable else None, 'window_overlap_hit@5': float(window_hit) if localizable else None, 'point_start_hit@5': float(point_hit) if localizable else None, 'best_tiou@5': best_iou if localizable else None}


def summarize(rows):
    valid = [r for r in rows if r['status'] == 'ok']
    scored = [r for r in rows if r['metrics'] is not None and r['behavior'] == 'retrieve']
    conditional = [r for r in scored if r['status'] == 'ok']
    noans = [r for r in valid if r['behavior'] == 'no_answer']
    ambiguous = [r for r in valid if r['behavior'] == 'ambiguous']
    latencies = sorted(r['latency_ms'] for r in valid if r['latency_ms'] is not None)
    result = {'samples': len(rows), 'completed': len(valid), 'errors': len(rows)-len(valid),
              'timeouts': sum(r['status'] == 'timeout' for r in rows), 'scored': len(scored),
              'ambiguous_samples':len(ambiguous), 'ambiguous_response_rate':sum(bool(r['hits']) for r in ambiguous)/len(ambiguous) if ambiguous else None,
              'no_answer_samples': len(noans), 'no_answer_false_positive_rate': sum(bool(r['hits']) for r in noans)/len(noans) if noans else None,
              'latency_n': len(latencies), 'p50_ms': statistics.median(latencies) if latencies else None,
              'p95_ms': latencies[math.ceil(.95*len(latencies))-1] if latencies else None}
    for key in ('hit@1','hit@5','hit@10','mrr@10','recall@10','ndcg@10','hard_negative@5','precision@5','precision@5_fixed','localized_hit@5','window_overlap_hit@5','point_start_hit@5','best_tiou@5'):
        values = [r['metrics'][key] for r in scored if r['metrics'].get(key) is not None]
        result[key] = sum(values)/len(values) if values else None
        completed_values = [r['metrics'][key] for r in conditional if r['metrics'].get(key) is not None]
        result['completed_only_'+key] = sum(completed_values)/len(completed_values) if completed_values else None
        if key == 'localized_hit@5': result['localized_n'] = len(values)
    result['visible_hits_mean'] = sum(len(r['hits']) for r in valid)/len(valid) if valid else None
    strong = [r['strong'] for r in valid if isinstance(r.get('strong'), (int,float))]
    result['strong_count_mean'] = sum(strong)/len(strong) if strong else None
    if any(r.get('natural') is not None for r in rows):
        result.update(natural_metrics.summarize(rows))
    return result


def summary_fields(data):
    stats = data['slices']['all']
    info = data['run_info']
    system = info.get('system', {})
    config = system.get('desktop_configuration')
    if config is None:
        return []
    embedding, decision = config['embedding'], config['decision']
    pct = lambda value: '—' if value is None else f'{value * 100:.2f}%'
    hit = lambda value: '—' if value is None else f"{pct(value)} ({round(value * stats['scored'])}/{stats['scored']})"
    ms = lambda value: '—' if value is None else f'{value:.2f} ms'
    decision_text = 'Off'
    if decision['enabled']:
        decision_text = f"On · {decision['source']} · {decision['model']}"
        if decision.get('protocol'):
            decision_text += f" · protocol {decision['protocol']}"
        decision_text += f" · threshold {decision['routing_threshold']} · deadline {decision['deadline_ms']} ms"
    coverage = info.get('index_coverage', {})
    states = {}
    for value in coverage.values():
        for state, count in value['states'].items():
            states[state] = states.get(state, 0) + count
    def decision_problem(row):
        trace = row.get('decision_trace')
        if not isinstance(trace, dict):
            return False
        if any(trace.get(key) for key in ('plan_error', 'refinement_error', 'configuration_error')):
            return True
        if isinstance(trace.get('execution'), dict) and trace['execution'].get('fallback'):
            return True
        plan = trace.get('plan') or {}
        plan_trace = plan.get('trace', {}) if isinstance(plan, dict) else {}
        return any(item.get('field') == 'model' for item in plan_trace.get('unresolved', []) if isinstance(item, dict))
    problems = sum(decision_problem(row) for row in data['results'])
    traces = sum(isinstance(row.get('decision_trace'), dict) for row in data['results'])
    fixed_vectors = system.get('index_fixed_vectors') or (system.get('index_snapshot') or {}).get('index_fixed_vectors')
    index_stage = 'Index open / migration time' if system.get('index_snapshot') else 'Indexing time'
    return [('Status', data['run_status']),
            ('Hit@1', hit(stats['hit@1'])), ('Hit@5', hit(stats['hit@5'])),
            ('Answerable samples scored', str(stats['scored'])),
            ('Searches completed / expected', f"{stats['completed']} / {info['expected_samples']}"),
            ('Search errors', str(stats['errors'])),
            ('No-answer false positives', pct(stats['no_answer_false_positive_rate'])),
            ('Search latency p50 / p95', ms(stats['p50_ms']) + ' / ' + ms(stats['p95_ms'])),
            ('Configured embedding', 'Fixed vectors for lexical indexing' if fixed_vectors else f"{embedding['model']} · {embedding['source']}"),
            ('Embedding endpoint', 'Private loopback fixture' if fixed_vectors else embedding.get('endpoint', 'Built-in')),
            ('Decision', decision_text),
            ('Decision endpoint', decision.get('endpoint') or '—'),
            ('Observed decision errors / fallbacks', f'{problems} (in {traces} traces)' if traces else 'Unavailable (no decision traces)'),
            ('Smart filters', 'On' if config['smart_filters'] else 'Off'),
            ('Search profile', config['search_profile']),
            ('Suite', f"{info.get('suite_id', 'unknown')} · {system.get('suite_variant', 'unknown')}"),
            ('Search mode', system['mode']),
            ('Index coverage', ', '.join(f'{key}: {value}' for key, value in sorted(states.items())) or 'Unavailable'),
            ('Indexed segments / vectors', f"{sum(v['segments'] for v in coverage.values())} / {sum(v['vectors'] for v in coverage.values())}"),
            (index_stage, ms(data['indexing_ms']))]


def terminal_summary(data, out):
    lines = ['\nSnapx benchmark summary']
    lines.extend(f'  {label}: {value}' for label, value in summary_fields(data))
    lines.append('  Hit ratios use answerable samples; failed searches count as misses.')
    lines.append(f'  HTML report: {Path(out) / "report.html"}')
    return '\n'.join(lines)


PAIRED_METRICS = ('hit@1', 'hit@5', 'hit@10', 'mrr@10', 'recall@10', 'ndcg@10',
                  'localized_hit@5', 'window_overlap_hit@5', 'point_start_hit@5', 'best_tiou@5')


def language_pairs(languages):
    return combinations(sorted(set(languages), key=lambda lang: (lang != 'en', lang)), 2)


def paired_languages(rows):
    paired = {}
    for row in rows:
        if row['metrics'] is not None and row['behavior'] == 'retrieve':
            paired.setdefault((row['intent_id'], row['repetition']), {})[row['language']] = row['metrics']
    comparisons = {}
    for first, second in language_pairs(row['language'] for row in rows):
        pairs = [item for item in paired.values() if first in item and second in item]
        deltas = {}
        for metric in PAIRED_METRICS:
            values = [pair[second][metric] - pair[first][metric] for pair in pairs
                      if pair[first].get(metric) is not None and pair[second].get(metric) is not None]
            deltas[metric] = statistics.mean(values) if values else None
        comparisons[f'{second}_minus_{first}'] = {'pairs':len(pairs), 'difference':deltas}
    legacy = comparisons.get('ar_minus_en', {'pairs':0, 'difference':dict.fromkeys(PAIRED_METRICS)})
    return {'comparisons':comparisons, 'pairs':legacy['pairs'], 'ar_minus_en':legacy['difference']}


def index_asset_ids(path, path_to_id):
    if not path:
        return {}
    index = Path(path) / 'index.sqlite'
    if not index.is_file():
        return {}
    with closing(sqlite3.connect(index.resolve().as_uri() + '?mode=ro', uri=True)) as connection:
        rows = connection.execute('SELECT f.id, f.path, f.state, COUNT(s.id) FROM files f LEFT JOIN segments s ON s.file=f.id GROUP BY f.id')
        return {str(fid):{'asset_id':path_to_id.get(path), 'state':state, 'segments':segments}
                for fid, path, state, segments in rows}


def control_cells(rows):
    return [{'language': row['language'], 'query': row['query_text'], 'tag': next(tag for tag in row['tags'] if tag != 'matched_lease_control' and tag != 'cross_language'),
             'repetition': row['repetition'], 'status': row['status'],
             'typed_extensions': row['natural']['typed'].get('extensions'),
             'effective_extensions': row['natural']['effective'].get('extensions'),
             'wrong_extension_hits': row['natural']['wrong_extension_hits'],
             'hit@1': row['metrics']['hit@1'], 'hit@5': row['metrics']['hit@5']}
            for row in rows if 'matched_lease_control' in row['tags']]


def generate(db, suite, suite_root, out, run_id):
    queries = {q['id']:q for q in suite['queries']}
    path_to_id = {str((suite_root / a['path']).resolve()):a['id'] for a in suite['assets']}
    rows = []
    run = db.execute('SELECT status,indexing_ms,info_json FROM runs WHERE id=?',(run_id,)).fetchone()
    run_info = json.loads(run[2])
    natural = suite.get('suite_id') == 'snapx-natural-v1'
    index_ids = index_asset_ids(run_info.get('index_path'), path_to_id) if natural else {}
    for qid, rep, cache, status, latency, error, reply in db.execute('SELECT query_id,repetition,cache_condition,status,latency_ms,error,reply_json FROM results WHERE run_id=? ORDER BY repetition,query_id', (run_id,)):
        q = queries[qid]
        response = json.loads(reply) if reply else {}
        hits = response.get('hits', [])
        row = {'query_id':qid, 'query_text':q['text'], 'intent_id':q['intent_id'], 'language':q['language'],
               'track':q['track'], 'tags':q.get('tags',[]), 'behavior':q['behavior'], 'repetition':rep,
               'cache_condition':cache, 'status':status, 'error':error, 'latency_ms':latency, 'hits':hits,
               'strong':response.get('strong'), 'metrics':calculate(q,hits if status == 'ok' else [],path_to_id),
               'split':q.get('split'), 'persona':q.get('persona'), 'source_family_id':q.get('source_family_id'),
               'decision_trace':response.get('decision_trace')}
        if natural:
            row['expected_outcome'] = q['expected_outcome']
            row['natural'] = natural_metrics.score(q, response, status, suite_root, path_to_id, index_ids)
        rows.append(row)
    groups = {'all': summarize(rows)}
    for dimension in ('language','track','cache_condition','split','persona','expected_outcome'):
        for val in sorted({r[dimension] for r in rows if r.get(dimension) is not None}):
            groups[dimension+':'+val] = summarize([r for r in rows if r[dimension] == val])
    for language, track in sorted({(r['language'], r['track']) for r in rows}):
        groups['language:'+language+'|track:'+track] = summarize([r for r in rows if r['language'] == language and r['track'] == track])
    for tag in sorted({t for r in rows for t in r['tags']}):
        groups['tag:'+tag] = summarize([r for r in rows if tag in r['tags']])
    paired = paired_languages(rows)
    report = {'run_id':run_id, 'run_status':run[0], 'indexing_ms':run[1], 'run_info':run_info, 'method':'Strict file metrics use grades 2–3 and deduplicate assets within top 10; graded nDCG uses all positive grades. Failed attempted answerable samples count as zero; completed-only metrics are also shown. Localization requires interval IoU >= 0.5; overlap and start-point tolerance (1 second for time, exact page) are separate. Point-only gold does not establish temporal IoU for a non-point prediction. Ambiguous queries are excluded from retrieval scoring. Latency includes JSONL IPC; caches are not flushed. No retries.', 'slices':groups, 'paired_language':paired, 'results':rows}
    if natural:
        report['matched_lease_controls'] = control_cells(rows)
        report['suite_provenance'] = suite.get('provenance')
        report['judgment_revision'] = suite.get('judgment_revision')
    scoring_sources = Path(__file__).read_bytes()
    if natural:
        scoring_sources += Path(natural_metrics.__file__).read_bytes()
    report['scoring_provenance'] = {'version': 2, 'source_sha256': hashlib.sha256(scoring_sources).hexdigest(),
                                    'precision': 'Distinct relevant assets / number of returned top-five rows; duplicate positives count once.',
                                    'precision_fixed': 'Distinct relevant assets in the top five / five.',
                                    'recomputed_from': 'Immutable stored raw hits in runs.sqlite; run_info retains inference-time source fingerprints.'}
    out = Path(out)
    (out/'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    with (out/'report.csv').open('w', newline='', encoding='utf-8') as f:
        cols = ['slice'] + list(groups['all'])
        w = csv.DictWriter(f, fieldnames=cols); w.writeheader()
        for key, value in groups.items(): w.writerow({'slice':key, **value})
    headings = ['slice'] + list(groups['all'])
    table = '<tr>' + ''.join('<th>'+html.escape(x)+'</th>' for x in headings) + '</tr>'
    for key, value in groups.items():
        table += '<tr>' + ''.join('<td>'+html.escape(str(x if x is not None else '—'))+'</td>' for x in [key]+[value.get(k) for k in headings[1:]]) + '</tr>'
    details = ''.join('<tr><td>'+html.escape(r['query_id'])+'</td><td dir="auto">'+html.escape(r['query_text'])+'</td><td>'+html.escape(r['language'])+'</td><td>'+html.escape(r['track'])+'</td><td>'+html.escape(r['status'])+'</td><td>'+html.escape(str(r['latency_ms'] if r['latency_ms'] is not None else '—'))+'</td><td>'+html.escape(str(len(r['hits'])))+'</td></tr>' for r in rows)
    summary = ''.join('<tr><th>'+html.escape(label)+'</th><td>'+html.escape(value)+'</td></tr>' for label, value in summary_fields(report))
    summary_html = '<h2>Summary</h2><table>'+summary+'</table><p>Hit ratios use answerable samples; failed searches count as misses. The controlled synthetic suite is a regression benchmark, not a measure of production accuracy.</p>' if summary else ''
    controls_html = ''
    if natural:
        controls = report['matched_lease_controls']
        controls_html = '<h2>Matched lease controls</h2><table><tr><th>Language</th><th>Query</th><th>Applied formats</th><th>Wrong-format hits</th><th>Hit@1</th><th>Hit@5</th></tr>'
        for cell in controls:
            values = [cell['language'], cell['query'], cell['effective_extensions']['observed'],
                      cell['wrong_extension_hits'], cell['hit@1'], cell['hit@5']]
            controls_html += '<tr>' + ''.join('<td dir="auto">' + html.escape(str(value)) + '</td>' for value in values) + '</tr>'
        controls_html += '</table>'
    (out/'report.html').write_text('<!doctype html><html lang="en"><meta charset="utf-8"><title>Snapx benchmark</title><style>body{font:16px system-ui;margin:2em}table{border-collapse:collapse}td,th{border:1px solid #bbb;padding:.4em;text-align:start}th{background:#eee}code{unicode-bidi:plaintext}</style><h1>Snapx benchmark</h1>'+summary_html+'<p>'+html.escape(report['method'])+'</p><p>Paired intents: '+str(paired['pairs'])+' EN/AR; pairwise differences: <code>'+html.escape(json.dumps(paired['comparisons']))+'</code></p><h2>Run and ingestion coverage</h2><pre dir="auto">'+html.escape(json.dumps(report['run_info'],ensure_ascii=False,indent=2))+'</pre>'+controls_html+'<div style="overflow:auto"><table>'+table+'</table></div><h2>Queries</h2><div style="overflow:auto"><table><tr><th>ID</th><th>Query</th><th>Language</th><th>Track</th><th>Status</th><th>Latency ms</th><th>Visible hits</th></tr>'+details+'</table></div></html>', encoding='utf-8')
    return report
