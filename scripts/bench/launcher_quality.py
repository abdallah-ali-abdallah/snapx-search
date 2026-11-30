"""Score the first five file rows rendered by the real Snapx GTK launcher."""
import argparse
from contextlib import closing
from datetime import datetime
import json
import os
from pathlib import Path
import shlex
import shutil
import sqlite3
import subprocess
import sys
import threading
import time
from zoneinfo import ZoneInfo

from scripts.bench import compare, report, runner
from scripts.bench.storage import logical_index
from scripts.testbed.benchmark_launcher import display

APP_ID = 'org.snapxsearch.Snapx'
POLL_SECONDS = .005


def relay(command):
    """Log IPC while forwarding the exact bytes to and from the native engine."""
    directory = Path(os.environ['SNAPX_LAUNCHER_BENCH_LOG'])
    engine = subprocess.Popen([os.environ['SNAPX_LAUNCHER_BENCH_ENGINE'], *command],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def forward(source, destination, logfile, without_rescue=False):
        with logfile.open('ab', buffering=0) as events:
            for line in source:
                value = json.loads(line)
                if without_rescue and 'rescue' in value:
                    del value['rescue']
                    line = json.dumps(value, ensure_ascii=False).encode() + b'\n'
                entry = json.dumps({'ns': time.monotonic_ns(), 'value': value},
                                   ensure_ascii=False).encode()
                events.write(entry + b'\n')
                try:
                    destination.write(line)
                    destination.flush()
                except BrokenPipeError:
                    break

    def requests():
        forward(sys.stdin.buffer, engine.stdin, directory / 'requests.jsonl',
                without_rescue=os.environ.get('SNAPX_LAUNCHER_BENCH_NO_RESCUE') == '1')
        engine.stdin.close()

    threading.Thread(target=requests, daemon=True).start()
    forward(engine.stdout, sys.stdout.buffer, directory / 'replies.jsonl')
    return engine.wait()


class IpcLog:
    def __init__(self, directory):
        self.requests = (directory / 'requests.jsonl').open('rb')
        self.replies = (directory / 'replies.jsonl').open('rb')

    @staticmethod
    def read(log):
        while True:
            start = log.tell()
            line = log.readline()
            if not line.endswith(b'\n'):
                log.seek(start)
                return
            yield json.loads(line)

    def wait_for_search(self, query, dispatch):
        requests = {}
        replies = {}
        provisional = {}
        self.words_ns = None
        self.early_semantic_ns = None
        while time.monotonic_ns() - dispatch < 12_000_000_000:
            for record in self.read(self.requests):
                request = record['value']
                if record['ns'] >= dispatch and request.get('op') == 'search' and request['query'] == query:
                    requests[request['id']] = request.get('meaning', True)
            for record in self.read(self.replies):
                if record['ns'] >= dispatch:
                    reply = record['value']
                    if reply.get('provisional'):
                        provisional.setdefault(reply['id'], record['ns'])
                    else:
                        replies[reply['id']] = record
            for request_id in sorted(requests.keys() & replies.keys()):
                record = replies.pop(request_id)
                reply = record['value']
                if reply.get('skipped'):
                    continue
                if reply.get('error'):
                    raise RuntimeError(reply['error'])
                if requests[reply['id']]:
                    if reply.get('meaning') is not True:
                        raise RuntimeError('launcher semantic pass unavailable')
                    self.early_semantic_ns = provisional.get(reply['id'])
                    return record
                self.words_ns = record['ns']
            time.sleep(POLL_SECONDS)
        raise TimeoutError('launcher did not finish a semantic search for ' + query)

    def close(self):
        self.requests.close()
        self.replies.close()


def children(node):
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is not None:
            yield child


def walk(node):
    yield node
    for child in children(node):
        yield from walk(child)


def find_app(atspi, pid, app):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline and app.poll() is None:
        desktop = atspi.get_desktop(0)
        if desktop:
            for accessible in children(desktop):
                if accessible.get_process_id() == pid:
                    return accessible
        time.sleep(.04)
    raise RuntimeError('launcher did not register with the private accessibility bus')


def displayed_results(atspi, result_list, path_by_name):
    results = []
    for row in children(result_list):
        if not row.get_state_set().contains(atspi.StateType.SHOWING):
            continue
        content = list(children(row))
        if not content or all(w.get_role() == atspi.Role.LABEL for w in content):
            continue  # a section heading or a placeholder, rather than a result
        # The first label in a file result is its displayed title. The fixture
        # uses unique basenames, which map a rendered label to one file.
        title = next((w.get_name() for w in walk(row) if w.get_role() == atspi.Role.LABEL), None)
        if title is None:
            raise RuntimeError('a rendered result is missing its title')
        path = path_by_name.get(title.strip('\u2066\u2069'))
        results.append({'path': path} if path is not None else {'title': title})
    return results


def prepare_session(args, suite):
    result_root = args.out
    result_root.mkdir(parents=True)
    for key, leaf in [('XDG_CONFIG_HOME', 'config'), ('XDG_DATA_HOME', 'data'),
                      ('XDG_CACHE_HOME', 'cache'), ('XDG_STATE_HOME', 'state'),
                      ('XDG_RUNTIME_DIR', 'runtime')]:
        path = result_root / leaf
        path.mkdir(mode=0o700)
        os.environ[key] = str(path)
    for key in list(os.environ):
        if key.startswith('SNAPX_') or key in ('WAYLAND_DISPLAY', 'NO_AT_BRIDGE', 'AT_SPI_BUS_ADDRESS'):
            del os.environ[key]
    env = dict(ATSPI_DBUS_IMPLEMENTATION='dbus-daemon', GTK_A11Y='atspi',
               GIO_USE_VFS='local', XDG_CURRENT_DESKTOP='gtk')
    os.environ.update(env, GDK_BACKEND='x11', GSK_RENDERER='cairo', GSETTINGS_BACKEND='memory',
                      GDK_SCALE='1', GDK_DPI_SCALE='1', TZ=suite['timezone'],
                      SNAPX_DEVICE='cpu', SNAPX_MODELS=str(args.models), SNAPX_GGML_DIR=str(args.llama_lib))
    subprocess.run(['dbus-update-activation-environment', 'XDG_RUNTIME_DIR', *env], check=True)
    config = result_root / 'config/snapx'
    config.mkdir()
    (config / 'clipboard.json').write_text('{"enabled":false}')
    settings = {
        'roots': [str(args.suite.parent / 'assets')], 'onboarded': True,
        'launcher_auto_index': False, 'omarchy_integration': False, 'embedding_source': 'local',
        'decision': {'enabled': True, 'source': 'api', 'search_profile': 'first_hit',
                     'api': {'protocol': 'systemone_typed', 'model': args.model, 'base_url': args.endpoint},
                     'policy': {'deadline_ms': 250, 'routing_threshold': .7}},
    }
    (config / 'settings.json').write_text(json.dumps(settings), encoding='utf-8')
    index = result_root / 'data/snapx/index/index.sqlite'
    index.parent.mkdir(parents=True)
    with (closing(sqlite3.connect(args.index.as_uri() + '?mode=ro', uri=True)) as source,
          closing(sqlite3.connect(index)) as target):
        source.backup(target)
    if logical_index(index) != logical_index(args.index):
        raise RuntimeError('launcher index differs from the frozen index')
    binaries = result_root / 'bin'
    binaries.mkdir()
    launcher = binaries / 'snapx-quick'
    shutil.copy2(args.build / 'snapx-quick', launcher)
    wrapper = binaries / 'snapx'
    command = shlex.join([sys.executable, '-m', 'scripts.bench.launcher_quality', '--relay'])
    wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding='utf-8')
    wrapper.chmod(0o700)
    os.environ.update(SNAPX_LAUNCHER_BENCH_ENGINE=str(args.build / 'snapx'),
                      SNAPX_LAUNCHER_BENCH_LOG=str(result_root))
    if args.without_rescue:
        os.environ['SNAPX_LAUNCHER_BENCH_NO_RESCUE'] = '1'
    return launcher, index


