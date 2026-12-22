use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::Path;

use claw_core::task_delivery_artifacts::canonical_task_artifact_ref;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::task_artifacts::{
    manifests_from_result, validated_delivery_artifact_path, TaskArtifactManifest,
};
use crate::{AppState, ClaimedTask};

pub(crate) const TOOL_NAME: &str = "task_files";
const MAX_BUNDLE_FILES: usize = 32;
const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_HISTORY_SECONDS: u64 = 366 * 24 * 60 * 60;
const DEFAULT_HISTORY_SECONDS: u64 = 30 * 24 * 60 * 60;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Search {
    query: Option<String>,
    kind: Option<String>,
    from_ts: Option<u64>,
    to_ts: Option<u64>,
    limit: Option<usize>,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    artifact_refs: Vec<String>,
}

#[derive(Debug)]
struct FileError(&'static str);

fn error(code: &'static str) -> FileError {
    FileError(code)
}

pub(crate) async fn execute(
    state: &AppState,
    task: Option<&ClaimedTask>,
    args: &Value,
) -> Result<String, String> {
    let operation = args["action"].as_str().unwrap_or_default();
    let fail = |error: FileError| {
        crate::skills::structured_skill_error_from_parts(TOOL_NAME, error.0, error.0, None, None)
    };
    let task = task
        .cloned()
        .ok_or_else(|| fail(error("task_files_auth_required")))?;
    if operation == "bundle"
        && !crate::runtime::storage_pressure::background_write_admitted(state).await
    {
        return Err(fail(error("task_files_storage_pressure")));
    }
    let mut args = args
        .as_object()
        .cloned()
        .ok_or_else(|| fail(error("task_files_invalid_args")))?;
    args.remove("action");
    let state = state.clone();
    let operation = operation.to_owned();
    tokio::task::spawn_blocking(move || {
        let db = state
            .core
            .db
            .get()
            .map_err(|_| error("task_files_store_unavailable"))?;
        let key = task
            .user_key
            .as_deref()
            .ok_or_else(|| error("task_files_auth_required"))?;
        let owner = crate::repo::auth::resolve_auth_identity_on_connection(&db, key)
            .map_err(|_| error("task_files_store_unavailable"))?
            .ok_or_else(|| error("task_files_auth_required"))?;
        let originals_requested = if operation == "bundle" {
            match args.remove("format") {
                None => false,
                Some(Value::String(v)) if v == "zip" => false,
                Some(Value::String(v)) if v == "originals" => true,
                _ => return Err(error("task_files_invalid_args")),
            }
        } else {
            false
        };
        let args = Value::Object(args);
        let result = match operation.as_str() {
            "search" => {
                let query =
                    serde_json::from_value(args).map_err(|_| error("task_files_invalid_args"))?;
                search(
                    &db,
                    &state.skill_rt.workspace_root,
                    &owner.principal_id,
                    query,
                    crate::now_ts_u64(),
                )?
            }
            "bundle" => {
                let request =
                    serde_json::from_value(args).map_err(|_| error("task_files_invalid_args"))?;
                let files = resolve_bundle(&db, &owner.principal_id, request)?;
                drop(db);
                let publish = if originals_requested { originals } else { pack };
                publish(
                    state.skill_rt.files_root(),
                    &state.skill_rt.workspace_root,
                    &task.task_id,
                    &files,
                )?
            }
            _ => return Err(error("task_files_action_unknown")),
        };
        Ok(result.to_string())
    })
    .await
    .map_err(|_| fail(error("task_files_worker_unavailable")))?
    .map_err(fail)
}

fn search(
    db: &Connection,
    delivery_root: &Path,
    owner: &str,
    search: Search,
    now: u64,
) -> Result<Value, FileError> {
    let from = search
        .from_ts
        .unwrap_or_else(|| now.saturating_sub(DEFAULT_HISTORY_SECONDS));
    let to = search.to_ts.unwrap_or(now.saturating_add(1));
    let limit = search.limit.unwrap_or(24);
    let query = search.query.as_deref().unwrap_or_default().trim();
    let kind = search.kind.as_deref().unwrap_or_default();
    if from >= to
        || to.saturating_sub(from) > MAX_HISTORY_SECONDS
        || to > i64::MAX as u64
        || !(1..=64).contains(&limit)
        || query.chars().count() > 160
        || !matches!(
            kind,
            "" | "video" | "audio" | "image" | "pdf" | "document" | "archive" | "file"
        )
    {
        return Err(error("task_files_invalid_args"));
    }
    let (before_task, after_item) = match search.cursor {
        Some(cursor) => cursor
            .split_once(':')
            .and_then(|(task, item)| {
                let task = task.parse::<i64>().ok()?;
                let item = item.parse::<i64>().ok()?;
                (task > 0 && (0..128).contains(&item)).then_some((task, item))
            })
            .ok_or_else(|| error("task_files_invalid_cursor"))?,
        None => (i64::MAX, -1),
    };
    let mut stmt = db.prepare(
        "SELECT t.rowid, CAST(a.key AS INTEGER), t.task_id, t.created_at, a.value
         FROM tasks t JOIN json_each(
            CASE WHEN json_valid(t.result_json) THEN json_extract(t.result_json,'$.artifacts') END
         ) a
         WHERE t.principal_id=?1 AND t.status='succeeded'
           AND CAST(t.created_at AS INTEGER)>=?2 AND CAST(t.created_at AS INTEGER)<?3
           AND (t.rowid<?4 OR (t.rowid=?4 AND CAST(a.key AS INTEGER)>?5))
           AND CAST(a.key AS INTEGER) BETWEEN 0 AND 127 AND a.type='object'
           AND (?6='' OR json_extract(CASE WHEN a.type='object' THEN a.value END,'$.kind')=?6)
           AND (?7='' OR instr(lower(json_extract(CASE WHEN a.type='object' THEN a.value END,'$.filename')),lower(?7))>0
               OR instr(lower(CASE WHEN json_valid(t.payload_json)
                  THEN COALESCE(json_extract(t.payload_json,'$.text'),json_extract(t.payload_json,'$.question'),
                    json_extract(t.payload_json,'$.args.query'),'') END),lower(?7))>0)
         ORDER BY t.rowid DESC, CAST(a.key AS INTEGER) LIMIT ?8"
    ).map_err(|_| error("task_files_store_unavailable"))?;
    let rows = stmt
        .query_map(
            params![
                owner,
                from,
                to,
                before_task,
                after_item,
                kind,
                query,
                limit + 1
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .map_err(|_| error("task_files_store_unavailable"))?;
    let mut items = Vec::new();
    let mut position = None;
    let mut next_cursor = None;
    for (index, row) in rows.enumerate() {
        let (rowid, item, task, created, raw) =
            row.map_err(|_| error("task_files_store_unavailable"))?;
        if index == limit {
            next_cursor = position;
            break;
        }
        position = Some(format!("{rowid}:{item}"));
        let Some(manifest) = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(crate::task_artifacts::decode_task_artifact_manifest)
        else {
            continue;
        };
        if let Some(reference) = reference_for_manifest(&task, &manifest) {
            if validated_delivery_artifact_path(delivery_root, &task, &manifest).is_none() {
                continue;
            }
            items.push(json!({
                "artifact_ref": reference, "task_id": task, "created_at": created,
                "filename": manifest.filename, "kind": manifest.kind, "mime_type": manifest.mime_type,
                "size_bytes": manifest.size_bytes, "download_url": manifest.download_url,
            }));
        }
    }
    let refs = items
        .iter()
        .map(|item| &item["artifact_ref"])
        .collect::<Vec<_>>();
    Ok(
        json!({"schema_version":1,"source":TOOL_NAME,"status":"ok","action":"search",
        "data":{"items":items,"artifact_refs":refs,"next_cursor":next_cursor}}),
    )
}

fn reference_for_manifest(task_id: &str, manifest: &TaskArtifactManifest) -> Option<String> {
    let reference = canonical_task_artifact_ref(task_id, &manifest.id)?;
    (manifest.download_url == format!("/v1/tasks/{task_id}/artifacts/{}/content", manifest.id)
        && (manifest.artifact_ref == reference
            || manifest.schema_version == 1 && manifest.artifact_ref.is_empty()))
    .then_some(reference)
}

fn resolve_bundle(
    db: &Connection,
    owner: &str,
    request: Bundle,
) -> Result<Vec<(String, TaskArtifactManifest)>, FileError> {
    if !(1..=MAX_BUNDLE_FILES).contains(&request.artifact_refs.len()) {
        return Err(error("task_files_bundle_count_invalid"));
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut stmt = db.prepare_cached(
        "SELECT CASE WHEN json_valid(result_json) THEN json_extract(result_json,'$.artifacts') END
         FROM tasks WHERE task_id=?1 AND principal_id=?2 AND status='succeeded'"
    ).map_err(|_| error("task_files_store_unavailable"))?;
    for reference in request.artifact_refs {
        if !seen.insert(reference.clone()) {
            continue;
        }
        let (task_id, id) = reference
            .strip_prefix("artifact:task/")
            .and_then(|value| value.split_once('/'))
            .filter(|(task, id)| {
                canonical_task_artifact_ref(task, id).as_deref() == Some(&reference)
            })
            .ok_or_else(|| error("task_files_reference_invalid"))?;
        let raw = stmt
            .query_row(params![task_id, owner], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(|_| error("task_files_store_unavailable"))?
            .flatten()
            .and_then(|value| serde_json::from_str::<Value>(&value).ok())
            .ok_or_else(|| error("task_files_reference_unavailable"))?;
        let manifest = manifests_from_result(Some(&json!({"artifacts":raw})))
            .into_iter()
            .find(|item| {
                item.id == id
                    && reference_for_manifest(task_id, item).as_deref() == Some(&reference)
            })
            .ok_or_else(|| error("task_files_reference_unavailable"))?;
        total = total.saturating_add(manifest.size_bytes);
        if total > MAX_BUNDLE_BYTES {
            return Err(error("task_files_bundle_size_limit"));
        }
        files.push((task_id.to_owned(), manifest));
    }
    Ok(files)
}

fn originals(
    workspace: &Path,
    delivery: &Path,
    task: &str,
    files: &[(String, TaskArtifactManifest)],
) -> Result<Value, FileError> {
    let task = Uuid::parse_str(task).map_err(|_| error("task_files_task_invalid"))?;
    let base = claw_core::workspace_state::workspace_artifacts_root(workspace)
        .join("skill-invocations")
        .join(task.to_string())
        .join(TOOL_NAME)
        .join(Uuid::new_v4().to_string());
    let root = delivery
        .canonicalize()
        .map_err(|_| error("task_files_reference_unavailable"))?;
    let mut artifacts = Vec::new();
    let mut created: Vec<std::path::PathBuf> = Vec::new();
    for (index, (prior, file)) in files.iter().enumerate() {
        let filename = crate::task_artifacts::safe_filename(&file.filename);
        let path = base.join(format!("{index:02}")).join(&filename);
        let outcome =
            crate::secure_workspace_fs::create_workspace_stream_with(workspace, &path, |output| {
                let source = validated_delivery_artifact_path(&root, prior, file)
                    .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                let input = crate::secure_workspace_fs::open_workspace_file(&root, &source)?;
                copy_verified(input, output, file)
            });
        if let Err(err) = outcome {
            for written in &created {
                let _ = crate::secure_workspace_fs::remove_workspace_file(workspace, written);
            }
            return Err(match err.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData => {
                    error("task_files_reference_unavailable")
                }
                _ => error("task_files_bundle_write_failed"),
            });
        }
        artifacts.push(
            json!({"path":path,"filename":filename,"mime_type":file.mime_type,
            "size_bytes":file.size_bytes,"sha256":file.sha256}),
        );
        created.push(path);
    }
    Ok(
        json!({"schema_version":1,"source":TOOL_NAME,"status":"ok","action":"bundle",
        "extra":{"delivery":{"deliver_to_user":true,"intent":"artifact"},
        "format":"originals","artifacts":artifacts,"file_count":files.len(),"verified_sources":true}}),
    )
}

fn pack(
    workspace: &Path,
    delivery: &Path,
    task: &str,
    files: &[(String, TaskArtifactManifest)],
) -> Result<Value, FileError> {
    let task = Uuid::parse_str(task).map_err(|_| error("task_files_task_invalid"))?;
    let path = claw_core::workspace_state::workspace_artifacts_root(workspace)
        .join("skill-invocations")
        .join(task.to_string())
        .join(TOOL_NAME)
        .join(Uuid::new_v4().to_string())
        .join("files.zip");
    let canonical_delivery = delivery
        .canonicalize()
        .map_err(|_| error("task_files_reference_unavailable"))?;
    crate::secure_workspace_fs::create_workspace_stream_with(workspace, &path, |output| {
        let mut zip = zip::ZipWriter::new(output);
        for (offset, (source_task, manifest)) in files.iter().enumerate() {
            let source =
                validated_delivery_artifact_path(&canonical_delivery, source_task, manifest)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "source unavailable"))?;
            let source =
                crate::secure_workspace_fs::open_workspace_file(&canonical_delivery, &source)?;
            let name = crate::task_artifacts::safe_filename(&manifest.filename);
            let entry = format!("{:02}-{}", offset + 1, name);
            zip.start_file(
                entry,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(io::Error::other)?;
            copy_verified(source, &mut zip, manifest)?;
        }
        zip.finish().map_err(io::Error::other)?;
        Ok(())
    })
    .map_err(|err| match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::InvalidData => {
            error("task_files_reference_unavailable")
        }
        _ => error("task_files_bundle_write_failed"),
    })?;
    Ok(
        json!({"schema_version":1,"source":TOOL_NAME,"status":"ok","action":"bundle",
        "extra":{"delivery":{"deliver_to_user":true,"intent":"artifact"},
            "artifacts":[{"path":path,"filename":"files.zip","mime_type":"application/zip"}],
            "file_count":files.len()}}),
    )
}

fn copy_verified(
    source: impl Read,
    output: &mut impl Write,
    manifest: &TaskArtifactManifest,
) -> io::Result<()> {
    let mut source = source.take(manifest.size_bytes.saturating_add(1));
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > manifest.size_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source size mismatch",
            ));
        }
        hash.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    if total != manifest.size_bytes || format!("{:x}", hash.finalize()) != manifest.sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source content mismatch",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "builtin_task_files_tests.rs"]
mod tests;
