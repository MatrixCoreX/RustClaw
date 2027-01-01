import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'security'))
import release_asset_preflight as assets


class ReleaseAssetPreflight(unittest.TestCase):
    def test_reads_runtime_catalog_and_matches_exact_ref(self):
        text = assets.SOURCE.read_text(encoding="utf-8")
        records = assets.pins(text)
        self.assertGreater(len(records), 0)
        self.assertEqual(len(records), text.split("fn managed_runtime_asset_catalog()")[1]
                         .split("\n}", 1)[0].count('provider: "modelscope"'))
        for source, ref, expected in records:
            with self.subTest(source=source), patch.object(
                subprocess, "check_output", return_value=f"{expected}\t{ref}\n"
            ) as query:
                assets.check(source, ref, expected)
                self.assertEqual(query.call_args.args[0][-1], ref)

    def test_rejects_unknown_format_and_missing_pin(self):
        text = assets.SOURCE.read_text(encoding="utf-8")
        for invalid in ["", text.replace("expected_commit:", "missing:")]:
            with self.assertRaises(ValueError):
                assets.pins(invalid)

    def test_moved_ambiguous_or_wrong_ref_never_passes(self):
        source, ref, expected = assets.pins(assets.SOURCE.read_text(encoding="utf-8"))[0]
        row = f"{expected}\t{ref}\n"
        for response in ("", row + row, f"{expected}\t{ref}-other\n", f"{'0'*40}\t{ref}\n"):
            with patch.object(subprocess, "check_output", return_value=response):
                with self.assertRaisesRegex(ValueError, "runtime_asset_revision_mismatch"):
                    assets.check(source, ref, expected)
