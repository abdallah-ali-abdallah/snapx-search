"""Compare compatible benchmark reports with paired source-family uncertainty.

Usage: python -m scripts.bench.compare BASELINE/report.json CANDIDATE/report.json --out DIR
"""
import argparse
import csv
from contextlib import closing
from datetime import datetime
import html
import json
import math
from pathlib import Path
import random
import sqlite3
import statistics

METRICS = ('hit@1', 'hit@5', 'hit@10', 'recall@10', 'mrr@10', 'ndcg@10', 'hard_negative@5', 'precision@5', 'localized_hit@5')


def _corpus(report_path):
    dbpath = report_path.parent / 'corpus.sqlite'
    if not dbpath.is_file():
        raise ValueError(f'missing corpus database: {dbpath}')
    with closing(sqlite3.connect(f'file:{dbpath}?mode=ro', uri=True)) as db:
        rows = db.execute('SELECT id,raw_json FROM queries ORDER BY id').fetchall()
        assets = db.execute('SELECT id,raw_json FROM assets ORDER BY id').fetchall()
        qrels = db.execute('SELECT query_id,asset_id,grade,locator FROM qrels ORDER BY 1,2,3,4').fetchall()
    return ({qid: json.loads(raw) for qid, raw in rows}, [(i, json.loads(raw)) for i, raw in assets], qrels)


def _key(row):
    return (row['query_id'], row.get('repetition', 0))


def _mean(vals):
    vals = [v for v in vals if isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v)]
    return statistics.mean(vals) if vals else None


def _metric(row, metric):
    if row.get('behavior') != 'retrieve':
        return None
    value = (row.get('metrics') or {}).get(metric)
    if value is None and row.get('status') != 'ok' and metric != 'localized_hit@5':
        return 0.0
    return value


def _bootstrap(pairs, metric, seed=42, draws=2000):
    families = {}
    for family, a, b in pairs:
        x, y = _metric(a, metric), _metric(b, metric)
        if isinstance(x, (int, float)) and isinstance(y, (int, float)):
            families.setdefault(family, []).append(y - x)
    if not families:
        return None
    # Cluster resampling: sample whole families and retain all observations within each.
    clusters = list(families.values())
    rng = random.Random(seed)
    values = []
    for _ in range(draws):
        sample = [rng.choice(clusters) for _ in clusters]
        values.append(sum(sum(c) for c in sample) / sum(map(len, sample)))
    values.sort()
    return {'difference': sum(sum(c) for c in clusters) / sum(map(len, clusters)),
            'low': values[int(.025 * (draws-1))], 'high': values[int(.975 * (draws-1))],
            'families': len(clusters), 'samples': sum(map(len, clusters)), 'draws': draws, 'seed': seed}


def _decisions(row):
    trace = row.get('decision_trace')
    if not isinstance(trace, dict):
        return []
    parts = []
    plan = trace.get('plan')
    if isinstance(plan, dict) and isinstance(plan.get('protocol'), dict):
        protocol = dict(plan['protocol'])
        protocol['client_ms'] = plan.get('timings', {}).get('model_client_ms')
        protocol['model_failed'] = any(x.get('field') == 'model' for x in plan.get('unresolved', []) if isinstance(x, dict))
        parts.append(protocol)
    rerank = trace.get('rerank')
    if isinstance(rerank, dict):
        parts.append(rerank)
    # Model-first routers store their aggregate status/selection stage here.
    # Its nested selection request_count/usage are already in this parent.
    refinement = trace.get('refinement')
    if isinstance(refinement, dict):
        parts.append(refinement)
    native = trace.get('native')
    if isinstance(native, dict):
        for name in ('plan', 'refinement'):
            if isinstance(native.get(name), dict):
                obj = native[name]
                parts.append(obj.get('trace', obj) if isinstance(obj.get('trace', obj), dict) else obj)
        for name in ('plan_error', 'refinement_error', 'configuration_error'):
            if native.get(name):
                detail = native[name] if isinstance(native[name], dict) else {}
                parts.append({'model_failed': True, 'call_count_unknown': detail.get('request_count_observed') is None, 'request_count_attempted': detail.get('request_count_attempted'), 'client_ms': detail.get('client_ms')})
    return parts or ([trace] if 'request_count' in trace else [])


