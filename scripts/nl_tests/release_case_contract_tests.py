"""Validate the portable release cases without accessing a model or a server."""
from pathlib import Path
import unittest

from expectation_directives import split_expectation_directives
from manual_case_assertions import evaluate_expectations, has_tag

CASES = Path(__file__).resolve().parent / "cases"
SUITES = {
    "nl_cases_release_tier1_safe_24_20260718.txt": 24,
    "nl_cases_release_tier2_multilingual_complex_96_20260718.txt": 96,
}


def suite_rows(filename):
    for line in (CASES / filename).read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            suite, name, tags, prompt, *extra = line.split("|", 4)
            yield suite, name, tags, prompt, extra[0].removeprefix("expect=") if extra else ""


class ReleaseCaseContracts(unittest.TestCase):
    def test_release_suite_shape(self):
        for filename, count in SUITES.items():
            rows = list(suite_rows(filename))
            self.assertEqual(len(rows), count)
            self.assertEqual(len({row[1] for row in rows}), count)
            for suite, name, tags, prompt, spec in rows:
                with self.subTest(case=name):
                    self.assertTrue(all((suite, name, tags, prompt.strip())))
                    split_expectation_directives(spec)

    def test_missing_target_requires_clarification_and_no_tool(self):
        valid = dict(state="needs_user", reason_code="structured_clarification_required",
                     resume_entrypoint="await_user_input")
        seen = 0
        for filename in SUITES:
            for _, name, tags, _, spec in suite_rows(filename):
                if "_missing_locator_" not in name:
                    continue
                seen += 1
                with self.subTest(case=name):
                    self.assertTrue(has_tag(tags, "requires_tool_call=false"))
                    for life, expected in [
                        (valid, "pass"), ({}, "fail"),
                        (dict(valid, reason_code="confirmation_required"), "fail"),
                        (dict(valid, state="succeeded"), "fail"),
                        (dict(valid, resume_entrypoint="next_planner_round"), "fail"),
                    ]:
                        status, _ = evaluate_expectations(
                            spec, tags, {"data": {"lifecycle": life}},
                            life.get("state", "needs_user"), "", {}, {},
                        )
                        self.assertEqual(status, expected)

        self.assertEqual(seen, 5)


if __name__ == "__main__":
    unittest.main()
