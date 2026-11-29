#[derive(Debug)]
enum AippRemovalError {
    UnknownTask,
    ActiveTask,
    Read,
}

fn collect_aipp_removal_tasks(
    db: &rusqlite::Connection,
    skill_name: &str,
    task_ids: &[String],
    communication_only: bool,
    collection: bool,
    delete_files: bool,
) -> Result<Vec<(String, Value)>, AippRemovalError> {
    let ids_json = serde_json::to_string(task_ids).map_err(|_| AippRemovalError::Read)?;
    let sql = format!(
        r#"
        SELECT tasks.task_id, tasks.status,
               CASE WHEN :delete_files = 1 AND json_valid(tasks.result_json)
                    THEN json_extract(tasks.result_json, '$.artifacts') END
          FROM tasks
        {AIPP_TASK_ACTIVITY_MATCH_SQL}
           AND tasks.task_id IN (SELECT value FROM json_each(:ids))
           AND (:collection = 0 OR {AIPP_COLLECTION_RECEIPT_SQL})
        "#
    );
    let mut statement = db.prepare(&sql).map_err(|_| AippRemovalError::Read)?;
    let mut rows = statement
        .query(rusqlite::named_params! {
            ":skill_name": skill_name,
            ":ids": ids_json,
            ":cleared_through_event_ms": 0,
            ":communication_only": i64::from(communication_only),
            ":channel": Option::<&str>::None,
            ":status": Option::<&str>::None,
            ":needle": Option::<&str>::None,
            ":hidden_json": "[]",
            ":collection": i64::from(collection),
            ":delete_files": i64::from(delete_files),
        })
        .map_err(|_| AippRemovalError::Read)?;
    let mut tasks = Vec::with_capacity(task_ids.len());
    while let Some(row) = rows.next().map_err(|_| AippRemovalError::Read)? {
        let task_id = row
            .get::<_, String>(0)
            .map_err(|_| AippRemovalError::Read)?;
        let status = row
            .get::<_, String>(1)
            .map_err(|_| AippRemovalError::Read)?;
        if delete_files
            && !matches!(
                status.as_str(),
                "succeeded" | "failed" | "canceled" | "timeout"
            )
        {
            return Err(AippRemovalError::ActiveTask);
        }
        let artifacts = row
            .get::<_, Option<String>>(2)
            .map_err(|_| AippRemovalError::Read)?;
        let result = if let Some(artifacts) = artifacts {
            let items =
                serde_json::from_str::<Value>(&artifacts).map_err(|_| AippRemovalError::Read)?;
            json!({ "artifacts": items })
        } else {
            json!({})
        };
        tasks.push((task_id, result));
    }
    if tasks.len() != task_ids.len() {
        return Err(AippRemovalError::UnknownTask);
    }
    Ok(tasks)
}

fn aipp_preview_removal_paths(record: &Value) -> impl Iterator<Item = &Path> {
    ["cover_screenshot_path", "image_screenshot_path"]
        .into_iter()
        .filter_map(|key| record.get(key)?.as_str())
        .map(Path::new)
        .filter(|path| {
            let components = path.components().collect::<Vec<_>>();
            matches!(components.as_slice(), [
                std::path::Component::Normal(directory),
                std::path::Component::Normal(_)
            ] if *directory == "video_covers" || *directory == "images")
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext, "png" | "jpg" | "jpeg" | "webp"))
        })
}

fn read_aipp_preview_removal_record(root: &Path, file: &Path) -> anyhow::Result<Value> {
    let reader = crate::secure_workspace_fs::open_workspace_file(root, file)?;
    let mut bytes = Vec::new();
    reader
        .take(AIPP_MEDIA_RECORD_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= AIPP_MEDIA_RECORD_MAX_BYTES,
        "media_record_too_large"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn remove_aipp_collection_previews(root: &Path, sequences: &[u64]) -> anyhow::Result<usize> {
    let root = root.canonicalize()?;
    let records = root.join("records");
    let mut candidates = BTreeSet::new();
    for sequence in sequences {
        let file = records.join(format!("{sequence:012}.json"));
        let record = match read_aipp_preview_removal_record(&root, &file) {
            Ok(record) => record,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        anyhow::ensure!(
            record.get("global_sequence").and_then(Value::as_u64) == Some(*sequence),
            "media_record_sequence_invalid"
        );
        candidates.extend(aipp_preview_removal_paths(&record).map(Path::to_path_buf));
    }
    if candidates.is_empty() {
        return Ok(0);
    }
    for (index, item) in fs::read_dir(&records)?.enumerate() {
        anyhow::ensure!(
            index < AIPP_MEDIA_RECORD_SCAN_LIMIT,
            "media_record_scan_limit"
        );
        let path = item?.path();
        let Some(sequence) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.parse::<u64>().ok())
        else {
            continue;
        };
        if path.extension().is_none_or(|ext| ext != "json") || sequences.contains(&sequence) {
            continue;
        }
        let record = read_aipp_preview_removal_record(&root, &path)?;
        for relative in aipp_preview_removal_paths(&record) {
            candidates.remove(relative);
        }
        if candidates.is_empty() {
            return Ok(0);
        }
    }
    crate::task_artifacts::aipp_removal::remove_download_paths(
        &root,
        candidates
            .into_iter()
            .map(|relative| root.join("exports").join(relative)),
    )
}

fn aipp_file_removal_failed(error: anyhow::Error) -> (StatusCode, Json<ApiResponse<Value>>) {
    tracing::warn!(%error, "aipp_files_remove_failed");
    aipp_api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "aipp_files_remove_failed",
    )
}
