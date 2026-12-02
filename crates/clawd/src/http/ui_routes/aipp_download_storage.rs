const AIPP_STORAGE_TASK_LIMIT: u64 = 5_000;
const AIPP_STORAGE_FILE_LIMIT: usize = 20_000;
const AIPP_STORAGE_CACHE_LIMIT: usize = 128;

#[derive(Clone, Serialize)]
struct AippDownloadStorage {
    schema_version: u8,
    used_bytes: u64,
    file_count: u64,
    partial: bool,
}

#[derive(Eq, Hash, PartialEq)]
struct AippStorageCacheKey {
    workspace: PathBuf,
    skill: String,
    communication_only: bool,
    collection: bool,
}

type AippStorageCacheSlot = Arc<Mutex<Option<(std::time::Instant, AippDownloadStorage)>>>;

fn aipp_storage_cache() -> &'static Mutex<HashMap<AippStorageCacheKey, AippStorageCacheSlot>> {
    static CACHE: OnceLock<Mutex<HashMap<AippStorageCacheKey, AippStorageCacheSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_aipp_download_storage(
    workspace: &Path,
    skill: &str,
    communication_only: bool,
    collection: bool,
    read: impl FnOnce() -> anyhow::Result<AippDownloadStorage>,
) -> anyhow::Result<AippDownloadStorage> {
    let key = AippStorageCacheKey {
        workspace: workspace.to_path_buf(),
        skill: skill.to_owned(),
        communication_only,
        collection,
    };
    let slot = {
        let mut cache = aipp_storage_cache().lock().unwrap_or_else(|error| error.into_inner());
        if let Some(slot) = cache.get(&key) {
            Some(Arc::clone(slot))
        } else {
            if cache.len() >= AIPP_STORAGE_CACHE_LIMIT {
                cache.retain(|_, slot| {
                    slot.try_lock().map_or(true, |entry| {
                        entry.as_ref().is_some_and(|(expires, _)| *expires > std::time::Instant::now())
                    })
                });
            }
            if cache.len() < AIPP_STORAGE_CACHE_LIMIT {
                let slot = Arc::new(Mutex::new(None));
                cache.insert(key, Arc::clone(&slot));
                Some(slot)
            } else {
                None
            }
        }
    };
    let Some(slot) = slot else { return read() };
    let mut entry = slot.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((_, value)) = entry.as_ref().filter(|(expires, _)| *expires > std::time::Instant::now()) {
        return Ok(value.clone());
    }
    let value = read()?;
    let ttl = Duration::from_secs(if value.partial { 10 } else { 60 });
    *entry = Some((std::time::Instant::now() + ttl, value.clone()));
    Ok(value)
}

fn invalidate_aipp_download_storage(workspace: &Path) {
    aipp_storage_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .retain(|key, _| key.workspace != workspace);
}

fn read_aipp_download_storage(
    db: &rusqlite::Connection,
    workspace: &Path,
    skill_name: &str,
    communication_only: bool,
    collection: bool,
) -> anyhow::Result<AippDownloadStorage> {
    let sql = format!(
        r#"
        WITH recent AS MATERIALIZED (
            SELECT tasks.rowid AS sequence
              FROM tasks
            {AIPP_TASK_ACTIVITY_MATCH_SQL}
               AND CASE WHEN json_valid(tasks.result_json)
                        THEN json_type(tasks.result_json, '$.artifacts') = 'array' ELSE 0 END
               AND COALESCE(({AIPP_COLLECTION_RECEIPT_SQL}), 0) = :collection
             ORDER BY tasks.rowid DESC
             LIMIT :limit
        )
        SELECT tasks.task_id, json_extract(tasks.result_json, '$.artifacts')
          FROM recent JOIN tasks ON tasks.rowid = recent.sequence
         ORDER BY recent.sequence DESC
        "#
    );
    let mut statement = db.prepare(&sql)?;
    // Hiding activity rows does not remove their files.
    let mut rows = statement.query(rusqlite::named_params! {
        ":skill_name": skill_name,
        ":cleared_through_event_ms": 0,
        ":communication_only": i64::from(communication_only),
        ":channel": Option::<&str>::None,
        ":status": Option::<&str>::None,
        ":needle": Option::<&str>::None,
        ":hidden_json": "[]",
        ":collection": i64::from(collection),
        ":limit": AIPP_STORAGE_TASK_LIMIT + 1,
    })?;
    let mut usage = AippDownloadStorage {
        schema_version: 1,
        used_bytes: 0,
        file_count: 0,
        partial: false,
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut tasks = 0;
    let mut files_checked = 0;
    let mut seen = std::collections::HashSet::new();
    'tasks: while let Some(row) = rows.next()? {
        if tasks == AIPP_STORAGE_TASK_LIMIT || std::time::Instant::now() >= deadline {
            usage.partial = true;
            break;
        }
        tasks += 1;
        let task_id: String = row.get(0)?;
        let raw: String = row.get(1)?;
        let Ok(artifacts) = serde_json::from_str::<Value>(&raw) else {
            usage.partial = true;
            continue;
        };
        let link_prefix = format!("/v1/tasks/{task_id}/artifacts/");
        let result = json!({ "artifacts": artifacts });
        for artifact in crate::task_artifacts::manifests_from_result(Some(&result)) {
            if files_checked == AIPP_STORAGE_FILE_LIMIT || std::time::Instant::now() >= deadline {
                usage.partial = true;
                break 'tasks;
            }
            files_checked += 1;
            if !artifact.download_url.starts_with(&link_prefix) {
                continue;
            }
            let Some(path) = crate::task_artifacts::validated_delivery_artifact_path(
                workspace, &task_id, &artifact,
            ) else {
                continue;
            };
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            let (identity, occupied) = {
                use std::os::unix::fs::MetadataExt;
                (
                    (metadata.dev(), metadata.ino()),
                    metadata.blocks().saturating_mul(512),
                )
            };
            #[cfg(not(unix))]
            let (identity, occupied) = (path, metadata.len());
            if seen.insert(identity) {
                usage.used_bytes = usage.used_bytes.saturating_add(occupied);
                usage.file_count += 1;
            }
        }
    }
    Ok(usage)
}
