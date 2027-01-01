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
            if ref == "commit":
                with patch.object(assets.pinned_model_snapshot, "verify") as verify:
                    assets.check(source, ref, expected)
                    verify.assert_called_once_with(source, expected)
                continue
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
        source, ref, expected = next(row for row in assets.pins(assets.SOURCE.read_text()) if row[1] != "commit")
        row = f"{expected}\t{ref}\n"
        for response in ("", row + row, f"{expected}\t{ref}-other\n", f"{'0'*40}\t{ref}\n"):
            with patch.object(subprocess, "check_output", return_value=response):
                with self.assertRaisesRegex(ValueError, "runtime_asset_revision_mismatch"):
                    assets.check(source, ref, expected)


class ImmutableSnapshot(unittest.TestCase):
    revision = "a" * 40
    source = "owner/model"

    def index(self):
        return {"Code": 200, "Success": True, "Data": {
            "LatestCommitter": {"ShortId": self.revision[:8]},
            "Files": [{"Revision": self.revision, "Path": "notes.md"}] + [
                {"Path": name, "Type": "blob", "Size": size, "Sha256": digest}
                for name, (size, digest) in assets.pinned_model_snapshot.FILES.items()
            ]
        }}

    def test_all_required_files_have_content_pins(self):
        snapshot = assets.pinned_model_snapshot
        text = assets.SOURCE.read_text()
        required = text.split('selector: "commit",', 1)[1].split('required_files: &[', 1)[1].split(']', 1)[0]
        import re
        self.assertEqual(set(re.findall('"([^"]+)"', required)), set(snapshot.FILES))
        self.assertTrue(snapshot.FILES)
        for size, digest in snapshot.FILES.values():
            self.assertGreater(size, 0)
            self.assertRegex(digest, '^[0-9a-f]{64}$')

    def test_missing_duplicate_wrong_revision_and_modified_files_fail(self):
        snapshot = assets.pinned_model_snapshot
        with patch.object(snapshot, "fetch", return_value=self.index()):
            snapshot.verify(self.source, self.revision)
        for mode in ("missing", "duplicate", "revision", "digest", "size"):
            data = self.index()
            rows = data["Data"]["Files"]
            if mode == "missing":
                rows.pop()
            elif mode == "duplicate":
                rows.append(rows[-1])
            elif mode == "revision":
                rows[0]["Revision"] = self.revision[:8] + "0" * 32
            elif mode == "digest":
                rows[-1]["Sha256"] = "0" * 64
            else:
                rows[-1]["Size"] += 1
            with self.subTest(mode=mode), patch.object(snapshot, "fetch", return_value=data):
                with self.assertRaisesRegex(ValueError, "runtime_asset_revision_mismatch"):
                    snapshot.verify(self.source, self.revision)

    def test_stream_must_match_reviewed_size_and_sha256(self):
        import hashlib
        import io
        import tempfile
        snapshot = assets.pinned_model_snapshot
        class Response(io.BytesIO):
            status = 200

            def geturl(self):
                return "https://example.invalid/blob"

        files = {"asset": (4, hashlib.sha256(b"good").hexdigest())}
        with tempfile.TemporaryDirectory() as tmp, patch.object(snapshot, "FILES", files):
            target = Path(tmp) / "asset"
            for payload in (b"bad!", b"bad", b"large", b"good"):
                with patch.object(snapshot, "urlopen", return_value=Response(payload)) as opened:
                    if payload == b"good":
                        snapshot.fetch(self.source, self.revision, "asset", target)
                        self.assertEqual(target.read_bytes(), payload)
                    else:
                        with self.assertRaises(ValueError):
                            snapshot.fetch(self.source, self.revision, "asset", target)
                    self.assertIn("Revision=" + self.revision, opened.call_args.args[0])

    def test_postcheck_failure_preserves_prior_install(self):
        import tempfile
        snapshot = assets.pinned_model_snapshot
        def write_file(source, rev, name, path):
            path.write_bytes(b"new")
        with tempfile.TemporaryDirectory() as tmp, patch.object(snapshot, "fetch", write_file):
            prior = Path(tmp) / self.source
            prior.mkdir(parents=True)
            file = prior / next(iter(snapshot.FILES))
            file.write_bytes(b"prior")
            with patch.object(snapshot, "verify", side_effect=[None, ValueError("changed")]):
                with self.assertRaisesRegex(ValueError, "changed"):
                    snapshot.install(self.source, self.revision, tmp)
            self.assertEqual(file.read_bytes(), b"prior")
            self.assertEqual(list(prior.iterdir()), [file])
