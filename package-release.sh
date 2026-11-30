#!/usr/bin/env bash
# 打包「开盒即用」发布包：仅含预编译二进制、前端构建产物(UI/dist)、配置、脚本等；
# 不含 UI 源码、不含主程序(Rust) 源码；解压即可运行，无需编译或构建。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=/dev/null
source "${SCRIPT_DIR}/scripts/shell_compat.sh"
configure_platform_command_path
configure_python3_with_tomllib
# shellcheck source=/dev/null
source "${SCRIPT_DIR}/scripts/version_info.sh"
cd "$SCRIPT_DIR"

# Keep macOS resource forks and Finder metadata out of portable release
# archives. Apple tools honor these variables during copies and tar creation;
# they are harmless on other Unix hosts.
export COPYFILE_DISABLE=1
export COPY_EXTENDED_ATTRIBUTES_DISABLE=1

EXPLICIT_RELEASE_BIN_DIR="${APP_RELEASE_BIN_DIR:-}"
TRACKED_RELEASE_DIR="$SCRIPT_DIR/release-bin"
BUILD_RELEASE_DIR="${APP_BUILD_RELEASE_DIR:-$SCRIPT_DIR/target/release}"

if [[ -f "$HOME/.cargo/env" ]]; then
  . "$HOME/.cargo/env"
fi

resolve_release_bin() {
  local name="$1"
  if [[ -n "$EXPLICIT_RELEASE_BIN_DIR" ]]; then
    printf '%s\n' "$EXPLICIT_RELEASE_BIN_DIR/$name"
    return
  fi
  if [[ -x "$TRACKED_RELEASE_DIR/$name" ]]; then
    printf '%s\n' "$TRACKED_RELEASE_DIR/$name"
    return
  fi
  printf '%s\n' "$BUILD_RELEASE_DIR/$name"
}

# Prefer a prepared release config; step 5.3 rejects embedded credentials.
if [[ -f "$SCRIPT_DIR/configs/config.release.sanitized.toml" ]]; then
  SANITIZED_CONFIG="$SCRIPT_DIR/configs/config.release.sanitized.toml"
elif [[ -f "$SCRIPT_DIR/configs/config.toml" ]]; then
  SANITIZED_CONFIG="$SCRIPT_DIR/configs/config.toml"
else
  echo "Missing config: need configs/config.toml or configs/config.release.sanitized.toml"
  exit 1
fi

echo "[1/6] Pack only (no build); discover runtime release binaries..."
WORKSPACE_METADATA_FILE="$(mktemp)"
cargo metadata --no-deps --format-version 1 >"$WORKSPACE_METADATA_FILE"
HOST_RUST_TARGET="$(rustc -vV | sed -n 's/^host: //p')"
if [[ -z "$HOST_RUST_TARGET" ]]; then
  echo "Unable to determine the host Rust target."
  exit 1
fi
APP_PACKAGE_TARGET="${APP_PACKAGE_TARGET:-$HOST_RUST_TARGET}"
INSTALL_ALL_BUNDLED_SKILLS="${APP_RELEASE_INSTALL_ALL_BUNDLED_SKILLS:-0}"
COMPACT_UPDATE="${APP_RELEASE_COMPACT_UPDATE:-0}"
MANIFEST_SCOPE=all-runners
if [[ "$COMPACT_UPDATE" == "1" ]]; then
  [[ "$APP_PACKAGE_TARGET" == "aarch64-unknown-linux-gnu" && "$INSTALL_ALL_BUNDLED_SKILLS" == "0" ]] || {
    echo "Compact runtime updates require the Pi aarch64 release profile." >&2
    exit 1
  }
  MANIFEST_SCOPE=update-runners
