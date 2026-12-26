import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import runtime_recovery_benchmark as bench
from runtime_memory_probe import linux_memory_sample


class RecoveryReportTests(unittest.TestCase):
    def test_observed_memory_does_not_fill_missing_pss_from_rss(self):
        with patch("pathlib.Path.read_text", side_effect=["VmRSS: 22 kB", OSError()]):
            self.assertEqual(linux_memory_sample(4, observed_only=True), {"VmRSS":22})

    def test_sample_counts_and_distinct_outcomes(self):
        sample = dict(task_succeeded=True, verified=True, fixture_deliveries=0, duplicate_writes=0,
                      elapsed_us=90, VmHWM=20, Pss=12)
        result = bench.aggregate([sample, dict(sample, task_succeeded=False, elapsed_us=300)])
        self.assertEqual(result["successes"], 1)
        self.assertEqual(result["verified"], 2)
        self.assertEqual(result["delivered"], 0)
        self.assertEqual(result["p95_us"], 300)
        self.assertEqual(result["elapsed_us_per_success"], 390)
        self.assertIsNone(result["peak_kib"]["SwapPss"])

    def test_reject_missing_and_duplicate_rows(self):
        for text in ["", "RECOVERY_SAMPLE {}\nRECOVERY_SAMPLE {}"]:
            with self.assertRaises(ValueError):
                bench.parse_row(text, "normal")
