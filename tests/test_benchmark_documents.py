"""Real PDF/PPTX decoding, Arabic extraction, and document holdout judgments."""
from collections import Counter
from datetime import datetime
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest
from zipfile import ZipFile
import xml.etree.ElementTree as ET

from scripts.bench import documents_suite as suite
from scripts.bench import runner


@unittest.skipUnless(shutil.which("pdftotext") and shutil.which("libreoffice"), "document tools unavailable")
class DocumentsSuiteTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            import reportlab  # noqa: F401
            import arabic_reshaper  # noqa: F401
            import bidi  # noqa: F401
        except ImportError:
            raise unittest.SkipTest("ReportLab/bidi dependencies unavailable")
        cls.temp = tempfile.TemporaryDirectory()
        cls.root = Path(cls.temp.name)
        cls.path = suite.prepare_suite(cls.root)
        cls.manifest = json.loads(cls.path.read_text())
        cls.assets = {a["id"]: a for a in cls.manifest["assets"]}

    @classmethod
    def tearDownClass(cls):
        if hasattr(cls, "temp"): cls.temp.cleanup()

    def pdf_text(self, asset, page=None):
        command = ["pdftotext", "-enc", "UTF-8"]
        if page is not None: command += ["-f", str(page), "-l", str(page)]
        command += [str(self.root / asset["path"]), "-"]
        return " ".join(suite._clean(subprocess.check_output(command, text=True)).split())

    def test_actual_formats_balanced_test_only_and_freeze(self):
        manifest = self.manifest
        self.assertEqual(Counter(a["metadata"]["format"] for a in manifest["assets"]), {"pdf": 20, "pptx": 8, "txt": 4})
        self.assertEqual(len(manifest["queries"]), 128)
        self.assertEqual(len({q["source_family_id"] for q in manifest["queries"]}), 16)
        self.assertEqual(Counter(q["language"] for q in manifest["queries"]), {"en": 64, "ar": 64})
        self.assertEqual(Counter(q["persona"] for q in manifest["queries"]), {"everyday": 64, "developer": 64})
        self.assertEqual({q["split"] for q in manifest["queries"]}, {"test"})
        self.assertEqual(Counter(q["behavior"] for q in manifest["queries"]), {"retrieve": 96, "ambiguous": 16, "no_answer": 16})
        self.assertEqual(sum("crosslingual_retrieval" in q["tags"] for q in manifest["queries"]), 64)
        runner.verify_suite(self.root, manifest)
        before = self.path.read_bytes()
        self.assertEqual(suite.prepare_suite(self.root), self.path)
        self.assertEqual(before, self.path.read_bytes())
        self.assertFalse(list((self.root / "assets").rglob("*.json")))
        self.assertEqual({p.relative_to(self.root).as_posix() for p in (self.root / "assets").rglob("*") if p.is_file()}, {a["path"] for a in manifest["assets"]})

    def test_all_pdf_text_and_page_localization_match_visible_content(self):
        for i, row in enumerate(suite.DATA):
            en, ar, format_, english, arabic, _ = row
            family = "df-" + suite._id(str(i))
            assets = [a for a in self.manifest["assets"] if a["source_family_id"] == family]
            for version, asset in enumerate(assets):
                if asset["metadata"]["format"] != "pdf": continue
                self.assertTrue((self.root / asset["path"]).read_bytes().startswith(b"%PDF-"))
                text = self.pdf_text(asset)
                fact = (arabic if asset["language"] == "ar" else english)[version]
                self.assertIn(fact, text)
                self.assertNotIn("\ufffd", text)
                # Correct extraction must preserve exact ISO date components.
                self.assertRegex(text, r"20\d\d-\d\d-\d\d")
            for q in self.manifest["queries"]:
                if q["source_family_id"] != family or "status" not in q["gold_plan"]: continue
                for rel in q["qrels"]:
                    asset = self.assets[rel["asset_id"]]
                    if rel["grade"] and rel["locator"]["kind"] == "page":
                        fact = (arabic if asset["language"] == "ar" else english)[1]
                        self.assertIn(fact, self.pdf_text(asset, rel["locator"]["start"]))

    def test_every_powerpoint_has_native_editable_slides_and_real_notes(self):
        for i, row in enumerate(suite.DATA):
            if row[2] != "presentation": continue
            family = "df-" + suite._id(str(i))
            assets = [a for a in self.manifest["assets"] if a["source_family_id"] == family]
            for version, asset in enumerate(assets):
                with ZipFile(self.root / asset["path"]) as z:
                    self.assertIsNone(z.testzip())
                    slides = [n for n in z.namelist() if re.fullmatch(r"ppt/slides/slide\d+\.xml", n)]
                    notes = [n for n in z.namelist() if re.fullmatch(r"ppt/notesSlides/notesSlide\d+\.xml", n)]
                    self.assertEqual(len(slides), 3)
                    self.assertEqual(len(notes), 3)
                    text = " ".join(" ".join(ET.fromstring(z.read(n)).itertext()) for n in notes)
                    fact = (row[4] if asset["language"] == "ar" else row[3])[version]
                    self.assertIn(fact, text)
                    slide_text = " ".join(" ".join(ET.fromstring(z.read(n)).itertext()) for n in slides)
                    self.assertNotIn(fact, slide_text)  # Deliberate notes-only evidence.

    def test_event_dates_never_become_modified_filters_and_intervals_are_true(self):
        for q in self.manifest["queries"]:
            gold = q["gold_plan"]
            bounds = gold["wire"].get("filters", {}).get("modified")
            if gold["temporal_field"] == "content_event":
                self.assertIsNone(bounds)
                family_assets = [self.assets[r["asset_id"]] for r in q["qrels"]]
                period = next(p for p in suite.PERIODS if p[0] in q["text"] or p[1] in q["text"])
                lower = datetime.fromisoformat(period[2]).date()
                upper = datetime.fromisoformat(period[3]).date()
                draft_event = lower - __import__('datetime').timedelta(days=14)
                selected_event = datetime.fromisoformat(period[4]).date()
                self.assertFalse(lower <= draft_event < upper)
                self.assertTrue(lower <= selected_event <= upper)
            elif gold["temporal_field"] != "modified":
                self.assertIsNone(bounds)
            if bounds:
                lo, hi = (datetime.fromisoformat(bounds[k]).timestamp() for k in ("from", "before"))
                for rel in q["qrels"]:
                    stamp = (self.root / self.assets[rel["asset_id"]]["path"]).stat().st_mtime
                    self.assertEqual(bool(rel["grade"]), lo <= stamp < hi)


if __name__ == "__main__": unittest.main()