fi
RELEASE_PYTHON_RUNTIME_ROOT="${APP_RELEASE_PYTHON_RUNTIME_ROOT:-}"
RELEASE_NODE_RUNTIME_ROOT="${APP_RELEASE_NODE_RUNTIME_ROOT:-}"
RELEASE_HOST_TOOLS_ROOT="${APP_RELEASE_HOST_TOOLS_ROOT:-}"
if [[ "$INSTALL_ALL_BUNDLED_SKILLS" == "1" ]]; then
  [[ "$APP_PACKAGE_TARGET" == "$HOST_RUST_TARGET" ]] || {
    echo "A full bundled-skill Release must be packaged on its native target: host=$HOST_RUST_TARGET target=$APP_PACKAGE_TARGET" >&2
    exit 1
  }
  case "$APP_PACKAGE_TARGET" in
    *-linux-*|*-apple-darwin) ;;
    *)
      echo "Full bundled-skill installation is supported only by native Linux and macOS Release packages." >&2
      exit 1
      ;;
  esac
  [[ -n "$RELEASE_PYTHON_RUNTIME_ROOT" ]] || {
    echo "Full bundled-skill Release requires APP_RELEASE_PYTHON_RUNTIME_ROOT." >&2
    exit 1
  }
  [[ -n "$RELEASE_NODE_RUNTIME_ROOT" ]] || {
    echo "Full bundled-skill Release requires APP_RELEASE_NODE_RUNTIME_ROOT." >&2
    exit 1
  }
  if [[ "$APP_PACKAGE_TARGET" == *-apple-darwin ]]; then
    [[ -n "$RELEASE_HOST_TOOLS_ROOT" ]] || {
      echo "Full macOS bundled-skill Release requires APP_RELEASE_HOST_TOOLS_ROOT." >&2
      exit 1
    }
  fi
fi
BUILD_EXCLUDED_PACKAGES="$(
  python3 "$SCRIPT_DIR/scripts/skill_store_packages.py" \
    --scope build-excludes --target "$APP_PACKAGE_TARGET" --format packages
)"
export BUILD_EXCLUDED_PACKAGES
echo "Package target: $APP_PACKAGE_TARGET"

REQUIRED_BINS_RAW="$(
  python3 - "$WORKSPACE_METADATA_FILE" <<'PY'
import json
import os
import sys

with open(sys.argv[1], "r", encoding="utf-8") as handle:
    data = json.load(handle)
workspace_members = set(data.get("workspace_members", []))
excluded_packages = {
    value.strip()
    for value in os.environ.get("BUILD_EXCLUDED_PACKAGES", "").splitlines()
    if value.strip()
}
bins = set()

for pkg in data.get("packages", []):
    if pkg.get("id") not in workspace_members:
        continue
    if pkg.get("name") in excluded_packages:
        continue
    for target in pkg.get("targets", []):
        kinds = target.get("kind", [])
        if "bin" in kinds:
            name = (target.get("name") or "").strip()
            if name:
                bins.add(name)

for name in sorted(bins):
    print(name)
PY
)"
rm -f "$WORKSPACE_METADATA_FILE"
array_from_string_lines REQUIRED_BINS "$REQUIRED_BINS_RAW"

if [[ "${#REQUIRED_BINS[@]}" -eq 0 ]]; then
  echo "No workspace binaries discovered."
  exit 1
fi

for bin in "${REQUIRED_BINS[@]}"; do
  bin_path="$(resolve_release_bin "$bin")"
  if [[ ! -x "$bin_path" ]]; then
    echo "Missing release binary: $bin_path"
    exit 1
  fi
done

echo "[2/6] UI: pack existing UI/dist if present (no build)..."
if [[ -d "$SCRIPT_DIR/UI/dist" ]] && [[ -f "$SCRIPT_DIR/UI/dist/index.html" ]]; then
  echo "UI/dist found, will include in package."
else
  echo "UI/dist missing or incomplete; refusing an unusable Release package." >&2
  exit 1
fi

echo "[3/6] Prepare staging directory..."
STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "$STAGE_ROOT"' EXIT
STAGE_PROJECT_DIR="$STAGE_ROOT/$APP_RELEASE_ARTIFACT_ID"
mkdir -p "$STAGE_PROJECT_DIR"