def measure(args):
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
    suite = json.loads(args.suite.read_text())
    zone = ZoneInfo(suite['timezone'])
    fixture_week = datetime.fromisoformat(suite['clock_date']).isocalendar()[:2]
    if datetime.now(zone).isocalendar()[:2] != fixture_week:
        raise ValueError('regenerate this relative-date fixture for the current calendar week')
    runner.verify_suite(args.suite.parent, suite)
    for asset in suite['assets']:
        if (args.suite.parent / asset['path']).stat().st_mtime != asset['modified']:
            raise ValueError('asset modification date changed: ' + asset['id'])
    launcher, index = prepare_session(args, suite)
    path_to_id = {str(args.suite.parent / a['path']): a['id'] for a in suite['assets']}
    path_by_name = {Path(path).name: path for path in path_to_id}
    assert len(path_by_name) == len(path_to_id)
    rows = []
    with display(args.xvfb, args.out) as screen, (args.out / 'app.log').open('w') as log:
        os.environ['DISPLAY'] = screen
        Atspi.init()
        app = subprocess.Popen([launcher, '--background'], stdout=log, stderr=log)
        ipc = None
        try:
            deadline = time.monotonic() + 15
            while not (args.out / 'replies.jsonl').is_file():
                if app.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('launcher search child failed to start')
                time.sleep(.03)
            ipc = IpcLog(args.out)
            warmup = next(iter(path_by_name))
            start = time.monotonic_ns()
            subprocess.run([launcher, '--search', warmup], check=True, stdout=log, stderr=log, timeout=10)
            ipc.wait_for_search(warmup, start)
            accessible = find_app(Atspi, app.pid, app)
            result_list = next(node for node in walk(accessible) if node.get_role() == Atspi.Role.LIST)
            time.sleep(.08)
            if {'path': path_by_name[warmup]} not in displayed_results(Atspi, result_list, path_by_name):
                raise RuntimeError('known file is missing from the rendered warmup rows')
            with (args.out / 'rows.jsonl').open('w', encoding='utf-8', buffering=1) as observations:
                for query in suite['queries']:
                    start = time.monotonic_ns()
                    subprocess.run([launcher, '--search', query['text']], check=True, stdout=log, stderr=log, timeout=10)
                    meaning = ipc.wait_for_search(query['text'], start)
                    # Give the configured GTK event loop time to deliver and lay out
                    # the real rows after the explicitly matched semantic reply.
                    time.sleep(.05)
                    panel = displayed_results(Atspi, result_list, path_by_name)
                    files = [hit for hit in panel if 'path' in hit]
                    trace = meaning['value']['decision_trace']['plan']['trace']
                    verification = meaning['value']['decision_trace'].get('rescue', {}).get('verification', {})
                    row = {
                        'query_id': query['id'], 'query_text': query['text'], 'behavior': query['behavior'],
                        'language': query['language'], 'format': query['format'], 'intent': query['intent'],
                        'source_family_id': query['source_family_id'], 'status': 'ok',
                        'hits': files, 'panel': panel,
                        'metrics': report.calculate(query, files, path_to_id),
                        'panel_metrics': report.calculate(query, panel, path_to_id),
                        'keyword_reply_ms': (ipc.words_ns - start) / 1e6 if ipc.words_ns else None,
                        'first_semantic_reply_ms': ((ipc.early_semantic_ns or meaning['ns']) - start) / 1e6,
                        'latency_ms': (meaning['ns'] - start) / 1e6,
                        'model_requests': trace['request_count'] + verification.get('trace', {}).get(
                            'request_count', int(bool(verification))),
                        'model_failed': trace['model_failed'] or 'error' in verification,
                    }
                    observations.write(json.dumps(row, ensure_ascii=False) + '\n')
                    rows.append(row)
        finally:
            if ipc:
                ipc.close()
            if app.poll() is None:
                subprocess.run([launcher, '--quit'], stdout=log, stderr=log, timeout=8)
                try:
                    app.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    app.terminate()
                    app.wait(timeout=5)
    if datetime.now(zone).isocalendar()[:2] != fixture_week:
        raise RuntimeError('relative-date benchmark crossed a calendar week boundary')
    if logical_index(index) != logical_index(args.index):
        raise RuntimeError('launcher modified the frozen index')
    summary = report.summarize(rows)
    print(json.dumps({**summary, 'model_requests': sum(r['model_requests'] for r in rows)},
                     ensure_ascii=False), flush=True)
    (args.out / 'provenance.json').write_text(json.dumps({
        'suite_sha256': runner.digest(args.suite), 'logical_index_sha256': logical_index(index),
        'launcher_sha256': runner.digest(launcher), 'engine_sha256': runner.digest(args.build / 'snapx'),
        'endpoint': args.endpoint, 'model': args.model, 'samples': len(rows),
        'without_rescue': args.without_rescue}, indent=2) + '\n')


