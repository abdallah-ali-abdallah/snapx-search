#!/usr/bin/env python3
"""Run the current Snapx engine against an isolated, versioned benchmark suite."""
import argparse
from contextlib import closing, nullcontext
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import sqlite3
import subprocess
import sys
import threading
import tempfile
import time
from urllib.parse import urlsplit, urlunsplit

if __package__ in (None, ''):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from scripts.bench import endpoints, fixed_vectors, report, storage

SUITES = ('en-ar-v1', 'hard-v2', 'natural-v1')
PROFILES = ('smoke', 'pilot', 'full')


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda:f.read(1024*1024), b''):
            h.update(chunk)
    return h.hexdigest()


def copy_benchmark_index(source, target, suite_file, mode):
    """Copy committed pages from a completed benchmark on the same frozen assets."""
    run_db = source.parent.parent / 'runs.sqlite'
    if source.name != 'index.sqlite' or source.parent.name != 'private-index' or not run_db.is_file():
        raise ValueError('index snapshot must be the private index of a completed benchmark run')
    with closing(sqlite3.connect(run_db.as_uri() + '?mode=ro', uri=True)) as provenance:
        row = provenance.execute('SELECT id, status, info_json FROM runs').fetchone()
    if row is None or row[1] not in ('completed', 'completed_with_errors'):
        raise ValueError('index snapshot run must have completed')
    # Search-time failures in the baseline do not invalidate a completed ingestion.
    info = json.loads(row[2])
    if row[1] == 'completed_with_errors' and 'index_coverage' not in info:
        raise ValueError('index snapshot is missing its ingestion coverage')
    if info['suite_sha256'] != digest(suite_file) or Path(info['suite_root']) != suite_file.parent:
        raise ValueError('snapshot belongs to a different manifest or asset directory')
    fixed = bool(info['system'].get('index_fixed_vectors') or
                 (info['system'].get('index_snapshot') or {}).get('index_fixed_vectors'))
    if fixed and mode != 'lexical':
        raise ValueError('a fixed-vector snapshot can only be used for lexical evaluation')
    with (closing(sqlite3.connect(source.as_uri() + '?mode=ro', uri=True)) as src,
          closing(sqlite3.connect(target)) as dest):
        src.backup(dest)
    return {'source_run': row[0], 'sqlite_sha256': digest(target), 'index_fixed_vectors': fixed}


def now():
    return datetime.now(timezone.utc).isoformat()


def benchmark_sources():
    """Fingerprint the harness, including uncommitted benchmark development."""
    folder = Path(__file__).resolve().parent
    files = {path.name: digest(path) for path in sorted(folder.glob('*.py'))}
    return {'files': files, 'sha256': hashlib.sha256(storage.encode(files).encode()).hexdigest()}


def endpoint(url):
    if not url:
        return None
    parts = urlsplit(url)
    host = parts.hostname or ''
    if parts.port:
        host += ':' + str(parts.port)
    return urlunsplit((parts.scheme,host,parts.path,'',''))


def desktop_directories(env):
    """Return the support and config directories used by Snapx."""
    root = Path(env.get('SNAPX_ROOT', ''))
    if root.is_absolute():
        return root / 'data', root / 'config'
    home = Path.home()
    if sys.platform == 'darwin':
        support = home / 'Library' / 'Application Support' / 'Snapx'
        return support, support / 'config'

    def xdg(name, fallback):
        directory = Path(env.get(name, ''))
        return (directory if directory.is_absolute() else home / fallback) / 'snapx'

    return xdg('XDG_DATA_HOME', '.local/share'), xdg('XDG_CONFIG_HOME', '.config')


