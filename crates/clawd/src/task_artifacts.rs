use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use claw_core::task_delivery_artifacts::trusted_async_job_terminal_final_result;

#[path = "task_artifacts/aipp_removal.rs"]
pub(crate) mod aipp_removal;

#[path = "task_artifacts/revisions.rs"]
mod revisions;

pub(crate) const TASK_ARTIFACT_SCHEMA_VERSION: u32 = 2;
const LEGACY_TASK_ARTIFACT_SCHEMA_VERSION: u32 = 1;
const MAX_TASK_ARTIFACTS: usize = 128;
const DEFAULT_MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TaskArtifactManifest {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) artifact_ref: String,
    pub(crate) filename: String,
    pub(crate) kind: String,
    pub(crate) mime_type: String,
    pub(crate) size_bytes: u64,
    pub(crate) sha256: String,
    pub(crate) download_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preview_url: Option<String>,
}

#[derive(Debug, Clone)]
struct ArtifactSource {
    id: Option<String>,
    path: String,
    filename: Option<String>,
    mime_type: Option<String>,
    size_bytes: Option<u64>,
    sha256: Option<String>,
}

#[cfg(test)]
pub(crate) fn materialize_task_result_artifacts(
    workspace_root: &Path,
    task_id: &str,
    raw_result: &str,
) -> anyhow::Result<String> {
    materialize_scoped_task_artifacts(workspace_root, workspace_root, task_id, raw_result)
}

/// Inputs are authorized in the account's workspace. Final delivery files go to
/// the host-managed store, where download, preview and retention can share them.
pub(crate) fn materialize_scoped_task_artifacts(
    workspace_root: &Path,
    delivery_root: &Path,
    task_id: &str,
    raw_result: &str,
) -> anyhow::Result<String> {
    let mut result = match serde_json::from_str::<Value>(raw_result) {
        Ok(value) => value,
        Err(_) => return Ok(raw_result.to_string()),
    };
    let workspace = workspace_root.canonicalize().map_err(|error| {
        anyhow::anyhow!(
            "artifact_workspace_canonicalize_failed:path={} error={error}",
            workspace_root.display()
        )
    })?;
    // Resolve the trusted delivery root before checking paths beneath it.
    // A host path alias (for example /var on macOS) is not a delivery-entry symlink.
    let delivery = if delivery_root == workspace_root {
        workspace.clone()
    } else {
        delivery_root.canonicalize().map_err(|error| {
            anyhow::anyhow!(
                "artifact_delivery_canonicalize_failed:path={} error={error}",
                delivery_root.display()
            )
        })?
    };
    let delivery_root = delivery.as_path();
    let mut sources = collect_artifact_sources(&result);
    collect_published_transcript_sources(&workspace, task_id, &mut sources);
    collect_published_image_text_sources(&workspace, task_id, &mut sources);
    collect_preserved_task_delivery_sources(&workspace, delivery_root, task_id, &mut sources);
    revisions::select_current_revisions(&workspace, task_id, &result, &mut sources);
    if sources.is_empty() {
        return Ok(raw_result.to_string());
    }
    let mut manifests = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut seen_digests = HashSet::new();
    let mut candidate_count = 0;
    for mut source in sources {
        if source
            .id
            .as_deref()
            .is_some_and(|id| id.starts_with("skill-output:"))
        {
            continue;
        }
        let Some((read_root, source_path)) =
            resolve_task_source(&workspace, delivery_root, task_id, &source)
        else {
            continue;
        };
        let source_key = source_path.to_string_lossy().to_string();
        if !seen_paths.insert(source_key) {
            continue;
        }
        match source_path.metadata() {
            Ok(metadata) if metadata.is_file() && metadata.len() <= max_artifact_bytes() => (),
            _ => continue,
        };
        candidate_count += 1;
        if manifests.len() >= MAX_TASK_ARTIFACTS {
            continue;
        }
        let filename = safe_filename(
            source
                .filename
                .as_deref()
                .or_else(|| source_path.file_name().and_then(|value| value.to_str()))
                .unwrap_or("artifact.bin"),
        );
        // Only trust digests already verified in this publication, never
        // reuse the source inode or a snapshot from another task.
        if source.sha256.as_ref().is_some_and(|digest| seen_digests.contains(digest)) {
            continue;
        }
        let mut artifact_id = if let Some(id) = source.id.as_deref().and_then(machine_id) {
            id
        } else {
            let input = crate::secure_workspace_fs::open_workspace_file(read_root, &source_path)?;
            let (hash, size) = copy_and_hash(input, &mut io::sink())?;
            if !artifact_digest_matches(&source, &hash, size) {
                continue;
            }
            if seen_digests.contains(&hash) {
                continue;
            }
            let id = format!("a_{}", &hash[..32]);
            source.sha256 = Some(hash);
            source.size_bytes = Some(size);
            id
        };
        if !seen_ids.insert(artifact_id.clone()) {
            artifact_id = derived_artifact_id(task_id, &source.path);
            if !seen_ids.insert(artifact_id.clone()) {
                continue;
            }
        }
        let mime_type = normalized_mime_type(source.mime_type.as_deref(), &filename);
        let destination = delivery_artifact_path(delivery_root, task_id, &artifact_id, &filename);
        let Some((sha256, size_bytes)) = publish_artifact_file(
            read_root,
            delivery_root,
            &source_path,
            &destination,
            &source,
        )?
        else {
            seen_ids.remove(&artifact_id);
            continue;
        };
        if !seen_digests.insert(sha256.clone()) {
            if source_path != destination {
                crate::secure_workspace_fs::remove_workspace_file(delivery_root, &destination)?;
            }
            seen_ids.remove(&artifact_id);
            continue;
        }
        let base_url = format!("/v1/tasks/{task_id}/artifacts/{artifact_id}/content");
        manifests.push(TaskArtifactManifest {
            schema_version: TASK_ARTIFACT_SCHEMA_VERSION,
            artifact_ref: claw_core::task_delivery_artifacts::canonical_task_artifact_ref(
                task_id,
                &artifact_id,
            )
            .ok_or_else(|| anyhow::anyhow!("artifact_ref_invalid"))?,
            id: artifact_id,
            filename,
            kind: artifact_kind(&mime_type).to_string(),
            mime_type: mime_type.clone(),
            size_bytes,
            sha256,
            download_url: base_url.clone(),
            preview_url: inline_preview_allowed(&mime_type)
                .then(|| format!("{base_url}?disposition=inline")),
        });
    }
    if manifests.is_empty() {
        return Ok(raw_result.to_string());
    }
    let Some(object) = result.as_object_mut() else {
        return Ok(raw_result.to_string());
    };
    let delivered_count = manifests.len();
    object.insert("artifacts".to_string(), serde_json::to_value(manifests)?);
    object.insert(
        "artifact_delivery".to_string(),
        serde_json::json!({
            "schema_version": 1,
            "candidate_count": candidate_count,
            "delivered_count": delivered_count,
            "truncated": candidate_count > delivered_count && delivered_count >= MAX_TASK_ARTIFACTS,
            "max_items": MAX_TASK_ARTIFACTS,
        }),
    );
    Ok(serde_json::to_string(&result)?)
}

