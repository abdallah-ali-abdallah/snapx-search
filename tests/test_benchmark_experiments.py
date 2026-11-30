"""Offline decision experiments: HTTP is a loopback stub, never model inference."""
from contextlib import closing, contextmanager, redirect_stderr, redirect_stdout
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import io
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import threading
import unittest
from unittest.mock import patch

from scripts.bench import calibrate, decision_select, experiments, report, runner


@contextmanager
def stub_server(response, status=200):
    requests = []
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            data = json.dumps({'data': [{'id': 'stub', 'architecture': {'input_modalities': ['text']}}]}).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        def do_POST(self):
            body = self.rfile.read(int(self.headers['Content-Length']))
            requests.append(json.loads(body))
            data = response if isinstance(response, bytes) else json.dumps(response).encode()
            self.send_response(status)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        def log_message(self, *args):
            pass
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}', requests
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


def answer(choice, **fields):
    return {'answers': {'selection': {'choice': choice, **fields}}, 'usage': {'output_tokens': 1}}


def candidates(n=7):
    return [{'path': f'/source/{i}', 'kind': 'doc', 'segment': i, 'excerpt': f'indexed candidate {i}',
             'modified': 1760000000 + i, 'gold_plan': 'DO NOT LEAK', 'qrels': 'DO NOT LEAK'} for i in range(n)]


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.hits = candidates()
        self.context = {'reference_now': '2026-11-17T12:00:00+02:00', 'timezone': 'Africa/Cairo',
                        'week_start': 'monday', 'gold_plan': 'SECRET PLAN', 'qrels': 'SECRET QRELS'}

    def invoke(self, response, set_mode=False, status=200, calibrated=False):
        with stub_server(response, status) as (url, calls):
            result = decision_select.select('find the final report', self.hits, url, 'stub', self.context, set_mode, calibrated)
        return result, calls

    def test_selection_reorders_and_never_sends_gold_or_paths(self):
        result, calls = self.invoke(answer('c2', probabilities={'c2': .8}))
        self.assertEqual(result['status'], 'ok')
        self.assertEqual(result['hits'], [self.hits[2], self.hits[0], self.hits[1]] + self.hits[3:])
        self.assertEqual(len(calls), 1)
        body = calls[0]
        self.assertEqual(len(body['state']['candidates']), 5)
        self.assertEqual(body['state']['candidates'][0]['indexed_text'], 'indexed candidate 0')
        self.assertIn('file_modified', body['state']['candidates'][0])
        self.assertNotIn('gold_plan', json.dumps(body))
        self.assertNotIn('SECRET', json.dumps(body))
        self.assertNotIn('/source/', json.dumps(body))
        self.assertEqual(set(body['state']['clock']), {'reference_now', 'timezone', 'week_start'})

    def test_single_none_and_set_masks(self):
        none, _ = self.invoke(answer('none'))
        self.assertEqual(none['status'], 'ok')
        self.assertEqual(none['hits'], [])
        selected, calls = self.invoke(answer('s5'), set_mode=True)
        self.assertEqual(selected['status'], 'ok')
        self.assertEqual(selected['hits'], [self.hits[0], self.hits[2]])
        self.assertEqual(selected['unverified_hits'], self.hits[5:])
        self.assertEqual(len(calls[0]['questions']['selection']['criteria']), 32)
        empty, _ = self.invoke(answer('s0'), set_mode=True)
        self.assertEqual(empty['status'], 'ok')
        self.assertEqual(empty['hits'], [])
        self.assertEqual(empty['unverified_hits'], self.hits[5:])

    def test_calibrated_gate_preserves_original_below_threshold_and_when_missing(self):
        self.context['dev_confidence_threshold'] = .7
        for choice in ('none', 'c2'):
            for fields in ({'confidence': .69}, {}):
                with self.subTest(choice=choice, fields=fields):
                    result, _ = self.invoke(answer(choice, **fields), calibrated=True)
                    self.assertEqual(result['status'], 'ok')
                    self.assertTrue(result['confidence_gated'])
                    self.assertEqual(result['hits'], self.hits)
                    self.assertEqual(result['decisions'][0]['choice'], choice)

    def test_calibrated_gate_accepts_threshold_and_exposes_abstention_evidence(self):
        self.context['dev_confidence_threshold'] = .7
        selected, _ = self.invoke(answer('c2', confidence=.7), calibrated=True)
        self.assertEqual(selected['status'], 'ok')
        self.assertFalse(selected.get('confidence_gated', False))
        self.assertEqual(selected['hits'], [self.hits[2], self.hits[0], self.hits[1]] + self.hits[3:])
        none, _ = self.invoke(answer('none', confidence=.71), calibrated=True)
        self.assertEqual(none['status'], 'ok')
        self.assertEqual(none['hits'], [])
        self.assertEqual(none['unverified_hits'], self.hits)
        # Below-threshold set selection also retains every original result.
        gated_set, _ = self.invoke(answer('s5', confidence=.69), set_mode=True, calibrated=True)
        self.assertTrue(gated_set['confidence_gated'])
        self.assertEqual(gated_set['hits'], self.hits)

    def test_bad_answers_and_http_fail_open(self):
        cases = [(answer('c9'), False, 200), (answer('s32'), True, 200),
                 (answer('c0', probabilities={'c0': float('nan')}), False, 200),
                 (answer('c0', probabilities={'c0': float('inf')}), False, 200),
                 (answer('c0', probabilities={'c0': -0.1}), False, 200),
                 (answer('c0', probabilities={'not-a-candidate': .9}), False, 200),
                 (answer('c0', confidence=float('nan')), False, 200),
                 (answer('c0', confidence=float('inf')), False, 200),
                 (b'not json', False, 200), (b'error', False, 500)]
        for payload, set_mode, status in cases:
            with self.subTest(payload=payload, set_mode=set_mode, status=status):
                result, _ = self.invoke(payload, set_mode, status)
                self.assertEqual(result['status'], 'fallback')
                self.assertEqual(result['hits'], self.hits)
                self.assertIn('error', result)

    def test_no_evidence_does_not_make_http_request(self):
        with stub_server(answer('c0')) as (url, calls):
            hits = [{'path': '/empty', 'excerpt': ''}]
            result = decision_select.select('query', hits, url, 'stub', self.context)
        self.assertEqual(result['status'], 'unverified')
        self.assertEqual(result['hits'], hits)
        self.assertEqual(calls, [])