def _usage(parts, key):
    values = []
    for part in parts:
        usages = part.get('usage')
        if isinstance(usages, dict): usages = [usages]
        if isinstance(usages, list):
            values.extend(u[key] for u in usages if isinstance(u, dict) and isinstance(u.get(key), (int, float)))
    return sum(values) if values else None


def _same_bounds(a, b):
    if set(a) != set(b):
        return False
    def equivalent(left, right):
        if left == right:
            return True
        if not isinstance(left, str) or not isinstance(right, str):
            return False
        try:
            x, y = datetime.fromisoformat(left.replace('Z', '+00:00')), datetime.fromisoformat(right.replace('Z', '+00:00'))
            return x.tzinfo is not None and y.tzinfo is not None and x == y
        except ValueError:
            return False
    return all(equivalent(a[k], b[k]) for k in a)


def planner_diagnostics(rows, queries):
    """Posthoc gold-plan evaluation; no gold fields are passed to a model."""
    count = {'with_gold_and_plan': 0, 'gold_modified': 0, 'predicted_modified': 0,
             'modified_tp': 0, 'false_added_modified': 0, 'gold_no_modified': 0,
             'exact_modified_bounds': 0, 'kinds_gold': 0, 'kinds_exact': 0,
             'status_candidates': 0, 'status_correct': 0, 'model_errors': 0}
    bins = [{'range': f'{i/5:.1f}–{(i+1)/5:.1f}', 'n': 0, 'correct': 0, 'confidence_sum': 0.0} for i in range(5)]
    for row in rows:
        q = queries.get(row.get('query_id'), {})
        gold = q.get('gold_plan')
        trace = row.get('decision_trace', {})
        native = trace.get('native', {}) if isinstance(trace, dict) else {}
        plan = trace.get('plan') if isinstance(trace, dict) else None
        if plan is None and isinstance(native, dict):
            plan = native.get('plan')
        if isinstance(native, dict) and native.get('plan_error'):
            count['model_errors'] += 1
        if not isinstance(gold, dict) or not isinstance(plan, dict):
            continue
        count['with_gold_and_plan'] += 1
        internal = plan.get('trace', plan) if isinstance(plan.get('trace', plan), dict) else plan
        if any(u.get('field') == 'model' for u in internal.get('unresolved', []) if isinstance(u, dict)):
            count['model_errors'] += 1
        wire = gold.get('wire')
        request = plan.get('request')
        if isinstance(wire, dict) and isinstance(request, dict):
            expected = wire.get('filters', {}).get('modified') if isinstance(wire.get('filters', {}), dict) else None
            predicted = request.get('filters', {}).get('modified') if isinstance(request.get('filters', {}), dict) else None
            has_gold, has_pred = isinstance(expected, dict), isinstance(predicted, dict)
            count['gold_modified'] += has_gold
            count['gold_no_modified'] += not has_gold
            count['predicted_modified'] += has_pred
            count['modified_tp'] += has_gold and has_pred
            count['false_added_modified'] += not has_gold and has_pred
            count['exact_modified_bounds'] += has_gold and has_pred and _same_bounds(expected, predicted)
            if isinstance(wire.get('kinds'), list):
                count['kinds_gold'] += 1
                predicted_kinds = request.get('kinds')
                count['kinds_exact'] += isinstance(predicted_kinds, list) and set(predicted_kinds) == set(wire['kinds'])
        if 'status' in gold:
            decision = next((d for d in internal.get('decisions', []) if isinstance(d, dict) and d.get('field') == 'status' and 'candidate' in d), None)
            if decision is None:
                candidate = internal.get('candidates', {}).get('required_status') if isinstance(internal.get('candidates'), dict) else None
                if isinstance(candidate, dict) and 'value' in candidate:
                    decision = {'candidate': candidate['value'], 'confidence': candidate.get('confidence')}
            if decision:
                expected_status = gold['status'] if gold['status'] is not None else 'unspecified'
                correct = decision['candidate'] == expected_status
                count['status_candidates'] += 1; count['status_correct'] += correct
                confidence = decision.get('confidence')
                if type(confidence) in (int, float) and math.isfinite(confidence) and 0 <= confidence <= 1:
                    b = bins[min(4, int(confidence * 5))]
                    b['n'] += 1; b['correct'] += correct; b['confidence_sum'] += confidence
    def ratio(a, b):
        return a / b if b else None
    count.update(modified_precision=ratio(count['modified_tp'], count['predicted_modified']),
                 modified_recall=ratio(count['modified_tp'], count['gold_modified']),
                 false_added_modified_rate=ratio(count['false_added_modified'], count['gold_no_modified']),
                 exact_bounds_recall=ratio(count['exact_modified_bounds'], count['gold_modified']),
                 exact_bounds_given_prediction=ratio(count['exact_modified_bounds'], count['modified_tp']),
                 kinds_exact_accuracy=ratio(count['kinds_exact'], count['kinds_gold']),
                 status_candidate_accuracy=ratio(count['status_correct'], count['status_candidates']))
    for b in bins:
        b['accuracy'] = ratio(b['correct'], b['n'])
        b['mean_confidence'] = ratio(b.pop('confidence_sum'), b['n'])
    count['status_confidence_bins'] = bins
    return count


