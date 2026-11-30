"""Desktop configuration and summary behavior for the one-command benchmark."""
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts.bench import report, runner


class CurrentBenchmarkTests(unittest.TestCase):
    def test_desktop_directories_use_private_root_or_platform_defaults(self):
        home = Path('/home/fixture')
        with patch.object(Path, 'home', return_value=home):
            with patch.object(runner.sys, 'platform', 'darwin'):
                support = home / 'Library/Application Support/Snapx'
                self.assertEqual(runner.desktop_directories({'XDG_CONFIG_HOME': '/xdg'}),
                                 (support, support / 'config'))
                self.assertEqual(runner.desktop_directories({'SNAPX_ROOT': '/private'}),
                                 (Path('/private/data'), Path('/private/config')))
            with patch.object(runner.sys, 'platform', 'linux'):
                self.assertEqual(runner.desktop_directories({'XDG_CONFIG_HOME': '/xdg',
                                                             'XDG_DATA_HOME': 'relative'}),
                                 (home / '.local/share/snapx', Path('/xdg/snapx')))

    def test_desktop_settings_override_inherited_decision_and_keep_credentials_private(self):
        env = {'SNAPX_DECISION_URL': 'http://stale', 'SNAPX_SEARCH_PROFILE': 'balanced',
               'SNAPX_EMBED_URL': 'http://old', 'SNAPX_EMBED_MODEL': 'old'}
        settings = {'embedding_source': 'server', 'embedding_endpoint': 'http://user:secret@localhost:1234/v1?key=secret',
                    'embedding_model': 'my-embedding', 'search_profile': 'first_hit',
                    'decision': {'enabled': True, 'api': {'model': 'my-decision',
                                 'base_url': 'http://user:secret@localhost:4321/v1?key=secret',
                                 'credential_ref': {'kind': 'env', 'variable': 'API_KEY'}}}}
        config = runner.desktop_environment(env, settings)
        self.assertEqual(env['SNAPX_EMBED_URL'], 'http://user:secret@localhost:1234/v1/embeddings?key=secret')
        self.assertEqual(env['SNAPX_DECISION_AUTH_ENV'], 'API_KEY')
        self.assertNotIn('SNAPX_DECISION_URL', env)
        self.assertTrue(config['smart_filters'])
        self.assertEqual(config['decision']['model'], 'my-decision')
        self.assertNotIn('secret', str(config))

    def test_saved_parallel_requests_reach_the_child_and_are_bounded(self):
        env = {'SNAPX_EMBED_PARALLEL': '99'}
        config = runner.desktop_environment(env, {'embedding_source': 'server',
                                                  'embedding_parallel_requests': 2})
        self.assertEqual(env['SNAPX_EMBED_PARALLEL'], '2')
        self.assertEqual(config['embedding']['parallel_requests'], 2)
        env = {}
        runner.desktop_environment(env, {'embedding_source': 'server',
                                         'embedding_parallel_requests': 5000})
        self.assertEqual(env['SNAPX_EMBED_PARALLEL'], '1000')
        env = {}
        runner.desktop_environment(env, {'embedding_source': 'server'})
        self.assertEqual(env['SNAPX_EMBED_PARALLEL'], '15')

    def test_local_model_and_disabled_decision_remove_inherited_settings(self):
        env = {'SNAPX_EMBED_URL': 'http://old', 'SNAPX_EMBED_MODEL': 'old',
               'SNAPX_DECISION_ENABLED': '1'}
        config = runner.desktop_environment(env, {'embedding_source': 'local'})
        self.assertNotIn('SNAPX_EMBED_URL', env)
        self.assertNotIn('SNAPX_EMBED_MODEL', env)
        self.assertFalse(config['decision']['enabled'])
        self.assertFalse(config['smart_filters'])
        self.assertIn('EmbeddingGemma', config['embedding']['model'])

    def test_summary_counts_fallbacks_and_handles_missing_metrics(self):
        config = runner.desktop_environment({}, {'search_profile': 'first_hit'})
        data = {'run_status': 'completed_with_errors', 'indexing_ms': 30,
                'run_info': {'expected_samples': 2, 'system': {'desktop_configuration': config,
                             'mode': 'hybrid', 'suite_variant': 'en-ar-v1'}},
                'slices': {'all': {'hit@1': .5, 'hit@5': 1., 'scored': 2, 'completed': 1,
                                   'errors': 1, 'no_answer_false_positive_rate': None,
                                   'p50_ms': 5., 'p95_ms': 5.}},
                'results': [{'decision_trace': {'execution': {'fallback': 'timeout'}}}]}
        fields = dict(report.summary_fields(data))
        self.assertEqual(fields['Hit@1'], '50.00% (1/2)')
        self.assertEqual(fields['Hit@5'], '100.00% (2/2)')
        self.assertEqual(fields['Smart filters'], 'On')
        self.assertEqual(fields['Observed decision errors / fallbacks'], '1 (in 1 traces)')
        self.assertEqual(fields['No-answer false positives'], '—')
        self.assertIn('report.html', report.terminal_summary(data, '/tmp/results'))


if __name__ == '__main__':
    unittest.main()