class PrecisionAuditTests(unittest.TestCase):
    def test_precision_counts_each_relevant_asset_only_once(self):
        q = {'qrels': [{'asset_id': 'a', 'grade': 3}, {'asset_id': 'b', 'grade': 3}]}
        paths = {str(Path('/a').resolve()): 'a', str(Path('/b').resolve()): 'b', str(Path('/c').resolve()): 'c'}
        hits = [{'path': '/a'}, {'path': '/a'}, {'path': '/b'}, {'path': '/c'}, {'path': '/b'}]
        result = report.calculate(q, hits, paths)
        self.assertEqual(result['precision@5'], 2 / 5)
        self.assertEqual(result['recall@10'], 1.)


class CalibrationSplitTests(unittest.TestCase):
    def test_grid_rejects_validation_and_test_for_both_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'suite.json').write_text(json.dumps({'queries': [], 'assets': []}))
            rules = {'run_info': {'evaluation_split': 'dev', 'suite_root': str(root), 'suite_sha256': 'abc'},
                     'results': []}
            candidate = {'run_info': {'evaluation_split': 'dev', 'suite_sha256': 'abc'}, 'results': []}
            rules_path, candidate_path = root / 'rules.json', root / 'candidate.json'
            for split in ('validation', 'test'):
                for wrong_input in ('rules', 'candidate'):
                    with self.subTest(split=split, wrong_input=wrong_input):
                        rule_data = json.loads(json.dumps(rules))
                        candidate_data = json.loads(json.dumps(candidate))
                        (rule_data if wrong_input == 'rules' else candidate_data)['run_info']['evaluation_split'] = split
                        rules_path.write_text(json.dumps(rule_data))
                        candidate_path.write_text(json.dumps(candidate_data))
                        with self.assertRaisesRegex(ValueError, 'development'):
                            calibrate.grid(rules_path, [candidate_path])


