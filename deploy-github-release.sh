#!/usr/bin/env bash
# Deploy the newest GitHub Release matching this host without rebuilding source.
set -Eeuo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$SCRIPT_DIR"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/scripts/shell_compat.sh"
if [[ -z "${APP_PYTHON_BIN:-}" && -x "$SCRIPT_DIR/prebuilt/toolchains/python/bin/python3" ]]; then
  export APP_PYTHON_BIN="$SCRIPT_DIR/prebuilt/toolchains/python/bin/python3"
fi
configure_python3_with_tomllib
REPOSITORY="$APP_RELEASE_REPOSITORY"
PLATFORM="auto"
REQUESTED_TAG=""
EXPECTED_COMMIT=""
EXPECTED_BASE_COMMIT=""
RESTART_MODE="auto"
CHECK_ONLY=0
FORCE=0
PACKAGE_MODE=0
FULL_RELEASE=0
LOCAL_RELEASE_DIR=""
KEEP_BACKUPS=1
SYSTEMD_UNIT="${APP_SERVICE_NAME}.service"

WORK_DIR=""
WORK_PARENT=""
WORK_PARENT_OWNED=0
LOCK_DIR=""
BACKUP_DIR=""
PACKAGE_STAGE_DIR=""
DEPLOY_STARTED=0
DEPLOY_COMMITTED=0
PACKAGE_MODE_ORIGINAL_MOVED=0
PACKAGE_MODE_COMMITTED=0
RESTART_ATTEMPTED=0
RUNTIME_WAS_ACTIVE=0
READINESS_TOOL=""
DATABASE_EPOCH=""
MANAGED_PATHS_FILE=""
EXISTING_PATHS_FILE=""
NEW_CONFIG_PATHS_FILE=""

usage() {
  cat <<'USAGE'
Usage: ./deploy-github-release.sh [options]

Download, verify, and deploy the newest compatible GitHub Release.

Options:
  --root DIR
      Agent runtime root. Default: directory containing this script.
  --repo OWNER/REPO
      GitHub repository. Default: product identity release_repository.
  --platform auto|ubuntu-x86_64|pi-aarch64|macos-x86_64|macos-aarch64
      Release platform. Default: auto-detect Linux/macOS and CPU architecture.
  --tag TAG
      Deploy one exact compatible release instead of the newest one.
  --expected-commit SHA
      Require this full Git commit in the signed Release manifest before deployment.
  --expected-base-commit SHA
      Require this full Git commit from the previously verified installation.
  --no-restart
      Deploy files without restarting the runtime. Used by the UI update job.
  --restart
      Start or restart the runtime after deployment, even when it was stopped.
  --check-only
      Print the installed and newest compatible release without downloading.
  --force
      Reinstall even when the selected release is already installed.
  --package-mode
      Atomically replace a source checkout with the verified Release package.
      Persistent runtime state is preserved and the source tree is backed up.
  --full
      Select the full Pi release, including optional offline Python packages.
  --local-release-dir DIR
      Install from one signed Release bundle already present in DIR. This is
      used by the macOS desktop package and performs no Release download.
  --keep-backups N
      Number of managed deployment backups to retain. The current rollback
      is always retained. Default: 1.
  -h, --help
      Show this help.

Local user configuration, data, logs, PID state, external skills, and on-demand
skills are preserved. Release-owned base registries are upgraded with the
package; other packaged configuration files are copied only when the
corresponding local file does not already exist.
USAGE
}

die() {
  printf 'release_deploy_error=%s\n' "$*" >&2
  exit 1
}

require_value() {
  local option="$1"
  local value="${2:-}"
  [[ -n "$value" ]] || die "${option}_requires_value"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --root)
      require_value "$1" "${2:-}"
      ROOT_DIR="$2"
      shift 2
      ;;
    --root=*)
      ROOT_DIR="${1#*=}"
      shift
      ;;
    --repo)
      require_value "$1" "${2:-}"
      REPOSITORY="$2"
      shift 2
      ;;
    --repo=*)
      REPOSITORY="${1#*=}"
      shift
      ;;
    --platform)
      require_value "$1" "${2:-}"
      PLATFORM="$2"
      shift 2
      ;;
    --platform=*)
      PLATFORM="${1#*=}"
      shift
      ;;
    --tag)
      require_value "$1" "${2:-}"
      REQUESTED_TAG="$2"
      shift 2
      ;;
    --tag=*)
      REQUESTED_TAG="${1#*=}"
      shift
      ;;
    --expected-commit)
      require_value "$1" "${2:-}"
      EXPECTED_COMMIT="$2"
      shift 2
      ;;
    --expected-commit=*)
      EXPECTED_COMMIT="${1#*=}"
      [[ -n "$EXPECTED_COMMIT" ]] || die "expected_commit_requires_value"
      shift
      ;;
    --expected-base-commit)
      require_value "$1" "${2:-}"
      EXPECTED_BASE_COMMIT="$2"
      shift 2
      ;;
    --expected-base-commit=*)
      EXPECTED_BASE_COMMIT="${1#*=}"
      [[ -n "$EXPECTED_BASE_COMMIT" ]] || die "expected_base_commit_requires_value"
      shift
      ;;
    --no-restart)
      RESTART_MODE="none"
      shift
      ;;
    --restart)
      RESTART_MODE="always"
      shift
      ;;
    --check-only)
      CHECK_ONLY=1
      shift
      ;;
    --force)
      FORCE=1
      shift
      ;;
    --package-mode)
      PACKAGE_MODE=1
      FORCE=1
      shift
      ;;
    --full)
      FULL_RELEASE=1
      FORCE=1
      shift
      ;;
    --local-release-dir)
      require_value "$1" "${2:-}"
      LOCAL_RELEASE_DIR="$2"
      shift 2
      ;;
    --local-release-dir=*)
      LOCAL_RELEASE_DIR="${1#*=}"
      shift
      ;;
    --keep-backups)
      require_value "$1" "${2:-}"
      KEEP_BACKUPS="$2"
      shift 2
      ;;
    --keep-backups=*)
      KEEP_BACKUPS="${1#*=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown_option:$1"
      ;;
  esac
done

case "$KEEP_BACKUPS" in
  ''|*[!0-9]*) die "invalid_keep_backups:$KEEP_BACKUPS" ;;
esac
[[ "$REPOSITORY" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] ||
  die "invalid_repository:$REPOSITORY"
[[ -z "$REQUESTED_TAG" || "$REQUESTED_TAG" =~ ^[A-Za-z0-9._-]+$ ]] ||
  die "invalid_release_tag:$REQUESTED_TAG"
[[ -z "$EXPECTED_COMMIT" || "$EXPECTED_COMMIT" =~ ^[0-9a-f]{40}$ ]] ||
  die "invalid_expected_release_commit"
[[ -z "$EXPECTED_BASE_COMMIT" || "$EXPECTED_BASE_COMMIT" =~ ^[0-9a-f]{40}$ ]] ||
  die "invalid_expected_base_commit"
if [[ -n "$EXPECTED_COMMIT" && "$CHECK_ONLY" -eq 1 ]]; then
  die "expected_release_commit_requires_verification"
fi

ROOT_DIR="$(python3 - "$ROOT_DIR" <<'PY'
from pathlib import Path
import sys

print(Path(sys.argv[1]).expanduser().resolve())
PY
)"
if [[ -n "$LOCAL_RELEASE_DIR" ]]; then
  LOCAL_RELEASE_DIR="$(python3 - "$LOCAL_RELEASE_DIR" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1]).expanduser().resolve(strict=True)
if not path.is_dir() or path.is_symlink():
    raise SystemExit("local release directory must be a real directory")
print(path)
PY
  )"
fi
mkdir -p "$ROOT_DIR"
ROOT_PARENT="$(dirname "$ROOT_DIR")"
ROOT_NAME="$(basename "$ROOT_DIR")"
if [[ "$PACKAGE_MODE" -eq 1 && ! -e "$ROOT_DIR/.git" ]]; then
  [[ -z "$EXPECTED_COMMIT" ]] || die "expected_release_commit_requires_standard_update"
  [[ -z "$EXPECTED_BASE_COMMIT" ]] || die "expected_base_commit_requires_standard_update"
  printf 'release_package_status=already_enabled\n'
  exit 0
fi

detect_platform() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os:$arch" in
    Linux:x86_64|Linux:amd64) printf '%s\n' "ubuntu-x86_64" ;;
    Linux:aarch64|Linux:arm64) printf '%s\n' "pi-aarch64" ;;
    Darwin:x86_64) printf '%s\n' "macos-x86_64" ;;
    Darwin:arm64|Darwin:aarch64) printf '%s\n' "macos-aarch64" ;;
    *) die "unsupported_release_host:$os:$arch" ;;
  esac
}

if [[ "$PLATFORM" == "auto" ]]; then
  PLATFORM="$(detect_platform)"
fi
case "$PLATFORM" in
  ubuntu-x86_64)
    RELEASE_PREFIX="ubuntu-x86_64-"
    ASSET_PREFIX="${APP_RELEASE_ARTIFACT_ID}-ubuntu-x86_64-"
    RUST_TARGET="x86_64-unknown-linux-gnu"
    ;;
  pi-aarch64)
    RELEASE_PREFIX="pi-aarch64-"
    ASSET_PREFIX="${APP_RELEASE_ARTIFACT_ID}-pi-aarch64-"
    RUST_TARGET="aarch64-unknown-linux-gnu"
    ;;
  macos-x86_64|macos-aarch64)
    RELEASE_PREFIX="${PLATFORM}-"
    ASSET_PREFIX="${APP_RELEASE_ARTIFACT_ID}-${PLATFORM}-"
    RUST_TARGET="${PLATFORM#macos-}-apple-darwin"
    ;;
  *)
    die "unsupported_release_platform:$PLATFORM"
    ;;
