from __future__ import annotations

import json
import mimetypes
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import zipfile
from collections.abc import MutableMapping
from contextlib import nullcontext
from typing import Any, Callable
from urllib.parse import urlsplit


SKILL_NAME = "media_download"
SCHEMA_VERSION = 1
TOOL_DIR = Path(__file__).resolve().parent / "tool"
sys.path.insert(0, str(TOOL_DIR))
from video_inputs import prepare_video_inputs, promote_video_audio_delivery
from macos_browser_selection import select_macos_browser
from download_failure import ERROR_PREFIX, read_error
from download_output import validate_output_mode, select_download_output, OutputSelectionError
from browser_authentication import DIRECTORY_ENV, SCOPE_ENV
from account_sessions import account_status, logout as logout_account, read_task_use, session_lease, AccountSessionError
from collection_batch import collection_posts, MAX_COLLECTION_POSTS

AUTHENTICATION_METADATA_PREFIX = "__MEDIA_BROWSER_AUTHENTICATION__:"

def interpreter_bin_directory(executable: str) -> Path:
    """Preserve a virtual environment's bin path instead of resolving its Python symlink."""
    return Path(executable).parent


PRIVATE_BIN_DIR = interpreter_bin_directory(sys.executable)
os.environ["PATH"] = os.pathsep.join(
    [str(PRIVATE_BIN_DIR), os.environ.get("PATH", "")]
).rstrip(os.pathsep)
SUPPORTED_ACTIONS = (
    "capabilities",
    "account_status",
    "account_logout",
    "download",
    "download_collection",
    "resolve",
    "ocr",
    "prepare_x",
)
SUPPORTED_PLATFORMS = (
    "auto",
    "douyin",
    "kuaishou",
    "xiaohongshu",
    "tiktok",
    "youtube",
    "bilibili",
    "wechat_channels",
    "toutiao",
    "weibo",
)
MAX_DIAGNOSTIC_CHARS = 4_000
IMAGE_ARCHIVE_THRESHOLD = 9
SUBPROCESS_TIMEOUT_SLICE_SECONDS = 24 * 60 * 60
CHILD_PROGRESS_PREFIX = "__MEDIA_DOWNLOAD_PROGRESS__:"
CHILD_RESULT_PREFIX = "__MEDIA_DOWNLOAD_RESULT__:"
RESOLVE_METADATA_PREFIX = "__MEDIA_DOWNLOAD_RESOLVE_METADATA__:"
PROGRESS_STEP_IDS = {
    "precheck": "media_precheck",
    "download": "download_media",
    "resolve": "resolve_media",
    "ocr": "recognize_images",
    "prepare_x": "prepare_media",
}
OCR_IMAGE_EXTENSIONS = {
    ".avif",
    ".bmp",
    ".gif",
    ".jpeg",
    ".jpg",
    ".png",
    ".tif",
    ".tiff",
    ".webp",
}
IMAGE_TEXT_REVISION_PROMPT = (
    Path("prompts") / "layers" / "overlays" / "image_text_revision_prompt.md"
)
IMAGE_TEXT_REVISION_CHUNK_CHARS = 6_000


def _configure_https_trust(
    environ: MutableMapping[str, str] | None = None,
    certifi_where: Callable[[], str] | None = None,
) -> str | None:
    environment = os.environ if environ is None else environ
    configured = environment.get("SSL_CERT_FILE", "").strip()
    if configured:
        return configured
    if certifi_where is None:
        try:
            from certifi import where as certifi_where
        except ImportError:
            return None
    bundle = Path(certifi_where()).expanduser()
    if not bundle.is_file():
        return None
    resolved = str(bundle.resolve())
    environment["SSL_CERT_FILE"] = resolved
    return resolved


_configure_https_trust()


