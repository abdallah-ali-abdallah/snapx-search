"""Analyze saved benchmark results by query and target-content language, offline."""
import argparse
import hashlib
import html
import json
import random
import sqlite3
import sys
from collections import defaultdict
from pathlib import Path

if __package__ in (None, ''):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from scripts.bench.report import language_pairs


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def target_scores(hits, relevant_paths):
    """Other-language results retain their positions and consume rank slots."""
    relevant = set(relevant_paths)
    if not relevant:
        return None
    ranked = [str(Path(h.get('path', '')).resolve()) for h in hits[:10]]
    found = set(ranked) & relevant
    return {'hit@1': float(any(p in relevant for p in ranked[:1])),
            'hit@5': float(any(p in relevant for p in ranked[:5])),
            'recall@10': len(found) / len(relevant)}


def cluster_interval(families, draws=2000, seed=4812):
    """Sample source families with replacement; values are one per intent."""
    clusters = [list(values) for _, values in sorted(families.items()) if values]
    if not clusters:
        return None
    rng = random.Random(seed)
    samples = []
    for _ in range(draws):
        selected = [clusters[rng.randrange(len(clusters))] for _ in clusters]
        flat = [v for group in selected for v in group]
        samples.append(sum(flat)/len(flat))
    samples.sort()
    return {'low':samples[int(.025*(draws-1))], 'high':samples[int(.975*(draws-1))],
            'clusters':len(clusters), 'intents':sum(map(len,clusters)), 'draws':draws, 'seed':seed}


def aggregate(rows):
    if not rows:
        return {'samples':0,'hit@1':None,'hit@5':None,'recall@10':None}
    return {'samples':len(rows), **{k:sum(r[k] for r in rows)/len(rows) for k in ('hit@1','hit@5','recall@10')}}


