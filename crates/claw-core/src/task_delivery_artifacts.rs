//! Resolve immutable task artifacts for channel delivery.
//! Legacy line rendering remains available for existing adapters and receipt identities.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::{
    channel_delivery_tokens::{
        legacy_delivery_tokens, parse_legacy_delivery_line_ref, scrub_inline_task_artifact_handles,
        LegacyDeliveryLocation,
    },
    wechat_reply_media::{
        classify_path_kind, strip_wechat_delivery_lines, WechatOutboundKind, WechatOutboundMedia,
        WechatOutboundSource,
    },
};

const TASK_ARTIFACT_SCHEMA_VERSION: u32 = 2;
const LEGACY_TASK_ARTIFACT_SCHEMA_VERSION: u32 = 1;
const MAX_TASK_ARTIFACTS: usize = 128;
const ASYNC_JOB_COMPLETION_SOURCE: &str = "async_job_completion_checkpoint";
const ASYNC_JOB_TERMINAL_OBSERVATION_POINTERS: &[&str] = &[
    "/task_journal/trace/task_checkpoint/boundary_context/async_job_terminal_observation",
    "/task_journal/summary/task_checkpoint/boundary_context/async_job_terminal_observation",
    "/task_checkpoint/boundary_context/async_job_terminal_observation",
    "/task_lifecycle/resume_executor_result_projection/final_result_json/task_journal/trace/task_checkpoint/boundary_context/async_job_terminal_observation",
    "/task_lifecycle/resume_executor_result_projection/final_result_json/task_journal/summary/task_checkpoint/boundary_context/async_job_terminal_observation",
];

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
struct TaskDeliveryArtifactManifest {
    schema_version: u32,
    id: String,
    #[serde(default)]
    artifact_ref: String,
    filename: String,
    kind: String,
    mime_type: String,
    size_bytes: u64,
    sha256: String,
    download_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryPreference {
    Default,
    Enabled,
    Disabled,
}

/// Merge structured task artifacts into the messages consumed by native channel adapters.
///
/// When artifacts are available, legacy delivery-token lines are removed and replaced with
/// tokens pointing at clawd's immutable task delivery copies. Named `FILE:` / `VIDEO_FILE:`
/// lines remap onto those copies; they do not drop other non-internal task artifacts that
/// were already materialized for user delivery. Remaining `artifact:task/...` handles in the
/// user-visible reply are rewritten to the artifact filename. Dedicated `PREFIX:/abs/path`
/// lines stay adapter-only. If a task explicitly disables delivery, all delivery-token lines
/// are removed. If any selected manifest cannot be resolved safely, the original messages
/// are retained as a compatibility fallback.
pub fn merge_task_artifact_delivery_messages(
    task_id: &str,
    result_json: Option<&Value>,
    workspace_root: &Path,
    messages: Vec<String>,
) -> Vec<String> {
    merge_task_artifact_delivery(task_id, result_json, workspace_root, messages).0
}

#[derive(Debug, Clone)]
pub struct ResolvedTaskDeliveryArtifact {
    legacy_line: String,
    pub media: WechatOutboundMedia,
    pub sha256: String,
}

impl ResolvedTaskDeliveryArtifact {
    /// Identity used by existing durable delivery plans, including in-flight retries.
    pub fn legacy_line(&self) -> &str {
        &self.legacy_line
    }
}

pub fn merge_task_artifact_delivery(
    task_id: &str,
    result_json: Option<&Value>,
    workspace_root: &Path,
    messages: Vec<String>,
) -> (Vec<String>, Option<Vec<ResolvedTaskDeliveryArtifact>>) {
    let messages = messages_without_internal_runtime_delivery_lines(messages, workspace_root);
    let preference = task_delivery_preference(result_json);
    if preference == DeliveryPreference::Disabled {
        return (messages_without_delivery_lines(messages), None);
    }

    let manifests = task_artifact_manifests(task_id, result_json);
    if manifests.is_empty() {
        return (
            messages_without_unresolved_task_artifact_lines(messages),
            None,
        );
    }
    let messages = messages_without_internal_manifest_delivery_lines(messages, &manifests);
    let mut explicit_references: Vec<String> = messages
        .iter()
        .flat_map(|message| legacy_delivery_tokens(message))
        .map(|token| token.reference)
        .collect();
    for message in &messages {
        for handle in inline_task_artifact_handles(message) {
            if explicit_references
                .iter()
                .all(|existing| existing != &handle)
            {
                explicit_references.push(handle);
            }
        }
    }
    let selected_manifests = manifests
        .iter()
        .filter(|manifest| !internal_runtime_artifact(manifest))
        .collect::<Vec<_>>();
    if selected_manifests.is_empty() {
        return (
            if explicit_references
                .iter()
                .any(|reference| task_artifact_reference(reference))
            {
                messages_without_unresolved_task_artifact_lines(messages)
            } else {
                messages
            },
            None,
        );
    }
    if !explicit_references.is_empty()
        && !explicit_references.iter().all(|reference| {
            selected_manifests
                .iter()
                .any(|manifest| manifest_matches_reference(task_id, manifest, reference))
        })
        && explicit_references
            .iter()
            .any(|reference| !task_artifact_reference(reference))
    {
        return (messages, None);
    }
    let mut seen_digests = HashSet::new();
    let selected_manifests = selected_manifests
        .into_iter()
        .filter(|manifest| seen_digests.insert(manifest.sha256.to_ascii_lowercase()))
        .collect::<Vec<_>>();
    let resolved = selected_manifests
        .iter()
        .filter_map(|manifest| {
            validated_task_artifact_path(workspace_root, task_id, manifest)
                .map(|path| (*manifest, path))
        })
        .collect::<Vec<_>>();

    // Named artifact handles that cannot be rematerialized must not reach adapters.
    // Missing files keep legacy local-path tokens only when no structured copy is ready.
    if resolved.is_empty() {
        return (
            if explicit_references
                .iter()
                .any(|reference| task_artifact_reference(reference))
            {
                messages_without_unresolved_task_artifact_lines(messages)
            } else {
                messages
            },
            None,
        );
    }
    let artifacts = resolved
        .iter()
        .map(|(manifest, path)| resolved_delivery_artifact(manifest, path))
        .collect::<Vec<_>>();
    let messages = rewrite_artifact_handles_for_visible_text(task_id, &resolved, messages);

    let mut merged = messages_without_delivery_lines(messages);
    let token_block = artifacts
        .iter()
        .map(ResolvedTaskDeliveryArtifact::legacy_line)
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(last) = merged.last_mut() {
        if !last.trim().is_empty() {
            last.push('\n');
        }
        last.push_str(&token_block);
    } else {
        merged.push(token_block);
    }
    (merged, Some(artifacts))
}

const VISIBLE_ARTIFACT_TOKEN_PREFIXES: &[&str] = &[
    "FILE_FILE:",
    "IMAGE_FILE:",
    "VIDEO_FILE:",
    "VOICE_FILE:",
    "MUSIC_FILE:",
    "AUDIO_FILE:",
    "FILE:",
];

/// True when channel copy still names `artifact:task/...` handles and the
/// succeeded result has not yet stored a materialized artifact manifest.
pub fn messages_awaiting_task_artifact_materialization(
    result_json: Option<&Value>,
    messages: &[String],
) -> bool {
    if !messages
        .iter()
        .any(|message| message_contains_task_artifact_handle(message))
    {
        return false;
    }
    result_json
        .and_then(|result| result.get("artifacts"))
        .and_then(Value::as_array)
        .is_none_or(|items| items.is_empty())
}

fn message_contains_task_artifact_handle(message: &str) -> bool {
    VISIBLE_ARTIFACT_TOKEN_PREFIXES
        .iter()
        .any(|prefix| message.contains(&format!("{prefix}artifact:task/")))
}

fn inline_task_artifact_handles(message: &str) -> Vec<String> {
    let mut handles = Vec::new();
    for prefix in VISIBLE_ARTIFACT_TOKEN_PREFIXES {
        let needle = format!("{prefix}artifact:task/");
        let mut search = message;
        while let Some(start) = search.find(&needle) {
            let rest = &search[start + prefix.len()..];
            let handle_end = rest
                .find(|ch: char| {
                    ch.is_whitespace() || matches!(ch, '，' | ',' | ';' | '。' | ')' | '）')
                })
                .unwrap_or(rest.len());
            let handle = rest[..handle_end].trim().to_string();
            if task_artifact_reference(&handle) {
                handles.push(handle);
            }
            search = &search[start + needle.len()..];
        }
    }
    handles
}

fn rewrite_artifact_handles_for_visible_text(
    task_id: &str,
    resolved: &[(&TaskDeliveryArtifactManifest, PathBuf)],
    messages: Vec<String>,
) -> Vec<String> {
    let mut replacements = Vec::new();
    for (manifest, _) in resolved {
        let filename = safe_filename(&manifest.filename);
        if let Some(handle) = canonical_task_artifact_ref(task_id, &manifest.id) {
            replacements.push((handle, filename.clone()));
        }
        let artifact_ref = manifest.artifact_ref.trim();
        if !artifact_ref.is_empty()
            && replacements
                .iter()
                .all(|(existing, _)| existing != artifact_ref)
        {
            replacements.push((artifact_ref.to_string(), filename));
        }
    }
    replacements.sort_by(|left, right| right.0.len().cmp(&left.0.len()));
    messages
        .into_iter()
        .map(|message| {
            message
                .lines()
                .map(|line| {
                    if parse_legacy_delivery_line_ref(line.trim()).is_some() {
                        return line.to_string();
                    }
                    let mut rewritten = line.to_string();
                    for (handle, filename) in &replacements {
                        for prefix in VISIBLE_ARTIFACT_TOKEN_PREFIXES {
                            rewritten = rewritten.replace(&format!("{prefix}{handle}"), filename);
                        }
                        rewritten = rewritten.replace(handle, filename);
                    }
                    rewritten
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

fn internal_runtime_artifact(manifest: &TaskDeliveryArtifactManifest) -> bool {
    manifest.id.starts_with("skill-output:")
}

fn messages_without_internal_runtime_delivery_lines(
    messages: Vec<String>,
    workspace_root: &Path,
) -> Vec<String> {
    messages
        .into_iter()
        .map(|message| {
            message
                .lines()
                .filter(|line| {
                    let Some(token) = parse_legacy_delivery_line_ref(line.trim()) else {
                        return true;
                    };
                    token.location != LegacyDeliveryLocation::LocalFile
                        || !internal_runtime_delivery_reference(workspace_root, token.reference)
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|message| !message.trim().is_empty())
        .collect()
}

fn messages_without_internal_manifest_delivery_lines(
    messages: Vec<String>,
    manifests: &[TaskDeliveryArtifactManifest],
) -> Vec<String> {
    messages
        .into_iter()
        .map(|message| {
            message
                .lines()
                .filter(|line| {
                    let Some(token) = parse_legacy_delivery_line_ref(line.trim()) else {
                        return true;
                    };
                    token.location != LegacyDeliveryLocation::LocalFile
                        || !manifests.iter().any(|manifest| {
                            internal_runtime_artifact(manifest)
                                && manifest_matches_reference("", manifest, token.reference)
                        })
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|message| !message.trim().is_empty())
        .collect()
}

fn internal_runtime_delivery_reference(workspace_root: &Path, reference: &str) -> bool {
    let reference = reference.trim();
    if reference.starts_with("skill-output:") {
        return true;
    }
    let path = Path::new(reference);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_root.join(path)
    };
    let canonical = candidate.canonicalize().unwrap_or(candidate);
    crate::workspace_state::known_workspace_state_roots(workspace_root)
        .into_iter()
        .map(|root| root.join("artifacts").join("skill-output"))
        .any(|internal_root| {
            let internal_root = internal_root.canonicalize().unwrap_or(internal_root);
            canonical.starts_with(internal_root)
        })
}

fn manifest_matches_reference(
    task_id: &str,
    manifest: &TaskDeliveryArtifactManifest,
    reference: &str,
) -> bool {
    let reference = reference.trim();
    reference == manifest.artifact_ref
        || reference == manifest.id
        || (!task_id.is_empty()
            && canonical_task_artifact_ref(task_id, &manifest.id).as_deref() == Some(reference))
        || Path::new(reference)
            .file_name()
            .and_then(|name| name.to_str())
            == Some(manifest.filename.as_str())
}

fn messages_without_delivery_lines(messages: Vec<String>) -> Vec<String> {
    messages
        .into_iter()
        .map(|message| strip_wechat_delivery_lines(&message).trim().to_string())
        .filter(|message| !message.is_empty())
        .collect()
}

fn task_artifact_reference(reference: &str) -> bool {
    reference.trim().starts_with("artifact:task/")
}

/// Canonical task-artifact references are runtime handles, not filesystem
/// paths. An unresolved handle must never reach a channel adapter, where it
/// would otherwise be interpreted as a relative local path and fail after the
/// preceding text part had already been accepted by the provider.
fn messages_without_unresolved_task_artifact_lines(messages: Vec<String>) -> Vec<String> {
    messages
        .into_iter()
        .map(|message| {
            let kept = message
                .lines()
                .filter(|line| {
                    parse_legacy_delivery_line_ref(line.trim())
                        .is_none_or(|token| !task_artifact_reference(token.reference))
                })
                .collect::<Vec<_>>()
                .join("\n");
            scrub_inline_task_artifact_handles(&kept).trim().to_string()
        })
        .filter(|message| !message.is_empty())
        .collect()
}

fn task_delivery_preference(result_json: Option<&Value>) -> DeliveryPreference {
    let Some(result_json) = result_json else {
        return DeliveryPreference::Default;
    };
    let mut flags = Vec::new();
    for pointer in [
        "/extra/delivery/deliver_to_user",
        "/final_result_json/extra/delivery/deliver_to_user",
    ] {
        if let Some(flag) = result_json.pointer(pointer).and_then(Value::as_bool) {
            flags.push(flag);
        }
    }
    for pointer in [
        "/task_journal/trace/capability_results",
        "/final_result_json/task_journal/trace/capability_results",
    ] {
        let Some(results) = result_json.pointer(pointer).and_then(Value::as_array) else {
            continue;
        };
        flags.extend(results.iter().filter_map(|result| {
            result
                .pointer("/data/extra/delivery/deliver_to_user")
                .and_then(Value::as_bool)
        }));
    }
    if let Some(final_result) = trusted_async_job_terminal_final_result(result_json) {
        if let Some(flag) = final_result
            .pointer("/extra/delivery/deliver_to_user")
            .and_then(Value::as_bool)
        {
            flags.push(flag);
        }
    }
    if flags.iter().any(|enabled| *enabled) {
        DeliveryPreference::Enabled
    } else if flags.is_empty() {
        DeliveryPreference::Default
    } else {
        DeliveryPreference::Disabled
    }
}

/// Return the structured result of a trusted, successfully completed async job.
///
/// Async execution stores its terminal payload below the task checkpoint instead of
/// duplicating it into the pre-resume capability result. Artifact materialization and
/// channel delivery share this decoder so they cannot drift onto different paths.
pub fn trusted_async_job_terminal_final_result(result: &Value) -> Option<&Value> {
    ASYNC_JOB_TERMINAL_OBSERVATION_POINTERS
        .iter()
        .filter_map(|pointer| result.pointer(pointer))
        .find_map(|observation| {
            let trusted = observation.get("schema_version").and_then(Value::as_u64) == Some(1)
                && observation.get("source").and_then(Value::as_str)
                    == Some(ASYNC_JOB_COMPLETION_SOURCE)
                && observation.get("status").and_then(Value::as_str) == Some("succeeded");
            trusted
                .then(|| observation.get("final_result_json"))
                .flatten()
                .filter(|value| value.is_object())
        })
}

fn task_artifact_manifests(
    task_id: &str,
    result_json: Option<&Value>,
) -> Vec<TaskDeliveryArtifactManifest> {
    if task_identifier(task_id).is_none() {
        return Vec::new();
    }
    result_json
        .and_then(|result| result.get("artifacts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| {
            serde_json::from_value::<TaskDeliveryArtifactManifest>(value.clone()).ok()
        })
        .filter(|manifest| valid_manifest(task_id, manifest))
        .take(MAX_TASK_ARTIFACTS)
        .collect()
}

fn valid_manifest(task_id: &str, manifest: &TaskDeliveryArtifactManifest) -> bool {
    let expected_ref = canonical_task_artifact_ref(task_id, &manifest.id);
    matches!(
        manifest.schema_version,
        TASK_ARTIFACT_SCHEMA_VERSION | LEGACY_TASK_ARTIFACT_SCHEMA_VERSION
    ) && (expected_ref.as_deref() == Some(manifest.artifact_ref.as_str())
        || (manifest.schema_version == LEGACY_TASK_ARTIFACT_SCHEMA_VERSION
            && manifest.artifact_ref.is_empty()))
        && machine_component(&manifest.id).is_some()
        && !manifest.filename.trim().is_empty()
        && safe_filename(&manifest.filename) == manifest.filename
        && manifest.sha256.len() == 64
        && manifest.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        && manifest.download_url == format!("/v1/tasks/{task_id}/artifacts/{}/content", manifest.id)
}

/// Canonical, channel-neutral address for an immutable task artifact.
pub fn canonical_task_artifact_ref(task_id: &str, artifact_id: &str) -> Option<String> {
    let task_id = task_identifier(task_id)?;
    let artifact_id = machine_component(artifact_id)?;
    Some(format!("artifact:task/{task_id}/{artifact_id}"))
}

/// Returns true only for an existing regular file inside the runtime-managed
/// immutable task delivery tree. Channel adapters use this to decide whether
/// a failed native upload can safely point users to the Web task-detail copy.
pub fn is_managed_task_delivery_artifact_path(workspace_root: &Path, path: &Path) -> bool {
    let Ok(canonical_path) = path.canonicalize() else {
        return false;
    };
    if !canonical_path.is_file() {
        return false;
    }
    crate::workspace_state::known_workspace_state_roots(workspace_root)
        .into_iter()
        .filter_map(|state_root| {
            state_root
                .join("artifacts")
                .join("delivery")
                .canonicalize()
                .ok()
        })
        .any(|delivery_root| canonical_path.starts_with(delivery_root))
}

fn validated_task_artifact_path(
    workspace_root: &Path,
    task_id: &str,
    manifest: &TaskDeliveryArtifactManifest,
) -> Option<PathBuf> {
    let workspace = workspace_root.canonicalize().ok()?;
    let task_component = task_path_component(task_id)?;
    let artifact_component = machine_component(&manifest.id)?;
    crate::workspace_state::known_workspace_state_roots(&workspace)
        .into_iter()
        .find_map(|state_root| {
            let task_root = state_root
                .join("artifacts")
                .join("delivery")
                .join(&task_component);
            let candidate = task_root
                .join(&artifact_component)
                .join(safe_filename(&manifest.filename));
            let canonical_task_root = task_root.canonicalize().ok()?;
            let canonical = candidate.canonicalize().ok()?;
            let metadata = canonical.metadata().ok()?;
            let delivery_root = task_root.parent()?.canonicalize().ok()?;
            (canonical_task_root == delivery_root.join(&task_component)
                && canonical
                    == canonical_task_root
                        .join(&artifact_component)
                        .join(safe_filename(&manifest.filename))
                && metadata.is_file()
                && metadata.len() == manifest.size_bytes)
                .then_some(canonical)
        })
}

fn resolved_delivery_artifact(
    manifest: &TaskDeliveryArtifactManifest,
    path: &Path,
) -> ResolvedTaskDeliveryArtifact {
    let kind = manifest.kind.trim().to_ascii_lowercase();
    let mime = manifest.mime_type.trim().to_ascii_lowercase();
    let (prefix, outbound_kind) = if kind == "image" || mime.starts_with("image/") {
        ("IMAGE_FILE:", WechatOutboundKind::Image)
    } else if kind == "video" || mime.starts_with("video/") {
        ("VIDEO_FILE:", WechatOutboundKind::Video)
    } else if kind == "audio" || mime.starts_with("audio/") || kind == "voice" || kind == "music" {
        ("AUDIO_FILE:", WechatOutboundKind::Audio)
    } else {
        ("FILE:", classify_path_kind(path))
    };
    ResolvedTaskDeliveryArtifact {
        legacy_line: format!("{prefix}{}", path.display()),
        media: WechatOutboundMedia {
            kind: outbound_kind,
            source: WechatOutboundSource::LocalPath(path.to_path_buf()),
        },
        sha256: manifest.sha256.to_ascii_lowercase(),
    }
}

fn task_identifier(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= 1024
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b)))
    .then(|| value.into())
}
/// Preserve historical short paths; long nested host IDs use the runtime's stable digest mapping.
pub fn task_path_component(task_id: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let id = task_identifier(task_id)?;
    if id.len() <= 128 {
        return Some(id);
    }
    let digest = Sha256::digest(format!("task\0{id}").as_bytes());
    Some(format!("artifact-{}", &format!("{digest:x}")[..24]))
}

fn machine_component(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':')))
    .then(|| value.to_string())
}

fn safe_filename(value: &str) -> String {
    let mut name = value
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .take(180)
        .collect::<String>();
    name = name.trim_matches(['.', ' ']).to_string();
    if name.is_empty() || name == "." || name == ".." {
        "artifact.bin".to_string()
    } else {
        name
    }
}

#[cfg(test)]
#[path = "task_delivery_artifacts_tests.rs"]
mod tests;