esac
if [[ -n "$REQUESTED_TAG" && "$REQUESTED_TAG" != "$RELEASE_PREFIX"* ]]; then
  die "release_tag_platform_mismatch:$REQUESTED_TAG"
fi

hash_file() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print $1}'
  else
    python3 - "$path" <<'PY'
import hashlib
from pathlib import Path
import sys

digest = hashlib.sha256()
with Path(sys.argv[1]).open("rb") as stream:
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        digest.update(chunk)
print(digest.hexdigest())
PY
  fi
}

download_file() {
  local url="$1"
  local output="$2"
  local python_error=""
  if python_error="$(python3 - "$url" "$output" 2>&1 <<'PY'
import os
from pathlib import Path
import sys
import time
import urllib.error
import urllib.request

url, output = sys.argv[1:]
headers = {"User-Agent": "Agent-System-release-deploy"}
token = os.environ.get("GITHUB_TOKEN", "").strip()
if token and url.startswith("https://api.github.com/"):
    headers["Authorization"] = f"Bearer {token}"
destination = Path(output)
partial = destination.with_name(f".{destination.name}.partial")
for attempt in range(1, 4):
    request = urllib.request.Request(url, headers=headers)
    if url.startswith("https://api.github.com/") and "/releases/assets/" in url:
        request.add_header("Accept", "application/octet-stream")
    try:
        with urllib.request.urlopen(request, timeout=300) as response, partial.open("wb") as stream:
            written = 0
            while chunk := response.read(1024 * 1024):
                stream.write(chunk)
                written += len(chunk)
            expected = response.headers.get("Content-Length")
            if expected is not None and written != int(expected):
                raise OSError(
                    f"incomplete response: expected={expected} received={written}"
                )
        partial.replace(destination)
        break
    except (OSError, urllib.error.URLError):
        partial.unlink(missing_ok=True)
        if attempt == 3:
            raise
        time.sleep(min(2 ** attempt, 16))
PY
  )"; then
    return 0
  fi

  command -v curl >/dev/null 2>&1 || {
    printf '%s\n' "$python_error" >&2
    return 1
  }
  local partial="${output}.curl-partial"
  local -a curl_args=(
    --fail
    --location
    --retry 5
    --connect-timeout 30
    --max-time 1800
    --user-agent "Agent-System-release-deploy"
    --output "$partial"
  )
  if curl --help all 2>/dev/null | grep -Fq -- '--retry-all-errors'; then
    curl_args+=(--retry-all-errors)
  fi
  if curl --help all 2>/dev/null | grep -Fq -- '--doh-url'; then
    curl_args+=(--doh-url "${APP_RELEASE_DOH_URL:-https://1.1.1.1/dns-query}")
  fi
  if [[ -n "${GITHUB_TOKEN:-}" && "$url" == https://api.github.com/* ]]; then
    curl_args+=(--header "Authorization: Bearer ${GITHUB_TOKEN}")
  fi
  if [[ "$url" == https://api.github.com/*/releases/assets/* ]]; then
    curl_args+=(--header 'Accept: application/octet-stream')
  fi
  if ! curl "${curl_args[@]}" "$url"; then
    rm -f "$partial"
    printf '%s\n' "$python_error" >&2
    return 1
  fi
  mv "$partial" "$output"
}

runtime_pid_is_active() {
  local pid_file="$ROOT_DIR/.pids/clawd.pid"
  local pid=""
  [[ -f "$pid_file" ]] || return 1
  pid="$(cat "$pid_file" 2>/dev/null || true)"
  case "$pid" in
    ''|*[!0-9]*) return 1 ;;
  esac
  kill -0 "$pid" >/dev/null 2>&1
}

systemd_unit_exists() {
  [[ "$(uname -s)" == "Linux" ]] || return 1
  command -v systemctl >/dev/null 2>&1 || return 1
  local definition
  definition="$(systemctl cat "$SYSTEMD_UNIT" 2>/dev/null)" || return 1
  grep -Fq -- "$ROOT_DIR/" <<< "$definition"
}

if systemd_unit_exists && systemctl is-active --quiet "$SYSTEMD_UNIT"; then
  RUNTIME_WAS_ACTIVE=1
elif runtime_pid_is_active; then
  RUNTIME_WAS_ACTIVE=1
fi

if [[ -n "${TMPDIR:-}" ]]; then
  WORK_PARENT="$TMPDIR"
else
  WORK_PARENT="$ROOT_PARENT/.${ROOT_NAME}-release-work"
  mkdir -p "$WORK_PARENT"
  chmod 700 "$WORK_PARENT"
  WORK_PARENT_OWNED=1
fi
WORK_DIR="$(mktemp -d "$WORK_PARENT/agent-release-deploy.XXXXXX")"
BACKUP_RETENTION_TOOL="$WORK_DIR/release_backup_retention.py"
cp "$SCRIPT_DIR/scripts/release_backup_retention.py" "$BACKUP_RETENTION_TOOL"
if [[ "$PACKAGE_MODE" -eq 1 ]]; then
  LOCK_DIR="$ROOT_PARENT/.${ROOT_NAME}-release-mode.lock"
else
  LOCK_DIR="$ROOT_DIR/.release-deploy.lock"
fi
if ! mkdir "$LOCK_DIR" 2>/dev/null; then
  lock_pid="$(cat "$LOCK_DIR/pid" 2>/dev/null || true)"
  case "$lock_pid" in
    ''|*[!0-9]*) lock_pid="" ;;
  esac
  if [[ -n "$lock_pid" ]] && kill -0 "$lock_pid" >/dev/null 2>&1; then
    rm -rf "$WORK_DIR"
    WORK_DIR=""
    die "deployment_already_running:$LOCK_DIR"
  fi
  rm -rf "$LOCK_DIR"
  mkdir "$LOCK_DIR" || die "deployment_lock_failed:$LOCK_DIR"
fi
printf '%s\n' "$$" > "$LOCK_DIR/pid"

restart_runtime() {
  RESTART_ATTEMPTED=1
  if systemd_unit_exists; then
    if [[ "$(id -u)" -eq 0 ]]; then
      systemctl restart "$SYSTEMD_UNIT"
    elif command -v sudo >/dev/null 2>&1; then
      sudo -n systemctl restart "$SYSTEMD_UNIT"
    else
      systemctl --no-ask-password restart "$SYSTEMD_UNIT"
    fi
    local attempt
    for attempt in $(seq 1 60); do
      if systemctl is-active --quiet "$SYSTEMD_UNIT"; then
        printf 'runtime_restart=systemd:%s\n' "$SYSTEMD_UNIT"
        return 0
      fi
      sleep 1
    done
    return 1
  fi

  if [[ "$RUNTIME_WAS_ACTIVE" -eq 1 || "$RESTART_MODE" == "always" ]]; then
    if [[ -x "$ROOT_DIR/stop-agent.sh" ]]; then
      "$ROOT_DIR/stop-agent.sh"
    fi
    (
      cd "$ROOT_DIR"
      APP_PRODUCT_IDENTITY_CONFIG="$ROOT_DIR/configs/product_identity.toml" \
        "$ROOT_DIR/start-all-bin.sh" release
    )
    printf 'runtime_restart=direct\n'
  else
    printf 'runtime_restart=skipped_inactive\n'
  fi
}

rollback_deployment() {
  [[ "$DEPLOY_STARTED" -eq 1 && "$DEPLOY_COMMITTED" -eq 0 ]] || return 0
  rollback_database_compatible || return 0
  printf 'release_deploy_rollback=%s\n' "${BACKUP_DIR:-unavailable}" >&2
  set +e
  if [[ -n "$MANAGED_PATHS_FILE" && -f "$MANAGED_PATHS_FILE" ]]; then
    while IFS= read -r relative; do
      [[ -n "$relative" ]] || continue
      rm -rf "$ROOT_DIR/$relative"
    done < "$MANAGED_PATHS_FILE"
  fi
  if [[ -n "$BACKUP_DIR" && -f "$BACKUP_DIR/files.tar.gz" ]]; then
    tar -xzf "$BACKUP_DIR/files.tar.gz" -C "$ROOT_DIR"
  fi
  if [[ -n "$NEW_CONFIG_PATHS_FILE" && -f "$NEW_CONFIG_PATHS_FILE" ]]; then
    while IFS= read -r relative; do
      [[ -n "$relative" ]] || continue
      rm -f "$ROOT_DIR/$relative"
    done < "$NEW_CONFIG_PATHS_FILE"
  fi
  restore_deployed_ui
  if [[ "$RESTART_ATTEMPTED" -eq 1 ]]; then
    restart_runtime >/dev/null 2>&1 || true
  fi
  set -e
}

rollback_package_mode() {
  [[ "$PACKAGE_MODE_ORIGINAL_MOVED" -eq 1 && "$PACKAGE_MODE_COMMITTED" -eq 0 ]] || return 0
  rollback_database_compatible || return 0
  printf 'release_package_rollback=%s\n' "${BACKUP_DIR:-unavailable}" >&2
  set +e
  rm -rf "$ROOT_DIR"
  if [[ -n "$BACKUP_DIR" && -d "$BACKUP_DIR" ]]; then
    mv "$BACKUP_DIR" "$ROOT_DIR"
  fi
  restore_deployed_ui
  if [[ "$RESTART_ATTEMPTED" -eq 1 ]]; then
    restart_runtime >/dev/null 2>&1 || true
  fi
  set -e
}

restore_deployed_ui() {
  if [[ -x "$ROOT_DIR/build-ui-nginx.sh" && -f "$ROOT_DIR/UI/dist/index.html" ]]; then
    "$ROOT_DIR/build-ui-nginx.sh" --copy-if-configured ||
      printf 'release_rollback_warning=ui_restore_failed\n' >&2
  fi
}

rollback_database_compatible() {
  [[ -n "$READINESS_TOOL" && -n "$DATABASE_EPOCH" && -d "$ROOT_DIR" ]] || return 0
  if ! python3 "$READINESS_TOOL" schema --root "$ROOT_DIR" --epoch "$DATABASE_EPOCH"; then
    printf 'release_rollback_blocked=database_epoch_unverified\n' >&2
    return 1
  fi
}

verify_restarted_release() {
  if [[ -n "$READINESS_TOOL" ]]; then
    python3 "$READINESS_TOOL" verify --root "$ROOT_DIR" --commit "$MANIFEST_COMMIT" \
      --epoch "$DATABASE_EPOCH" || die "release_readiness_failed"
  fi
}

cleanup() {
  local status=$?
  if [[ "$status" -ne 0 ]]; then
    if [[ "$PACKAGE_MODE" -eq 1 ]]; then
      rollback_package_mode
    else
      rollback_deployment
    fi
  fi
  [[ -z "$WORK_DIR" ]] || rm -rf "$WORK_DIR"
  [[ -z "$PACKAGE_STAGE_DIR" ]] || rm -rf "$PACKAGE_STAGE_DIR"
  if [[ "$WORK_PARENT_OWNED" -eq 1 && -n "$WORK_PARENT" ]]; then
    rmdir "$WORK_PARENT" >/dev/null 2>&1 || true
  fi
  if [[ -n "$LOCK_DIR" && -d "$LOCK_DIR" ]]; then
    lock_pid="$(cat "$LOCK_DIR/pid" 2>/dev/null || true)"
    if [[ "$lock_pid" == "$$" ]]; then
      rm -f "$LOCK_DIR/pid"
      rmdir "$LOCK_DIR" >/dev/null 2>&1 || true
    fi
  fi
  return "$status"
}
trap cleanup EXIT

INSTALLED_COMMIT=""
if [[ -f "$ROOT_DIR/.release-source-commit" && ! -L "$ROOT_DIR/.release-source-commit" ]]; then
  INSTALLED_COMMIT="$(<"$ROOT_DIR/.release-source-commit")"
  [[ "$INSTALLED_COMMIT" =~ ^[0-9a-f]{40}$ ]] || INSTALLED_COMMIT=""
fi
printf 'installed_release_commit=%s\n' "${INSTALLED_COMMIT:-unknown}"
if [[ -n "$EXPECTED_BASE_COMMIT" && "$INSTALLED_COMMIT" != "$EXPECTED_BASE_COMMIT" ]]; then
  die "installed_release_commit_mismatch"
fi

printf 'release_repo=%s\n' "$REPOSITORY"
printf 'release_platform=%s\n' "$PLATFORM"

RELEASE_META="$WORK_DIR/release-meta.json"
PREFER_COMPACT=0
if [[ "$PLATFORM" == "pi-aarch64" && "$PACKAGE_MODE" -eq 0 && "$FULL_RELEASE" -eq 0 && \
      -f "$ROOT_DIR/.release-manifest-digest" ]]; then
  PREFER_COMPACT=1
fi
if [[ -n "$LOCAL_RELEASE_DIR" ]]; then
  python3 - \
    "$LOCAL_RELEASE_DIR" \
    "$RELEASE_PREFIX" \
    "$ASSET_PREFIX" \
    "$REQUESTED_TAG" \
    "$APP_RELEASE_ARTIFACT_ID" \
    "$PREFER_COMPACT" > "$RELEASE_META" <<'PY'
import json
from pathlib import Path
import re
import sys

source, release_prefix, asset_prefix, requested_tag, app_id, compact = sys.argv[1:]
root = Path(source).resolve(strict=True)
update_prefix = f"{app_id}-update-{release_prefix}"
archives = sorted(
    path for path in root.iterdir()
    if path.is_file()
    and not path.is_symlink()
    and (path.name.startswith(asset_prefix) or compact == "1" and path.name.startswith(update_prefix))
    and path.name.endswith(".tar.gz")
)
if len(archives) != 1:
    raise SystemExit(f"local release directory must contain one {asset_prefix}*.tar.gz archive")
archive = archives[0]
prefix = f"{app_id}-update-" if archive.name.startswith(update_prefix) else f"{app_id}-"
derived_tag = archive.name[len(prefix) : -len(".tar.gz")]
if requested_tag and requested_tag != derived_tag:
    raise SystemExit("requested local release tag does not match the archive")
tag = requested_tag or derived_tag
if not re.fullmatch(r"[A-Za-z0-9._-]+", tag) or not tag.startswith(release_prefix):
    raise SystemExit("local release tag is invalid or does not match this platform")
paths = {
    "archive_path": archive,
    "checksum_path": Path(f"{archive}.sha256"),
    "manifest_path": Path(f"{archive}.manifest.json"),
    "signature_path": Path(f"{archive}.manifest.json.sig"),
    "sbom_path": Path(f"{archive}.spdx.json"),
}
for label, path in paths.items():
    if not path.is_file() or path.is_symlink() or path.parent.resolve() != root:
        raise SystemExit(f"local release companion is missing or unsafe: {label}")
print(json.dumps({
    "tag": tag,
    "archive_name": archive.name,
    **{key: str(path.resolve()) for key, path in paths.items()},
}))
PY
else
  RELEASES_JSON="$WORK_DIR/releases.json"
  RELEASES_JSON_OVERRIDE="${APP_RELEASES_JSON_FILE:-}"
  if [[ -n "$RELEASES_JSON_OVERRIDE" ]]; then
    cp "$RELEASES_JSON_OVERRIDE" "$RELEASES_JSON"
  else
    download_file \
      "https://api.github.com/repos/${REPOSITORY}/releases?per_page=50" \
      "$RELEASES_JSON"
  fi

  python3 - \
    "$RELEASES_JSON" \
    "$RELEASE_PREFIX" \
    "$ASSET_PREFIX" \
    "$REQUESTED_TAG" \
    "$APP_RELEASE_ARTIFACT_ID" \
    "$PREFER_COMPACT" > "$RELEASE_META" <<'PY'
import json
from pathlib import Path
import sys

source, release_prefix, asset_prefix, requested_tag, app_id, compact = sys.argv[1:]
releases = json.loads(Path(source).read_text(encoding="utf-8"))
if not isinstance(releases, list):
    raise SystemExit("release metadata is not a list")

# GitHub's releases endpoint is not an ordering contract. Releases edited or
# published asynchronously can arrive out of chronological order, so select
# from an explicit newest-first view instead of trusting response position.
releases.sort(
    key=lambda release: str(
        release.get("published_at") or release.get("created_at") or ""
    )
    if isinstance(release, dict)
    else "",
    reverse=True,
)

for release in releases:
    if not isinstance(release, dict) or release.get("draft") or release.get("prerelease"):
        continue
    tag = str(release.get("tag_name") or "")
    if not tag.startswith(release_prefix):
        continue
    if requested_tag and tag != requested_tag:
        continue
    assets = release.get("assets") or []
    assets_by_name = {}
    for asset in assets:
        if not isinstance(asset, dict):
            continue
        name = str(asset.get("name") or "")
        if "/" in name or "\\" in name:
            continue
        if not name or any(not (char.isalnum() or char in "._-") for char in name):
            continue
        assets_by_name[name] = asset
    direct_archives = {
        name: asset
        for name, asset in assets_by_name.items()
        if name.endswith(".tar.gz") and (
            name.startswith(asset_prefix)
            or name == f"{app_id}-{tag}.tar.gz"
        )
    }
    part_manifests = {
        name[:-len(".parts.json")]: asset
        for name, asset in assets_by_name.items()
        if name.endswith(".tar.gz.parts.json")
        and (
            name.startswith(asset_prefix)
            or name == f"{app_id}-{tag}.tar.gz.parts.json"
        )
    }
    archive_names = set(direct_archives) | set(part_manifests)
    update = f"{app_id}-update-{tag}.tar.gz"
    if compact == "1" and all(update + suffix in assets_by_name for suffix in (
        "", ".sha256", ".manifest.json", ".manifest.json.sig", ".spdx.json",
    )):
        archive_names = {update}
        direct_archives[update] = assets_by_name[update]
    if len(archive_names) != 1:
        continue
    archive_name = next(iter(archive_names))
    archive = direct_archives.get(archive_name)
    parts_manifest = part_manifests.get(archive_name)
    if archive is not None and parts_manifest is not None:
        continue
    checksum_name = f"{archive_name}.sha256"
    checksum = assets_by_name.get(checksum_name)
    if checksum is None:
        continue
    manifest_name = f"{archive_name}.manifest.json"
    signature_name = f"{manifest_name}.sig"
    sbom_name = f"{archive_name}.spdx.json"
    manifest = assets_by_name.get(manifest_name)
    signature = assets_by_name.get(signature_name)
    sbom = assets_by_name.get(sbom_name)
    if manifest is None or signature is None or sbom is None:
        continue
    part_assets = []
    if parts_manifest is not None:
        index = 0
        while True:
            part_name = f"{archive_name}.part{index:03d}"
            part = assets_by_name.get(part_name)
            if part is None:
                break
            part_assets.append({
                "name": part_name,
                "url": str(part.get("url") or part.get("browser_download_url") or ""),
            })
            index += 1
        if len(part_assets) < 2 or any(not part["url"] for part in part_assets):
            continue
    companions = (checksum, manifest, signature, sbom)
    selected = companions + ((archive,) if archive else (
        parts_manifest, *(assets_by_name[part["name"]] for part in part_assets)
    ))
    def size(asset):
        value = asset.get("size") if asset else None
        return value if type(value) is int and value > 0 else 0
    download_bytes = sum(size(asset) for asset in selected)
    if parts_manifest is not None:
        download_bytes += sum(size(assets_by_name[part["name"]]) for part in part_assets)
    result = {
        "tag": tag,
        "archive_name": archive_name,
        "download_bytes": download_bytes,
        "archive_url": str(
            (archive or {}).get("url") or (archive or {}).get("browser_download_url") or ""
        ),
        "archive_parts_manifest_name": f"{archive_name}.parts.json" if parts_manifest else "",
        "archive_parts_manifest_url": str(
            (parts_manifest or {}).get("url")
            or (parts_manifest or {}).get("browser_download_url")
            or ""
        ),
        "archive_parts_json": json.dumps(part_assets, separators=(",", ":")),
        "checksum_name": checksum_name,
        "checksum_url": str(
            checksum.get("url") or checksum.get("browser_download_url") or ""
        ),
        "manifest_name": manifest_name,
        "manifest_url": str(manifest.get("url") or manifest.get("browser_download_url") or ""),
        "signature_name": signature_name,
        "signature_url": str(signature.get("url") or signature.get("browser_download_url") or ""),
        "sbom_name": sbom_name,
        "sbom_url": str(sbom.get("url") or sbom.get("browser_download_url") or ""),
    }
    if not all(result[key] for key in ("checksum_url", "manifest_url", "signature_url", "sbom_url")):
        continue
    if not result["archive_url"] and not result["archive_parts_manifest_url"]:
        continue
    print(json.dumps(result))
    break
else:
    suffix = f":{requested_tag}" if requested_tag else ""
    raise SystemExit(f"compatible release with checksum not found{suffix}")
PY
fi

eval "$(
  python3 - "$RELEASE_META" <<'PY'
import json
import shlex
from pathlib import Path
import sys

meta = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
for key, value in meta.items():
    print(f"{key.upper()}={shlex.quote(str(value))}")
PY
)"

