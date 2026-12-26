"""Offline contracts for portable media builds; native execution is CI-only."""
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("media_bundle", ROOT / "scripts/bundle_macos_skill_dependencies.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class MediaPortabilityTest(unittest.TestCase):
    def test_modern_minos_and_legacy_version_ignore_unrelated_dylinker_versions(self):
        output = """Load command 0
          cmd LC_BUILD_VERSION
          minos 13.0
          sdk 15.4
        Load command 1
          cmd LC_SOURCE_VERSION
          version 1115.7.3
        Load command 2
          cmd LC_VERSION_MIN_MACOSX
          version 12.3
          sdk 13.1
        """
        self.assertEqual(module.media_deployment_versions(output), [(13, 0, 0), (12, 3, 0)])

    def test_newer_or_absent_deployment_metadata_is_rejected(self):
        for output in ("Load command 0\n cmd LC_BUILD_VERSION\n minos 14.0\n", ""):
            with self.subTest(output=output), patch.object(module, "run", return_value=output):
                with self.assertRaisesRegex(ValueError, "deployment_target_invalid"):
                    module.verify_media_tool_portability(Path("ffmpeg"), "13.0")

    def test_only_system_libraries_are_allowed_after_static_source_build(self):
        def output(*args):
            if args[1] == "-l":
                return "Load command 0\n cmd LC_BUILD_VERSION\n minos 13.0\n"
            return "ffmpeg:\n /usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\n"
        with patch.object(module, "run", side_effect=output):
            module.verify_media_tool_portability(Path("ffmpeg"), "13.0")
        with patch.object(module, "run", side_effect=output), patch.object(module, "linked_libraries", return_value=["@rpath/libavdevice.dylib"]):
            with self.assertRaisesRegex(ValueError, "external_dependency"):
                module.verify_media_tool_portability(Path("ffmpeg"), "13.0")

    def test_media_build_isolates_meson_from_system_python(self):
        builder = (ROOT / "scripts/build_macos_media_tools.sh").read_text()
        for job in ("media-session-portability-ci", "macos-arm64-release-artifact"):
            workflow = (ROOT / f".github/workflows/{job}.yml").read_text()
            self.assertNotRegex(workflow, r"brew install [^\n]*\bmeson\b")
            self.assertIn("actions/setup-python@", workflow)
        self.assertIn('python3 -m venv "$work/meson-env"', builder)
        self.assertIn("--require-hashes", builder)
        self.assertRegex(builder, r"meson==[0-9.]+ --hash=sha256:[0-9a-f]{64}")
        for command in ("setup", "compile", "install"):
            self.assertIn(f'"$meson" {command} ', builder)

    def test_intel_build_uses_the_recognizer_without_training_tool_dependencies(self):
        workflow = (ROOT / ".github/workflows/macos-arm64-release-artifact.yml").read_text()
        ocr = (ROOT / "scripts/build_macos_ocr.sh").read_text()
        self.assertIn('bash scripts/build_macos_ocr.sh', workflow)
        self.assertIn("if: inputs.architecture == 'x86_64'", workflow)
        self.assertIn("brew install cmake nasm pkgconf ninja leptonica git", ocr)
        self.assertNotRegex(ocr, r"brew install [^\n]*\b(tesseract|python[^ ]*)\b")
        self.assertIn("-DBUILD_TRAINING_TOOLS=OFF", ocr)
        self.assertIn("-DENABLE_NATIVE=OFF", ocr)
        for asset in ("tesseract.tar.gz", "eng.traineddata", "osd.traineddata", "eurotext.tif"):
            self.assertRegex(ocr, rf'fetch_checked "{asset}" [0-9a-f]{{64}} ')
        self.assertLess(ocr.index('shasum -a 256 -c -'), ocr.index('tar -xzf'))
        self.assertIn('tesseract" "$work/eurotext.tif" stdout -l eng', ocr)
        self.assertIn('--tesseract "$ocr_prefix/bin/tesseract"', workflow)
        self.assertIn('--tessdata "$ocr_prefix/share/tessdata"', workflow)
        self.assertIn('--chi-sim "${dependency_downloads}/chi_sim.traineddata"', workflow)
        self.assertIn('if [[ "$PACKAGE_ARCH" == aarch64 ]]', workflow)
        apple = workflow.split('if [[ "$PACKAGE_ARCH" == aarch64 ]]', 1)[1].split("else", 1)[0]
        self.assertIn("brew install cmake nasm pkgconf ninja tesseract git", apple)
        self.assertIn('ocr_prefix="$(brew --prefix tesseract)"', apple)
        self.assertEqual(workflow.count("brew install cmake nasm pkgconf ninja tesseract git"), 1)

    def test_ocr_builder_refuses_work_outside_native_ci(self):
        result = subprocess.run(["bash", str(ROOT / "scripts/build_macos_ocr.sh")],
                                env={"PATH": os.defpath}, capture_output=True, text=True)
        self.assertEqual(result.returncode, 64)
        self.assertIn("macos_ocr_requires_native_ci", result.stderr)

    def test_untrusted_ocr_archive_is_rejected_before_installing_dependencies(self):
        # Only exercise download validation, never start a native build here.
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(
                ["bash", "-c", """
                    uname() { echo Darwin; }
                    curl() {
                        while [[ "$1" != --output ]]; do shift; done
                        printf invalid > "$2"
                    }
                    brew() { touch "$RUNNER_TEMP/brew-called"; return 1; }
                    source "$1" "$RUNNER_TEMP/output"
                """, "test", str(ROOT / "scripts/build_macos_ocr.sh")],
                env={"PATH": os.defpath, "GITHUB_ACTIONS": "true", "RUNNER_TEMP": tmp,
                     "MACOSX_DEPLOYMENT_TARGET": "13.0"},
                capture_output=True, text=True, timeout=10,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("tesseract.tar.gz: FAILED", result.stdout)
            self.assertEqual(list(Path(tmp).iterdir()), [])

    def test_release_uses_pinned_ci_source_build_instead_of_ffmpeg_bottles(self):
        workflow = (ROOT / ".github/workflows/macos-arm64-release-artifact.yml").read_text()
        self.assertIn("bash scripts/build_macos_media_tools.sh", workflow)
        self.assertNotIn('$(brew --prefix ffmpeg)', workflow)
        self.assertIn('--minimum-macos-version "$MACOSX_DEPLOYMENT_TARGET"', workflow)
        builder = (ROOT / "scripts/build_macos_media_tools.sh").read_text()
        self.assertIn('"${GITHUB_ACTIONS:-}" == true', builder)
        self.assertIn("verify_media_tool_portability", builder)
        self.assertIn("--enable-libx264", builder)
        self.assertIn("--enable-libdav1d", builder)
        self.assertIn("--enable-libmp3lame", builder)
        self.assertIn("--enable-securetransport", builder)
        self.assertIn("--extra-libs=-liconv", builder)
        self.assertIn("--disable-autodetect", builder)


if __name__ == "__main__":
    unittest.main()