def summarize(baseline, candidate):
    loaded = [p.resolve() for p in (baseline, candidate)]
    evidence = [json.loads((p / 'provenance.json').read_text()) for p in loaded]
    for key in ('suite_sha256', 'logical_index_sha256', 'endpoint', 'model', 'samples'):
        if evidence[0][key] != evidence[1][key]:
            raise ValueError('incomparable runs: ' + key)
    left, right = ([json.loads(line) for line in (p / 'rows.jsonl').read_text().splitlines()]
                   for p in loaded)
    if [r['query_id'] for r in left] != [r['query_id'] for r in right]:
        raise ValueError('incomparable query IDs or order')
    pairs = [(a['source_family_id'], a, b) for a, b in zip(left, right, strict=True)]

    def arm(rows):
        panel = report.summarize([{**r, 'metrics': r['panel_metrics']} for r in rows])
        return {**report.summarize(rows),
                'panel_hit@1': panel['hit@1'], 'panel_hit@5': panel['hit@5'],
                'model_requests': sum(r['model_requests'] for r in rows),
                'model_failures': sum(r['model_failed'] for r in rows)}

    return {'baseline': arm(left), 'candidate': arm(right),
            'paired': {metric: compare._bootstrap(pairs, metric) for metric in ('hit@1', 'hit@5')},
            'slices': {k: {
                value: {part: arm([r for r in rows if r[k] == value])
                        for part, rows in (('baseline', left), ('candidate', right))}
                for value in sorted({r[k] for r in left})
            } for k in ('language', 'intent', 'format')},
            'provenance': evidence}


def main():
    if sys.argv[1:2] == ['--relay']:
        return relay(sys.argv[2:])
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='operation', required=True)
    run = commands.add_parser('run', help='run inside a private dbus-run-session')
    for name in ('build', 'suite', 'index', 'out', 'models', 'llama-lib', 'xvfb'):
        run.add_argument('--' + name, type=lambda x: Path(x).resolve(), required=True)
    run.add_argument('--endpoint', required=True)
    run.add_argument('--model', default='bench-d3-lite-q8')
    run.add_argument('--without-rescue', action='store_true')
    summary = commands.add_parser('compare')
    summary.add_argument('baseline', type=Path)
    summary.add_argument('candidate', type=Path)
    args = parser.parse_args()
    if args.operation == 'run':
        address = os.environ.get('DBUS_SESSION_BUS_ADDRESS', '')
        if not address.startswith('unix:path=/tmp/dbus-'):
            parser.error('use a private dbus-run-session')
        measure(args)
    else:
        print(json.dumps(summarize(args.baseline, args.candidate), ensure_ascii=False, indent=2))


if __name__ == '__main__':
    raise SystemExit(main())