def _summary(rows):
    valid = [r for r in rows if r.get('status') == 'ok']
    retrieval = [r for r in rows if r.get('behavior') == 'retrieve']
    noans = [r for r in valid if r.get('behavior') == 'no_answer']
    answered = [r for r in retrieval if r.get('status') == 'ok' and r.get('hits')]
    parts = [part for row in rows for part in _decisions(row)]
    latencies = sorted(v for r in valid for v in [r.get('decision_trace', {}).get('end_to_end_ms', r.get('latency_ms')) if isinstance(r.get('decision_trace'), dict) else r.get('latency_ms')] if isinstance(v, (int, float)) and math.isfinite(v))
    out = {'samples': len(rows), 'errors': len(rows)-len(valid), 'answerable': len(retrieval),
           'answered': len(answered), 'abstained': sum(r.get('status') == 'ok' and not r.get('hits') for r in retrieval),
           'no_answer_samples': len(noans), 'no_answer_false_positive_rate': _mean([float(bool(r.get('hits'))) for r in noans]),
           'answerable_abstention_rate': _mean([float(not bool(r.get('hits'))) for r in retrieval if r.get('status') == 'ok']),
           'latency_ms_mean': _mean(latencies), 'latency_p50_ms': statistics.median(latencies) if latencies else None, 'latency_p95_ms': latencies[math.ceil(.95 * len(latencies))-1] if latencies else None,
           'model_fallbacks': sum(bool(p.get('model_failed')) or p.get('status') == 'fallback' for p in parts) if parts else None,
           'model_calls_unknown_events': sum(bool(p.get('call_count_unknown')) for p in parts) if parts else None,
           'model_attempted_calls_on_error': sum(p.get('request_count_attempted') or 0 for p in parts) if parts else None,
           'model_requests': sum(part.get('request_count', part.get('calls', 0)) for part in parts) if parts else None,
           'decision_latency_ms_mean': _mean([part.get('client_ms') for part in parts]),
           'model_input_tokens': _usage(parts, 'input_tokens'), 'model_output_tokens': _usage(parts, 'output_tokens'),
           'model_usage_records': sum(1 for p in parts for u in ([p.get('usage')] if isinstance(p.get('usage'), dict) else p.get('usage', []) if isinstance(p.get('usage'), list) else []) if isinstance(u, dict)) if parts else None}
    for metric in METRICS:
        out[metric] = _mean([_metric(r, metric) for r in retrieval])
        out['answered_only_' + metric] = _mean([_metric(r, metric) for r in answered])
    return out