printf 'release_tag=%s\n' "$TAG"
printf 'release_asset=%s\n' "$ARCHIVE_NAME"
INSTALLED_TAG=""
if [[ -f "$ROOT_DIR/.release-tag" ]]; then
  INSTALLED_TAG="$(head -n 1 "$ROOT_DIR/.release-tag" | tr -d '\r\n')"
fi
printf 'installed_release_tag=%s\n' "${INSTALLED_TAG:-none}"
if [[ "$CHECK_ONLY" -eq 1 ]]; then
  if [[ "$INSTALLED_TAG" == "$TAG" ]]; then
    printf 'release_update_status=current\n'
  else
    printf 'release_update_status=available\n'
  fi
  exit 0
fi
if [[ "$INSTALLED_TAG" == "$TAG" && "$FORCE" -eq 0 && -z "$EXPECTED_COMMIT" ]]; then
  printf 'release_update_status=already_current\n'
  exit 0
fi

if [[ -n "$LOCAL_RELEASE_DIR" ]]; then
  : "${ARCHIVE_PATH:?local archive path missing}"
  : "${CHECKSUM_PATH:?local checksum path missing}"
  : "${MANIFEST_PATH:?local manifest path missing}"
  : "${SIGNATURE_PATH:?local signature path missing}"
  : "${SBOM_PATH:?local SBOM path missing}"
  printf 'release_source=local_signed_bundle\n'
