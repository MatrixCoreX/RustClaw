#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEPLOY_SCRIPT="$ROOT_DIR/deploy-github-release.sh"
# shellcheck source=/dev/null
source "$ROOT_DIR/scripts/product_identity.sh"
TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT
SIGNING_KEY="$TMP_ROOT/release-signing-key"
ALLOWED_SIGNERS="$TMP_ROOT/release-allowed-signers"
ssh-keygen -q -t ed25519 -N '' -f "$SIGNING_KEY"
printf 'release %s %s\n' "$(awk '{print $1}' "$SIGNING_KEY.pub")" "$(awk '{print $2}' "$SIGNING_KEY.pub")" > "$ALLOWED_SIGNERS"
export APP_RELEASE_ALLOWED_SIGNERS_FILE="$ALLOWED_SIGNERS"
export APP_RELEASE_MANIFEST_TOOL="$ROOT_DIR/scripts/security/release_manifest.py"

create_release_evidence() {
  local archive="$1"
  local version="$2"
  local target="${3:-x86_64-unknown-linux-gnu}"
  printf '%s\n' '{"SPDXID":"SPDXRef-DOCUMENT","dataLicense":"CC0-1.0","name":"test","spdxVersion":"SPDX-2.3"}' > "$archive.spdx.json"
  python3 "$ROOT_DIR/scripts/security/release_manifest.py" create \
    --artifact "$archive" \
    --sbom "$archive.spdx.json" \
    --output "$archive.manifest.json" \
    --version "$version" \
    --commit "${4:-0123456789abcdef0123456789abcdef01234567}" \
    --target "$target" \
    --package-root "$APP_RELEASE_ARTIFACT_ID"
  ssh-keygen -q -Y sign -f "$SIGNING_KEY" -n agent-runtime-release "$archive.manifest.json"
}

write_release_metadata() {
  local output="$1"
  local tag="$2"
  local archive="$3"
  local checksum="$4"
  local manifest="$5"
  local signature="$6"
  local sbom="$7"
  python3 - "$output" "$tag" "$archive" "$checksum" "$manifest" "$signature" "$sbom" <<'PY'
import json
from pathlib import Path
import sys

output, tag, archive, checksum, manifest, signature, sbom = sys.argv[1:]
paths = [Path(value).resolve() for value in (archive, checksum, manifest, signature, sbom)]
archive_path = paths[0]
names = [
    archive_path.name,
    f"{archive_path.name}.sha256",
    f"{archive_path.name}.manifest.json",
    f"{archive_path.name}.manifest.json.sig",
    f"{archive_path.name}.spdx.json",
]
assets = [
    {"name": name, "browser_download_url": path.as_uri(), "size": path.stat().st_size if path.exists() else 0}
    for name, path in zip(names, paths, strict=True)
]
Path(output).write_text(
    json.dumps([{"tag_name": tag, "draft": False, "prerelease": False, "assets": assets}]),
    encoding="utf-8",
)
PY
}

PACKAGE_DIR="$TMP_ROOT/package/$APP_RELEASE_ARTIFACT_ID"
mkdir -p \
  "$PACKAGE_DIR/target/release" \
  "$PACKAGE_DIR/configs/channels" \
  "$PACKAGE_DIR/crates/skills/core_fixture" \
  "$PACKAGE_DIR/optional_skills/store_fixture" \
  "$PACKAGE_DIR/data/skill-packages/core_fixture" \
  "$PACKAGE_DIR/prebuilt/skill-packages/store_fixture" \
  "$PACKAGE_DIR/prebuilt/skill-storage/store_fixture/modelscope/model" \
  "$PACKAGE_DIR/prebuilt/toolchains/python/bin" \
  "$PACKAGE_DIR/prebuilt/toolchains/node/bin" \
  "$PACKAGE_DIR/scripts" \
  "$PACKAGE_DIR/services/wa-web-bridge" \
  "$PACKAGE_DIR/pi_app/vendor/cryptoauthlib/build-pyfix/lib" \
  "$PACKAGE_DIR/UI/dist"
cp /bin/true "$PACKAGE_DIR/target/release/clawd"
cp "$(command -v python3)" "$PACKAGE_DIR/prebuilt/toolchains/python/bin/python3"
cat > "$PACKAGE_DIR/prebuilt/toolchains/node/bin/node" <<'SH'
#!/usr/bin/env bash
printf 'v22.0.0\n'
SH
chmod +x "$PACKAGE_DIR/prebuilt/toolchains/node/bin/node"
cat > "$PACKAGE_DIR/target/release/skillctl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
command_name="${1:-}"
case "$command_name" in
  receipt-verify)
    package_root="$2"
    skill_name="$3"
    [[ -f "$package_root/$skill_name/.verified" ]]
    ;;
  install-precompiled|install-local)
    if [[ "${MOCK_SKILLCTL_RESOURCE_FAILURE:-0}" == "1" ]]; then
      printf '%s\n' '{"error":{"code":"install_resource_insufficient","message_key":"skill_sdk.install_resource_insufficient","retryable":false},"ok":false}'
      exit 1
    fi
    package_root="$4"
    mkdir -p "$package_root/store_fixture"
    : > "$package_root/store_fixture/.verified"
    ;;
  *)
    exit 64
    ;;
esac
SH
chmod +x "$PACKAGE_DIR/target/release/skillctl"
printf 'new release readme\n' > "$PACKAGE_DIR/README.md"
printf 'new packaged library\n' > "$PACKAGE_DIR/pi_app/vendor/cryptoauthlib/build-pyfix/lib/libcryptoauth.so"
printf '9.8.7\n' > "$PACKAGE_DIR/VERSION"
printf 'new-default = true\n' > "$PACKAGE_DIR/configs/new-default.toml"
printf 'registry-version = "release"\n' > "$PACKAGE_DIR/configs/skills_registry.toml"
printf 'release-channel = true\n' > "$PACKAGE_DIR/configs/channels/release.toml"
printf 'name = "core_fixture"\n' > "$PACKAGE_DIR/crates/skills/core_fixture/skill.toml"
cat > "$PACKAGE_DIR/optional_skills/store_fixture/skill.toml" <<'TOML'
[package]
name = "store_fixture"
version = "9.8.7"

[build]
adapter = "cargo"
TOML
printf 'release runner source\n' > "$PACKAGE_DIR/optional_skills/store_fixture/runner.txt"
printf 'release receipt\n' > "$PACKAGE_DIR/data/skill-packages/core_fixture/current.json"
printf 'release prebuilt\n' > "$PACKAGE_DIR/prebuilt/skill-packages/store_fixture/current.json"
printf 'model fixture\n' > "$PACKAGE_DIR/prebuilt/skill-storage/store_fixture/modelscope/model/model.pt"
printf '%s\n' '{"install_all_bundled_skills":true,"schema_version":1,"packages":[{"manifest_path":"optional_skills/store_fixture/skill.toml","skill_name":"store_fixture"}]}' \
  > "$PACKAGE_DIR/prebuilt/bundled-skill-bootstrap-v1.json"
