"""Conservative file-only replay of launcher name insertion, not a GTK benchmark.

Usage: replay_composition.py SUITE.json ENGINE_REPORT.json NAME_LANE.json OUT.json
Uses empty history, no other quick-provider rows, no UI filters, and the basic
question/web/punctuation gates reported by the lane harness. It implements the
current State::rebuild insertion/de-duplication rule. It cannot establish GUI
latency or ranking in the presence of other quick providers, user history,
transient intermediate states, or additional UI gates.
"""
import json
import sys
from pathlib import Path
suite_path, report_path, lane_path, out_path = map(Path, sys.argv[1:5])
exact_priority = '--exact-priority' in sys.argv[5:]
lane_limit = next((int(x.split('=',1)[1]) for x in sys.argv[5:] if x.startswith('--lane-limit=')), 10)
suite=json.loads(suite_path.read_text())
report=json.loads(report_path.read_text())
lane=json.loads(lane_path.read_text())
queries={q['id']:q for q in suite['queries']}
assets={a['id']:str((suite_path.parent/a['path']).resolve()) for a in suite['assets']}
lanes={x['id']:x for x in lane['results']}
changed=active=0
answerable=hit1=hit5=noans=falsepos=0
precision5=0.0
before_hit1=before_hit5=before_noans=0
before_precision5=0.0
changes=[]
cases=[]
for result in report['results']:
    query=queries[result['query_id']]; item=lanes[result['query_id']]
    file_hits=[h['path'] for h in result['hits']]
    original_hits=file_hits.copy()
    names=[p for p in item['top10'][:lane_limit] if p not in set(file_hits)] if item['allowed_by_basic_gates'] else []
    promoted=None
    if exact_priority and item['allowed_by_basic_gates']:
        promoted=next((p for p in item.get('exact_paths',[]) if p in item['top10'][:lane_limit]),None)
        if promoted:
            file_hits=[p for p in file_hits if p != promoted]
            names=[p for p in names if p != promoted]
    active+=bool(names) or bool(promoted)
    directory=next((i for i,p in enumerate(names) if Path(p).is_dir()),None)
    picked=[] if directory is None else [directory]
    for i in range(len(names)):
        if len(picked)>=3: break
        if i not in picked: picked.append(i)
    picked.sort(); early=min(len(file_hits),5)
    merged=([promoted] if promoted else [])+file_hits[:early]+[names[i] for i in picked]+file_hits[early:]+[p for i,p in enumerate(names) if i not in picked]
    if merged[:10]!=original_hits[:10]:
        changed+=1;changes.append({'id':query['id'],'query':query['text'],'name_rows':names,'original':original_hits[:10],'replayed':merged[:10]})
    if query['behavior']=='retrieve':
        relevant={assets[x['asset_id']] for x in query['qrels'] if x['grade']>=2}
        answerable+=1;hit1+=bool(set(merged[:1]) & relevant);hit5+=bool(set(merged[:5]) & relevant)
        before_hit1+=bool(set(original_hits[:1]) & relevant);before_hit5+=bool(set(original_hits[:5]) & relevant)
        precision5+=len(set(merged[:5]) & relevant)/len(merged[:5]) if merged[:5] else 0.0
        before_precision5+=len(set(original_hits[:5]) & relevant)/len(original_hits[:5]) if original_hits[:5] else 0.0
    elif query['behavior']=='no_answer':
        noans+=1;falsepos+=bool(merged);before_noans+=bool(original_hits)
    truth={assets[x['asset_id']] for x in query['qrels'] if x['grade']>=2}
    cases.append({'id':query['id'],'judgment_type':query.get('judgment_type'),
        'behavior':query['behavior'],'engine_top5':original_hits[:5],'replayed_top5':merged[:5],
        'promoted_exact':promoted,'relevant':sorted(truth),
        'hit1':bool(set(merged[:1]) & truth),'hit5':bool(set(merged[:5]) & truth),
        'precision5':len(set(merged[:5]) & truth)/len(merged[:5]) if merged[:5] else 0.0,
        'displayed_any':bool(merged)})
output={'method':__doc__.strip(),'exact_priority':exact_priority,'queries':len(report['results']),'basic_gates_passed':sum(x['allowed_by_basic_gates'] for x in lane['results']),'nonduplicate_name_rows_queries':active,'top10_changed_queries':changed,'answerable':answerable,'hit_at_1':hit1/answerable if answerable else None,'hit_at_5':hit5/answerable if answerable else None,'precision_at_5':precision5/answerable if answerable else None,'no_answer':noans,'no_answer_false_positive_rate':falsepos/noans if noans else None,'before_hit_at_1':before_hit1/answerable if answerable else None,'before_hit_at_5':before_hit5/answerable if answerable else None,'before_precision_at_5':before_precision5/answerable if answerable else None,'before_no_answer_false_positive_rate':before_noans/noans if noans else None,'changes':changes,'cases':cases}
out_path.write_text(json.dumps(output,ensure_ascii=False,indent=2))
print(json.dumps({k:v for k,v in output.items() if k not in ('changes','cases','method')},ensure_ascii=False,indent=2))