fn collect_preserved_task_delivery_sources(
    workspace_root: &Path,
    delivery_root: &Path,
    task_id: &str,
    out: &mut Vec<ArtifactSource>,
) {
    let task_root = claw_core::workspace_state::workspace_artifacts_root(delivery_root)
        .join("delivery")
        .join(machine_path_component(task_id, "task"));
    let Ok(canonical_task_root) = task_root.canonicalize() else {
        return;
    };
    if canonical_task_root != task_root {
        return;
    }

    let mut known_digests = HashSet::new();
    for source in out.iter() {
        let Some((read_root, path)) =
            resolve_task_source(workspace_root, delivery_root, task_id, source)
        else {
            continue;
        };
        if let Ok((digest, _)) = crate::secure_workspace_fs::open_workspace_file(read_root, &path)
            .and_then(|input| copy_and_hash(input, &mut io::sink()))
        {
            known_digests.insert(digest);
        }
    }

    let mut preserved = Vec::new();
    let Ok(artifact_dirs) = fs::read_dir(&canonical_task_root) else {
        return;
    };
    for artifact_dir in artifact_dirs.flatten() {
        let Ok(file_type) = artifact_dir.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Ok(files) = fs::read_dir(artifact_dir.path()) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(file_type) = file.file_type() else {
                continue;
            };
            if file_type.is_file() && !file_type.is_symlink() {
                preserved.push(file.path());
            }
        }
    }
    preserved.sort();

    for path in preserved.into_iter().take(MAX_TASK_ARTIFACTS) {
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&canonical_task_root) {
            continue;
        }
        let Ok(metadata) = canonical.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > max_artifact_bytes() {
            continue;
        }
        let Ok(sha256) = sha256_file(&canonical) else {
            continue;
        };
        if !known_digests.insert(sha256.clone()) {
            continue;
        }
        let filename = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string);
        let id = canonical
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .and_then(machine_id);
        out.push(ArtifactSource {
            id,
            path: canonical.to_string_lossy().to_string(),
            filename,
            mime_type: None,
            size_bytes: Some(metadata.len()),
            sha256: Some(sha256),
        });
    }
}

