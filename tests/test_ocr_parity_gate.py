"""The native OCR migration gate must block missing text and quality regressions."""
import importlib.util
from pathlib import Path
import unittest

PATH = Path(__file__).resolve().parents[1] / 'scripts/testbed/benchmark_native_ocr.py'
SPEC = importlib.util.spec_from_file_location('snapx_ocr_benchmark', PATH)
BENCHMARK = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BENCHMARK)


class NativeOcrGateTest(unittest.TestCase):
    def case(self, **changes):
        result = {'case': 'fixture', 'expected': 'مرحبا بالعالم',
                  'native': 'مرحبا بالعالم', 'legacy': 'مرحبا بالعالم',
                  'native_cer': 0.0, 'legacy_cer': 0.0, 'native_truncated': False}
        result.update(changes)
        return result

    def test_matching_corpus_passes_without_authorizing_an_automatic_replacement(self):
        report = BENCHMARK.parity_gate([self.case(), self.case(expected='', native='', legacy='')])
        self.assertTrue(report['passed'])
        self.assertEqual(report['failures'], [])
        self.assertFalse(report['replacement_authorized'])
        self.assertIn('box parity', report['limitation'])

    def test_quality_regression_blocks_migration_even_when_expected_text_is_present(self):
        report = BENCHMARK.parity_gate([self.case(native='noise مرحبا بالعالم', native_cer=0.5)])
        self.assertFalse(report['passed'])
        self.assertEqual(report['failures'][0]['reasons'], ['character error rate regressed'])

    def test_missing_text_failure_and_truncation_cannot_pass(self):
        for changes in ({'native': None}, {'native_truncated': True},
                        {'native': 'unrelated output', 'native_cer': 0.0}):
            with self.subTest(changes=changes):
                self.assertFalse(BENCHMARK.parity_gate([self.case(**changes)])['passed'])

    def test_reference_difference_requires_manual_review(self):
        report = BENCHMARK.parity_gate([self.case(expected='', native='unexpected', legacy='')])
        self.assertFalse(report['passed'])
        self.assertIn('manual quality review', report['failures'][0]['reasons'][0])

    def test_line_break_differences_do_not_hide_known_text(self):
        report = BENCHMARK.parity_gate([self.case(native='مرحبا\nبالعالم')])
        self.assertTrue(report['passed'])


if __name__ == '__main__':
    unittest.main()
