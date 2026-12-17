use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde::Serialize;
use serde_json::{json, Value};

use crate::AppState;
use claw_core::channel_ingress::ChannelIngressAttachment;

pub(crate) const MAX_UI_ATTACHMENTS: usize = 10;
pub(crate) const MAX_UI_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_UI_TOTAL_ATTACHMENT_BYTES: usize = 60 * 1024 * 1024;
pub(crate) const MAX_CHANNEL_ATTACHMENTS: usize = 20;
pub(crate) const MAX_CHANNEL_ATTACHMENT_BYTES: u64 = 100 * 1024 * 1024;
pub(crate) const MAX_CHANNEL_TOTAL_ATTACHMENT_BYTES: u64 = 250 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct UiAttachmentConstraints {
    schema_version: u32,
    status: &'static str,
    channel: &'static str,
    max_attachments: usize,
    max_attachment_bytes: usize,
    max_total_attachment_bytes: usize,
    error_codes: [&'static str; 3],
}

pub(crate) fn ui_attachment_constraints() -> UiAttachmentConstraints {
    UiAttachmentConstraints {
        schema_version: 1,
        status: "ok",
        channel: "ui_base64",
        max_attachments: MAX_UI_ATTACHMENTS,
        max_attachment_bytes: MAX_UI_ATTACHMENT_BYTES,
        max_total_attachment_bytes: MAX_UI_TOTAL_ATTACHMENT_BYTES,
        error_codes: [
            "ui_attachments_too_many",
            "ui_attachment_too_large",
            "ui_attachments_total_too_large",
        ],
    }
}

#[derive(Debug, Clone)]
struct UiAttachmentInput {
    name: String,
    mime_type: String,
    kind: String,
    data_url: String,
}

#[derive(Debug, Clone, serde::Deserialize, Serialize)]
pub(crate) struct MaterializedAttachment {
    name: String,
    mime_type: String,
    kind: String,
    #[serde(rename = "path")]
    rel_path: String,
    size: usize,
}

/// Only the files created under this submission's server-generated call ID.
pub(crate) struct PreparedUiAttachments {
    root: PathBuf,
    files: Vec<MaterializedAttachment>,
}

impl PreparedUiAttachments {
    pub(crate) fn keep(mut self) {
        self.files.clear();
    }
}

impl Drop for PreparedUiAttachments {
    fn drop(&mut self) {
        let Some(first) = self.files.first() else {
            return;
        };
        let file = self.root.join(&first.rel_path);
        let Some(directory) = file.parent() else {
            return;
        };
        for attachment in &self.files {
            let _ = crate::secure_workspace_fs::remove_workspace_file(
                &self.root,
                &self.root.join(&attachment.rel_path),
            );
        }
        for metadata in [".upload-manifest.json", ".upload-lock"] {
            let _ = crate::secure_workspace_fs::remove_workspace_file(
                &self.root,
                &directory.join(metadata),
            );
        }
    }
}

pub(crate) fn prepare_submission(
    state: &AppState,
    request: &mut claw_core::types::SubmitTaskRequest,
    identity: Option<&claw_core::types::AuthIdentity>,
    user_id: i64,
    chat_id: i64,
    call_id: &str,
) -> Result<PreparedUiAttachments, (axum::http::StatusCode, String)> {
    use axum::http::StatusCode;
    let root = match identity {
        Some(identity) => state.identity_files_root(identity).map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace_scope_unavailable".to_owned(),
            )
        })?,
        None => claw_core::channel_workspace::private_directory(
            &state.skill_rt.workspace_root,
            &format!("legacy-task:{call_id}"),
        )
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace_scope_unavailable".to_owned(),
            )
        })?,
    };
    if let Some(ingress) = request.ingress.as_ref() {
        validate_channel_ingress_attachments(&root, &ingress.attachments)
            .map_err(|code| (StatusCode::BAD_REQUEST, code.to_string()))?;
    }
    let files =
        materialize_ui_task_attachments_at(&root, &mut request.payload, user_id, chat_id, call_id)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    Ok(PreparedUiAttachments { root, files })
}

