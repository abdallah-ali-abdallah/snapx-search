# Reproducible isolated benchmark fixture; never writes the user's production index.
# Run from the repository root. Set SNAPX_COMPARISON_DIR to override the output location.
import json,os,sys,statistics
from pathlib import Path
import os
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
sys.path.insert(0,str(REPO))
from scripts.bench.runner import Server
base=BASE; root=base/'vector-corpus'
for i in range(100):(root/f'group{i:03d}').mkdir(exist_ok=True)
env=os.environ.copy();env['SNAPX_EMBED_URL']='http://127.0.0.1:8080/v1/embeddings';env['SNAPX_EMBED_MODEL']='embeddinggemma-2'
for x in ('CONFIG','DATA','CACHE'): env['XDG_'+x+'_HOME']=str(base/('vec-'+x.lower()))
bin=Path(sys.argv[1]);out=Path(sys.argv[2]); s=Server([str(bin),'serve','--index',str(base/'vector-index')],env,base/'vector-serve.log',120)
results={}
try:
 s.request({'id':1,'op':'configure','roots':[str(root)],'skipped':[],'types':[]})
 for n in (1,10,100):
  req={'id':2,'op':'search','query':'invoice project report schedule','meaning':True,'limit':10,'z_gate':0.0,'filters':{'version':1,'folders':[str(root/f'group{i:03d}') for i in range(n)]}}
  times=[];hits=[]
  for i in range(26):
   reply,ms=s.request(req);hits=reply['hits'];
   if not reply.get('meaning'):raise RuntimeError(f'meaning=false {reply}')
   if i>=3:times.append(ms)
  times.sort();results[str(n)]={'match_pct':n,'hit_count':len(hits),'first_hits':hits,'p50_ms':statistics.median(times),'p95_ms':times[int(len(times)*0.95)-1],'samples':len(times)}
finally:s.close()
out.write_text(json.dumps(results,ensure_ascii=False,indent=2))
for k,v in results.items():print(k,'groups','hits',v['hit_count'],'p50',round(v['p50_ms'],2),'p95',round(v['p95_ms'],2))
