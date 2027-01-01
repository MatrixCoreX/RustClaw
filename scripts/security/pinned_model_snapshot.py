"""Install only the reviewed ModelScope payload from an immutable revision.

This file runs inside the skill environment via include_str! and is also
used by the build preflight. It must stay standard-library only.
"""
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time
from urllib.parse import urlencode
from urllib.request import urlopen

# Pinned byte lengths and SHA-256 digests, including the two LFS objects.
FILES = {
    "config.yaml": (1855, "f71e239ba36705564b5bf2d2ffd07eece07b8e3f2bbf6d2c99d8df856339ac19"),
    "configuration.json": (396, "02810a7f8e9e8aee10370a265f7e799728ce25b4c00cdbf4602b303ee395a38e"),
    "tokens.json": (352064, "a2594fc1474e78973149cba8cd1f603ebed8c39c7decb470631f66e70ce58e97"),
    "am.mvn": (11203, "29b3c740a2c0cfc6b308126d31d7f265fa2be74f3bb095cd2f143ea970896ae5"),
    "MODEL_LICENSE.md": (9525, "43e61671aac902b3b60ca4f86f66c0e2b682f1326140ff3a7a7f602b184d8f91"),
    "model.pt": (936291369, "833ca2dcfdf8ec91bd4f31cfac36d6124e0c459074d5e909aec9cabe6204a3ea"),
    "chn_jpn_yue_eng_ko_spectok.bpe.model": (377341, "aa87f86064c3730d799ddf7af3c04659151102cba548bce325cf06ba4da4e6a8"),
}


def fetch(source, revision, name=None, destination=None):
    if not (re.fullmatch(r"[\w-]+/[\w-]+", source) and re.fullmatch(r"[a-f0-9]{40}", revision)):
        raise ValueError("invalid model identity")
    base = f"https://www.modelscope.cn/api/v1/models/{source}/repo"
    query = {"Revision": revision}
    if name is None:
        base += "/files"
        query["Recursive"] = "true"
    else:
        size, expected = FILES[name]
        query["FilePath"] = name
    for attempt in range(3):
        try:
            with urlopen(base + "?" + urlencode(query), timeout=90) as response:
                if response.status != 200 or not response.geturl().startswith("https://"):
                    raise ValueError("invalid model response")
                if name is None:
                    return json.loads(response.read(2 * 1024 * 1024))
                count, digest = 0, hashlib.sha256()
                with destination.open("wb") as out:
                    while chunk := response.read(1024 * 1024):
                        count += len(chunk)
                        if count > size:
                            raise ValueError(f"model file exceeds reviewed size: {name}")
                        digest.update(chunk)
                        out.write(chunk)
                if count != size or digest.hexdigest() != expected:
                    raise ValueError(f"model file checksum mismatch: {name}")
                return
        except (OSError, http.client.HTTPException) as error:
            if attempt == 2:
                raise OSError(f"model transfer failed: {name or 'index'}") from error
            time.sleep(2 ** attempt)


def verify(source, revision):
    result = fetch(source, revision)
    data = result.get("Data") or {}
    entries = data.get("Files") or []
    # The API may return per-file commits older than the requested revision.
    # Require a full commit match and all reviewed file hashes and sizes.
    if (result.get("Code") != 200 or result.get("Success") is not True
            or data.get("LatestCommitter", {}).get("ShortId") != revision[:8]
            or not any(row.get("Revision") == revision for row in entries)):
        raise ValueError("runtime_asset_revision_mismatch: pinned tree unavailable")
    for name, (size, digest) in FILES.items():
        found = [row for row in entries if row.get("Path") == name]
        if len(found) != 1 or found[0].get("Type") != "blob" or (
                found[0].get("Size"), found[0].get("Sha256")) != (size, digest):
            raise ValueError(f"runtime_asset_revision_mismatch: {name}")


def install(source, revision, cache):
    verify(source, revision)
    target = Path(cache).resolve(strict=True)
    for part in source.split("/"):
        target = target / part
        if target.is_symlink():
            raise ValueError("linked asset directory")
        target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target) as stage:
        for name in FILES:
            fetch(source, revision, name, Path(stage) / name)
        verify(source, revision)
        for name in FILES:
            os.replace(Path(stage) / name, target / name)
    return target


if __name__ == "__main__":
    print(install(*sys.argv[1:]))
