const AIPP_COLLECTION_RECEIPT_SQL: &str = r#"
CASE WHEN json_valid(tasks.result_json) THEN
                    json_extract(tasks.result_json, '$.extra.collection_download.schema_version') = 1
                    OR EXISTS (
                        SELECT 1
                          FROM json_each('[
                              "$.task_journal.trace.capability_results",
                              "$.task_journal.summary.task_checkpoint.capability_results",
                              "$.task_checkpoint.capability_results"
                          ]') AS projection
                          JOIN json_each(tasks.result_json, projection.value) AS result
                         WHERE CASE WHEN result.type = 'object' THEN
                                   json_extract(result.value, '$.data.extra.collection_download.schema_version') = 1
                                   OR json_extract(result.value, '$.data.output.extra.collection_download.schema_version') = 1
                               ELSE 0 END
                    )
               ELSE 0 END
"#;

fn aipp_task_activity_page_sql(oldest: bool) -> String {
    let (cursor_operator, order) = if oldest { (">", "ASC") } else { ("<", "DESC") };
    format!(
        r#"
        WITH eligible AS MATERIALIZED (
            SELECT tasks.rowid AS activity_sequence,
                   tasks.task_id
              FROM tasks
            {AIPP_TASK_ACTIVITY_MATCH_SQL}
               AND (:collection_downloads = 0 OR {AIPP_COLLECTION_RECEIPT_SQL})
        ), filtered AS MATERIALIZED (
            SELECT activity_sequence, task_id
              FROM eligible
             WHERE (:cursor IS NULL OR activity_sequence {cursor_operator} :cursor)
             ORDER BY activity_sequence {order}
             LIMIT :limit
        ), skill_events AS (
            SELECT task_event_stream.task_id,
                   task_event_stream.created_at_ms,
                   json_extract(task_event_stream.event_json, '$.payload.requested_action_ref') AS action_ref
              FROM task_event_stream
              JOIN filtered ON filtered.task_id = task_event_stream.task_id
             WHERE json_extract(task_event_stream.event_json, '$.event_kind') = 'tool_finished'
               AND json_extract(task_event_stream.event_json, '$.payload.skill') = :skill_name
               AND COALESCE(
                   json_extract(task_event_stream.event_json, '$.payload.requested_action_ref'),
                   ''
               ) != (json_extract(task_event_stream.event_json, '$.payload.skill') || '.capabilities')
               AND task_event_stream.created_at_ms > :cleared_through_event_ms
            UNION ALL
            SELECT task_event_archive.task_id,
                   task_event_archive.created_at_ms,
                   json_extract(task_event_archive.event_json, '$.payload.requested_action_ref') AS action_ref
              FROM task_event_archive
              JOIN filtered ON filtered.task_id = task_event_archive.task_id
             WHERE json_extract(task_event_archive.event_json, '$.event_kind') = 'tool_finished'
               AND json_extract(task_event_archive.event_json, '$.payload.skill') = :skill_name
               AND COALESCE(
                   json_extract(task_event_archive.event_json, '$.payload.requested_action_ref'),
                   ''
               ) != (json_extract(task_event_archive.event_json, '$.payload.skill') || '.capabilities')
               AND task_event_archive.created_at_ms > :cleared_through_event_ms
        ), activity AS (
            SELECT task_id,
                   MAX(created_at_ms) AS event_at_ms,
                   GROUP_CONCAT(DISTINCT action_ref) AS action_refs
              FROM skill_events
             GROUP BY task_id
        ), page_data AS (
            SELECT filtered.activity_sequence,
                   filtered.task_id,
                   page_tasks.channel,
                   page_tasks.status,
                   page_tasks.payload_json,
                   page_tasks.result_json,
                   page_tasks.error_text,
                   page_tasks.created_at,
                   page_tasks.updated_at,
                   activity.event_at_ms,
                   activity.action_refs
              FROM filtered
              JOIN tasks AS page_tasks ON page_tasks.rowid = filtered.activity_sequence
              JOIN activity ON activity.task_id = filtered.task_id
        )
        SELECT page_data.*, total.total_item_count
          FROM (SELECT COUNT(*) AS total_item_count FROM eligible) AS total
          LEFT JOIN page_data ON 1
         ORDER BY page_data.activity_sequence {order}
        "#
    )
}

fn aipp_collection_download(result: &Value) -> Option<Value> {
    let top = result.pointer("/extra/collection_download");
    let receipts = [
        "/task_journal/trace/capability_results",
        "/task_journal/summary/task_checkpoint/capability_results",
        "/task_checkpoint/capability_results",
    ]
    .into_iter()
    .flat_map(|path| result.pointer(path).and_then(Value::as_array).into_iter().flatten().rev())
    .filter_map(|entry| {
        entry
            .pointer("/data/extra/collection_download")
            .or_else(|| entry.pointer("/data/output/extra/collection_download"))
    });

    let mut parts = std::collections::BTreeSet::new();
    let mut requested = 0;
    let mut succeeded = 0;
    let mut items = Vec::new();
    for batch in top.into_iter().chain(receipts) {
        if batch.get("schema_version").and_then(Value::as_u64) != Some(1) {
            continue;
        }
        let part = match batch.get("part").and_then(Value::as_str) {
            Some("rendered") => "rendered",
            Some("downloader") | None => "downloader",
            Some(_) => continue,
        };
        if parts.contains(part) {
            continue;
        }
        let Some(rows) = batch.get("items").and_then(Value::as_array) else {
            continue;
        };
        let batch_items: Vec<_> = rows
            .iter()
            .take(20)
            .filter_map(aipp_collection_download_item)
            .collect();
        let visible_successes = batch_items
            .iter()
            .filter(|item| item["status"] == "succeeded")
            .count() as u64;

        // The journal may retain just a sample of the item rows. The producer
        // totals remain authoritative when their bounds and counts agree.
        let totals = batch
            .get("requested")
            .and_then(Value::as_u64)
            .zip(batch.get("succeeded").and_then(Value::as_u64))
            .zip(batch.get("failed").and_then(Value::as_u64));
        let (total, successful) = match totals {
            Some(((total, successful), failed))
                if total <= 20
                    && successful.checked_add(failed) == Some(total)
                    && successful >= visible_successes
                    && failed >= batch_items.len() as u64 - visible_successes =>
            {
                (total, successful)
            }
            _ => (batch_items.len() as u64, visible_successes),
        };
        if requested + total > 20 {
            continue;
        }
        parts.insert(part);
        requested += total;
        succeeded += successful;
        items.extend(batch_items);
    }
    if parts.is_empty() {
        return None;
    }
    Some(json!({
        "schema_version": 1,
        "requested": requested,
        "succeeded": succeeded,
        "failed": requested - succeeded,
        "items": items,
    }))
}

fn aipp_collection_download_item(item: &Value) -> Option<Value> {
    let status = item.get("status")?.as_str()?;
    if !matches!(status, "succeeded" | "failed") {
        return None;
    }
    let error_code = item
        .get("error_code")
        .and_then(Value::as_str)
        .filter(|code| {
            code.len() <= 96
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        });
    Some(json!({
        "platform": bounded_aipp_text(item.get("platform"), 32),
        "source_url": item.get("share").and_then(Value::as_str)
            .and_then(|share| task_activity_urls(share).into_iter().next()),
        "status": status,
        "file_count": item.get("file_count").and_then(Value::as_u64).unwrap_or(0).min(128),
        "error_code": error_code,
    }))
}