class EvidenceTests(unittest.TestCase):
    def test_hydrates_real_fts_and_excludes_name_and_gold(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.executescript('''
              CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT);
              CREATE TABLE segments(id INTEGER PRIMARY KEY,file INTEGER,kind TEXT);
              CREATE TABLE fts(body TEXT,original TEXT);
              INSERT INTO files VALUES(1,'/a');
              INSERT INTO segments VALUES(1,1,'name'),(2,1,'text'),(3,1,'text');
              INSERT INTO fts(rowid,body,original) VALUES(1,'filename secret','name'),(2,'normalized other','actual other'),(3,'normalized selected','actual selected');
            ''')
            hits = [{'path': '/a', 'segment_id': 3, 'excerpt': 'snippet', 'gold_plan': 'GOLD'},
                    {'path': '/missing', 'excerpt': 'fallback'}]
            hydrated = experiments.indexed_evidence(db, hits)
        self.assertEqual(hydrated[0]['excerpt'], 'actual selected\nactual other')
        self.assertEqual(hydrated[0]['retrieval_excerpt'], 'snippet')
        self.assertEqual(hydrated[0]['evidence_source'], 'indexed_text')
        self.assertNotIn('filename secret', hydrated[0]['excerpt'])
        self.assertNotIn('GOLD', hydrated[0]['excerpt'])
        self.assertEqual(hydrated[1]['excerpt'], 'fallback')
        self.assertEqual(hits[0]['excerpt'], 'snippet')

    def test_clock_context_whitelists_and_excludes_gold(self):
        q = {'text': 'question', 'gold_plan': {'status': 'final'}, 'qrels': [{'asset_id': 'secret'}],
             'context': {'reference_now': '2026-11-17T12:00:00+02:00', 'timezone': 'Africa/Cairo',
                         'week_start': 'monday', 'gold_plan': 'secret', 'scenario_id': 'secret', 'hidden_answer': 'secret'}}
        context = experiments.clock_context(q, .7, Path('/tmp/corpus'))
        self.assertEqual(context['reference_now'], q['context']['reference_now'])
        self.assertEqual(context['timezone'], 'Africa/Cairo')
        self.assertEqual(context['week_start'], 'monday')
        self.assertEqual(context['asset_root'], '/tmp/corpus/assets')
        self.assertNotIn('secret', json.dumps(context))
        self.assertNotIn('gold_plan', context)


class PreflightTests(unittest.TestCase):
    def make_fixture(self, directory):
        root = Path(directory)
        suite_root = root / 'suite'
        asset = suite_root / 'assets' / 'a.txt'
        asset.parent.mkdir(parents=True)
        asset.write_text('indexed source', encoding='utf-8')
        modified = '2026-11-12T10:00:00+02:00'
        stamp = datetime.fromisoformat(modified).timestamp()
        os.utime(asset, (stamp, stamp))
        suite = {'schema_version': 1, 'suite_id': 'test',
                 'assets': [{'id': 'a', 'path': 'assets/a.txt', 'sha256': runner.digest(asset), 'metadata': {'modified': modified}}],
                 'queries': [{'id': 'q', 'split': 'dev', 'qrels': [{'asset_id': 'a', 'grade': 3}]}]}
        suite_file = suite_root / 'suite.json'
        suite_file.write_text(json.dumps(suite))
        binary = root / 'snapx'
        binary.write_text('fake executable')
        baseline_dir = root / 'baseline'
        baseline_dir.mkdir()
        baseline = {'run_status': 'completed', 'run_info': {'suite_root': str(suite_root),
                    'suite_sha256': runner.digest(suite_file),
                    'system': {'binary': str(binary), 'binary_sha256': runner.digest(binary), 'environment': {}}}}
        (baseline_dir / 'report.json').write_text(json.dumps(baseline))
        return baseline_dir, suite_file, asset, binary

    def test_experiment_sends_indexed_evidence_not_benchmark_judgments(self):
        with tempfile.TemporaryDirectory() as temp:
            base, suite_file, asset, binary = self.make_fixture(temp)
            suite = json.loads(suite_file.read_text())
            suite['queries'][0].update(intent_id='intent', text='find the final note', language='en',
                track='text', behavior='retrieve', gold_plan={'private_answer': 'GOLD_PLAN_SECRET'},
                context={'reference_now': '2026-11-17T12:00:00+02:00', 'timezone': 'Africa/Cairo',
                         'hidden': 'CONTEXT_SECRET'})
            suite_file.write_text(json.dumps(suite))
            baseline = json.loads((base / 'report.json').read_text())
            baseline['run_info']['suite_sha256'] = runner.digest(suite_file)
            (base / 'report.json').write_text(json.dumps(baseline))
            index = base / 'private-index'
            index.mkdir()
            with closing(sqlite3.connect(index / 'index.sqlite')) as db:
                db.executescript("CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT);"
                    "CREATE TABLE segments(id INTEGER PRIMARY KEY,file INTEGER,kind TEXT);"
                    "CREATE TABLE fts(body TEXT,original TEXT);")
                db.execute('INSERT INTO files VALUES (?,?)', (1, str(asset)))
                db.execute('INSERT INTO segments VALUES (?,?,?)', (1, 1, 'text'))
                db.execute('INSERT INTO fts(rowid,body,original) VALUES (?,?,?)', (1, 'normalized', 'ACTUAL INDEXED SOURCE'))
                db.commit()
            class FakeServer:
                def __init__(self, *args): pass
                def request(self, request):
                    if request['op'] == 'configure': return ({'ok': True}, 0)
                    return ({'meaning': True, 'hits': [{'path': str(asset), 'kind': 'doc',
                            'segment_id': 1, 'excerpt': 'old snippet'}]}, 0)
                def close(self): pass
            with stub_server(answer('c0')) as (url, calls), patch.object(runner, 'Server', FakeServer), \
                    patch.object(experiments.report, 'generate'), redirect_stdout(io.StringIO()):
                status = experiments.main(['--baseline', str(base), '--out', str(Path(temp) / 'out'),
                                           '--strategy', 'select', '--endpoint', url, '--model', 'stub'])
            self.assertEqual(status, 0)
            self.assertEqual(len(calls), 1)
            evidence = calls[0]['state']['candidates'][0]['indexed_text']
            self.assertEqual(evidence, 'ACTUAL INDEXED SOURCE')
            sent = json.dumps(calls[0])
            self.assertNotIn('GOLD_PLAN_SECRET', sent)
            self.assertNotIn('CONTEXT_SECRET', sent)
            self.assertNotIn('qrels', sent)
            self.assertNotIn('old snippet', sent)

    def test_native_parser_rejects_inconsistent_flags_before_io(self):
        base = ['--baseline', '/does/not/exist', '--out', '/does/not/exist', '--strategy']
        for tail in (['select', '--native'], ['select', '--binary', '/fake'],
                     ['strict_verify', '--native', '--binary', '/fake']):
            with self.subTest(tail=tail), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as exc:
                experiments.main(base + tail)
            self.assertEqual(exc.exception.code, 2)

    def test_product_settings_and_async_worker_are_replayed_and_fingerprinted(self):
        with tempfile.TemporaryDirectory() as temp:
            base, suite_file, asset, binary = self.make_fixture(temp)
            suite = json.loads(suite_file.read_text())
            suite['queries'][0].update(intent_id='intent', text='needle', language='en', track='text', behavior='retrieve')
            suite_file.write_text(json.dumps(suite))
            baseline = json.loads((base / 'report.json').read_text())
            baseline['run_info']['suite_sha256'] = runner.digest(suite_file)
            (base / 'report.json').write_text(json.dumps(baseline))
            index = base / 'private-index'
            index.mkdir()
            with closing(sqlite3.connect(index / 'index.sqlite')) as db:
                db.execute('CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT)')
            captured = []
            requests = []
            class FakeServer:
                def __init__(self, command, environment, *args):
                    captured.append(environment.copy())
                def request(self, request):
                    requests.append(request)
                    if request['op'] == 'configure': return ({'ok': True}, 0)
                    return ({'meaning': True, 'hits': [{'path': str(asset), 'kind': 'doc'}]}, 1)
                def close(self): pass
            identities = []
            for profile in ('balanced', 'first_hit'):
                settings = Path(temp) / (profile + '.json')
                settings.write_text(json.dumps({'search_profile': profile,
                    'decision': {'enabled': True, 'source': 'api', 'api': {
                        'model': 'stub', 'base_url': 'http://127.0.0.1:1', 'protocol': 'systemone_typed'}},
                    'unrelated_private_field': 'DO_NOT_INCLUDE'}))
                output = Path(temp) / profile
                with patch.object(runner, 'Server', FakeServer), patch.object(experiments.report, 'generate'), \
                        patch.object(experiments, 'build_opener', side_effect=OSError), redirect_stdout(io.StringIO()):
                    status = experiments.main(['--baseline', str(base), '--out', str(output),
                        '--strategy', 'preplan_compact_rules_status', '--native', '--binary', str(binary),
                        '--product-settings', str(settings), '--async-decision'])
                self.assertEqual(status, 0)
                with closing(sqlite3.connect(output / 'runs.sqlite')) as db:
                    identities.append(db.execute('SELECT id FROM runs').fetchone()[0])
                actual = json.loads(captured[-1]['SNAPX_DECISION_SETTINGS'])
                self.assertEqual(actual['search_profile'], profile)
                self.assertEqual(actual['api']['model'], 'stub')
                self.assertNotIn('DO_NOT_INCLUDE', json.dumps(actual))
                self.assertEqual(captured[-1]['SNAPX_SEARCH_PROFILE'], profile)
            self.assertNotEqual(*identities)
            self.assertTrue(all(q['decision_async'] for q in requests if q['op'] == 'search'))

    def test_preflight_rejects_manifest_asset_mtime_and_binary_drift(self):
        for change, message in [('manifest', 'manifest changed'), ('asset', 'checksum mismatch'),
                                ('mtime', 'modification time changed'), ('binary', 'executable changed')]:
            with self.subTest(change=change), tempfile.TemporaryDirectory() as temp:
                base, suite_file, asset, binary = self.make_fixture(temp)
                if change == 'manifest': suite_file.write_text(suite_file.read_text() + ' ')
                if change == 'asset': asset.write_text('tampered source')
                if change == 'mtime': os.utime(asset, (1000000000, 1000000000))
                if change == 'binary': binary.write_text('different executable')
                with redirect_stdout(io.StringIO()), self.assertRaisesRegex(ValueError, message):
                    experiments.main(['--baseline', str(base), '--out', str(Path(temp) / 'out'), '--strategy', 'rules'])
                self.assertFalse((Path(temp) / 'out' / 'runs.sqlite').exists())


if __name__ == '__main__':
    unittest.main()
