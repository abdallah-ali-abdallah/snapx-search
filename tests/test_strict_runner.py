"""The strict gate must reject omissions, zero-test matches, warnings and skips."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest


SOURCE = Path(__file__).resolve().parents[1] / 'scripts/testbed/test_all.py'
SPEC = importlib.util.spec_from_file_location('snapx_strict_runner', SOURCE)
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)


class StrictRunnerTests(unittest.TestCase):
    def test_compiler_artifacts_use_target_identity_and_only_libtest_profiles(self):
        records = [
            {'reason': 'compiler-artifact', 'profile': {'test': False}, 'target': {'kind': ['bin'], 'name': 'snapx-quick'}, 'executable': '/ordinary'},
            {'reason': 'compiler-artifact', 'profile': {'test': True}, 'target': {'kind': ['bin'], 'name': 'snapx-quick'}, 'executable': '/libtest'},
            {'reason': 'compiler-message', 'message': {'level': 'warning', 'message': 'unused import'}},
            {'reason': 'compiler-message', 'message': {'level': 'error', 'message': 'invalid type'}},
        ]
        result = RUNNER.inspect_log('\n'.join(map(json.dumps, records)))
        self.assertEqual(result['artifacts'], [{'target': 'bin:snapx-quick', 'executable': '/libtest'}])
        self.assertEqual(result['compiler_warnings'], ['unused import'])
        self.assertEqual(result['compiler_errors'], ['invalid type'])

    def test_actual_diagnostics_fail_without_matching_negative_test_names_or_json_fields(self):
        ordinary = 'test rejects_errors_and_warnings ... ok\n{"error":"expected fake failure"}\n'
        self.assertEqual(RUNNER.inspect_log(ordinary)['runtime_diagnostics'], [])
        for line in ['warning: unused import', 'Gtk-WARNING **: bad widget', 'GLib-CRITICAL **: unexpected',
                     'MESA-EGL: warning: unavailable', '> Warning: duplicate XKB key']:
            self.assertEqual(len(RUNNER.inspect_log(line)['runtime_diagnostics']), 1, line)

    def test_implicit_skips_fail_but_declared_ignored_cases_are_enumerated_later(self):
        self.assertEqual(RUNNER.inspect_log('test gtk_case ... ignored, requires display')['implicit_skips'], [])
        for line in ['skipped: no models', 'OK (skipped=1)', 'test_example ... skipped missing dependency']:
            self.assertEqual(len(RUNNER.inspect_log(line)['implicit_skips']), 1, line)

    def test_explicit_execution_cannot_be_a_zero_match_or_still_ignored(self):
        good = 'test result: ok. 1 passed; 0 failed; 0 ignored; 9 filtered out;'
        self.assertTrue(RUNNER.explicit_success(good))
        self.assertTrue(RUNNER.explicit_success(good + '\n' + good))
        for text in [good.replace('1 passed', '0 passed'), good.replace('0 ignored', '1 ignored'),
                     good.replace('0 failed', '1 failed'), '', 'test result: FAILED. 0 passed; 1 failed; 0 ignored;']:
            self.assertFalse(RUNNER.explicit_success(text), text)

    def test_union_inventory_requires_a_passing_execution_for_every_ignored_name(self):
        names = RUNNER.listed_tests('a::case: test\nb::case: test\n\n2 tests, 0 benchmarks\n')
        self.assertEqual(names, ['a::case', 'b::case'])
        registry = {name: {'executions': []} for name in names}
        registry['a::case']['executions'].append({'passed': True})
        registry['b::case']['executions'].append({'passed': False})
        self.assertEqual(RUNNER.registry_omissions(registry), ['b::case'])
        registry['b::case']['executions'].append({'passed': True})
        self.assertEqual(RUNNER.registry_omissions(registry), [])

    def test_final_manifest_counts_auxiliary_warnings_and_missing_or_failed_cases(self):
        record = {'stages': [{'compiler_warnings': ['unused'], 'compiler_errors': [], 'runtime_diagnostics': [], 'passed': False}],
                  'display_diagnostics': ['xkb warning'], 'auxiliary_diagnostics': {'app.log': ['GTK warning']}}
        registry = {'case': {'executions': [{'passed': False}]}}
        counts = RUNNER.manifest_counts(record, registry)
        self.assertEqual(counts['warning_count'], 3)
        self.assertEqual(counts['declared_ignored_count'], 1)
        self.assertEqual(counts['executed_ignored_count'], 0)
        self.assertEqual(counts['omitted_ignored_tests'], ['case'])
        self.assertEqual(counts['failed_stage_count'], 1)

    def test_workspace_snapshot_includes_apps_crates_and_native_sources(self):
        with tempfile.TemporaryDirectory() as name:
            project = Path(name)
            original = RUNNER.source_files(project)
            for source in ['apps/ui/src/feature.rs', 'crates/config/src/lib.rs', 'apps/cli/csrc/bridge.m']:
                path = project / source
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('fixture')
                updated = RUNNER.source_files(project)
                self.assertIn(source, updated)
                self.assertNotEqual(original, updated)
                original = updated

    def test_python_snapshot_detects_new_and_changed_test_files(self):
        with tempfile.TemporaryDirectory() as name:
            project = Path(name)
            (project / 'tests').mkdir()
            test = project / 'tests/test_fixture.py'
            test.write_text('original')
            original = RUNNER.python_source_files(project)
            test.write_text('changed')
            self.assertNotEqual(original, RUNNER.python_source_files(project))
            test.write_text('original')
            (project / 'tests/test_new.py').write_text('new')
            self.assertNotEqual(original, RUNNER.python_source_files(project))


if __name__ == '__main__':
    unittest.main()