else
  python3 "$SCRIPT_DIR/scripts/release_disk_capacity.py" download "$WORK_DIR" "$DOWNLOAD_BYTES"
  ARCHIVE_PATH="$WORK_DIR/$ARCHIVE_NAME"
  CHECKSUM_PATH="$WORK_DIR/$CHECKSUM_NAME"
  MANIFEST_PATH="$WORK_DIR/$MANIFEST_NAME"
  SIGNATURE_PATH="$WORK_DIR/$SIGNATURE_NAME"
  SBOM_PATH="$WORK_DIR/$SBOM_NAME"
  if [[ -n "${ARCHIVE_URL:-}" ]]; then
    download_file "$ARCHIVE_URL" "$ARCHIVE_PATH"
  else
    RELEASE_PARTS_TOOL="${APP_RELEASE_PARTS_TOOL:-$ROOT_DIR/scripts/release_asset_parts.py}"
    [[ -f "$RELEASE_PARTS_TOOL" && ! -L "$RELEASE_PARTS_TOOL" ]] ||
      die "release_parts_tool_missing"
    PARTS_MANIFEST_PATH="$WORK_DIR/$ARCHIVE_PARTS_MANIFEST_NAME"
    download_file "$ARCHIVE_PARTS_MANIFEST_URL" "$PARTS_MANIFEST_PATH"
    PARTS_ROWS="$WORK_DIR/release-parts.tsv"
    python3 -c '
import json, os, re, sys
parts = json.loads(sys.argv[1])
allow_file = bool(os.environ.get("APP_RELEASES_JSON_FILE"))
if not isinstance(parts, list) or len(parts) < 2:
    raise SystemExit("release part metadata is incomplete")
for index, part in enumerate(parts):
    name = part.get("name", "") if isinstance(part, dict) else ""
    url = part.get("url", "") if isinstance(part, dict) else ""
    valid_url = url.startswith("https://") or (allow_file and url.startswith("file://"))
    if not re.fullmatch(r"[A-Za-z0-9._-]+[.]part[0-9]{3}", name) or not valid_url:
        raise SystemExit("release part metadata is invalid")
    print(f"{name}\t{url}")
' "$ARCHIVE_PARTS_JSON" > "$PARTS_ROWS"
    while IFS=$'\t' read -r part_name part_url; do
      [[ -n "$part_name" && -n "$part_url" ]] || die "release_part_metadata_invalid"
      download_file "$part_url" "$WORK_DIR/$part_name"
    done < "$PARTS_ROWS"
    python3 "$RELEASE_PARTS_TOOL" assemble "$PARTS_MANIFEST_PATH" \
      --root "$WORK_DIR" --output "$ARCHIVE_PATH" >/dev/null
  fi
  download_file "$CHECKSUM_URL" "$CHECKSUM_PATH"
  download_file "$MANIFEST_URL" "$MANIFEST_PATH"
  download_file "$SIGNATURE_URL" "$SIGNATURE_PATH"
  download_file "$SBOM_URL" "$SBOM_PATH"
fi

RELEASE_ALLOWED_SIGNERS="${APP_RELEASE_ALLOWED_SIGNERS_FILE:-$ROOT_DIR/configs/release_allowed_signers}"
RELEASE_MANIFEST_TOOL="${APP_RELEASE_MANIFEST_TOOL:-$ROOT_DIR/scripts/security/release_manifest.py}"
[[ -f "$RELEASE_ALLOWED_SIGNERS" && ! -L "$RELEASE_ALLOWED_SIGNERS" ]] ||
  die "release_allowed_signers_missing"
[[ -f "$RELEASE_MANIFEST_TOOL" && ! -L "$RELEASE_MANIFEST_TOOL" ]] ||
  die "release_manifest_verifier_missing"
command -v ssh-keygen >/dev/null 2>&1 || die "release_signature_verifier_missing"
if ! ssh-keygen -q -Y verify \
  -f "$RELEASE_ALLOWED_SIGNERS" \
  -I release \
  -n agent-runtime-release \
  -s "$SIGNATURE_PATH" < "$MANIFEST_PATH"; then
  die "release_manifest_signature_invalid"
fi
printf 'release_signature=verified\n'
MANIFEST_DIGEST="$(hash_file "$MANIFEST_PATH")"

MANIFEST_RECORD="$WORK_DIR/verified-manifest.json"
commit_args=()
if [[ -n "$EXPECTED_COMMIT" ]]; then
  commit_args+=(--expected-commit "$EXPECTED_COMMIT")
fi
python3 "$RELEASE_MANIFEST_TOOL" verify \
  --artifact "$ARCHIVE_PATH" \
  --sbom "$SBOM_PATH" \
  --manifest "$MANIFEST_PATH" \
  --expected-target "$RUST_TARGET" \
  --expected-package-root "$APP_RELEASE_ARTIFACT_ID" \
  ${commit_args[@]+"${commit_args[@]}"} > "$MANIFEST_RECORD" ||
  die "release_manifest_invalid"
MANIFEST_VERSION="$(python3 - "$MANIFEST_RECORD" <<'PY'
import json
from pathlib import Path
import sys

print(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))["release"]["version"])
PY
)"
MANIFEST_COMMIT="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["release"]["commit"])' "$MANIFEST_RECORD")"

EXPECTED_HASH="$(awk 'NR == 1 {print tolower($1)}' "$CHECKSUM_PATH")"
[[ "$EXPECTED_HASH" =~ ^[0-9a-f]{64}$ ]] || die "invalid_release_checksum_file"
ACTUAL_HASH="$(hash_file "$ARCHIVE_PATH")"
[[ "$ACTUAL_HASH" == "$EXPECTED_HASH" ]] || die "release_checksum_mismatch"
printf 'release_checksum=verified\n'
if [[ "$INSTALLED_TAG" == "$TAG" && "$FORCE" -eq 0 &&
      -f "$ROOT_DIR/.release-manifest-digest" &&
      "$(head -n 1 "$ROOT_DIR/.release-manifest-digest")" == "$MANIFEST_DIGEST" ]]; then
  printf 'release_update_status=already_current\n'
  exit 0
