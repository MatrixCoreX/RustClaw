import json
import tempfile
import unittest
from pathlib import Path

from scripts.report_package_versions import review


class VersionReview(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name) / "packages"
        self.skill = self.root / "sample"
        self.versions = self.skill / "versions"
        for name in ("new", "prior", "old"):
            (self.versions / name).mkdir(parents=True)
            (self.versions / name / "asset").write_bytes(b"abc")
        for name, target in (("current", "new"), ("previous", "prior")):
            (self.skill / (name + ".json")).write_text(json.dumps(
                dict(install_dir=target, version="1", schema_version=1, receipt_digest="a"*64)))

    def test_read_only_pointer_labels(self):
        before = sorted(self.root.rglob("*"))
        data = review(self.root)
        self.assertEqual({v["directory"]: v["pointer"] for v in data["versions"]},
                         {"new": "current", "prior": "previous", "old": "other"})
        self.assertEqual(sorted(self.root.rglob("*")), before)
        self.assertTrue(all(v["apparent_bytes"] == 3 for v in data["versions"]))

    def test_broken_pointers_and_symlinks(self):
        (self.skill / "previous.json").write_text("broken")
        (self.versions / "outside").symlink_to(self.root.parent)
        (self.root / "alias").symlink_to(self.skill)
        data = review(self.root)
        self.assertEqual(data["skipped_entries"], 2)
        self.assertEqual([v["pointer"] for v in data["versions"]], ["unknown"] * 3)
        (self.skill / "previous.json").unlink()
        (self.skill / "current.json").unlink()
        (self.skill / "current.json").symlink_to(self.root.parent)
        self.assertTrue(all(v["pointer"] == "unknown" for v in review(self.root)["versions"]))
