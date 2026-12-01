"""Check space for the verified release before replacing live files."""
import argparse
from collections import defaultdict
import errno
import json
from pathlib import Path
import os
import shutil
import stat
import sys


def nearest_directory(path):
    while not path.is_dir():
        parent = path.parent
        if parent == path:
            raise OSError("release_capacity_directory_missing")
        path = parent
    return path


class Capacity:
    def __init__(self):
        self.volumes = {}
        self.used = defaultdict(int)
        self.peaks = defaultdict(int)

    def volume(self, path):
        directory = nearest_directory(path)
        device = directory.stat().st_dev
        if device not in self.volumes:
            space = os.statvfs(directory)
            block = space.f_frsize or space.f_bsize
            self.volumes[device] = (directory, block, space.f_bavail * block)
        return device

    def block(self, device):
        return self.volumes[device][1]

    def allocate(self, device, size):
        self.used[device] += size
        self.peaks[device] = max(self.peaks[device], self.used[device])

    def release(self, device, size):
        self.used[device] -= size

    def require(self, phase):
        for device, peak in self.peaks.items():
            directory, block, available = self.volumes[device]
            # Allow room for filesystem metadata created alongside the payload.
            required = peak + max(1024 * 1024, 32 * block)
            if available < required:
                details = {"phase": phase, "directory": str(directory),
                           "required_bytes": required, "available_bytes": available,
                           "additional_bytes": required - available}
                print("release_disk_space_insufficient=" + json.dumps(details), file=sys.stderr)
                raise SystemExit(1)


def rounded(size, block):
    return ((size + block - 1) // block) * block


def entries(path):
    try:
        metadata = path.lstat()
    except FileNotFoundError:
        return
    yield metadata
    if stat.S_ISDIR(metadata.st_mode):
        for item in path.iterdir():
            yield from entries(item)


def copy_size(path, block):
    return sum(rounded(item.st_size, block) if stat.S_ISREG(item.st_mode) else block
               for item in entries(path))


def released_size(path, device):
    return sum(item.st_blocks * 512 for item in entries(path)
               if item.st_dev == device and stat.S_ISREG(item.st_mode) and item.st_nlink == 1)


def check_download(destination, expected_bytes):
    if expected_bytes > 0:
        capacity = Capacity()
        device = capacity.volume(destination)
        capacity.allocate(device, expected_bytes)
        capacity.require("download")


def check_extraction(destination, members):
    capacity = Capacity()
    device = capacity.volume(destination)
    block = capacity.block(device)
    capacity.allocate(device, sum(rounded(member.size, block) if member.isfile() else block
                                  for member in members))
    capacity.require("extract")


def check_rollback(root, backup, managed):
    capacity = Capacity()
    device = capacity.volume(backup)
    # Tar headers and gzip expansion are bounded even for uncompressible files.
    raw = sum(rounded(item.st_size, 512) + 2048 if stat.S_ISREG(item.st_mode) else 2048
              for relative in managed for item in entries(root / relative))
    capacity.allocate(device, raw + raw // 100 + 10240)
    capacity.require("rollback")


def check_replace(root, package, managed, new_configs):
    capacity = Capacity()
    for relative in managed + new_configs:
        target = root / relative
        device = capacity.volume(target.parent)
        source = package / relative
        if source.exists() and source.lstat().st_dev != device:
            capacity.allocate(device, copy_size(source, capacity.block(device)))
        capacity.release(device, released_size(target, device))
    capacity.require("replace")


def stage_install(source, target):
    # The verified extraction is disposable. Keep its inode when the target
    # permits rename, including when the working directory is on a small disk.
    try:
        os.rename(source, target)
        return
    except OSError as error:
        if error.errno != errno.EXDEV:
            raise
    # Bind mounts can report the same st_dev and still reject a rename.
    # Recalculate the peak before falling back to a cross-mount copy.
    capacity = Capacity()
    device = capacity.volume(target.parent)
    capacity.allocate(device, copy_size(source, capacity.block(device)))
    capacity.require("replace")
    if source.is_dir():
        shutil.copytree(source, target, symlinks=True)
    else:
        shutil.copy2(source, target, follow_symlinks=False)


def check_package_stage(root, package, stage):
    capacity = Capacity()
    device = capacity.volume(stage)
    block = capacity.block(device)
    size = copy_size(package, block)
    for relative in ("configs", "logs", "run", ".pids", ".agent-system", ".agent-runtime",
                     "skills_output", "external_skills", ".release-backups", "image/download"):
        size += copy_size(root / relative, block)
    for local in (root / "optional_skills").glob("*"):
        if local.is_dir() and not (package / "optional_skills" / local.name).exists():
            size += copy_size(local, block)
    for local in (root / "target/release").glob("*"):
        if local.is_file() and not (package / "target/release" / local.name).exists():
            size += copy_size(local, block)
    for pattern in (".env", ".env.local", ".env.*.local", "*.env", "runtime_env*.sh",
                    "pi_app/.agent_small_screen_*"):
        size += sum(copy_size(path, block) for path in root.glob(pattern) if path.is_file())
    capacity.allocate(device, size)
    capacity.require("package_stage")


def paths(filename):
    return [line for line in filename.read_text().splitlines() if line]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("download", "rollback", "replace", "stage_install", "package_stage"))
    parser.add_argument("arguments", type=Path, nargs="+")
    args = parser.parse_args()
    if args.phase == "download":
        destination, size = args.arguments
        check_download(destination, int(str(size)))
    elif args.phase == "rollback":
        root, backup, managed = args.arguments
        check_rollback(root, backup, paths(managed))
    elif args.phase == "replace":
        root, package, managed, config = args.arguments
        check_replace(root, package, paths(managed), paths(config))
    elif args.phase == "stage_install":
        stage_install(*args.arguments)
    else:
        check_package_stage(*args.arguments)


if __name__ == "__main__":
    main()