class SkillFailure(Exception):
    def __init__(
        self,
        message: str,
        *,
        error_code: str,
        message_key: str,
        retryable: bool = False,
        details: dict[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.error_code = error_code
        self.message_key = message_key
        self.retryable = retryable
        self.details = details or {}


class ProgressReporter:
    def __init__(self, request_id: str) -> None:
        self.request_id = request_id
        self.sequence = 0

    def emit(
        self,
        detail_key: str,
        *,
        params: dict[str, Any] | None = None,
        current: int | None = None,
        total: int | None = None,
    ) -> None:
        self.sequence += 1
        progress_params = _progress_metadata(detail_key)
        if params:
            progress_params.update(params)
        frame: dict[str, Any] = {
            "schema_version": 1,
            "record_type": "skill_progress",
            "request_id": self.request_id,
            "sequence": self.sequence,
            "kind": "progress",
            "detail_key": detail_key,
            "params": progress_params,
        }
        if current is not None and total is not None:
            frame["current"] = current
            frame["total"] = total
        sys.stdout.write(
            json.dumps(frame, ensure_ascii=False, separators=(",", ":")) + "\n"
        )
        sys.stdout.flush()

    def forward_child(
        self,
        detail_key: str,
        current: int,
        total: int,
        params: dict[str, Any] | None = None,
    ) -> None:
        self.emit(detail_key, params=params, current=current, total=total)


def _progress_metadata(detail_key: str) -> dict[str, str]:
    step_name = ""
    if detail_key.startswith("media_download.login."):
        state = detail_key.rsplit(".", 1)[-1]
        return {
            "step_id": "interactive_login",
            "step_status": state,
        }
    if detail_key == "media_download.precheck.starting":
        step_name = "precheck"
    else:
        parts = detail_key.split(".")
        if len(parts) == 3 and parts[0] == "media_download":
            step_name = parts[1]
    step_id = PROGRESS_STEP_IDS.get(step_name)
    if step_id is None:
        return {}
    return {
        "step_id": step_id,
        "step_status": "completed" if detail_key.endswith(".completed") else "in_progress",
    }


def _mark_not_applied(failure: SkillFailure, failure_phase: str) -> SkillFailure:
    failure.details.setdefault("failure_phase", failure_phase)
    failure.details.setdefault("side_effect_applied", False)
    return failure


def _args(request: dict[str, Any]) -> dict[str, Any]:
    args = request.get("args")
    if not isinstance(args, dict):
        raise SkillFailure(
            "args must be an object",
            error_code="invalid_args",
            message_key="media_download.error.invalid_args",
        )
    return args


def _string(
    args: dict[str, Any],
    name: str,
    *,
    required: bool = False,
    default: str | None = None,
    max_length: int = 20_000,
) -> str | None:
    value = args.get(name, default)
    if value is None:
        if required:
            raise SkillFailure(
                f"missing required argument: {name}",
                error_code="missing_argument",
                message_key=f"media_download.error.missing_{name}",
            )
        return None
    if not isinstance(value, str) or not value.strip():
        raise SkillFailure(
            f"{name} must be a non-empty string",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    value = value.strip()
    if len(value) > max_length or "\x00" in value:
        raise SkillFailure(
            f"{name} is too long or contains invalid characters",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _bool(args: dict[str, Any], name: str, default: bool = False) -> bool:
    value = args.get(name, default)
    if not isinstance(value, bool):
        raise SkillFailure(
            f"{name} must be a boolean",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _integer(
    args: dict[str, Any],
    name: str,
    *,
    default: int,
    minimum: int,
    maximum: int,
) -> int:
    value = args.get(name, default)
    if isinstance(value, bool) or not isinstance(value, int) or not minimum <= value <= maximum:
        raise SkillFailure(
            f"{name} must be an integer between {minimum} and {maximum}",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _optional_integer(
    args: dict[str, Any],
    name: str,
    *,
    minimum: int,
    maximum: int,
) -> int | None:
    if name not in args:
        return None
    value = args[name]
    if isinstance(value, bool) or not isinstance(value, int) or not minimum <= value <= maximum:
        raise SkillFailure(
            f"{name} must be an integer between {minimum} and {maximum}",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _number(
    args: dict[str, Any],
    name: str,
    *,
    default: float,
    minimum: float,
    maximum: float,
) -> float:
    value = args.get(name, default)
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise SkillFailure(
            f"{name} must be a number",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    value = float(value)
    if not minimum <= value <= maximum:
        raise SkillFailure(
            f"{name} must be between {minimum:g} and {maximum:g}",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _choice(args: dict[str, Any], name: str, choices: tuple[str, ...], default: str) -> str:
    value = args.get(name, default)
    if not isinstance(value, str) or value not in choices:
        raise SkillFailure(
            f"{name} must be one of: {', '.join(choices)}",
            error_code="invalid_args",
            message_key=f"media_download.error.invalid_{name}",
        )
    return value


def _artifact_output_directory(request: dict[str, Any]) -> Path:
    context = request.get("context")
    if not isinstance(context, dict):
        raise SkillFailure(
            "runtime artifact output directory is unavailable",
            error_code="invalid_args",
            message_key="media_download.error.artifact_directory_unavailable",
        )
    raw = context.get("artifact_output_directory")
    if not isinstance(raw, str) or not raw.strip():
        raise SkillFailure(
            "runtime artifact output directory is unavailable",
            error_code="invalid_args",
            message_key="media_download.error.artifact_directory_unavailable",
        )
    path = Path(raw).expanduser().resolve()
    path.mkdir(parents=True, exist_ok=True)
    return path


def _skill_storage_directory(request: dict[str, Any]) -> Path | None:
    context = request.get("context")
    if not isinstance(context, dict):
        return None
    storage = context.get("skill_storage")
    if not isinstance(storage, dict) or storage.get("storage_kind") != "directory":
        return None
    raw = storage.get("directory_path")
    if not isinstance(raw, str) or not raw.strip():
        return None
    path = Path(raw).expanduser()
    return path if path.is_absolute() else None


def _browser_authentication_context(request: dict[str, Any]) -> dict[str, str] | None:
    context = request.get("context")
    storage = context.get("skill_storage") if isinstance(context, dict) else None
    value = storage.get("browser_authentication") if isinstance(storage, dict) else None
    if value is None:
        return None
    if (not isinstance(value, dict) or value.get("schema_version") != 1
            or not isinstance(value.get("directory_path"), str)
            or not Path(value["directory_path"]).is_absolute()
            or not isinstance(value.get("scope_id"), str)
            or re.fullmatch(r"[a-f0-9]{64}", value["scope_id"]) is None):
        raise SkillFailure("host browser authentication storage is unavailable",
                           error_code="browser_authentication_unavailable",
                           message_key="media_download.error.browser_authentication_unavailable")
    return {"directory_path": value["directory_path"], "scope_id": value["scope_id"]}


def _authentication_metadata(stderr: str) -> dict[str, Any] | None:
    for line in reversed(stderr.splitlines()):
        if not line.startswith(AUTHENTICATION_METADATA_PREFIX):
            continue
        try:
            value = json.loads(line[len(AUTHENTICATION_METADATA_PREFIX):])
        except (ValueError, TypeError):
            continue
        if (not isinstance(value, dict) or value.get("schema_version") != 1
                or value.get("status") not in {"unknown", "valid", "expired", "reauthentication_required"}):
            continue
        metadata = {"schema_version": 1, "status": value["status"]}
        for key in ("last_verified_at", "last_checked_at", "earliest_cookie_expiry"):
            number = value.get(key)
            if number is None or (type(number) in (int, float) and 0 <= number < 1e12):
                metadata[key] = number
        if type(value.get("has_session_cookies")) is bool:
            metadata["has_session_cookies"] = value["has_session_cookies"]
        return metadata
    return None


def _input_path(request: dict[str, Any], raw: str) -> Path:
    context = request.get("context")
    workspace_root = None
    allow_outside = False
    if isinstance(context, dict):
        workspace = context.get("workspace_root")
        if isinstance(workspace, str) and workspace.strip():
            workspace_root = Path(workspace).expanduser().resolve()
        permissions = context.get("permissions")
        if isinstance(permissions, dict):
            allow_outside = permissions.get("allow_path_outside_workspace") is True

    path = Path(raw).expanduser()
    if not path.is_absolute() and workspace_root is not None:
        path = workspace_root / path
    path = path.resolve()
    if not path.exists():
        raise SkillFailure(
            f"input path does not exist: {path}",
            error_code="not_found",
            message_key="media_download.error.input_not_found",
        )
    if workspace_root is not None and not allow_outside:
        try:
            path.relative_to(workspace_root)
        except ValueError as error:
            raise SkillFailure(
                f"input path is outside the allowed workspace: {path}",
                error_code="permission_denied",
                message_key="media_download.error.path_outside_workspace",
            ) from error
    return path


def _safe_output_name(args: dict[str, Any]) -> str | None:
    value = _string(args, "output_name", max_length=255)
    if value is None:
        return None
    if Path(value).name != value or value in {".", ".."}:
        raise SkillFailure(
            "output_name must be a plain filename without a directory",
            error_code="invalid_args",
            message_key="media_download.error.invalid_output_name",
        )
    return value


def _safe_text_output_name(args: dict[str, Any], default: str) -> str:
    value = _safe_output_name(args) or default
    suffix = Path(value).suffix.lower()
    if not suffix:
        return f"{value}.txt"
    if suffix != ".txt":
        raise SkillFailure(
            "output_name for image text recognition must end with .txt",
            error_code="invalid_args",
            message_key="media_download.error.invalid_output_name",
        )
    return value


def _tool(script: str) -> list[str]:
    entrypoint = TOOL_DIR / script
    if not entrypoint.is_file():
        raise SkillFailure(
            f"bundled tool entrypoint is missing: {script}",
            error_code="dependency_unavailable",
            message_key="media_download.error.tool_missing",
        )
    return [sys.executable, str(entrypoint)]


def _build_download_command(
    args: dict[str, Any],
    output_dir: Path,
    *,
    resolve_only: bool,
    storage_directory: Path | None = None,
) -> list[str]:
    share = _string(args, "share", required=True)
    assert share is not None
    platform = _choice(args, "platform", SUPPORTED_PLATFORMS, "auto")
    network_timeout = _number(
        args,
        "network_timeout_seconds",
        default=20.0,
        minimum=1.0,
        maximum=120.0,
    )
    profile_interval = _number(
        args,
        "profile_interval_seconds",
        default=5.0,
        minimum=0.0,
        maximum=60.0,
    )
    profile_limit = args.get("profile_limit", 20)
    if profile_limit != "all" and (
        isinstance(profile_limit, bool)
        or not isinstance(profile_limit, int)
        or not 1 <= profile_limit <= 500
    ):
        raise SkillFailure(
            "profile_limit must be an integer from 1 to 500, or 'all'",
            error_code="invalid_args",
            message_key="media_download.error.invalid_profile_limit",
        )

    command = _tool("media_downloader.py")
    command.extend(
        [
            "--output-dir",
            str(output_dir),
            "--platform",
            platform,
            "--timeout",
            f"{network_timeout:g}",
            "--profile-limit",
            str(profile_limit),
            "--profile-interval",
            f"{profile_interval:g}",
            "--no-system-browser-cookies",
        ]
    )
    if not _bool(args, "browser_fallback", True):
        command.append("--no-browser-fallback")

    browser = select_macos_browser()
    if browser is not None:
        command.extend(["--chrome-path", browser.executable])
    if storage_directory is not None:
        profile_root = storage_directory / ("public-browser-profile" if _bool(args, "public_only", False) else "browser-profile")
        if browser is not None:
            profile_root /= browser.profile_namespace
        command.extend(
            [
                "--browser-profile-dir",
                str(profile_root),
            ]
        )
        if not resolve_only:
            command.extend(
                [
                    "--profile-checkpoint-dir",
                    str(storage_directory / "profile_checkpoints"),
                ]
            )

    if resolve_only:
        command.extend(["--print-url", "--no-ocr-images"])
    else:
        output_name = _safe_output_name(args)
        if output_name:
            command.extend(["--output-name", output_name])
        flag_map = {
            "save_meta": "--save-meta",
            "show_info": "--show-info",
            "x_compatible": "--x-compatible",
            "overwrite": "--overwrite",
        }
        for name, flag in flag_map.items():
            if _bool(args, name, False):
                command.append(flag)
        command.append("--no-ocr-images")
    command.append(share)
    return command


def _build_ocr_command(request: dict[str, Any], args: dict[str, Any], output_dir: Path) -> list[str]:
    raw_paths = args.get("input_paths")
    if not isinstance(raw_paths, list) or not raw_paths:
        raise SkillFailure(
            "input_paths must be a non-empty array of image paths",
            error_code="invalid_args",
            message_key="media_download.error.invalid_input_paths",
        )
    paths = []
    for raw in raw_paths:
        if not isinstance(raw, str) or not raw.strip() or len(raw) > 4_096:
            raise SkillFailure(
                "each input_paths item must be a non-empty path string",
                error_code="invalid_args",
                message_key="media_download.error.invalid_input_paths",
            )
        path = _input_path(request, raw.strip())
        if path.suffix.lower() not in OCR_IMAGE_EXTENSIONS:
            raise SkillFailure(
                "ocr accepts image files only; video and audio files must remain media outputs",
                error_code="invalid_input_media_type",
                message_key="media_download.error.ocr_requires_image",
                details={"input_extension": path.suffix.lower()},
            )
        paths.append(path)

    language = _string(args, "language", default="auto", max_length=64) or "auto"
    psm = _integer(args, "psm", default=6, minimum=0, maximum=13)
    min_confidence = _number(
        args,
        "min_line_confidence",
        default=10.0,
        minimum=-1.0,
        maximum=100.0,
    )
    command = _tool("image_ocr.py")
    command.extend(
        [
            "--output",
            str(output_dir / _safe_text_output_name(args, "image_text_ocr.txt")),
            "--output-dir",
            str(output_dir),
            "--language",
            language,
            "--psm",
            str(psm),
            "--min-line-confidence",
            f"{min_confidence:g}",
        ]
    )
    if not _bool(args, "preprocess", True):
        command.append("--no-preprocess")
    if _bool(args, "overwrite", False):
        command.append("--overwrite")
    command.extend(str(path) for path in paths)
    return command


def _build_prepare_x_command(request: dict[str, Any], args: dict[str, Any], output_dir: Path) -> list[str]:
    raw = _string(args, "input_path", required=True, max_length=4_096)
    assert raw is not None
    input_path = _input_path(request, raw)
    crf = _integer(args, "crf", default=23, minimum=16, maximum=35)
    command = _tool("x_transcoder.py")
    command.extend(["--output-dir", str(output_dir), "--crf", str(crf)])
    flag_map = {
        "check_only": "--check",
        "force": "--force",
        "overwrite": "--overwrite",
    }
    for name, flag in flag_map.items():
        if _bool(args, name, False):
            command.append(flag)
    command.append(str(input_path))
    return command


def _snapshot(directory: Path) -> dict[Path, tuple[int, int]]:
    snapshot: dict[Path, tuple[int, int]] = {}
    for path in directory.rglob("*"):
        try:
            stat = path.stat()
        except OSError:
            continue
        if path.is_file():
            snapshot[path.resolve()] = (stat.st_size, stat.st_mtime_ns)
    return snapshot


def _artifact(path: Path) -> dict[str, Any]:
    mime_type, _ = mimetypes.guess_type(path.name)
    artifact = {
        "path": str(path),
        "filename": path.name,
        "mime_type": mime_type or "application/octet-stream",
        "size_bytes": path.stat().st_size,
    }
    if path.name == "profile_downloads.json":
        artifact["artifact_role"] = "profile_manifest"
    elif path.suffix.lower() == ".txt" and re.search(r"_article(?:\.\d+)?$", path.stem):
        artifact.update(
            {
                "artifact_role": "article_text",
                "content_source": "platform_post",
            }
        )
    elif artifact["mime_type"].startswith("image/"):
        artifact["artifact_role"] = "original_image"
    elif artifact["mime_type"].startswith("video/"):
        artifact["artifact_role"] = "original_video"
    elif artifact["mime_type"].startswith("audio/"):
        artifact["artifact_role"] = (
            "background_audio"
            if re.search(r"_background_audio(?:\.\d+)?$", path.stem)
            else "extracted_audio"
        )
    elif path.suffix.lower() == ".zip":
        artifact["artifact_role"] = "archive"
    elif path.suffix.lower() == ".json":
        artifact["artifact_role"] = "metadata"
    return artifact


def _partition_download_artifacts(
    artifacts: list[dict[str, Any]],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    delivery_artifacts: list[dict[str, Any]] = []
    diagnostic_files: list[dict[str, Any]] = []
    for artifact in artifacts:
        if artifact.get("artifact_role") != "metadata":
            delivery_artifacts.append(artifact)
            continue
        diagnostic = dict(artifact)
        diagnostic["visibility"] = "internal_processing"
        diagnostic_files.append(diagnostic)
    return delivery_artifacts, diagnostic_files


def _available_archive_path(output_dir: Path) -> Path:
    candidate = output_dir / "image_bundle.zip"
    if not candidate.exists():
        return candidate
    for index in range(2, 1_000):
        candidate = output_dir / f"image_bundle_{index}.zip"
        if not candidate.exists():
            return candidate
    raise SkillFailure(
        "cannot allocate an image archive filename",
        error_code="artifact_packaging_failed",
        message_key="media_download.error.artifact_packaging_failed",
        details={"failure_phase": "execution_partial", "side_effect_applied": True},
    )


def _image_archive_threshold(args: dict[str, Any]) -> int:
    value = args.get("image_archive_threshold", IMAGE_ARCHIVE_THRESHOLD)
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise SkillFailure(
            "image_archive_threshold must be a non-negative integer",
            error_code="invalid_args",
            message_key="media_download.error.invalid_image_archive_threshold",
        )
    return value


def _package_large_image_delivery(
    artifacts: list[dict[str, Any]],
    output_dir: Path,
    *,
    image_archive_threshold: int = IMAGE_ARCHIVE_THRESHOLD,
) -> tuple[list[dict[str, Any]], dict[str, Any] | None, dict[str, Any] | None]:
    images = [item for item in artifacts if item.get("artifact_role") == "original_image"]
    if not images:
        return artifacts, None, None

    if len(images) <= image_archive_threshold:
        return artifacts, None, None

    delivery = {
        "mode": "archive",
        "threshold": image_archive_threshold,
        "image_count": len(images),
    }

    article_files = [
        item for item in artifacts if item.get("artifact_role") == "article_text"
    ]
    archive_path = _available_archive_path(output_dir)
    try:
        with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_STORED) as archive:
            for item in [*images, *article_files]:
                path = Path(str(item["path"]))
                archive.write(path, arcname=path.name)
    except (OSError, KeyError, TypeError, zipfile.BadZipFile) as error:
        try:
            archive_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise SkillFailure(
            f"image archive creation failed: {error}",
            error_code="artifact_packaging_failed",
            message_key="media_download.error.artifact_packaging_failed",
            details={"failure_phase": "execution_partial", "side_effect_applied": True},
        ) from error

    archive_artifact = _artifact(archive_path)
    archive_artifact.update(
        {
            "artifact_role": "image_archive",
            "contained_image_count": len(images),
            "contained_article_count": len(article_files),
        }
    )
    delivery.update(
        {
            "archive_filename": archive_artifact["filename"],
            "archive_path": archive_artifact["path"],
            "article_included": bool(article_files),
        }
    )
    processing_inputs = {
        "images": [
            {
                "path": item["path"],
                "filename": item["filename"],
                "mime_type": item["mime_type"],
                "size_bytes": item["size_bytes"],
            }
            for item in images
        ],
        "image_count": len(images),
        "ordered": True,
    }
    return (
        [archive_artifact]
        + [item for item in artifacts if item.get("artifact_role") != "original_image"],
        delivery,
        processing_inputs,
    )


def _changed_artifact_paths(
    before: dict[Path, tuple[int, int]],
    after: dict[Path, tuple[int, int]],
) -> list[Path]:
    changed = [path for path, signature in after.items() if before.get(path) != signature]
    return sorted(
        changed,
        key=lambda path: (path.name != "profile_downloads.json", str(path)),
    )


def _profile_collection_summary(
    artifacts: list[dict[str, Any]],
) -> dict[str, Any] | None:
    manifest = next(
        (item for item in artifacts if item.get("artifact_role") == "profile_manifest"),
        None,
    )
    if manifest is None:
        return None
    try:
        payload = json.loads(Path(str(manifest["path"])).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, KeyError, TypeError):
        return None
    if not isinstance(payload, dict):
        return None
    collection = payload.get("collection")
    if not isinstance(collection, dict):
        return None
    return {
        "schema_version": 1,
        "state": payload.get("state"),
        "platform": payload.get("platform"),
        "item_count": payload.get("item_count"),
        "completed_count": payload.get("completed_count"),
        "failed_count": payload.get("failed_count"),
        "cursor": collection.get("cursor"),
        "checkpoint_sequence": payload.get("checkpoint_sequence"),
        "checkpoint_digest": payload.get("checkpoint_digest"),
    }


def _image_descriptors(
    artifacts: list[dict[str, Any]],
    processing_inputs: dict[str, Any] | None,
) -> list[dict[str, Any]]:
    images = (processing_inputs or {}).get("images")
    if isinstance(images, list) and images:
        return [
            item
            for item in images
            if isinstance(item, dict) and item.get("path")
        ]
    return [
        {
            "path": item["path"],
            "filename": item.get("filename"),
            "mime_type": item.get("mime_type"),
            "size_bytes": item.get("size_bytes"),
        }
        for item in artifacts
        if item.get("artifact_role") == "original_image" and item.get("path")
    ]


def _image_vision_extract_text_step(
    images: list[dict[str, Any]],
    *,
    component_kind: str,
    result_label_kind: str,
) -> dict[str, Any]:
    paths = [str(item["path"]) for item in images if item.get("path")]
    return {
        "component_kind": component_kind,
        "capability": "image_vision.extract_text",
        "input_field": "images",
        "input_value": [{"path": path} for path in paths],
        "fallback_capability": "media_download.ocr",
        "fallback_input_field": "input_paths",
        "fallback_input_value": paths,
        "fallback_args": {"fallback_from": "image_vision.extract_text"},
        "result_label_kind": result_label_kind,
    }


def _content_bundle(
    artifacts: list[dict[str, Any]],
    inline_article: dict[str, Any] | None = None,
    image_delivery: dict[str, Any] | None = None,
    processing_inputs: dict[str, Any] | None = None,
    text_conversion_scope: str | None = None,
) -> dict[str, Any]:
    counts = {
        "image_count": 0,
        "video_count": 0,
        "audio_count": 0,
        "article_count": 0,
        "other_file_count": 0,
    }
    roles = {
        "original_image": "image_count",
        "original_video": "video_count",
        "background_audio": "audio_count",
        "article_text": "article_count",
    }
    for artifact in artifacts:
        role = str(artifact.get("artifact_role") or "")
        if role == "image_archive":
            contained = artifact.get("contained_image_count")
            if isinstance(contained, int) and not isinstance(contained, bool) and contained > 0:
                counts["image_count"] += contained
            continue
        count_key = roles.get(role, "other_file_count")
        counts[count_key] += 1
    inline_article_count = 1 if inline_article is not None else 0
    if counts["article_count"] == 0:
        counts["article_count"] += inline_article_count
    if counts["image_count"] and counts["audio_count"] and counts["article_count"]:
        kind = "image_audio_article"
    elif counts["image_count"] and counts["audio_count"]:
        kind = "image_audio"
    elif counts["image_count"] and counts["article_count"]:
        kind = "image_article"
    elif counts["image_count"]:
        kind = "images"
    elif counts["video_count"]:
        kind = "video"
    else:
        kind = "files"
    audio_count = counts.pop("audio_count")
    available_components = []
    if counts["image_count"]:
        available_components.append("images")
    if counts["video_count"]:
        available_components.append("video")
    if audio_count:
        available_components.append("background_audio")
    if counts["article_count"]:
        available_components.append("platform_article")
    if counts["other_file_count"]:
        available_components.append("files")
    bundle = {
        "schema_version": 1,
        "kind": kind,
        "delivery_policy": "best_effort_components",
        "available_components": available_components,
        **counts,
        "inline_article_count": inline_article_count,
    }
    if audio_count:
        bundle["audio_count"] = audio_count
    if image_delivery is not None:
        bundle["image_delivery"] = image_delivery
    if kind == "video":
        scope = text_conversion_scope or "auto"
        first_frame = (processing_inputs or {}).get("video_first_frame")
        video_audio = (processing_inputs or {}).get("video_audio")
        audio_path = (
            video_audio.get("path")
            if isinstance(video_audio, dict) and video_audio.get("status") == "available"
            else None
        )
        failures = [
            {"component_kind": name, **descriptor}
            for name, descriptor in (processing_inputs or {}).items()
            if name in {"video_audio", "video_first_frame"}
            and isinstance(descriptor, dict) and descriptor.get("status") == "unavailable"
        ]
        if failures:
            bundle["conversion_failures"] = failures
        image_step = None
        if isinstance(first_frame, dict) and first_frame.get("status") == "available":
            image_step = _image_vision_extract_text_step(
                [{"path": first_frame["path"]}],
                component_kind="video_first_frame",
                result_label_kind="video_first_frame_text",
            )
        audio_step = None
        if audio_path:
            audio_step = {
                "component_kind": "video_audio",
                "capability": "audio.preview_transcribe",
                "input_field": "input_path",
                "input_value": audio_path,
                "completion_capabilities": [
                    "audio.transcribe",
                    "local_asr.transcribe",
                ],
                "recommended_capability_pointer": "/extra/recommended_capability",
                "result_label_kind": "audio_transcript",
            }
        if scope in {"images_and_audio", "images_only", "audio_only"}:
            if scope == "images_only":
                steps = [image_step] if image_step is not None else []
            elif scope == "audio_only":
                steps = [audio_step] if audio_step is not None else []
            else:
                steps = [step for step in (image_step, audio_step) if step is not None]
            if not steps:
                return bundle
            bundle["followup_policy"] = {
                "text_conversion_action": "extract_first_frame_and_transcribe_audio",
                "requested_scope": scope,
                "activation_requirement": "required",
                "completion_requirement": (
                    "all_components" if len(steps) > 1 else "selected_components"
                ),
                "steps": steps,
                "synthesis_sources": [step["result_label_kind"] for step in steps],
                "result_label_kinds": {
                    "video_first_frame_text": "video_first_frame_text",
                    "audio_transcript": "audio_transcript",
                },
                "source_label_requirement": "label_each_result_in_request_language",
            }
    elif kind in {"image_audio", "image_audio_article"}:
        images = _image_descriptors(artifacts, processing_inputs)
        background_audio = (processing_inputs or {}).get("background_audio")
        if images and isinstance(background_audio, dict):
            image_step = _image_vision_extract_text_step(
                images,
                component_kind="images",
                result_label_kind="image_text",
            )
            audio_step = {
                "component_kind": "background_audio",
                "capability": "audio.preview_transcribe",
                "input_field": "input_path",
                "input_value": background_audio.get("path"),
                "completion_capabilities": [
                    "audio.transcribe",
                    "local_asr.transcribe",
                ],
                "recommended_capability_pointer": "/extra/recommended_capability",
                "result_label_kind": "audio_transcript",
            }
            scope = text_conversion_scope or "auto"
            if scope not in {"images_and_audio", "images_only", "audio_only"}:
                return bundle
            if scope == "images_only":
                steps = [image_step]
                synthesis_sources = [
                    *(["platform_article"] if kind == "image_audio_article" else []),
                    "image_text",
                ]
                completion_requirement = "selected_components"
            elif scope == "audio_only":
                steps = [audio_step]
                synthesis_sources = [
                    *(["platform_article"] if kind == "image_audio_article" else []),
                    "audio_transcript",
                ]
                completion_requirement = "selected_components"
            else:
                steps = [image_step, audio_step]
                synthesis_sources = [
                    *(["platform_article"] if kind == "image_audio_article" else []),
                    "image_text",
                    "audio_transcript",
                ]
                completion_requirement = "all_components"
            policy = {
                "text_conversion_action": "extract_image_and_audio_text",
                "requested_scope": scope,
                "completion_requirement": completion_requirement,
                "steps": steps,
                "synthesis_sources": synthesis_sources,
                "result_label_kinds": {
                    "image_text": "image_text",
                    "audio_transcript": "audio_transcript",
                    "platform_article": "platform_article",
                },
                "source_label_requirement": "label_each_result_in_request_language",
            }
            policy["activation_requirement"] = "required"
            bundle["followup_policy"] = policy
    elif kind in {"images", "image_article"}:
        images = _image_descriptors(artifacts, processing_inputs)
        scope = text_conversion_scope or "auto"
        if images and scope in {"images_only", "images_and_audio"}:
            image_step = _image_vision_extract_text_step(
                images,
                component_kind="images",
                result_label_kind="image_text",
            )
            synthesis_sources = [
                *(["platform_article"] if kind == "image_article" else []),
                "image_text",
            ]
            bundle["followup_policy"] = {
                "text_conversion_action": "extract_image_text",
                "requested_scope": scope,
                "activation_requirement": "required",
                "completion_requirement": "selected_components",
                "steps": [image_step],
                "synthesis_sources": synthesis_sources,
                "result_label_kinds": {
                    "image_text": "image_text",
                    "platform_article": "platform_article",
                },
                "source_label_requirement": "label_each_result_in_request_language",
            }
    return bundle


def _composite_processing_inputs(
    artifacts: list[dict[str, Any]],
    existing: dict[str, Any] | None,
) -> dict[str, Any] | None:
    images = [item for item in artifacts if item.get("artifact_role") == "original_image"]
    background_audio = next(
        (item for item in artifacts if item.get("artifact_role") == "background_audio"),
        None,
    )
    if not images and background_audio is None:
        return existing
    inputs = dict(existing or {})
    if images and "images" not in inputs:
        inputs.update(
            {
                "images": [
                    {
                        "path": item["path"],
                        "filename": item["filename"],
                        "mime_type": item["mime_type"],
                        "size_bytes": item["size_bytes"],
                    }
                    for item in images
                ],
                "image_count": len(images),
                "ordered": True,
            }
        )
    if background_audio is not None:
        inputs["background_audio"] = {
            "path": background_audio["path"],
            "filename": background_audio["filename"],
            "mime_type": background_audio["mime_type"],
            "size_bytes": background_audio["size_bytes"],
        }
        inputs["audio_count"] = 1
    return inputs


def _read_text_artifact(
    artifact: dict[str, Any] | None,
    *,
    body_marker: str | None = None,
) -> str | None:
    if artifact is None:
        return None
    path = Path(str(artifact["path"]))
    try:
        document = path.read_text(encoding="utf-8")
    except OSError:
        return None
    body = (
        document.partition(body_marker)[2].strip()
        if body_marker and body_marker in document
        else document.strip()
    )
    return body or None


def _article_text_delivery(
    artifacts: list[dict[str, Any]],
) -> dict[str, Any] | None:
    article = next(
        (item for item in artifacts if item.get("artifact_role") == "article_text"),
        None,
    )
    body = _read_text_artifact(
        article,
        body_marker="\n正文：\n",
    )
    if body is None:
        return None
    assert article is not None
    return {
        "mode": "inline_and_artifact",
        "content_source": "platform_post",
        "character_count": len(body),
        "text": body,
        "artifact_path": article["path"],
        "artifact_filename": article["filename"],
    }


def _ocr_text_delivery(
    artifacts: list[dict[str, Any]],
    *,
    fallback_from: str | None = None,
) -> dict[str, Any] | None:
    ocr_artifact = next(
        (item for item in artifacts if item.get("recognition_source") == "local_ocr"),
        None,
    )
    text = _read_text_artifact(ocr_artifact)
    if text is None:
        return None
    assert ocr_artifact is not None
    payload = {
        "mode": "inline_and_artifact",
        "source": "local_ocr",
        "engine": "tesseract",
        "character_count": len(text),
        "text": text,
        "artifact_path": ocr_artifact["path"],
        "artifact_filename": ocr_artifact["filename"],
    }
    if fallback_from == "image_vision.extract_text":
        payload["fallback_from"] = fallback_from
        payload["fallback_reason"] = "vision_unavailable"
        payload["notice_key"] = "media_download.notice.vision_unavailable_ocr_fallback"
    return payload


def _image_text_revision_prompt() -> str | None:
    workspace = os.environ.get("WORKSPACE_ROOT", "").strip()
    if not workspace:
        return None
    try:
        prompt = (Path(workspace) / IMAGE_TEXT_REVISION_PROMPT).read_text(encoding="utf-8")
    except OSError:
        return None
    return prompt if prompt.strip() else None


def _split_revision_chunks(text: str) -> list[str]:
    text = text.strip()
    if not text:
        return []
    chunks: list[str] = []
    start = 0
    while start < len(text):
        end = min(start + IMAGE_TEXT_REVISION_CHUNK_CHARS, len(text))
        if end < len(text):
            floor = start + IMAGE_TEXT_REVISION_CHUNK_CHARS // 2
            boundary = next(
                (index for index in range(end - 1, floor - 1, -1) if text[index].isspace()),
                None,
            )
            if boundary is not None:
                end = boundary + 1
        chunk = text[start:end]
        if chunk.strip():
            chunks.append(chunk)
        start = end
    return chunks


def _revision_numeric_tokens(text: str) -> list[str]:
    tokens: list[str] = []
    current: list[str] = []
    # Keep decimal runs intact; numeric symbols remain independent of spacing.
    for character in text + "\0":
        if character.isdecimal():
            current.append(character)
        else:
            if current:
                tokens.append("".join(current))
                current = []
            if character.isnumeric():
                tokens.append(character)
    return tokens


def _revision_preserves_source(raw_text: str, reviewed_text: str) -> bool:
    if not reviewed_text.strip():
        return False
    if _revision_numeric_tokens(raw_text) != _revision_numeric_tokens(reviewed_text):
        return False
    raw_count = sum(1 for character in raw_text if not character.isspace())
    reviewed_count = sum(1 for character in reviewed_text if not character.isspace())
    if raw_count < 40:
        return reviewed_count <= raw_count * 2 + 16
    return int(raw_count * 0.6) <= reviewed_count <= int(raw_count * 1.5 + 0.999)


def _join_reviewed_chunks(source_chunks: list[str], reviewed_chunks: list[str]) -> str:
    assembled: list[str] = []
    for index, reviewed in enumerate(reviewed_chunks):
        assembled.append(reviewed.strip())
        if index < len(source_chunks) - 1:
            boundary = re.search(r"\s+$", source_chunks[index])
            if boundary:
                assembled.append(boundary.group(0))
    return "".join(assembled).strip()


def _internal_llm_revision(prompt: str) -> tuple[str | None, dict[str, Any]]:
    url = os.environ.get("AGENT_INTERNAL_LLM_URL", "").strip()
    token = os.environ.get("AGENT_INTERNAL_LLM_TOKEN", "").strip()
    if not url or not token:
        return None, {"status": "unavailable", "reviewed_by_model": False}
    try:
        configured_timeout = int(os.environ.get("SKILL_TIMEOUT_SECONDS", "60") or "60")
    except ValueError:
        configured_timeout = 60
    timeout = min(max(configured_timeout, 5), 120)
    body = json.dumps(
        {
            "skill_name": SKILL_NAME,
            "prompt_source": "skills/media_download/image_text_revision",
            "prompt": prompt,
            "temperature": 0.0,
            "max_tokens": 8192,
        },
        ensure_ascii=False,
    ).encode("utf-8")
    request = urllib.request.Request(
        url,
        data=body,
        headers={
            "content-type": "application/json",
            "x-agent-internal-llm-token": token,
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except (OSError, ValueError, urllib.error.URLError) as error:
        return None, {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "model_review_failed",
            "diagnostics": _diagnostics(str(error)),
        }
    data = payload.get("data") if isinstance(payload, dict) and payload.get("ok") is True else None
    reviewed = data.get("text") if isinstance(data, dict) else None
    if not isinstance(reviewed, str) or not reviewed.strip():
        return None, {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "model_review_empty",
        }
    return reviewed.strip(), {
        "status": "reviewed",
        "reviewed_by_model": True,
        "provider": data.get("provider"),
        "model": data.get("model"),
    }


def _review_local_ocr_artifact(
    artifacts: list[dict[str, Any]],
) -> dict[str, Any]:
    artifact = next(
        (item for item in artifacts if item.get("recognition_source") == "local_ocr"),
        None,
    )
    if artifact is None:
        return {"status": "skipped_missing_artifact", "reviewed_by_model": False}
    path = Path(str(artifact.get("path") or ""))
    try:
        raw_text = path.read_text(encoding="utf-8").strip()
    except OSError as error:
        return {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "ocr_text_read_failed",
            "diagnostics": _diagnostics(str(error)),
        }
    template = _image_text_revision_prompt()
    chunks = _split_revision_chunks(raw_text)
    if not template or not chunks:
        return {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "revision_prompt_or_text_unavailable",
        }
    reviewed_chunks: list[str] = []
    review_metadata: dict[str, Any] = {}
    for index, chunk in enumerate(chunks):
        prompt = (
            template.replace("__CHUNK_INDEX__", str(index + 1))
            .replace("__CHUNK_COUNT__", str(len(chunks)))
            .replace("__RAW_RECOGNIZED_TEXT__", chunk)
        )
        reviewed, review_metadata = _internal_llm_revision(prompt)
        if reviewed is None:
            return {**review_metadata, "chunk_count": len(chunks)}
        reviewed_chunks.append(reviewed)
    reviewed_text = _join_reviewed_chunks(chunks, reviewed_chunks)
    if not _revision_preserves_source(raw_text, reviewed_text):
        return {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "revision_integrity_failed",
            "chunk_count": len(chunks),
            "raw_character_count": len(raw_text),
            "reviewed_character_count": len(reviewed_text),
        }
    raw_path = path.with_name(f"{path.stem}_raw{path.suffix}")
    try:
        raw_path.write_text(raw_text + "\n", encoding="utf-8")
        path.write_text(reviewed_text + "\n", encoding="utf-8")
        artifact["size_bytes"] = path.stat().st_size
    except OSError as error:
        return {
            "status": "fallback_raw",
            "reviewed_by_model": False,
            "error_code": "reviewed_text_write_failed",
            "diagnostics": _diagnostics(str(error)),
            "chunk_count": len(chunks),
        }
    return {
        **review_metadata,
        "chunk_count": len(chunks),
        "raw_character_count": len(raw_text),
        "reviewed_character_count": len(reviewed_text),
        "source_language_policy": "preserve_source_language",
        "layout_policy": "semantic_reflow",
        "raw_artifact": {
            "path": str(raw_path),
            "filename": raw_path.name,
            "mime_type": "text/plain",
            "size_bytes": raw_path.stat().st_size,
            "deliver_to_user": False,
        },
    }


def _diagnostics(stderr: str) -> str:
    value = "\n".join(
        line
        for line in stderr.splitlines()
        if not line.strip().startswith(
            (CHILD_PROGRESS_PREFIX, CHILD_RESULT_PREFIX, RESOLVE_METADATA_PREFIX, ERROR_PREFIX, AUTHENTICATION_METADATA_PREFIX)
        )
    ).strip()
    if len(value) <= MAX_DIAGNOSTIC_CHARS:
        return value
    return value[-MAX_DIAGNOSTIC_CHARS:]


def _child_result_metadata(stderr: str) -> dict[str, Any] | None:
    for line in reversed(stderr.splitlines()):
        stripped = line.strip()
        if not stripped.startswith(CHILD_RESULT_PREFIX):
            continue
        try:
            payload = json.loads(stripped[len(CHILD_RESULT_PREFIX) :])
        except json.JSONDecodeError:
            continue
        if not isinstance(payload, dict) or payload.get("schema_version") != 1:
            continue
        if payload.get("media_kind") not in {"video", "images"}:
            continue
        if not isinstance(payload.get("platform"), str):
            continue
        return payload
    return None


def _resolve_metadata(stderr: str) -> dict[str, Any] | None:
    for line in reversed(stderr.splitlines()):
        stripped = line.strip()
        if not stripped.startswith(RESOLVE_METADATA_PREFIX):
            continue
        try:
            payload = json.loads(stripped[len(RESOLVE_METADATA_PREFIX) :])
        except json.JSONDecodeError:
            continue
        if not isinstance(payload, dict) or payload.get("schema_version") != 1:
            continue
        if not isinstance(payload.get("platform"), str):
            continue
        title = payload.get("title")
        if not isinstance(title, str):
            continue
        counts = ("video_url_count", "audio_url_count", "url_count")
        if any(
            not isinstance(payload.get(name), int) or payload[name] < 0
            for name in counts
        ):
            continue
        return {
            "schema_version": 1,
            "platform": payload["platform"],
            "title": title[:2_000],
            "video_url_count": payload["video_url_count"],
            "audio_url_count": payload["audio_url_count"],
            "url_count": payload["url_count"],
            "source": str(payload.get("source") or "")[:64],
        }
    return None


def _rollback_output_changes(
    output_dir: Path,
    before: dict[Path, tuple[int, int]],
    after: dict[Path, tuple[int, int]],
) -> bool:
    changed = [path for path, signature in after.items() if before.get(path) != signature]
    if any(path in before for path in changed):
        return False
    rollback_ok = True
    for path in changed:
        try:
            path.unlink()
        except FileNotFoundError:
            continue
        except OSError:
            rollback_ok = False
    directories = sorted(
        (path for path in output_dir.rglob("*") if path.is_dir()),
        key=lambda path: len(path.parts),
        reverse=True,
    )
    for directory in directories:
        try:
            directory.rmdir()
        except OSError:
            continue
    return rollback_ok and _snapshot(output_dir) == before


def _failure_from_process(
    action: str,
    returncode: int,
    stderr: str,
    artifacts: list[dict[str, Any]],
    *,
    output_rollback_ok: bool = False,
    profile_checkpoint: dict[str, Any] | None = None,
) -> SkillFailure:
    failure = read_error(stderr)
    error_code = failure["error_code"]
    message_key = failure["message_key"]
    retryable = failure["retryable"]
    readable = _diagnostics(stderr) or f"{action} failed with exit code {returncode}"
    details: dict[str, Any] = {
        "exit_code": returncode,
        "diagnostics": readable,
        "artifacts": [] if output_rollback_ok else artifacts,
        "failure_phase": (
            "execution_no_effect"
            if output_rollback_ok and profile_checkpoint is None
            else "execution_partial"
        ),
        "side_effect_applied": not output_rollback_ok or profile_checkpoint is not None,
    }
    if (authentication := _authentication_metadata(stderr)) is not None:
        details["browser_authentication"] = authentication
        if authentication.get("status") == "valid":
            details["side_effect_applied"] = True
            details["failure_phase"] = "execution_partial"
    for key in ("status_code", "retry_after_seconds"):
        if key in failure:
            details[key] = failure[key]
    if profile_checkpoint is not None:
        details["profile_collection"] = profile_checkpoint
    return SkillFailure(
        readable,
        error_code=error_code,
        message_key=message_key,
        retryable=retryable,
        details=details,
    )


def _profile_checkpoint_pointers(
    storage_directory: Path | None,
) -> dict[str, dict[str, Any]]:
    if storage_directory is None:
        return {}
    root = storage_directory / "profile_checkpoints"
    if not root.is_dir():
        return {}
    pointers: dict[str, dict[str, Any]] = {}
    for path in root.glob("*/*/current.json"):
        try:
            payload = json.loads(path.read_text(encoding="utf-8"))
            relative = path.relative_to(root).as_posix()
        except (OSError, json.JSONDecodeError, ValueError):
            continue
        if not isinstance(payload, dict):
            continue
        pointers[relative] = {
            "state": payload.get("state"),
            "sequence": payload.get("sequence"),
            "sha256": payload.get("sha256"),
        }
    return pointers


def _changed_profile_checkpoint(
    before: dict[str, dict[str, Any]],
    after: dict[str, dict[str, Any]],
) -> dict[str, Any] | None:
    changed = [value for key, value in after.items() if before.get(key) != value]
    if not changed:
        return None
    latest = max(
        changed,
        key=lambda value: value.get("sequence")
        if isinstance(value.get("sequence"), int)
        else -1,
    )
    return {
        "schema_version": 1,
        "state": latest.get("state"),
        "checkpoint_sequence": latest.get("sequence"),
        "checkpoint_digest": latest.get("sha256"),
        "resumable_checkpoint_preserved": True,
    }


def _run_tool(
    action: str,
    command: list[str],
    output_dir: Path,
    timeout_seconds: int | None,
    storage_directory: Path | None = None,
    progress_callback: Callable[[str, int, int, dict[str, Any] | None], None] | None = None,
    browser_authentication: dict[str, str] | None = None,
    account_request_id: str | None = None,
) -> tuple[str, str, list[dict[str, Any]]]:
    before = _snapshot(output_dir)
    checkpoint_before = _profile_checkpoint_pointers(storage_directory)
    environment = os.environ.copy()
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    environment.pop(DIRECTORY_ENV, None)
    environment.pop(SCOPE_ENV, None)
    environment.pop("APP_MEDIA_ACCOUNT_ROOT", None)
    environment.pop("APP_MEDIA_ACCOUNT_REQUEST", None)
    if action == "download" and storage_directory is not None and account_request_id:
        environment["APP_MEDIA_ACCOUNT_ROOT"] = str(storage_directory)
        environment["APP_MEDIA_ACCOUNT_REQUEST"] = account_request_id
    if browser_authentication is not None:
        environment[DIRECTORY_ENV] = browser_authentication["directory_path"]
        environment[SCOPE_ENV] = browser_authentication["scope_id"]
    try:
        completed = _run_process(
            command,
            environment,
            timeout_seconds,
            progress_callback=progress_callback,
        )
    except subprocess.TimeoutExpired as error:
        stderr = error.stderr.decode(errors="replace") if isinstance(error.stderr, bytes) else (error.stderr or "")
        after = _snapshot(output_dir)
        changed = _changed_artifact_paths(before, after)
        artifacts = [_artifact(path) for path in changed]
        output_rollback_ok = _rollback_output_changes(output_dir, before, after)
        profile_checkpoint = _changed_profile_checkpoint(
            checkpoint_before,
            _profile_checkpoint_pointers(storage_directory),
        )
        configured_timeout = timeout_seconds if timeout_seconds is not None else error.timeout
        raise SkillFailure(
            f"{action} timed out after {configured_timeout} seconds",
            error_code="timeout",
            message_key="media_download.error.timeout",
            retryable=True,
            details={
                "diagnostics": _diagnostics(stderr),
                "artifacts": [] if output_rollback_ok else artifacts,
                "failure_phase": (
                    "execution_no_effect"
                    if output_rollback_ok and profile_checkpoint is None
                    else "execution_partial"
                ),
                "side_effect_applied": (
                    not output_rollback_ok or profile_checkpoint is not None
                ),
                **(
                    {"profile_collection": profile_checkpoint}
                    if profile_checkpoint is not None
                    else {}
                ),
            },
        ) from error
    after = _snapshot(output_dir)
    changed = _changed_artifact_paths(before, after)
    artifacts = [_artifact(path) for path in changed]
    if completed.returncode != 0:
        output_rollback_ok = _rollback_output_changes(output_dir, before, after)
        profile_checkpoint = _changed_profile_checkpoint(
            checkpoint_before,
            _profile_checkpoint_pointers(storage_directory),
        )
        raise _failure_from_process(
            action,
            completed.returncode,
            completed.stderr,
            artifacts,
            output_rollback_ok=output_rollback_ok,
            profile_checkpoint=profile_checkpoint,
        )
    return completed.stdout, completed.stderr, artifacts


def _run_process(
    command: list[str],
    environment: dict[str, str],
    timeout_seconds: int | None,
    *,
    progress_callback: Callable[[str, int, int, dict[str, Any] | None], None] | None = None,
) -> subprocess.CompletedProcess[str]:
    if progress_callback is None and (
        timeout_seconds is None or timeout_seconds <= SUBPROCESS_TIMEOUT_SLICE_SECONDS
    ):
        return subprocess.run(
            command,
            cwd=TOOL_DIR,
            env=environment,
            capture_output=True,
            text=True,
            timeout=timeout_seconds,
            check=False,
        )

    if progress_callback is not None:
        return _run_process_with_progress(
            command,
            environment,
            timeout_seconds,
            progress_callback,
        )

    process = subprocess.Popen(
        command,
        cwd=TOOL_DIR,
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    deadline = time.monotonic() + timeout_seconds
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            process.kill()
            stdout, stderr = process.communicate()
            raise subprocess.TimeoutExpired(
                command,
                timeout_seconds,
                output=stdout,
                stderr=stderr,
            )
        try:
            stdout, stderr = process.communicate(
                timeout=min(remaining, SUBPROCESS_TIMEOUT_SLICE_SECONDS)
            )
            return subprocess.CompletedProcess(
                command,
                process.returncode,
                stdout,
                stderr,
            )
        except subprocess.TimeoutExpired:
            continue


def _child_progress(
    line: str,
    progress_callback: Callable[[str, int, int, dict[str, Any] | None], None],
) -> bool:
    stripped = line.strip()
    if not stripped.startswith(CHILD_PROGRESS_PREFIX):
        return False
    try:
        payload = json.loads(stripped[len(CHILD_PROGRESS_PREFIX) :])
    except json.JSONDecodeError:
        return False
    if not isinstance(payload, dict):
        return False
    detail_key = payload.get("detail_key")
    current = payload.get("current")
    total = payload.get("total")
    if (
        not isinstance(detail_key, str)
        or not detail_key.startswith("media_download.")
        or isinstance(current, bool)
        or not isinstance(current, int)
        or isinstance(total, bool)
        or not isinstance(total, int)
        or total <= 0
        or current < 0
        or current > total
    ):
        return False
    params = None
    if detail_key.startswith("media_download.login."):
        platform = payload.get("platform")
        reason_code = payload.get("reason_code")
        state = detail_key.rsplit(".", 1)[-1]
        if (
            platform not in SUPPORTED_PLATFORMS
            or platform == "auto"
            or reason_code not in {"login_required", "challenge_required"}
            or state not in {"awaiting_user", "completed", "cancelled", "timeout"}
        ):
            return False
        params = {
            "platform": platform,
            "reason_code": reason_code,
            "interaction": "browser_window",
        }
        if state == "awaiting_user":
            params.update(
                {
                    "notification_delivery": "runtime",
                    "notification_renderer": "model",
                    "notification_event": "login_required",
                }
            )
    progress_callback(detail_key, current, total, params)
    return True


def _run_process_with_progress(
    command: list[str],
    environment: dict[str, str],
    timeout_seconds: int | None,
    progress_callback: Callable[[str, int, int, dict[str, Any] | None], None],
) -> subprocess.CompletedProcess[str]:
    process = subprocess.Popen(
        command,
        cwd=TOOL_DIR,
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    assert process.stdout is not None
    assert process.stderr is not None
    records: queue.Queue[tuple[str, str | None]] = queue.Queue()

    def drain(name: str, stream: Any) -> None:
        try:
            for line in stream:
                records.put((name, line))
        finally:
            records.put((name, None))

    readers = [
        threading.Thread(
            target=drain,
            args=("stdout", process.stdout),
            daemon=True,
        ),
        threading.Thread(
            target=drain,
            args=("stderr", process.stderr),
            daemon=True,
        ),
    ]
    for reader in readers:
        reader.start()

    stdout_parts: list[str] = []
    stderr_parts: list[str] = []
    closed_streams: set[str] = set()
    deadline = (
        time.monotonic() + timeout_seconds
        if timeout_seconds is not None
        else None
    )
    while len(closed_streams) < 2:
        if deadline is not None and time.monotonic() >= deadline:
            process.kill()
            process.wait()
            for reader in readers:
                reader.join(timeout=1)
            raise subprocess.TimeoutExpired(
                command,
                timeout_seconds,
                output="".join(stdout_parts),
                stderr="".join(stderr_parts),
            )
        wait_seconds = 0.25
        if deadline is not None:
            wait_seconds = max(0.01, min(wait_seconds, deadline - time.monotonic()))
        try:
            stream_name, line = records.get(timeout=wait_seconds)
        except queue.Empty:
            continue
        if line is None:
            closed_streams.add(stream_name)
            continue
        if stream_name == "stderr":
            if not _child_progress(line, progress_callback):
                stderr_parts.append(line)
        else:
            stdout_parts.append(line)

    returncode = process.wait()
    for reader in readers:
        reader.join(timeout=1)
    return subprocess.CompletedProcess(
        command,
        returncode,
        "".join(stdout_parts),
        "".join(stderr_parts),
    )


def _urls(stdout: str) -> list[str]:
    urls: list[str] = []
    for line in stdout.splitlines():
        value = line.strip()
        parsed = urlsplit(value)
        if parsed.scheme in {"http", "https"} and parsed.netloc and value not in urls:
            urls.append(value)
    return urls


def _capabilities_extra() -> dict[str, Any]:
    return {
        "schema_version": SCHEMA_VERSION,
        "source_skill": SKILL_NAME,
        "status": "ok",
        "action": "capabilities",
        "actions": list(SUPPORTED_ACTIONS),
        "collection_download_max_posts": MAX_COLLECTION_POSTS,
        "supported_platforms": list(SUPPORTED_PLATFORMS),
        "public_content_only": True,
        "system_browser_cookies": False,
        "skill_owned_browser_profile": True,
        "interactive_login_platforms": [
            "douyin",
            "xiaohongshu",
            "tiktok",
            "youtube",
            "wechat_channels",
        ],
        "image_article_posts": {
            "platforms": ["douyin", "xiaohongshu", "wechat_channels", "toutiao", "weibo"],
            "default_outputs": ["original_images", "article_text"],
            "delivery_policy": "best_effort_components",
            "text_delivery": "inline_and_artifact",
            "individual_delivery_max_images": IMAGE_ARCHIVE_THRESHOLD,
            "large_set_delivery": "ordered_zip",
            "article_included_in_large_set_archive": True,
            "background_audio_independent_of_caption": True,
            "ocr_is_separate": True,
        },
        "installed_dependencies": {
            "yt_dlp_platforms": ["youtube", "bilibili"],
            "media_processing": ["ffmpeg", "ffprobe"],
            "ocr": ["tesseract", "tesseract_language_data"],
            "browser_fallback": ["chromium_or_chrome"],
        },
        "speech_recognition_capability": "local_asr.transcribe",
    }


def _success(request_id: str, action: str, text: str, extra: dict[str, Any]) -> dict[str, Any]:
    payload = {
        "schema_version": SCHEMA_VERSION,
        "source_skill": SKILL_NAME,
        "status": "ok",
        "action": action,
    }
    payload.update(extra)
    return {
        "request_id": request_id,
        "status": "ok",
        "text": text,
        "error_text": None,
        "extra": payload,
    }


def _error(request_id: str, failure: SkillFailure) -> dict[str, Any]:
    extra = {
        "schema_version": SCHEMA_VERSION,
        "source_skill": SKILL_NAME,
        "status": "error",
        "error_code": failure.error_code,
        "message_key": failure.message_key,
        "retryable": failure.retryable,
    }
    extra.update(failure.details)
    return {
        "request_id": request_id,
        "status": "error",
        "text": "",
        "error_text": str(failure),
        "extra": extra,
    }


def _download_collection(
    request: dict[str, Any], args: dict[str, Any], progress: ProgressReporter | None,
) -> dict[str, Any]:
    try:
        posts = collection_posts(args.get("posts"))
    except ValueError as error:
        raise SkillFailure(
            str(error), error_code="invalid_collection_posts",
            message_key="media_download.error.invalid_collection_posts",
        ) from error
    root = _artifact_output_directory(request)
    request_id = request["request_id"]
    artifacts: list[dict[str, Any]] = []
    items: list[dict[str, Any]] = []
    account_use: list[dict[str, Any]] = []
    side_effect_applied = False
    for index, post in enumerate(posts, 1):
        if progress is not None:
            progress.emit(
                "media_download.download_collection.progress",
                params={"platform": post["platform"]}, current=index - 1, total=len(posts),
            )
        child = {
            **request,
            "request_id": f"{request_id}-post-{index}",
            "context": {**request["context"], "artifact_output_directory": str(root / f"post-{index:02d}")},
            "args": {"action": "download", "share": post["share"], "platform": post["platform"],
                     "profile_limit": 1, "image_archive_threshold": 1},
        }
        item = {**post, "status": "failed", "file_count": 0}
        try:
            result = respond(child, progress)["extra"]
        except SkillFailure as error:
            item.update(error_code=error.error_code, retryable=error.retryable)
            account_use.extend(error.details.get("account_use", []))
            side_effect_applied |= error.details.get("side_effect_applied") is True
        else:
            files = result.get("artifacts") or []
            account_use.extend(result.get("account_use", []))
            if files:
                for file in files:
                    filename = file.get("filename") or Path(file["path"]).name
                    artifacts.append({**file, "filename": f"{index:02d}-{filename}"})
                item.update(status="succeeded", file_count=len(files))
            else:
                item["error_code"] = "media_not_found"
        items.append(item)
    if progress is not None:
        progress.emit("media_download.download_collection.completed", current=len(posts), total=len(posts))
    completed = sum(item["status"] == "succeeded" for item in items)
    retryable = any(item.get("retryable") for item in items)
    extra = {
        "collection_download": {"schema_version": 1, "part": "downloader", "requested": len(posts),
                                "succeeded": completed, "failed": len(posts) - completed, "items": items},
        "artifacts": artifacts,
        "account_use": account_use,
        "count": len(artifacts),
        "model_observation": {"action": "download_collection", "terminal": True,
                              "requested": len(posts), "succeeded": completed, "failed": len(posts) - completed,
                              "retryable": retryable},
        "delivery": {"intent": "artifact" if artifacts else "model_synthesis", "deliver_to_user": bool(artifacts)},
    }
    if not completed:
        raise SkillFailure(
            "No collected post produced a media file.",
            error_code="collection_download_failed", message_key="media_download.error.collection_download_failed",
            retryable=retryable,
            details={
                **extra,
                "failure_phase": "execution_partial" if side_effect_applied else "execution_no_effect",
                "side_effect_applied": side_effect_applied,
            },
        )
    return _success(request_id, "download_collection", f"Downloaded {completed} of {len(posts)} collected posts.", extra)


def respond(
    request: dict[str, Any],
    progress: ProgressReporter | None = None,
) -> dict[str, Any]:
    try:
        request_id = request.get("request_id")
        if not isinstance(request_id, str) or not request_id.strip():
            raise SkillFailure(
                "request_id must be a non-empty string",
                error_code="schema_error",
                message_key="media_download.error.invalid_request_id",
            )
        args = _args(request)
        action = _string(args, "action", required=True, max_length=64)
        assert action is not None
        if action not in SUPPORTED_ACTIONS:
            raise SkillFailure(
                f"unsupported action: {action}",
                error_code="unsupported_action",
                message_key="media_download.error.unsupported_action",
            )
        if action == "capabilities":
            return _success(
                request_id,
                action,
                "Media download capabilities are available.",
                _capabilities_extra(),
            )
        if action == "download_collection":
            return _download_collection(request, args, progress)

        if action in {"account_status", "account_logout"}:
            storage_directory = _skill_storage_directory(request)
            if storage_directory is None:
                raise SkillFailure("skill_storage_required", error_code="skill_storage_required", message_key="media_download.error.skill_storage_required")
            platform = args.get("platform", "auto")
            if platform not in SUPPORTED_PLATFORMS:
                raise SkillFailure("platform_unsupported", error_code="platform_unsupported", message_key="media_download.error.platform_unsupported")
            try:
                if action == "account_status":
                    rows = account_status(storage_directory, [p for p in SUPPORTED_PLATFORMS if p != "auto"] if platform == "auto" else [platform])
                else:
                    if args.get("confirm") is not True or platform == "auto":
                        raise AccountSessionError("account_logout_confirmation_required")
                    authentication = None
                    granted = _browser_authentication_context(request)
                    if platform == "wechat_channels" and granted is not None:
                        from browser_authentication import AuthenticationStore
                        authentication = AuthenticationStore(Path(granted["directory_path"]), granted["scope_id"], "https://yuanbao.tencent.com", platform)
                    rows = [logout_account(storage_directory, platform, authentication=authentication)]
                return _success(request_id, action, "",
                                {"accounts": rows, "side_effect_applied": action == "account_logout"})
            except (AccountSessionError, OSError, TimeoutError, RuntimeError) as error:
                code = getattr(error, "error_code", "account_operation_failed")
                if code == "browser_profile_busy":
                    code = "account_session_busy"
                partial = bool(getattr(error, "side_effect_applied", False))
                raise SkillFailure(code, error_code=code, message_key=f"media_download.error.{code}", retryable=code == "account_session_busy",
                                   details={"side_effect_applied": partial, "failure_phase": "execution_partial" if partial else "pre_dispatch"}) from error

        output_dir = _artifact_output_directory(request)
        # Downloads may legitimately take a long time. Keep per-request network
        # timeouts, cancellation, and durable background polling without adding
        # a planner-supplied whole-operation deadline.
        operation_timeout = (
            None
            if action == "download"
            else _optional_integer(
                args,
                "operation_timeout_seconds",
                minimum=5,
                maximum=2_592_000,
            )
        )
        try:
            validate_output_mode(args.get("output_mode"))
        except OutputSelectionError as error:
            raise SkillFailure(str(error), error_code=error.error_code,
                               message_key=f"media_download.error.{error.error_code}") from error
        storage_directory = _skill_storage_directory(request)
        authentication = _browser_authentication_context(request) if action == "download" and _bool(args, "public_only", False) else None
        if action == "download":
            image_archive_threshold = _image_archive_threshold(args)
            command = _build_download_command(
                args,
                output_dir,
                resolve_only=False,
                storage_directory=storage_directory,
            )
        elif action == "resolve":
            command = _build_download_command(args, output_dir, resolve_only=True)
        elif action == "ocr":
            command = _build_ocr_command(request, args, output_dir)
        else:
            command = _build_prepare_x_command(request, args, output_dir)
    except SkillFailure as failure:
        raise _mark_not_applied(failure, "pre_dispatch")

    if progress is not None:
        progress.emit(
            f"media_download.{action}.starting",
            params={"action": action},
            current=0,
            total=1,
        )

    try:
        lease = session_lease(storage_directory, shared=True) if action == "download" and storage_directory is not None else nullcontext()
        with lease:
            stdout, stderr, artifacts = _run_tool(
                action, command, output_dir, operation_timeout, storage_directory,
                progress.forward_child if progress is not None else None,
                **({"browser_authentication": authentication} if authentication is not None else {}),
                **({"account_request_id": request_id} if action == "download" and storage_directory is not None else {}),
            )
    except AccountSessionError as error:
        raise _mark_not_applied(SkillFailure(error.error_code, error_code=error.error_code,
            message_key=f"media_download.error.{error.error_code}", retryable=error.error_code == "account_session_busy"), "pre_dispatch") from error
    except SkillFailure as failure:
        if action == "download" and storage_directory is not None:
            failure.details["account_use"] = read_task_use(storage_directory, request_id, consume=True)
        raise
    account_use = read_task_use(storage_directory, request_id, consume=True) if action == "download" and storage_directory is not None else []
    source_media = _child_result_metadata(stderr) if action == "download" else None
    if progress is not None:
        progress.emit(
            f"media_download.{action}.completed",
            params={"action": action},
            current=1,
            total=1,
        )
    if action == "ocr":
        for artifact in artifacts:
            artifact["artifact_role"] = "recognized_text"
            artifact["recognition_source"] = "local_ocr"
            artifact["recognition_engine"] = "tesseract"
        recognition_review = _review_local_ocr_artifact(artifacts)
    else:
        recognition_review = None
    diagnostic_files: list[dict[str, Any]] = []
    if action == "download":
        artifacts, diagnostic_files = _partition_download_artifacts(artifacts)
    urls = _urls(stdout) if action == "resolve" else []
    resolve_metadata = _resolve_metadata(stderr) if action == "resolve" else None
    if action == "resolve" and not urls:
        raise SkillFailure(
            "media resolver completed without returning a downloadable URL",
            error_code="media_not_found",
            message_key="media_download.error.media_not_found",
            details={"diagnostics": _diagnostics(stderr)},
        )
    delivery_capable = action in {"download", "ocr"}
    deliver_to_user = not delivery_capable or _bool(args, "deliver_to_user", True)
    inline_article = None
    inline_recognition = None
    image_delivery = None
    processing_inputs = None
    if action == "download" and deliver_to_user:
        artifacts, image_delivery, processing_inputs = _package_large_image_delivery(
            artifacts,
            output_dir,
            image_archive_threshold=image_archive_threshold,
        )
        inline_article = _article_text_delivery(artifacts)
    elif action == "ocr" and deliver_to_user:
        inline_recognition = _ocr_text_delivery(
            artifacts,
            fallback_from=_string(args, "fallback_from", max_length=64),
        )
    if action == "download" and args.get("output_mode") is not None:
        try:
            artifacts = select_download_output(artifacts, args["output_mode"], _artifact)
        except OutputSelectionError as error:
            raise SkillFailure(str(error), error_code=error.error_code,
                               message_key=f"media_download.error.{error.error_code}") from error
    if action == "download":
        processing_inputs = _composite_processing_inputs(artifacts, processing_inputs)
        processing_inputs = prepare_video_inputs(
            artifacts,
            processing_inputs,
            output_dir,
            str(args.get("text_conversion_scope") or "auto"),
            _artifact,
            progress,
        )
        if deliver_to_user:
            promote_video_audio_delivery(artifacts, processing_inputs, _artifact)
    count = len(urls) if action == "resolve" else len(artifacts)
    noun = "URL" if action == "resolve" else "file"
    text = f"{action} completed with {count} {noun}{'' if count == 1 else 's'}."
    if inline_article is not None:
        text = inline_article["text"]
    elif inline_recognition is not None:
        text = inline_recognition["text"]
    result_artifacts = artifacts
    delivery = None
    saved_files = None
    if delivery_capable:
        delivery = {
            "intent": (
                "artifact"
                if deliver_to_user and result_artifacts
                else "model_synthesis"
                if deliver_to_user
                else "save_only"
            ),
            "deliver_to_user": deliver_to_user,
        }
        if not deliver_to_user:
            result_artifacts = []
            saved_files = artifacts
            locations = ", ".join(item["path"] for item in artifacts) or str(output_dir)
            text = f"{action} completed with {count} {noun}{'' if count == 1 else 's'}. Saved locally at: {locations}"
    extra = {
        "count": count,
        "urls": urls,
        "artifacts": result_artifacts,
        "output_directory": str(output_dir),
        "diagnostics": _diagnostics(stderr),
    }
    if resolve_metadata is not None:
        extra["resolve_metadata"] = resolve_metadata
    if action == "download":
        extra["account_use"] = account_use
        if (authentication_metadata := _authentication_metadata(stderr)) is not None:
            extra["browser_authentication"] = authentication_metadata
        if source_media is not None:
            extra["source_media"] = source_media
        extra["content_bundle"] = _content_bundle(
            artifacts,
            inline_article,
            image_delivery,
            processing_inputs,
            str(args.get("text_conversion_scope") or "auto"),
        )
        if processing_inputs is not None:
            extra["processing_inputs"] = processing_inputs
        profile_collection = _profile_collection_summary(artifacts)
        if profile_collection is not None:
            extra["profile_collection"] = profile_collection
        if inline_article is not None:
            extra["article_delivery"] = inline_article
    if delivery is not None:
        extra["delivery"] = delivery
    if saved_files is not None:
        extra["saved_files"] = saved_files
    if diagnostic_files:
        extra["diagnostic_files"] = diagnostic_files
    if action == "ocr":
        fallback_from = _string(args, "fallback_from", max_length=64)
        extra["recognition"] = {
            "source": "local_ocr",
            "engine": "tesseract",
            "reviewed_by_model": bool(
                recognition_review
                and recognition_review.get("reviewed_by_model") is True
            ),
        }
        if fallback_from == "image_vision.extract_text":
            extra["recognition"]["fallback_from"] = fallback_from
            extra["recognition"]["fallback_reason"] = "vision_unavailable"
            extra["recognition"]["notice_key"] = (
                "media_download.notice.vision_unavailable_ocr_fallback"
            )
        if recognition_review is not None:
            extra["recognition_review"] = recognition_review
        if inline_recognition is not None:
            extra["recognition_delivery"] = inline_recognition
    return _success(
        request_id,
        action,
        text,
        extra,
    )


def main() -> None:
    request_id = "invalid"
    progress: ProgressReporter | None = None
    try:
        line = sys.stdin.buffer.readline()
        if not line:
            raise SkillFailure(
                "request line is empty",
                error_code="schema_error",
                message_key="media_download.error.empty_request",
            )
        request = json.loads(line)
        if not isinstance(request, dict):
            raise SkillFailure(
                "request must be a JSON object",
                error_code="schema_error",
                message_key="media_download.error.invalid_request",
            )
        raw_request_id = request.get("request_id")
        if isinstance(raw_request_id, str) and raw_request_id.strip():
            request_id = raw_request_id
        raw_args = request.get("args")
        raw_action = raw_args.get("action") if isinstance(raw_args, dict) else None
        if isinstance(raw_action, str) and raw_action in SUPPORTED_ACTIONS:
            progress = ProgressReporter(request_id)
            progress.emit(
                "media_download.precheck.starting",
                params={"action": raw_action},
                current=0,
                total=1,
            )
        response = respond(request, progress)
    except SkillFailure as failure:
        response = _error(request_id, failure)
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        response = _error(
            request_id,
            SkillFailure(
                f"invalid request JSON: {error}",
                error_code="schema_error",
                message_key="media_download.error.invalid_json",
            ),
        )
    except Exception as error:  # protocol boundary
        response = _error(
            request_id,
            SkillFailure(
                f"unexpected media download failure: {error}",
                error_code="execution_failed",
                message_key="media_download.error.unexpected",
            ),
        )
    sys.stdout.write(json.dumps(response, ensure_ascii=False, separators=(",", ":")) + "\n")


if __name__ == "__main__":
    main()