pub(crate) fn preserve_stored_async_artifacts(
    state: &crate::AppState,
    task_id: &str,
    payload: &Value,
) -> anyhow::Result<bool> {
    if payload
        .get("executor_result_status")
        .and_then(Value::as_str)
        != Some("async_poll_completed")
    {
        return Ok(false);
    }
    let owned = state.stored_task_files_root(task_id)?;
    preserve_async_completion_artifacts(&owned, &state.skill_rt.workspace_root, task_id, payload)
}

pub(crate) fn preserve_async_completion_artifacts(
    workspace_root: &Path,
    delivery_root: &Path,
    task_id: &str,
    execution_result_payload: &Value,
) -> anyhow::Result<bool> {
    if execution_result_payload
        .get("executor_result_status")
        .and_then(Value::as_str)
        != Some("async_poll_completed")
    {
        return Ok(false);
    }
    let Some(final_result_json) = execution_result_payload
        .get("final_result_json")
        .filter(|value| value.is_object())
    else {
        return Ok(false);
    };
    let mut candidates = vec![final_result_json.clone()];
    if let Some(nested_result) = final_result_json
        .get("output")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Value>(raw.trim()).ok())
        .filter(Value::is_object)
    {
        candidates.push(nested_result);
    }
    let mut preserved = false;
    for candidate in candidates {
        let raw_result = candidate.to_string();
        let materialized =
            materialize_scoped_task_artifacts(workspace_root, delivery_root, task_id, &raw_result)?;
        preserved |= materialized != raw_result;
    }
    Ok(preserved)
}

