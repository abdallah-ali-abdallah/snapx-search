"""Replay fixed decisions to isolate threshold policy; no inference or latency claim."""
import argparse
import copy
import html
import json
from pathlib import Path
from scripts.bench import report


def replay(rules_path, decisions_path, promotion, abstention):
    original = json.loads(Path(rules_path).read_text())
    predicted = json.loads(Path(decisions_path).read_text())
    if original['run_info'].get('evaluation_split') != 'dev' or predicted['run_info'].get('evaluation_split') != 'dev':
        raise ValueError('threshold fitting accepts development data only')
    if original['run_info']['suite_sha256'] != predicted['run_info']['suite_sha256']:
        raise ValueError('different frozen suites')
    before = {(r['query_id'], r['repetition']): r for r in original['results']}
    if set(before) != {(r['query_id'], r['repetition']) for r in predicted['results']}:
        raise ValueError('unmatched samples')
    root = Path(original['run_info']['suite_root'])
    suite = json.loads((root / 'suite.json').read_text())
    questions = {q['id']: q for q in suite['queries']}
    paths = {str((root / a['path']).resolve()): a['id'] for a in suite['assets']}
    rows, promoted, emptied, transitions = [], 0, 0, []
    for sample in predicted['results']:
        source = before[(sample['query_id'], sample['repetition'])]
        hits = copy.deepcopy(source['hits'])
        trace = sample.get('decision_trace') or {}
        selected = (trace.get('native') or {}).get('refinement', {}).get('selection')
        if not selected:
            choices = trace.get('rerank', {}).get('decisions', [])
            selected = choices[0] if choices else None
        action = 'preserve'
        if selected and selected.get('confidence') is not None:
            label = selected['choice']
            threshold = abstention if label == 'none' else promotion
            if selected['confidence'] >= threshold:
                if label == 'none':
                    hits = []
                    emptied += 1
                    action = 'none'
                else:
                    index = int(label[1:])
                    if not 0 <= index < min(5, len(hits)):
                        raise ValueError('choice outside original candidate pool')
                    hits = [hits[index]] + [h for i, h in enumerate(hits) if i != index]
                    promoted += 1
                    action = 'promote'
        scored = report.calculate(questions[sample['query_id']], hits, paths)
        rows.append(dict(sample, hits=hits, metrics=scored))
        transitions.append({'query_id': sample['query_id'], 'repetition': sample['repetition'],
                            'behavior': sample['behavior'], 'action': action,
                            'choice': selected, 'hit@1': scored['hit@1'] if scored else None,
                            'hit@5': scored['hit@5'] if scored else None, 'returned': len(hits)})
    summary = report.summarize(rows)
    answerable = [r for r in rows if r['behavior'] == 'retrieve' and r['status'] == 'ok']
    summary['answerable_false_abstention'] = sum(not r['hits'] for r in answerable) / len(answerable)
    return {'promotion_threshold': promotion, 'abstention_threshold': abstention,
            'summary': summary, 'promotions': promoted, 'empty_primary': emptied,
            'cases': transitions}


def build(rules_path, decisions_path, out):
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    values = [.4, .5, .55, .6, .65, .7, .75, .8, .85, .9, .95, 1.]
    shared = [replay(rules_path, decisions_path, t, t) for t in values]
    split = [replay(rules_path, decisions_path, p, a) for p in [.5, .6, .7] for a in [.7, .85, .9, .95, 1.]]
    payload = {'method': 'Development-only replay of identical recorded decisions and pre-selection rankings. No fresh inference or latency estimate. Shared threshold gates promotion and none; split thresholds test those actions independently.',
               'rules': str(Path(rules_path).resolve()), 'decisions': str(Path(decisions_path).resolve()),
               'shared': shared, 'split': split}
    (out / 'thresholds.json').write_text(json.dumps(payload, ensure_ascii=False, indent=2))
    rows = []
    for item in shared + split:
        s = item['summary']
        rows.append('<tr>' + ''.join('<td>' + html.escape(str(v)) + '</td>' for v in
                    (item['promotion_threshold'], item['abstention_threshold'],
                     round(s['hit@1'] * 100, 2), round(s['hit@5'] * 100, 2),
                     round(s['no_answer_false_positive_rate'] * 100, 2),
                     round(s['answerable_false_abstention'] * 100, 2), item['promotions'], item['empty_primary'])) + '</tr>')
    marks = ['<svg viewBox="0 0 900 370" role="img" aria-label="أثر حد الثقة على الإصابة الأولى والتغطية">']
    for j, (key, label, color) in enumerate([('hit@1', 'Hit@1', '#23739b'), ('hit@5', 'Hit@5', '#b36621')]):
        coords = []
        for i, item in enumerate(shared):
            x, y = 70 + (item['promotion_threshold'] - .4) / .6 * 737, 310 - item['summary'][key] * 260
            coords.append(f'{x:.2f},{y:.2f}')
            marks.append(f'<circle cx="{x}" cy="{y:.2f}" r="4" fill="{color}"><title>{label}: {item["summary"][key]:.4f}; threshold {item["promotion_threshold"]}</title></circle>')
            if j == 0:
                marks.append(f'<text x="{x}" y="340" text-anchor="middle">{item["promotion_threshold"]}</text>')
        marks.append(f'<polyline points="{" ".join(coords)}" fill="none" stroke="{color}" stroke-width="2"/>')
        marks.append(f'<text x="{70+j*220}" y="25" fill="{color}">{label}</text>')
    marks.append('</svg>')
    (out / 'index.html').write_text('''<!doctype html><html lang="ar" dir="rtl"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>أثر حد الثقة</title><style>body{font:16px/1.7 system-ui;max-width:1200px;margin:2rem auto;padding:1rem;color:#213047}table{border-collapse:collapse}td,th{border:1px solid #ccd5dd;padding:.5rem}svg{width:100%;direction:ltr}.scroll{overflow:auto}code{direction:ltr;unicode-bidi:isolate}</style><h1>هل خفض حد الثقة يرفع Hit@1؟</h1><p>إعادة تقييم على جزء التطوير فقط باستخدام القرارات نفسها قبل تطبيق حد الثقة. هذه مقارنة لسياسة القرار؛ ليست استدلالاً جديداً ولا قياساً جديداً للزمن. خفض الحد يسمح بتقديم نتائج أكثر، ويسمح أيضًا بإفراغ القائمة عند اختيار none بثقة أقل.</p>''' + ''.join(marks) + '<div class="scroll"><table><tr><th>حد التقديم</th><th>حد none</th><th>Hit@1 ٪</th><th>Hit@5 ٪</th><th>إيجابيات كاذبة ٪</th><th>امتناع خاطئ ٪</th><th>قرارات تقديم</th><th>قوائم فارغة</th></tr>' + ''.join(rows) + '</table></div><p><a href="thresholds.json">البيانات وتفاصيل كل سؤال</a></p></html>')
    return payload


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--rules', type=Path, required=True)
    p.add_argument('--decisions', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    result = build(args.rules, args.decisions, args.out)
    for row in result['shared']:
        if row['promotion_threshold'] in (.6, .7):
            print(row['promotion_threshold'], {k: row['summary'][k] for k in ('hit@1', 'hit@5', 'no_answer_false_positive_rate', 'answerable_false_abstention')})


if __name__ == '__main__':
    main()