copy_if_exists() {
  local rel="$1"
  if [[ -e "$SCRIPT_DIR/$rel" ]]; then
    mkdir -p "$STAGE_PROJECT_DIR/$(dirname "$rel")"
    cp -R "$SCRIPT_DIR/$rel" "$STAGE_PROJECT_DIR/$rel"
  else
    echo "Warning: skip missing path: $rel"
  fi
}

copy_bundled_runtime() {
  local source="$1"
  local name="$2"
  local required_relative="$3"
  local resolved=""
  resolved="$(python3 - "$source" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1]).expanduser().resolve(strict=True)
if not path.is_dir():
    raise SystemExit("bundled runtime root is not a directory")
print(path)
PY
  )"
  [[ -x "$resolved/$required_relative" ]] || {
    echo "Bundled $name runtime is incomplete: $resolved/$required_relative" >&2
    exit 1
  }
  local destination="$STAGE_PROJECT_DIR/prebuilt/toolchains/$name"
  python3 - "$resolved" "$destination" <<'PY'
from pathlib import Path
import shutil
import sys

source = Path(sys.argv[1])
destination = Path(sys.argv[2])
shutil.copytree(source, destination, symlinks=False, dirs_exist_ok=True)
links = [path for path in destination.rglob("*") if path.is_symlink()]
if links:
    raise SystemExit(f"bundled runtime still contains symlinks: {links[0]}")
PY
  [[ -x "$destination/$required_relative" ]] || {
    echo "Bundled $name runtime was not copied correctly." >&2
    exit 1
  }
}