pub(crate) fn manifests_from_result(result: Option<&Value>) -> Vec<TaskArtifactManifest> {
    result
        .and_then(|value| value.get("artifacts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| decode_task_artifact_manifest(value.clone()))
        .take(MAX_TASK_ARTIFACTS)
        .collect()
}

pub(crate) fn delivery_artifact_path(
    workspace_root: &Path,
    task_id: &str,
    artifact_id: &str,
    filename: &str,
) -> PathBuf {
    claw_core::workspace_state::workspace_artifacts_root(workspace_root)
        .join("delivery")
        .join(machine_path_component(task_id, "task"))
        .join(machine_path_component(artifact_id, "artifact"))
        .join(safe_filename(filename))
}

/// Resolve a canonical reference only from this task's observed delivery artifacts.
/// The resolved path still goes through the ordinary artifact-range sandbox checks.
pub(crate) fn bind_current_task_artifact_read(
    rewrite: &mut crate::virtual_tools::VirtualToolRewrite,
    task_id: &str,
    results: &[claw_core::capability_result::CapabilityResultEnvelope],
) {
    use claw_core::capability_result::{ArtifactVisibility, CapabilityResultStatus};
    let Some(args) = rewrite.artifact_read_args() else {
        return;
    };
    let Some(reference) = args.get("path").and_then(Value::as_str)
        .filter(|path| path.starts_with("artifact:task/"))
    else {
        return;
    };
    let path = results.iter()
        .filter(|result| result.status == CapabilityResultStatus::Ok)
        .flat_map(|result| &result.artifacts)
        .filter(|artifact| {
            artifact.visibility == Some(ArtifactVisibility::UserDelivery)
                && artifact.owner_task_id.as_deref() == Some(task_id)
                && artifact.artifact_ref.as_deref() == Some(reference)
                && artifact.id.as_deref().and_then(|id| {
                    claw_core::task_delivery_artifacts::canonical_task_artifact_ref(task_id, id)
                }).as_deref() == Some(reference)
        })
        .find_map(|artifact| artifact.path.as_deref().filter(|path| !path.trim().is_empty()));
    if let Some(path) = path {
        args["path"] = Value::String(path.to_owned());
    }
}

pub(crate) fn validated_delivery_artifact_path(
    workspace_root: &Path,
    task_id: &str,
    manifest: &TaskArtifactManifest,
) -> Option<PathBuf> {
    let workspace = workspace_root.canonicalize().ok()?;
    claw_core::workspace_state::known_workspace_state_roots(&workspace)
        .into_iter()
        .find_map(|state_root| {
            let task_root = state_root
                .join("artifacts")
                .join("delivery")
                .join(machine_path_component(task_id, "task"));
            let candidate = task_root
                .join(machine_path_component(&manifest.id, "artifact"))
                .join(safe_filename(&manifest.filename));
            let canonical = candidate.canonicalize().ok()?;
            let canonical_task_root = task_root.canonicalize().ok()?;
            (canonical_task_root == task_root && canonical == candidate && canonical.is_file())
                .then_some(canonical)
        })
}

pub(crate) const MAX_HISTORY_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;
const TRANSCRIPT_NAMESPACES: [&str; 2] = ["transcript-review", "transcript-fallback"];

fn transcript_namespace(task_id: &str, manifest: &TaskArtifactManifest) -> Option<&'static str> {
    let (namespace, short_digest) = manifest.id.split_once(':')?;
    let namespace = TRANSCRIPT_NAMESPACES
        .into_iter()
        .find(|value| *value == namespace)?;
    (manifest_task_id(manifest) == Some(task_id)
        && manifest.sha256.get(..24) == Some(short_digest)
        && manifest.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        && manifest
            .mime_type
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("text/plain")
        && (1..=MAX_HISTORY_TRANSCRIPT_BYTES as u64).contains(&manifest.size_bytes))
    .then_some(namespace)
}

pub(crate) fn transcript_delivery_manifest(
    task_id: &str,
    result: &Value,
) -> Option<TaskArtifactManifest> {
    manifests_from_result(Some(result))
        .into_iter()
        .filter_map(|manifest| Some((transcript_namespace(task_id, &manifest)?, manifest)))
        .min_by_key(|(namespace, _)| *namespace != TRANSCRIPT_NAMESPACES[0])
        .map(|(_, manifest)| manifest)
}

/// Read a single authenticated task artifact. Earlier deliveries can still have
/// the original published file after the delivery copy is retired. Both copies
/// must match the task's receipt before any bytes leave the host.
pub(crate) fn read_history_transcript(
    workspace: &Path,
    owner_workspace: Option<&Path>,
    task_id: &str,
    manifest: &TaskArtifactManifest,
) -> Option<String> {
    let namespace = transcript_namespace(task_id, manifest)?;
    let verify = |root: &Path, path: &Path| {
        let mut bytes = Vec::new();
        crate::secure_workspace_fs::open_workspace_file(root, path)
            .ok()?
            .take(manifest.size_bytes + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 != manifest.size_bytes
            || format!("{:x}", Sha256::digest(&bytes)) != manifest.sha256
        {
            return None;
        }
        let text = String::from_utf8(bytes).ok()?;
        (!text.trim().is_empty()).then_some(text)
    };
    if let Some(path) = validated_delivery_artifact_path(workspace, task_id, manifest) {
        let root = workspace.canonicalize().ok()?;
        if let Some(text) = verify(&root, &path) {
            return Some(text);
        }
    }
    let task_component = claw_core::task_delivery_artifacts::task_path_component(task_id)?;
    owner_workspace
        .into_iter()
        .chain(std::iter::once(workspace))
        .find_map(|root| {
            let root = root.canonicalize().ok()?;
            let path = claw_core::workspace_state::workspace_artifacts_root(&root)
                .join(namespace)
                .join(&task_component)
                .join(safe_filename(&manifest.filename));
            verify(&root, &path)
        })
}

pub(crate) fn cleanup_orphaned_delivery_artifacts(
    workspace_root: &Path,
    db: &Connection,
) -> anyhow::Result<usize> {
    let live_components = db
        .prepare("SELECT task_id FROM tasks")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|id| machine_path_component(&id, "task"))
        .collect::<std::collections::HashSet<_>>();
    let mut removed = 0;
    for state_root in claw_core::workspace_state::known_workspace_state_roots(workspace_root) {
        let root = state_root.join("artifacts").join("delivery");
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(task_id) = entry.file_name().to_str().and_then(machine_id) else {
                continue;
            };
            let exists = live_components.contains(&task_id);
            if !exists {
                fs::remove_dir_all(path)?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

pub(crate) fn inline_preview_allowed(mime_type: &str) -> bool {
    matches!(
        mime_type.split(';').next().unwrap_or_default().trim(),
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "audio/mpeg"
            | "audio/wav"
            | "audio/ogg"
            | "audio/webm"
            | "audio/mp4"
            | "video/mp4"
            | "video/webm"
            | "video/quicktime"
            | "application/pdf"
    )
}

const PUBLISHED_IMAGE_TEXT_FILENAME: &str = "image_text_ai.txt";

fn collect_published_image_text_sources(
    workspace_root: &Path,
    task_id: &str,
    out: &mut Vec<ArtifactSource>,
) {
    let task_root = claw_core::workspace_state::workspace_artifacts_root(workspace_root)
        .join("skill-invocations")
        .join(machine_path_component(task_id, "task"));
    let Ok(canonical_task_root) = task_root.canonicalize() else {
        return;
    };
    if !canonical_task_root.starts_with(workspace_root) {
        return;
    }
    let mut remaining = MAX_INVOCATION_DIGEST_SEARCH_FILES;
    let mut found = Vec::new();
    collect_named_invocation_files(
        &canonical_task_root,
        workspace_root,
        PUBLISHED_IMAGE_TEXT_FILENAME,
        &mut remaining,
        &mut found,
    );
    for path in found {
        let Ok(metadata) = path.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(sha256) = sha256_file(&path) else {
            continue;
        };
        if sha256.len() < 32 {
            continue;
        }
        out.push(ArtifactSource {
            id: Some(format!("a_{}", &sha256[..32])),
            path: path.to_string_lossy().to_string(),
            filename: Some(PUBLISHED_IMAGE_TEXT_FILENAME.to_string()),
            mime_type: Some("text/plain; charset=utf-8".to_string()),
            size_bytes: Some(metadata.len()),
            sha256: Some(sha256),
        });
    }
}

fn collect_named_invocation_files(
    dir: &Path,
    workspace_root: &Path,
    filename: &str,
    remaining: &mut usize,
    found: &mut Vec<PathBuf>,
) {
    if *remaining == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *remaining == 0 {
            return;
        }
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(workspace_root) {
                continue;
            }
            collect_named_invocation_files(&canonical, workspace_root, filename, remaining, found);
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        *remaining = remaining.saturating_sub(1);
        if path.file_name().and_then(|name| name.to_str()) == Some(filename) {
            found.push(path);
        }
    }
}

fn collect_published_transcript_sources(
    workspace_root: &Path,
    task_id: &str,
    out: &mut Vec<ArtifactSource>,
) {
    let task_key = machine_path_component(task_id, "task");
    for namespace in ["transcript-review", "transcript-fallback"] {
        let path = claw_core::workspace_state::workspace_artifacts_root(workspace_root)
            .join(namespace)
            .join(&task_key)
            .join("transcript.txt");
        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        let Ok(metadata) = canonical.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(sha256) = sha256_file(&canonical) else {
            continue;
        };
        if sha256.len() < 24 {
            continue;
        }
        out.push(ArtifactSource {
            id: Some(format!("{namespace}:{}", &sha256[..24])),
            path: canonical.to_string_lossy().to_string(),
            filename: Some("transcript.txt".to_string()),
            mime_type: Some("text/plain; charset=utf-8".to_string()),
            size_bytes: Some(metadata.len()),
            sha256: Some(sha256),
        });
    }
}

fn collect_artifact_sources(result: &Value) -> Vec<ArtifactSource> {
    let mut sources = Vec::new();
    collect_sources_from_object(result, &mut sources, true);
    for pointer in [
        "/task_journal/trace/capability_results",
        "/final_result_json/task_journal/trace/capability_results",
    ] {
        let Some(results) = result.pointer(pointer).and_then(Value::as_array) else {
            continue;
        };
        for capability_result in results {
            let status_ok = capability_result
                .get("status")
                .and_then(Value::as_str)
                .is_none_or(|status| status == "ok");
            if !status_ok {
                continue;
            }
            if capability_result
                .pointer("/data/extra/delivery/deliver_to_user")
                .and_then(Value::as_bool)
                == Some(false)
            {
                continue;
            }
            collect_sources_from_object(capability_result, &mut sources, true);
            if let Some(data) = capability_result.get("data") {
                collect_sources_from_object(data, &mut sources, true);
                if let Some(extra) = data.get("extra") {
                    collect_sources_from_object(extra, &mut sources, true);
                    collect_processing_audio_source(extra, &mut sources);
                }
                if let Some(output) = data.get("output") {
                    collect_sources_from_object(output, &mut sources, true);
                }
            }
        }
    }
    if let Some(final_result) = trusted_async_job_terminal_final_result(result) {
        if final_result
            .pointer("/extra/delivery/deliver_to_user")
            .and_then(Value::as_bool)
            != Some(false)
        {
            collect_sources_from_object(final_result, &mut sources, true);
        }
    }
    sources
}

fn collect_processing_audio_source(extra: &Value, out: &mut Vec<ArtifactSource>) {
    let Some(audio) = extra.pointer("/processing_inputs/video_audio") else {
        return;
    };
    if audio.get("status").and_then(Value::as_str) != Some("available") {
        return;
    }
    if extra
        .pointer("/delivery/deliver_to_user")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return;
    }
    if let Some(source) = artifact_source(audio, Some("audio/wav")) {
        out.push(source);
    }
}

fn collect_sources_from_object(value: &Value, out: &mut Vec<ArtifactSource>, allow_outputs: bool) {
    let Some(object) = value.as_object() else {
        return;
    };
    let dry_run = object.get("dry_run").and_then(Value::as_bool) == Some(true);
    let inherited_mime = object
        .get("mime_type")
        .or_else(|| object.get("media_type"))
        .and_then(Value::as_str);
    for key in ["artifacts", "artifact_refs", "output_artifact_refs"] {
        let Some(items) = object.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            if let Some(source) = artifact_source(item, inherited_mime) {
                out.push(source);
            }
        }
    }
    if dry_run || !allow_outputs {
        return;
    }
    if let Some(path) = object
        .get("output_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        out.push(ArtifactSource {
            id: None,
            path: path.to_string(),
            filename: None,
            mime_type: inherited_mime.map(str::to_string),
            size_bytes: None,
            sha256: None,
        });
    }
    if let Some(items) = object.get("outputs").and_then(Value::as_array) {
        for item in items {
            if let Some(source) = artifact_source(item, inherited_mime) {
                out.push(source);
            }
        }
    }
    if let Some(extra) = object.get("extra") {
        collect_sources_from_object(extra, out, true);
    }
}

