"""Replay an explicitly supplied benchmark index and matching suite manifest."""
import os, sys, shutil, sqlite3, subprocess
from pathlib import Path
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
sys.path.insert(0, str(REPO))
from scripts.bench import runner
orig = subprocess.run
source = Path(os.environ['SNAPX_BENCH_SOURCE_INDEX']).resolve(strict=True)
suite_path = Path(os.environ['SNAPX_BENCH_MANIFEST']).resolve(strict=True)
suite_type = os.environ.get('SNAPX_BENCH_SUITE', 'hard-v2')
def substitute(cmd, *args, **kwargs):
    if isinstance(cmd, list) and len(cmd)>1 and cmd[1]=='index':
        dst=Path(cmd[cmd.index('--index')+1]); dst.mkdir(parents=True)
        with sqlite3.connect(source.as_uri() + '?mode=ro',uri=True) as a, sqlite3.connect(dst/'index.sqlite') as b: a.backup(b)
        return subprocess.CompletedProcess(cmd,0)
    return orig(cmd,*args,**kwargs)
runner.subprocess.run=substitute
binary, out = sys.argv[1:3]
os.environ['SNAPX_EMBED_URL']='http://127.0.0.1:8080/v1/embeddings'
os.environ['SNAPX_EMBED_MODEL']='embeddinggemma-2'
status = runner.main(['--binary',binary,'--workspace',str(BASE / 'workspace'),'--out',out,'--suite',suite_type,'--manifest',str(suite_path),'--mode','hybrid','--probe-endpoint'])
# The setup reuses an index backup, so report indexing as unmeasured.
import json
report_path=Path(out)/'report.json'
with sqlite3.connect(Path(out)/'runs.sqlite') as db:
    db.execute('UPDATE runs SET indexing_ms=NULL')
    db.commit()
    from scripts.bench import report as report_module
    suite=json.loads(suite_path.read_text())
    run_id=db.execute('SELECT id FROM runs').fetchone()[0]
    report_module.generate(db,suite,suite_path.parent,Path(out),run_id)
report=json.loads(report_path.read_text())
report['index_reuse_note']='SQLite backup of fixed baseline index; no indexing performed in this run.'
report_path.write_text(json.dumps(report,ensure_ascii=False,indent=2))
raise SystemExit(status)
