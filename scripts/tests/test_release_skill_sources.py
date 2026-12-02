import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from stage_release_skill_sources import copy_tracked_source, stage_sources


class ReleaseSkillSourcesTests(unittest.TestCase):
    def test_tracked_sources_and_lockfiles_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            source = root / "optional_skills/fixture"
            source.mkdir(parents=True)
            for name in ("skill.toml", "package-lock.json", "main.mjs"):
                (source / name).write_text("fixture\n")
            subprocess.run(["git", "-C", str(root), "add", "optional_skills"], check=True)
            (source / "untracked-secret.txt").write_text("not-for-release\n")
            (source / "node_modules").mkdir()
            (source / "node_modules/cache").write_text("cache\n")
            stage = root / "stage"
            self.assertEqual(copy_tracked_source(root, source, stage, "package-lock.json"), 3)
            staged = stage / "optional_skills/fixture"
            self.assertTrue((staged / "main.mjs").is_file())
            self.assertFalse((staged / "untracked-secret.txt").exists())
            self.assertFalse((staged / "node_modules").exists())
            with self.assertRaisesRegex(ValueError, "contract_missing"):
                copy_tracked_source(root, source, stage, "missing.lock")

    def test_platform_packages_contain_source_and_manifest_without_core_source(self):
        for target in ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin", "aarch64-apple-darwin"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as directory:
                stage = Path(directory)
                count = stage_sources(ROOT, stage, target)
                self.assertGreater(count, 0)
                self.assertEqual(len(list(stage.glob("optional_skills/*/skill.toml"))), count)
                self.assertTrue(list(stage.glob("optional_skills/*/src/*")))
                self.assertFalse((stage / "crates/clawd").exists())
                self.assertFalse((stage / "data").exists())
                self.assertFalse(list(stage.rglob("node_modules")))

    def test_package_script_stages_sources_before_archive(self):
        source = (ROOT / "package-release.sh").read_text()
        self.assertLess(source.index("stage_release_skill_sources.py"), source.index('tar -czf "$OUT"'))

    def test_compact_pi_updates_carry_python_skills_that_need_no_wheels(self):
        with tempfile.TemporaryDirectory() as directory:
            stage = Path(directory)
            stage_sources(ROOT, stage, "aarch64-unknown-linux-gnu", compact_update=True)
            optional = stage / "optional_skills"
            office = optional / "feishu_office"
            self.assertTrue((office / "skill.toml").is_file())
            self.assertTrue((office / "requirements.lock").is_file())
            self.assertTrue((office / "src/meeting_drafts.py").is_file())
            self.assertFalse((optional / "local_asr").exists())
            self.assertFalse((optional / "media_download").exists())
            self.assertFalse((stage / "data").exists())

    def test_news_app_accepts_canonical_and_recorded_fetch_actions(self):
        manifest = tomllib.loads((ROOT / "crates/skills/rss_fetch/skill.toml").read_text())
        refs = set(manifest["aipp"]["edition_action_refs"])
        for action in ("news", "latest", "fetch", "preview_category"):
            for producer in ("rss", "rss_fetch"):
                self.assertIn(f"{producer}.{action}", refs)
        self.assertTrue({"rss.latest_news", "rss.fetch_feed"} <= refs)
        self.assertTrue({"rss.list_categories", "rss.source_health"}.isdisjoint(refs))

    def test_local_asr_heavy_dependencies_are_isolated(self):
        media_requirements = (ROOT / "optional_skills/media_download/requirements.in").read_text().lower()
        local_asr_requirements = (ROOT / "optional_skills/local_asr/requirements.in").read_text().lower()
        for dependency in ("funasr", "modelscope", "torch", "torchaudio"):
            self.assertNotIn(dependency, media_requirements)
            self.assertIn(dependency, local_asr_requirements)
        registry = tomllib.loads((ROOT / "configs/skills_registry.toml").read_text())
        local_asr = next(item for item in registry["skills"] if item["name"] == "local_asr")
        self.assertEqual(local_asr["install_mode"], "on_demand")
        transcribe = next(
            item
            for item in local_asr["planner_capabilities"]
            if item["name"] == "local_asr.transcribe"
        )
        self.assertEqual(transcribe["resource_request"]["class"], "local_model")


if __name__ == "__main__":
    unittest.main()