def _load_pairs(baseline_path, candidate_path, split=None):
    paths = [Path(baseline_path).resolve(), Path(candidate_path).resolve()]
    docs = [json.loads(p.read_text(encoding='utf-8')) for p in paths]
    hashes = [d.get('run_info', {}).get('suite_sha256') for d in docs]
    if not hashes[0] or hashes[0] != hashes[1]:
        raise ValueError('suite hashes differ or are missing')
    scoring = [d.get('scoring_provenance', {}) for d in docs]
    scorer_ids = [(p.get('version'), p.get('source_sha256')) for p in scoring]
    if not all(scorer_ids[0]) or scorer_ids[0] != scorer_ids[1]:
        raise ValueError('scoring provenance differs or is missing')
    corpora = [_corpus(p) for p in paths]
    if corpora[0] != corpora[1]:
        raise ValueError('corpus contents, context or qrels differ')
    queries = corpora[0][0]
    maps = []
    for doc in docs:
        rows = doc['results']
        m = {_key(r): r for r in rows}
        if len(m) != len(rows):
            raise ValueError('duplicate query/repetition')
        maps.append(m)
    if split is not None:
        ids = {qid for qid, q in queries.items() if q.get('split', q.get('context', {}).get('split')) == split}
        if not ids:
            raise ValueError('split missing or empty in corpus')
        maps = [{k: v for k, v in m.items() if k[0] in ids} for m in maps]
    else:
        ids = set(queries)
    if set(maps[0]) != set(maps[1]) or {key[0] for key in maps[0]} != ids:
        raise ValueError('query IDs or repetitions differ from corpus or selected split')
    pairs = []
    for key in sorted(maps[0]):
        a, b = maps[0][key], maps[1][key]
        q = queries[key[0]]
        for field, source in [('query_text', 'text'), ('language', 'language'), ('track', 'track'), ('behavior', 'behavior'), ('intent_id', 'intent_id')]:
            if a.get(field) != b.get(field) or a.get(field) != q.get(source):
                raise ValueError(f'query metadata mismatch: {key} {field}')
        for field in ('tags', 'persona', 'split', 'source_family_id'):
            if field in q and (a.get(field) != q[field] or b.get(field) != q[field]):
                raise ValueError(f'query metadata mismatch: {key} {field}')
        family = q.get('source_family_id') or q.get('family_id') or q.get('intent_id')
        if not family:
            raise ValueError('missing source family or intent ID')
        pairs.append((family, a, b))
    return paths, docs, hashes, queries, pairs


