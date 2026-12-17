#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
python3 -m unittest discover -s "$ROOT_DIR/scripts/security" -p test_release_config_guard.py
python3 -m unittest discover -s "$ROOT_DIR/scripts/security" -p test_generate_release_sbom.py
TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

ARTIFACT="$TMP_ROOT/agent-runtime-test.tar.gz"
SBOM="$ARTIFACT.spdx.json"
MANIFEST="$ARTIFACT.manifest.json"
printf 'release fixture\n' > "$ARTIFACT"
python3 "$ROOT_DIR/scripts/security/generate_release_sbom.py" \
  --root "$ROOT_DIR" \
  --output "$SBOM" \
  --name agent-runtime \
  --version 0.1.8 \
  --commit 0123456789abcdef0123456789abcdef01234567
python3 "$ROOT_DIR/scripts/security/release_manifest.py" create \
  --artifact "$ARTIFACT" \
  --sbom "$SBOM" \
  --output "$MANIFEST" \
  --version 0.1.8 \
  --commit 0123456789abcdef0123456789abcdef01234567 \
  --target x86_64-unknown-linux-gnu \
  --package-root agent-runtime
python3 "$ROOT_DIR/scripts/security/release_manifest.py" verify \
  --artifact "$ARTIFACT" \
  --sbom "$SBOM" \
  --manifest "$MANIFEST" \
  --expected-target x86_64-unknown-linux-gnu \
  --expected-package-root agent-runtime \
  --expected-version 0.1.8 \
  --expected-commit 0123456789abcdef0123456789abcdef01234567 >/dev/null

python3 - "$SBOM" <<'PY'
import json
from pathlib import Path
import sys

document = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert document["spdxVersion"] == "SPDX-2.3"
assert document["dataLicense"] == "CC0-1.0"
assert len(document["packages"]) > 1
assert all(package["SPDXID"].startswith("SPDXRef-") for package in document["packages"])
PY

if python3 "$ROOT_DIR/scripts/security/release_manifest.py" verify \
  --artifact "$ARTIFACT" \
  --sbom "$SBOM" \
  --manifest "$MANIFEST" \
  --expected-target aarch64-unknown-linux-gnu \
  --expected-package-root agent-runtime >/dev/null 2>&1; then
  echo "wrong target unexpectedly verified" >&2
  exit 1
fi

if python3 "$ROOT_DIR/scripts/security/release_manifest.py" verify \
  --artifact "$ARTIFACT" \
  --sbom "$SBOM" \
  --manifest "$MANIFEST" \
  --expected-target x86_64-unknown-linux-gnu \
  --expected-package-root agent-runtime \
  --expected-commit ffffffffffffffffffffffffffffffffffffffff >"$TMP_ROOT/commit-check" 2>&1; then
  echo "wrong commit unexpectedly verified" >&2
  exit 1
fi
grep -qx "release_manifest_commit_mismatch" "$TMP_ROOT/commit-check"

cp "$SBOM" "$TMP_ROOT/tampered.spdx.json"
printf 'x' >> "$TMP_ROOT/tampered.spdx.json"
if python3 "$ROOT_DIR/scripts/security/release_manifest.py" verify \
  --artifact "$ARTIFACT" \
  --sbom "$TMP_ROOT/tampered.spdx.json" \
  --manifest "$MANIFEST" \
  --expected-target x86_64-unknown-linux-gnu \
  --expected-package-root agent-runtime >/dev/null 2>&1; then
  echo "tampered SBOM unexpectedly verified" >&2
  exit 1
fi

