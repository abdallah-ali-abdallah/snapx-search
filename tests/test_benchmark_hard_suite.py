"""Checks for scenario isolation, actual modified times and controlled media."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from datetime import datetime
from unittest.mock import patch

from scripts.bench import hard_suite


class HardSuiteTests(unittest.TestCase):
    def test_full_judgments_and_splits(self):
        def draw(path, *args):
            path.write_bytes(b'picture')
        def speech(path, *args):
            path.write_bytes(b'audio')
        def video(path, *args):
            path.write_bytes(b'video')
        with tempfile.TemporaryDirectory() as temp, patch.object(hard_suite, '_draw', draw), patch.object(hard_suite, '_speech', speech), patch.object(hard_suite, '_video', video):
            root = Path(temp)
            manifest = json.loads(hard_suite.prepare_suite(root, 'full').read_text())
            self.assertEqual((len(manifest['queries']), len(manifest['assets']), manifest['scenario_family_count']), (480, 240, 60))
            self.assertEqual({q['track'] for q in manifest['queries']}, set(hard_suite.TRACKS))
            by_id = {a['id']: a for a in manifest['assets']}
            by_scenario = {}
            missing_fields = set()
            for q in manifest['queries']:
                by_scenario.setdefault(q['scenario_id'], set()).add(q['split'])
                if q['behavior'] != 'retrieve':
                    if q['behavior'] == 'no_answer':
                        missing_fields.add(q['gold_plan']['missing_field'])
                    self.assertFalse(q['qrels'])
                    continue
                positives = [by_id[r['asset_id']] for r in q['qrels'] if r['grade'] == 3]
                negatives = [by_id[r['asset_id']] for r in q['qrels'] if r['grade'] == 0]
                self.assertEqual({a['language'] for a in positives}, {'en', 'ar'})
                self.assertEqual({a['language'] for a in negatives}, {'en', 'ar'})
                self.assertEqual({a['scenario_id'] for a in positives + negatives}, {q['scenario_id']})
                self.assertEqual({a['metadata']['status'] for a in positives}, {q['gold_plan']['status']})
                self.assertNotEqual(positives[0]['metadata']['status'], negatives[0]['metadata']['status'])
                if q['gold_plan']['temporal_field'] == 'modified':
                    bounds = q['gold_plan']['wire']['filters']['modified']
                    lo = datetime.fromisoformat(bounds['from']).timestamp()
                    hi = datetime.fromisoformat(bounds['before']).timestamp()
                    self.assertTrue(all(lo <= (root / a['path']).stat().st_mtime < hi for a in positives))
                    self.assertTrue(all(not lo <= (root / a['path']).stat().st_mtime < hi for a in negatives))
            self.assertEqual(len(missing_fields), 8)
            self.assertEqual(len(by_scenario), 60)
            self.assertTrue(all(len(splits) == 1 for splits in by_scenario.values()))
            self.assertEqual({next(iter(splits)) for splits in by_scenario.values()}, {'dev', 'validation', 'test'})

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe') and shutil.which('espeak-ng'), 'media tools unavailable')
    def test_smoke_media_decodes_and_has_bounded_duration(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            manifest = json.loads(hard_suite.prepare_suite(root, 'smoke').read_text())
            self.assertEqual(len(manifest['queries']), 120)
            for modality in ('audio', 'video'):
                for language in ('en', 'ar'):
                    a = next(a for a in manifest['assets'] if a['modality'] == modality and a['language'] == language)
                    path = root / a['path']
                    subprocess.run(['ffmpeg', '-v', 'error', '-i', str(path), '-f', 'null', '-'], check=True, capture_output=True)
                    duration = float(subprocess.check_output(['ffprobe', '-v', 'error', '-show_entries', 'format=duration', '-of', 'csv=p=0', str(path)]))
                    if modality == 'audio':
                        self.assertGreaterEqual(duration, 8)
                        self.assertLessEqual(duration, 15)
                    else:
                        self.assertAlmostEqual(duration, 3, delta=.1)


if __name__ == '__main__':
    unittest.main()
