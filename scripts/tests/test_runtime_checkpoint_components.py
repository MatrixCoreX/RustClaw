import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import runtime_checkpoint_components as components


class SplitCheckpoint(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(['git', '-C', str(self.root), '-c', 'user.name=test',
            '-c', 'user.email=test@example.invalid', *args], text=True).strip()

    def put(self, rel, value):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(value)
        path.chmod(0o600)
        return hashlib.sha256(value.encode()).hexdigest()

    def commit(self, rel):
        self.put(rel, 'change')
        self.git('add', rel)
        self.git('commit', '-qm', 'fixture')
        return self.git('rev-parse', 'HEAD')

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.git('init', '-q')
        self.rev = self.commit('crates/clawd/src/main.rs')
        self.gateway = self.commit('crates/webd/src/main.rs')
        self.head = self.commit('llm-relay-server/src/main.rs')
        self.files = {p: self.put(p, self.rev if p == components.UI_MARKER else p)
                      for p in components.REQUIRED}
        self.pin = dict(schema_version=1, source=self.rev, checkout=self.head,
                        gateway_revision=self.gateway, gateway_sha256=self.put(components.GATEWAY, 'web'),
                        installation='release-1')
        self.receipt = '.release-backups/release-1/installed-components.json'
        self.seal()

    def seal(self):
        self.pin['receipt_sha256'] = self.put(self.receipt, json.dumps(
            dict(signatures_ok=True, source=self.rev, files=self.files)))
        self.put(components.PIN, json.dumps(self.pin))

    def matches(self):
        return components.component_checkout(self.root, self.rev, self.head)

    def test_pin_must_bind_the_exact_components(self):
        self.assertTrue(self.matches())
        for rel in [*self.files, components.GATEWAY, self.receipt, components.PIN]:
            path = self.root / rel
            original = path.read_text()
            path.write_text('changed')
            self.assertFalse(self.matches(), rel)
            path.write_text(original)
        self.assertTrue(self.matches())

    def test_mismatched_sources_and_missing_index(self):
        self.assertFalse(components.component_checkout(self.root, self.rev, self.gateway))
        self.pin['gateway_revision'] = self.rev
        self.seal()
        self.assertFalse(self.matches())
        self.pin['gateway_revision'] = self.gateway
        self.files.pop('UI/dist/index.html')
        self.seal()
        self.assertFalse(self.matches())

    def test_no_pin_can_authorize_a_new_runtime_change(self):
        self.head = self.commit('crates/clawd/src/other.rs')
        self.pin['checkout'] = self.head
        self.seal()
        self.assertFalse(self.matches())

    def test_links_paths_and_permissions_fail_closed(self):
        pin = self.root / components.PIN
        pin.chmod(0o644)
        self.assertFalse(self.matches())
        self.files['UI/dist/../../other'] = self.put('other', 'fixture')
        self.seal()
        self.assertFalse(self.matches())
        del self.files['UI/dist/../../other']
        self.seal()
        file = self.root / components.CORE
        original = file.with_suffix('.real')
        file.rename(original)
        file.symlink_to(original)
        self.assertFalse(self.matches())
        pin.unlink()
        self.assertFalse(self.matches())
