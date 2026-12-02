import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_backup_retention import mark, prune  # noqa: E402


class BackupRetentionTests(unittest.TestCase):
    def test_unmarked_backups_and_current_rollback_survive(self):
        for kind in ("files", "source"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                active = root / "active"
                old = root / "previous"
                operator = root / "source-operator-evidence"
                other_kind = root / "other-backup"
                for folder in (active, old, operator, other_kind):
                    folder.mkdir()
                mark(root, active, kind)
                mark(root, old, kind)
                mark(root, other_kind, "source" if kind == "files" else "files")
                self.assertEqual(prune(root, active, kind, 1), 1)
                self.assertTrue(old.is_dir())
                self.assertEqual(prune(root, active, kind, 0, apply=True), 1)
                self.assertFalse(old.exists())
                self.assertTrue(active.is_dir())
                self.assertTrue(operator.is_dir())
                self.assertTrue(other_kind.is_dir())