cp "$ROOT_DIR/scripts/seed_bundled_skill_storage.py" \
  "$PACKAGE_DIR/scripts/seed_bundled_skill_storage.py"
cp "$ROOT_DIR/scripts/release_backup_retention.py" \
  "$PACKAGE_DIR/scripts/release_backup_retention.py"
cp "$ROOT_DIR/scripts/shell_compat.sh" \
  "$PACKAGE_DIR/scripts/shell_compat.sh"
cp "$ROOT_DIR/configs/product_identity.toml" \
  "$PACKAGE_DIR/configs/product_identity.toml"
cat > "$PACKAGE_DIR/start-all-bin.sh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "${APP_PRODUCT_IDENTITY_CONFIG:-}" > "$MOCK_RESTART_IDENTITY_LOG"
SH
chmod +x "$PACKAGE_DIR/start-all-bin.sh"
printf 'release bridge\n' > "$PACKAGE_DIR/services/wa-web-bridge/index.js"
printf 'release media preflight\n' > "$PACKAGE_DIR/services/wa-web-bridge/media-preflight.js"
printf '<!doctype html><title>release ui</title>\n' > "$PACKAGE_DIR/UI/dist/index.html"

ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-test.tar.gz"
tar -czf "$ARCHIVE" -C "$TMP_ROOT/package" "$APP_RELEASE_ARTIFACT_ID"
ARCHIVE_HASH="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
CHECKSUM="$ARCHIVE.sha256"
printf '%s  %s\n' "$ARCHIVE_HASH" "$(basename "$ARCHIVE")" > "$CHECKSUM"
create_release_evidence "$ARCHIVE" 9.8.7

RELEASES_JSON="$TMP_ROOT/releases.json"
python3 - "$RELEASES_JSON" "$ARCHIVE" "$CHECKSUM" "$ARCHIVE.manifest.json" "$ARCHIVE.manifest.json.sig" "$ARCHIVE.spdx.json" <<'PY'
import json
from pathlib import Path
import sys

output, archive, checksum, manifest, signature, sbom = sys.argv[1:]
archive = Path(archive).resolve()
checksum = Path(checksum).resolve()
manifest = Path(manifest).resolve()
signature = Path(signature).resolve()
sbom = Path(sbom).resolve()
releases = [
    {
        "tag_name": "pi-aarch64-newer-but-wrong-platform",
        "draft": False,
        "prerelease": False,
        "assets": [],
    },
    {
        "tag_name": "ubuntu-x86_64-test",
        "draft": False,
        "prerelease": False,
        "published_at": "2026-01-01T00:00:00Z",
        "assets": [
            {
                "name": archive.name,
                "url": archive.as_uri(),
                "browser_download_url": "file:///api-asset-preference-must-win/archive",
            },
            {
                "name": checksum.name,
                "url": checksum.as_uri(),
                "browser_download_url": "file:///api-asset-preference-must-win/checksum",
            },
            {"name": manifest.name, "url": manifest.as_uri()},
            {"name": signature.name, "url": signature.as_uri()},
            {"name": sbom.name, "url": sbom.as_uri()},
        ],
    },
    {
        "tag_name": "ubuntu-x86_64-newest",
        "draft": False,
        "prerelease": False,
        "published_at": "2026-02-01T00:00:00Z",
        "assets": [
            {"name": archive.name, "url": archive.as_uri()},
            {"name": checksum.name, "url": checksum.as_uri()},
            {"name": manifest.name, "url": manifest.as_uri()},
            {"name": signature.name, "url": signature.as_uri()},
            {"name": sbom.name, "url": sbom.as_uri()},
        ],
    },
]
Path(output).write_text(json.dumps(releases), encoding="utf-8")
PY

RUNTIME="$TMP_ROOT/runtime"
mkdir -p \
  "$RUNTIME/configs" \
  "$RUNTIME/data/skill-packages/store_fixture" \
  "$RUNTIME/data/skill-packages/local_optional" \
  "$RUNTIME/optional_skills/store_fixture" \
  "$RUNTIME/optional_skills/store_fixture.pre-upgrade" \
  "$RUNTIME/prebuilt/toolchains/python/bin" \
  "$RUNTIME/prebuilt/toolchains/node/bin" \
  "$RUNTIME/services/wa-web-bridge" \
  "$RUNTIME/pi_app/vendor/cryptoauthlib/build-pyfix/lib" \
  "$RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib" \
  "$RUNTIME/target/release"
mkdir -p "$RUNTIME/scripts/nl_suite_logs/retained-case"
printf '{"evidence":"retain-fixture"}\n' > "$RUNTIME/scripts/nl_suite_logs/retained-case/final.json"
cp /bin/false "$RUNTIME/target/release/clawd"
cp /bin/false "$RUNTIME/prebuilt/toolchains/python/bin/python3"
cp /bin/false "$RUNTIME/prebuilt/toolchains/node/bin/node"
printf 'stale toolchain file\n' > "$RUNTIME/prebuilt/toolchains/stale.txt"
printf 'local-secret = "preserve"\n' > "$RUNTIME/configs/config.toml"
printf 'registry-version = "stale"\n' > "$RUNTIME/configs/skills_registry.toml"
printf 'old readme\n' > "$RUNTIME/README.md"
printf 'old packaged library\n' > "$RUNTIME/pi_app/vendor/cryptoauthlib/build-pyfix/lib/libcryptoauth.so"
printf 'local native library\n' > "$RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib/libcryptoauth.so"
printf 'local screen config\n' > "$RUNTIME/pi_app/.agent_small_screen_fixture"
printf 'keep local optional\n' > "$RUNTIME/data/skill-packages/local_optional/current.json"
printf '%s\n' '{"version":"1.0.0"}' > "$RUNTIME/data/skill-packages/store_fixture/current.json"
printf 'stale runner source\n' > "$RUNTIME/optional_skills/store_fixture/stale.txt"
cat > "$RUNTIME/optional_skills/store_fixture.pre-upgrade/skill.toml" <<'TOML'
[package]
name = "store_fixture"
version = "8.0.0"

[build]
adapter = "cargo"
TOML
printf 'old bridge\n' > "$RUNTIME/services/wa-web-bridge/index.js"
printf 'keep source test\n' > "$RUNTIME/services/wa-web-bridge/test.js"
printf 'keep channel session\n' > "$RUNTIME/services/wa-web-bridge/session.json"
printf 'ubuntu-x86_64-old\n' > "$RUNTIME/.release-tag"

