#!/usr/bin/env python3
"""Check immutable model trees and reject moved SDK refs before building.

This is an early diagnostic only. Installation still verifies the exact
upstream revision on both sides of every actual model download.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import subprocess
import sys

import pinned_model_snapshot

SOURCE = Path(__file__).resolve().parents[2] / "crates/clawd/src/http/ui_routes/managed_runtime_assets.rs"


def pins(text: str) -> list[tuple[str, str, str]]:
    # Keep the runtime catalog as the only source of truth. If its format
    # changes, do not silently skip a record or assume default revisions.
    _, _, catalog = text.partition("fn managed_runtime_asset_catalog()")
    catalog = catalog.split("\n}", 1)[0]
    entries = re.split(r"\bManagedRuntimeAssetDefinition\s*\{", catalog)[1:]
    result = []
    for entry in entries:
        fields = dict(re.findall(r'^\s*(\w+):\s*"([^"]+)"\s*,', entry, re.M))
        source = fields.get("source", "")
        ref = fields.get("remote_ref", "")
        commit = fields.get("expected_commit", "")
        if not (fields.get("provider") == "modelscope"
                and re.fullmatch(r"[\w-]+/[\w.-]+", source)
                and re.fullmatch(r"refs/(?:heads|tags)/[\w./-]+(?:\^\{\})?", ref)
                and re.fullmatch(r"[a-f0-9]{40}", commit)):
            raise ValueError("Cannot read an exact model pin from the runtime catalog")
        if fields.get("selector") == "commit":
            ref = "commit"
        elif ref not in (f"refs/heads/{fields.get('selector')}", f"refs/tags/{fields.get('selector')}^{{}}"):
            raise ValueError("Model selector does not match the reviewed ref")
        result.append((source, ref, commit))
    if not result or len(result) != len(re.findall(r"\bexpected_commit\s*:", catalog)):
        raise ValueError("Missing or incomplete runtime asset catalog")
    return result


def check(source: str, ref: str, expected: str) -> None:
    if ref == "commit":
        pinned_model_snapshot.verify(source, expected)
        print(f"Verified immutable runtime files {source} {expected}", flush=True)
        return
    remote = f"https://www.modelscope.cn/{source}.git"
    output = subprocess.check_output(
        ["git", "ls-remote", "--exit-code", "--", remote, ref],
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
        text=True, timeout=45,
    )
    matches = [row[0] for line in output.splitlines()
               if len(row := line.split()) == 2 and row[1] == ref]
    if matches != [expected]:
        actual = matches[0] if len(matches) == 1 else "missing or ambiguous"
        raise ValueError(f"runtime_asset_revision_mismatch source={source} ref={ref} "
                         f"expected={expected} actual={actual}. Review upstream changes "
                         "and verify runtime file checksums before updating the pin.")
    print(f"Release asset verified {source} {ref} {expected}", flush=True)


def main() -> int:
    try:
        for pin in pins(SOURCE.read_text(encoding="utf-8")):
            check(*pin)
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        print(f"Release asset preflight failed: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
