"""Measure rendered GTK rows for the 15 matched lease controls in natural-v1."""

import argparse
from collections import Counter, defaultdict
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import sqlite3
import subprocess
import sys
import time
from urllib.parse import urlsplit

from scripts.bench import launcher_quality as gtk_bench, runner
from scripts.bench.storage import logical_index
from scripts.testbed.benchmark_launcher import display

QUIET_NS = 125_000_000


def loopback(url):
    parsed = urlsplit(url)
    return parsed.scheme in ('http', 'https') and parsed.hostname in ('localhost', '127.0.0.1', '::1')


def read_settings(args, roots):
    saved = json.loads(args.settings.read_text())
    settings = {k: v for k, v in saved.items() if k.startswith('embedding_') or k == 'decision'}
    if settings.get('embedding_source') != 'server' or not loopback(settings.get('embedding_endpoint', '')):
        raise ValueError('provide desktop settings with a loopback embedding server for this snapshot')
    decision = settings.get('decision', {})
    if decision.get('enabled') and (decision.get('source') != 'api' or not loopback(decision.get('api', {}).get('base_url', ''))):
        raise ValueError('enabled Decision must use a loopback API for this benchmark')
    return settings | {'roots': roots, 'onboarded': True, 'launcher_auto_index': False,
                       'omarchy_integration': False, 'search_profile': args.profile}


def prepare(args, settings, timezone):
    args.out.mkdir(parents=True, mode=0o700)
    for key in list(os.environ):
        if key.startswith('SNAPX_') or key in ('WAYLAND_DISPLAY', 'NO_AT_BRIDGE', 'AT_SPI_BUS_ADDRESS'):
            del os.environ[key]
    for variable, leaf in [('XDG_CONFIG_HOME', 'config'), ('XDG_DATA_HOME', 'data'),
                           ('XDG_CACHE_HOME', 'cache'), ('XDG_STATE_HOME', 'state'),
                           ('XDG_RUNTIME_DIR', 'runtime')]:
        path = args.out / leaf
        path.mkdir(mode=0o700)
        os.environ[variable] = str(path)
    a11y = dict(ATSPI_DBUS_IMPLEMENTATION='dbus-daemon', GTK_A11Y='atspi',
                GIO_USE_VFS='local', XDG_CURRENT_DESKTOP='gtk')
    os.environ.update(a11y, GDK_BACKEND='x11', GSK_RENDERER='cairo', GSETTINGS_BACKEND='memory',
                      GDK_SCALE='1', GDK_DPI_SCALE='1', TZ=timezone)
    subprocess.run(['dbus-update-activation-environment', 'XDG_RUNTIME_DIR', *a11y], check=True)

    config = args.out / 'config/snapx'
    config.mkdir(mode=0o700)
    settings_file = config / 'settings.json'
    settings_file.touch(mode=0o600)
    settings_file.write_text(json.dumps(settings), encoding='utf-8')
    (config / 'clipboard.json').write_text('{"enabled":false}')
    index = args.out / 'data/snapx/index/index.sqlite'
    index.parent.mkdir(parents=True)
    with (closing(sqlite3.connect(args.index.as_uri() + '?mode=ro', uri=True)) as source,
          closing(sqlite3.connect(index)) as target):
        source.backup(target)
    index_digest = logical_index(index)
    if index_digest != logical_index(args.index):
        raise RuntimeError('copy differs from frozen SQLite input')

    launcher = args.out / 'bin/snapx-quick'
    launcher.parent.mkdir()
    shutil.copy2(args.build / 'snapx-quick', launcher)
    engine = launcher.with_name('snapx-engine')
    shutil.copy2(args.build / 'snapx', engine)
    with (args.out / 'migration.log').open('w') as log:
        subprocess.run([engine, 'status', '--index', index.parent], check=True, stdout=log, stderr=log)
    relay = launcher.with_name('snapx')
    command = shlex.join([sys.executable, '-m', 'scripts.bench.launcher_quality', '--relay'])
    relay.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding='utf-8')
    relay.chmod(0o700)
    os.environ.update(SNAPX_LAUNCHER_BENCH_ENGINE=str(engine),
                      SNAPX_LAUNCHER_BENCH_LOG=str(args.out))
    return launcher, engine, index, index_digest


