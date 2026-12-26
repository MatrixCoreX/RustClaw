import json
import tempfile
import unittest
from pathlib import Path

from summarize_rollout_metrics import summarize_run_dirs


class TokenEfficiencyTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.a, self.b = (Path(root.name) / name for name in ("a", "b"))
        self.a.mkdir()
        self.b.mkdir()

    def turn(self, run, case, status, cost):
        summary = {"task_metrics": {"llm_cost": cost}}
        data = {"status": status, "result_json": {"task_journal": {"summary": summary}}}
        (run / f"turn_1_case_{case}.json").write_text(json.dumps({"data": data}))

    def metric(self, *runs, dedupe=False):
        result = summarize_run_dirs(list(runs), dedupe_latest_case=dedupe)
        return result["llm"]["tokens_per_successful_turn"]

    def test_failed_turns_count_in_spend_and_dedup_uses_only_selected_turns(self):
        cost = {"usage_record_count": 1, "input_tokens": 100, "output_tokens": 20}
        self.turn(self.a, 1, "failed", cost)
        self.assertIsNone(self.metric(self.a))
        self.turn(self.b, 1, "succeeded", dict(cost, input_tokens=40))
        self.turn(self.b, 2, "succeeded", cost)
        self.assertEqual(self.metric(self.b), 90)
        self.assertEqual(self.metric(self.a, self.b), 150)
        self.assertEqual(self.metric(self.a, self.b, dedupe=True), 90)
        self.turn(self.a, 3, "succeeded", dict(cost, input_tokens=21))
        self.assertEqual(self.metric(self.a), 161)
        self.assertEqual(self.metric(self.a, self.b), 113.667)

    def test_all_attempts_are_separate_from_selected_turns(self):
        cost = dict(usage_record_count=1, provider_record_count=1, priced_record_count=1,
                    status="known", estimated_cost_usd_nanos=25, input_tokens=9, output_tokens=1)
        self.turn(self.a, 7, "failed", cost)
        self.turn(self.b, 7, "succeeded", dict(cost, input_tokens=4))
        result = summarize_run_dirs([self.a, self.b], dedupe_latest_case=True)
        self.assertEqual(result["llm"]["tokens_per_successful_turn"], 5)
        all_attempts = result["all_attempts"]
        self.assertEqual(all_attempts["turns_total"], 2)
        self.assertEqual(all_attempts["tokens_per_successful_turn"], 15)
        self.assertEqual(all_attempts["estimated_cost_usd_nanos"], 50)
        self.turn(self.a, 2, "failed", dict(cost, status="unknown"))
        self.assertIsNone(summarize_run_dirs([self.a])["all_attempts"]["estimated_cost_usd_nanos"])

    def test_missing_usage_cannot_pass_an_explicit_budget(self):
        from check_runtime_regression_budget import DEFAULT_CONTRACT, evaluate, load_contract
        budget = dict(load_contract(DEFAULT_CONTRACT, "focused"), max_tokens_per_successful_turn=10)
        for tokens, passed in [(None, False), (11, False), (10, True), (float("nan"), False)]:
            result = evaluate({"llm": {"tokens_per_successful_turn": tokens}}, budget)
            self.assertEqual(result["checks"]["max_tokens_per_successful_turn"]["passed"], passed)

    def test_provider_retries_and_unpriced_usage(self):
        # The runtime can observe two provider records for one logical call.
        cost = {
            "logical_call_count": 1,
            "covered_logical_call_count": 1,
            "usage_record_count": 2,
            "provider_record_count": 2,
            "input_tokens": 31,
            "output_tokens": 7,
            "unknown_reasons": ["pricing_not_configured"],
        }
        self.turn(self.a, 1, "succeeded", cost)
        self.turn(self.b, 2, "failed", dict(cost, usage_record_count=1))
        complete = summarize_run_dirs([self.a])["llm"]
        combined = summarize_run_dirs([self.a, self.b])["llm"]
        self.assertEqual(complete["tokens_per_successful_turn"], 38)
        self.assertEqual(combined["complete_token_usage_turns"], 1)
        self.assertIsNone(combined["tokens_per_successful_turn"])

    def test_missing_partial_or_malformed_usage_suppresses_ratio(self):
        self.assertIsNone(self.metric(self.a))
        cost = {"usage_record_count": 1, "input_tokens": 40, "output_tokens": 20}
        self.turn(self.a, 1, "succeeded", cost)
        for invalid in (
            None, {}, {"usage_record_count": 1, "output_tokens": 2},
            dict(cost, provider_record_count=2),
            dict(cost, logical_call_count=2, covered_logical_call_count=1),
            dict(cost, input_tokens=-1), dict(cost, input_tokens=True),
            dict(cost, output_tokens=2**64),
            dict(cost, output_tokens=1.5), dict(cost, output_tokens="bad"),
            dict(cost, input_tokens=0, output_tokens=0), dict(cost, input_tokens=float("nan")),
        ):
            with self.subTest(cost=invalid):
                self.turn(self.b, 2, "failed", invalid)
                self.assertIsNone(self.metric(self.a, self.b))
                self.assertIsNone(self.metric(self.a, self.b, dedupe=True))


if __name__ == "__main__":
    unittest.main()