mkdir "$RUNTIME/.release-deploy.lock"
printf '%s\n' "$$" > "$RUNTIME/.release-deploy.lock/pid"
if APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
  "$DEPLOY_SCRIPT" \
    --root "$RUNTIME" \
    --platform ubuntu-x86_64 \
    --check-only >/dev/null 2>&1; then
  echo "concurrent deployment lock unexpectedly succeeded" >&2
  exit 1
fi
[[ -d "$RUNTIME/.release-deploy.lock" ]]
rm -rf "$RUNTIME/.release-deploy.lock"
mkdir "$RUNTIME/.release-deploy.lock"
printf 'stale\n' > "$RUNTIME/.release-deploy.lock/pid"

CHECK_OUTPUT="$(
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --check-only
)"
grep -Fq 'release_tag=ubuntu-x86_64-newest' <<< "$CHECK_OUTPUT"
grep -Fq 'release_update_status=available' <<< "$CHECK_OUTPUT"
[[ ! -e "$RUNTIME/.release-deploy.lock" ]]


NO_SPACE_RELEASES_JSON="$TMP_ROOT/no-space-releases.json"
python3 - "$RELEASES_JSON" "$NO_SPACE_RELEASES_JSON" "$ARCHIVE" <<'PY_FIXTURE'
import json
from pathlib import Path
import sys

source, destination, archive = map(Path, sys.argv[1:])
data = json.loads(source.read_text())
for release in data:
    for asset in release["assets"]:
        if asset["name"] == archive.name:
            asset["size"] = 1 << 60
Path(destination).write_text(json.dumps(data))
PY_FIXTURE
if APP_RELEASES_JSON_FILE="$NO_SPACE_RELEASES_JSON" "$DEPLOY_SCRIPT" \
  --root "$RUNTIME" --platform ubuntu-x86_64 --no-restart \
  >"$TMP_ROOT/no-space.log" 2>&1; then
  echo "insufficient download capacity unexpectedly accepted" >&2
  exit 1
fi
grep -Fq 'release_disk_space_insufficient={"phase": "download"' "$TMP_ROOT/no-space.log"
grep -Fxq 'ubuntu-x86_64-old' "$RUNTIME/.release-tag"
[[ ! -e "$RUNTIME/.release-deploy.lock" ]]

OUTPUT="$(
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --no-restart
)"
grep -Fq 'release_checksum=verified' <<< "$OUTPUT"
grep -Fq 'release_download_cache=released_after_verification' <<< "$OUTPUT"
grep -Fq 'release_update_status=deployed' <<< "$OUTPUT"
grep -Fxq '{"evidence":"retain-fixture"}' "$RUNTIME/scripts/nl_suite_logs/retained-case/final.json"
python3 - "$RUNTIME/scripts/nl_suite_logs" <<'PY'
import stat
import sys
from pathlib import Path
assert stat.S_IMODE(Path(sys.argv[1]).stat().st_mode) == 0o700
PY
python3 - "$RUNTIME/.release-backups" <<'PY'
from pathlib import Path
import stat
import sys
root = Path(sys.argv[1])
assert stat.S_IMODE(root.stat().st_mode) == 0o700
for backup in root.iterdir():
    assert backup.is_dir() and not backup.is_symlink()
    assert stat.S_IMODE(backup.stat().st_mode) == 0o700
    assert stat.S_IMODE((backup / 'files.tar.gz').stat().st_mode) == 0o600
PY
! grep -Fq 'release=8.0.0' <<< "$OUTPUT"
grep -Fxq 'ubuntu-x86_64-newest' "$RUNTIME/.release-tag"

SPLIT_DIR="$TMP_ROOT/split-release"
mkdir -p "$SPLIT_DIR"
for source in \
  "$ARCHIVE" \
  "$CHECKSUM" \
  "$ARCHIVE.manifest.json" \
  "$ARCHIVE.manifest.json.sig" \
  "$ARCHIVE.spdx.json"; do
  cp "$source" "$SPLIT_DIR/"
done
archive_size="$(wc -c < "$SPLIT_DIR/$(basename "$ARCHIVE")")"
python3 "$ROOT_DIR/scripts/release_asset_parts.py" split "$SPLIT_DIR" \
  --max-bytes "$((archive_size - 1))" >/dev/null
SPLIT_RELEASES_JSON="$TMP_ROOT/split-releases.json"
python3 - "$SPLIT_RELEASES_JSON" "$SPLIT_DIR" <<'PY'
import json
from pathlib import Path
import sys

output = Path(sys.argv[1])
root = Path(sys.argv[2]).resolve()
assets = [
    {"name": path.name, "url": path.as_uri()}
    for path in sorted(root.iterdir())
    if path.is_file()
]
output.write_text(json.dumps([{
    "tag_name": "ubuntu-x86_64-split",
    "draft": False,
    "prerelease": False,
    "published_at": "2026-03-01T00:00:00Z",
    "assets": assets,
}]), encoding="utf-8")
PY
SPLIT_RUNTIME="$TMP_ROOT/split-runtime"
mkdir -p "$SPLIT_RUNTIME/configs"
printf 'local-secret = "preserve-split"\n' > "$SPLIT_RUNTIME/configs/config.toml"
SPLIT_OUTPUT="$(
  APP_RELEASE_PARTS_TOOL="$ROOT_DIR/scripts/release_asset_parts.py" \
  APP_RELEASES_JSON_FILE="$SPLIT_RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$SPLIT_RUNTIME" \
      --platform ubuntu-x86_64 \
      --no-restart
)"
grep -Fq 'release_checksum=verified' <<< "$SPLIT_OUTPUT"
grep -Fq 'release_download_cache=released_after_verification' <<< "$SPLIT_OUTPUT"
grep -Fq 'release_update_status=deployed' <<< "$SPLIT_OUTPUT"
grep -Fxq 'ubuntu-x86_64-split' "$SPLIT_RUNTIME/.release-tag"
grep -Fxq 'local-secret = "preserve-split"' "$SPLIT_RUNTIME/configs/config.toml"
cmp /bin/true "$SPLIT_RUNTIME/target/release/clawd"

LOCAL_RUNTIME="$TMP_ROOT/local-runtime"
mkdir -p "$LOCAL_RUNTIME/configs"
printf 'local-secret = "preserve-local"\n' > "$LOCAL_RUNTIME/configs/config.toml"
LOCAL_OUTPUT="$(
  "$DEPLOY_SCRIPT" \
    --root "$LOCAL_RUNTIME" \
    --platform ubuntu-x86_64 \
    --tag ubuntu-x86_64-test \
    --local-release-dir "$TMP_ROOT" \
    --force \
    --no-restart
)"
grep -Fq 'release_source=local_signed_bundle' <<< "$LOCAL_OUTPUT"
grep -Fq 'release_signature=verified' <<< "$LOCAL_OUTPUT"
! grep -Fq 'release_download_cache=released_after_verification' <<< "$LOCAL_OUTPUT"
[[ "$(sha256sum "$ARCHIVE" | awk '{print $1}')" == "$ARCHIVE_HASH" ]]
grep -Fxq 'ubuntu-x86_64-test' "$LOCAL_RUNTIME/.release-tag"
grep -Fxq 'local-secret = "preserve-local"' "$LOCAL_RUNTIME/configs/config.toml"
cmp /bin/true "$LOCAL_RUNTIME/target/release/clawd"