fn artifact_source(value: &Value, inherited_mime: Option<&str>) -> Option<ArtifactSource> {
    let object = value.as_object()?;
    if object
        .get("visibility")
        .and_then(Value::as_str)
        .is_some_and(|visibility| matches!(visibility, "internal_processing" | "evidence"))
    {
        return None;
    }
    let path = object
        .get("path")
        .or_else(|| object.get("output_path"))
        .and_then(Value::as_str)?
        .trim();
    if path.is_empty() {
        return None;
    }
    Some(ArtifactSource {
        id: object
            .get("id")
            .or_else(|| object.get("artifact_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        path: path.to_string(),
        filename: object
            .get("filename")
            .or_else(|| object.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        mime_type: object
            .get("mime_type")
            .or_else(|| object.get("media_type"))
            .and_then(Value::as_str)
            .or(inherited_mime)
            .map(str::to_string),
        size_bytes: object.get("size_bytes").and_then(Value::as_u64),
        sha256: object
            .get("sha256")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

const TRACE_STORAGE_TRUNCATION_MARKER: &str = "...(truncated)";
const MAX_INVOCATION_DIGEST_SEARCH_FILES: usize = 256;

fn validated_source_path(workspace_root: &Path, raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(TRACE_STORAGE_TRUNCATION_MARKER) {
        return None;
    }
    let path = Path::new(raw);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_root.join(path)
    };
    let canonical = candidate.canonicalize().ok()?;
    (canonical.starts_with(workspace_root) && canonical.is_file()).then_some(canonical)
}

fn resolve_task_source<'a>(
    workspace: &'a Path,
    delivery: &'a Path,
    task_id: &str,
    source: &ArtifactSource,
) -> Option<(&'a Path, PathBuf)> {
    validated_source_path(workspace, &source.path)
        .map(|path| (workspace, path))
        .or_else(|| {
            validated_pre_materialized_source_path(delivery, task_id, source)
                .map(|path| (delivery, path))
        })
        .or_else(|| {
            find_invocation_file_by_digest(workspace, task_id, source).map(|path| (workspace, path))
        })
}

fn validated_pre_materialized_source_path(
    workspace_root: &Path,
    task_id: &str,
    source: &ArtifactSource,
) -> Option<PathBuf> {
    let filename = source.filename.as_deref().map(safe_filename)?;
    let expected_size = source.size_bytes?;
    let expected_sha256 = source.sha256.as_deref().map(str::trim).filter(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })?;
    if let Some(artifact_id) = source.id.as_deref().and_then(machine_id) {
        let candidate = delivery_artifact_path(workspace_root, task_id, &artifact_id, &filename);
        if let Some(canonical) =
            matching_delivery_file(workspace_root, &candidate, expected_size, expected_sha256)
        {
            return Some(canonical);
        }
    }
    find_delivery_file_by_digest(workspace_root, task_id, expected_size, expected_sha256)
}

fn find_invocation_file_by_digest(
    workspace_root: &Path,
    task_id: &str,
    source: &ArtifactSource,
) -> Option<PathBuf> {
    matching_invocation_file_paths(workspace_root, task_id, source, 1)
        .into_iter()
        .next()
}

fn matching_invocation_file_paths(
    workspace_root: &Path,
    task_id: &str,
    source: &ArtifactSource,
    limit: usize,
) -> Vec<PathBuf> {
    let filename = source
        .filename
        .as_deref()
        .map(safe_filename)
        .unwrap_or_default();
    let Some(expected_size) = source.size_bytes else {
        return Vec::new();
    };
    let Some(expected_sha256) = source.sha256.as_deref().map(str::trim).filter(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) else {
        return Vec::new();
    };
    let task_root = claw_core::workspace_state::workspace_artifacts_root(workspace_root)
        .join("skill-invocations")
        .join(machine_path_component(task_id, "task"));
    let Ok(canonical_task_root) = task_root.canonicalize() else {
        return Vec::new();
    };
    if !canonical_task_root.starts_with(workspace_root) {
        return Vec::new();
    }
    let mut remaining = MAX_INVOCATION_DIGEST_SEARCH_FILES;
    let mut named_matches = Vec::new();
    let mut size_matches = Vec::new();
    collect_invocation_digest_candidates(
        &canonical_task_root,
        workspace_root,
        &filename,
        expected_size,
        &mut remaining,
        &mut named_matches,
        &mut size_matches,
    );
    named_matches
        .into_iter()
        .chain(size_matches)
        .filter_map(|candidate| {
            matching_delivery_file(workspace_root, &candidate, expected_size, expected_sha256)
                .filter(|canonical| canonical.starts_with(&canonical_task_root))
        })
        .take(limit)
        .collect()
}

fn collect_invocation_digest_candidates(
    dir: &Path,
    workspace_root: &Path,
    filename: &str,
    expected_size: u64,
    remaining: &mut usize,
    named_matches: &mut Vec<PathBuf>,
    size_matches: &mut Vec<PathBuf>,
) {
    if *remaining == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *remaining == 0 {
            return;
        }
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(workspace_root) {
                continue;
            }
            collect_invocation_digest_candidates(
                &canonical,
                workspace_root,
                filename,
                expected_size,
                remaining,
                named_matches,
                size_matches,
            );
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        *remaining = remaining.saturating_sub(1);
        if metadata.len() != expected_size {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some(filename) {
            named_matches.push(path);
        } else {
            size_matches.push(path);
        }
    }
}

fn matching_delivery_file(
    workspace_root: &Path,
    candidate: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Option<PathBuf> {
    let canonical = candidate.canonicalize().ok()?;
    let metadata = canonical.metadata().ok()?;
    (canonical == candidate
        && canonical.starts_with(workspace_root)
        && metadata.is_file()
        && metadata.len() == expected_size
        && sha256_file(&canonical)
            .ok()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected_sha256)))
    .then_some(canonical)
}

fn find_delivery_file_by_digest(
    workspace_root: &Path,
    task_id: &str,
    expected_size: u64,
    expected_sha256: &str,
) -> Option<PathBuf> {
    let task_root = claw_core::workspace_state::workspace_artifacts_root(workspace_root)
        .join("delivery")
        .join(machine_path_component(task_id, "task"));
    let canonical_task_root = task_root.canonicalize().ok()?;
    if !canonical_task_root.starts_with(workspace_root) {
        return None;
    }
    for artifact_dir in fs::read_dir(&canonical_task_root).ok()?.flatten() {
        let artifact_dir = artifact_dir.path();
        if !artifact_dir.is_dir() {
            continue;
        }
        for file in fs::read_dir(&artifact_dir).ok()?.flatten() {
            let file = file.path();
            if let Some(canonical) =
                matching_delivery_file(workspace_root, &file, expected_size, expected_sha256)
            {
                if canonical.starts_with(&canonical_task_root) {
                    return Some(canonical);
                }
            }
        }
    }
    None
}

fn publish_artifact_file(
    workspace: &Path,
    delivery_root: &Path,
    source: &Path,
    destination: &Path,
    expected: &ArtifactSource,
) -> io::Result<Option<(String, u64)>> {
    let input = crate::secure_workspace_fs::open_workspace_file(workspace, source)?;
    if source == destination {
        let (hash, size) = copy_and_hash(input, &mut io::sink())?;
        return Ok(artifact_digest_matches(expected, &hash, size).then_some((hash, size)));
    }
    // Only reuse a same-task host snapshot bound to both the complete digest
    // and size. Tenant-owned invocation files still require isolated publication.
    if let (Some(expected_hash), Some(expected_size)) =
        (expected.sha256.as_deref(), expected.size_bytes)
    {
        if let Ok(published) = crate::secure_workspace_fs::open_workspace_file(delivery_root, destination)
        {
            if let Ok((hash, size)) = copy_and_hash(published, &mut io::sink()) {
                if hash == expected_hash && size == expected_size {
                    return Ok(Some((hash, size)));
                }
            }
        }
    }
    let mut mismatch = false;
    let result = crate::secure_workspace_fs::replace_workspace_stream(
        delivery_root,
        destination,
        |output| {
            let (hash, size) = copy_and_hash(input, output)?;
            if !artifact_digest_matches(expected, &hash, size) {
                mismatch = true;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "artifact_digest_mismatch",
                ));
            }
            Ok((hash, size))
        },
    );
    if mismatch {
        Ok(None)
    } else {
        result.map(Some)
    }
}

