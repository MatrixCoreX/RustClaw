import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
import verification_archive as va


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        work=tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root=Path(work.name).resolve()
        (self.root/'qa').mkdir()
        self.file=self.root/'qa/test.apk'
        self.file.write_bytes(b'proof'*40000)
        self.manifest={'qa/test.apk':va.digest(self.file)}

    def test_block_unverified(self):
        for name in ('../qa/test.apk','qa/test.db','dist/file.apk','qa/../qa/test.apk'):
            with self.assertRaises(ValueError):
                va.archive(self.root,{name:'none'},0)
        with self.assertRaises(ValueError):
            va.archive(self.root,self.manifest)
        with self.assertRaises(ValueError):
            va.archive(self.root,{'qa/test.apk':'changed'},0)
        link=self.root/'qa/b.apk'
        link.symlink_to(self.file)
        with self.assertRaises(ValueError):
            va.archive(self.root,{'qa/b.apk':va.digest(self.file)},0)
        self.assertTrue(self.file.exists())

    def test_dry_run_and_budget(self):
        self.assertEqual(va.archive(self.root,self.manifest,0)['count'],1)
        self.assertEqual(va.archive(self.root,self.manifest,0,True,pressure=1)['mode'],'above_budget')
        with patch.object(va,'require_idle',side_effect=RuntimeError):
            with self.assertRaises(RuntimeError):
                va.archive(self.root,self.manifest,0,True)
        self.assertTrue(self.file.exists())

    @patch.object(va,'require_idle')
    def test_archive_roundtrip(self, guard):
        result=va.archive(self.root,self.manifest,0,True,reserve=0)
        self.assertGreater(result['freed'],0)
        self.assertFalse(self.file.exists())
        out=Path(result['directory'])
        self.assertEqual(json.loads((out/'files.json').read_text())['files']['qa/test.apk']['sha256'],self.manifest['qa/test.apk'])
        subprocess.run(['tar','-I','zstd --long=29','-xf',out/'copies.tar.zst'],cwd=self.root,check=True)
        self.assertEqual(va.digest(self.file),self.manifest['qa/test.apk'])
        self.assertEqual(guard.call_count,2)
