# Reproducible isolated benchmark fixture; never writes the user's production index.
# Run from the repository root. Set SNAPX_COMPARISON_DIR to override the output location.
import json, os, sys, statistics
from pathlib import Path
import os
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
sys.path.insert(0, str(REPO))
from scripts.bench.runner import Server
out=BASE;cases=json.loads((out/'name-cases.json').read_text());env=os.environ.copy()
for x in ['CONFIG','DATA','CACHE']:env['XDG_'+x+'_HOME']=str(out/('name-'+x.lower()))
s=Server([str(out/'snapx-before'),'serve','--index',str(out/'name-index-before')],env,out/'name-baseline.log',60)
s.request({'id':1,'op':'configure','roots':[str(out/'name-corpus')],'skipped':[],'types':[]})
results=[]
try:
 for n,c in enumerate(cases):
  t=[];hits=[]
  for i in range(21):
   reply,ms=s.request({'id':2,'op':'search','query':c['query'],'meaning':False,'prefix_last':True,'limit':10}); hits=reply.get('hits',[])
   if i: t.append(ms)
  paths=[x['path'] for x in hits];results.append({**c,'top1':paths[:1],'top10':paths,'hit1':bool(c['expected'] and c['expected'] in paths[:1]),'hit10':bool(c['expected'] and c['expected'] in paths),'false_positive':bool(c['expected'] is None and paths),'p50_ms':statistics.median(t),'p95_ms':sorted(t)[18]})
finally:s.close()
(out/'name-baseline-results.json').write_text(json.dumps(results,ensure_ascii=False,indent=2))
for x in results: print(x['class'], x['query'], 'hit1=',x['hit1'],'hit10=',x['hit10'],'fp=',x['false_positive'],'p50=',round(x['p50_ms'],3),'top=',x['top1'])
