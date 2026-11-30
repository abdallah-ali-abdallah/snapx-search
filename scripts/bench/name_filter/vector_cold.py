# Reproducible isolated benchmark fixture; never writes the user's production index.
# Run from the repository root. Set SNAPX_COMPARISON_DIR to override the output location.
import json,os,sys,statistics
from pathlib import Path
import os
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
sys.path.insert(0,str(REPO))
from scripts.bench.runner import Server
base=BASE;root=base/'vector-corpus';env=os.environ.copy();env.update(SNAPX_EMBED_URL='http://127.0.0.1:8080/v1/embeddings',SNAPX_EMBED_MODEL='embeddinggemma-2')
for x in ('CONFIG','DATA','CACHE'):env['XDG_'+x+'_HOME']=str(base/('vec-'+x.lower()))
s=Server([sys.argv[1],'serve','--index',str(base/'vector-index')],env,base/'vector-cold.log',120);results={}
try:
 s.request({'id':1,'op':'configure','roots':[str(root)],'skipped':[],'types':[]})
 for n in (1,10,100):
  cases=[]
  for i in range(16):
   q=f'invoice project report schedule {n:03d}{i:03d}'
   req={'id':2,'op':'search','query':q,'meaning':True,'limit':10,'z_gate':0.0,'filters':{'version':1,'folders':[str(root/f'group{k:03d}') for k in range(n)]}}
   reply,ms=s.request(req)
   if not reply.get('meaning'):raise RuntimeError(str(reply))
   cases.append({'query':q,'latency_ms':ms,'hits':reply['hits']})
  t=sorted(x['latency_ms'] for x in cases[1:]);results[str(n)]={'cases':cases,'p50_ms':statistics.median(t),'p95_ms':t[int(len(t)*.95)-1]}
finally:s.close()
Path(sys.argv[2]).write_text(json.dumps(results,ensure_ascii=False,indent=2))
for k,v in results.items():print(k,'groups', 'p50',round(v['p50_ms'],2),'p95',round(v['p95_ms'],2))
