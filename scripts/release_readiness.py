#!/usr/bin/env python3
"""Verify the signed release cohort before committing an in-place deployment."""
import argparse
from contextlib import closing
from html.parser import HTMLParser
import ipaddress
import json
import os
from pathlib import Path
import sqlite3
import sys
import time
import tomllib
from urllib.error import HTTPError, URLError
from urllib.parse import urljoin, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener


class RejectRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class UIAssets(HTMLParser):
    def __init__(self):
        super().__init__()
        self.paths = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "script" and attrs.get("src"):
            self.paths.append(attrs["src"])
        if tag == "link" and attrs.get("rel") in {"stylesheet", "modulepreload"} and attrs.get("href"):
            self.paths.append(attrs["href"])


def loopback_url(value):
    url = urlsplit(value)
    if (url.scheme not in {"http", "https"} or url.username or url.password
            or url.query or url.fragment or not ipaddress.ip_address(url.hostname).is_loopback):
        raise ValueError("release_readiness_loopback_required")
    return value


def database_path(root, package=None):
    config = Path(os.environ.get("APP_CONFIG_PATH") or "configs/config.toml")
    config_path = root / config
    if package and not config_path.exists() and config == Path("configs/config.toml"):
        config_path = package / config
    data = tomllib.loads(config_path.read_text())
    value = data["database"]["sqlite_path"]
    if value == ":memory:":
        raise ValueError("release_readiness_persistent_database_required")
    return (root / value).resolve()


def open_database(path):
    return closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1))


def database_epoch(root, package=None):
    path = database_path(root, package)
    if not path.is_file():
        return 0
    with open_database(path) as db:
        return db.execute("PRAGMA user_version").fetchone()[0]


def supported_epochs(root):
    policy = root / "scripts/security/release-db-compatibility.json"
    if not policy.is_file():
        return [0]
    value = json.loads(policy.read_text())
    epochs = value["read_epochs"]
    if value["schema_version"] != 1 or not isinstance(epochs, list) or not all(
        type(epoch) is int and epoch >= 0 for epoch in epochs
    ):
        raise ValueError("release_readiness_database_policy_invalid")
    return epochs


def check_ui(root, commit, ui_url, opener):
    dist = root / "UI/dist"
    if (dist / ".agent-ui-source-commit").read_text().strip() != commit:
        raise ValueError("release_readiness_ui_revision_mismatch")
    index = (dist / "index.html").read_bytes()
    assets = UIAssets()
    assets.feed(index.decode())
    if not assets.paths:
        raise ValueError("release_readiness_ui_assets_missing")
    if ui_url and request(opener, ui_url) != index:
        raise ValueError("release_readiness_served_ui_mismatch")
    # Vite assets are relative to its configured base. Check the packaged and
    # served files even with an nginx path prefix.
    for value in assets.paths:
        parsed = urlsplit(value)
        if parsed.netloc or parsed.scheme or parsed.query or parsed.fragment:
            raise ValueError("release_readiness_ui_asset_invalid")
        relative = parsed.path.partition("/assets/")[2] if "/assets/" in parsed.path else parsed.path.removeprefix("assets/")
        path = (dist / "assets" / relative).resolve()
        if not path.is_relative_to(dist.resolve() / "assets") or not path.is_file():
            raise ValueError("release_readiness_ui_asset_missing")
        if ui_url and request(opener, urljoin(ui_url, value)) != path.read_bytes():
            raise ValueError("release_readiness_served_asset_mismatch")


def request(opener, url, key=None):
    headers = {"X-Agent-Key": key} if key else {}
    with opener.open(Request(url, headers=headers), timeout=3) as response:
        return response.read(16 * 1024 * 1024)


def check_runtime(args, opener):
    listener = os.environ.get("APP_INTERNAL_LISTEN") or "127.0.0.1:8787"
    base = loopback_url("http://" + listener)
    if urlsplit(base).path or urlsplit(base).port is None:
        raise ValueError("release_readiness_internal_listener_invalid")
    path = database_path(args.root)
    deadline = time.monotonic() + args.timeout
    reason = "release_readiness_unavailable"
    while time.monotonic() < deadline:
        try:
            with open_database(path) as db:
                row = db.execute("SELECT user_key FROM auth_keys WHERE role='admin' AND enabled=1 LIMIT 1").fetchone()
            if not row:
                raise ValueError("release_readiness_admin_identity_missing")
            health = json.loads(request(opener, base + "/v1/health", row[0]))
            if not health.get("ok") or not isinstance(health.get("data"), dict):
                raise ValueError("release_readiness_health_invalid")
            host = json.loads(request(opener, base + "/v1/system/host-summary", row[0]))
            if not host.get("ok") or host["data"]["version"]["build_revision"] != args.commit:
                raise ValueError("release_readiness_build_revision_mismatch")
            return
        except (ValueError, KeyError, TypeError, URLError, OSError, sqlite3.Error) as error:
            if isinstance(error, HTTPError):
                error.close()
            reason = str(error) if str(error).startswith("release_readiness_") else "release_readiness_runtime_unavailable"
            time.sleep(1)
    raise ValueError(reason)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=("preflight", "schema", "verify"))
    parser.add_argument("--root", required=True, type=Path)
    parser.add_argument("--package", type=Path)
    parser.add_argument("--commit")
    parser.add_argument("--epoch", type=int)
    parser.add_argument("--timeout", type=int, default=60)
    args = parser.parse_args()
    try:
        epoch = database_epoch(args.root, args.package if args.action == "preflight" else None)
        if args.action == "schema":
            if epoch != args.epoch:
                raise ValueError("release_readiness_database_epoch_changed")
            return
        opener = build_opener(ProxyHandler({}), RejectRedirect())
        if args.action == "preflight":
            if epoch not in supported_epochs(args.root) or epoch not in supported_epochs(args.package):
                raise ValueError("release_readiness_database_epoch_incompatible")
            check_ui(args.package, args.commit, None, opener)
            print(epoch)
            return
        if epoch != args.epoch:
            raise ValueError("release_readiness_database_epoch_changed")
        ui_url = os.environ.get("APP_RELEASE_UI_CHECK_URL")
        check_ui(args.root, args.commit, loopback_url(ui_url) if ui_url else None, opener)
        check_runtime(args, opener)
        print("release_readiness=verified")
    except (KeyError, TypeError, ValueError, URLError, OSError, sqlite3.Error) as error:
        if isinstance(error, HTTPError):
            error.close()
        message = str(error)
        print(message if message.startswith("release_readiness_") else "release_readiness_failed", file=sys.stderr)
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
