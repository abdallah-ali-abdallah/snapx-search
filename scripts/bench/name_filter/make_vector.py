# Reproducible isolated benchmark fixture; never writes the user's production index.
# Set SNAPX_BENCH_SOURCE_INDEX to a synthetic benchmark index with vectors.
# Set SNAPX_COMPARISON_DIR to override the output location.
import sqlite3,os,json,random,time
from pathlib import Path
import os
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
base=BASE; p=base/'vector-index';p.mkdir(parents=True, exist_ok=True)
if (p/'index.sqlite').exists(): raise SystemExit('vector index already exists; choose a fresh SNAPX_COMPARISON_DIR')
source = Path(os.environ['SNAPX_BENCH_SOURCE_INDEX']).resolve(strict=True)
src=sqlite3.connect(source.as_uri() + '?mode=ro',uri=True)
db=sqlite3.connect(p/'index.sqlite');src.backup(db)
vectors=[r[0] for r in src.execute('select vec from segments where vec is not null')];print('vectors',len(vectors))
db.execute('delete from fts');db.execute('delete from segments');db.execute('delete from files');db.execute('delete from segment_locations')
root=base/'vector-corpus'; root.mkdir(exist_ok=True)
for group in range(100): (root / f'group{group:03d}').mkdir(exist_ok=True)
n=50000
files=[]; segments=[]
for i in range(n):
 path=str(root / f'group{i%100:03d}' / f'document_{i:06d}.txt')
 Path(path).touch()
 files.append((i+1,path,'doc',100,1730000000, i+1,1,'done'))
 segments.append((i+1,i+1,'chunk','text',1.0,None,'example content',vectors[i%len(vectors)]))
db.executemany('insert into files(id,path,kind,size,mtime,inode,device,state) values(?,?,?,?,?,?,?,?)',files)
db.executemany('insert into segments(id,file,kind,modality,loc,loc_end,excerpt,vec) values(?,?,?,?,?,?,?,?)',segments)
db.commit();db.close();src.close();print('done',n,(p/'index.sqlite').stat().st_size)
