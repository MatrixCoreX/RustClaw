"""Validate an operator-pinned split installation without assuming a full release."""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess

from runtime_checkpoint_storage import digest

PIN = '.release-backups/checkpoint-components.json'
CORE = 'target/release/clawd'
GATEWAY = 'target/release/webd'
UI_MARKER = 'UI/dist/.agent-ui-source-commit'
REQUIRED = {CORE, UI_MARKER, 'UI/dist/index.html', 'configs/skills_registry.toml'}


def private_file(root, name):
    path = root / name
    meta = path.lstat()
    if (not stat.S_ISREG(meta.st_mode) or path.resolve() != path
            or meta.st_uid != os.geteuid() or meta.st_mode & 0o077
            or meta.st_size > 1024 * 1024):
        raise ValueError('checkpoint_component_metadata_invalid')
    return path.read_bytes()


def git(root, *args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '-C', str(root), *args],
        stderr=subprocess.DEVNULL, timeout=10,
    ).strip()


def component_checkout(root, revision, source):
    """Only a local installation pin issued AFTER artifact verification is accepted.

    Bind the exact integrated checkout and both binaries. Never pick a receipt
    by mtime, trust a previous deployment or derive the pin from live bytes.
    """
    try:
        if not (root / PIN).exists():
            return False
        pin = json.loads(private_file(root, PIN))
        gateway = pin['gateway_revision']
        if (pin['schema_version'] != 1 or pin['source'] != revision
                or pin['checkout'] != source or not all(
                    isinstance(v, str) and re.fullmatch('[a-f0-9]{40}', v)
                    for v in (revision, source, gateway))):
            return False
        if git(root, 'rev-parse', '--verify', 'HEAD') != source.encode():
            return False
        for parent in (revision, gateway):
            git(root, 'merge-base', '--is-ancestor', parent, source)
        git(root, 'diff', '--quiet', '--no-ext-diff', '--no-textconv', gateway, source,
            '--', 'crates/webd')
        # Changes outside the standalone gateway, relay, CI and checkpoint
        # scripts must not be covered by a split deployment receipt.
        git(root, 'diff', '--quiet', '--no-ext-diff', '--no-textconv', revision, source,
            '--', '.', ':(exclude)crates/webd', ':(exclude)llm-relay-server',
            ':(exclude).github/workflows', ':(exclude)scripts/runtime_checkpoint.py',
            ':(exclude)scripts/runtime_checkpoint_components.py',
            ':(exclude)scripts/tests/test_runtime_checkpoint_components.py',
            ':(exclude)scripts/tests/test_runtime_vault.py')
        name = pin['installation']
        if not isinstance(name, str) or not re.fullmatch('[A-Za-z0-9_-][A-Za-z0-9_.-]*', name):
            return False
        receipt = private_file(root, Path('.release-backups') / name / 'installed-components.json')
        if hashlib.sha256(receipt).hexdigest() != pin['receipt_sha256']:
            return False
        installed = json.loads(receipt)
        files = installed['files']
        if (installed['source'] != revision or installed['signatures_ok'] is not True
                or not isinstance(files, dict) or not REQUIRED.issubset(files) or GATEWAY in files):
            return False
        for rel, expected in {**files, GATEWAY: pin['gateway_sha256']}.items():
            path = root / rel
            if (not isinstance(expected, str) or not re.fullmatch('[a-f0-9]{64}', expected)
                    or not (rel in REQUIRED or rel == GATEWAY or rel.startswith(('UI/dist/', 'prompts/')))
                    or '..' in Path(rel).parts or path.resolve() != path or not path.is_file()
                    or digest(path) != expected):
                return False
        return ((root / UI_MARKER).read_text().strip() == revision
                and git(root, 'rev-parse', '--verify', 'HEAD') == source.encode())
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        return False
