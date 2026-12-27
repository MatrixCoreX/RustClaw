#!/usr/bin/env python3
"""Archive explicitly selected, finished verification downloads without losing evidence."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import time

from clean_dev_artifacts import require_idle

MIB = 1024**2


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def select(root, manifest, age):
    if age < 0 or not manifest:
        raise ValueError('invalid_policy')
    result = {}
    cutoff = time.time() - age
    for name, expected in sorted(manifest.items()):
        rel = Path(name)
        path = root / rel
        if (rel.is_absolute() or '..' in rel.parts or rel.as_posix() != name
                or len(rel.parts) < 2 or any(c in name for c in '\r\n\0')
                or path.resolve() != path or path.suffix not in {'.apk', '.zip'}
                or any(part in ('.git', 'dist', 'target', 'data', 'models', 'skill-packages')
                       for part in rel.parts)):
            raise ValueError('unsafe_path')
        meta = path.lstat()
        if (not stat.S_ISREG(meta.st_mode) or meta.st_nlink != 1
                or meta.st_dev != root.stat().st_dev or meta.st_uid != os.getuid()
                or max(meta.st_ctime, meta.st_mtime) > cutoff):
            raise ValueError('active_or_unowned_file')
        if digest(path) != expected:
            raise ValueError('verification_digest_changed')
        result[name] = dict(sha256=expected, allocated=meta.st_blocks * 512,
                            inode=meta.st_ino, mtime=meta.st_mtime_ns, size=meta.st_size)
    return result


def archive(root, manifest, age=86400, apply=False, reserve=512*MIB, pressure=None):
    root = root.resolve(strict=True)
    if reserve < 0 or root.stat().st_uid != os.getuid():
        raise ValueError('invalid_root_or_reserve')
    free = shutil.disk_usage(root).free
    if pressure is not None and free >= pressure:
        return {'mode': 'above_budget', 'available': free}
    files = select(root, manifest, age)
    total = sum(x['allocated'] for x in files.values())
    if not apply:
        return {'mode': 'preview', 'count': len(files), 'allocated': total, 'available': free}
    paths = [root / name for name in files]
    require_idle(paths)
    directory = Path(tempfile.mkdtemp(prefix='retained-downloads-', dir=root))
    package = directory / 'copies.tar.zst'
    report = directory / 'files.json'
    sums = directory / 'SHA256SUMS'
    # Bound the writer even if the input is incompressible.
    import resource
    cap = min(total, shutil.disk_usage(root).free - reserve - MIB)
    if cap <= 0:
        directory.rmdir()
        raise ValueError('insufficient_headroom')

    def limit():
        resource.setrlimit(resource.RLIMIT_FSIZE, (cap, cap))

    ready = False
    try:
        subprocess.run(['tar', '--format=posix', '-I', 'zstd -q --long=29 -T1 -5',
                        '-cf', package, '--', *files], cwd=root, check=True, preexec_fn=limit)
        subprocess.run(['tar', '-I', 'zstd -q --long=29', '-df', package], cwd=root, check=True)
        listed = subprocess.check_output(['tar', '-I', 'zstd -q --long=29', '-tf', package],
                                         text=True).splitlines()
        if sorted(listed) != sorted(files):
            raise RuntimeError('inventory_mismatch')
        report.write_text(json.dumps(dict(root=str(root), files=files), indent=2))
        sums.write_text(''.join(digest(f)+'  '+f.name+'\n' for f in (package, report)))
        for file in (package, report, sums, directory, root):
            fd = os.open(file, os.O_RDONLY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        stored = sum(f.stat().st_blocks * 512 for f in (package, report, sums, directory))
        if stored >= total:
            raise ValueError('no_space_saved')
        require_idle(paths)
        if select(root, manifest, age) != files:
            raise RuntimeError('source_changed')
        ready = True
        for path, original in zip(paths, files.values()):
            if path.lstat().st_ino != original['inode'] or digest(path) != original['sha256']:
                raise RuntimeError('source_changed')
            path.unlink()
        return {'mode': 'archived', 'count': len(files), 'directory': str(directory),
                'freed': total - stored, 'available': shutil.disk_usage(root).free}
    finally:
        if not ready:
            for path in (package, sums, report):
                path.unlink(missing_ok=True)
            directory.rmdir()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('verification_root', type=Path)
    parser.add_argument('finished_manifest', type=Path)
    parser.add_argument('--age-hours', type=int, default=24)
    parser.add_argument('--reserve-mib', type=int, default=512)
    parser.add_argument('--below-mib', type=int)
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    os.umask(0o077)
    print(json.dumps(archive(args.verification_root, json.loads(args.finished_manifest.read_text()),
                             args.age_hours*3600, args.apply, args.reserve_mib*MIB,
                             None if args.below_mib is None else args.below_mib*MIB)))
