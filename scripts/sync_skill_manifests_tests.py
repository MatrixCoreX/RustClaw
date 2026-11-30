import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

import sync_skill_manifests as sync


class RuntimeFilesTests(unittest.TestCase):
    def test_connection_identity_is_declared_only_for_llm_capable_packages(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            skill = sync.CargoSkill("fixture", source, "fixture", "fixture")
            expected = {"APP_SELECTED_LLM_VENDOR", "APP_SELECTED_LLM_PROVIDER_TYPE", "APP_SELECTED_LLM_HOSTED_RELAY"}
            self.assertNotIn("APP_SELECTED_LLM_HOSTED_RELAY", sync.runtime_environment_allowlist(skill, {"capabilities": ["llm"]}))
            (source / "skill.toml").write_text('[run]\nenvironment_allowlist = ["APP_SELECTED_LLM_HOSTED_RELAY", "UNREVIEWED_METADATA"]\n')
            self.assertTrue(expected <= set(sync.runtime_environment_allowlist(skill, {"capabilities": ["llm"]})))
            self.assertTrue(expected.isdisjoint(sync.runtime_environment_allowlist(skill, {"capabilities": ["fs.read"]})))
            self.assertNotIn("UNREVIEWED_METADATA", sync.runtime_environment_allowlist(skill, {"capabilities": ["llm"]}))

    def test_sync_preserves_package_owned_assets_without_a_host_skill_list(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.0.0"\n')
            source = root / "fixture"
            source.mkdir()
            skill = sync.CargoSkill("fixture", source, "fixture", "fixture")
            entry = {"name": "fixture", "kind": "runner"}
            def render(_skill, _entry, version):
                return sync.MARKER + f'\n[package]\nversion = "{version}"\n\n[build]\nlifecycle_scripts = false\n'

            app = '\n[aipp.workbench]\nschema_version = 1\n\n[[aipp.workbench.fields]]\nkey = "input"\n'
            files = [{"source": "helper.js", "destination": "runtime/assets/helper.js"}]
            path = source / "skill.toml"
            path.write_text(render(skill, entry, "1.0.1") + "runtime_files = " + sync.toml_literal(files) + "\n" + app)
            with patch.object(sync, "ROOT", root), patch.object(sync, "render_manifest", side_effect=render):
                sync.sync_manifests({"fixture": skill}, [entry], check=False)
                package = tomllib.loads(path.read_text())
                self.assertEqual(package["build"]["runtime_files"], files)
                self.assertEqual(package["package"]["version"], "1.0.1")
                self.assertEqual(package["aipp"], tomllib.loads(app)["aipp"])
                self.assertEqual(sync.sync_manifests({"fixture": skill}, [entry], check=True), 0)


if __name__ == "__main__":
    unittest.main()