fn artifact_digest_matches(expected: &ArtifactSource, sha256: &str, size: u64) -> bool {
    expected
        .sha256
        .as_deref()
        .is_none_or(|digest| digest == sha256)
        && expected.size_bytes.is_none_or(|bytes| bytes == size)
}

fn copy_and_hash(mut input: File, output: &mut impl Write) -> io::Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let maximum = max_artifact_bytes();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if size + read as u64 > maximum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "artifact_size_limit_exceeded",
            ));
        }
        hash.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
        size += read as u64;
    }
    Ok((format!("{:x}", hash.finalize()), size))
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut input = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn decode_task_artifact_manifest(value: Value) -> Option<TaskArtifactManifest> {
    let mut manifest = serde_json::from_value::<TaskArtifactManifest>(value).ok()?;
    if manifest.schema_version == LEGACY_TASK_ARTIFACT_SCHEMA_VERSION
        && manifest.artifact_ref.is_empty()
    {
        manifest.artifact_ref = claw_core::task_delivery_artifacts::canonical_task_artifact_ref(
            manifest
                .download_url
                .strip_prefix("/v1/tasks/")?
                .split_once("/artifacts/")?
                .0,
            &manifest.id,
        )?;
    }
    valid_manifest(&manifest).then_some(manifest)
}