def compare(baseline_path, candidate_path, out, split=None):
    paths, docs, hashes, queries, pairs = _load_pairs(baseline_path, candidate_path, split)
    slices = {'all': pairs}
    for dim in ('language', 'track'):
        for val in sorted({a.get(dim) for _, a, _ in pairs if a.get(dim) is not None}):
            slices[dim + ':' + str(val)] = [p for p in pairs if p[1].get(dim) == val]
    for tag in sorted({t for _, a, _ in pairs for t in a.get('tags', [])}):
        slices['tag:' + tag] = [p for p in pairs if tag in p[1].get('tags', [])]
    summaries = {name: {'baseline': _summary([p[1] for p in ps]), 'candidate': _summary([p[2] for p in ps]),
                         'paired_ci': {m: _bootstrap(ps, m) for m in METRICS}} for name, ps in slices.items()}
    cases = []
    for family, a, b in pairs:
        x, y = _metric(a, 'hit@5'), _metric(b, 'hit@5')
        if x is not None and y is not None and x != y:
            cases.append({'query_id': a['query_id'], 'repetition': a.get('repetition', 0), 'family': family,
                          'query': a.get('query_text'), 'baseline_hit@5': x, 'candidate_hit@5': y,
                          'change': 'improved' if y > x else 'regressed'})
    diagnostics = {name: {'baseline': planner_diagnostics([p[1] for p in ps], queries), 'candidate': planner_diagnostics([p[2] for p in ps], queries)} for name, ps in slices.items()}
    result = {'planner_diagnostics': diagnostics, 'suite_sha256': hashes[0], 'split': split, 'inputs': [str(p) for p in paths],
              'labels': [d.get('run_info', {}).get('system', {}) for d in docs], 'slices': summaries, 'cases': cases,
              'method': 'Paired cluster bootstrap resamples source families, 2,000 draws, seed 42. Primary quality includes failed answerable queries as represented in input metrics. Answered-only excludes empty responses and errors. Precision@5 divides relevant returned hits by the number of hits returned within five; duplicate positives count once. hard-negative@5 is any explicitly judged grade-0 hit, with failures counting zero. No-answer FP is any returned hit on completed no-answer queries; answerable abstention excludes errors. Latency uses recorded total query latency; unsupported cost fields are not inferred.'}
    out = Path(out); out.mkdir(parents=True, exist_ok=True)
    (out/'comparison.json').write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
    with (out/'summary.csv').open('w', newline='', encoding='utf-8') as f:
        fields = ['slice', 'system'] + list(summaries['all']['baseline'])
        writer = csv.DictWriter(f, fieldnames=fields); writer.writeheader()
        for name, entry in summaries.items():
            for label in ('baseline', 'candidate'):
                writer.writerow({'slice': name, 'system': label, **entry[label]})
    _html(result, out/'compare.html')
    return result