printf 'locally damaged\n' > "$LOCAL_RUNTIME/README.md"
mkdir -p "$LOCAL_RUNTIME/data/operator-evidence" "$LOCAL_RUNTIME/scripts"
printf 'retain-linked-fixture\n' > "$LOCAL_RUNTIME/data/operator-evidence/trace.log"
ln -s ../data/operator-evidence "$LOCAL_RUNTIME/scripts/nl_suite_logs"
LOCAL_REINSTALL_OUTPUT="$(
  "$DEPLOY_SCRIPT" \
    --root "$LOCAL_RUNTIME" \
    --platform ubuntu-x86_64 \
    --tag ubuntu-x86_64-test \
    --local-release-dir "$TMP_ROOT" \
    --force \
    --no-restart
)"
grep -Fq 'release_update_status=deployed' <<< "$LOCAL_REINSTALL_OUTPUT"
grep -Fxq 'new release readme' "$LOCAL_RUNTIME/README.md"
grep -Fxq 'local-secret = "preserve-local"' "$LOCAL_RUNTIME/configs/config.toml"
[[ -L "$LOCAL_RUNTIME/scripts/nl_suite_logs" ]]
grep -Fxq 'retain-linked-fixture' "$LOCAL_RUNTIME/scripts/nl_suite_logs/trace.log"

rm -f "$RUNTIME/data/skill-packages/store_fixture/.verified"
RESOURCE_SKIP_OUTPUT="$(
  MOCK_SKILLCTL_RESOURCE_FAILURE=1 \
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --force \
      --no-restart
)"
grep -Fq 'bundled_skill_install=skipped skill=store_fixture error_code=install_resource_insufficient' \
  <<< "$RESOURCE_SKIP_OUTPUT"
grep -Fq 'release_update_status=deployed' <<< "$RESOURCE_SKIP_OUTPUT"

BOOTSTRAP_IDENTITY="$TMP_ROOT/bootstrap/product_identity.toml"
DIRECT_RESTART_IDENTITY_LOG="$TMP_ROOT/direct-restart-product-identity"
mkdir -p "$(dirname "$BOOTSTRAP_IDENTITY")"
cp "$ROOT_DIR/configs/product_identity.toml" "$BOOTSTRAP_IDENTITY"
DIRECT_RESTART_OUTPUT="$(
  APP_PRODUCT_IDENTITY_CONFIG="$BOOTSTRAP_IDENTITY" \
  MOCK_RESTART_IDENTITY_LOG="$DIRECT_RESTART_IDENTITY_LOG" \
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --force \
      --restart
)"
grep -Fq 'runtime_restart=direct' <<< "$DIRECT_RESTART_OUTPUT"
grep -Fxq "$RUNTIME/configs/product_identity.toml" "$DIRECT_RESTART_IDENTITY_LOG"

MOCK_SYSTEMD_BIN="$TMP_ROOT/mock-systemd-bin"
MOCK_SYSTEMD_STATE="$TMP_ROOT/mock-systemd-active"
MOCK_SYSTEMD_SUDO="$TMP_ROOT/mock-systemd-sudo"
mkdir -p "$MOCK_SYSTEMD_BIN"
cat > "$MOCK_SYSTEMD_BIN/systemctl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  cat)
    printf 'ExecStart=%s/target/release/clawd\n' "$MOCK_SYSTEMD_ROOT"
    ;;
  is-active)
    [[ -f "$MOCK_SYSTEMD_STATE" ]]
    ;;
  restart)
    [[ "${MOCK_SYSTEMD_VIA_SUDO:-0}" == "1" ]] || exit 77
    : > "$MOCK_SYSTEMD_STATE"
    ;;
  *)
    exit 78
    ;;
esac
SH
cat > "$MOCK_SYSTEMD_BIN/sudo" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
[[ "${1:-}" == "-n" ]] && shift
printf 'used\n' > "$MOCK_SYSTEMD_SUDO"
MOCK_SYSTEMD_VIA_SUDO=1 exec "$@"
SH
chmod +x "$MOCK_SYSTEMD_BIN/systemctl" "$MOCK_SYSTEMD_BIN/sudo"
SYSTEMD_OUTPUT="$(
  PATH="$MOCK_SYSTEMD_BIN:$PATH" \
  MOCK_SYSTEMD_ROOT="$RUNTIME" \
  MOCK_SYSTEMD_STATE="$MOCK_SYSTEMD_STATE" \
  MOCK_SYSTEMD_SUDO="$MOCK_SYSTEMD_SUDO" \
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --force \
      --restart
)"
grep -Fq 'runtime_restart=systemd:' <<< "$SYSTEMD_OUTPUT"
grep -Fxq 'used' "$MOCK_SYSTEMD_SUDO"
grep -Fxq 'ubuntu-x86_64-newest' "$RUNTIME/.release-tag"

assert_rejected_release() {
  local label="$1"
  local metadata="$2"
  local tag="$3"
  local before_hash after_hash
  before_hash="$(sha256sum "$RUNTIME/target/release/clawd" | awk '{print $1}')"
  if APP_RELEASES_JSON_FILE="$metadata" \
    "$DEPLOY_SCRIPT" \
      --root "$RUNTIME" \
      --platform ubuntu-x86_64 \
      --tag "$tag" \
      --no-restart >/dev/null 2>&1; then
    echo "$label unexpectedly succeeded" >&2
    exit 1
  fi
  after_hash="$(sha256sum "$RUNTIME/target/release/clawd" | awk '{print $1}')"
  [[ "$before_hash" == "$after_hash" ]]
  grep -Fxq 'ubuntu-x86_64-newest' "$RUNTIME/.release-tag"
}
grep -Fxq 'local-secret = "preserve"' "$RUNTIME/configs/config.toml"
grep -Fxq 'registry-version = "release"' "$RUNTIME/configs/skills_registry.toml"
grep -Fxq 'new-default = true' "$RUNTIME/configs/new-default.toml"
grep -Fxq 'new release readme' "$RUNTIME/README.md"
grep -Fxq 'new packaged library' "$RUNTIME/pi_app/vendor/cryptoauthlib/build-pyfix/lib/libcryptoauth.so"
grep -Fxq 'local native library' "$RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib/libcryptoauth.so"
grep -Fxq 'local screen config' "$RUNTIME/pi_app/.agent_small_screen_fixture"
grep -Fxq '9.8.7' "$RUNTIME/VERSION"
grep -Fxq 'name = "core_fixture"' "$RUNTIME/crates/skills/core_fixture/skill.toml"
grep -Fxq 'name = "store_fixture"' "$RUNTIME/optional_skills/store_fixture/skill.toml"
grep -Fxq 'release runner source' "$RUNTIME/optional_skills/store_fixture/runner.txt"
[[ ! -e "$RUNTIME/optional_skills/store_fixture/stale.txt" ]]
grep -Fxq 'release receipt' "$RUNTIME/data/skill-packages/core_fixture/current.json"
grep -Fxq 'keep local optional' "$RUNTIME/data/skill-packages/local_optional/current.json"
grep -Fxq 'release prebuilt' "$RUNTIME/prebuilt/skill-packages/store_fixture/current.json"
[[ -f "$RUNTIME/data/skill-packages/store_fixture/.verified" ]]
grep -Fxq 'model fixture' "$RUNTIME/data/skills/store_fixture/modelscope/model/model.pt"
grep -Fxq 'release bridge' "$RUNTIME/services/wa-web-bridge/index.js"
grep -Fxq 'release media preflight' "$RUNTIME/services/wa-web-bridge/media-preflight.js"
grep -Fxq 'keep source test' "$RUNTIME/services/wa-web-bridge/test.js"
grep -Fxq 'keep channel session' "$RUNTIME/services/wa-web-bridge/session.json"
cmp /bin/true "$RUNTIME/target/release/clawd"
cmp "$PACKAGE_DIR/prebuilt/toolchains/python/bin/python3" \
  "$RUNTIME/prebuilt/toolchains/python/bin/python3"
