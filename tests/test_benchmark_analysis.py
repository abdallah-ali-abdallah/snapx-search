"""Post-run language analysis preserves ranking and independent units."""
import unittest
from scripts.bench.analyze import target_scores, cluster_interval


class AnalysisTests(unittest.TestCase):
    def test_other_language_retains_ranks_and_does_not_count(self):
        hits = [{'path':'/en'}] * 5 + [{'path':'/ar'}]
        ar = target_scores(hits, ['/ar'])
        self.assertEqual(ar['hit@5'], 0)
        self.assertEqual(ar['recall@10'], 1)
        self.assertEqual(target_scores(hits, ['/en'])['hit@1'], 1)

    def test_bootstrap_counts_intents_and_families(self):
        clusters = {'family-a':[0.0, 1.0], 'family-b':[1.0]}
        interval = cluster_interval(clusters, draws=100, seed=7)
        self.assertEqual(interval['clusters'], 2)
        self.assertEqual(interval['intents'], 3)
        self.assertEqual(interval, cluster_interval(clusters, draws=100, seed=7))


if __name__ == '__main__': unittest.main()
