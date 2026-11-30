import tempfile
import unittest
from pathlib import Path
from scripts.bench.localize import localize


class LocalizationTests(unittest.TestCase):
    def test_html_translation_preserves_query_links_and_json_and_is_idempotent(self):
        source = '<!doctype html><html lang="en"><h1>Snapx benchmark</h1><a href="report.json">report</a><table><tr><td>hq-001</td><td>text &amp; video</td><td>text</td></tr></table><pre>{"text":"audio"}</pre><p>0.625</p></html>'
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'report.html'; path.write_text(source)
            self.assertTrue(localize(path))
            result = path.read_text()
            self.assertIn('lang="ar" dir="rtl"', result)
            self.assertIn('تقييم Snapx', result)
            self.assertIn('text &amp; video', result)
            self.assertIn('href="report.json"', result)
            self.assertIn('{"text":"audio"}', result)
            self.assertIn('0.625', result)
            self.assertFalse(localize(path))
            self.assertEqual(path.read_text(), result)


if __name__ == '__main__': unittest.main()