fn valid_manifest(manifest: &TaskArtifactManifest) -> bool {
    let expected_ref = manifest_task_id(manifest).and_then(|task_id| {
        claw_core::task_delivery_artifacts::canonical_task_artifact_ref(task_id, &manifest.id)
    });
    matches!(
        manifest.schema_version,
        TASK_ARTIFACT_SCHEMA_VERSION | LEGACY_TASK_ARTIFACT_SCHEMA_VERSION
    ) && expected_ref.as_deref() == Some(manifest.artifact_ref.as_str())
        && machine_id(&manifest.id).is_some()
        && !manifest.filename.trim().is_empty()
        && manifest.download_url.starts_with("/v1/tasks/")
        && manifest.download_url.ends_with("/content")
        && manifest.sha256.len() == 64
}

fn manifest_task_id(manifest: &TaskArtifactManifest) -> Option<&str> {
    let path = manifest.download_url.strip_prefix("/v1/tasks/")?;
    let (task_id, suffix) = path.split_once("/artifacts/")?;
    (suffix == format!("{}/content", manifest.id)
        && claw_core::task_delivery_artifacts::task_path_component(task_id).is_some())
    .then_some(task_id)
}

fn max_artifact_bytes() -> u64 {
    claw_core::product_identity::env_string("MAX_DELIVERY_ARTIFACT_BYTES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_MAX_ARTIFACT_BYTES)
        .max(1)
}

fn machine_id(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':')))
    .then(|| value.to_string())
}