prune_staged_receipt_versions() {
  local receipt_root="$1"
  STAGED_RECEIPT_ROOT="$receipt_root" python3 - <<'PY'
import json
import os
import shutil
from pathlib import Path

root = Path(os.environ["STAGED_RECEIPT_ROOT"])
for skill_dir in sorted(path for path in root.iterdir() if path.is_dir()):
    current_path = skill_dir / "current.json"
    if not current_path.is_file():
        raise SystemExit(f"missing receipt pointer: {current_path}")
    try:
        current = json.loads(current_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise SystemExit(f"invalid receipt pointer: {current_path}: {error}") from error
    install_dir = current.get("install_dir")
    if (
        not isinstance(install_dir, str)
        or not install_dir
        or Path(install_dir).name != install_dir
        or install_dir in {".", ".."}
    ):
        raise SystemExit(f"unsafe receipt install_dir: {current_path}")
    versions_dir = skill_dir / "versions"
    selected_dir = versions_dir / install_dir
    if not selected_dir.is_dir() or selected_dir.is_symlink():
        raise SystemExit(f"missing selected receipt version: {selected_dir}")
    for candidate in versions_dir.iterdir():
        if candidate.name == install_dir:
            continue
        if candidate.is_dir() and not candidate.is_symlink():
            shutil.rmtree(candidate)
        else:
            candidate.unlink()
PY
}

remove_macos_archive_metadata() {
  local stage_root="$1"
  STAGE_ARCHIVE_ROOT="$stage_root" python3 - <<'PY'
import os
from pathlib import Path

root = Path(os.environ["STAGE_ARCHIVE_ROOT"])
for path in root.rglob("._*"):
    if path.is_file() or path.is_symlink():
        path.unlink()
PY
  if [[ "$(detect_host_os || true)" == "macos" ]] && command -v xattr >/dev/null 2>&1; then
    xattr -cr "$stage_root"
  fi
}

copy_if_exists "configs"
copy_if_exists "prompts"
copy_if_exists "migrations"
python3 "$SCRIPT_DIR/scripts/stage_release_scripts.py" \
  "$SCRIPT_DIR/scripts" "$STAGE_PROJECT_DIR/scripts"
python3 "$SCRIPT_DIR/scripts/stage_release_pi_app.py" \
  "$SCRIPT_DIR/pi_app" "$STAGE_PROJECT_DIR/pi_app" "$APP_PACKAGE_TARGET"
copy_if_exists "services/wa-web-bridge/index.js"
copy_if_exists "services/wa-web-bridge/media-preflight.js"
copy_if_exists "services/wa-web-bridge/package.json"
copy_if_exists "services/wa-web-bridge/package-lock.json"
copy_if_exists "README.md"
copy_if_exists "README.zh-CN.md"
copy_if_exists "USAGE.md"
copy_if_exists "docs/release_installation.md"
copy_if_exists "docs/release_installation.zh-CN.md"
copy_if_exists "docs/developer_build.md"
copy_if_exists "agentctl"
copy_if_exists "install-agent-cmd.sh"
copy_if_exists "build-ui-nginx.sh"
copy_if_exists "deploy-ui-nginx.sh"
copy_if_exists "start-all.sh"
copy_if_exists "start-all-bin.sh"
copy_if_exists "component_start"
copy_if_exists "stop-agent.sh"
copy_if_exists "install-agent-cmd.sh"
copy_if_exists "deploy-github-release.sh"
copy_if_exists "install-latest-release.sh"
if [[ "$INSTALL_ALL_BUNDLED_SKILLS" == "1" ]]; then
  copy_bundled_runtime "$RELEASE_PYTHON_RUNTIME_ROOT" python "bin/python3"
  copy_bundled_runtime "$RELEASE_NODE_RUNTIME_ROOT" node "bin/node"
  if [[ "$APP_PACKAGE_TARGET" == *-linux-* ]]; then
    # env -i alone can still load a system libpython or CI's toolcache prefix.
    # Require a moved copy and SDK-style copied venvs in an isolated namespace.
    python3 "$SCRIPT_DIR/scripts/verify_linux_python_runtime.py" \
      "$STAGE_PROJECT_DIR/prebuilt/toolchains/python"
  fi
  "$STAGE_PROJECT_DIR/prebuilt/toolchains/python/bin/python3" -I -c \
    'import json, tomllib; print(json.dumps({"runtime":"python"}))' >/dev/null
  "$STAGE_PROJECT_DIR/prebuilt/toolchains/node/bin/node" \
    -e 'JSON.stringify({runtime:"node"})'
  if [[ -n "$RELEASE_HOST_TOOLS_ROOT" ]]; then
    copy_bundled_runtime "$RELEASE_HOST_TOOLS_ROOT" host "bin/ffmpeg"
    for tool in git ffmpeg ffprobe tesseract chromium whisper-cli; do
      [[ -x "$STAGE_PROJECT_DIR/prebuilt/toolchains/host/bin/$tool" ]] || {
        echo "Bundled macOS skill dependency is incomplete: $tool" >&2
        exit 1
      }
    done
    [[ -f "$STAGE_PROJECT_DIR/prebuilt/toolchains/host/share/tessdata/chi_sim.traineddata" ]]
    [[ -f "$STAGE_PROJECT_DIR/prebuilt/toolchains/host/models/whisper/ggml-base.bin" ]]
  fi
fi
while IFS= read -r manifest_path; do
  [[ -n "$manifest_path" ]] || continue
  case "$manifest_path" in
    "$SCRIPT_DIR"/*) manifest_rel="${manifest_path#"$SCRIPT_DIR"/}" ;;
    *) echo "Manifest path escapes repository: $manifest_path"; exit 1 ;;
  esac
  mkdir -p "$STAGE_PROJECT_DIR/$(dirname "$manifest_rel")"
  cp -R "$manifest_path" "$STAGE_PROJECT_DIR/$manifest_rel"
done < <(
  python3 "$SCRIPT_DIR/scripts/skill_store_packages.py" \
    --scope "$MANIFEST_SCOPE" --target "$APP_PACKAGE_TARGET" --format manifests
)
if [[ "$INSTALL_ALL_BUNDLED_SKILLS" == "1" ]]; then
  echo "Full bundled-skill Release uses verified precompiled packages; source/wheel installers are omitted."
elif [[ "$COMPACT_UPDATE" == "1" ]]; then
  python3 "$SCRIPT_DIR/scripts/stage_release_skill_sources.py" \
    --target "$APP_PACKAGE_TARGET" --destination "$STAGE_PROJECT_DIR" --compact-update
  printf '%s\n' '{"schema_version":1,"profile":"compact_update"}' \
    > "$STAGE_PROJECT_DIR/scripts/security/release-compact-update.json"
else
  python3 "$SCRIPT_DIR/scripts/stage_release_skill_sources.py" \
    --target "$APP_PACKAGE_TARGET" --destination "$STAGE_PROJECT_DIR"
  if [[ -z "${APP_RELEASE_PYTHON_WHEELS_ROOT:-}" ]]; then
    echo "Prepare native Python 3.13/3.14 dependency bundles before packaging; set APP_RELEASE_PYTHON_WHEELS_ROOT." >&2
    exit 1
  fi
  python3 "$SCRIPT_DIR/scripts/prepare_release_python_wheels.py" \
    --target "$APP_PACKAGE_TARGET" --destination "$STAGE_PROJECT_DIR" \
    --prepared-root "$APP_RELEASE_PYTHON_WHEELS_ROOT"
fi
PACKAGE_VERSION="$(app_version_from_root "$SCRIPT_DIR")"
if [[ "$PACKAGE_VERSION" == "unknown" ]]; then
  echo "Unable to resolve agent-runtime package version."
  exit 1
fi
printf '%s\n' "$PACKAGE_VERSION" > "$STAGE_PROJECT_DIR/VERSION"

if [[ -d "$SCRIPT_DIR/UI/dist" ]]; then
  mkdir -p "$STAGE_PROJECT_DIR/UI"
  cp -R "$SCRIPT_DIR/UI/dist" "$STAGE_PROJECT_DIR/UI/dist"
else
  echo "Warning: UI/dist not found, package will not include built UI assets."
fi

mkdir -p "$STAGE_PROJECT_DIR/target/release"
for bin in "${REQUIRED_BINS[@]}"; do
  cp -R "$(resolve_release_bin "$bin")" "$STAGE_PROJECT_DIR/target/release/$bin"
done

RECEIPT_SOURCE_DIR="${APP_SKILL_RECEIPTS_DIR:-$SCRIPT_DIR/target/skill-packages/$APP_PACKAGE_TARGET}"
if [[ ! -d "$RECEIPT_SOURCE_DIR" ]]; then
  echo "Missing verified proactive skill receipts: $RECEIPT_SOURCE_DIR"
  echo "Run the platform build/projection step before packaging."
  exit 1
fi
mkdir -p "$STAGE_PROJECT_DIR/data/skill-packages"
cp -R "$RECEIPT_SOURCE_DIR/." "$STAGE_PROJECT_DIR/data/skill-packages/"
prune_staged_receipt_versions "$STAGE_PROJECT_DIR/data/skill-packages"

PRECOMPILED_SOURCE_DIR="${APP_PRECOMPILED_SKILLS_DIR:-$SCRIPT_DIR/target/prebuilt-skill-packages/$APP_PACKAGE_TARGET}"
BUNDLED_SKILL_STORAGE_SOURCE_DIR="${APP_BUNDLED_SKILL_STORAGE_DIR:-$SCRIPT_DIR/target/prebuilt-skill-storage/$APP_PACKAGE_TARGET}"
SKILL_VERIFY_CLI="${APP_SKILL_VERIFY_CLI:-$SCRIPT_DIR/target/release/skillctl}"
PLATFORM_PRECOMPILED_SKILLS=()
PRECOMPILED_SCOPE="platform-precompiled"
[[ "$INSTALL_ALL_BUNDLED_SKILLS" != "1" ]] || PRECOMPILED_SCOPE="platform-on-demand"
while IFS= read -r skill_name; do
  [[ -n "$skill_name" ]] && PLATFORM_PRECOMPILED_SKILLS+=("$skill_name")
done < <(
  python3 "$SCRIPT_DIR/scripts/skill_store_packages.py" \
    --scope "$PRECOMPILED_SCOPE" --target "$APP_PACKAGE_TARGET" --format skills
)
if [[ "${#PLATFORM_PRECOMPILED_SKILLS[@]}" -gt 0 ]]; then
  if [[ ! -d "$PRECOMPILED_SOURCE_DIR" ]]; then
    echo "Missing platform Skill Store precompiles: $PRECOMPILED_SOURCE_DIR"
    echo "Run scripts/precompile_skill_store.sh $APP_PACKAGE_TARGET before packaging."
    exit 1
  fi
  if [[ ! -x "$SKILL_VERIFY_CLI" ]]; then
    echo "Missing host skill receipt verifier: $SKILL_VERIFY_CLI"
    exit 1
  fi
  for skill_name in "${PLATFORM_PRECOMPILED_SKILLS[@]}"; do
    "$SKILL_VERIFY_CLI" receipt-verify "$PRECOMPILED_SOURCE_DIR" "$skill_name" >/dev/null
  done
  mkdir -p "$STAGE_PROJECT_DIR/prebuilt/skill-packages"
  cp -R "$PRECOMPILED_SOURCE_DIR/." "$STAGE_PROJECT_DIR/prebuilt/skill-packages/"
  rm -rf "$STAGE_PROJECT_DIR/prebuilt/skill-packages/cache"
  prune_staged_receipt_versions "$STAGE_PROJECT_DIR/prebuilt/skill-packages"
  echo "Included platform Skill Store precompiles: ${PLATFORM_PRECOMPILED_SKILLS[*]}"
fi

if [[ "$INSTALL_ALL_BUNDLED_SKILLS" == "1" ]]; then
  if [[ ! -d "$BUNDLED_SKILL_STORAGE_SOURCE_DIR" ]]; then
    echo "Missing bundled skill runtime assets: $BUNDLED_SKILL_STORAGE_SOURCE_DIR" >&2
    echo "Run the bundled runtime-asset preparation step before packaging." >&2
    exit 1
  fi
  mkdir -p "$STAGE_PROJECT_DIR/prebuilt/skill-storage"
  cp -R "$BUNDLED_SKILL_STORAGE_SOURCE_DIR/." "$STAGE_PROJECT_DIR/prebuilt/skill-storage/"
  python3 - "$STAGE_PROJECT_DIR/prebuilt/bundled-skill-bootstrap-v1.json" "$SCRIPT_DIR" \
    "${PLATFORM_PRECOMPILED_SKILLS[@]}" <<'PY'
import json
from pathlib import Path
import sys
import tomllib

output = Path(sys.argv[1])
root = Path(sys.argv[2]).resolve()
skills = sorted(set(sys.argv[3:]))
registry = tomllib.loads((root / "configs/skills_registry.toml").read_text(encoding="utf-8"))
manifests = {
    item.get("name"): item.get("package_manifest")
    for item in registry.get("skills", [])
}
packages = []
for skill in skills:
    manifest = manifests.get(skill)
    if not isinstance(manifest, str) or not manifest or Path(manifest).is_absolute() or ".." in Path(manifest).parts:
        raise SystemExit(f"bundled skill manifest is invalid: {skill}")
    packages.append({"skill_name": skill, "manifest_path": manifest})
output.write_text(
    json.dumps(
        {
            "schema_version": 1,
            "install_all_bundled_skills": True,
            "packages": packages,
        },
        indent=2,
        sort_keys=True,
    ) + "\n",
    encoding="utf-8",
)
PY
  echo "Included verified bundled runtime assets from: $BUNDLED_SKILL_STORAGE_SOURCE_DIR"
fi

echo "[5/6] Apply sanitized config as configs/config.toml..."
cp -R "$SANITIZED_CONFIG" "$STAGE_PROJECT_DIR/configs/config.toml"
rm -f "$STAGE_PROJECT_DIR/configs/config.release.sanitized.toml"

echo "[5.2/6] Verify required config directories in package..."
for required_dir in \
  "$STAGE_PROJECT_DIR/configs/channels" \
  "$STAGE_PROJECT_DIR/configs/i18n"; do
  if [[ ! -d "$required_dir" ]]; then
    echo "Missing required config directory in package: $required_dir"
    exit 1
  fi
done

echo "[5.3/6] Verify packaged configs without changing their types or values..."
python3 "$SCRIPT_DIR/scripts/security/release_config_guard.py" \
  "$STAGE_PROJECT_DIR/configs"
# Validate the actual packaged identity, not just the source projection.
APP_PRODUCT_IDENTITY_CONFIG="$STAGE_PROJECT_DIR/configs/product_identity.toml" \
  bash "$SCRIPT_DIR/scripts/product_identity.sh"

echo "[5.5/6] Packaged scripts already use release defaults."

echo "[6/6] Create package in the configured bundle directory and current dir..."
BUNDLE_DIR="${APP_BUNDLE_DIR:-$HOME/${APP_RELEASE_ARTIFACT_ID}-bundle}"
mkdir -p "$BUNDLE_DIR"
TS="$(date +%Y%m%d-%H%M%S)"
PACKAGE_BASENAME="${APP_PACKAGE_BASENAME:-${APP_RELEASE_ARTIFACT_ID}-runtime-release-${TS}.tar.gz}"
OUT="$BUNDLE_DIR/$PACKAGE_BASENAME"
RELEASE_COMMIT="${APP_RELEASE_COMMIT:-}"
if [[ -z "$RELEASE_COMMIT" ]]; then
  RELEASE_COMMIT="$(git rev-parse --verify HEAD 2>/dev/null || true)"
fi
[[ "$RELEASE_COMMIT" =~ ^[0-9a-fA-F]{40}$ ]] || {
  echo "Unable to resolve a full release commit digest."
  exit 1
}
RELEASE_COMMIT_LOWER="$(printf '%s' "$RELEASE_COMMIT" | tr '[:upper:]' '[:lower:]')"
printf '%s\n' "$RELEASE_COMMIT_LOWER" > "$STAGE_PROJECT_DIR/UI/dist/.agent-ui-source-commit"
remove_macos_archive_metadata "$STAGE_ROOT"
tar -czf "$OUT" -C "$STAGE_ROOT" "$APP_RELEASE_ARTIFACT_ID"
RELEASE_SBOM="$OUT.spdx.json"
python3 "$SCRIPT_DIR/scripts/security/generate_release_sbom.py" \
  --root "$SCRIPT_DIR" \
  --output "$RELEASE_SBOM" \
  --name "$APP_RELEASE_ARTIFACT_ID" \
  --version "$PACKAGE_VERSION" \
  --commit "$RELEASE_COMMIT_LOWER"
RELEASE_MANIFEST="$OUT.manifest.json"
python3 "$SCRIPT_DIR/scripts/security/release_manifest.py" create \
  --artifact "$OUT" \
  --sbom "$RELEASE_SBOM" \
  --output "$RELEASE_MANIFEST" \
  --version "$PACKAGE_VERSION" \
  --commit "$RELEASE_COMMIT_LOWER" \
  --target "$APP_PACKAGE_TARGET" \
  --package-root "$APP_RELEASE_ARTIFACT_ID"
RELEASE_SIGNING_KEY="${APP_RELEASE_SIGNING_KEY:-$HOME/.config/agent-runtime/release-signing/release_ed25519}"
RELEASE_ALLOWED_SIGNERS="${APP_RELEASE_ALLOWED_SIGNERS_FILE:-$SCRIPT_DIR/configs/release_allowed_signers}"
[[ -f "$RELEASE_SIGNING_KEY" && ! -L "$RELEASE_SIGNING_KEY" ]] || {
  echo "Missing protected release signing key: $RELEASE_SIGNING_KEY"
  exit 1
}
[[ -f "$RELEASE_ALLOWED_SIGNERS" && ! -L "$RELEASE_ALLOWED_SIGNERS" ]] || {
  echo "Missing release allowed-signers file: $RELEASE_ALLOWED_SIGNERS"
  exit 1
}
ssh-keygen -q -Y sign \
  -f "$RELEASE_SIGNING_KEY" \
  -n agent-runtime-release \
  "$RELEASE_MANIFEST"
ssh-keygen -q -Y verify \
  -f "$RELEASE_ALLOWED_SIGNERS" \
  -I release \
  -n agent-runtime-release \
  -s "$RELEASE_MANIFEST.sig" < "$RELEASE_MANIFEST"
RELEASE_SECONDARY_SIGNING_KEY="${APP_RELEASE_SECONDARY_SIGNING_KEY:-}"
if [[ -n "$RELEASE_SECONDARY_SIGNING_KEY" ]]; then
  [[ -f "$RELEASE_SECONDARY_SIGNING_KEY" && ! -L "$RELEASE_SECONDARY_SIGNING_KEY" ]] || {
    echo "Invalid secondary release signing key: $RELEASE_SECONDARY_SIGNING_KEY"
    exit 1
  }
  secondary_input="$STAGE_ROOT/release-manifest-secondary"
  cp "$RELEASE_MANIFEST" "$secondary_input"
  ssh-keygen -q -Y sign \
    -f "$RELEASE_SECONDARY_SIGNING_KEY" \
    -n agent-runtime-release \
    "$secondary_input"
  mv "$secondary_input.sig" "$RELEASE_MANIFEST.sig.next"
  rm -f "$secondary_input"
  ssh-keygen -q -Y verify \
    -f "$RELEASE_ALLOWED_SIGNERS" \
    -I release \
    -n agent-runtime-release \
    -s "$RELEASE_MANIFEST.sig.next" < "$RELEASE_MANIFEST"
fi
LOCAL_OUT="$SCRIPT_DIR/$(basename "$OUT")"
if [[ "${APP_SKIP_LOCAL_PACKAGE_COPY:-0}" != "1" ]]; then
  cp -f "$OUT" "$LOCAL_OUT"
  cp -f "$RELEASE_SBOM" "$LOCAL_OUT.spdx.json"
  cp -f "$RELEASE_MANIFEST" "$LOCAL_OUT.manifest.json"
  cp -f "$RELEASE_MANIFEST.sig" "$LOCAL_OUT.manifest.json.sig"
  if [[ -f "$RELEASE_MANIFEST.sig.next" ]]; then
    cp -f "$RELEASE_MANIFEST.sig.next" "$LOCAL_OUT.manifest.json.sig.next"
  fi
fi

cleanup_old_packages() {
  local dir="$1"
  local keep_file="$2"
  local pattern="$dir/${APP_RELEASE_ARTIFACT_ID}-runtime-release-*.tar.gz"
  shopt -s nullglob
  set -- $pattern
  shopt -u nullglob
  local f
  for f in "$@"; do
    if [[ "$f" != "$keep_file" ]]; then
      rm -f "$f" "$f.sha256" "$f.spdx.json" "$f.manifest.json" "$f.manifest.json.sig" "$f.manifest.json.sig.next"
      echo "Removed old package: $f"
    fi
  done
}

echo "[6.5/6] Remove older release packages..."
cleanup_old_packages "$BUNDLE_DIR" "$OUT"
if [[ "${APP_SKIP_LOCAL_PACKAGE_COPY:-0}" != "1" ]]; then
  cleanup_old_packages "$SCRIPT_DIR" "$LOCAL_OUT"
fi

echo "Package created: $OUT"
ls -lh "$OUT"
echo "Signed manifest created: $RELEASE_MANIFEST"
echo "Signed SPDX SBOM created: $RELEASE_SBOM"
if [[ "${APP_SKIP_LOCAL_PACKAGE_COPY:-0}" != "1" ]]; then
  echo "Local copy created: $LOCAL_OUT"
  ls -lh "$LOCAL_OUT"
fi