# Verify the actual installer rejects a same-tag package from a different commit.
(
  export APP_PRODUCT_IDENTITY_CONFIG="$ROOT_DIR/scripts/fixtures/product_identity/brand-alternate.toml"
  source "$ROOT_DIR/scripts/product_identity.sh"
  install_root="$TMP_ROOT/installation"
  bundles="$TMP_ROOT/bundles"
  mkdir "$install_root" "$bundles"
  tag="ubuntu-x86_64-v0.1.8"
  archive="$bundles/$APP_RELEASE_ARTIFACT_ID-$tag.tar.gz"
  matched_commit=0123456789abcdef0123456789abcdef01234567
  cp "$ARTIFACT" "$archive"
  cp "$SBOM" "$archive.spdx.json"
  python3 "$ROOT_DIR/scripts/security/release_manifest.py" create \
    --artifact "$archive" --sbom "$archive.spdx.json" --output "$archive.manifest.json" \
    --version 0.1.8 --commit "$matched_commit" --target x86_64-unknown-linux-gnu \
    --package-root "$APP_RELEASE_ARTIFACT_ID"
  python3 - "$archive" "$install_root" "$tag" <<'PYTEST'
import hashlib
from pathlib import Path
import sys

archive, root = map(Path, sys.argv[1:3])
manifest = Path(f"{archive}.manifest.json")
Path(f"{archive}.sha256").write_text(hashlib.sha256(archive.read_bytes()).hexdigest() + "\n")
(root / ".release-tag").write_text(sys.argv[3] + "\n")
(root / ".release-manifest-digest").write_text(hashlib.sha256(manifest.read_bytes()).hexdigest() + "\n")
PYTEST
  ssh-keygen -q -t ed25519 -N '' -f "$TMP_ROOT/test-key"
  printf 'release %s\n' "$(cat "$TMP_ROOT/test-key.pub")" >"$TMP_ROOT/test-allowed-signers"
  ssh-keygen -q -Y sign -f "$TMP_ROOT/test-key" -n agent-runtime-release "$archive.manifest.json"
  export APP_RELEASE_ALLOWED_SIGNERS_FILE="$TMP_ROOT/test-allowed-signers"
  export APP_RELEASE_MANIFEST_TOOL="$ROOT_DIR/scripts/security/release_manifest.py"
  verify_installation=(
    bash "$ROOT_DIR/deploy-github-release.sh"
    --root "$install_root" --platform ubuntu-x86_64 --tag "$tag"
    --local-release-dir "$bundles" --no-restart
  )
  if "${verify_installation[@]}" --expected-commit ffffffffffffffffffffffffffffffffffffffff \
    >"$TMP_ROOT/installer-mismatch" 2>&1; then
    echo "installer accepted the wrong commit for an installed tag" >&2
    exit 1
  fi
  grep -qx 'release_manifest_commit_mismatch' "$TMP_ROOT/installer-mismatch"
  "${verify_installation[@]}" --expected-commit "$matched_commit" >"$TMP_ROOT/installer-match"
  grep -qx 'release_signature=verified' "$TMP_ROOT/installer-match"
  grep -qx 'release_update_status=already_current' "$TMP_ROOT/installer-match"
  if "${verify_installation[@]}" --expected-base-commit "$matched_commit" --expected-commit "$matched_commit" \
    >"$TMP_ROOT/installer-base-missing" 2>&1; then
    echo "installer accepted a missing installed commit record" >&2
    exit 1
  fi
  grep -qx 'release_deploy_error=installed_release_commit_mismatch' "$TMP_ROOT/installer-base-missing"
  printf '%s\n' "$matched_commit" > "$install_root/.release-source-commit"
  if "${verify_installation[@]}" --expected-base-commit ffffffffffffffffffffffffffffffffffffffff \
    >"$TMP_ROOT/installer-base-mismatch" 2>&1; then
    echo "installer accepted the wrong installed commit" >&2
    exit 1
  fi
  grep -qx 'release_deploy_error=installed_release_commit_mismatch' "$TMP_ROOT/installer-base-mismatch"
  "${verify_installation[@]}" --expected-base-commit "$matched_commit" --expected-commit "$matched_commit" \
    >"$TMP_ROOT/installer-base-match"
  grep -qx "installed_release_commit=$matched_commit" "$TMP_ROOT/installer-base-match"
  grep -qx 'release_signature=verified' "$TMP_ROOT/installer-base-match"
  [[ ! -e "$install_root/.release-deploy.lock" ]]
)

echo "RELEASE_SUPPLY_CHAIN_TESTS ok"
