"""Compare old/new file-only exact-priority replays, broken out by frozen judgment type."""
import json
import sys
from collections import defaultdict
from pathlib import Path
before, after = (json.loads(Path(p).read_text()) for p in sys.argv[1:3])
a={row['id']:row for row in before['cases']};b={row['id']:row for row in after['cases']}
if a.keys()!=b.keys():raise SystemExit('case IDs differ')
groups=defaultdict(list)
for key in a:
 if a[key]['judgment_type']!=b[key]['judgment_type']:raise SystemExit('judgment type mismatch')
 groups[a[key]['judgment_type']].append(key)
summary={}
for group,ids in groups.items():
 vals=[]
 for data in (a,b):
  rows=[data[i] for i in ids]
  vals.append({'count':len(rows),'hit_at_1':sum(r['hit1'] for r in rows)/len(rows),'hit_at_5':sum(r['hit5'] for r in rows)/len(rows),'precision_at_5':sum(r['precision5'] for r in rows)/len(rows),'displayed_any':sum(r['displayed_any'] for r in rows)/len(rows)})
 summary[group]={'before':vals[0],'after':vals[1],'changed_top5':sum(a[i]['replayed_top5']!=b[i]['replayed_top5'] for i in ids)}
output={'method':'Synthetic frozen qrels, actual Index::search, file-only State::rebuild replay with empty history and no other providers. Content-intent and no-answer labels are deliberately hypothetical for bare filename queries. No GUI latency measured.','groups':summary,'cases':{key:{'before':a[key],'after':b[key]} for key in a}}
if len(sys.argv)>3:Path(sys.argv[3]).write_text(json.dumps(output,ensure_ascii=False,indent=2))
print(json.dumps(summary,ensure_ascii=False,indent=2))