fi

if [[ -f "$ROOT_DIR/VERSION" ]]; then
  INSTALLED_VERSION="$(head -n 1 "$ROOT_DIR/VERSION" | tr -d '\r\n')"
  python3 - "$INSTALLED_VERSION" "$MANIFEST_VERSION" <<'PY' ||
import re
import sys

def version(value):
    match = re.fullmatch(r"(?:v)?([0-9]+)\.([0-9]+)\.([0-9]+)", value)
    if not match:
        raise SystemExit("release_version_invalid")
    return tuple(map(int, match.groups()))

if version(sys.argv[2]) < version(sys.argv[1]):
    raise SystemExit("release_version_downgrade_rejected")
PY
  die "release_version_downgrade_rejected"
fi

EXTRACT_DIR="$WORK_DIR/extract"
mkdir -p "$EXTRACT_DIR"
python3 - "$ARCHIVE_PATH" "$EXTRACT_DIR" "$APP_RELEASE_ARTIFACT_ID" "$SCRIPT_DIR/scripts" <<'PY'
from pathlib import Path, PurePosixPath
import errno
import inspect
import sys
import tarfile

archive = Path(sys.argv[1])
destination = Path(sys.argv[2])
app_id = sys.argv[3]
sys.path.insert(0, sys.argv[4])
from release_disk_capacity import check_extraction

with tarfile.open(archive, "r:gz") as package:
    members = package.getmembers()
    if not members:
        raise SystemExit("release archive is empty")
    for member in members:
        path = PurePosixPath(member.name)
        if path.is_absolute() or ".." in path.parts:
            raise SystemExit(f"unsafe release path: {member.name}")
        if not path.parts or path.parts[0] != app_id:
            raise SystemExit(f"release path is outside an accepted package root: {member.name}")
        if member.issym() or member.islnk() or member.isdev():
            raise SystemExit(f"unsupported release entry: {member.name}")
    check_extraction(destination, members)
    try:
        if "filter" in inspect.signature(package.extractall).parameters:
            package.extractall(destination, members=members, filter="fully_trusted")
        else:
            package.extractall(destination, members=members)
    except OSError as error:
        if error.errno == errno.EDQUOT:
            raise SystemExit("release_staging_quota_exceeded") from None
        if error.errno == errno.ENOSPC:
            raise SystemExit("release_staging_space_exhausted") from None
        raise
PY

if [[ -d "$EXTRACT_DIR/$APP_RELEASE_ARTIFACT_ID" ]]; then
  PACKAGE_DIR="$EXTRACT_DIR/$APP_RELEASE_ARTIFACT_ID"
else
  die "release_package_root_missing:$APP_RELEASE_ARTIFACT_ID"
fi
if [[ -f "$PACKAGE_DIR/scripts/security/release-compact-update.json" ]]; then
  [[ "$PREFER_COMPACT" -eq 1 && "$ARCHIVE_NAME" == "$APP_RELEASE_ARTIFACT_ID-update-$TAG.tar.gz" ]] ||
    die "compact_release_requires_existing_pi_installation"
  printf 'release_profile=compact_update\n'
elif [[ "$ARCHIVE_NAME" == "$APP_RELEASE_ARTIFACT_ID-update-$TAG.tar.gz" ]]; then
  die "compact_release_manifest_missing"
fi
[[ "$(head -n 1 "$PACKAGE_DIR/VERSION" | tr -d '\r\n')" == "$MANIFEST_VERSION" ]] ||
  die "release_package_version_manifest_mismatch"
[[ -x "$PACKAGE_DIR/target/release/clawd" ]] ||
  die "release_package_missing_clawd"
python3 "$SCRIPT_DIR/scripts/verify_release_binary.py" \
  "$PACKAGE_DIR/target/release/clawd" "$RUST_TARGET"

if [[ -f "$PACKAGE_DIR/scripts/security/release-db-compatibility.json" ]]; then
  [[ -f "$PACKAGE_DIR/scripts/release_readiness.py" ]] || die "release_readiness_tool_missing"
  READINESS_TOOL="$WORK_DIR/release_readiness.py"
  cp "$PACKAGE_DIR/scripts/release_readiness.py" "$READINESS_TOOL"
  DATABASE_EPOCH="$(python3 "$READINESS_TOOL" preflight --root "$ROOT_DIR" \
    --package "$PACKAGE_DIR" --commit "$MANIFEST_COMMIT")" || die "release_readiness_preflight_failed"
fi

# Drop only our download after admission, before backup and atomic-copy peaks.
# A caller-supplied signed bundle remains available for reuse and recovery.
if [[ -z "$LOCAL_RELEASE_DIR" && "$ARCHIVE_PATH" == "$WORK_DIR/$ARCHIVE_NAME" && \
      -f "$ARCHIVE_PATH" && ! -L "$ARCHIVE_PATH" ]]; then
  rm -f -- "$ARCHIVE_PATH"
  printf 'release_download_cache=released_after_verification\n'
fi

skillctl_error_code() {
  python3 -c '
import json
import sys

for line in reversed(sys.stdin.read().splitlines()):
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    error = value.get("error") if isinstance(value, dict) else None
    code = error.get("code") if isinstance(error, dict) else None
    if isinstance(code, str):
        print(code)
        break
'
}

run_bundled_skill_install() {
  local skill_name="$1"
  shift
  local install_output=""
  local error_code=""
  if install_output="$("$@" 2>&1)"; then
    return 0
  fi
  error_code="$(printf '%s\n' "$install_output" | skillctl_error_code)"
  if [[ "$error_code" == "install_resource_insufficient" ]]; then
    printf 'bundled_skill_install=skipped skill=%s error_code=%s\n' \
      "$skill_name" "$error_code"
    return 20
  fi
  printf '%s\n' "$install_output" >&2
  return 1
}

configure_bundled_toolchains() {
  local runtime_root="$1"
  local python_bin="$runtime_root/prebuilt/toolchains/python/bin/python3"
  local node_bin_dir="$runtime_root/prebuilt/toolchains/node/bin"
  local host_bin_dir="$runtime_root/prebuilt/toolchains/host/bin"
  if [[ ! -x "$python_bin" && ! -x "$node_bin_dir/node" ]]; then
    return 0
  fi
  [[ -x "$python_bin" ]] || die "bundled_python_runtime_missing"
  [[ -x "$node_bin_dir/node" ]] || die "bundled_node_runtime_missing"
  APP_PYTHON_BIN="$python_bin"
  export APP_PYTHON_BIN
  configure_python3_with_tomllib || die "bundled_python_runtime_invalid"
  if [[ -d "$host_bin_dir" ]]; then
    for tool in git ffmpeg ffprobe tesseract chromium whisper-cli; do
      [[ -x "$host_bin_dir/$tool" ]] || die "bundled_host_tool_missing:$tool"
    done
    PATH="$host_bin_dir${PATH:+:$PATH}"
    APP_BUNDLED_CHROMIUM_PATH="$host_bin_dir/chromium"
    export PATH APP_BUNDLED_CHROMIUM_PATH
  fi
  PATH="$node_bin_dir${PATH:+:$PATH}"
  export PATH
}

bootstrap_bundled_release_skills() {
  local runtime_root="$1"
  local package_root="$2"
  local marker="$package_root/prebuilt/bundled-skill-bootstrap-v1.json"
  [[ -f "$marker" ]] || return 0
  [[ -d "$package_root/prebuilt/skill-storage" ]] ||
    die "bundled_skill_storage_missing"
  [[ -x "$runtime_root/target/release/clawd" ]] ||
    die "bundled_skill_bootstrap_clawd_missing"
  [[ -x "$runtime_root/target/release/skillctl" ]] ||
    die "bundled_skill_bootstrap_skillctl_missing"
  [[ -f "$runtime_root/configs/config.toml" ]] ||
    die "bundled_skill_bootstrap_config_missing"
  configure_bundled_toolchains "$runtime_root"
  local -a resource_skipped_skills=()

  while IFS=$'\t' read -r skill_name manifest_relative; do
    [[ -n "$skill_name" && -n "$manifest_relative" ]] || continue
    manifest_path="$runtime_root/$manifest_relative"
    if run_bundled_skill_install "$skill_name" \
      "$runtime_root/target/release/skillctl" install-precompiled \
        "$manifest_path" \
        "$runtime_root" \
        "$runtime_root/data/skill-packages" \
        "$runtime_root/prebuilt/skill-packages"; then
      :
    elif [[ "$?" -eq 20 ]]; then
      resource_skipped_skills+=("$skill_name")
      continue
    else
      return 1
    fi
  done < <(
    python3 - "$marker" <<'PY'
import json
import re
from pathlib import Path
import sys

value = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
if value.get("schema_version") != 1 or value.get("install_all_bundled_skills") is not True:
    raise SystemExit("bundled_skill_bootstrap_marker_invalid")
packages = value.get("packages")
if not isinstance(packages, list) or not packages:
    raise SystemExit("bundled_skill_bootstrap_packages_missing")
for package in packages:
    if not isinstance(package, dict):
        raise SystemExit("bundled_skill_bootstrap_package_invalid")
    skill = package.get("skill_name")
    manifest = package.get("manifest_path")
    if not isinstance(skill, str) or not re.fullmatch(r"[a-z0-9][a-z0-9_.-]{0,95}", skill):
        raise SystemExit("bundled_skill_bootstrap_skill_invalid")
    if not isinstance(manifest, str) or not re.fullmatch(r"[A-Za-z0-9_./-]+", manifest):
        raise SystemExit("bundled_skill_bootstrap_manifest_invalid")
    path = Path(manifest)
    if path.is_absolute() or ".." in path.parts:
        raise SystemExit("bundled_skill_bootstrap_manifest_unsafe")
    print(f"{skill}\t{manifest}")
PY
  )
  python3 "$runtime_root/scripts/seed_bundled_skill_storage.py" \
    --source "$package_root/prebuilt/skill-storage" \
    --destination "$runtime_root/data/skills"
  (
    cd "$runtime_root"
    local -a bootstrap_args=(
      --config "$runtime_root/configs/config.toml"
      --bootstrap-bundled-skills
    )
    # Bash 3.2 treats an empty array as unset under `set -u`.
    for skill_name in ${resource_skipped_skills[@]+"${resource_skipped_skills[@]}"}; do
      bootstrap_args+=(--skip-bundled-skill "$skill_name")
    done
    APP_PRODUCT_IDENTITY_CONFIG="$runtime_root/configs/product_identity.toml" \
      "$runtime_root/target/release/clawd" \
        "${bootstrap_args[@]}"
  )
  printf 'bundled_skill_bootstrap=completed\n'
}