cmp "$PACKAGE_DIR/prebuilt/toolchains/node/bin/node" \
  "$RUNTIME/prebuilt/toolchains/node/bin/node"
[[ ! -e "$RUNTIME/prebuilt/toolchains/stale.txt" ]]
find "$RUNTIME/.release-backups" -name files.tar.gz -type f | grep -q .
ROLLBACK_MARKER_BEFORE="$(cat "$RUNTIME/.release-rollback")"

BAD_CHECKSUM="$TMP_ROOT/bad.sha256"
printf '%064d  %s\n' 0 "$(basename "$ARCHIVE")" > "$BAD_CHECKSUM"
BAD_RELEASES_JSON="$TMP_ROOT/bad-releases.json"
python3 - "$BAD_RELEASES_JSON" "$ARCHIVE" "$BAD_CHECKSUM" "$ARCHIVE.manifest.json" "$ARCHIVE.manifest.json.sig" "$ARCHIVE.spdx.json" <<'PY'
import json
from pathlib import Path
import sys

output, archive, checksum, manifest, signature, sbom = sys.argv[1:]
archive = Path(archive).resolve()
checksum = Path(checksum).resolve()
manifest = Path(manifest).resolve()
signature = Path(signature).resolve()
sbom = Path(sbom).resolve()
Path(output).write_text(
    json.dumps(
        [
            {
                "tag_name": "ubuntu-x86_64-bad",
                "draft": False,
                "prerelease": False,
                "assets": [
                    {"name": archive.name, "browser_download_url": archive.as_uri()},
                    {
                        "name": f"{archive.name}.sha256",
                        "browser_download_url": checksum.as_uri(),
                    },
                    {"name": manifest.name, "browser_download_url": manifest.as_uri()},
                    {"name": signature.name, "browser_download_url": signature.as_uri()},
                    {"name": sbom.name, "browser_download_url": sbom.as_uri()},
                ],
            }
        ]
    ),
    encoding="utf-8",
)
PY

BEFORE_HASH="$(sha256sum "$RUNTIME/target/release/clawd" | awk '{print $1}')"
if APP_RELEASES_JSON_FILE="$BAD_RELEASES_JSON" \
  "$DEPLOY_SCRIPT" \
    --root "$RUNTIME" \
    --platform ubuntu-x86_64 \
    --tag ubuntu-x86_64-bad \
    --no-restart >/dev/null 2>&1; then
  echo "checksum mismatch deployment unexpectedly succeeded" >&2
  exit 1
fi
AFTER_HASH="$(sha256sum "$RUNTIME/target/release/clawd" | awk '{print $1}')"
[[ "$BEFORE_HASH" == "$AFTER_HASH" ]]
grep -Fxq 'ubuntu-x86_64-newest' "$RUNTIME/.release-tag"

TAMPERED_SIGNATURE="$TMP_ROOT/tampered-signature.sig"
cp "$ARCHIVE.manifest.json.sig" "$TAMPERED_SIGNATURE"
python3 - "$TAMPERED_SIGNATURE" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
lines = path.read_text(encoding="ascii").splitlines()
lines[1] = ("A" if lines[1][0] != "A" else "B") + lines[1][1:]
path.write_text("\n".join(lines) + "\n", encoding="ascii")
PY
TAMPERED_SIGNATURE_JSON="$TMP_ROOT/tampered-signature.json"
write_release_metadata "$TAMPERED_SIGNATURE_JSON" ubuntu-x86_64-tampered-signature \
  "$ARCHIVE" "$CHECKSUM" "$ARCHIVE.manifest.json" "$TAMPERED_SIGNATURE" "$ARCHIVE.spdx.json"
assert_rejected_release signature_tamper "$TAMPERED_SIGNATURE_JSON" ubuntu-x86_64-tampered-signature

TAMPERED_ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-tampered-package.tar.gz"
cp "$ARCHIVE" "$TAMPERED_ARCHIVE"
create_release_evidence "$TAMPERED_ARCHIVE" 9.8.8
printf 'tamper' >> "$TAMPERED_ARCHIVE"
TAMPERED_CHECKSUM="$TAMPERED_ARCHIVE.sha256"
printf '%s  %s\n' "$(sha256sum "$TAMPERED_ARCHIVE" | awk '{print $1}')" "$(basename "$TAMPERED_ARCHIVE")" > "$TAMPERED_CHECKSUM"
TAMPERED_ARCHIVE_JSON="$TMP_ROOT/tampered-package.json"
write_release_metadata "$TAMPERED_ARCHIVE_JSON" ubuntu-x86_64-tampered-package \
  "$TAMPERED_ARCHIVE" "$TAMPERED_CHECKSUM" "$TAMPERED_ARCHIVE.manifest.json" \
  "$TAMPERED_ARCHIVE.manifest.json.sig" "$TAMPERED_ARCHIVE.spdx.json"
assert_rejected_release package_tamper "$TAMPERED_ARCHIVE_JSON" ubuntu-x86_64-tampered-package

TAMPERED_SBOM="$TMP_ROOT/tampered.spdx.json"
cp "$ARCHIVE.spdx.json" "$TAMPERED_SBOM"
printf 'x' >> "$TAMPERED_SBOM"
TAMPERED_SBOM_JSON="$TMP_ROOT/tampered-sbom.json"
write_release_metadata "$TAMPERED_SBOM_JSON" ubuntu-x86_64-tampered-sbom \
  "$ARCHIVE" "$CHECKSUM" "$ARCHIVE.manifest.json" "$ARCHIVE.manifest.json.sig" "$TAMPERED_SBOM"
