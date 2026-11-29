// Inventory of host-owned task files. Report aggregates only.
const ARTIFACT_PREVIEW_ENTRY_LIMIT: usize = 40_000;

#[derive(Default, Serialize)]
struct ArtifactRetentionBucket {
    namespace: &'static str,
    review_after_days: u64,
    bytes: u64,
    older_bytes: u64,
    unlinked_bytes: u64,
    unlinked_directories: u64,
    partial: bool,
}

fn scan_task_artifact_files(
    root: &Path,
    cutoff: std::time::SystemTime,
    budget: &mut usize,
    deadline: std::time::Instant,
) -> (u64, u64, bool) {
    let mut pending = vec![root.to_owned()];
    let mut bytes = 0u64;
    let mut older_bytes = 0u64;
    let mut complete = true;
    while let Some(path) = pending.pop() {
        if *budget == 0 || std::time::Instant::now() >= deadline {
            return (bytes, older_bytes, false);
        }
        *budget -= 1;
        let Ok(metadata) = fs::symlink_metadata(path.as_path()) else {
            complete = false;
            continue;
        };
        if metadata.is_file() {
            #[cfg(unix)]
            let occupied = {
                use std::os::unix::fs::MetadataExt;
                metadata.blocks().saturating_mul(512)
            };
            #[cfg(not(unix))]
            let occupied = metadata.len();
            bytes = bytes.saturating_add(occupied);
            match metadata.modified() {
                Ok(modified) if modified <= cutoff => {
                    older_bytes = older_bytes.saturating_add(occupied)
                }
                Ok(_) => (),
                Err(_) => complete = false,
            }
        } else if metadata.is_dir() {
            let Ok(entries) = fs::read_dir(path) else {
                complete = false;
                continue;
            };
            for entry in entries {
                if pending.len() >= *budget || std::time::Instant::now() >= deadline {
                    complete = false;
                    break;
                }
                match entry {
                    Ok(entry) => pending.push(entry.path()),
                    Err(_) => complete = false,
                }
            }
        } else {
            complete = false;
        }
    }
    (bytes, older_bytes, complete)
}

fn collect_artifact_retention_preview(
    root: &Path,
    db: &rusqlite::Connection,
    now: std::time::SystemTime,
) -> anyhow::Result<Vec<ArtifactRetentionBucket>> {
    let root = root.canonicalize()?;
    let artifact_root = claw_core::workspace_state::workspace_artifacts_root(&root);
    // The index is bound to the authenticated runtime. An absent task is
    // evidence for review, independent of release eligibility of its files.
    let mut linked = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE task_id=?1)
              OR EXISTS(SELECT 1 FROM scheduled_job_runs WHERE task_id=?1)
              OR EXISTS(SELECT 1 FROM channel_terminal_delivery_outbox WHERE task_id=?1)
              OR EXISTS(SELECT 1 FROM child_task_graphs WHERE parent_task_id=?1)",
    )?;
    let mut result = Vec::new();
    for (namespace, days) in [("skill-invocations", 30u64), ("delivery", 90u64)] {
        let mut bucket = ArtifactRetentionBucket {
            namespace,
            review_after_days: days,
            ..Default::default()
        };
        let path = artifact_root.join(namespace);
        // Only allow the usual owner namespace, with no aliases below the workspace.
        #[cfg(unix)]
        let checked =
            crate::secure_workspace_fs::open_workspace_directory_with_guard(&root, &path, |_| {
                Ok(())
            })
            .map(drop);
        #[cfg(not(unix))]
        let checked = Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
        match checked {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                result.push(bucket);
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        let cutoff = now
            .checked_sub(Duration::from_secs(days * 86_400))
            .unwrap_or(now);
        let deadline = std::time::Instant::now() + Duration::from_millis(650);
        let mut budget = ARTIFACT_PREVIEW_ENTRY_LIMIT / 2;
        for entry in fs::read_dir(path)? {
            if budget == 0 || std::time::Instant::now() >= deadline {
                bucket.partial = true;
                break;
            }
            let entry = entry?;
            let (bytes, older, complete) =
                scan_task_artifact_files(&entry.path(), cutoff, &mut budget, deadline);
            bucket.bytes = bucket.bytes.saturating_add(bytes);
            bucket.older_bytes = bucket.older_bytes.saturating_add(older);
            bucket.partial |= !complete;
            if namespace == "skill-invocations" && bytes > 0 && older == bytes && complete {
                let name = entry.file_name();
                let task = name
                    .to_str()
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                    .filter(|task| name.to_str().is_some_and(|s| task.to_string() == s));
                if let Some(task) = task {
                    let is_linked: bool = linked.query_row([task.to_string()], |row| row.get(0))?;
                    if !is_linked {
                        bucket.unlinked_bytes = bucket.unlinked_bytes.saturating_add(bytes);
                        bucket.unlinked_directories += 1;
                    }
                }
            }
        }
        result.push(bucket);
    }
    Ok(result)
}

async fn artifact_retention_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err(response) = require_ui_admin(&state, &headers) {
        return response;
    }
    match tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let db = state.core.db.get()?;
        let now = std::time::SystemTime::now();
        let buckets = collect_artifact_retention_preview(&state.skill_rt.workspace_root, &db, now)?;
        Ok(json!({"schema_version": 1, "buckets": buckets, "preview_only": true}))
    })
    .await
    {
        Ok(Ok(report)) => crate::api_ok(report),
        _ => crate::api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "artifact_retention_preview_unavailable",
        ),
    }
}

#[cfg(test)]
#[test]
fn artifact_preview_preserves_linked_and_delivery_files() -> anyhow::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = tempfile::tempdir()?;
    let artifact_root = claw_core::workspace_state::workspace_artifacts_root(root.path());
    let kept = uuid::Uuid::new_v4().to_string();
    let missing = uuid::Uuid::new_v4().to_string();
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE tasks(task_id TEXT);
        CREATE TABLE scheduled_job_runs(task_id TEXT);
        CREATE TABLE channel_terminal_delivery_outbox(task_id TEXT);
        CREATE TABLE child_task_graphs(parent_task_id TEXT);",
    )?;
    db.execute("INSERT INTO scheduled_job_runs VALUES(?1)", [&kept])?;
    for (namespace, id) in [
        ("skill-invocations", &kept),
        ("skill-invocations", &missing),
        ("delivery", &missing),
    ] {
        let path = artifact_root.join(namespace).join(id);
        fs::create_dir_all(&path)?;
        fs::write(path.join("data"), b"history")?;
    }
    let now = SystemTime::now().max(UNIX_EPOCH) + Duration::from_secs(100 * 86_400);
    let buckets = collect_artifact_retention_preview(root.path(), &db, now)?;
    assert_eq!(buckets[0].unlinked_directories, 1);
    assert_eq!(buckets[1].unlinked_bytes, 0);
    assert!(buckets[1].older_bytes > 0);
    assert!(artifact_root
        .join("skill-invocations")
        .join(missing)
        .join("data")
        .is_file());
    Ok(())
}
