"""Dashboard provenance boundaries and nested router telemetry."""
import json
from pathlib import Path
import tempfile
import unittest

from scripts.bench import routing_report
from tests import test_benchmark_compare as compare_tests


class RoutingReportTests(unittest.TestCase):
    def run_fixture(self, root, delta=False):
        path = compare_tests.CompareTests().make_run(root, delta)
        doc = json.loads(path.read_text())
        doc["run_status"] = "completed"
        doc["run_id"] = "stable-candidate" if delta else "stable-baseline"
        if delta:
            doc["run_info"]["system"]["decision"] = {"model": "d3-lite", "strategy": "route_preplan_status_select", "fetch": "dual", "routing_threshold": .7, "selection_threshold": .6, "promotion_threshold": .6, "abstention_threshold": .9, "temporal": "egyptian_aliases", "status_evidence_limit": 10}
        path.write_text(json.dumps(doc))
        return path

    def test_router_nested_selection_counted_once(self):
        rows = [{"decision_trace": {"plan": {"protocol": {"request_count": 1, "usage": {"input_tokens": 10, "output_tokens": 0}}}, "rerank": {"request_count": 3, "status_evidence_limit": 10, "usage": [{"input_tokens": 20}, {"input_tokens": 30}, {"input_tokens": 40}], "selection_trigger": True, "selection": {"request_count": 2, "usage": [{"input_tokens": 30}, {"input_tokens": 40}]}}}}]
        costs = routing_report.telemetry(rows)
        self.assertEqual(costs["model_requests"], 4)
        self.assertEqual(costs["model_input_tokens"], 100)
        self.assertEqual(costs["router_status_model_requests"], 1)
        self.assertEqual(costs["selector_model_requests"], 2)
        self.assertEqual(costs["post_fetch_model_requests"], 3)
        self.assertEqual(costs["selector_trigger_queries"], 1)
        self.assertIsNone(costs["model_cost_reported"])

    def test_actual_router_refinement_shape_includes_status_cost(self):
        rows = [{"decision_trace": {"plan": {"protocol": {"request_count": 1, "usage": {"input_tokens": 10}}},
                                    "refinement": {"request_count": 2, "status_evidence_limit": 5,
                                                   "usage": [{"input_tokens": 20}, {"input_tokens": 30}],
                                                   "selection_trigger": True, "selection": {"request_count": 1, "usage": [{"input_tokens": 30}]}}}}]
        costs = routing_report.telemetry(rows)
        self.assertEqual(costs["model_requests"], 3)
        self.assertEqual(costs["model_input_tokens"], 60)
        self.assertEqual(costs["router_status_model_requests"], 1)
        self.assertEqual(costs["selector_model_requests"], 1)
        from scripts.bench import compare
        self.assertEqual(sum(p["request_count"] for p in compare._decisions(rows[0])), 3)

    def test_matching_provenance_stable_ids_and_arabic_sections(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            baseline = self.run_fixture(root / "base")
            candidate = self.run_fixture(root / "candidate", True)
            result = routing_report.build(dev=[baseline, candidate], out=root / "out")
            runs = result["sections"][0]["runs"]
            self.assertEqual(runs[1]["id"], "stable-candidate")
            self.assertEqual(runs[1]["samples"][0]["query_id"], "q")
            self.assertEqual(runs[1]["config"]["selection_threshold"], .6)
            self.assertIn("fetch=dual", runs[1]["label"])
            self.assertIn("none=0.9", runs[1]["label"])
            self.assertEqual(runs[1]["summary"]["samples"], 1)
            self.assertEqual(runs[1]["vs_baseline"]["hit@1"]["families"], 1)
            page = (root / "out/index.html").read_text()
            self.assertIn('lang="ar" dir="rtl"', page)
            self.assertIn("لا استدلال جديد ولا قياس جديد للزمن", page)
            self.assertIn('id="prospective_confirmation"', page)
            self.assertIn("Recall@10", page)
            self.assertIn("status_evidence_limit", page)
            # A checksum mismatch prevents ranking unrelated reports.
            doc = json.loads(candidate.read_text())
            doc["run_info"]["suite_sha256"] = "different"
            candidate.write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "suite hashes differ"):
                routing_report.build(dev=[baseline, candidate], out=root / "bad")

    def test_prospective_section_cannot_relabel_seen_corpus(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            baseline = self.run_fixture(root / "base")
            with self.assertRaisesRegex(ValueError, "cannot reuse"):
                routing_report.build(dev=[baseline], prospective=[baseline], out=root / "bad")


if __name__ == "__main__":
    unittest.main()