assert_rejected_release sbom_tamper "$TAMPERED_SBOM_JSON" ubuntu-x86_64-tampered-sbom

WRONG_TARGET_ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-wrong-target.tar.gz"
cp "$ARCHIVE" "$WRONG_TARGET_ARCHIVE"
printf '%s  %s\n' "$(sha256sum "$WRONG_TARGET_ARCHIVE" | awk '{print $1}')" "$(basename "$WRONG_TARGET_ARCHIVE")" > "$WRONG_TARGET_ARCHIVE.sha256"
create_release_evidence "$WRONG_TARGET_ARCHIVE" 9.8.8 aarch64-unknown-linux-gnu
WRONG_TARGET_JSON="$TMP_ROOT/wrong-target.json"
write_release_metadata "$WRONG_TARGET_JSON" ubuntu-x86_64-wrong-target \
  "$WRONG_TARGET_ARCHIVE" "$WRONG_TARGET_ARCHIVE.sha256" "$WRONG_TARGET_ARCHIVE.manifest.json" \
  "$WRONG_TARGET_ARCHIVE.manifest.json.sig" "$WRONG_TARGET_ARCHIVE.spdx.json"
assert_rejected_release target_mismatch "$WRONG_TARGET_JSON" ubuntu-x86_64-wrong-target

DOWNGRADE_STAGE="$TMP_ROOT/downgrade-stage"
mkdir -p "$DOWNGRADE_STAGE"
cp -a "$PACKAGE_DIR" "$DOWNGRADE_STAGE/$APP_RELEASE_ARTIFACT_ID"
printf '1.0.0\n' > "$DOWNGRADE_STAGE/$APP_RELEASE_ARTIFACT_ID/VERSION"
DOWNGRADE_ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-downgrade.tar.gz"
tar -czf "$DOWNGRADE_ARCHIVE" -C "$DOWNGRADE_STAGE" "$APP_RELEASE_ARTIFACT_ID"
printf '%s  %s\n' "$(sha256sum "$DOWNGRADE_ARCHIVE" | awk '{print $1}')" "$(basename "$DOWNGRADE_ARCHIVE")" > "$DOWNGRADE_ARCHIVE.sha256"
create_release_evidence "$DOWNGRADE_ARCHIVE" 1.0.0
DOWNGRADE_JSON="$TMP_ROOT/downgrade.json"
write_release_metadata "$DOWNGRADE_JSON" ubuntu-x86_64-downgrade \
  "$DOWNGRADE_ARCHIVE" "$DOWNGRADE_ARCHIVE.sha256" "$DOWNGRADE_ARCHIVE.manifest.json" \
  "$DOWNGRADE_ARCHIVE.manifest.json.sig" "$DOWNGRADE_ARCHIVE.spdx.json"
assert_rejected_release version_downgrade "$DOWNGRADE_JSON" ubuntu-x86_64-downgrade

make_unsafe_archive() {
  local kind="$1"
  local output="$2"
  python3 - "$PACKAGE_DIR" "$APP_RELEASE_ARTIFACT_ID" "$kind" "$output" <<'PY'
import io
from pathlib import Path
import sys
import tarfile

source, root, kind, output = sys.argv[1:]
with tarfile.open(output, "w:gz") as archive:
    archive.add(source, arcname=root)
    info = tarfile.TarInfo(f"{root}/unsafe-entry")
    if kind == "traversal":
        info.name = f"{root}/../../escape"
        payload = b"escape"
        info.size = len(payload)
        archive.addfile(info, io.BytesIO(payload))
    elif kind == "symlink":
        info.type = tarfile.SYMTYPE
        info.linkname = "/etc/passwd"
        archive.addfile(info)
    elif kind == "hardlink":
        info.type = tarfile.LNKTYPE
        info.linkname = f"{root}/VERSION"
        archive.addfile(info)
    elif kind == "device":
        info.type = tarfile.CHRTYPE
        info.devmajor = 1
        info.devminor = 3
        archive.addfile(info)
    else:
        raise SystemExit("unsupported fixture")
PY
}

for unsafe_kind in traversal symlink hardlink device; do
  unsafe_archive="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-${unsafe_kind}.tar.gz"
  make_unsafe_archive "$unsafe_kind" "$unsafe_archive"
  printf '%s  %s\n' "$(sha256sum "$unsafe_archive" | awk '{print $1}')" "$(basename "$unsafe_archive")" > "$unsafe_archive.sha256"
  create_release_evidence "$unsafe_archive" 9.8.8
  unsafe_json="$TMP_ROOT/${unsafe_kind}.json"
  write_release_metadata "$unsafe_json" "ubuntu-x86_64-${unsafe_kind}" \
    "$unsafe_archive" "$unsafe_archive.sha256" "$unsafe_archive.manifest.json" \
    "$unsafe_archive.manifest.json.sig" "$unsafe_archive.spdx.json"
  assert_rejected_release "archive_${unsafe_kind}" "$unsafe_json" "ubuntu-x86_64-${unsafe_kind}"
done

WRONG_ARCH_STAGE="$TMP_ROOT/wrong-arch-stage"
mkdir -p "$WRONG_ARCH_STAGE"
cp -a "$PACKAGE_DIR" "$WRONG_ARCH_STAGE/$APP_RELEASE_ARTIFACT_ID"
python3 - "$WRONG_ARCH_STAGE/$APP_RELEASE_ARTIFACT_ID/target/release/clawd" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
data = bytearray(path.read_bytes())
byteorder = "little" if data[5] == 1 else "big"
data[18:20] = (183).to_bytes(2, byteorder=byteorder)
path.write_bytes(data)
PY
WRONG_ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-wrong-arch.tar.gz"
tar -czf "$WRONG_ARCHIVE" -C "$WRONG_ARCH_STAGE" "$APP_RELEASE_ARTIFACT_ID"
printf '%s  %s\n' "$(sha256sum "$WRONG_ARCHIVE" | awk '{print $1}')" "$(basename "$WRONG_ARCHIVE")" > "$WRONG_ARCHIVE.sha256"
create_release_evidence "$WRONG_ARCHIVE" 9.8.8
WRONG_ARCH_JSON="$TMP_ROOT/wrong-arch.json"
write_release_metadata "$WRONG_ARCH_JSON" ubuntu-x86_64-wrong-arch \
  "$WRONG_ARCHIVE" "$WRONG_ARCHIVE.sha256" "$WRONG_ARCHIVE.manifest.json" \
  "$WRONG_ARCHIVE.manifest.json.sig" "$WRONG_ARCHIVE.spdx.json"