def generate(run):
    run = Path(run).resolve()
    report_path = run/'report.json'
    original = report_path.read_bytes()
    report = json.loads(original)
    db = sqlite3.connect((run/'corpus.sqlite').as_uri()+'?mode=ro', uri=True)
    try:
        metadata = {k:json.loads(v) for k,v in db.execute('SELECT key,value FROM metadata')}
        assets = {row[0]:{'path':row[1], 'language':row[2], 'family_id':row[3]} for row in db.execute('SELECT id,path,language,family_id FROM assets')}
        queries = {q['id']:q for (raw,) in db.execute('SELECT raw_json FROM queries') for q in [json.loads(raw)]}
    finally:
        db.close()
    suite_root = Path(report['run_info']['suite_root']).resolve()
    paths = {aid:str((suite_root / a['path']).resolve()) for aid,a in assets.items()}
    rows, inspector = [], []
    intent_trials = defaultdict(lambda:defaultdict(list))
    family_for_intent = {}
    target_languages = sorted({a['language'] for a in assets.values() if a['language']})
    for record in report['results']:
        q = queries[record['query_id']]
        family = q.get('source_family_id')
        if not family:
            family = next((assets[r['asset_id']]['family_id'] for r in q['qrels'] if r['asset_id'] in assets), None)
        # Never invent shared clusters when the family is absent.
        family = family or 'unknown-intent:'+q['intent_id']
        family_for_intent[q['intent_id']] = family
        if q['behavior'] != 'retrieve':
            continue
        score = record.get('metrics') or {}
        intent_trials[q['intent_id']][q['language']].append(float(score.get('hit@5') or 0))
        actual = record.get('hits', []) if record['status'] == 'ok' else []
        for target in target_languages:
            relevant = [paths[r['asset_id']] for r in q['qrels'] if r['grade'] >= 2 and r['asset_id'] in assets and assets[r['asset_id']]['language'] == target]
            metrics = target_scores(actual, relevant)
            if metrics is None:
                continue
            row = {'query_id':q['id'],'intent_id':q['intent_id'],'family_id':family,
                   'query_language':q['language'],'target_language':target,'track':q['track'],
                   'repetition':record['repetition'],'status':record['status'],**metrics}
            rows.append(row)
            if not metrics['hit@5']:
                inspector.append({**row,'query_text':q['text'],'expected_paths':relevant,
                                  'actual_paths':[h.get('path') for h in record.get('hits',[])[:10]],'error':record.get('error')})
    groups = {}
    for qlang, target, track in sorted({(r['query_language'],r['target_language'],r['track']) for r in rows}):
        groups[f'{qlang} → {target} | {track}'] = aggregate([r for r in rows if (r['query_language'],r['target_language'],r['track']) == (qlang,target,track)])
    for qlang, target in sorted({(r['query_language'],r['target_language']) for r in rows}):
        groups[f'{qlang} → {target} | all tracks'] = aggregate([r for r in rows if (r['query_language'],r['target_language']) == (qlang,target)])
    overall_families = defaultdict(list)
    paired_families = {f'{second}_minus_{first}': defaultdict(list)
                       for first, second in language_pairs(q['language'] for q in queries.values())}
    for intent, langs in intent_trials.items():
        # Each intent gets one value: average repetitions within language, then languages.
        means = {lang:sum(vals)/len(vals) for lang,vals in langs.items() if vals}
        overall_families[family_for_intent[intent]].append(sum(means.values())/len(means))
        for first, second in language_pairs(means):
            paired_families[f'{second}_minus_{first}'][family_for_intent[intent]].append(means[second]-means[first])
    pair_intervals = {f'paired_{key}_hit@5': cluster_interval(groups) for key, groups in paired_families.items()}
    pair_intervals.setdefault('paired_ar_minus_en_hit@5', None)
    all_families = {q.get('source_family_id') or next((assets[r['asset_id']]['family_id'] for r in q.get('qrels',[]) if r['asset_id'] in assets),None) for q in queries.values()}
    result = {'source_report_sha256':hashlib.sha256(original).hexdigest(), 'analysis_source_sha256':sha256(Path(__file__)),
              'run_id':report['run_id'], 'run_status':report['run_status'], 'dataset_metadata':metadata,
              'independence':{'distinct_intents':len({q['intent_id'] for q in queries.values()}),
                              'distinct_known_source_families':len(all_families-{None}),
                              'missing_family_queries':sum(not q.get('source_family_id') and not any(r['asset_id'] in assets and assets[r['asset_id']]['family_id'] for r in q.get('qrels',[])) for q in queries.values()),
                              'result_samples':len(report['results']), 'repetitions_are_independent':False},
              'method':'Strict relevance is grade >= 2. Rank positions come from the original full hit list, including other languages. Failures count as zero for attempted answerable queries. Bootstrap resamples source families and averages repeated trials within intent and language; intervals describe this synthetic suite, not a representative population.',
              'original_baseline':{k:v for k,v in report['slices'].items() if k == 'all' or k.startswith('language:') or k.startswith('track:')},
              'target_language_slices':groups, 'target_language_results':rows,
              'confidence_intervals':{'overall_hit@5':cluster_interval(overall_families), **pair_intervals},
              'failures':inspector}
    (run/'analysis.json').write_text(json.dumps(result,ensure_ascii=False,indent=2),encoding='utf-8')
    esc = lambda v: html.escape(str(v))
    def table(values):
        return '<table><tr><th>Slice</th><th>N</th><th>Hit@1</th><th>Hit@5</th><th>Recall@10</th></tr>'+''.join('<tr><th>'+esc(k)+'</th>'+''.join('<td>'+esc(round(v[x],4) if isinstance(v.get(x),float) else v.get(x,'—'))+'</td>' for x in ('samples','hit@1','hit@5','recall@10'))+'</tr>' for k,v in values.items())+'</table>'
    original_slices = {k:v for k,v in result['original_baseline'].items() if '|' not in k}
    failures = ''.join('<details><summary>'+esc(x['query_id'])+' · '+esc(x['query_language'])+' → '+esc(x['target_language'])+' · '+esc(x['track'])+' · '+esc(x['status'])+'</summary><p dir="auto">'+esc(x['query_text'])+'</p><p>Expected paths:</p><pre>'+esc('\n'.join(x['expected_paths']))+'</pre><p>Actual ranked paths:</p><pre>'+esc('\n'.join(str(p) for p in x['actual_paths']) or '(none)')+'</pre><p>'+esc(x.get('error') or '')+'</p></details>' for x in inspector)
    baseline = result['original_baseline']['all']
    summary = {k:baseline.get(k) for k in ('samples','completed','errors','timeouts','no_answer_samples','no_answer_false_positive_rate','p50_ms','p95_ms')}
    document = '<!doctype html><html lang="en"><meta charset="utf-8"><title>Snapx post-run analysis</title><style>body{font:16px system-ui;margin:2em;max-width:1100px}table{border-collapse:collapse;margin:1em 0}td,th{border:1px solid #bbb;padding:.4em;text-align:start}th{background:#eee}pre{white-space:pre-wrap;overflow-wrap:anywhere}details{padding:.4em;border-bottom:1px solid #ddd}</style><h1>Snapx post-run analysis</h1><p>'+esc(result['method'])+'</p><p>'+esc(metadata.get('description',''))+'</p><p>Independent units: '+esc(json.dumps(result['independence']))+'</p><p>Family-cluster bootstrap 95% intervals: '+esc(json.dumps(result['confidence_intervals']))+'</p><h2>Baseline</h2>'+table(original_slices)+'<h2>Query language → target content language</h2>'+table(groups)+'<h2>Failures: expected and returned paths</h2>'+failures+'</html>'
    (run/'analysis.html').write_text(document,encoding='utf-8')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run',required=True,type=Path)
    args = parser.parse_args()
    result = generate(args.run)
    print('Analysis written to', args.run/'analysis.html', 'for run', result['run_id'])


if __name__ == '__main__':
    main()