converge_installed_bundled_skills() {
  local runtime_root="$1"
  local package_root="$runtime_root/data/skill-packages"
  local skillctl="$runtime_root/target/release/skillctl"
  local clawd="$runtime_root/target/release/clawd"
  local config="$runtime_root/configs/config.toml"
  local inventory

  [[ -x "$skillctl" && -x "$clawd" && -f "$config" ]] || return 0
  configure_bundled_toolchains "$runtime_root"
  inventory="$(mktemp "${TMPDIR:-/tmp}/agent-bundled-skills.XXXXXX")"
  python3 - "$runtime_root" "$package_root" > "$inventory" <<'PY'
from pathlib import Path
import json
import sys
import tomllib

root = Path(sys.argv[1])
package_root = Path(sys.argv[2])
for manifest in sorted((root / "optional_skills").glob("*/skill.toml")):
    try:
        value = tomllib.loads(manifest.read_text(encoding="utf-8"))
        package = value["package"]
        build = value["build"]
        skill = package["name"]
        version = package["version"]
        adapter = build["adapter"]
        # Only the canonical optional_skills/<package.name> directory is a
        # release-owned package source. Local pre-upgrade copies may keep a
        # valid manifest for rollback/debugging, but must never participate in
        # admission convergence or downgrade the active immutable package.
        if manifest.parent.name != skill:
            continue
        current_path = package_root / skill / "current.json"
        if not current_path.is_file():
            continue
        current = json.loads(current_path.read_text(encoding="utf-8"))
        installed_version = current.get("version", "")
    except (KeyError, OSError, json.JSONDecodeError, tomllib.TOMLDecodeError) as error:
        raise SystemExit(f"bundled_skill_inventory_invalid: {manifest}: {error}") from error
    relative = manifest.relative_to(root).as_posix()
    print(f"{skill}\t{version}\t{installed_version}\t{adapter}\t{relative}")
PY

  local skill_name release_version installed_version adapter manifest_relative manifest_path install_status
  while IFS=$'\t' read -r skill_name release_version installed_version adapter manifest_relative; do
    [[ -n "$skill_name" ]] || continue
    if [[ "$installed_version" == "$release_version" ]] && \
      "$skillctl" receipt-verify "$package_root" "$skill_name" >/dev/null 2>&1; then
      continue
    fi
    manifest_path="$runtime_root/$manifest_relative"
    printf 'bundled_skill_repair=started skill=%s installed=%s release=%s adapter=%s\n' \
      "$skill_name" "$installed_version" "$release_version" "$adapter"
    install_status=0
    case "$adapter" in
      cargo)
        [[ -d "$runtime_root/prebuilt/skill-packages/$skill_name" ]] || {
          rm -f "$inventory"
          die "bundled_skill_precompiled_package_missing:$skill_name"
        }
        run_bundled_skill_install "$skill_name" \
          "$skillctl" install-precompiled \
            "$manifest_path" "$runtime_root" "$package_root" \
            "$runtime_root/prebuilt/skill-packages" || install_status=$?
        ;;
      python|node|go|prebuilt|generic_process|http_json)
        # Release packages carry locked runner sources and offline/native
        # dependencies. --network acknowledges the manifest policy; adapters
        # still refuse lifecycle scripts and source-build fallback.
        run_bundled_skill_install "$skill_name" \
          "$skillctl" install-local \
            "$manifest_path" "$runtime_root" "$package_root" --network || install_status=$?
        ;;
      *)
        rm -f "$inventory"
        die "bundled_skill_adapter_unsupported:$skill_name:$adapter"
        ;;
    esac
    if [[ "$install_status" -eq 20 ]]; then
      continue
    elif [[ "$install_status" -ne 0 ]]; then
      rm -f "$inventory"
      return "$install_status"
    fi
    "$skillctl" receipt-verify "$package_root" "$skill_name" >/dev/null
    (
      cd "$runtime_root"
      "$clawd" --config "$config" --repair-bundled-skill "$skill_name" >/dev/null
    )
    printf 'bundled_skill_repair=completed skill=%s version=%s\n' \
      "$skill_name" "$release_version"
  done < "$inventory"
  rm -f "$inventory"
}

preserve_deployment_files() {
  python3 - "$@" "$MANIFEST_RECORD" <<'PY'
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys

operation, source, target, storage, managed_file, manifest_file = sys.argv[1:]
source, target, storage = map(lambda value: Path(value).resolve(), (source, target, storage))

def safe_path(root, name):
    relative = PurePosixPath(name)
    if relative.is_absolute() or '..' in relative.parts:
        raise SystemExit('release_preservation_path_invalid')
    path = root / name
    if not path.parent.resolve().is_relative_to(root):
        raise SystemExit('release_preservation_parent_invalid')
    return path

def copy_entry(src, dst):
    dst.parent.mkdir(parents=True, exist_ok=True)
    temporary = dst.with_name(dst.name + '.preserve-new')
    if os.path.lexists(temporary):
        temporary.unlink()
    if src.is_symlink():
        temporary.symlink_to(os.readlink(src))
    else:
        shutil.copy2(src, temporary)
    os.replace(temporary, dst)

if operation == 'validate-document-targets':
    for name in Path(managed_file).read_text().splitlines():
        if PurePosixPath(name).parts[:1] == ('docs',):
            safe_path(source, name)
elif operation == 'restore':
    record = json.loads((storage / 'inventory.json').read_text())
    for name in record['files']:
        copy_entry(safe_path(storage / 'files', name), safe_path(target, name))
    operator_logs = target / 'scripts/nl_suite_logs'
    if operator_logs.is_dir() and not operator_logs.is_symlink():
        os.chmod(operator_logs, 0o700)
    print(f"release_preserved_files={len(record['files'])}")
elif operation in ('capture-source', 'capture-package'):
    storage.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.chmod(storage, 0o700)
    names = set()
    if operation == 'capture-source' and os.path.lexists(source / '.git'):
        def git(*args):
            return subprocess.run(['git', '-C', str(source), *args], capture_output=True, check=True).stdout
        try:
            head = git('rev-parse', 'HEAD').decode().strip()
            expected = json.loads(Path(manifest_file).read_text())['release']['commit']
            if head != expected:
                raise SystemExit('workspace_update_local_source_conflicts: source_revision_mismatch')
            managed = Path(managed_file).read_text().splitlines()
            git('diff', '--quiet', 'HEAD', '--', *managed)
            tracked = git('ls-files', '-z', '--', *managed).split(b'\0')
        except (OSError, subprocess.CalledProcessError) as error:
            raise SystemExit('workspace_update_local_source_conflicts: source_not_clean') from error
        for raw in tracked:
            if not raw:
                continue
            name = os.fsdecode(raw)
            src = safe_path(source, name)
            if not os.path.lexists(target / name) and (src.is_file() or src.is_symlink()):
                names.add(name)
    for suffix in ('so', 'dylib'):
        for relative in ('build-pyfix/lib', 'python/cryptoauthlib'):
            name = f'pi_app/vendor/cryptoauthlib/{relative}/libcryptoauth.{suffix}'
            src = safe_path(source, name)
            if (src.is_file() or src.is_symlink()) and not os.path.lexists(target / name):
                names.add(name)
    for src in (source / 'pi_app').glob('.agent_small_screen_*'):
        if src.is_file() and not src.is_symlink():
            names.add(src.relative_to(source).as_posix())
    operator_logs = source / 'scripts/nl_suite_logs'
    if operator_logs.is_symlink():
        names.add('scripts/nl_suite_logs')
    elif operator_logs.is_dir():
        for path in operator_logs.rglob('*'):
            if path.is_file() or path.is_symlink():
                names.add(path.relative_to(source).as_posix())
            elif not path.is_dir():
                raise SystemExit('release_operator_evidence_entry_invalid')
    elif os.path.lexists(operator_logs):
        raise SystemExit('release_operator_evidence_root_invalid')
    for name in sorted(names):
        copy_entry(safe_path(source, name), safe_path(storage / 'files', name))
    (storage / 'inventory.json').write_text(json.dumps({'schema_version': 1, 'files': sorted(names)}))
else:
    raise SystemExit('release_preservation_operation_invalid')
PY
}

