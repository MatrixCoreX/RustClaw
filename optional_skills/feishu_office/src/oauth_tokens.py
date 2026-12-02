"""Renew explicitly provisioned user grants in host-resolved private storage."""

import fcntl
import hashlib
import json
import os
import pathlib
import re
import stat
import tempfile
import time
from contextlib import contextmanager

from errors import Failure

REFRESH_PATH = "/oauth/v3/token"
USER_PATH = "/authen/v1/user_info"
TOKEN = re.compile(r"[!-~]{1,8192}")
SAFE_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
MAX_STATE_BYTES = 20_000


def valid_token(value):
    return isinstance(value, str) and bool(TOKEN.fullmatch(value))


def directory(context):
    storage = context.get("skill_storage")
    if (not isinstance(storage, dict) or storage.get("storage_kind") != "directory"
            or storage.get("skill_name") != "feishu_office"):
        raise Failure("user_authorization_storage_unavailable")
    raw = storage.get("directory_path")
    if not isinstance(raw, str) or not pathlib.Path(raw).is_absolute():
        raise Failure("user_authorization_storage_unavailable")
    path = pathlib.Path(raw)
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid() or metadata.st_mode & 0o077:
        raise Failure("user_authorization_storage_unavailable")
    return path


def checked_file(path, flags):
    fd = os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    metadata = os.fstat(fd)
    if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid()
            or metadata.st_mode & 0o077 or metadata.st_nlink != 1):
        os.close(fd)
        raise Failure("user_authorization_storage_unavailable")
    return fd


@contextmanager
def lease(path):
    fd = checked_file(path, os.O_RDWR | os.O_CREAT)
    deadline = time.monotonic() + 2
    try:
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise Failure("user_authorization_refresh_busy", retryable=True) from None
                time.sleep(0.05)
        yield
    finally:
        os.close(fd)


def existing_state(path, bootstrap):
    try:
        with os.fdopen(checked_file(path, os.O_RDONLY), "rb") as stream:
            raw = stream.read(MAX_STATE_BYTES + 1)
    except FileNotFoundError:
        return None
    state = json.loads(raw) if len(raw) <= MAX_STATE_BYTES else None
    if not isinstance(state, dict):
        raise Failure("user_authorization_storage_unavailable")
    if state.get("bootstrap") != bootstrap:
        return None
    return state


def save_state(path, state):
    fd, temporary = tempfile.mkstemp(prefix=".feishu-auth-", dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            json.dump(state, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        parent = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fsync(parent)
        finally:
            os.close(parent)
    finally:
        pathlib.Path(temporary).unlink(missing_ok=True)


def valid_until(value, now, skew=0):
    return type(value) is int and value > now + skew


def refresh(connection, state, provider):
    now = int(time.time())
    refresh_token = state.get("refresh_token")
    if not valid_token(refresh_token) or not valid_until(state.get("refresh_expires_at"), now):
        raise Failure("user_authorization_expired")
    try:
        updated = provider("POST", REFRESH_PATH, data={
            "grant_type": "refresh_token",
            "client_id": connection["app_id"],
            "client_secret": connection["app_secret"],
            "refresh_token": refresh_token,
        })
    except Failure as error:
        if error.retryable:
            # The platform rotates passwords once. A transport failure after
            # saving remotely cannot safely restart the exchange.
            raise Failure("user_authorization_refresh_unconfirmed") from None
        raise Failure("user_authorization_expired", provider_code=error.provider_code) from None
    access, replacement = updated.get("access_token"), updated.get("refresh_token")
    expires, refresh_expires = updated.get("expires_in"), updated.get("refresh_token_expires_in")
    if (not valid_token(access) or not valid_token(replacement)
            or type(expires) is not int or not 30 < expires <= 86_400
            or type(refresh_expires) is not int or not 0 < refresh_expires <= 366 * 86_400):
        raise Failure("provider_response_invalid")
    return {
        "bootstrap": state["bootstrap"],
        "access_token": access,
        "refresh_token": replacement,
        "expires_at": now + expires,
        "refresh_expires_at": now + refresh_expires,
    }


def assert_provider_identity(connection, access, provider):
    data = provider("GET", USER_PATH, token=access).get("data")
    if (not isinstance(data, dict) or data.get("open_id") != connection["actor_open_id"]
            or data.get("tenant_key") != connection["tenant_key"]):
        raise Failure("user_authorization_identity_mismatch")


def user_token(name, connection, context, provider):
    now = int(time.time())
    access = connection.get("access_token")
    seed = connection.get("refresh_token")
    if seed is None:
        if not valid_until(connection.get("expires_at"), now, 30):
            raise Failure("user_authorization_expired")
        return access

    app_id, app_secret = connection.get("app_id"), connection.get("app_secret")
    actor, tenant = connection.get("actor_open_id"), connection.get("tenant_key")
    if (not all(isinstance(value, str) and SAFE_ID.fullmatch(value) for value in (app_id, actor, tenant))
            or not app_id.startswith("cli_") or not actor.startswith("ou_")
            or not valid_token(app_secret) or not valid_token(seed)):
        raise Failure("connection_configuration_invalid")
    scope = json.dumps([name, connection["owner_user_id"], app_id, actor, tenant], separators=(",", ":"))
    key = hashlib.sha256(scope.encode()).hexdigest()
    bootstrap = hashlib.sha256(seed.encode()).hexdigest()
    try:
        root = directory(context)
        state_path = root / (key + ".json")
        with lease(root / (key + ".lock")):
            saved = existing_state(state_path, bootstrap)
            original = {
                "bootstrap": bootstrap, "access_token": access, "refresh_token": seed,
                "expires_at": connection.get("expires_at"),
                "refresh_expires_at": connection.get("refresh_expires_at"),
            }
            state = saved or original
            if not valid_token(state.get("access_token")) or not valid_until(state.get("expires_at"), now, 30):
                state = refresh(connection, state, provider)
                # The refresh token was consumed. Preserve its replacement while identity verification is pending.
                save_state(state_path, state)
            if state.get("verified") is not True:
                assert_provider_identity(connection, state["access_token"], provider)
                state["verified"] = True
                save_state(state_path, state)
            return state["access_token"]
    except (OSError, ValueError, RecursionError):
        raise Failure("user_authorization_storage_unavailable") from None
