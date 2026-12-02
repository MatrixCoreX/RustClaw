"""Bounded workspace and artifact access for Feishu attachments."""

from pathlib import Path
from uuid import uuid4
import mimetypes
import os
import re
import stat


MAX_FILE_BYTES = 20 * 1024 * 1024
UPLOAD = {"upload_drive_file", "upload_document_media"}
DOWNLOAD = {"download_drive_file", "download_document_media"}
DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
SAFE_NAME = re.compile(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,127}")


def upload_form(action, context, data):
    root = context.get("workspace_root")
    path = Path(data["file_path"])
    if not isinstance(root, str) or not Path(root).is_absolute():
        raise ValueError("workspace unavailable")
    if path.is_absolute() or not path.parts or ".." in path.parts:
        raise ValueError("attachment path invalid")
    name = data.get("file_name") or path.name
    if not SAFE_NAME.fullmatch(name):
        raise ValueError("attachment name invalid")
    parent_node = data["parent_node"]
    if not SAFE_NAME.fullmatch(parent_node):
        raise ValueError("attachment destination invalid")
    parent_type = data.get("parent_type", "explorer")
    if action == "upload_document_media" and parent_type not in {"docx_image", "docx_file", "bitable_image", "bitable_file"}:
        raise ValueError("attachment type invalid")
    payload = read_workspace_file(Path(root), path)
    boundary = "feishu-" + uuid4().hex
    fields = {"parent_type": parent_type, "parent_node": parent_node, "file_name": name, "size": str(len(payload))}
    parts = [f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'.encode()
             for key, value in fields.items()]
    parts.append(
        f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
        "Content-Type: application/octet-stream\r\n\r\n".encode()
    )
    parts.extend((payload, f"\r\n--{boundary}--\r\n".encode()))
    return b"".join(parts), f"multipart/form-data; boundary={boundary}"


def read_workspace_file(root, relative):
    directory = os.open(root, DIRECTORY)
    try:
        for segment in relative.parts[:-1]:
            child = os.open(segment, DIRECTORY, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(relative.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        with os.fdopen(fd, "rb") as file:
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or not 1 <= info.st_size <= MAX_FILE_BYTES:
                raise ValueError("attachment size or type invalid")
            payload = file.read(MAX_FILE_BYTES + 1)
            if len(payload) != info.st_size:
                raise ValueError("attachment changed during upload")
            return payload
    finally:
        os.close(directory)


def save_download(context, data, payload):
    directory_path = context.get("artifact_output_directory")
    filename = data["file_name"]
    if not isinstance(directory_path, str) or not Path(directory_path).is_absolute() or not SAFE_NAME.fullmatch(filename):
        raise ValueError("invalid artifact location")
    if type(payload) is not bytes or not 1 <= len(payload) <= MAX_FILE_BYTES:
        raise ValueError("invalid attachment response")
    stem = uuid4().hex
    temporary = stem + ".part"
    final_name = stem + "-" + filename
    directory = os.open(directory_path, DIRECTORY)
    try:
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, "wb") as file:
                file.write(payload)
            os.rename(temporary, final_name, src_dir_fd=directory, dst_dir_fd=directory)
        except Exception:
            os.unlink(temporary, dir_fd=directory)
            raise
    finally:
        os.close(directory)
    return {
        "path": str(Path(directory_path) / final_name), "filename": filename,
        "mime_type": mimetypes.guess_type(filename)[0] or "application/octet-stream",
        "size_bytes": len(payload), "artifact_role": "feishu_attachment",
    }
