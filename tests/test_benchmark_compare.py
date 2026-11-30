import base64
from contextlib import closing
import json
import shutil
import subprocess
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sqlite3
import tempfile
import threading
import unittest

from scripts.bench import compare, decision_rerank, leaderboard, storage


class RerankTests(unittest.TestCase):
    def test_verification_limits_evidence_and_preserves_hits_and_failure_fallback(self):
        class Handler(BaseHTTPRequestHandler):
            requests = []
            fail = False
            def log_message(self, *args): pass
            def do_POST(self):
                self.__class__.requests.append((self.path, json.loads(self.rfile.read(int(self.headers['Content-Length'])))))
                if self.fail:
                    self.send_error(500); return
                n = len(self.requests)
                body = json.dumps({'answers': {'relevance': {'noul': .9 if n == 1 else .1}, 'grade': {'score': 2}}, 'usage': {'input_tokens': 7}}).encode()
                self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True); thread.start()
        try:
            endpoint = f'http://127.0.0.1:{server.server_port}'
            hits = [{'path': '/one', 'excerpt': 'proof', 'loc': 4, 'loc_end': 5, 'qrels': 'SECRET', 'info': {'camera': 'X', 'gold': 'SECRET'}}, {'path': '/two', 'excerpt': 'other'}, {'path': '/three', 'kind': 'audio', 'size': 12}]
            result = decision_rerank.rerank('find the proof', hits, endpoint, 'test', context={'qrels': 'SECRET', 'reference_now': '2024-01-01', 'week_start': 'monday'})
            self.assertEqual(result['hits'], [hits[0], hits[2]])
            self.assertEqual(result['unverified'], [2])
            self.assertEqual(result['hits'][0]['loc_end'], 5)
            self.assertEqual(result['request_count'], 2)
            self.assertEqual(result['usage'][0]['input_tokens'], 7)
            self.assertEqual(Handler.requests[0][0], '/v1/systemone')
            self.assertNotIn('SECRET', json.dumps(Handler.requests))
            self.assertIn('2024-01-01', json.dumps(Handler.requests))
            self.assertIn('Missing metadata is unknown', json.dumps(Handler.requests))
            Handler.fail = True
            fallback = decision_rerank.rerank('q', hits, endpoint + '/v1/systemone', 'test')
            self.assertEqual(fallback['hits'], hits)
            self.assertFalse(fallback['rejected'])
            self.assertEqual(fallback['status'], 'fallback')
        finally:
            server.shutdown(); server.server_close(); thread.join()


class MultimodalTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'ffmpeg unavailable')
    def test_real_media_capabilities_bounds_and_unverified_fallback(self):
        class Handler(BaseHTTPRequestHandler):
            requests = []
            def log_message(self, *args): pass
            def do_POST(self):
                self.__class__.requests.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                body = json.dumps({'answers': {'relevance': {'noul': .65}}, 'usage': {'input_tokens': 1}}).encode()
                self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True); thread.start()
        try:
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp) / 'assets'; root.mkdir()
                image = root / 'x.png'
                # Real decodable one-pixel PNG, not a transcript or generated label.
                image.write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='))
                audio = root / 'a.wav'
                with wave.open(str(audio), 'wb') as f:
                    f.setnchannels(1); f.setsampwidth(2); f.setframerate(8000); f.writeframes(b'\0\0' * 8000)
                video = root / 'v.mp4'
                subprocess.run(['ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'color=c=blue:s=32x32:r=1:d=2', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', str(video)], check=True)
                outside = Path(temp) / 'outside.png'; outside.write_bytes(image.read_bytes())
                (root / 'link.png').symlink_to(outside)
                hits = [{'path': str(image)}, {'path': str(audio)}, {'path': str(video), 'loc': 0},
                        {'path': str(root / 'link.png')}, {'path': str(root / 'bad\0.png')}]
                endpoint = f'http://127.0.0.1:{server.server_port}'
                context = {'asset_root': str(root), 'model_input_modalities': ['image', 'audio'], 'verification_threshold': .6}
                result = decision_rerank.rerank('find a picture', hits, endpoint, 'test', 'multimodal', context)
                self.assertEqual(result['status'], 'ok')
                self.assertEqual(result['threshold'], .6)
                self.assertEqual(result['request_count'], 3)
                self.assertEqual(result['unverified'], [3, 4])
                self.assertEqual(result['hits'], hits)
                files = [request['files'][0] for request in Handler.requests]
                self.assertTrue(files[0].startswith('data:image/png;base64,'))
                self.assertTrue(files[1].startswith('data:audio/wav;base64,'))
                self.assertTrue(files[2].startswith('data:image/png;base64,'))
                self.assertEqual(base64.b64decode(files[0].split(',')[1]), image.read_bytes())
                self.assertTrue(all(list(req['questions']) == ['relevance'] for req in Handler.requests))
                self.assertFalse(list(root.glob('*.tmp')))
                before = len(Handler.requests)
                unsupported = decision_rerank.rerank('q', [{'path': str(audio)}], endpoint, 'test', 'multimodal', {'asset_root': str(root), 'model_input_modalities': ['image']})
                self.assertEqual(len(Handler.requests), before)
                self.assertEqual(unsupported['unverified'], [0])
                self.assertFalse(unsupported['rejected'])
                with self.assertRaises(ValueError):
                    decision_rerank.rerank('q', [], endpoint, 'test', 'multimodal', {'verification_threshold': float('nan')})
        finally:
            server.shutdown(); server.server_close(); thread.join()