if [[ "$PACKAGE_MODE" -eq 1 ]]; then
  PACKAGE_STAGE_DIR="$(mktemp -d "$ROOT_PARENT/.${ROOT_NAME}-release-stage.XXXXXX")"
  STAGED_ROOT="$PACKAGE_STAGE_DIR/runtime"
  python3 "$SCRIPT_DIR/scripts/release_disk_capacity.py" package_stage \
    "$ROOT_DIR" "$PACKAGE_DIR" "$PACKAGE_STAGE_DIR"
  cp -a "$PACKAGE_DIR" "$STAGED_ROOT"

  merge_runtime_directory() {
    local relative="$1"
    local source="$ROOT_DIR/$relative"
    local target="$STAGED_ROOT/$relative"
    [[ -d "$source" ]] || return 0
    mkdir -p "$target"
    if [[ "$relative" == "data" ]]; then
      # The stage lives beside ROOT_DIR on the same filesystem. Preserve large
      # runtime databases/package caches without requiring a second full copy;
      # local state keeps the same precedence as the previous copy overlay.
      python3 - "$source" "$target" <<'PY'
import os
from pathlib import Path
import shutil
import sys

source, target = map(Path, sys.argv[1:])

def link_replace(src, dst):
    if os.path.lexists(dst):
        os.unlink(dst)
    os.link(src, dst)
    return dst

shutil.copytree(source, target, dirs_exist_ok=True, symlinks=True, copy_function=link_replace)
PY
    else
      cp -a "$source/." "$target/"
    fi
  }

  printf 'release_package_step=preserving_runtime_state\n'
  for relative in \
    configs \
    data \
    logs \
    .pids \
    .agent-system \
    .agent-runtime \
    run \
    skills_output \
    external_skills \
    .release-backups \
    image/download; do
    merge_runtime_directory "$relative"
  done

  # Preserve locally added optional package directories that are not part of
  # this release, while keeping release-owned bundled packages authoritative.
  if [[ -d "$ROOT_DIR/optional_skills" ]]; then
    mkdir -p "$STAGED_ROOT/optional_skills"
    while IFS= read -r local_skill_dir; do
      skill_name="$(basename "$local_skill_dir")"
      [[ ! -e "$STAGED_ROOT/optional_skills/$skill_name" ]] || continue
      cp -a "$local_skill_dir" "$STAGED_ROOT/optional_skills/$skill_name"
    done < <(
      find "$ROOT_DIR/optional_skills" \
        -mindepth 1 -maxdepth 1 -type d | LC_ALL=C sort
    )
  fi

  # The base skill registry is immutable release metadata, not host-local
  # runtime state. Restore the packaged copy after merging configs so upgrades
  # cannot keep capability/version/resource contracts from an older release.
  if [[ -f "$PACKAGE_DIR/configs/skills_registry.toml" ]]; then
    cp -a "$PACKAGE_DIR/configs/skills_registry.toml" \
      "$STAGED_ROOT/configs/skills_registry.toml"
  fi

  mkdir -p "$STAGED_ROOT/target/release"
  if [[ -d "$ROOT_DIR/target/release" ]]; then
    while IFS= read -r runtime_binary; do
      binary_name="$(basename "$runtime_binary")"
      if [[ ! -e "$STAGED_ROOT/target/release/$binary_name" ]]; then
        cp -a "$runtime_binary" "$STAGED_ROOT/target/release/$binary_name"
      fi
    done < <(find "$ROOT_DIR/target/release" -mindepth 1 -maxdepth 1 -type f | LC_ALL=C sort)
  fi

  for runtime_file in \
    "$ROOT_DIR"/.env \
    "$ROOT_DIR"/.env.local \
    "$ROOT_DIR"/.env.*.local \
    "$ROOT_DIR"/*.env \
    "$ROOT_DIR"/runtime_env*.sh \
    "$ROOT_DIR"/pi_app/.agent_small_screen_*; do
    [[ -f "$runtime_file" ]] || continue
    relative="${runtime_file#"$ROOT_DIR/"}"
    mkdir -p "$(dirname "$STAGED_ROOT/$relative")"
    cp -a "$runtime_file" "$STAGED_ROOT/$relative"
  done

  [[ -x "$STAGED_ROOT/target/release/clawd" ]] ||
    die "release_package_staged_clawd_missing"
  [[ -f "$STAGED_ROOT/configs/config.toml" ]] ||
    die "release_package_staged_config_missing"
  [[ ! -e "$STAGED_ROOT/.git" ]] ||
    die "release_package_staged_git_metadata_present"
  preserve_deployment_files capture-package "$ROOT_DIR" "$PACKAGE_DIR" \
    "$PACKAGE_STAGE_DIR/preserved-files" ""
  preserve_deployment_files restore "$ROOT_DIR" "$STAGED_ROOT" \
    "$PACKAGE_STAGE_DIR/preserved-files" ""
  bootstrap_bundled_release_skills "$STAGED_ROOT" "$STAGED_ROOT"
  converge_installed_bundled_skills "$STAGED_ROOT"

  BACKUP_ROOT="$ROOT_PARENT/.${ROOT_NAME}-release-mode-backups"
  TIMESTAMP="$(date -u +%Y%m%dT%H%M%SZ)"
  BACKUP_DIR="$BACKUP_ROOT/source-${TIMESTAMP}-$$"
  mkdir -p "$BACKUP_ROOT"
  chmod 700 "$BACKUP_ROOT"
  printf '%s\n' "$TAG" > "$STAGED_ROOT/.release-tag"
  printf '%s\n' "$BACKUP_DIR" > "$STAGED_ROOT/.release-rollback"
  printf '%s\n' "$MANIFEST_DIGEST" > "$STAGED_ROOT/.release-manifest-digest"
  printf '%s\n' "$MANIFEST_COMMIT" > "$STAGED_ROOT/.release-source-commit"

  printf 'release_package_step=activating\n'
  mv "$ROOT_DIR" "$BACKUP_DIR"
  PACKAGE_MODE_ORIGINAL_MOVED=1
  if ! mv "$STAGED_ROOT" "$ROOT_DIR"; then
    mv "$BACKUP_DIR" "$ROOT_DIR" || true
    PACKAGE_MODE_ORIGINAL_MOVED=0
    die "release_package_activation_failed"
  fi
  configure_bundled_toolchains "$ROOT_DIR"
  python3 "$BACKUP_RETENTION_TOOL" mark source "$BACKUP_ROOT" "$BACKUP_DIR"

  if [[ -x "$ROOT_DIR/build-ui-nginx.sh" && -f "$ROOT_DIR/UI/dist/index.html" ]]; then
    "$ROOT_DIR/build-ui-nginx.sh" --copy-if-configured
  fi

  if [[ "$RESTART_MODE" == "none" ]]; then
    printf 'runtime_restart=deferred\n'
  elif [[ "$RUNTIME_WAS_ACTIVE" -eq 1 || "$RESTART_MODE" == "always" ]]; then
    restart_runtime
    verify_restarted_release
  else
    printf 'runtime_restart=skipped_inactive\n'
  fi

  PACKAGE_MODE_COMMITTED=1
  # The active package now owns the hard-linked runtime data. The rollback
  # directory is a source-code backup, so retaining a second data tree would
  # keep stale database/package-cache links alive and waste space over time.
  rm -rf "$BACKUP_DIR/data"
  printf 'deployed_release_tag=%s\n' "$TAG"
  printf 'release_package_backup=%s\n' "$BACKUP_DIR"

  python3 "$BACKUP_RETENTION_TOOL" prune source "$BACKUP_ROOT" "$BACKUP_DIR" --keep "$KEEP_BACKUPS" --apply ||
    printf 'release_backup_prune=failed\n' >&2

  printf 'release_package_status=enabled\n'
  printf 'release_update_status=deployed\n'
  exit 0
fi

TIMESTAMP="$(date -u +%Y%m%dT%H%M%SZ)"
BACKUP_DIR="$(python3 - "$ROOT_DIR/.release-backups" "${INSTALLED_TAG:-unversioned}" "$TIMESTAMP" <<'PY'
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

root = Path(sys.argv[1])
if not re.fullmatch(r'[A-Za-z0-9._+-]{1,160}', sys.argv[2]):
    raise SystemExit('release_installed_tag_invalid')
if root.is_symlink() or (root.exists() and not root.is_dir()):
    raise SystemExit('release_backup_root_invalid')
root.mkdir(mode=0o700, exist_ok=True)
descriptor = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
try:
    if os.geteuid() != 0 and os.fstat(descriptor).st_uid != os.geteuid():
        raise SystemExit('release_backup_owner_invalid')
    os.fchmod(descriptor, 0o700)
finally:
    os.close(descriptor)
print(tempfile.mkdtemp(prefix=f'{sys.argv[2]}-{sys.argv[3]}-', dir=root))
PY
)"
MANAGED_PATHS_FILE="$WORK_DIR/managed-paths.txt"
EXISTING_PATHS_FILE="$WORK_DIR/existing-paths.txt"
NEW_CONFIG_PATHS_FILE="$WORK_DIR/new-config-paths.txt"
: > "$MANAGED_PATHS_FILE"
: > "$EXISTING_PATHS_FILE"
: > "$NEW_CONFIG_PATHS_FILE"

for relative in \
  prompts \
  migrations \
  scripts \
  component_start \
  pi_app \
  prebuilt/toolchains \
  UI/dist; do
  [[ -e "$PACKAGE_DIR/$relative" ]] || continue
  printf '%s\n' "$relative" >> "$MANAGED_PATHS_FILE"
done

if [[ -d "$PACKAGE_DIR/services/wa-web-bridge" ]]; then
  while IFS= read -r bridge_file; do
    [[ -f "$bridge_file" ]] || continue
    printf '%s\n' "${bridge_file#"$PACKAGE_DIR/"}" >> "$MANAGED_PATHS_FILE"
  done < <(
    find "$PACKAGE_DIR/services/wa-web-bridge" \
      -mindepth 1 -maxdepth 1 -type f | LC_ALL=C sort
  )
fi

for relative in \
  README.md \
  README.zh-CN.md \
  USAGE.md \
  VERSION \
  agentctl \
  install-agent-cmd.sh \
  stop-agent.sh \
  build-ui-nginx.sh \
  deploy-ui-nginx.sh \
  docs/release_installation.md \
  docs/release_installation.zh-CN.md \
  docs/developer_build.md \
  start-all.sh \
  start-all-bin.sh \
  deploy-github-release.sh \
  install-latest-release.sh; do
  [[ -e "$PACKAGE_DIR/$relative" ]] || continue
  printf '%s\n' "$relative" >> "$MANAGED_PATHS_FILE"
done

if [[ -f "$PACKAGE_DIR/configs/skills_registry.toml" ]]; then
  printf '%s\n' "configs/skills_registry.toml" >> "$MANAGED_PATHS_FILE"
fi

while IFS= read -r binary; do
  [[ -f "$binary" ]] || continue
  printf 'target/release/%s\n' "$(basename "$binary")" >> "$MANAGED_PATHS_FILE"
done < <(find "$PACKAGE_DIR/target/release" -mindepth 1 -maxdepth 1 -type f | LC_ALL=C sort)

for manifest_root in crates/skills external_skills; do
  [[ -d "$PACKAGE_DIR/$manifest_root" ]] || continue
  while IFS= read -r manifest; do
    [[ -f "$manifest" ]] || continue
    printf '%s\n' "${manifest#"$PACKAGE_DIR/"}" >> "$MANAGED_PATHS_FILE"
  done < <(
    find "$PACKAGE_DIR/$manifest_root" \
      -mindepth 2 -maxdepth 2 -type f -name skill.toml | LC_ALL=C sort
  )
done

# Bundled optional sources and their offline dependency payloads are immutable
# release content. Replace each complete package directory so an upgrade cannot
# combine a new manifest with stale runner code or omit release wheels.
if [[ -d "$PACKAGE_DIR/optional_skills" ]]; then
  while IFS= read -r skill_dir; do
    [[ -d "$skill_dir" && -f "$skill_dir/skill.toml" ]] || continue
    printf '%s\n' "${skill_dir#"$PACKAGE_DIR/"}" >> "$MANAGED_PATHS_FILE"
  done < <(
    find "$PACKAGE_DIR/optional_skills" \
      -mindepth 1 -maxdepth 1 -type d | LC_ALL=C sort
  )
fi

# The packaged data tree contains repository-maintained proactive receipts only.
# Install those directories individually so optional/external runtime receipts
# that exist only on this host remain untouched.
if [[ -d "$PACKAGE_DIR/data/skill-packages" ]]; then
  while IFS= read -r receipt_dir; do
    [[ -d "$receipt_dir" ]] || continue
    printf 'data/skill-packages/%s\n' "$(basename "$receipt_dir")" >> "$MANAGED_PATHS_FILE"
  done < <(
    find "$PACKAGE_DIR/data/skill-packages" \
      -mindepth 1 -maxdepth 1 -type d | LC_ALL=C sort
  )
fi
if [[ -d "$PACKAGE_DIR/prebuilt/skill-packages" ]]; then
  printf '%s\n' "prebuilt/skill-packages" >> "$MANAGED_PATHS_FILE"
fi
printf '%s\n' ".release-tag" >> "$MANAGED_PATHS_FILE"
printf '%s\n' ".release-rollback" >> "$MANAGED_PATHS_FILE"
printf '%s\n' ".release-manifest-digest" >> "$MANAGED_PATHS_FILE"
printf '%s\n' ".release-source-commit" >> "$MANAGED_PATHS_FILE"

preserve_deployment_files validate-document-targets "$ROOT_DIR" "$PACKAGE_DIR" \
  "$BACKUP_DIR/preserved-files" "$MANAGED_PATHS_FILE"
preserve_deployment_files capture-source "$ROOT_DIR" "$PACKAGE_DIR" \
  "$BACKUP_DIR/preserved-files" "$MANAGED_PATHS_FILE"

while IFS= read -r relative; do
  [[ -n "$relative" ]] || continue
  if [[ -e "$ROOT_DIR/$relative" ]]; then
    printf '%s\n' "$relative" >> "$EXISTING_PATHS_FILE"
  fi
done < "$MANAGED_PATHS_FILE"
python3 "$SCRIPT_DIR/scripts/release_disk_capacity.py" rollback \
  "$ROOT_DIR" "$BACKUP_DIR" "$EXISTING_PATHS_FILE"
(
  umask 077
  if [[ -s "$EXISTING_PATHS_FILE" ]]; then
    tar -czf "$BACKUP_DIR/files.tar.gz" -C "$ROOT_DIR" -T "$EXISTING_PATHS_FILE"
  else
    tar -czf "$BACKUP_DIR/files.tar.gz" --files-from /dev/null
  fi
)
cp "$MANAGED_PATHS_FILE" "$BACKUP_DIR/managed-paths.txt"
cp "$EXISTING_PATHS_FILE" "$BACKUP_DIR/existing-paths.txt"

if [[ -d "$PACKAGE_DIR/configs" ]]; then
  while IFS= read -r source; do
    relative="${source#"$PACKAGE_DIR/"}"
    if [[ ! -e "$ROOT_DIR/$relative" ]] && ! grep -Fxq -- "$relative" "$MANAGED_PATHS_FILE"; then
      printf '%s\n' "$relative" >> "$NEW_CONFIG_PATHS_FILE"
    fi
  done < <(find "$PACKAGE_DIR/configs" -type f | LC_ALL=C sort)
fi
cp "$NEW_CONFIG_PATHS_FILE" "$BACKUP_DIR/new-config-paths.txt"
python3 "$BACKUP_RETENTION_TOOL" mark files "$ROOT_DIR/.release-backups" "$BACKUP_DIR"

# Keep the running installer's helper available even when scripts is replaced.
CAPACITY_TOOL="$WORK_DIR/release_disk_capacity.py"
cp "$SCRIPT_DIR/scripts/release_disk_capacity.py" "$CAPACITY_TOOL"
python3 "$CAPACITY_TOOL" replace \
  "$ROOT_DIR" "$PACKAGE_DIR" "$MANAGED_PATHS_FILE" "$NEW_CONFIG_PATHS_FILE"

install_managed_path() {
  local relative="$1"
  local source="$PACKAGE_DIR/$relative"
  local target="$ROOT_DIR/$relative"
  local parent temp
  parent="$(dirname "$target")"
  temp="$parent/.$(basename "$target").agent-new.$$"
  mkdir -p "$parent"
  rm -rf "$temp"
  if ! python3 "$CAPACITY_TOOL" stage_install "$source" "$temp"; then
    rm -rf -- "$temp"
    return 1
  fi
  rm -rf "$target"
  mv "$temp" "$target"
}

DEPLOY_STARTED=1
while IFS= read -r relative; do
  [[ -n "$relative" ]] || continue
  case "$relative" in
    .release-tag|.release-rollback|.release-manifest-digest|.release-source-commit) continue ;;
  esac
  install_managed_path "$relative"
done < "$MANAGED_PATHS_FILE"

if [[ -d "$PACKAGE_DIR/configs" ]]; then
  while IFS= read -r relative; do
    [[ -n "$relative" ]] || continue
    mkdir -p "$(dirname "$ROOT_DIR/$relative")"
    python3 "$CAPACITY_TOOL" stage_install \
      "$PACKAGE_DIR/$relative" "$ROOT_DIR/$relative"
  done < "$NEW_CONFIG_PATHS_FILE"
fi
preserve_deployment_files restore "$ROOT_DIR" "$ROOT_DIR" \
  "$BACKUP_DIR/preserved-files" ""
bootstrap_bundled_release_skills "$ROOT_DIR" "$PACKAGE_DIR"
converge_installed_bundled_skills "$ROOT_DIR"
printf '%s\n' "$TAG" > "$ROOT_DIR/.release-tag"
printf '%s\n' "$BACKUP_DIR" > "$ROOT_DIR/.release-rollback"
printf '%s\n' "$MANIFEST_DIGEST" > "$ROOT_DIR/.release-manifest-digest"
rm -f -- "$ROOT_DIR/.release-source-commit"
printf '%s\n' "$MANIFEST_COMMIT" > "$ROOT_DIR/.release-source-commit"

if [[ -x "$ROOT_DIR/build-ui-nginx.sh" && -f "$ROOT_DIR/UI/dist/index.html" ]]; then
  "$ROOT_DIR/build-ui-nginx.sh" --copy-if-configured
fi

if [[ "$RESTART_MODE" == "none" ]]; then
  printf 'runtime_restart=deferred\n'
elif [[ "$RUNTIME_WAS_ACTIVE" -eq 1 || "$RESTART_MODE" == "always" ]]; then
  restart_runtime
  verify_restarted_release
else
  printf 'runtime_restart=skipped_inactive\n'
fi

DEPLOY_COMMITTED=1
printf 'deployed_release_tag=%s\n' "$TAG"
printf 'release_backup=%s\n' "$BACKUP_DIR"

python3 "$BACKUP_RETENTION_TOOL" prune files "$ROOT_DIR/.release-backups" "$BACKUP_DIR" --keep "$KEEP_BACKUPS" --apply ||
  printf 'release_backup_prune=failed\n' >&2

printf 'release_update_status=deployed\n'
