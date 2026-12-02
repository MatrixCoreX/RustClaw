"""Retain the active rollback and prune only backups owned by the release installer."""
import argparse
import json
import os
from pathlib import Path
import shutil
import tempfile

MARKER = ".agent-release-backup.json"


def backup_root(root, active):
    if root.is_symlink() or active.is_symlink() or not active.is_dir():
        raise ValueError("release_backup_path_invalid")
    root, active = root.resolve(strict=True), active.resolve(strict=True)
    if active.parent != root or (os.geteuid() != 0 and root.stat().st_uid != os.geteuid()):
        raise ValueError("release_backup_path_invalid")
    return root, active


def owned(path, kind):
    marker = path / MARKER
    if path.is_symlink() or not path.is_dir() or marker.is_symlink() or not marker.is_file():
        return False
    try:
        return marker.stat().st_size <= 1024 and json.loads(marker.read_text()) == {
            "schema_version": 1, "kind": kind,
        }
    except (OSError, ValueError):
        return False


def mark(root, active, kind):
    _, active = backup_root(root, active)
    with tempfile.NamedTemporaryFile(mode="w", dir=active, delete=False) as handle:
        temp = Path(handle.name)
        try:
            json.dump({"schema_version": 1, "kind": kind}, handle)
            handle.close()
            temp.replace(active / MARKER)
        finally:
            temp.unlink(missing_ok=True)


def prune(root, active, kind, keep, *, apply=False):
    root, active = backup_root(root, active)
    if not owned(active, kind) or keep < 0:
        raise ValueError("release_backup_retention_invalid")
    managed = sorted(
        (path for path in root.iterdir() if path != active and owned(path, kind)),
        key=lambda path: (path.stat().st_mtime_ns, path.name),
        reverse=True,
    )
    candidates = managed[max(0, keep - 1):]
    if apply:
        for candidate in candidates:
            if owned(candidate, kind):
                shutil.rmtree(candidate)
    return len(candidates)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("mark", "prune"))
    parser.add_argument("kind", choices=("files", "source"))
    parser.add_argument("root", type=Path)
    parser.add_argument("active", type=Path)
    parser.add_argument("--keep", type=int, default=1)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    if args.action == "mark":
        mark(args.root, args.active, args.kind)
    else:
        count = prune(args.root, args.active, args.kind, args.keep, apply=args.apply)
        print(f"release_backup_prune_{'applied' if args.apply else 'eligible'}={count}")


if __name__ == "__main__":
    main()
