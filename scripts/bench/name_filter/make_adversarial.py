"""Create a contrived launcher-merge relevance stress test, not engine results.

The named files exist, but ranked content results are deliberately hand-authored
so the test isolates the UI's name-row insertion. The qrels are synthetic.
"""
import json
import os
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
BASE=Path(os.environ.get('SNAPX_COMPARISON_DIR',str(REPO/'target/bench/name-filter-comparison/work'))).resolve()
ROOT=BASE/'adversarial'
(ROOT/'assets').mkdir(parents=True,exist_ok=True)
queries=[];assets=[];results=[]
phrases=['amber ledger','cedar invoice','pluto contract','vector blueprint','lunar receipt','falcon schedule','nebula calendar','orchid report','cobalt memo','jaguar seminar','quartz register','vermilion parcel']
for i,phrase in enumerate(phrases):
    folder=ROOT/'assets'/f'case_{i:02d}';folder.mkdir(exist_ok=True)
    for n in range(3): (folder/f'{phrase} wrong-{n}.txt').touch()
    engine=[]
    for n in range(4):
        path=folder/f'unrelated-content-{i:02d}-{n}.txt';path.touch();engine.append(str(path))
    if i<8:
        path=folder/f'relevant-content-{i:02d}.txt';path.touch()
        asset_id=f'target-{i:02d}';assets.append({'id':asset_id,'path':str(path.relative_to(ROOT))})
        rank=[3,4,5][i%3];engine.insert(rank-1,str(path));behavior='retrieve';qrels=[{'asset_id':asset_id,'grade':3}]
    else: behavior='no_answer';qrels=[];engine=[]
    queries.append({'id':f'adv-{i:02d}','text':phrase,'behavior':behavior,'qrels':qrels})
    results.append({'query_id':f'adv-{i:02d}','hits':[{'path':p} for p in engine]})
(ROOT/'suite.json').write_text(json.dumps({'queries':queries,'assets':assets},ensure_ascii=False,indent=2))
(ROOT/'engine-report.json').write_text(json.dumps({'results':results},ensure_ascii=False,indent=2))
(ROOT/'name-cases.json').write_text(json.dumps([{'id':q['id'],'query':q['text'],'class':'adversarial','expected':None} for q in queries],ensure_ascii=False,indent=2))
print(ROOT)
