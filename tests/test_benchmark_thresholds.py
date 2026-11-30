"""A shared confidence threshold gates two different actions; test them separately."""
import unittest
from scripts.bench import decision_select
from tests.test_benchmark_experiments import stub_server, answer, candidates


class ThresholdPolicyTests(unittest.TestCase):
    def invoke(self, choice, context):
        hits = candidates(3)
        with stub_server(answer(choice, confidence=.65)) as (url, calls):
            result = decision_select.select('final document', hits, url, 'stub', context, calibrated=True)
        self.assertEqual(len(calls), 1)
        return hits, result

    def test_shared_point_six_applies_more_promotions_and_more_abstentions(self):
        for choice in ('c2', 'none'):
            with self.subTest(choice=choice):
                original, high = self.invoke(choice, {'dev_confidence_threshold': .7})
                self.assertEqual(high['hits'], original)
                _, low = self.invoke(choice, {'dev_confidence_threshold': .6})
                self.assertEqual(low['hits'], [] if choice == 'none' else [original[2], original[0], original[1]])

    def test_split_thresholds_accept_promotion_without_forcing_abstention(self):
        context = {'dev_confidence_threshold': .7, 'promotion_threshold': .6, 'abstention_threshold': .85}
        original, chosen = self.invoke('c2', context)
        self.assertEqual(chosen['hits'][0], original[2])
        original, unknown = self.invoke('none', context)
        self.assertEqual(unknown['hits'], original)
        self.assertTrue(unknown['confidence_gated'])


if __name__ == '__main__':
    unittest.main()