class Trace:
    def __init__(self, ipc, query, began):
        self.ipc = ipc
        self.query = query
        self.began = began
        self.requests = {}
        self.keyword = self.semantic = self.provisional = None
        self.hit_paths = set()

    def observe(self):
        for record in self.ipc.read(self.ipc.requests):
            req = record['value']
            if record['ns'] >= self.began and req.get('op') == 'search' and req.get('query') == self.query:
                self.requests[req['id']] = req.get('meaning', True)
        for record in self.ipc.read(self.ipc.replies):
            reply = record['value']
            request = reply.get('id')
            if request not in self.requests or record['ns'] < self.began or reply.get('skipped'):
                continue
            self.hit_paths.update(hit['path'] for hit in (reply.get('hits') or []) if 'path' in hit)
            if reply.get('provisional'):
                self.provisional = record
            elif self.requests[request]:
                self.semantic = record
            else:
                self.keyword = record

    def milliseconds(self, record):
        return (record['ns'] - self.began) / 1e6 if record else None


def panel(atspi, result_list, names, trace):
    # The label is UI evidence. Matched replies only disambiguate a title shared
    # by two files, such as the active and archived copies of the same notes.
    paths = []
    unresolved = []
    labels = {atspi.Role.LABEL, atspi.Role.STATIC}
    for row in gtk_bench.children(result_list):
        if not row.get_state_set().contains(atspi.StateType.SHOWING):
            continue
        content = list(gtk_bench.children(row))
        if not content or all(child.get_role() in labels for child in content):
            continue
        title = next((node.get_name() for node in gtk_bench.walk(row) if node.get_role() in labels), None)
        # The row and its children may cross the accessibility bus during separate
        # events. It is only a file observation once its title is visible.
        if not title:
            continue
        title = title.strip('\u2066\u2067\u2068\u2069')
        options = names.get(title, [])
        if len(options) > 1:
            options = [path for path in options if path in trace.hit_paths]
        if len(options) == 1:
            paths.append(options[0])
        else:
            unresolved.append(title)
    return paths, unresolved


def read_entry(atspi, window):
    for node in gtk_bench.walk(window):
        state = node.get_state_set()
        entry = node.get_text_iface() if node.get_role() == atspi.Role.ENTRY or state.contains(atspi.StateType.EDITABLE) else None
        if entry is not None:
            value = atspi.Text.get_text(entry, 0, -1)
            return value if value is not None else ''
    return None


def sample(atspi, window, result_list, names, trace):
    from gi.repository import GLib

    try:
        return read_entry(atspi, window), panel(atspi, result_list, names, trace)
    except GLib.Error as error:
        # GTK may replace a row after AT-SPI listed its ID and before the next
        # accessibility call. Discard that sample and observe the next frame.
        if error.domain != 'atspi_error' or not any(
            reason in str(error) for reason in ('No such interface', 'does not exist', 'UnknownObject')
        ):
            raise
        return None


def wait_for_owner(app):
    until = time.monotonic() + 15
    while app.poll() is None and time.monotonic() < until:
        owner = subprocess.run(
            ['gdbus', 'call', '--session', '--dest', 'org.freedesktop.DBus',
             '--object-path', '/org/freedesktop/DBus', '--method',
             'org.freedesktop.DBus.NameHasOwner', gtk_bench.APP_ID],
            capture_output=True, check=True, timeout=2,
        )
        if owner.stdout.strip() == b'(true,)':
            return
        time.sleep(.025)
    raise RuntimeError('launcher did not register on the private session bus')


