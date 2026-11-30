"""Behavioral tests for the offline benchmark; no model service is needed."""
import contextlib
import hashlib
import io
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
import json
from pathlib import Path
import sqlite3
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from scripts.bench import endpoints, report, runner, storage


def rel(asset, start=None, end=None):
    loc = {'kind': 'file'} if start is None else {'kind': 'time', 'start': start, 'end': end}
    return {'asset_id': asset, 'grade': 3, 'locator': loc}


def query(qrels, behavior='retrieve'):
    return {'qrels': qrels, 'behavior': behavior}


class ScoringTests(unittest.TestCase):
    def setUp(self):
        self.paths = {str(Path('/a').resolve()): 'a', str(Path('/b').resolve()): 'b'}

    def test_hit_is_not_recall_and_duplicates_do_not_inflate_it(self):
        scores = report.calculate(query([rel('a'), rel('b')]),
                                  [{'path': '/a'}, {'path': '/a'}], self.paths)
        self.assertEqual(scores['hit@10'], 1)
        self.assertEqual(scores['recall@10'], .5)
        self.assertEqual(scores['mrr@10'], 1)
        self.assertLess(scores['ndcg@10'], 1)

    def test_partial_grade_contributes_to_ndcg_but_not_strict_recall(self):
        partial = rel('a')
        partial['grade'] = 1
        scores = report.calculate(query([partial, rel('b')]), [{'path': '/a'}], self.paths)
        self.assertEqual(scores['hit@10'], 0)
        self.assertEqual(scores['recall@10'], 0)
        self.assertGreater(scores['ndcg@10'], 0)

    def test_rank_and_multiple_positives(self):
        scores = report.calculate(query([rel('a'), rel('b')]),
                                  [{'path': '/irrelevant'}, {'path': '/b'}, {'path': '/a'}], self.paths)
        self.assertEqual(scores['hit@1'], 0)
        self.assertEqual(scores['hit@5'], 1)
        self.assertEqual(scores['recall@10'], 1)
        self.assertEqual(scores['mrr@10'], .5)

    def test_localization_requires_more_than_start_in_range_or_any_overlap(self):
        loc = {'kind': 'time', 'start': 50, 'end': 51}
        self.assertTrue(report.interval_match({'loc': 50.2, 'loc_end': 50.8}, loc))
        self.assertLess(report.interval_iou({'loc': 0, 'loc_end': 1000}, loc), .5)
        self.assertLess(report.interval_iou({'loc': 50.5, 'loc_end': 500}, loc), .5)
        self.assertFalse(report.interval_match({'loc': 52, 'loc_end': 53}, loc))
        scores = report.calculate(query([rel('a', 50, 51)]),
                                  [{'path': '/a', 'loc': 0, 'loc_end': 1000}], self.paths)
        self.assertEqual(scores['hit@1'], 1)
        self.assertEqual(scores['localized_hit@5'], 0)

    def test_no_answer_and_ambiguous_do_not_inflate_answerable_scores(self):
        # A contradictory positive qrel must not silently promote a non-answerable query.
        rows = []
        metrics = report.calculate(query([rel('a')]), [{'path': '/a'}], self.paths)
        for behavior, hits in [('retrieve', []), ('no_answer', [{'path': '/a'}]), ('ambiguous', [{'path': '/a'}])]:
            rows.append({'status': 'ok', 'metrics': metrics, 'behavior': behavior,
                         'hits': hits, 'latency_ms': 1})
        summary = report.summarize(rows)
        self.assertEqual(summary['scored'], 1)
        self.assertEqual(summary['no_answer_samples'], 1)
        self.assertEqual(summary['no_answer_false_positive_rate'], 1)

    def test_timeout_and_error_count_as_misses_in_primary_metrics(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            suite = {'assets': [{'id': 'a', 'path': 'assets/001.txt'}], 'queries': [
                {'id': str(i), 'intent_id': str(i), 'text': 'q', 'language': 'en', 'track': 'text',
                 'behavior': 'retrieve', 'qrels': [rel('a')]} for i in range(3)]}
            db = storage.runs_db(root / 'runs.sqlite')
            with db:
                db.execute('INSERT INTO runs VALUES (?,?,?,?,?,?,?,?)', ('run', 'fp', 'sys', 'now', None, 'completed_with_errors', 0, '{}'))
                for i, status in enumerate(('ok', 'timeout', 'error')):
                    reply = json.dumps({'hits': [{'path': str(root / 'assets/001.txt')}]}) if status == 'ok' else None
                    db.execute('INSERT INTO results VALUES (?,?,?,?,?,?,?,?)', ('run', str(i), 0, 'first_seen', status, 1 if reply else None, None, reply))
            summary = report.generate(db, suite, root, root, 'run')['slices']['all']
            db.close()
            self.assertEqual(summary['scored'], 3)
            self.assertAlmostEqual(summary['hit@1'], 1 / 3)
            self.assertAlmostEqual(summary['recall@10'], 1 / 3)
            self.assertEqual(summary['completed_only_hit@1'], 1)

    def test_no_answer_false_positive_depends_on_any_returned_hit(self):
        rows = [{'status': 'ok', 'metrics': None, 'behavior': 'no_answer',
                 'hits': hits, 'latency_ms': 1} for hits in ([], [{'path': '/unrelated'}])]
        self.assertEqual(report.summarize(rows)['no_answer_false_positive_rate'], .5)


class PersistenceTests(unittest.TestCase):
    def test_corpus_roundtrip_preserves_unicode_qrels_and_metadata(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'corpus.sqlite'
            suite = {'schema_version': 1, 'suite_id': 'example',
                     'assets': [{'id': 'a', 'path': 'assets/001.txt', 'sha256': 'abc',
                                 'modality': 'text', 'language': 'ar', 'metadata': {'label': 'عربي'}}],
                     'queries': [{'id': 'q', 'intent_id': 'i', 'text': 'أين؟', 'language': 'ar',
                                  'track': 'text', 'behavior': 'retrieve', 'qrels': [rel('a', 5, 8)]}]}
            storage.corpus_db(path, suite)
            with contextlib.closing(sqlite3.connect(path)) as db:
                self.assertEqual(json.loads(db.execute('SELECT raw_json FROM queries').fetchone()[0]), suite['queries'][0])
                self.assertEqual(json.loads(db.execute('SELECT locator FROM qrels').fetchone()[0]), {'kind': 'time', 'start': 5, 'end': 8})
                self.assertEqual(json.loads(db.execute('SELECT metadata FROM assets').fetchone()[0]), {'label': 'عربي'})
            storage.corpus_db(path, suite)
            with contextlib.closing(sqlite3.connect(path)) as db:
                self.assertEqual(db.execute('SELECT count(*) FROM queries').fetchone()[0], 1)

    def test_manifest_rejects_missing_qrels_and_tampered_assets(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'assets').mkdir()
            data = b'document'
            (root / 'assets' / '001.txt').write_bytes(data)
            suite = {'schema_version': 1,
                     'assets': [{'id': 'a', 'path': 'assets/001.txt', 'sha256': hashlib.sha256(data).hexdigest()}],
                     'queries': [{'id': 'q', 'qrels': [rel('a')]}]}
            runner.verify_suite(root, suite)
            suite['queries'][0]['qrels'] = [rel('missing')]
            with self.assertRaises(ValueError):
                runner.verify_suite(root, suite)
            suite['queries'][0]['qrels'] = [rel('a')]
            (root / 'assets' / '001.txt').write_bytes(b'tampered')
            with self.assertRaises(ValueError):
                runner.verify_suite(root, suite)

    def test_run_resume_and_fingerprint_isolation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            assets = root / 'workspace' / 'assets'
            assets.mkdir(parents=True)
            data = b'controlled content'
            (assets / '001.txt').write_bytes(data)
            suite = {'schema_version': 1, 'suite_id': 'tiny',
                     'assets': [{'id': 'a', 'path': 'assets/001.txt', 'modality': 'text', 'sha256': hashlib.sha256(data).hexdigest()}],
                     'queries': [{'id': 'q', 'intent_id': 'i', 'text': 'test', 'language': 'en',
                                  'track': 'text', 'behavior': 'retrieve', 'qrels': [rel('a')]}]}
            manifest = assets.parent / 'suite.json'
            manifest.write_text(json.dumps(suite))
            binary = root / 'fake-snapx'
            binary.write_text('''#!/usr/bin/env python3
import json, pathlib, sqlite3, sys
if sys.argv[1] == 'index':
    folder = pathlib.Path(sys.argv[sys.argv.index('--index') + 1])
    folder.mkdir()
    db = sqlite3.connect(folder / 'index.sqlite')
    db.executescript('CREATE TABLE files(id INTEGER, path TEXT, state TEXT, detail TEXT); CREATE TABLE segments(id INTEGER, file INTEGER, vec BLOB);')
    db.close()
else:
    for line in sys.stdin:
        req = json.loads(line)
        print(json.dumps({'id': req['id'], 'meaning': True, 'hits': []}), flush=True)
''')
            binary.chmod(0o755)
            out = root / 'out'
            args = ['--binary', str(binary), '--workspace', str(assets.parent), '--out', str(out), '--mode', 'hybrid']
            with patch('scripts.bench.suite.prepare_suite', return_value=manifest), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(runner.main(args), 0)
                self.assertEqual(runner.main(args + ['--resume']), 0)
                with self.assertRaises(ValueError):
                    runner.main(args + ['--mode', 'lexical'])
            with contextlib.closing(sqlite3.connect(out / 'runs.sqlite')) as db:
                self.assertEqual(db.execute('SELECT count(*) FROM runs').fetchone()[0], 1)
                self.assertEqual(db.execute('SELECT count(*) FROM results').fetchone()[0], 1)
                self.assertEqual(db.execute('SELECT status FROM runs').fetchone()[0], 'completed')
            self.assertTrue((out / 'report.json').is_file())
            self.assertTrue((out / 'report.csv').is_file())
            self.assertTrue((out / 'report.html').is_file())


class EndpointTests(unittest.TestCase):
    def test_preflight_observes_provenance_and_rejects_invalid_vectors(self):
        class Handler(BaseHTTPRequestHandler):
            metadata = {'data': [{'id': 'wanted'}]}
            reply = {'model': 'wanted', 'data': [{'embedding': [1.0] * 768}]}
            def log_message(self, *args):
                pass
            def do_GET(self):
                self.respond(self.metadata)
            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                if request['model'] != 'wanted':
                    self.send_error(400)
                    return
                self.respond(self.reply)
            def respond(self, value):
                body = json.dumps(value).encode()
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        url = 'http://127.0.0.1:%d/v1/embeddings?credential=secret' % server.server_port
        try:
            observed = endpoints.observe(url, 'wanted', timeout=3)
            self.assertEqual(observed['dimension'], 768)
            self.assertEqual(observed['metadata_status'], 'observed')
            self.assertEqual(observed['revision'], 'unknown')
            self.assertEqual(observed['dtype'], 'unknown')
            self.assertNotIn('secret', observed['endpoint'])
            Handler.metadata = {'data': []}
            Handler.reply = {'data': [{'embedding': [1.0] * 768}]}
            unknown = endpoints.observe(url, 'wanted', timeout=3)
            self.assertEqual(unknown['metadata_status'], 'requested_model_not_listed')
            self.assertIsNone(unknown['response_model'])
            for bad in ([1.0] * 767, [float('nan')] + [1.0] * 767, [0.0] * 768):
                Handler.reply = {'model': 'wanted', 'data': [{'embedding': bad}]}
                with self.subTest(vector=bad[:2], size=len(bad)), self.assertRaises(ValueError):
                    endpoints.observe(url, 'wanted', timeout=3)
            Handler.reply = {'model': 'different', 'data': [{'embedding': [1.0] * 768}]}
            alias = endpoints.observe(url, 'wanted', timeout=3)
            self.assertEqual(alias['requested_model'], 'wanted')
            self.assertEqual(alias['response_model'], 'different')
            self.assertEqual(alias['revision'], 'unknown')
        finally:
            server.shutdown()
            server.server_close()
            thread.join()


class DatasetTests(unittest.TestCase):
    def test_full_suite_has_240_independent_bilingual_intents(self):
        # Stub rendering, not manifest assembly, so this stays fast and requires no media tools.
        from scripts.bench import suite
        self.assertEqual(len(suite.RECORDS), 240)
        for field in range(4):
            values = [record[field].strip().casefold() for record in suite.RECORDS]
            self.assertEqual(len(set(values)), 240, f'duplicate source statement or question in language field {field}')
        def fake_image(path, *args):
            path.write_bytes(b'image')
        def fake_run(*args):
            path = Path(args[args.index('-w') + 1]) if '-w' in args else Path(args[-1])
            path.write_bytes(b'media')
        with tempfile.TemporaryDirectory() as temp, patch.object(suite, '_image', fake_image), patch.object(suite, '_run', fake_run):
            root = Path(temp)
            manifest = json.loads(Path(suite.prepare_suite(root, profile='full')).read_text())
            queries = manifest['queries']
            self.assertEqual(len(queries), 480)
            by_intent = {}
            for q in queries:
                by_intent.setdefault(q['intent_id'], []).append(q)
            self.assertEqual(len(by_intent), 240)
            self.assertTrue(all({q['language'] for q in pair} == {'en', 'ar'} and len(pair) == 2 for pair in by_intent.values()))
            self.assertEqual({q['track'] for q in queries}, {'text', 'image', 'audio', 'video', 'mixed'})
            self.assertTrue(all(sum(q['track'] == track for q in queries) == 96 for track in {'text', 'image', 'audio', 'video', 'mixed'}))
            # Strip the track instruction: a repeated question is the same intent,
            # even if assigned a fresh ID and requested in another modality.
            english = [q for q in queries if q['language'] == 'en']
            questions = [q['text'].removeprefix(suite.PREFIX[q['track']][0]).strip().casefold() for q in english]
            self.assertEqual(len(set(questions)), 240, 'track variants reuse underlying questions')
            assets = {a['id']: a for a in manifest['assets']}
            for q in queries:
                if q['behavior'] != 'retrieve':
                    self.assertFalse(q['qrels'], 'non-answerable query must have no qrels')
                else:
                    self.assertTrue(any(r['grade'] > 0 for r in q['qrels']))
                for r in q['qrels']:
                    self.assertIn(r['asset_id'], assets)
                    self.assertTrue((root / assets[r['asset_id']]['path']).is_file())

    @unittest.skipUnless(shutil.which('ffprobe') and shutil.which('ffmpeg') and shutil.which('espeak-ng'), 'media tools unavailable')
    def test_smoke_media_is_decodable_and_reproducible(self):
        from scripts.bench.suite import prepare_suite
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            manifest_path = Path(prepare_suite(root, profile='smoke'))
            first = json.loads(manifest_path.read_text())
            self.assertEqual(len(first['queries']), 40)
            for asset in first['assets']:
                path = root / asset['path']
                self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), asset['sha256'])
                self.assertNotIn(' ', path.name)
                # Topic-bearing words must not leak via filenames or metadata.
                searchable_metadata = (path.name + ' ' + json.dumps(asset.get('metadata', {}), ensure_ascii=False)).casefold()
                for term in ('observatory', 'telescope', 'مرصد', 'تلسكوب'):
                    self.assertNotIn(term, searchable_metadata)
            # Decode representative audio and video, rather than trusting extension or headers.
            for modality in ('audio', 'video'):
                asset = next(a for a in first['assets'] if a['modality'] == modality)
                result = subprocess.run(['ffmpeg', '-v', 'error', '-i', str(root / asset['path']), '-f', 'null', '-'], capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
            second = json.loads(Path(prepare_suite(root, profile='smoke')).read_text())
            self.assertEqual(first, second)


if __name__ == '__main__':
    unittest.main()