def desktop_environment(env, settings):
    """Project the same saved search choices the desktop passes to its child."""
    if not isinstance(settings, dict) or not isinstance(settings.get('decision', {}), dict):
        raise ValueError('invalid desktop search settings')
    source = settings.get('embedding_source', 'server')
    if source == 'local':
        env.pop('SNAPX_EMBED_URL', None)
        env.pop('SNAPX_EMBED_MODEL', None)
        embedding = {'source': 'local', 'model': 'EmbeddingGemma 2 (built-in; revision unknown)'}
    else:
        url = (settings.get('embedding_endpoint') or env.get('SNAPX_EMBED_URL') or 'http://127.0.0.1:8080/v1/embeddings').strip()
        parts = urlsplit(url)
        path = parts.path.rstrip('/')
        if not path.endswith('/embeddings'):
            path += '/embeddings' if path.endswith('/v1') else '/v1/embeddings'
        url = urlunsplit((parts.scheme, parts.netloc, path, parts.query, parts.fragment))
        model = (settings.get('embedding_model') or env.get('SNAPX_EMBED_MODEL') or 'embeddinggemma-2').strip()
        limit = settings.get('embedding_parallel_requests', env.get('SNAPX_EMBED_PARALLEL', 15))
        try:
            limit = min(max(int(limit), 1), 1000)
        except (TypeError, ValueError):
            limit = 15
        env.update(SNAPX_EMBED_URL=url, SNAPX_EMBED_MODEL=model, SNAPX_EMBED_PARALLEL=str(limit))
        embedding = {'source': 'server', 'model': model, 'endpoint': endpoint(url),
                     'parallel_requests': limit}
    for key in list(env):
        if key.startswith('SNAPX_DECISION_') or key == 'SNAPX_SEARCH_PROFILE':
            env.pop(key)
    profile = settings.get('search_profile', 'balanced')
    decision = dict(settings.get('decision', {}), search_profile=profile)
    env['SNAPX_DECISION_SETTINGS'] = json.dumps(decision, ensure_ascii=False, allow_nan=False)
    env['SNAPX_SEARCH_PROFILE'] = profile
    api = decision.get('api', {})
    managed = decision.get('managed', {})
    policy = decision.get('policy', {})
    enabled = decision.get('enabled', False)
    source = decision.get('source', 'api')
    # These are transport options used by the native decision backend.
    if enabled:
        env['SNAPX_DECISION_SOURCE'] = source
        env['SNAPX_DECISION_PROTOCOL'] = api.get('protocol', 'auto')
        env['SNAPX_DECISION_ALLOW_REMOTE_HTTPS'] = str(api.get('allow_remote_https', False)).lower()
        env['SNAPX_DECISION_ALLOW_CHAT_FALLBACK'] = str(api.get('allow_chat_fallback', False)).lower()
        credential = api.get('credential_ref') or {}
        if credential.get('kind') == 'env':
            env['SNAPX_DECISION_AUTH_ENV'] = credential['variable']
        elif credential.get('kind') == 'key_file':
            env['SNAPX_DECISION_AUTH_FILE'] = credential['path']
    model = (managed.get('model_file') or 'managed model (unspecified)') if source == 'managed' else api.get('model', 'd3-lite-q8')
    return {'embedding': embedding, 'decision': {'enabled': enabled, 'source': source if enabled else None,
            'model': model if enabled else None, 'protocol': api.get('protocol', 'auto') if enabled and source == 'api' else None,
            'endpoint': endpoint(api.get('base_url', 'http://127.0.0.1:8080')) if enabled and source == 'api' else None,
            'routing_threshold': policy.get('routing_threshold', .7) if enabled else None,
            'deadline_ms': policy.get('deadline_ms', 250) if enabled else None},
            'search_profile': profile, 'smart_filters': profile in ('first_hit', 'first-hit')}


def verify_suite(root, suite):
    if suite.get('schema_version') != 1 or not suite.get('queries') or not suite.get('assets'):
        raise ValueError('unsupported or empty suite')
    assets = set()
    for a in suite['assets']:
        path = (root / a['path']).resolve()
        if not path.is_relative_to((root/'assets').resolve()) or not path.is_file():
            raise ValueError('asset outside assets directory or missing: '+str(path))
        if a['id'] in assets or digest(path) != a['sha256']:
            raise ValueError('duplicate asset or checksum mismatch: '+a['id'])
        assets.add(a['id'])
    ids = set()
    for q in suite['queries']:
        if q['id'] in ids or any(r['asset_id'] not in assets for r in q['qrels']):
            raise ValueError('duplicate query or unknown qrel: '+q['id'])
        ids.add(q['id'])


def workspace_path(root, relative):
    path = (root / relative).resolve()
    if not path.is_relative_to((root / 'assets').resolve()):
        raise ValueError(f'query path escapes indexed assets: {relative}')
    return str(path)


