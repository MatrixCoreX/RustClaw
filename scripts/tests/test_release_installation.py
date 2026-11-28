"""Release-only installation and native binary admission regressions."""

import importlib.util
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("release_binary", ROOT / "scripts/verify_release_binary.py")
binary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(binary)


class ReleaseInstallationTests(unittest.TestCase):
    def test_release_asset_parts_round_trip_and_rejects_tampering(self):
        tool = ROOT / "scripts/release_asset_parts.py"
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            payload = bytes(range(251)) * 17
            source = root / "fixture.tar.gz"
            source.write_bytes(payload)
            split = subprocess.run(
                [sys.executable, str(tool), "split", str(root), "--max-bytes", "1024"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(split.returncode, 0, split.stdout + split.stderr)
            self.assertFalse(source.exists())
            manifest = root / "fixture.tar.gz.parts.json"
            self.assertTrue(manifest.is_file())
            assembled = subprocess.run(
                [
                    sys.executable,
                    str(tool),
                    "assemble",
                    str(manifest),
                    "--root",
                    str(root),
                    "--output",
                    str(source),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(assembled.returncode, 0, assembled.stdout + assembled.stderr)
            self.assertEqual(source.read_bytes(), payload)
            self.assertEqual(hashlib.sha256(source.read_bytes()).hexdigest(), hashlib.sha256(payload).hexdigest())

            source.unlink()
            first_part = root / "fixture.tar.gz.part000"
            first_part.write_bytes(first_part.read_bytes() + b"tampered")
            rejected = subprocess.run(
                [sys.executable, str(tool), "assemble", str(manifest), "--root", str(root)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(rejected.returncode, 0)

    def test_native_architectures_and_cross_target_rejection(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "program"
            for target, (kind, machine) in binary.TARGETS.items():
                header = bytearray(32)
                if kind == "elf":
                    header[:6] = b"\x7fELF\x02\x01"
                    header[18:20] = machine.to_bytes(2, "little")
                else:
                    header[:4] = b"\xcf\xfa\xed\xfe"
                    struct.pack_into("<I", header, 4, machine)
                path.write_bytes(header)
                binary.verify_binary(path, target)
                for other in binary.TARGETS:
                    if other != target:
                        with self.assertRaises(ValueError):
                            binary.verify_binary(path, other)
            for invalid in (b"", b"#!/bin/sh\nexit 0", b"\x7fELF\x01\x01" + bytes(26)):
                path.write_bytes(invalid)
                with self.assertRaises(ValueError):
                    binary.verify_binary(path, "x86_64-unknown-linux-gnu")

    def test_installer_has_no_build_entrypoint(self):
        source = (ROOT / "install-agent-cmd.sh").read_text()
        for forbidden in ("cargo build", "npm run build", "npm install", "ensure_build()", "install_pinned_rustup.sh"):
            self.assertNotIn(forbidden, source)
        for flag in ("--build", "--force-build"):
            result = subprocess.run(["bash", str(ROOT / "install-agent-cmd.sh"), flag], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertIn("Compilation is not an installation step", result.stdout)

    def test_release_deployment_is_prebuilt_and_keeps_one_rollback(self):
        deploy_source = (ROOT / "deploy-github-release.sh").read_text()
        bootstrap_source = (ROOT / "install-latest-release.sh").read_text()
        for source in (deploy_source, bootstrap_source):
            for forbidden in ("cargo build", "npm install", "npm run build", "vite build"):
                self.assertNotIn(forbidden, source)
        self.assertIn("KEEP_BACKUPS=1", deploy_source)
        self.assertIn('rm -rf "$WORK_DIR"', deploy_source)
        self.assertIn('rm -rf "$PACKAGE_STAGE_DIR"', deploy_source)
        self.assertIn(
            '${resource_skipped_skills[@]+"${resource_skipped_skills[@]}"}',
            deploy_source,
        )
        self.assertNotIn(
            'for skill_name in "${resource_skipped_skills[@]}"; do',
            deploy_source,
        )

    def test_release_package_contains_runtime_assets_without_build_caches(self):
        package_source = (ROOT / "package-release.sh").read_text()
        self.assertIn('cp -R "$SCRIPT_DIR/UI/dist" "$STAGE_PROJECT_DIR/UI/dist"', package_source)
        self.assertIn('mkdir -p "$STAGE_PROJECT_DIR/target/release"', package_source)
        self.assertIn('mkdir -p "$STAGE_PROJECT_DIR/prebuilt/skill-packages"', package_source)
        self.assertIn("bundled-skill-bootstrap-v1.json", package_source)
        for forbidden in (
            'copy_if_exists "UI/src"',
            'copy_if_exists "UI/node_modules"',
            'copy_if_exists "target"',
            'copy_if_exists "crates"',
        ):
            self.assertNotIn(forbidden, package_source)

    def test_owned_archive_cleanup_is_after_admission_before_backup(self):
        source = (ROOT / "deploy-github-release.sh").read_text()
        cleanup = source.index('rm -f -- "$ARCHIVE_PATH"')
        for admission in (
            'release_signature=verified',
            'release_checksum=verified',
            'python3 - "$ARCHIVE_PATH" "$EXTRACT_DIR"',
            'release_package_version_manifest_mismatch',
            'python3 "$SCRIPT_DIR/scripts/verify_release_binary.py"',
        ):
            self.assertLess(source.index(admission), cleanup)
        self.assertLess(cleanup, source.index('MANAGED_PATHS_FILE="$WORK_DIR/managed-paths.txt"'))
        guard = source[source.rfind('if [[', 0, cleanup):cleanup]
        self.assertIn('-z "$LOCAL_RELEASE_DIR"', guard)
        self.assertIn('"$ARCHIVE_PATH" == "$WORK_DIR/$ARCHIVE_NAME"', guard)
        self.assertIn('-f "$ARCHIVE_PATH" && ! -L "$ARCHIVE_PATH"', guard)
        self.assertEqual(source.count('rm -f -- "$ARCHIVE_PATH"'), 1)

    def test_missing_assets_fail_before_installing_links(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            for name in ("shell_compat.sh", "product_identity.sh", "verify_release_binary.py"):
                shutil.copyfile(ROOT / "scripts" / name, root / "scripts" / name)
            shutil.copyfile(ROOT / "install-agent-cmd.sh", root / "install-agent-cmd.sh")
            shutil.copyfile(ROOT / "agentctl", root / "agentctl")
            env = {**os.environ, "APP_PRODUCT_IDENTITY_CONFIG": str(ROOT / "configs/product_identity.toml")}
            destination = root / "commands"
            command = ["bash", str(root / "install-agent-cmd.sh"), "--user", "--dir", str(destination)]
            result = subprocess.run(command, env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Release binaries are missing", result.stderr)
            self.assertFalse(destination.exists())
            release = root / "target/release"
            release.mkdir(parents=True)
            target = subprocess.check_output(
                ["bash", "-c", 'source scripts/shell_compat.sh; host_rust_target'],
                cwd=ROOT, env=env, text=True,
            ).strip()
            kind, machine = binary.TARGETS[target]
            header = bytearray(32)
            if kind == "elf":
                header[:6] = b"\x7fELF\x02\x01"
                header[18:20] = machine.to_bytes(2, "little")
            else:
                header[:4] = b"\xcf\xfa\xed\xfe"
                struct.pack_into("<I", header, 4, machine)
            for name in ("clawd", "webd", "clawcli"):
                (release / name).write_bytes(header)
                (release / name).chmod(0o755)
            result = subprocess.run(command, env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Release UI assets are missing", result.stderr)
            self.assertFalse(destination.exists())
            (root / "UI/dist").mkdir(parents=True)
            (root / "UI/dist/index.html").write_text("<!doctype html><title>fixture</title>")
            result = subprocess.run(command, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue((destination / "agentctl").is_symlink())
            self.assertTrue((destination / "clawcli").is_symlink())

    def test_release_workflows_prepare_packaged_browser_assets(self):
        for name in ("ubuntu-x86_64-release.yml", "pi-aarch64-release.yml", "macos-arm64-release-artifact.yml"):
            source = (ROOT / ".github/workflows" / name).read_text()
            self.assertIn("npm ci --ignore-scripts --prefix crates/skills/browser_web", source)
        wheels = (ROOT / ".github/workflows/release-python-wheels.yml").read_text()
        self.assertIn("AGENT_TOOLSDIRECTORY: /opt/agent-python-toolcache", wheels)
        self.assertIn('git config --global --add safe.directory "$GITHUB_WORKSPACE"', wheels)

    def test_macos_release_is_full_and_embedded_in_desktop_installer(self):
        workflow = (ROOT / ".github/workflows/macos-arm64-release-artifact.yml").read_text()
        self.assertIn('APP_PRECOMPILE_ALL_BUNDLED_SKILLS: "1"', workflow)
        self.assertIn("APP_RELEASE_INSTALL_ALL_BUNDLED_SKILLS=1", workflow)
        self.assertIn("APP_RELEASE_PYTHON_RUNTIME_ROOT", workflow)
        self.assertIn("Prepare relocatable macOS Python runtime", workflow)
        self.assertIn("python-build-standalone/releases/download/20260929", workflow)
        self.assertIn("d66c67f16148c7454b1509c32747175f7669c8b8e105b97b92a0000d66af6e6e", workflow)
        self.assertIn("73b503a2d3f47f0601265d7936744b77dc4ee75d2a3e88a470594a014dcf6822", workflow)
        self.assertNotIn('python_runtime_root="${pythonLocation:', workflow)
        self.assertIn("APP_RELEASE_NODE_RUNTIME_ROOT", workflow)
        self.assertIn("APP_RELEASE_HOST_TOOLS_ROOT", workflow)
        self.assertIn("bundle_macos_skill_dependencies.py", workflow)
        self.assertIn("WHISPER_SOURCE_COMMIT: 306c88f4d1286aec1bf96e544632897886af5501", workflow)
        self.assertIn("brew install cmake nasm pkgconf meson ninja tesseract git", workflow)
        self.assertIn('bash scripts/build_macos_media_tools.sh "$portable_media"', workflow)
        self.assertIn('--ffmpeg "$portable_media/bin/ffmpeg"', workflow)
        self.assertIn('--ffprobe "$portable_media/bin/ffprobe"', workflow)
        self.assertIn('--minimum-macos-version "$MACOSX_DEPLOYMENT_TARGET"', workflow)
        self.assertNotIn('$(brew --prefix ffmpeg)', workflow)
        self.assertNotIn("brew install ffmpeg tesseract git whisper-cpp", workflow)
        self.assertIn("-DBUILD_SHARED_LIBS=OFF", workflow)
        self.assertIn("-DGGML_BACKEND_DL=OFF", workflow)
        self.assertIn("-DGGML_BLAS=OFF", workflow)
        self.assertIn("-DGGML_METAL=OFF", workflow)
        self.assertIn("-DGGML_OPENMP=OFF", workflow)
        self.assertIn("--whisper-cli \"${whisper_cli}\"", workflow)
        self.assertIn("whisper-cli retained a Homebrew runtime dependency", workflow)
        bundler = (ROOT / "scripts/bundle_macos_skill_dependencies.py").read_text()
        self.assertNotIn('"codesign", "--force", "--deep"', bundler)
        self.assertIn('"chromium": "system_browser_required"', bundler)
        self.assertIn('with_name("macos-system-browser.sh")', bundler)
        self.assertNotIn('root / "chromium/Chromium.app"', bundler)
        self.assertNotIn('playwright install chromium', workflow)
        self.assertIn("APP_DESKTOP_BOOTSTRAP_PYTHON_ROOT", workflow)
        self.assertIn("APP_DESKTOP_RUNTIME_BUNDLE_DIR", workflow)
        self.assertIn("embedded-runtime/bundle.json", workflow)
        self.assertIn('/usr/bin/say -o "${speech_fixture}"', workflow)
        self.assertIn('-i "${speech_fixture}" -ar 16000 -ac 1 -c:a pcm_s16le', workflow)
        self.assertNotIn("anullsrc", workflow)
        self.assertIn('-f "${media_fixture}" -nt --no-gpu', workflow)
        self.assertIn('--bundles app', workflow)
        self.assertIn('build-macos-dmg.sh "${app}" "${dmg}"', workflow)
        macos_dmg = (ROOT / "desktop/scripts/build-macos-dmg.sh").read_text()
        self.assertIn('source "${REPO_ROOT}/scripts/product_identity.sh"', macos_dmg)
        self.assertIn('-volname "$APP_DISPLAY_NAME"', macos_dmg)
        self.assertIn('hdiutil verify "$OUTPUT_DMG"', macos_dmg)
        self.assertIn('APP_DMG_CREATE_ATTEMPTS', macos_dmg)
        self.assertIn('for ((attempt = 1; attempt <= DMG_CREATE_ATTEMPTS; attempt++))', macos_dmg)
        self.assertIn('rm -f "$OUTPUT_DMG" "$OUTPUT_DMG".*', macos_dmg)
        macos_pkg = (ROOT / "desktop/scripts/build-macos-pkg.sh").read_text()
        self.assertIn('agent-desktop.app.zip', macos_pkg)
        self.assertIn('--scripts "${SCRIPTS_DIR}"', macos_pkg)
        self.assertNotIn('--install-location /Applications', macos_pkg)
        self.assertIn('--root "${PAYLOAD_ROOT}"', macos_pkg)
        self.assertNotIn('--component "${APP_BUNDLE}"', macos_pkg)
        macos_postinstall = (ROOT / "desktop/scripts/macos-pkg-postinstall.sh").read_text()
        self.assertIn('/usr/bin/codesign --verify --deep --strict "$CANDIDATE"', macos_postinstall)
        self.assertIn('Contents/Resources/embedded-runtime/bundle.json', macos_postinstall)
        self.assertIn('/bin/mv "$BACKUP" "$DESTINATION"', macos_postinstall)
        self.assertIn("Free transient build space before install smoke", workflow)
        self.assertIn("rm -rf target desktop/target release-wheel-bundles", workflow)
        self.assertIn('sudo rm -rf "${installed_app}" "${app_data}"', workflow)
        self.assertIn('[[ -n "${state_fingerprint}"', workflow)
        self.assertNotIn('python3 - "${state_file}" <<\'PY\'', workflow)
        package = (ROOT / "package-release.sh").read_text()
        self.assertIn('*-linux-*|*-apple-darwin', package)
        self.assertNotIn("supported only by Linux Release packages", package)
        self.assertIn("set -- $pattern", package)
        self.assertNotIn("local files=( $pattern )", package)
        self.assertIn("prebuilt/toolchains/python", package)
        self.assertIn("prebuilt/toolchains/node", package)
        self.assertIn("prebuilt/toolchains/host", package)
        launcher = (ROOT / "start-all-bin.sh").read_text()
        self.assertIn("prebuilt/toolchains/python/bin/python3", launcher)
        self.assertIn("prebuilt/toolchains/node/bin", launcher)
        self.assertIn("prebuilt/toolchains/host/bin", launcher)
        self.assertIn('read_telegram_configured()', launcher)
        self.assertIn('Telegram is enabled but not configured; skipping telegramd startup.', launcher)
        self.assertIn('"$("$SKILL_RECEIPT_CLI" receipt-verify', launcher)
        self.assertNotIn('"$($SKILL_RECEIPT_CLI receipt-verify', launcher)
        desktop_runtime = (ROOT / "desktop/src/bundled_runtime.rs").read_text()
        self.assertIn("executable_fingerprint", desktop_runtime)
        self.assertIn('.arg("--force")', desktop_runtime)

    def test_verified_macos_artifacts_publish_without_local_download(self):
        workflow = (ROOT / ".github/workflows/publish-macos-release-artifact.yml").read_text()
        self.assertIn("source_run_id:", workflow)
        self.assertIn("source_ref:", workflow)
        self.assertIn("release_version:", workflow)
        self.assertIn("actions: read", workflow)
        self.assertIn("contents: write", workflow)
        self.assertIn("run_conclusion", workflow)
        self.assertIn("run_head_sha", workflow)
        self.assertIn("macos-arm64-release-artifact.yml", workflow)
        self.assertIn("actions/download-artifact@", workflow)
        self.assertIn("run-id: ${{ inputs.source_run_id }}", workflow)
        self.assertIn("sha256sum -c", workflow)
        self.assertIn("release_asset_parts.py split", workflow)
        self.assertIn("--max-bytes 1900000000", workflow)
        self.assertIn('gh release create "${RELEASE_TAG}"', workflow)
        self.assertIn('gh release upload "${RELEASE_TAG}"', workflow)

        cleanup = (ROOT / ".github/workflows/cleanup-old-releases.yml").read_text()
        self.assertIn('cleanup-platform-releases.sh "macos-aarch64-"', cleanup)
        self.assertIn('cleanup-platform-releases.sh "macos-x86_64-"', cleanup)

    def test_public_bootstrap_uses_overwrite_reconciliation(self):
        source = (ROOT / "install-latest-release.sh").read_text()
        invocation = 'bash "$BOOTSTRAP/deploy-github-release.sh" --root "$ROOT_DIR" --force "$restart_option"'
        self.assertIn(invocation, source)
        self.assertIn("scripts/release_disk_capacity.py", source)

    def test_macos_publisher_keeps_pkg_and_checksum_in_upload_set(self):
        workflow = (ROOT / ".github/workflows/publish-macos-release-artifact.yml").read_text()
        self.assertIn('packages=(dist-release/*.pkg)', workflow)
        self.assertIn('[[ "${#packages[@]}" -eq 1 ]]', workflow)
        self.assertIn('find dist-release -maxdepth 1 -type f -print0', workflow)
        self.assertNotIn('website-only', workflow)
        self.assertIn('PKG, DMG and app ZIP', workflow)
        tool = ROOT / "scripts/release_asset_parts.py"
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / "fixture-installer.pkg"
            payload = bytes(range(251)) * 17
            digest = hashlib.sha256(payload).hexdigest()
            package.write_bytes(payload)
            checksum = root / f"{package.name}.sha256"
            checksum.write_text(f"{digest}  {package.name}\n")
            self.assertEqual({p.name for p in root.iterdir()}, {package.name, checksum.name})
            split = subprocess.run(
                [sys.executable, str(tool), "split", str(root), "--max-bytes", "1024"],
                capture_output=True, text=True,
            )
            self.assertEqual(split.returncode, 0, split.stdout + split.stderr)
            assets = {p.name for p in root.iterdir() if p.is_file()}
            manifest = root / f"{package.name}.parts.json"
            self.assertIn(manifest.name, assets)
            self.assertIn(checksum.name, assets)
            metadata = json.loads(manifest.read_text())
            self.assertEqual(metadata["sha256"], digest)
            self.assertTrue(all(part["name"] in assets for part in metadata["parts"]))
            assembled = subprocess.run(
                [sys.executable, str(tool), "assemble", str(manifest), "--root", str(root)],
                capture_output=True, text=True,
            )
            self.assertEqual(assembled.returncode, 0, assembled.stdout + assembled.stderr)
            self.assertEqual(package.read_bytes(), payload)
            self.assertEqual(checksum.read_text().split()[0], hashlib.sha256(package.read_bytes()).hexdigest())

    def test_package_includes_bridge_local_runtime_dependencies(self):
        package_source = (ROOT / "package-release.sh").read_text()
        bridge = ROOT / "services/wa-web-bridge"
        pending = [bridge / "index.js"]
        visited = set()
        while pending:
            module = pending.pop()
            if module in visited:
                continue
            visited.add(module)
            relative = module.relative_to(ROOT).as_posix()
            self.assertTrue(module.is_file(), relative)
            self.assertIn(f'copy_if_exists "{relative}"', package_source)
            for dependency in re.findall(r'require\(["\'](\./[^"\']+)["\']\)', module.read_text()):
                pending.append(module.parent / dependency)
        self.assertIn(bridge / "media-preflight.js", visited)

    def test_package_excludes_skill_build_cache_before_receipt_pruning(self):
        package_source = (ROOT / "package-release.sh").read_text()
        cache_cleanup = 'rm -rf "$STAGE_PROJECT_DIR/prebuilt/skill-packages/cache"'
        receipt_prune = 'prune_staged_receipt_versions "$STAGE_PROJECT_DIR/prebuilt/skill-packages"'
        self.assertIn(cache_cleanup, package_source)
        self.assertLess(package_source.index(cache_cleanup), package_source.index(receipt_prune))

    def test_updater_detects_all_native_platforms_without_building(self):
        import tomllib
        identity = tomllib.loads((ROOT / "configs/product_identity.toml").read_text())
        artifact_id = identity["release_artifact_id"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "bin").mkdir()
            uname = root / "bin/uname"
            uname.write_text('#!/bin/sh\ncase "$1" in -s) echo "$MOCK_OS";; -m) echo "$MOCK_ARCH";; esac\n')
            uname.chmod(0o755)
            cases = (("Linux", "x86_64", "ubuntu-x86_64"), ("Linux", "aarch64", "pi-aarch64"),
                     ("Darwin", "x86_64", "macos-x86_64"), ("Darwin", "arm64", "macos-aarch64"))
            metadata = root / "releases.json"
            for system, arch, flavor in cases:
                archive = f"{artifact_id}-{flavor}-test.tar.gz"
                metadata.write_text(json.dumps([{"tag_name": f"{flavor}-test", "draft": False,
                    "prerelease": False, "assets": [{"name": archive + suffix,
                        "browser_download_url": "https://example.invalid/" + archive + suffix}
                        for suffix in ("", ".sha256", ".spdx.json", ".manifest.json", ".manifest.json.sig")]}]))
                env = {**os.environ, "PATH": str(root / "bin") + os.pathsep + os.environ["PATH"],
                       "MOCK_OS": system, "MOCK_ARCH": arch, "APP_RELEASES_JSON_FILE": str(metadata)}
                result = subprocess.run(["bash", str(ROOT / "deploy-github-release.sh"),
                    "--root", str(root / "runtime"), "--check-only"], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn(f"release_tag={flavor}-test", result.stdout)


if __name__ == "__main__":
    unittest.main()