def measurement(launcher, app, atspi, window, result_list, ipc, names, query, timeout, log):
    subprocess.run([launcher, '--search', ''], check=True, stdout=log, stderr=log, timeout=5)
    until = time.monotonic() + 3
    cleared = Trace(ipc, '', time.monotonic_ns())
    while time.monotonic() < until:
        frame = sample(atspi, window, result_list, names, cleared)
        if frame and frame[0] in ('', None) and not frame[1][0]:
            break
        time.sleep(.015)
    else:
        raise RuntimeError('prior file rows did not clear before dispatch')

    began = time.monotonic_ns()
    trace = Trace(ipc, query, began)
    dispatch = subprocess.Popen([launcher, '--search', query], stdout=log, stderr=log)
    first = latest = None
    last_change = began
    settled = None
    first_post_semantic = None
    while time.monotonic_ns() - began < timeout * 1e9:
        if app.poll() is not None or dispatch.poll() not in (None, 0):
            raise RuntimeError('launcher exited during search dispatch')
        trace.observe()
        frame = sample(atspi, window, result_list, names, trace)
        if not frame or (frame[0] != query and not trace.requests):
            time.sleep(.01)
            continue
        rows = frame[1]
        observed = time.monotonic_ns()
        if rows != latest:
            latest, last_change = rows, observed
        if first is None and rows[0]:
            first = (observed, rows)
        if trace.semantic:
            if first_post_semantic is None:
                first_post_semantic = observed
            if observed >= max(last_change, first_post_semantic) + QUIET_NS:
                # The quiet period verifies the timestamp of the stable ranked file rows.
                settled = (max(last_change, first_post_semantic), rows)
                break
        time.sleep(.01)
    dispatch.wait(timeout=5)
    semantic = trace.semantic['value'] if trace.semantic else {}
    status = ('timeout' if settled is None else
              'engine_error' if semantic.get('error') else
              'semantic_fallback' if not semantic.get('meaning') else 'ok')

    def observed(value):
        if value is None:
            return None
        stamp, (paths, unidentified) = value
        return {'ms': (stamp - began) / 1e6, 'paths': paths, 'unidentified_titles': unidentified}

    return {
        'status': status, 'first': observed(first), 'settled': observed(settled),
        'keyword_reply_ms': trace.milliseconds(trace.keyword),
        'provisional_reply_ms': trace.milliseconds(trace.provisional),
        'semantic_reply_ms': trace.milliseconds(trace.semantic),
        'has_semantic': semantic.get('meaning') is True,
        'engine_error': semantic.get('error'),
        'first_precedes_semantic': bool(first and trace.semantic and first[0] < trace.semantic['ns']),
    }


def score(observation, assets, query, roots):
    positive = {rel['asset_id'] for rel in query['qrels'] if rel['grade'] > 0}
    allowed = set(query['interpretation']['effective_required']['extensions'])
    paths = observation['paths'] if observation else []
    ids = [assets[path]['id'] for path in paths]
    return {'file_rows': len(paths), 'hit_at_1': bool(ids and ids[0] in positive),
            'hit_at_5': bool(set(ids[:5]) & positive),
            'wrong_format_rows': sum(Path(path).suffix[1:].lower() not in allowed for path in paths),
            'scope_escape_rows': sum(not any(Path(path).is_relative_to(root) for root in roots) for path in paths)}


def percentile(values, fraction):
    values = sorted(values)
    return values[min(len(values) - 1, int((len(values) - 1) * fraction + .5))] if values else None


def summary(rows):
    def phase(name):
        scores = [row['scores'][name] for row in rows]
        samples = [row[name]['ms'] for row in rows if row[name] is not None and row[name]['paths']]
        return {'queries': len(rows), 'no_rendered_file': sum(item['file_rows'] == 0 for item in scores),
                'hit_at_1': sum(item['hit_at_1'] for item in scores),
                'hit_at_5': sum(item['hit_at_5'] for item in scores),
                'wrong_format_queries': sum(item['wrong_format_rows'] > 0 for item in scores),
                'wrong_format_rows': sum(item['wrong_format_rows'] for item in scores),
                'scope_escape_rows': sum(item['scope_escape_rows'] for item in scores),
                'file_latency_ms': {'samples': len(samples), 'p50': percentile(samples, .5), 'p95': percentile(samples, .95)}}
    return {'status': dict(Counter(row['status'] for row in rows)),
            'first_precedes_semantic': sum(row['first_precedes_semantic'] for row in rows),
            **{phase_name: phase(phase_name) for phase_name in ('first', 'settled')}}


