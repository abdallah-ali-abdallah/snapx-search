"""Development-only replay of a selector's measured choices; never new inference.

Reconstructs each pre-selection ranking from the matching deterministic rules
run. This is for threshold selection, not a new measured latency experiment.
The selected policy must subsequently run live on validation and held-out test.
"""
import argparse
import json
from pathlib import Path
from scripts.bench import report


def grid(rules_path, candidate_paths):
    rules = json.loads(Path(rules_path).read_text())
    if rules['run_info']['evaluation_split'] != 'dev':
        raise ValueError('calibration accepts development data only')
    original = {r['query_id']: r for r in rules['results']}
    root = Path(rules['run_info']['suite_root'])
    suite = json.loads((root / 'suite.json').read_text())
    queries = {q['id']: q for q in suite['queries']}
    paths = {str((root / a['path']).resolve()): a['id'] for a in suite['assets']}
    rows = []
    for candidate_path in candidate_paths:
        data = json.loads(Path(candidate_path).read_text())
        if (data['run_info']['evaluation_split'] != 'dev' or
                data['run_info']['suite_sha256'] != rules['run_info']['suite_sha256'] or
                {r['query_id'] for r in data['results']} != set(original)):
            raise ValueError('calibration requires the identical frozen development set')
        for threshold in (0., .25, .5, .7, .85, .95, 1.01):
            evaluated = []
            for sample in data['results']:
                hits = original[sample['query_id']]['hits']
                trace = sample.get('decision_trace') or {}
                decisions = trace.get('rerank', {}).get('decisions', [])
                native = (trace.get('native') or {}).get('refinement', {}).get('selection')
                if native:
                    decisions = [native]
                if decisions:
                    d = decisions[0]
                    if d.get('confidence') is not None and d['confidence'] >= threshold:
                        if d['choice'] == 'none':
                            hits = []
                        else:
                            i = int(d['choice'][1:])
                            hits = [hits[i]] + [h for j, h in enumerate(hits) if j != i]
                evaluated.append(dict(sample, hits=hits, metrics=report.calculate(queries[sample['query_id']], hits, paths)))
            summary = report.summarize(evaluated)
            rows.append({'model': data['run_info']['system']['decision']['model'],
                         'threshold': threshold, 'source_report': str(Path(candidate_path).resolve()),
                         'hit@1': summary['hit@1'], 'hit@5': summary['hit@5'],
                         'no_answer_false_positive_rate': summary['no_answer_false_positive_rate'],
                         'utility': .5 * summary['hit@1'] + .25 * summary['hit@5'] +
                                    .25 * (1 - summary['no_answer_false_positive_rate'])})
    return {'method': 'Development replay only; one common confidence threshold gates promotion and abstention. No latency estimate or held-out quality claim.',
            'baseline_hit@5': rules['slices']['all']['hit@5'], 'grid': rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rules', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('reports', nargs='+', type=Path)
    args = parser.parse_args()
    value = grid(args.rules, args.reports)
    args.out.write_text(json.dumps(value, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
