#!/usr/bin/env python3
"""Compare scoped keyword search and measure the opt-in metadata features on 10k indexed fixture rows.

Uses a private SQLite index and synthetic files, never the user's settings/index.
Old hosts are capability-detected; unsupported filters are never sent to them.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import time

from benchmark_engine import Process, distribution


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--workspace', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--repetitions', type=int, default=100)
    args = parser.parse_args()
    if args.repetitions < 1:
        parser.error('--repetitions must be positive')
    binary, root, output = (p.resolve() for p in (args.binary, args.workspace, args.output))
    output.mkdir(parents=True, exist_ok=True)
    root.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env['SNAPX_ROOT'] = str(root / 'profile')
    for key, leaf in [('XDG_CONFIG_HOME','config'), ('XDG_DATA_HOME','data'), ('XDG_CACHE_HOME','cache')]:
        folder = root / leaf
        folder.mkdir(exist_ok=True)
        env[key] = str(folder)
    env['SNAPX_EMBED_URL'] = 'http://127.0.0.1:1/v1/embeddings'
    env['SNAPX_DEVICE'] = 'cpu'
    source = root / 'files'
    source.mkdir(exist_ok=True)
    index = output / 'index'
    subprocess.run([str(binary), 'index', str(source), '--index', str(index), '--limit', '0'], env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True, timeout=60)
    # Names/metadata only: no vector source/model, and no reindexing of real files.
    with sqlite3.connect(index / 'index.sqlite') as db:
        db.execute('DELETE FROM segments')
        db.execute('DELETE FROM fts')
        db.execute('DELETE FROM files')
        for number in range(1, 10001):
            group = 'visible' if number >= 9500 else 'outside'
            path = source / group / f'{number:05}.pdf'
            path.parent.mkdir(exist_ok=True)
            if not path.exists():
                path.write_text('synthetic metadata benchmark\n')
            db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?,?,'pdf',?,?,0,0,'done')",
                       (number,str(path),number,number+1000))
            body = 'needle anchor' if number >= 9990 else 'needle'
            db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?,?,'chunk','none',?)",(number,number,body))
            db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?,'',?,?)",(number,body,body))
    process = Process([str(binary),'serve','--index',str(index)],env,output/'engine.log')
    next_id = 0
    def ask(request):
        nonlocal next_id
        next_id += 1
        return process.request(dict(request,id=next_id))
    try:
        try:
            caps,_ = ask({'op':'capabilities'})
            features = caps.get('features',[])
        except RuntimeError as error:
            if 'unknown op' not in str(error):
                raise
            features = []
        ask({'op':'configure','roots':[str(source/'visible')],'skipped':[],'types':[]})
        common = {'op':'search','query':'anchor','meaning':False,'limit':10}
        first, cold = ask(common)
        assert len(first['hits']) == 10
        phases = {'scoped_keyword_cold_ms':cold,
                  'legacy_hit_signatures':[{key:hit.get(key) for key in ['path','kind','segment','loc','excerpt']} for hit in first['hits']],
                  'filtered_keyword':{'status':'unsupported'},'metadata_browse':{'status':'unsupported'}}
        for label,request in [('scoped_keyword',common)]:
            latencies=[]
            for _ in range(args.repetitions):
                reply,ms=ask(request)
                assert len(reply['hits']) == 10
                latencies.append(ms)
            phases[label]=distribution(latencies)
        starvation,_=ask(dict(common,query='needle'))
        phases['scoped_broad_keyword_result_count']=len(starvation['hits'])
        if 'metadata_filters_v1' in features:
            constraints={'version':1,'folders':[str(source)],'size':{'min_bytes':9995,'max_bytes':10000}}
            filtered=dict(common,filters=constraints)
            for label,request,expected in [('filtered_keyword',filtered,6),
                ('metadata_browse',dict(filtered,query='',mode='metadata'),6)]:
                if label == 'metadata_browse' and 'metadata_browse_v1' not in features:
                    continue
                reply,cold=ask(request)
                assert len(reply['hits'])==expected,(label,reply)
                latencies=[]
                for _ in range(args.repetitions):
                    reply,ms=ask(request)
                    assert len(reply['hits'])==expected
                    assert all(int(Path(row['path']).stem)>=9995 for row in reply['hits'])
                    latencies.append(ms)
                phases[label]={'first_ms':cold,**distribution(latencies)}
        if 'indexed_extension_facets_v1' in features:
            samples=[]
            for _ in range(args.repetitions):
                reply,ms=ask({'op':'extensions','filters':{'version':1}})
                assert reply['available_extensions']==['pdf']
                samples.append(ms)
            phases['indexed_extension_facets']=distribution(samples)
        else:
            phases['indexed_extension_facets']={'status':'unsupported'}
        ask({'op':'quit'})
        process.finish()
        doctor=[]
        for _ in range(10):
            start=time.perf_counter()
            run=subprocess.run([str(binary),'doctor','--json','--index',str(index)],env=env,
                               stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,timeout=10)
            elapsed=(time.perf_counter()-start)*1000
            try:
                report=json.loads(run.stdout)
            except json.JSONDecodeError:
                break
            if report.get('schema_version')!=1:
                break
            assert run.returncode in (0,1)
            assert all(c['evidence']!='runtime_probe' for c in report['checks'])
            doctor.append(elapsed)
        phases['doctor_lightweight']=distribution(doctor) if len(doctor)==10 else {'status':'unsupported'}
        result={'schema':1,'binary_sha256':hashlib.sha256(binary.read_bytes()).hexdigest(),
                'fixture_files':10000,'repetitions':args.repetitions,'features':features,
                'phases':phases,'process_peak_rss_kib':process.peak_rss_kib,
                'note':'Cold means first query in this process; OS cache is not flushed. No model/network requests.'}
        (output/'summary.json').write_text(json.dumps(result,indent=2)+'\n')
        print(json.dumps(result,indent=2))
    finally:
        if process.child.poll() is None:
            process.child.kill()
            process.child.wait()
        process.done.set()


if __name__ == '__main__':
    main()