#[cfg(test)]
pub(crate) fn materialize_ui_task_attachments(
    state: &AppState,
    payload: &mut Value,
    effective_user_id: i64,
    effective_chat_id: i64,
    call_id: &str,
) -> Result<(), String> {
    materialize_ui_task_attachments_at(
        state.skill_rt.files_root(),
        payload,
        effective_user_id,
        effective_chat_id,
        call_id,
    )
    .map(|_| ())
}

pub(crate) fn materialize_ui_task_attachments_at(
    workspace_root: &Path,
    payload: &mut Value,
    effective_user_id: i64,
    effective_chat_id: i64,
    call_id: &str,
) -> Result<Vec<MaterializedAttachment>, String> {
    let inputs = collect_ui_attachment_inputs(payload);
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    if inputs.len() > MAX_UI_ATTACHMENTS {
        return Err("ui_attachments_too_many".to_string());
    }

    let decoded = inputs
        .into_iter()
        .map(|input| {
            let (bytes, data_mime_type) = decode_data_url(&input.data_url)?;
            Ok(UploadInput {
                name: input.name,
                kind: input.kind,
                mime_type: if input.mime_type.trim().is_empty() {
                    data_mime_type.unwrap_or_else(|| "application/octet-stream".into())
                } else {
                    input.mime_type
                },
                bytes: std::io::Cursor::new(bytes),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let materialized = commit_upload_batch(
        workspace_root,
        effective_user_id,
        effective_chat_id,
        call_id,
        decoded,
    )?;
    rewrite_payload_attachments(payload, &materialized);
    Ok(materialized)
}

#[path = "ui_attachment_upload.rs"]
mod upload;
pub(crate) use upload::{commit_upload_batch, validate_upload_references, UploadInput};

pub(crate) fn validate_channel_ingress_attachments(
    workspace_root: &Path,
    attachments: &[ChannelIngressAttachment],
) -> Result<(), &'static str> {
    if attachments.len() > MAX_CHANNEL_ATTACHMENTS {
        return Err("channel_attachments_too_many");
    }
    let canonical_root = workspace_root
        .canonicalize()
        .map_err(|_| "channel_attachment_workspace_unavailable")?;
    let mut total_bytes = 0_u64;
    let mut canonical_paths = HashSet::new();
    for attachment in attachments {
        let raw_path = attachment.path.trim();
        if raw_path.is_empty()
            || Path::new(raw_path).is_absolute()
            || Path::new(raw_path)
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err("channel_attachment_path_invalid");
        }
        if attachment.kind.trim().is_empty()
            || attachment.kind.len() > 64
            || attachment
                .mime_type
                .as_deref()
                .is_some_and(|value| value.len() > 256)
        {
            return Err("channel_attachment_metadata_invalid");
        }
        let candidate = canonical_root.join(raw_path);
        let metadata =
            std::fs::symlink_metadata(&candidate).map_err(|_| "channel_attachment_missing")?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("channel_attachment_type_invalid");
        }
        let canonical = candidate
            .canonicalize()
            .map_err(|_| "channel_attachment_missing")?;
        if !canonical.starts_with(&canonical_root) {
            return Err("channel_attachment_path_outside_workspace");
        }
        if !canonical_paths.insert(canonical) {
            return Err("channel_attachment_duplicate");
        }
        let size = metadata.len();
        if size > MAX_CHANNEL_ATTACHMENT_BYTES {
            return Err("channel_attachment_too_large");
        }
        if attachment.size.is_some_and(|declared| declared != size) {
            return Err("channel_attachment_size_mismatch");
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_CHANNEL_TOTAL_ATTACHMENT_BYTES {
            return Err("channel_attachments_total_too_large");
        }
    }
    Ok(())
}

pub(crate) fn prompt_with_ui_attachment_context(prompt: &str, payload: &Value) -> String {
    let paths = attachment_context_paths(payload);
    if paths.is_empty() {
        return prompt.to_string();
    }
    let mut lines = Vec::new();
    lines.push("[AGENT_ATTACHMENT_CONTEXT]".to_string());
    for (kind, path) in paths {
        lines.push(format!("{kind}_path={path}"));
    }
    lines.push("[/AGENT_ATTACHMENT_CONTEXT]".to_string());
    let context = lines.join("\n");
    if prompt.trim().is_empty() {
        context
    } else {
        format!("{}\n\n{}", prompt.trim(), context)
    }
}

fn collect_ui_attachment_inputs(payload: &Value) -> Vec<UiAttachmentInput> {
    if let Some(items) = payload.get("attachments").and_then(Value::as_array) {
        return items
            .iter()
            .filter_map(|item| attachment_input_from_value(item, None))
            .collect();
    }

    let mut out = Vec::new();
    if let Some(items) = payload.get("images").and_then(Value::as_array) {
        for item in items {
            if let Some(input) = attachment_input_from_value(item, Some("image")) {
                out.push(input);
            }
        }
    }
    if let Some(audio) = payload.get("audio") {
        if let Some(input) = attachment_input_from_value(audio, Some("audio")) {
            out.push(input);
        }
    }
    if let Some(items) = payload.get("videos").and_then(Value::as_array) {
        for item in items {
            if let Some(input) = attachment_input_from_value(item, Some("video")) {
                out.push(input);
            }
        }
    } else if let Some(video) = payload.get("video") {
        if let Some(input) = attachment_input_from_value(video, Some("video")) {
            out.push(input);
        }
    }
    out
}

fn attachment_input_from_value(
    value: &Value,
    forced_kind: Option<&str>,
) -> Option<UiAttachmentInput> {
    let obj = value.as_object()?;
    let data_url = obj
        .get("base64")
        .or_else(|| obj.get("data_url"))
        .or_else(|| obj.get("dataUrl"))
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if data_url.is_empty() {
        return None;
    }
    let mime_type = obj
        .get("mime_type")
        .or_else(|| obj.get("mimeType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let kind = forced_kind
        .or_else(|| obj.get("kind").and_then(Value::as_str))
        .map(|v| normalize_kind(v, &mime_type))
        .unwrap_or_else(|| normalize_kind("", &mime_type));
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| default_name_for_attachment(&kind, &mime_type));
    Some(UiAttachmentInput {
        name,
        mime_type,
        kind,
        data_url,
    })
}

fn decode_data_url(raw: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let trimmed = raw.trim();
    let (mime_type, encoded) = if let Some(rest) = trimmed.strip_prefix("data:") {
        let Some((meta, body)) = rest.split_once(',') else {
            return Err("ui_attachment_invalid_data_url".to_string());
        };
        if !meta.to_ascii_lowercase().contains(";base64") {
            return Err("ui_attachment_data_url_not_base64".to_string());
        }
        let mime = meta
            .split(';')
            .next()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned);
        (mime, body.trim())
    } else {
        (None, trimmed)
    };
    let compact = encoded.split_whitespace().collect::<String>();
    let bytes = BASE64_STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| "ui_attachment_base64_decode_failed".to_string())?;
    Ok((bytes, mime_type))
}

fn rewrite_payload_attachments(payload: &mut Value, attachments: &[MaterializedAttachment]) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    for key in ["images", "audio", "audios", "video", "videos", "files"] {
        obj.remove(key);
    }
    let mut all = Vec::new();
    let mut images = Vec::new();
    let mut audios = Vec::new();
    let mut videos = Vec::new();
    let mut files = Vec::new();
    for attachment in attachments {
        let entry = json!({
            "name": attachment.name,
            "mime_type": attachment.mime_type,
            "kind": attachment.kind,
            "path": attachment.rel_path,
            "size": attachment.size,
        });
        all.push(entry.clone());
        match attachment.kind.as_str() {
            "image" => images.push(entry),
            "audio" => audios.push(entry),
            "video" => videos.push(entry),
            _ => files.push(entry),
        }
    }
    obj.insert("attachments".to_string(), Value::Array(all));
    if !images.is_empty() {
        obj.insert("images".to_string(), Value::Array(images));
    }
    if !audios.is_empty() {
        obj.insert("audio".to_string(), audios[0].clone());
        obj.insert("audios".to_string(), Value::Array(audios));
    }
    if !videos.is_empty() {
        obj.insert("video".to_string(), videos[0].clone());
        obj.insert("videos".to_string(), Value::Array(videos));
    }
    if !files.is_empty() {
        obj.insert("files".to_string(), Value::Array(files));
    }
}