assert_rejected_release architecture_mismatch "$WRONG_ARCH_JSON" ubuntu-x86_64-wrong-arch

FAIL_STAGE="$TMP_ROOT/fail-stage"
FAIL_PACKAGE_ROOT="$FAIL_STAGE/$APP_RELEASE_ARTIFACT_ID"
mkdir -p "$FAIL_STAGE"
cp -a "$PACKAGE_DIR" "$FAIL_PACKAGE_ROOT"
cp /bin/false "$FAIL_PACKAGE_ROOT/target/release/clawd"
cat > "$FAIL_PACKAGE_ROOT/build-ui-nginx.sh" <<'EOF'
#!/usr/bin/env bash
exit 9
EOF
chmod +x "$FAIL_PACKAGE_ROOT/build-ui-nginx.sh"
FAIL_ARCHIVE="$TMP_ROOT/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-rollback.tar.gz"
tar -czf "$FAIL_ARCHIVE" -C "$FAIL_STAGE" "$APP_RELEASE_ARTIFACT_ID"
FAIL_HASH="$(sha256sum "$FAIL_ARCHIVE" | awk '{print $1}')"
FAIL_CHECKSUM="$FAIL_ARCHIVE.sha256"
printf '%s  %s\n' "$FAIL_HASH" "$(basename "$FAIL_ARCHIVE")" > "$FAIL_CHECKSUM"
create_release_evidence "$FAIL_ARCHIVE" 9.8.7
FAIL_RELEASES_JSON="$TMP_ROOT/fail-releases.json"
python3 - "$FAIL_RELEASES_JSON" "$FAIL_ARCHIVE" "$FAIL_CHECKSUM" "$FAIL_ARCHIVE.manifest.json" "$FAIL_ARCHIVE.manifest.json.sig" "$FAIL_ARCHIVE.spdx.json" <<'PY'
import json
from pathlib import Path
import sys

output, archive, checksum, manifest, signature, sbom = sys.argv[1:]
archive = Path(archive).resolve()
checksum = Path(checksum).resolve()
manifest = Path(manifest).resolve()
signature = Path(signature).resolve()
sbom = Path(sbom).resolve()
Path(output).write_text(
    json.dumps(
        [
            {
                "tag_name": "ubuntu-x86_64-rollback",
                "draft": False,
                "prerelease": False,
                "assets": [
                    {"name": archive.name, "browser_download_url": archive.as_uri()},
                    {"name": checksum.name, "browser_download_url": checksum.as_uri()},
                    {"name": manifest.name, "browser_download_url": manifest.as_uri()},
                    {"name": signature.name, "browser_download_url": signature.as_uri()},
                    {"name": sbom.name, "browser_download_url": sbom.as_uri()},
                ],
            }
        ]
    ),
    encoding="utf-8",
)
PY

if APP_RELEASES_JSON_FILE="$FAIL_RELEASES_JSON" \
  "$DEPLOY_SCRIPT" \
    --root "$RUNTIME" \
    --platform ubuntu-x86_64 \
    --no-restart >/dev/null 2>&1; then
  echo "post-copy failure deployment unexpectedly succeeded" >&2
  exit 1
fi
cmp /bin/true "$RUNTIME/target/release/clawd"
grep -Fxq 'ubuntu-x86_64-newest' "$RUNTIME/.release-tag"
grep -Fxq 'new release readme' "$RUNTIME/README.md"
grep -Fxq '9.8.7' "$RUNTIME/VERSION"
[[ ! -e "$RUNTIME/build-ui-nginx.sh" ]]
[[ "$(cat "$RUNTIME/.release-rollback")" == "$ROLLBACK_MARKER_BEFORE" ]]

SOURCE_RUNTIME="$TMP_ROOT/source-runtime"
mkdir -p \
  "$SOURCE_RUNTIME/.git" \
  "$SOURCE_RUNTIME/configs" \
  "$SOURCE_RUNTIME/data" \
  "$SOURCE_RUNTIME/logs" \
  "$SOURCE_RUNTIME/.pids" \
  "$SOURCE_RUNTIME/.agent-runtime" \
  "$SOURCE_RUNTIME/run" \
  "$SOURCE_RUNTIME/external_skills/local" \
  "$SOURCE_RUNTIME/optional_skills/local" \
  "$SOURCE_RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib" \
  "$SOURCE_RUNTIME/target/release"
printf 'source-only\n' > "$SOURCE_RUNTIME/Cargo.toml"
printf 'local-secret = "preserve"\n' > "$SOURCE_RUNTIME/configs/config.toml"
printf 'registry-version = "stale"\n' > "$SOURCE_RUNTIME/configs/skills_registry.toml"
printf 'runtime-state\n' > "$SOURCE_RUNTIME/data/state.db"
printf 'checkpoint\n' > "$SOURCE_RUNTIME/.agent-runtime/checkpoint"
printf 'external\n' > "$SOURCE_RUNTIME/external_skills/local/INTERFACE.md"
printf 'optional\n' > "$SOURCE_RUNTIME/optional_skills/local/INTERFACE.md"
printf 'local mac native library\n' > "$SOURCE_RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib/libcryptoauth.dylib"
printf 'source screen config\n' > "$SOURCE_RUNTIME/pi_app/.agent_small_screen_fixture"
printf '#!/usr/bin/env bash\n' > "$SOURCE_RUNTIME/target/release/optional-skill"
chmod +x "$SOURCE_RUNTIME/target/release/optional-skill"

PACKAGE_MODE_OUTPUT="$(
  APP_RELEASES_JSON_FILE="$RELEASES_JSON" \
    "$DEPLOY_SCRIPT" \
      --root "$SOURCE_RUNTIME" \
      --platform ubuntu-x86_64 \
      --package-mode \
      --no-restart \
      --keep-backups 1
)"
grep -Fq 'release_package_status=enabled' <<< "$PACKAGE_MODE_OUTPUT"
grep -Fq 'release_update_status=deployed' <<< "$PACKAGE_MODE_OUTPUT"
test ! -e "$SOURCE_RUNTIME/.git"
test ! -e "$SOURCE_RUNTIME/Cargo.toml"
grep -Fxq 'ubuntu-x86_64-newest' "$SOURCE_RUNTIME/.release-tag"
grep -Fxq 'local-secret = "preserve"' "$SOURCE_RUNTIME/configs/config.toml"
grep -Fxq 'registry-version = "release"' "$SOURCE_RUNTIME/configs/skills_registry.toml"
grep -Fxq 'runtime-state' "$SOURCE_RUNTIME/data/state.db"
grep -Fxq 'checkpoint' "$SOURCE_RUNTIME/.agent-runtime/checkpoint"
grep -Fxq 'external' "$SOURCE_RUNTIME/external_skills/local/INTERFACE.md"
grep -Fxq 'optional' "$SOURCE_RUNTIME/optional_skills/local/INTERFACE.md"
grep -Fxq 'local mac native library' "$SOURCE_RUNTIME/pi_app/vendor/cryptoauthlib/python/cryptoauthlib/libcryptoauth.dylib"
grep -Fxq 'source screen config' "$SOURCE_RUNTIME/pi_app/.agent_small_screen_fixture"
test -x "$SOURCE_RUNTIME/target/release/optional-skill"
cmp /bin/true "$SOURCE_RUNTIME/target/release/clawd"
SOURCE_BACKUP="$(find "$TMP_ROOT/.source-runtime-release-mode-backups" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
test -d "$SOURCE_BACKUP/.git"
grep -Fxq 'source-only' "$SOURCE_BACKUP/Cargo.toml"
test ! -e "$SOURCE_BACKUP/data"
test ! -e "$TMP_ROOT/.source-runtime-release-mode.lock"