def query_request(query, root, mode, *, desktop=False, explain=False, candidates=False):
    request = {'id':1, 'op':'search', 'query':query['text'], 'meaning':mode == 'hybrid', 'limit':10}
    if desktop:
        request['decision_async'] = True
    if context := query.get('context'):
        request['decision_context'] = {key:context[key] for key in ('reference_now', 'timezone', 'week_start')
                                       if key in context}
    if explain:
        request['explain'] = True
    if candidates:
        request['candidate_trace'] = True
    inputs = query.get('inputs', {})
    manual = inputs.get('manual', {})
    for key in ('kinds', 'extensions', 'filters'):
        if key in manual:
            request[key] = manual[key]
    if 'folders' in manual.get('filters', {}):
        request['filters'] = dict(request['filters'],
                                  folders=[workspace_path(root, p) for p in manual['filters']['folders']])
    scope = inputs.get('allowed_roots', ['assets'])
    return request, [workspace_path(root, p) for p in scope]


class Server:
    def __init__(self, command, env, log, timeout):
        self.log = log.open('a', encoding='utf-8')
        self.proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, text=True, bufsize=1, env=env)
        self.lines = queue.Queue()
        self.timeout = timeout
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def request(self, obj):
        start = time.perf_counter()
        self.proc.stdin.write(json.dumps(obj, ensure_ascii=False)+'\n')
        self.proc.stdin.flush()
        deadline = start + self.timeout
        while True:
            try:
                line = self.lines.get(timeout=max(0, deadline - time.perf_counter()))
            except queue.Empty as exc:
                raise TimeoutError('request timed out after '+str(self.timeout)+' seconds') from exc
            if line is None:
                raise RuntimeError('engine exited before response')
            reply = json.loads(line)
            if 'event' in reply and 'id' not in reply:
                continue
            if reply.get('id') != obj['id']:
                raise RuntimeError('response ID mismatch')
            if 'error' in reply:
                raise RuntimeError('engine error: '+str(reply['error']))
            if reply.get('skipped'):
                raise RuntimeError('engine skipped request')
            if reply.get('provisional'):
                continue
            return reply, (time.perf_counter() - start) * 1000

    def close(self):
        if self.proc.poll() is None:
            # EOF lets the host stop/reap its owned decision server normally.
            # Termination is reserved for a host that cannot finish shutdown.
            try:
                self.proc.stdin.close()
            except OSError:
                pass
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    self.proc.kill(); self.proc.wait()
        self.proc.stdin.close(); self.proc.stdout.close(); self.log.close()


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary', required=True, type=Path)
    p.add_argument('--workspace', required=True, type=Path)
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--profile', choices=PROFILES, default='full')
    p.add_argument('--suite', choices=SUITES, default='en-ar-v1')
    p.add_argument('--manifest', type=Path, help='use an already prepared, frozen suite manifest')
    p.add_argument('--mode', choices=('hybrid','lexical'), default='hybrid')
    p.add_argument('--repetitions', type=int, default=1)
    p.add_argument('--timeout', type=float, default=180)
    p.add_argument('--index-timeout', type=float, default=7200)
    p.add_argument('--resume', action='store_true')
    p.add_argument('--skip-index', action='store_true')
    p.add_argument('--index-snapshot', type=Path,
                   help='copy the private-index/index.sqlite of a completed run on the same manifest')
    p.add_argument('--probe-endpoint', action='store_true', help='observe configured HTTP model and validate a 768-dimensional text embedding before indexing')
    p.add_argument('--index-fixed-vectors', action='store_true',
                   help='index with a local fixed-vector fixture for lexical natural-v1 runs without an embedding model')
    p.add_argument('--candidate-trace', action='store_true', help='record engine candidate diagnostics where available')
    p.add_argument('--desktop-settings-json', help=argparse.SUPPRESS)
    args = p.parse_args(argv)
    if args.repetitions < 1 or args.timeout <= 0 or args.index_timeout <= 0:
        p.error('repetitions and timeouts must be positive')
    if args.profile == 'pilot' and args.suite != 'natural-v1' and not args.manifest:
        p.error('the pilot profile is available for natural-v1')
    binary = args.binary.resolve(strict=True)
    workspace, out = args.workspace.resolve(), args.out.resolve()
    workspace.mkdir(parents=True, exist_ok=True); out.mkdir(parents=True, exist_ok=True)
    if args.manifest:
        suite_file = args.manifest.resolve(strict=True)
    else:
        if args.suite == 'natural-v1':
            from scripts.bench.natural_suite import prepare_suite
        elif args.suite == 'hard-v2':
            from scripts.bench.hard_suite import prepare_suite
        else:
            from scripts.bench.suite import prepare_suite
        suite_file = Path(prepare_suite(workspace, profile=args.profile)).resolve()
    root = suite_file.parent
    if out.is_relative_to(root/'assets') or workspace == out:
        raise ValueError('output must be outside indexed assets and distinct from workspace')
    suite = json.loads(suite_file.read_text(encoding='utf-8'))
    natural = suite.get('suite_id') == 'snapx-natural-v1'
    if args.index_fixed_vectors and (not natural or args.mode != 'lexical' or args.probe_endpoint):
        p.error('--index-fixed-vectors requires a lexical natural-v1 run without --probe-endpoint')
    if natural:
        from scripts.bench.natural_suite import verify_profile
        verify_profile(suite, root)
    else:
        verify_suite(root, suite)
    env = os.environ.copy()
    product_config = desktop_environment(env, json.loads(args.desktop_settings_json)) if args.desktop_settings_json is not None else None
    # Isolate settings/indexes while retaining the user's installed model resources.
    # Otherwise private XDG_DATA_HOME silently disables an existing OCR installation.
    resource_data, _ = desktop_directories(env)
    installed_ocr = resource_data/'ocr'
    ocr_helper = installed_ocr/'bin'/'snapx-ocr'
    if 'SNAPX_OCR' not in env and ocr_helper.is_file() and os.access(ocr_helper, os.X_OK):
        env['SNAPX_OCR'] = str(ocr_helper.resolve())
    if 'TESSDATA_PREFIX' not in env and (installed_ocr/'tessdata'/'ara.traineddata').is_file():
        env['TESSDATA_PREFIX'] = str((installed_ocr/'tessdata').resolve())
    installed_models = resource_data/'Models'
    if 'SNAPX_MODELS' not in env and installed_models.is_dir():
        env['SNAPX_MODELS'] = str(installed_models.resolve())
    for key in ('CONFIG','DATA','CACHE','STATE','RUNTIME'):
        directory = out / ('xdg-'+key.lower()); directory.mkdir(mode=0o700, exist_ok=True)
        env['XDG_'+key+('_DIR' if key == 'RUNTIME' else '_HOME')] = str(directory)
    env['SNAPX_ROOT'] = str(out / 'profile')
    env.pop('LLVM_PROFILE_FILE', None)
    chosen_env = {k:env.get(k) for k in ('SNAPX_MODELS','SNAPX_DEVICE','SNAPX_EMBED_MODEL','SNAPX_EMBED_PARALLEL','SNAPX_OCR','TESSDATA_PREFIX','SNAPX_GGML_DIR')}
    chosen_env['SNAPX_EMBED_URL'] = endpoint(env.get('SNAPX_EMBED_URL'))
    # Hash the raw endpoint too, including any credentials, without exposing them.
    chosen_env['endpoint_hash'] = hashlib.sha256(env.get('SNAPX_EMBED_URL','').encode()).hexdigest()
    try:
        git = subprocess.check_output(['git','rev-parse','HEAD'], cwd=Path(__file__).resolve().parents[2], text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError): git = None
    system = {'binary':str(binary),'binary_sha256':digest(binary),'repository_head':git,'platform':platform.platform(),'environment':chosen_env,'mode':args.mode,'config_isolation':'private Snapx profile','search_limit':10,'retry_policy':'none','timeout_seconds':args.timeout,'index_timeout_seconds':args.index_timeout,'cache_policy':'first_seen or repeated_input per query; no cache hit is inferred; OS caches not flushed','repetitions':args.repetitions,'probe_endpoint':args.probe_endpoint}
    if product_config is not None:
        system['desktop_configuration'] = product_config
        system['desktop_settings_sha256'] = hashlib.sha256(args.desktop_settings_json.encode()).hexdigest()
        system['decision_request_mode'] = 'desktop asynchronous worker'
    system.update(benchmark_sources=benchmark_sources(), python_version=platform.python_version(),
                  sqlite_version=sqlite3.sqlite_version, suite_variant='natural-v1' if natural else args.suite,
                  candidate_trace=args.candidate_trace, index_fixed_vectors=args.index_fixed_vectors)
    snapshot_stage = None
    if args.index_snapshot:
        if args.index_fixed_vectors:
            p.error('--index-snapshot reuses the original run’s vectors')
        snapshot_stage = tempfile.TemporaryDirectory(dir=out)
        snapshot_file = Path(snapshot_stage.name) / 'index.sqlite'
        system['index_snapshot'] = copy_benchmark_index(args.index_snapshot.resolve(strict=True), snapshot_file,
                                                       suite_file, args.mode)
    suite_hash = hashlib.sha256(suite_file.read_bytes()).hexdigest()
    identity = {'suite_sha256':suite_hash,'system':system,'suite_root':str(root)}
    fingerprint = hashlib.sha256(storage.encode(identity).encode()).hexdigest()
    run_id = fingerprint[:24]
    index = out/'private-index'; marker = out/'index-fingerprint.json'
    db = storage.runs_db(out/'runs.sqlite')
    existing = db.execute('SELECT status FROM runs WHERE id=?',(run_id,)).fetchone()
    if existing and not args.resume:
        db.close()
        raise ValueError('matching run exists; use --resume or a new output directory')
    other = db.execute('SELECT id FROM runs WHERE id != ?',(run_id,)).fetchone()
    if other:
        db.close()
        raise ValueError('output belongs to a different fingerprint; use a new output directory')
    storage.corpus_db(out/'corpus.sqlite', suite)
    info = {'suite_id':suite.get('suite_id'),'suite_sha256':suite_hash,'suite_root':str(root),'expected_samples':len(suite['queries'])*args.repetitions,'index_path':str(index),'system':system}
    with db:
        db.execute('INSERT OR IGNORE INTO systems VALUES (?,?)',(run_id,storage.encode(system)))
        db.execute('INSERT OR IGNORE INTO runs VALUES (?,?,?,?,?,?,?,?)',(run_id,fingerprint,run_id,now(),None,'running',None,storage.encode(info)))
        db.execute("UPDATE runs SET status='running',finished=NULL WHERE id=?",(run_id,))
    try:
        if args.probe_endpoint:
            try:
                info['endpoint_observation'] = endpoints.observe(env.get('SNAPX_EMBED_URL'), env.get('SNAPX_EMBED_MODEL'), timeout=args.timeout, api_key=env.get('SNAPX_BENCH_API_KEY'))
            except Exception as exc:
                info['endpoint_observation'] = {'status':'failed','error_type':type(exc).__name__}
                with db: db.execute('UPDATE runs SET info_json=? WHERE id=?',(storage.encode(info),run_id))
                raise RuntimeError('embedding endpoint preflight failed ('+type(exc).__name__+')') from None
            with db: db.execute('UPDATE runs SET info_json=? WHERE id=?',(storage.encode(info),run_id))
        if args.skip_index or (args.resume and existing):
            if not index.exists() or not marker.exists() or json.loads(marker.read_text()).get('fingerprint') != fingerprint:
                raise ValueError('private index marker does not match this fingerprint')
        else:
            if index.exists() or marker.exists():
                raise ValueError('private index already exists; use a fresh output directory')
            start = time.perf_counter()
            if snapshot_stage:
                index.mkdir(mode=0o700)
                snapshot_file.replace(index / 'index.sqlite')
                # Opening the writable store via status finishes additive schema migrations before timing queries.
                command = [str(binary), 'status', '--index', str(index)]
            else:
                command = [str(binary), 'index', str(root/'assets'), '--include-datasets', '--index', str(index)]
            index_env = fixed_vectors.indexing_environment(env) if args.index_fixed_vectors else nullcontext(env)
            with (out/'index.stdout.log').open('w') as stdout, (out/'index.stderr.log').open('w') as stderr, index_env as ingest_env:
                result = subprocess.run(command, env=ingest_env, stdout=stdout, stderr=stderr, timeout=args.index_timeout)
            elapsed = (time.perf_counter()-start)*1000
            if result.returncode:
                raise RuntimeError('index failed with exit code '+str(result.returncode)+'; see index.stderr.log')
            marker.write_text(storage.encode({'fingerprint':fingerprint}))
            with db: db.execute('UPDATE runs SET indexing_ms=? WHERE id=?',(elapsed,run_id))
        if snapshot_stage:
            snapshot_stage.cleanup()
        # Read the private engine database without mutating it, and reconcile against the suite.
        coverage = {}
        coverage_by_language_format = {}
        conn = sqlite3.connect('file:' + str(index/'index.sqlite') + '?mode=ro', uri=True)
        try:
            indexed = {path: (state, detail, segments, vectors) for path,state,detail,segments,vectors in conn.execute('''SELECT f.path,f.state,f.detail,COUNT(s.id),COUNT(s.vec) FROM files f LEFT JOIN segments s ON s.file=f.id GROUP BY f.id''')}
            for asset in suite['assets']:
                modality = asset['modality']
                state, detail, segments, vectors = indexed.get(str((root/asset['path']).resolve()), ('missing',None,0,0))
                suffix = Path(asset['path']).suffix.lower()
                for group, key in ((coverage, modality), (coverage_by_language_format, f"{asset.get('language', 'und')}:{suffix}")):
                    entry = group.setdefault(key, {'assets':0,'states':{},'segments':0,'vectors':0})
                    entry['assets'] += 1
                    entry['states'][state] = entry['states'].get(state,0)+1
                    entry['segments'] += segments
                    entry['vectors'] += vectors
            info['index_coverage'] = coverage
            if natural:
                info['index_coverage_by_language_format'] = coverage_by_language_format
            with db: db.execute('UPDATE runs SET info_json=? WHERE id=?',(storage.encode(info),run_id))
        finally:
            conn.close()
        completed = {(q,r) for q,r in db.execute('SELECT query_id,repetition FROM results WHERE run_id=?',(run_id,))}
        server = None
        active_roots = None
        try:
            for repetition in range(args.repetitions):
                for q in suite['queries']:
                    if (q['id'],repetition) in completed: continue
                    if server is None:
                        server = Server([str(binary),'serve','--idle','600','--index',str(index)],env,out/'serve.stderr.log',args.timeout)
                        active_roots = None
                    reply = None; latency = None; error = None; status = 'ok'
                    try:
                        request, authorized_roots = query_request(q, root, args.mode, desktop=product_config is not None,
                                                                  explain=natural, candidates=args.candidate_trace)
                        if active_roots != authorized_roots:
                            server.request({'id':0,'op':'configure','roots':authorized_roots,'skipped':[],'types':[]})
                            active_roots = authorized_roots
                        reply, latency = server.request(request)
                        intentional_nonsemantic = reply.get('mode') == 'metadata' or bool(reply.get('clarification'))
                        if args.mode == 'hybrid' and reply.get('meaning') is not True and not intentional_nonsemantic:
                            status, error = 'semantic_unavailable', 'engine returned meaning=false or omitted meaning'
                    except Exception as exc:
                        status = 'timeout' if isinstance(exc, TimeoutError) else 'error'
                        error = str(exc)
                        server.close(); server = None
                    with db:
                        db.execute('INSERT INTO results VALUES (?,?,?,?,?,?,?,?)',(run_id,q['id'],repetition,'first_seen' if repetition == 0 else 'repeated_input',status,latency,error,storage.encode(reply) if reply is not None else None))
                        if reply:
                            for rank,hit in enumerate(reply.get('hits',[]),1):
                                db.execute('INSERT INTO hits VALUES (?,?,?,?,?)',(run_id,q['id'],repetition,rank,storage.encode(hit)))
        finally:
            if server: server.close()
        errors = db.execute("SELECT COUNT(*) FROM results WHERE run_id=? AND status != 'ok'",(run_id,)).fetchone()[0]
        with db: db.execute('UPDATE runs SET status=?,finished=? WHERE id=?',('completed_with_errors' if errors else 'completed',now(),run_id))
    except BaseException:
        with db: db.execute("UPDATE runs SET status='failed',finished=? WHERE id=?",(now(),run_id))
        raise
    finally:
        generated = report.generate(db,suite,root,out,run_id)
        if natural:
            from scripts.bench import analyze
            analyze.generate(out)
        if product_config is not None:
            print(report.terminal_summary(generated, out), flush=True)
        db.close()
    print('Run '+run_id+' reports: '+str(out/'report.html'))
    return 1 if errors else 0


if __name__ == '__main__':
    sys.exit(main())