fn attachment_context_paths(payload: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(items) = payload.get("attachments").and_then(Value::as_array) {
        for item in items {
            if let Some(path) = item.get("path").and_then(Value::as_str).map(str::trim) {
                if !path.is_empty() {
                    let kind = item
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(|v| normalize_kind(v, ""))
                        .unwrap_or_else(|| "file".to_string());
                    out.push((kind, path.to_string()));
                }
            }
        }
    }
    out
}

fn normalize_kind(raw: &str, mime_type: &str) -> String {
    let raw = raw.trim().to_ascii_lowercase();
    if matches!(raw.as_str(), "image" | "audio" | "video") {
        return raw;
    }
    let mime = mime_type.trim().to_ascii_lowercase();
    if mime.starts_with("image/") {
        "image".to_string()
    } else if mime.starts_with("audio/") {
        "audio".to_string()
    } else if mime.starts_with("video/") {
        "video".to_string()
    } else {
        "file".to_string()
    }
}

fn default_mime_for_kind(kind: &str) -> &'static str {
    match kind {
        "image" => "image/png",
        "audio" => "audio/webm",
        "video" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn default_name_for_kind(kind: &str) -> &'static str {
    match kind {
        "image" => "image.png",
        "audio" => "audio.webm",
        "video" => "video.mp4",
        _ => "attachment.bin",
    }
}

