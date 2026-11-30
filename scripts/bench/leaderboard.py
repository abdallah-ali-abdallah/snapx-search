"""Build a matched-split multi-run leaderboard without making network requests.

python -m scripts.bench.leaderboard BASELINE/report.json CANDIDATE/report.json ... --split dev --out DIR
"""
import argparse
import csv
import html
import json
from pathlib import Path

from scripts.bench import compare


def build(paths, out, split):
    paths = [Path(p).resolve() for p in paths]
    if not paths or not split:
        raise ValueError('at least one report and an explicit split are required')
    if len(set(paths)) != len(paths):
        raise ValueError('duplicate report path')
    entries = []
    for path in paths:
        _, docs, hashes, queries, pairs = compare._load_pairs(paths[0], path, split)
        declared = docs[1].get('run_info', {}).get('evaluation_split')
        if declared is not None and declared != split:
            raise ValueError('declared report split differs from requested split')
        rows = [p[2] for p in pairs]
        config = docs[1].get('run_info', {}).get('system', {}).get('decision', {})
        implementation = config.get('implementation')
        if not implementation and not config:
            implementation = 'original native Snapx engine'
        if not implementation:
            traces = [r.get('decision_trace') for r in rows if isinstance(r.get('decision_trace'), dict)]
            if any('native' in t for t in traces):
                implementation = 'rust_serve (inferred from trace)'
            elif any('plan' in t or 'rerank' in t for t in traces):
                implementation = 'python_prototype (inferred from trace)'
            else:
                implementation = 'unknown'
        slices = {}
        for dim in ('language', 'track', 'persona'):
            for value in sorted({r.get(dim) for r in rows if r.get(dim) is not None}):
                slices[dim + ':' + str(value)] = compare._summary([r for r in rows if r.get(dim) == value])
        entries.append({'report': str(path), 'model': config.get('model', 'none' if not config else 'unknown'),
                        'strategy': config.get('strategy', 'original hybrid baseline' if not config else 'unknown'), 'implementation': implementation, 'threshold': config.get('threshold'),
                        'summary': compare._summary(rows), 'slices': slices, 'planner_diagnostics': compare.planner_diagnostics(rows, queries),
                        'vs_baseline': {m: compare._bootstrap(pairs, m) for m in ('hit@1', 'hit@5', 'recall@10', 'hard_negative@5', 'precision@5')}})
    result = {'split': split, 'suite_sha256': hashes[0], 'baseline': str(paths[0]), 'runs': entries,
              'method': 'Only matched query/repetition pairs from one corpus and split are compared. Source-family bootstrap uses 2,000 draws and seed 42. Hard-negative@5 and no-answer false positives are lower-is-better; other quality rates are higher-is-better. Failed searches count as zero in primary retrieval metrics, including hard-negative presence, which can make errors look favorable. Precision@5 is relevant returned hits divided by returned hits within the top five (each relevant asset counts once), not a fixed-five denominator. No-answer FP and answerable abstention exclude errors. E2E latency is the recorded end-to-end time; model latency and usage come only from recorded telemetry; token totals can be partial when usage records are missing. This is a comparison, not an automatic winner.'}
    out = Path(out); out.mkdir(parents=True, exist_ok=True)
    (out / 'leaderboard.json').write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
    with (out / 'leaderboard.csv').open('w', newline='', encoding='utf-8') as f:
        fields = ['model', 'strategy', 'implementation', 'threshold', 'report'] + list(entries[0]['summary'])
        writer = csv.DictWriter(f, fieldnames=fields); writer.writeheader()
        for e in entries:
            writer.writerow({**{k:e[k] for k in ('model','strategy','implementation','threshold','report')}, **e['summary']})
    _render(result, out / 'leaderboard.html')
    return result