class CompareTests(unittest.TestCase):
    def make_run(self, root, delta=False):
        root.mkdir()
        q = {'id': 'q', 'intent_id': 'intent', 'source_family_id': 'family', 'split': 'dev', 'text': 'question', 'language': 'en', 'track': 'text', 'behavior': 'retrieve', 'qrels': [{'asset_id': 'a', 'grade': 3, 'locator': {'kind': 'file'}}]}
        n = {'id': 'n', 'intent_id': 'negative', 'source_family_id': 'family2', 'split': 'test', 'text': 'missing', 'language': 'ar', 'track': 'text', 'behavior': 'no_answer', 'qrels': []}
        suite = {'schema_version': 1, 'suite_id': 'same', 'assets': [{'id': 'a', 'path': 'assets/a', 'sha256': 'abc'}], 'queries': [q, n]}
        storage.corpus_db(root / 'corpus.sqlite', suite)
        def row(query, hit):
            value = float(hit)
            return {'query_id': query['id'], 'query_text': query['text'], 'intent_id': query['intent_id'], 'split': query['split'], 'source_family_id': query['source_family_id'], 'language': query['language'], 'track': query['track'], 'behavior': query['behavior'], 'repetition': 0, 'tags': [], 'status': 'ok', 'latency_ms': 10, 'hits': [{'path': 'a'}] if hit else [], 'metrics': {m: value for m in compare.METRICS} if query['behavior'] == 'retrieve' else None}
        doc = {'scoring_provenance': {'version': 2, 'source_sha256': 'scorer'}, 'run_info': {'suite_sha256': 'same', 'system': {'strategy': 'candidate' if delta else 'baseline'}}, 'results': [row(q, delta), row(n, not delta)]}
        (root/'report.json').write_text(json.dumps(doc))
        return root/'report.json'

    def test_planner_diagnostics_use_emitted_wire_and_exposed_status_only(self):
        queries = {
            'a': {'gold_plan': {'wire': {'kinds': ['doc'], 'filters': {'modified': {'from': '1', 'before': '2'}}}, 'status': 'final'}},
            'b': {'gold_plan': {'wire': {'kinds': ['doc']}, 'status': None}},
            'c': {'gold_plan': {'wire': {'kinds': ['doc']}, 'status': 'draft'}},
        }
        rows = [
            {'query_id': 'a', 'decision_trace': {'plan': {'request': {'kinds': ['doc'], 'filters': {'modified': {'from': '1', 'before': '2'}}}, 'decisions': [{'field': 'status', 'candidate': 'final', 'confidence': .9}]}}},
            {'query_id': 'b', 'decision_trace': {'plan': {'request': {'filters': {'modified': {'from': 'wrong'}}}, 'decisions': [{'field': 'status', 'candidate': 'draft', 'confidence': .8}]}}},
            {'query_id': 'c', 'decision_trace': {'plan': {'request': {}, 'decisions': [], 'unresolved': [{'field': 'model'}]}}},
        ]
        d = compare.planner_diagnostics(rows, queries)
        self.assertEqual(d['modified_precision'], .5)
        self.assertEqual(d['modified_recall'], 1)
        self.assertEqual(d['false_added_modified_rate'], .5)
        self.assertEqual(d['exact_bounds_recall'], 1)
        self.assertAlmostEqual(d['kinds_exact_accuracy'], 1/3)
        self.assertEqual(d['status_candidates'], 2)
        self.assertEqual(d['status_candidate_accuracy'], .5)
        self.assertEqual(d['model_errors'], 1)
        self.assertEqual(d['status_confidence_bins'][4]['n'], 2)

    def test_leaderboard_aggregates_nested_cost_and_matched_split(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d); a = self.make_run(root/'a'); b = self.make_run(root/'b', True)
            doc = json.loads(b.read_text())
            doc['run_info']['evaluation_split'] = 'dev'
            doc['run_info']['system']['decision'] = {'model': 'model-a', 'strategy': 'semantic'}
            doc['results'] = [r for r in doc['results'] if r['query_id'] == 'q']
            doc['results'][0]['decision_trace'] = {'end_to_end_ms': 70, 'plan': {'protocol': {'calls': 1, 'request_count': 1, 'usage': {'input_tokens': 15, 'output_tokens': 0}}, 'timings': {'model_client_ms': 40}, 'unresolved': [{'field': 'model', 'reason': 'timeout'}]}, 'rerank': {'request_count': 2, 'usage': [{'input_tokens': 5, 'output_tokens': 0}], 'client_ms': 10, 'status': 'fallback'}}
            b.write_text(json.dumps(doc))
            result = leaderboard.build([a, b], root/'dashboard', 'dev')
            summary = result['runs'][1]['summary']
            self.assertEqual(summary['model_requests'], 3)
            self.assertEqual(summary['model_input_tokens'], 20)
            self.assertEqual(summary['model_fallbacks'], 2)
            self.assertEqual(summary['latency_p95_ms'], 70)
            self.assertEqual(result['runs'][1]['model'], 'model-a')
            page = (root/'dashboard'/'leaderboard.html').read_text()
            self.assertIn('Hit@1 by model and strategy', page)
            self.assertIn('No-answer false positives and answerable abstentions', page)
            self.assertIn('Hit@1 Δ [95% CI]', page)
            self.assertIn('<svg', page)
            self.assertTrue((root/'dashboard'/'leaderboard.csv').exists())
            with self.assertRaises(ValueError):
                leaderboard.build([a, b], root/'other', 'test')

    def test_time_bounds_compare_equivalent_instants(self):
        utc = {'from': '2026-11-08T22:00:00Z', 'before': '2026-11-15T22:00:00Z'}
        cairo = {'from': '2026-11-09T00:00:00+02:00', 'before': '2026-11-16T00:00:00+02:00'}
        self.assertTrue(compare._same_bounds(utc, cairo))
        self.assertFalse(compare._same_bounds(utc, {**cairo, 'before': '2026-11-17T00:00:00+02:00'}))
        self.assertFalse(compare._same_bounds(utc, {'from': cairo['from']}))

    def test_native_traces_preserve_unknown_failed_call_cost_and_wire(self):
        gold = {'q': {'gold_plan': {'wire': {'filters': {'modified': {'from': 'a', 'before': 'b'}}, 'kinds': ['doc']}, 'status': 'final'}}}
        row = {'query_id': 'q', 'behavior': 'retrieve', 'status': 'ok', 'hits': [], 'metrics': {},
               'decision_trace': {'end_to_end_ms': 20, 'native': {
                   'plan': {'request': {'filters': {'modified': {'from': 'a', 'before': 'b'}}, 'kinds': ['doc']}, 'trace': {'request_count': 1, 'client_ms': 4, 'usage': {'input_tokens': 10}, 'candidates': {'required_status': {'value': 'final', 'confidence': .9}}}},
                   'refinement_error': {'request_count_attempted': 1, 'request_count_observed': None, 'client_ms': 8, 'error': 'timeout'}}}}
        summary = compare._summary([row])
        self.assertEqual(summary['model_requests'], 1)
        self.assertEqual(summary['model_calls_unknown_events'], 1)
        self.assertEqual(summary['model_attempted_calls_on_error'], 1)
        self.assertEqual(summary['model_fallbacks'], 1)
        self.assertEqual(summary['model_input_tokens'], 10)
        d = compare.planner_diagnostics([row], gold)
        self.assertEqual(d['exact_bounds_recall'], 1)
        self.assertEqual(d['status_candidate_accuracy'], 1)
        del row['decision_trace']['native']['plan']['request']
        d = compare.planner_diagnostics([row], gold)
        self.assertEqual(d['gold_modified'], 0)
        self.assertIsNone(d['modified_recall'])

    def test_paired_comparison_and_compatibility(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d); a = self.make_run(root/'a'); b = self.make_run(root/'b', True)
            result = compare.compare(a, b, root/'out')
            s = result['slices']['all']
            self.assertEqual(s['candidate']['hit@5'], 1)
            self.assertEqual(s['baseline']['no_answer_false_positive_rate'], 1)
            self.assertEqual(s['candidate']['no_answer_false_positive_rate'], 0)
            self.assertEqual(s['paired_ci']['hit@5']['difference'], 1)
            self.assertEqual(s['paired_ci']['hit@5']['families'], 1)
            self.assertEqual(result['cases'][0]['change'], 'improved')
            self.assertIn('<svg', (root/'out'/'compare.html').read_text())
            self.assertTrue((root/'out'/'summary.csv').is_file())
            candidate = json.loads(b.read_text())
            candidate['results'] = [r for r in candidate['results'] if r['query_id'] == 'q']
            b.write_text(json.dumps(candidate))
            subset = compare.compare(a, b, root/'subset', split='dev')
            self.assertEqual(subset['slices']['all']['candidate']['samples'], 1)
            with self.assertRaises(ValueError):
                compare.compare(a, b, root/'out')
            with closing(sqlite3.connect(root/'b'/'corpus.sqlite')) as db:
                with db:
                    db.execute("UPDATE queries SET raw_json = ? WHERE id = 'q'", (json.dumps({'context': 'changed'}),))
            with self.assertRaisesRegex(ValueError, 'corpus'):
                compare.compare(a, b, root/'out')


if __name__ == '__main__': unittest.main()