fn default_name_for_attachment(kind: &str, mime_type: &str) -> String {
    let base = match kind {
        "image" => "image",
        "audio" => "audio",
        "video" => "video",
        _ => "attachment",
    };
    format!("{base}.{}", default_extension_for(kind, mime_type))
}

fn safe_upload_filename(raw_name: &str, kind: &str, mime_type: &str) -> String {
    let basename = Path::new(raw_name)
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_else(|| default_name_for_kind(kind));
    let mut safe = basename
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    safe = safe.trim_matches('.').to_string();
    if safe.is_empty() {
        safe = default_name_for_kind(kind).to_string();
    }
    if Path::new(&safe).extension().is_none() {
        safe.push('.');
        safe.push_str(default_extension_for(kind, mime_type));
    }
    safe
}

fn safe_path_token(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn default_extension_for(kind: &str, mime_type: &str) -> &'static str {
    let mime = mime_type.trim().to_ascii_lowercase();
    if mime == "application/vnd.openxmlformats-officedocument.wordprocessingml.document" {
        "docx"
    } else if mime == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" {
        "xlsx"
    } else if mime == "application/vnd.openxmlformats-officedocument.presentationml.presentation" {
        "pptx"
    } else if mime.contains("wav") {
        "wav"
    } else if mime.contains("mpeg") || mime.contains("mp3") {
        "mp3"
    } else if mime.contains("mp4") {
        if kind == "video" {
            "mp4"
        } else {
            "m4a"
        }
    } else if mime.contains("m4a") {
        "m4a"
    } else if mime.contains("ogg") || mime.contains("opus") {
        "ogg"
    } else if mime.contains("webm") {
        "webm"
    } else if mime.contains("png") {
        "png"
    } else if mime.contains("jpeg") || mime.contains("jpg") {
        "jpg"
    } else if mime.contains("webp") {
        "webp"
    } else if kind == "audio" {
        "webm"
    } else if kind == "image" {
        "png"
    } else if kind == "video" {
        "mp4"
    } else {
        "bin"
    }
}

fn path_is_under_root(root: &Path, path: &Path) -> bool {
    let normalized = normalize_path_lexically(path);
    normalized.starts_with(normalize_path_lexically(root))
}

fn normalize_path_lexically(path: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
#[path = "ui_attachments_tests.rs"]
mod tests;