fn machine_path_component(value: &str, fallback: &str) -> String {
    if fallback == "task" {
        return claw_core::task_delivery_artifacts::task_path_component(value)
            .unwrap_or_else(|| derived_artifact_id(fallback, value));
    }
    machine_id(value).unwrap_or_else(|| derived_artifact_id(fallback, value))
}

fn derived_artifact_id(task_id: &str, path: &str) -> String {
    let digest = Sha256::digest(format!("{task_id}\0{path}").as_bytes());
    format!("artifact-{}", &format!("{digest:x}")[..24])
}

pub(crate) fn safe_filename(value: &str) -> String {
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

fn normalized_mime_type(value: Option<&str>, filename: &str) -> String {
    let value = value.unwrap_or_default().trim().to_ascii_lowercase();
    if value.contains('/') && value.parse::<axum::http::HeaderValue>().is_ok() {
        return value;
    }
    mime_from_extension(filename).to_string()
}

fn mime_from_extension(filename: &str) -> &'static str {
    let extension = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "m4a" => "audio/mp4",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "csv" => "text/csv; charset=utf-8",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        _ => "application/octet-stream",
    }
}

fn artifact_kind(mime_type: &str) -> &'static str {
    let mime_type = mime_type.split(';').next().unwrap_or_default();
    if mime_type.starts_with("image/") {
        "image"
    } else if mime_type.starts_with("audio/") {
        "audio"
    } else if mime_type.starts_with("video/") {
        "video"
    } else if mime_type == "application/pdf" {
        "pdf"
    } else if mime_type.contains("officedocument") || mime_type.contains("msword") {
        "document"
    } else if matches!(
        mime_type,
        "application/zip" | "application/gzip" | "application/x-tar"
    ) {
        "archive"
    } else {
        "file"
    }
}

#[cfg(test)]
#[path = "task_artifacts_tests.rs"]
mod tests;
