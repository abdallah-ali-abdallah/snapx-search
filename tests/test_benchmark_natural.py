"""Regression checks for the five-language benchmark's labels and wire inputs."""

from collections import Counter
from email import policy
from email.parser import BytesParser
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from urllib.request import Request, urlopen
import wave
from zipfile import ZipFile

from scripts.bench import fixed_vectors, natural_metrics, natural_suite as natural, report, runner


class NaturalBenchmarkTests(unittest.TestCase):
    def test_generation_plan_preserves_language_quotas_family_groups_and_control_wording(self):
        lease = natural.Workspace(0, 'en', 0)
        queries = []
        smoke_ids = set()
        for stage in range(10):
            for i, language in enumerate(natural.LANGUAGES):
                workspace = natural.Workspace(stage + 1, natural.LANGUAGES[(i + stage) % 5], stage, language)
                batch = natural.workspace_queries(workspace, language, lease, 'full')
                queries.extend(batch)
                if stage == 0:
                    smoke_ids.update(q['id'] for q in natural.workspace_queries(workspace, language, lease, 'smoke'))
        self.assertEqual(len(queries), 1000)
        self.assertEqual(len({q['id'] for q in queries}), 1000)
        self.assertEqual(len(smoke_ids), 50)
        groups = {}
        pairings = set()
        for query in queries:
            group = query['source_family_id']
            groups.setdefault(group, set()).add(query['split'])
            if 'matched_lease_control' in query['tags']:
                pairings.add(query['intent_id'])
        self.assertEqual(len(groups), 51)
        self.assertTrue(all(len(splits) == 1 for splits in groups.values()))
        self.assertEqual(len(pairings), 3)
        for language in natural.LANGUAGES:
            relevant = [q for q in queries if q['language'] == language]
            self.assertEqual(Counter(q['track'] for q in relevant), natural.QUOTAS)
            self.assertTrue(any('cross_language' in q['tags'] for q in relevant))
            self.assertEqual(sum(q['id'] in smoke_ids for q in relevant), 10)
            self.assertEqual({q['track'] for q in relevant if q['id'] in smoke_ids}, set(natural.BUCKETS))

    def test_generic_arabic_recording_allows_audio_and_video_readings(self):
        workspace = natural.Workspace(1, 'ar', 0, 'ar')
        lease = natural.Workspace(0, 'en', 0)
        query = next(q for q in natural.workspace_queries(workspace, 'ar', lease, 'pilot') if 'speech' in q['tags'])
        self.assertNotIn('kinds', query['interpretation']['typed_required'])
        self.assertEqual(query['interpretation']['typed_optional']['kinds'], ['audio', 'video'])
        self.assertNotIn('kinds', query['interpretation']['forbidden_fields'])
        self.assertEqual(query['_positives'], {'audio':3})

    def test_request_carries_manual_fields_and_clock_but_no_gold(self):
        root = Path('/tmp/natural-harness')
        q = {'text':'PDF of the lease', 'interpretation': {'secret':'gold'}, 'qrels':['secret'],
             'context':{**natural.CONTEXT, 'private_label':'gold'},
             'inputs':{'allowed_roots':['assets/project/Active'],
                       'manual':{'extensions':['docx'], 'filters':{'version':1, 'folders':['assets/project/Active']}}}}
        request, roots = runner.query_request(q, root, 'lexical', explain=True, candidates=True)
        self.assertEqual(request['decision_context'], natural.CONTEXT)
        self.assertFalse(request['meaning'])
        self.assertEqual(request['extensions'], ['docx'])
        self.assertEqual(request['filters']['folders'], roots)
        self.assertTrue(request['explain'] and request['candidate_trace'])
        self.assertNotIn('gold', str(request))
        self.assertNotIn('decision_async', request)
        q['inputs']['allowed_roots'].append('assets/../../not-indexed')
        with self.assertRaisesRegex(ValueError, 'escapes indexed assets'):
            runner.query_request(q, root, 'lexical')

    def test_scores_applied_filters_wrong_format_and_visibility_independently(self):
        root = Path('/tmp/natural-harness')
        workspace = natural.Workspace(1, 'fr', 0, 'fr')
        query = natural.make_query(workspace, 'fr', 'override', 'formats', 'PDF de la plage', {},
                                   typed={'extensions':['pdf']}, span='PDF', protected=('plage',),
                                   manual={'extensions':['docx']})
        hit = str(root / workspace.active / 'other.pdf')
        query['qrels'] = [{'asset_id':'positive', 'grade':3, 'locator':{'kind':'file'}}]
        reply = {'hits':[{'path':hit}], 'decision_trace':{'effective_extensions':['docx'],
                 'effective_search_text':'la plage', 'natural_query':{'target':{'extensions':['pdf'],
                 'request_span':{'start':0, 'end':3}}}, 'candidates':{'keyword':[{'file_id':1}], 'ranked':[]}}}
        score = natural_metrics.score(query, reply, 'ok', root, {}, {'1':{'asset_id':'positive','segments':1}})
        self.assertTrue(score['manual_choice_won'])
        self.assertEqual(score['manual_violation_hits'], 1)
        self.assertEqual(score['wrong_extension_hits'], 1)
        self.assertEqual(score['scope_escapes'], 0)
        self.assertTrue(score['typed']['extensions']['exact'])
        self.assertEqual(score['preserved_literals'], {'plage':True})
        self.assertTrue(score['spans'][0]['exact'])
        self.assertEqual(score['first_observed_loss'], 'ranking_admission')
        self.assertIsNone(natural_metrics.score(query, {'hits':[]}, 'ok', root, {}, {})['manual_choice_won'])

    def test_language_pairing_and_fixed_precision_preserve_legacy_values(self):
        metrics = {'hit@5':1}
        rows = [{'intent_id':'same', 'language':language, 'repetition':0, 'behavior':'retrieve',
                 'metrics':metrics if language == 'en' else {'hit@5':0}}
                for language in ('en', 'ar', 'zh', 'de', 'fr')]
        paired = report.paired_languages(rows)
        self.assertEqual(paired['pairs'], 1)
        self.assertEqual(paired['ar_minus_en']['hit@5'], -1)
        self.assertEqual(paired['comparisons']['zh_minus_en']['difference']['hit@5'], -1)
        q = {'qrels':[{'asset_id':'a', 'grade':3, 'locator':{'kind':'file'}}]}
        scores = report.calculate(q, [{'path':'/only-result'}], {'/only-result':'a'})
        self.assertEqual(scores['precision@5'], 1)
        self.assertEqual(scores['precision@5_fixed'], .2)

    def test_fixed_vector_fixture_is_private_to_index_environment(self):
        env = {'SNAPX_EMBED_URL':'unchanged'}
        with fixed_vectors.indexing_environment(env) as index:
            uri = index['SNAPX_EMBED_URL']
            self.assertTrue(uri.startswith('http://127.0.0.1:'))
            req = Request(uri, data=b'{"input":["phrase",{"multimodal_data":["AA=="]}]}')
            with urlopen(req, timeout=3) as reply:
                vectors = json.load(reply)['data']
            self.assertEqual(len(vectors), 2)
            self.assertEqual(vectors[0]['embedding'], fixed_vectors.VECTOR)
        self.assertEqual(env['SNAPX_EMBED_URL'], 'unchanged')

    @unittest.skipUnless(
        importlib.util.find_spec('PIL') and all(shutil.which(tool) for tool in
             ('libreoffice', 'pdftotext', 'espeak-ng', 'ffmpeg', 'ffprobe', 'c44', 'djvused', 'fc-match')),
        'native fixture tools unavailable',
    )
    def test_pilot_contains_openable_same_topic_artifacts_and_independent_labels(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            manifest = natural.prepare_suite(root, 'pilot')
            suite = json.loads(manifest.read_text())
            self.assertEqual(len(suite['queries']), 100)
            self.assertEqual(suite['provenance']['human_participants'], 0)
            self.assertEqual(natural.prepare_suite(root, 'pilot'), manifest)
            assets = {(a['language'], a['metadata']['role']):root / a['path'] for a in suite['assets']
                      if 'lease-control' in a['path']}
            self.assertIn('Lease', subprocess.check_output(['pdftotext', assets['en', 'pdf'], '-'], text=True))
            self.assertIn('Lease', subprocess.check_output(['djvused','-e','print-txt', assets['en','djvu']], text=True))
            self.assertTrue(assets['en','legacy'].read_bytes().startswith(bytes.fromhex('D0CF11E0')))
            with ZipFile(assets['en','word']) as package:
                self.assertIn(b'Editable copy for review', package.read('word/document.xml'))
            with ZipFile(assets['en','deck']) as package:
                notes = [p for p in package.namelist() if p.startswith('ppt/notesSlides/notesSlide') and p.endswith('.xml')]
                self.assertTrue(any(b'orange folder' in package.read(note) for note in notes))
            with ZipFile(assets['en','sheet']) as package:
                self.assertIn(b'Balance still due', package.read('xl/sharedStrings.xml'))
            with ZipFile(assets['en','word_template']) as package:
                self.assertIn(b'wordprocessingml.template.main+xml', package.read('[Content_Types].xml'))
            with ZipFile(assets['en','macro_deck']) as package:
                self.assertIn(b'presentation.macroEnabled.main+xml', package.read('[Content_Types].xml'))
                self.assertFalse(any('vbaProject' in name for name in package.namelist()))
            boundary = next(root / a['path'] for a in suite['assets'] if a['metadata']['role'] == 'size_border')
            self.assertEqual(boundary.stat().st_size, 2_000_000)
            self.assertTrue(subprocess.check_output(['pdftotext', boundary, '-']).strip())
            with ZipFile(assets['en','open_deck']) as package:
                self.assertEqual(package.read('mimetype'), b'application/vnd.oasis.opendocument.presentation')
            msg = BytesParser(policy=policy.default).parsebytes(assets['en','mail'].read_bytes())
            self.assertIn('lease', msg.get_body().get_content())
            audio = next(root / a['path'] for a in suite['assets'] if a['modality'] == 'audio')
            with wave.open(str(audio)) as sound:
                self.assertGreater(sound.getnframes(), sound.getframerate())
            self.assertEqual(len(list((root / 'assets').rglob('suite.json'))), 0)
            for q in suite['queries']:
                if q['language'] == 'ar' and 'matched_lease_control' in q['tags']:
                    encoded = q['text'].encode()
                    for span in q['interpretation']['source_spans']:
                        self.assertEqual(encoded[span['utf8_start']:span['utf8_end']].decode(), span['text'])


if __name__ == '__main__':
    unittest.main()
