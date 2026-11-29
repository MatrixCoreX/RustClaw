#!/usr/bin/env python3
"""Refresh the admin device overview over explicit, host-verified SSH connections."""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile
import time

DEVICE_ID = re.compile(r"[a-z0-9][a-z0-9-]{0,31}\Z")
SSH_TARGET = re.compile(r"(?:[A-Za-z0-9_][A-Za-z0-9_.-]*@)?[A-Za-z0-9_][A-Za-z0-9_.-]*\Z")
REPORT_NAME = "device-overview-snapshots.json"
REMOTE_PROBE = r"""
import json, os, re, shutil, subprocess, sys, time
from pathlib import Path

root = Path(sys.argv[1])
unit = sys.argv[2]

def safe_json(path):
    try:
        if not path.is_file() or path.is_symlink() or path.stat().st_size > 65536:
            return {}
        with path.open() as handle:
            value = json.loads(handle.read(65537))
        return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}

def safe_token(value):
    return value if isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9_.-]{1,80}", value) else None

def positive(value):
    return value if type(value) is int and 0 <= value <= 2**63 - 1 else None

result = {}
if root.is_dir():
    for name, location in [("system_available_bytes", Path("/")), ("workspace_available_bytes", root)]:
        try:
            result[name] = shutil.disk_usage(location).free
        except OSError:
            pass
    release = root / ".release-tag"
    try:
        if not release.is_symlink():
            with release.open() as handle:
                result["release_tag"] = safe_token(handle.read(100).strip())
    except OSError:
        pass
    checkpoint = safe_json(root / "data/runtime-checkpoint-status.json")
    result["backup_status"] = safe_token(checkpoint.get("status"))
    if result["backup_status"] in ("verified", "verified_remote", "verified_local_remote_failed"):
        result["backup_at"] = positive(checkpoint.get("remote_verified_at_ts")) or positive(checkpoint.get("created_at_ts"))
    nni = safe_json(root / "data/nni/runtime-config.json")
    heartbeat = safe_json(root / "data/nni/heartbeat-state.json")
    result["last_heartbeat_at"] = positive(heartbeat.get("last_heartbeat_at_ts"))
    result["network_status"] = (
        "joined" if nni.get("joined") is True else "not_joined"
        if nni.get("joined") is False else "unknown"
    )
    if sys.platform.startswith("linux") and shutil.which("systemctl"):
        try:
            observed = subprocess.run(
                ["systemctl", "show", unit, "--property=ActiveState", "--value"],
                capture_output=True, text=True, timeout=2, check=False,
            )
            if observed.returncode == 0:
                result["runtime_status"] = safe_token(observed.stdout.strip())
        except (OSError, subprocess.SubprocessError):
            pass
print(json.dumps(result))
"""


def load_peers(path: Path) -> list[dict]:
    if path.is_symlink() or path.stat().st_size > 32768:
        raise ValueError("device_overview_peer_config_invalid")
    with path.open(encoding="utf-8") as handle:
        peers = json.load(handle)
    if not isinstance(peers, list) or len(peers) > 8:
        raise ValueError("device_overview_peer_config_invalid")
    seen = set()
    for peer in peers:
        if not isinstance(peer, dict) or not set(peer) <= {"id", "target", "jump", "workspace", "service"}:
            raise ValueError("device_overview_peer_invalid")
        identifier = peer.get("id", "")
        workspace = Path(peer.get("workspace", ""))
        if (not DEVICE_ID.fullmatch(identifier) or identifier == "local" or identifier in seen
                or not SSH_TARGET.fullmatch(peer.get("target", "")) or not workspace.is_absolute()
                or ".." in workspace.parts or len(str(workspace)) > 240
                or not re.fullmatch(r"[A-Za-z0-9_.@-]{1,70}\.service", peer.get("service", "agent-runtime.service"))):
            raise ValueError("device_overview_peer_invalid")
        if "jump" in peer and not SSH_TARGET.fullmatch(peer["jump"]):
            raise ValueError("device_overview_jump_invalid")
        seen.add(identifier)
    return peers


def collect(peer: dict) -> dict:
    now = int(time.time())
    base = {"id": peer["id"], "observed_at": now}
    command = ["ssh", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=4"]
    if "jump" in peer:
        command += ["-J", peer["jump"]]
    remote = shlex.join(["python3", "-I", "-", peer["workspace"], peer.get("service", "agent-runtime.service")])
    try:
        output = subprocess.run(
            [*command, peer["target"], remote], input=REMOTE_PROBE, text=True,
            capture_output=True, check=True, timeout=8,
        ).stdout
        if len(output) > 4096:
            raise ValueError("device_overview_response_too_large")
        payload = json.loads(output)
        if not isinstance(payload, dict):
            raise ValueError("device_overview_response_invalid")
        return {**payload, **base, "transport_status": "reachable"}
    except (OSError, ValueError, subprocess.SubprocessError):
        return {**base, "transport_status": "unavailable"}


def main() -> None:
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    args = parser.parse_args()
    data = args.root.resolve(strict=True) / "data"
    peers = load_peers(data / "device-overview-peers.json")
    with ThreadPoolExecutor(max_workers=4) as executor:
        rows = list(executor.map(collect, peers))
    # A completed snapshot becomes visible in one rename.
    fd, temporary = tempfile.mkstemp(prefix=".device-overview-", dir=data)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump({"schema_version": 1, "devices": rows}, handle)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, data / REPORT_NAME)
    finally:
        Path(temporary).unlink(missing_ok=True)


if __name__ == "__main__":
    main()
