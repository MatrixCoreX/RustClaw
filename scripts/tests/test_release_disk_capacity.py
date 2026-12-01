import contextlib
import errno
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import types
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release_disk_capacity as disk


class CapacityTests(unittest.TestCase):
    def test_extraction_reports_the_shortfall_before_creating_files(self):
        member = tarfile.TarInfo("package/large")
        member.size = 2 * 1024 * 1024
        space = types.SimpleNamespace(f_frsize=4096, f_bavail=512)
        with tempfile.TemporaryDirectory() as folder, patch.object(disk.os, "statvfs", return_value=space):
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit):
                disk.check_extraction(Path(folder), [member])
            report = json.loads(stderr.getvalue().strip().split("=", 1)[1])
            self.assertEqual(report["phase"], "extract")
            self.assertGreater(report["additional_bytes"], 0)
            self.assertEqual(list(Path(folder).iterdir()), [])

    def test_same_volume_replacement_reuses_verified_files(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / "active"
            stage = Path(folder) / "verified"
            root.mkdir()
            stage.mkdir()
            for name in ("runtime", "optional"):
                (root / name).write_bytes(b"x" * (2 * 1024 * 1024))
                (stage / name).write_bytes(b"x" * (2 * 1024 * 1024))
            space = types.SimpleNamespace(f_frsize=4096, f_bavail=256)
            with patch.object(disk.os, "statvfs", return_value=space):
                disk.check_replace(root, stage, ["runtime", "optional"], [])
                source = stage / "runtime"
                inode = source.stat().st_ino
                target = root / "runtime.next"
                disk.stage_install(source, target)
                self.assertEqual(target.stat().st_ino, inode)
                self.assertFalse(source.exists())

    def test_rename_across_mounts_checks_free_space_before_copying(self):
        with tempfile.TemporaryDirectory() as folder:
            source, target = Path(folder) / "source", Path(folder) / "target"
            source.write_bytes(b"data" * 1024)
            with patch.object(disk.os, "rename", side_effect=OSError(errno.EXDEV, "cross-mount")):
                space = types.SimpleNamespace(f_frsize=4096, f_bavail=256)
                with patch.object(disk.os, "statvfs", return_value=space):
                    with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                        disk.stage_install(source, target)
                self.assertFalse(target.exists())
                disk.stage_install(source, target)
                self.assertEqual(target.read_bytes(), source.read_bytes())