def _render(data, path):
    esc = lambda x: html.escape(str(x))
    fmt = lambda x: '—' if x is None else (f'{x:.3f}' if isinstance(x, float) else str(x))
    runs = data['runs']
    # Fixed palette makes charts independent of outside assets or scripts.
    colors = ['#176b91', '#c5691b', '#7a51a1', '#288a63', '#b33d4b', '#4e658f', '#95741d', '#8b5581', '#4b806e', '#ac6345', '#586b20', '#4b56a0']
    def label_for(i, e):
        kind = 'native' if 'rust' in e['implementation'] or 'native' in e['implementation'] else ('prototype' if 'python' in e['implementation'] else 'unknown')
        label = f"{i+1}. {e['model']} / {e['strategy']} [{kind}]"
        return label, label if len(label) <= 42 else label[:39] + '…'

    def quality_bar(metric):
        height = 40 * len(runs) + 40
        parts = [f'<svg viewBox="0 0 920 {height}" role="img" aria-label="{esc(metric)} by model and strategy">']
        for i, e in enumerate(runs):
            value, y = e['summary'][metric], 20 + 40*i
            label, visible = label_for(i, e)
            parts.append(f'<text x="0" y="{y+12}"><title>{esc(label)}</title>{esc(visible)}</text>')
            if value is not None:
                width = max(0, min(value, 1)) * 400
                parts.append(f'<rect x="370" y="{y}" width="{width:.2f}" height="16" fill="{colors[i%len(colors)]}"><title>{esc(label)} {esc(metric)} {value:.3f}</title></rect><text x="{375+width:.1f}" y="{y+12}">{value:.3f}</text>')
        return ''.join(parts) + '</svg>'

    height = 50 * len(runs) + 40
    tradeoff = [f'<svg viewBox="0 0 920 {height}" role="img" aria-label="No-answer false positives and answerable false abstentions by run">']
    for i, e in enumerate(runs):
        y = 20 + 50*i
        label, visible = label_for(i, e)
        tradeoff.append(f'<text x="0" y="{y+19}"><title>{esc(label)}</title>{esc(visible)}</text>')
        for offset, key, title, color in ((0, 'no_answer_false_positive_rate', 'No-answer FP', '#9a4819'), (19, 'answerable_abstention_rate', 'Answerable abstention', '#315f9c')):
            value = e['summary'][key]
            if value is None:
                tradeoff.append(f'<text x="375" y="{y+offset+12}">—</text>')
            else:
                width = max(0, min(value, 1)) * 400
                tradeoff.append(f'<rect x="370" y="{y+offset}" width="{width:.2f}" height="14" fill="{color}"><title>{esc(label)} {title}: {value:.3f}</title></rect><text x="{375+width:.1f}" y="{y+offset+12}">{value:.3f}</text>')
    tradeoff.append('</svg>')
    maxlat = max([e['summary']['latency_p95_ms'] or 0 for e in runs] + [1])
    scatter = ['<svg viewBox="0 0 800 300" role="img" aria-label="Hit at five against p95 latency"><line x1="65" y1="245" x2="710" y2="245" stroke="#333"/><line x1="65" y1="25" x2="65" y2="245" stroke="#333"/><text x="280" y="285">End-to-end p95 latency (ms)</text><text x="0" y="20">Hit@5</text>']
    for i, e in enumerate(runs):
        latency, quality = e['summary']['latency_p95_ms'], e['summary']['hit@5']
        if latency is not None and quality is not None:
            x, y = 65 + 590*latency/maxlat, 245 - 195*quality
            scatter.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="7" fill="{colors[i%len(colors)]}"><title>{esc(e["model"])} / {esc(e["strategy"])}: {latency:.1f} ms, {quality:.3f}</title></circle><text x="{x+8:.1f}" y="{y:.1f}">{i+1}</text>')
    scatter.append('</svg>')
    cols = [('samples','N'), ('hit@1','Hit@1'), ('hit@5','Hit@5'), ('recall@10','Recall@10'), ('hard_negative@5','Hard negative@5 ↓'), ('precision@5','Precision@5'), ('no_answer_false_positive_rate','No-answer FP ↓'), ('answerable_abstention_rate','False abstention ↓'), ('latency_p50_ms','p50 ms'), ('latency_p95_ms','p95 ms'), ('model_requests','Model calls'), ('model_input_tokens','Reported input tokens'), ('model_usage_records','Usage records'), ('model_fallbacks','Fallbacks'), ('model_calls_unknown_events','Unknown call counts'), ('model_attempted_calls_on_error','Failed call attempts'), ('errors','Search errors')]
    rows = []
    for i, e in enumerate(runs):
        def interval(metric):
            ci = e['vs_baseline'][metric]
            return '—' if ci is None else f"{ci['difference']:+.3f} [{ci['low']:+.3f}, {ci['high']:+.3f}]"
        rows.append('<tr><td>'+str(i+1)+'</td><td>'+esc(e['model'])+'</td><td>'+esc(e['strategy'])+'</td><td>'+esc(e['implementation'])+'</td><td>'+esc(fmt(e['threshold']))+'</td>'+''.join('<td>'+esc(fmt(e['summary'][k]))+'</td>' for k,_ in cols)+'<td>'+esc(interval('hit@1'))+'</td><td>'+esc(interval('hit@5'))+'</td><td><a href="'+esc(Path(e['report']).as_uri())+'">report</a></td></tr>')
    diagnostics = []
    for i, e in enumerate(runs):
        d = e['planner_diagnostics']
        diagnostics.append('<tr><td>'+str(i+1)+'</td>'+''.join('<td>'+esc(fmt(d[k]))+'</td>' for k in ('with_gold_and_plan','gold_modified','predicted_modified','modified_precision','modified_recall','false_added_modified','false_added_modified_rate','exact_modified_bounds','exact_bounds_recall','kinds_gold','kinds_exact_accuracy','status_candidates','status_candidate_accuracy','model_errors'))+'</tr>')
    slices = []
    for i, e in enumerate(runs):
        for name, s in e['slices'].items():
            slices.append('<tr><td>'+str(i+1)+'</td><td>'+esc(name)+'</td>'+''.join('<td>'+esc(fmt(s[k]))+'</td>' for k in ('samples','hit@1','hit@5','recall@10','precision@5','no_answer_false_positive_rate'))+'</tr>')
    path.write_text('<!doctype html><html lang="en"><meta charset="utf-8"><title>Benchmark leaderboard</title><style>body{font:15px system-ui;color:#203047;margin:2em}svg{width:100%;max-width:1100px;font:13px system-ui}.wrap{overflow:auto}table{border-collapse:collapse}td,th{border:1px solid #bdc7d1;padding:.4em;text-align:left;white-space:nowrap}th{background:#edf3f7}</style><h1>Benchmark leaderboard — '+esc(data['split'])+'</h1><p>'+esc(data['method'])+'</p><p>Baseline is run 1. Intervals show candidate minus baseline; a lower hard-negative rate is better. Metrics may be unavailable (—).</p><h2>Hit@1 by model and strategy</h2>'+quality_bar('hit@1')+'<h2>Hit@5 by model and strategy</h2>'+quality_bar('hit@5')+'<h2>No-answer false positives and answerable abstentions</h2><p><span style="color:#9a4819">■ No-answer false positive rate</span> &nbsp; <span style="color:#315f9c">■ Answerable false abstention rate</span>. Both are lower-is-better and exclude errors; — means unavailable.</p>'+''.join(tradeoff)+'<h2>Quality and p95 latency</h2><p>Numbers identify rows below.</p>'+''.join(scatter)+'<h2>Matched results</h2><div class="wrap"><table><tr><th>#</th><th>Model</th><th>Strategy</th><th>Implementation</th><th>Threshold</th>'+''.join('<th>'+esc(label)+'</th>' for _,label in cols)+'<th>Hit@1 Δ [95% CI]</th><th>Hit@5 Δ [95% CI]</th><th>Raw</th></tr>'+''.join(rows)+'</table></div><h2>Planner diagnostics (posthoc gold)</h2><p>Wire filter and kind checks use emitted request only. Status accuracy covers only exposed model candidates, including unspecified; confidence bins and denominators are in the full data. Model errors and no-candidate cases are separate from candidate accuracy.</p><div class="wrap"><table><tr><th>Run</th><th>Gold + plan</th><th>Gold modified</th><th>Predicted modified</th><th>Modified precision</th><th>Modified recall</th><th>False added</th><th>False added rate</th><th>Exact bounds</th><th>Exact bounds recall</th><th>Gold kinds</th><th>Exact kinds</th><th>Status candidates</th><th>Status accuracy</th><th>Model errors</th></tr>'+''.join(diagnostics)+'</table></div><h2>Language, track and persona slices</h2><div class="wrap"><table><tr><th>Run</th><th>Slice</th><th>N</th><th>Hit@1</th><th>Hit@5</th><th>Recall@10</th><th>Precision@5</th><th>No-answer FP</th></tr>'+''.join(slices)+'</table></div><p><a href="leaderboard.json">Full data and confidence intervals</a> · <a href="leaderboard.csv">Summary CSV</a></p></html>', encoding='utf-8')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('reports', nargs='+', type=Path); p.add_argument('--split', required=True); p.add_argument('--out', required=True, type=Path)
    args = p.parse_args(); build(args.reports, args.out, args.split)


if __name__ == '__main__': main()
