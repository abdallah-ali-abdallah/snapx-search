"""Prospective holdout integrity and timestamp semantics, without model calls."""
from collections import Counter
from contextlib import ExitStack
from datetime import datetime
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from scripts.bench import prospective_suite as suite
from scripts.bench import report, runner, storage


class ProspectiveSuiteTests(unittest.TestCase):
    def prepare(self, root):
        def media(path, *_):
            path.write_bytes(path.name.encode())
        with ExitStack() as stack:
            for name in ("_draw", "_speech", "_video"):
                stack.enter_context(patch.object(suite, name, media))
            stack.enter_context(patch("subprocess.check_output", return_value=b"12.500\n"))
            path = suite.prepare_suite(root)
        return path, json.loads(path.read_text(encoding="utf-8"))

    def test_coverage_integrity_and_api_compatibility(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path, manifest = self.prepare(root)
            runner.verify_suite(root, manifest)
            suite.validate_manifest(manifest, root)
            queries, assets = manifest["queries"], manifest["assets"]
            self.assertEqual(Counter(q["track"] for q in queries), dict.fromkeys(suite.TRACKS, 60))
            self.assertEqual(Counter(q["language"] for q in queries), {"en": 120, "ar": 120})
            self.assertEqual(Counter(q["persona"] for q in queries), {"everyday": 120, "developer": 120})
            self.assertEqual(Counter(a["modality"] for a in assets), dict.fromkeys(suite.TRACKS, 18))
            self.assertEqual({q["split"] for q in queries}, {"test"})
            self.assertEqual(len({q["source_family_id"] for q in queries}), 24)
            self.assertEqual(sum("crosslingual_retrieval" in q["tags"] for q in queries), 120)
            self.assertEqual(Counter(q["behavior"] for q in queries), {"retrieve": 144, "no_answer": 32, "ambiguous": 64})
            # Corpus and report APIs accept the manifest without a suite-specific branch.
            storage.corpus_db(root / "corpus.sqlite", manifest)
            with closing(sqlite3.connect(root / "corpus.sqlite")) as db:
                self.assertEqual(db.execute("SELECT count(*) FROM queries").fetchone()[0], 240)
            by_id = {a["id"]: a for a in assets}
            query = next(q for q in queries if q["behavior"] == "retrieve" and q["track"] == "video")
            rel = next(r for r in query["qrels"] if r["grade"] == 3)
            asset_path = str((root / by_id[rel["asset_id"]]["path"]).resolve())
            result = report.calculate(query, [{"path": asset_path, "loc": 0.0, "loc_end": 2.0}], {asset_path: rel["asset_id"]})
            self.assertEqual(result["hit@1"], 1.0)
            self.assertEqual(result["localized_hit@5"], 1.0)
            # A second preparation is byte-preserving and never calls renderers.
            original = path.read_bytes()
            self.assertEqual(suite.prepare_suite(root), path)
            self.assertEqual(path.read_bytes(), original)

    def test_semantics_gold_outside_assets_and_hash_rejection(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, manifest = self.prepare(root)
            period_bounds = set()
            for q in manifest["queries"]:
                gold = q["gold_plan"]
                bounds = gold["wire"].get("filters", {}).get("modified")
                if gold["temporal_field"] == "modified":
                    self.assertIsNotNone(bounds)
                    period_bounds.add(tuple(bounds.values()))
                else:
                    self.assertIsNone(bounds)
                if gold["temporal_field"] in ("created", "captured"):
                    self.assertEqual(q["behavior"], "ambiguous")
                    self.assertEqual(gold["expected_action"], "abstain")
                    self.assertTrue(gold["unresolved"])
                    self.assertFalse(q["qrels"])
                for rel in q["qrels"]:
                    a = next(a for a in manifest["assets"] if a["id"] == rel["asset_id"])
                    if a["modality"] in ("audio", "video"):
                        self.assertEqual(rel["locator"]["kind"], "time")
                        self.assertGreater(rel["locator"]["end"], rel["locator"]["start"])
            self.assertEqual(len(period_bounds), 5)
            indexed = list((root / "assets").rglob("*"))
            self.assertFalse(any(p.suffix == ".json" for p in indexed))
            self.assertTrue(all(len(Path(a["path"]).stem) == 18 for a in manifest["assets"]))
            first = root / manifest["assets"][0]["path"]
            first.write_text("changed content")
            with self.assertRaisesRegex(ValueError, "changed asset"):
                suite.validate_manifest(manifest, root)

    def test_real_mtime_tampering_is_rejected(self):
        import os
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, manifest = self.prepare(root)
            asset = manifest["assets"][0]
            stamp = datetime.fromisoformat(asset["metadata"]["modified"]).timestamp() + 10
            os.utime(root / asset["path"], (stamp, stamp))
            with self.assertRaisesRegex(ValueError, "modified time changed"):
                suite.validate_manifest(manifest, root)


if __name__ == "__main__":
    unittest.main()