def _html(result, path):
    esc = lambda x: html.escape(str(x))
    slices = result['slices']
    chosen = [k for k in slices if k == 'all' or k.startswith(('language:', 'track:'))]
    # Inline SVG has no network dependencies and includes accessible numeric titles.
    chart = ['<svg viewBox="0 0 700 %d" role="img" aria-label="Hit at five by slice">' % (len(chosen)*55+40)]
    for i, key in enumerate(chosen):
        y = i*55+25
        chart.append(f'<text x="0" y="{y+12}">{esc(key)}</text>')
        for j, name in enumerate(('baseline', 'candidate')):
            value = slices[key][name]['hit@5']
            if value is not None:
                chart.append(f'<rect x="170" y="{y+j*18}" width="{max(0,min(1,value))*400:.1f}" height="15" fill="{["#3679a9", "#db8b27"][j]}"><title>{esc(name)}: {value:.3f}</title></rect>')
                chart.append(f'<text x="{175+max(0,min(1,value))*400:.1f}" y="{y+j*18+12}">{value:.3f}</text>')
    chart.append('</svg>')
    rows = []
    for key, data in slices.items():
        a, b = data['baseline'], data['candidate']; ci = data['paired_ci']['hit@5']
        fmt = lambda v: '—' if v is None else (f'{v:.3f}' if isinstance(v, float) else str(v))
        interval = '—' if ci is None else f"{ci['difference']:+.3f} [{ci['low']:+.3f}, {ci['high']:+.3f}] (n={ci['families']} families)"
        rows.append('<tr>' + ''.join('<td>'+esc(fmt(v))+'</td>' for v in (key,a['samples'],a['hit@5'],b['hit@5'],interval,a['latency_ms_mean'],b['latency_ms_mean'],a['no_answer_false_positive_rate'],b['no_answer_false_positive_rate'],a['answerable_abstention_rate'],b['answerable_abstention_rate']))+'</tr>')
    all_data = slices['all']
    pareto = ['<svg viewBox="0 0 650 240" role="img" aria-label="Quality and latency"><line x1="70" y1="200" x2="600" y2="200" stroke="black"/><line x1="70" y1="20" x2="70" y2="200" stroke="black"/><text x="250" y="230">Mean latency (ms)</text><text x="5" y="20">Hit@5</text>']
    limit = max([all_data[n]['latency_ms_mean'] or 0 for n in ('baseline','candidate')] + [1])
    for n, color in (('baseline','#3679a9'),('candidate','#db8b27')):
        latency, quality = all_data[n]['latency_ms_mean'], all_data[n]['hit@5']
        if latency is not None and quality is not None:
            x, y = 70 + latency / limit * 480, 200 - quality * 160
            pareto.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="6" fill="{color}"><title>{esc(n)}: {latency:.1f} ms, Hit@5 {quality:.3f}</title></circle><text x="{x+8:.1f}" y="{y:.1f}">{esc(n)}: {latency:.1f} ms / {quality:.3f}</text>')
    pareto.append('</svg>')
    answered = ''.join('<tr><td>'+esc(n)+'</td><td>'+esc(all_data[n]['answered'])+'</td><td>'+esc(all_data[n]['answered_only_hit@5'])+'</td><td>'+esc(all_data[n]['abstained'])+'</td><td>'+esc(all_data[n]['errors'])+'</td><td>'+esc(all_data[n]['model_requests'])+'</td><td>'+esc(all_data[n]['decision_latency_ms_mean'])+'</td></tr>' for n in ('baseline','candidate'))
    cases = ''.join('<tr>'+''.join('<td>'+esc(c[k])+'</td>' for k in ('change','query_id','query','baseline_hit@5','candidate_hit@5'))+'</tr>' for c in result['cases'])
    links = ''.join('<li><a href="'+esc(Path(p).as_uri())+'">'+esc(name)+' report.json</a></li>' for p,name in zip(result['inputs'],('Baseline','Candidate')))
    path.write_text('<!doctype html><html lang="en"><meta charset="utf-8"><title>Benchmark comparison</title><style>body{font:15px system-ui;margin:2em;color:#18263b}svg{max-width:900px;width:100%;font:13px system-ui}table{border-collapse:collapse}th,td{border:1px solid #bbb;padding:.4em;text-align:left}th{background:#eef3f7}.wrap{overflow:auto}</style><h1>Benchmark comparison</h1><p>'+esc(result['method'])+'</p><p><span style="color:#3679a9">■ Baseline</span> <span style="color:#db8b27">■ Candidate</span></p>'+''.join(chart)+'<h2>Quality and latency</h2>'+''.join(pareto)+'<h2>Answered-only quality, abstention and cost</h2><table><tr><th>System</th><th>Answered</th><th>Answered Hit@5</th><th>Abstained</th><th>Errors</th><th>Model requests</th><th>Decision mean ms</th></tr>'+answered+'</table><p>None means telemetry unavailable; confidence and costs are not inferred.</p><h2>Paired quality, latency and abstention</h2><div class="wrap"><table><tr><th>Slice</th><th>N</th><th>Base Hit@5</th><th>Candidate Hit@5</th><th>Difference and 95% CI</th><th>Base ms</th><th>Candidate ms</th><th>Base no-answer FP</th><th>Candidate no-answer FP</th><th>Base abstention</th><th>Candidate abstention</th></tr>'+''.join(rows)+'</table></div><h2>Improved and regressed cases</h2><table><tr><th>Change</th><th>ID</th><th>Query</th><th>Base Hit@5</th><th>Candidate Hit@5</th></tr>'+cases+'</table><h2>Run configuration</h2><pre>'+esc(json.dumps(result['labels'],ensure_ascii=False,indent=2))+'</pre><ul>'+links+'<li><a href="comparison.json">Comparison data</a></li><li><a href="summary.csv">Summary CSV</a></li></ul></html>',encoding='utf-8')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('baseline', type=Path); p.add_argument('candidate', type=Path); p.add_argument('--out', required=True, type=Path)
    p.add_argument('--split', help='compare only the named corpus split')
    args = p.parse_args(); compare(args.baseline, args.candidate, args.out, split=args.split)


if __name__ == '__main__':
    main()
