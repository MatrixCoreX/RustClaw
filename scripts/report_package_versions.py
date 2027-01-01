#!/usr/bin/env python3
"""Read-only review of installed package versions. No version is a deletion candidate.

Example: python3 scripts/report_package_versions.py --packages data/skill-packages
The two pointers are only labels. A running process, a lease or an older
generation can also reference these directories. Sizes may share hard links.
"""
import argparse
import json
import os
from pathlib import Path
import re
import stat

if __package__:
    from .report_storage_usage import inventory
else:
    from report_storage_usage import inventory


def directory(path, device):
    meta = path.lstat()
    return stat.S_ISDIR(meta.st_mode) and meta.st_dev == device


def pointer(path, names, device):
    meta = path.lstat()
    if not stat.S_ISREG(meta.st_mode) or meta.st_dev != device or meta.st_size > 65536:
        raise ValueError("invalid pointer")
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        data = json.loads(stream.read(65537))
    if (not isinstance(data, dict) or data.get("schema_version") != 1
            or not isinstance(data.get("install_dir"), str) or data["install_dir"] not in names
            or not isinstance(data.get("version"), str) or not data["version"]
            or not re.fullmatch("[0-9a-f]{64}", str(data.get("receipt_digest")))):
        raise ValueError("invalid pointer")
    return data["install_dir"]


def review(packages: Path):
    device = packages.lstat().st_dev
    if not directory(packages, device):
        raise ValueError("expected a package directory")
    rows = []
    skipped = 0
    for skill in sorted(packages.iterdir()):
        folder = skill / "versions"
        try:
            if not directory(skill, device) or not directory(folder, device):
                skipped += 1
                continue
            scan = inventory(folder)
            names = {name for name in scan["groups"] if directory(folder / name, device)}
        except OSError:
            skipped += 1
            continue
        skipped += len(scan["groups"]) - len(names)
        try:
            current = pointer(skill / "current.json", names, device)
            try:
                previous = pointer(skill / "previous.json", names, device)
            except FileNotFoundError:
                previous = None
            labels = {previous: "previous", current: "current"}
        except (OSError, ValueError, RecursionError):
            labels = {}
        for name in sorted(names):
            rows.append({"skill": skill.name, "directory": name,
                         "pointer": labels.get(name, "other" if labels else "unknown"),
                         **scan["groups"][name]})
    return {"schema_version": 1, "read_only": True, "group_sizes_additive": False,
            "notice": "Pointer labels only. Leases and generations may reference any version.",
            "skipped_entries": skipped, "versions": sorted(rows, key=lambda v: -v["apparent_bytes"])}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--packages", required=True, type=Path)
    print(json.dumps(review(parser.parse_args().packages), ensure_ascii=False, indent=2))
