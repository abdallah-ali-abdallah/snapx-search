"""Run a binary on the frozen exact-priority corpus's isolated index.

Set SNAPX_COMPARISON_DIR, then pass BINARY OUTPUT.json. Corpus and qrels must
already be created/frozen with make_exact_priority.py, and indexed separately.
This runner is for relevance only: no cold/warm latency claim is made.
"""
import json
import os
import sys
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
BASE=Path(os.environ.get('SNAPX_COMPARISON_DIR',str(REPO/'target/bench/name-filter-comparison/work'))).resolve()
sys.path.insert(0,str(REPO))
from scripts.bench.runner import Server, digest
binary, out=map(Path,sys.argv[1:3]);binary=binary.resolve();suite_path=BASE/'exact-priority/suite.json'
suite=json.loads(suite_path.read_text());root=BASE/'exact-priority/assets';index=BASE/'index'
env={k:v for k,v in os.environ.items() if not k.startswith('SNAPX_')}
env['SNAPX_ROOT'] = str(BASE / 'profile')
env['SNAPX_EMBED_URL']='http://127.0.0.1:8080/v1/embeddings';env['SNAPX_EMBED_MODEL']='embeddinggemma-2'
for key in ('CONFIG','DATA','CACHE'):env['XDG_'+key+'_HOME']=str(BASE/('xdg-'+key.lower()))
s=Server([str(binary),'serve','--index',str(index)],env,BASE/'serve.log',120)
try:
 s.request({'id':1,'op':'configure','roots':[str(root)],'skipped':[],'types':[]})
 rows=[]
 for q in suite['queries']:
  reply,_=s.request({'id':2,'op':'search','query':q['text'],'meaning':True,'limit':10})
  if not reply.get('meaning'):raise RuntimeError('embedding unavailable for '+q['id'])
  rows.append({'query_id':q['id'],'hits':reply['hits']})
finally:s.close()
out.write_text(json.dumps({'results':rows,'binary_sha256':digest(binary),'suite_sha256':digest(suite_path),'index':str(index),'endpoint':env['SNAPX_EMBED_URL'],'model':env['SNAPX_EMBED_MODEL'],'measurement':'quality only; latency deliberately omitted'},ensure_ascii=False,indent=2))
print(out)
