from pathlib import Path
import sys
import tempfile
import unittest
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'retrieval_validation'))
import semantic_gate as gate


class Activation(unittest.TestCase):
    def test_control_quality_and_cost(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, queries = gate.dataset(Path(tmp))
        def result():
            return dict(control_ok=True, child_peak_rss_kib=9, p95_ms=2,
                        groups={k: dict(n=len(v), correct=len(v)) for k,v in queries.items()})
        report = dict(baseline=result(), candidate=result())
        self.assertTrue(gate.passes(report, queries, 5, 10))
        self.assertFalse(gate.passes(report, queries, 1, 10))
        self.assertFalse(gate.passes(report, queries, 5, 8))
        for k in queries:
            report['candidate'] = result()
            report['candidate']['groups'][k]['correct'] -= 1
            self.assertFalse(gate.passes(report, queries, 5, 10))
        report['candidate'] = dict(result(), control_ok=False)
        self.assertFalse(gate.passes(report, queries, 5, 10))

    def test_rollback_and_changed_pin(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / 'skills/kb'
            root.mkdir(parents=True)
            a, b = gate.bench.sha(b'a'), gate.bench.sha(b'b')
            gate.switch(root, None, a, b'a')
            with self.assertRaises(ValueError):
                gate.switch(root, None, b, b'b')
            gate.switch(root, a, b, b'b')
            gate.switch(root, b, a)
            self.assertEqual(gate.pin(root), a)
            gate.switch(root, a, None)
            self.assertIsNone(gate.pin(root))
            (root / 'semantic.sha256').symlink_to(root / 'missing')
            with self.assertRaises(ValueError):
                gate.switch(root, None, a, b'a')

    def test_corpus_is_grounded(self):
        import json
        root = Path(__file__).resolve().parents[2] / 'docs'
        docs = json.loads((gate.FIXTURE / 'runtime.json').read_text())['primary']
        for name, snippet in docs.items():
            if name == 'weighting.md':
                name = '17-rag-knowledge-retrieval.md'
            self.assertIn(snippet, next(root.rglob(name)).read_text(), name)