ALREADY_PACKAGE_OUTPUT="$(
  "$DEPLOY_SCRIPT" \
    --root "$SOURCE_RUNTIME" \
    --platform ubuntu-x86_64 \
    --package-mode \
    --no-restart
)"
grep -Fq 'release_package_status=already_enabled' <<< "$ALREADY_PACKAGE_OUTPUT"

GIT_RUNTIME="$TMP_ROOT/git-runtime"
mkdir -p "$GIT_RUNTIME"
cp -a "$PACKAGE_DIR/." "$GIT_RUNTIME/"
printf 'local-secret = "preserve"\n' > "$GIT_RUNTIME/configs/config.toml"
mkdir -p "$GIT_RUNTIME/optional_skills/store_fixture/src"
printf 'tracked developer source\n' > "$GIT_RUNTIME/optional_skills/store_fixture/src/developer.rs"
printf 'stale untracked source\n' > "$GIT_RUNTIME/optional_skills/store_fixture/stale.txt"
git init -q "$GIT_RUNTIME"
git -C "$GIT_RUNTIME" config user.name fixture
git -C "$GIT_RUNTIME" config user.email fixture@example.invalid
git -C "$GIT_RUNTIME" add optional_skills/store_fixture/src/developer.rs
git -C "$GIT_RUNTIME" -c commit.gpgsign=false commit -qm fixture
SOURCE_COMMIT="$(git -C "$GIT_RUNTIME" rev-parse HEAD)"
GIT_BUNDLE="$TMP_ROOT/git-bundle"
mkdir -p "$GIT_BUNDLE"
GIT_ARCHIVE="$GIT_BUNDLE/$APP_RELEASE_ARTIFACT_ID-ubuntu-x86_64-source-fixture.tar.gz"
tar -czf "$GIT_ARCHIVE" -C "$TMP_ROOT/package" "$APP_RELEASE_ARTIFACT_ID"
sha256sum "$GIT_ARCHIVE" > "$GIT_ARCHIVE.sha256"
create_release_evidence "$GIT_ARCHIVE" 9.8.7 x86_64-unknown-linux-gnu "$SOURCE_COMMIT"
GIT_OUTPUT="$("$DEPLOY_SCRIPT" --root "$GIT_RUNTIME" --platform ubuntu-x86_64 \
  --local-release-dir "$GIT_BUNDLE" --tag ubuntu-x86_64-source-fixture --no-restart)"
grep -Fq 'release_update_status=deployed' <<< "$GIT_OUTPUT"
grep -Fxq 'tracked developer source' "$GIT_RUNTIME/optional_skills/store_fixture/src/developer.rs"
test ! -e "$GIT_RUNTIME/optional_skills/store_fixture/stale.txt"
git -C "$GIT_RUNTIME" diff --quiet HEAD -- optional_skills/store_fixture/src/developer.rs

printf 'uncommitted developer work\n' > "$GIT_RUNTIME/optional_skills/store_fixture/src/developer.rs"
if "$DEPLOY_SCRIPT" --root "$GIT_RUNTIME" --platform ubuntu-x86_64 \
  --local-release-dir "$GIT_BUNDLE" --tag ubuntu-x86_64-source-fixture --force --no-restart \
  > "$TMP_ROOT/dirty-source.log" 2>&1; then
  echo 'dirty source deployment unexpectedly succeeded' >&2
  exit 1
fi
grep -Fq 'workspace_update_local_source_conflicts' "$TMP_ROOT/dirty-source.log"
grep -Fxq 'uncommitted developer work' "$GIT_RUNTIME/optional_skills/store_fixture/src/developer.rs"
grep -Fxq 'ubuntu-x86_64-source-fixture' "$GIT_RUNTIME/.release-tag"
git -C "$GIT_RUNTIME" add optional_skills/store_fixture/src/developer.rs
git -C "$GIT_RUNTIME" -c commit.gpgsign=false commit -qm changed
if "$DEPLOY_SCRIPT" --root "$GIT_RUNTIME" --platform ubuntu-x86_64 \
  --local-release-dir "$GIT_BUNDLE" --tag ubuntu-x86_64-source-fixture --force --no-restart \
  > "$TMP_ROOT/mismatched-source.log" 2>&1; then
  echo 'mismatched source deployment unexpectedly succeeded' >&2
  exit 1
fi
grep -Fq 'source_revision_mismatch' "$TMP_ROOT/mismatched-source.log"
grep -Fxq 'uncommitted developer work' "$GIT_RUNTIME/optional_skills/store_fixture/src/developer.rs"
LINKED_BACKUP_RUNTIME="$TMP_ROOT/linked-backup-runtime"
LINKED_BACKUP_TARGET="$TMP_ROOT/linked-backup-target"
mkdir -p "$LINKED_BACKUP_RUNTIME/configs" "$LINKED_BACKUP_TARGET"
printf 'retain-local-config\n' > "$LINKED_BACKUP_RUNTIME/configs/config.toml"
printf 'retain-outside-backup\n' > "$LINKED_BACKUP_TARGET/marker"
ln -s "$LINKED_BACKUP_TARGET" "$LINKED_BACKUP_RUNTIME/.release-backups"
if "$DEPLOY_SCRIPT" --root "$LINKED_BACKUP_RUNTIME" --platform ubuntu-x86_64 \
  --local-release-dir "$GIT_BUNDLE" --tag ubuntu-x86_64-source-fixture --force --no-restart \
  > "$TMP_ROOT/linked-backup.log" 2>&1; then
  echo 'symlinked rollback root unexpectedly accepted' >&2
  exit 1
fi
grep -Fq 'release_backup_root_invalid' "$TMP_ROOT/linked-backup.log"
grep -Fxq 'retain-local-config' "$LINKED_BACKUP_RUNTIME/configs/config.toml"
grep -Fxq 'retain-outside-backup' "$LINKED_BACKUP_TARGET/marker"
test ! -e "$LINKED_BACKUP_RUNTIME/target/release/clawd"
echo "DEPLOY_GITHUB_RELEASE_TESTS ok"