def run(args):
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi

    suite = json.loads(args.suite.read_text())
    runner.verify_suite(args.suite.parent, suite)
    controls = [q for q in suite['queries'] if 'matched_lease_control' in q['tags']]
    if len(controls) != 15 or Counter(q['language'] for q in controls) != dict.fromkeys(suite['languages'], 3):
        raise ValueError('need three frozen lease controls for each of the five languages')
    roots = sorted({tuple(runner.workspace_path(args.suite.parent, p) for p in q['inputs']['allowed_roots'])
                    for q in controls})
    if len(roots) != 1 or any(q['inputs']['manual'] for q in controls):
        raise ValueError('lease controls must share their authorized roots and require no manual filters')
    roots = roots[0]
    settings = read_settings(args, roots)
    launcher, engine, index, digest = prepare(args, settings, controls[0]['context']['timezone'])
    assets = {str((args.suite.parent / a['path']).resolve()): a for a in suite['assets']}
    by_id = {asset['id']: asset for asset in assets.values()}
    names = defaultdict(list)
    for path in assets:
        names[Path(path).name].append(path)
    rows = []
    with display(args.xvfb, args.out) as screen, (args.out / 'app.log').open('w') as log:
        os.environ['DISPLAY'] = screen
        Atspi.init()
        app = subprocess.Popen([launcher, '--background'], stdout=log, stderr=log)
        ipc = None
        try:
            wait_for_owner(app)
            subprocess.run([launcher, '--search', 'lease'], check=True, stdout=log, stderr=log, timeout=10)
            window = gtk_bench.find_app(Atspi, app.pid, app)
            until = time.monotonic() + 15
            while time.monotonic() < until:
                result_list = next((node for node in gtk_bench.walk(window) if node.get_role() == Atspi.Role.LIST), None)
                if result_list and (args.out / 'replies.jsonl').is_file() and (args.out / 'requests.jsonl').is_file():
                    break
                time.sleep(.025)
            else:
                raise RuntimeError('launcher did not start its panel and engine')
            ipc = gtk_bench.IpcLog(args.out)
            warmed = measurement(launcher, app, Atspi, window, result_list, ipc, names, 'lease', args.timeout, log)
            if not warmed['settled'] or not warmed['settled']['paths']:
                raise RuntimeError(f'known in-scope lease file is absent during warmup: {warmed}')
            with (args.out / 'rows.jsonl').open('w', encoding='utf-8', buffering=1) as output:
                for query in controls:
                    row = measurement(launcher, app, Atspi, window, result_list, ipc, names, query['text'], args.timeout, log)
                    row.update(query_id=query['id'], query=query['text'], query_language=query['language'],
                               target_languages=sorted({by_id[rel['asset_id']]['language'] for rel in query['qrels'] if rel['grade'] > 0}),
                               authorized_roots=roots,
                               scores={phase: score(row[phase], assets, query, roots) for phase in ('first', 'settled')})
                    rows.append(row)
                    output.write(json.dumps(row, ensure_ascii=False) + '\n')
        finally:
            if ipc is not None:
                ipc.close()
            if app.poll() is None:
                subprocess.run([launcher, '--quit'], stdout=log, stderr=log, timeout=5)
                try:
                    app.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    app.terminate()
                    app.wait(timeout=5)
    if digest != logical_index(index):
        raise RuntimeError('launcher modified frozen files, passages or vectors')
    result = summary(rows)
    result['per_language'] = {language: summary([row for row in rows if row['query_language'] == language])
                              for language in suite['languages']}
    result['provenance'] = {'suite_sha256': runner.digest(args.suite), 'index_digest': digest,
                            'engine_sha256': runner.digest(engine), 'launcher_sha256': runner.digest(launcher),
                            'profile': args.profile, 'mode': 'hybrid',
                            'settings_sha256': hashlib.sha256(json.dumps(settings, sort_keys=True).encode()).hexdigest()}
    (args.out / 'summary.json').write_text(json.dumps(result, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    print(json.dumps({k: v for k, v in result.items() if k != 'per_language'}, ensure_ascii=False), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('build', 'suite', 'index', 'out', 'settings'):
        parser.add_argument('--' + name, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument('--xvfb', type=Path, default=Path('/usr/bin/Xvfb'))
    parser.add_argument('--profile', choices=('first_hit', 'balanced'), default='first_hit')
    parser.add_argument('--timeout', type=float, default=12.)
    args = parser.parse_args()
    if not os.environ.get('DBUS_SESSION_BUS_ADDRESS', '').startswith('unix:path=/tmp/dbus-'):
        parser.error('run with dbus-run-session to use a private bus')
    run(args)


if __name__ == '__main__':
    main()
