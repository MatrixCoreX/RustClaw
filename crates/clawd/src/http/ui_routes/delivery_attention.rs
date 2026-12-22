#[derive(Serialize)]
struct DeliveryAttentionItem {
    task_id: String,
    channel: String,
    updated_at: i64,
    action: &'static str,
}

fn delivery_attention_action(code: Option<&str>, status: &str) -> &'static str {
    match code {
        Some(
            "channel_delivery_scope_mismatch"
            | "channel_delivery_owner_mismatch"
            | "channel_delivery_authorization_revoked"
            | "channel_delivery_reply_target_missing"
            | "channel_delivery_ingress_missing"
            | "channel_delivery_reply_target_mismatch"
            | "channel_delivery_reply_target_parse_failed",
        ) => "review_binding",
        Some(
            "channel.provider.unknown"
            | "channel.provider.transport"
            | "channel.provider.invalid_response"
            | "channel_delivery_part_query_required"
            | "channel_delivery_confirmation_required",
        ) => "verify_receipt",
        Some("channel.provider.not_accepted") => "review_result",
        _ if status == "query_required" => "verify_receipt",
        _ => "review_result",
    }
}

fn collect_delivery_attention(
    db: &rusqlite::Connection,
    principal: &str,
    user_key: &str,
    cutoff: i64,
) -> rusqlite::Result<Vec<DeliveryAttentionItem>> {
    let mut query = db.prepare_cached(
        "WITH owned AS (
             SELECT task_id, channel, status FROM tasks
             WHERE (principal_id=?1 OR (principal_id IS NULL AND user_key=?2))
               AND channel IN ('wechat','whatsapp','telegram','feishu','lark')
         ), attention AS (
             SELECT t.task_id,t.channel,o.updated_at_ts AS updated_at,o.last_error_code AS error,o.state AS state
             FROM channel_terminal_delivery_outbox o JOIN owned t ON t.task_id=o.task_id
             WHERE o.state IN ('failed','query_required') AND o.updated_at_ts>=?3
             UNION ALL
             SELECT t.task_id,t.channel,CAST(r.updated_at AS INTEGER),
                    json_extract(r.result_json,'$.notification.error_code'),
                    json_extract(r.result_json,'$.notification.delivery_status')
             FROM scheduled_job_runs r JOIN owned t ON t.task_id=r.task_id
             WHERE t.status='succeeded' AND CAST(r.updated_at AS INTEGER)>=?3
               AND CASE WHEN json_valid(r.result_json) THEN
                   json_extract(r.result_json,'$.notification.delivery_status') IN ('failed','query_required')
               ELSE 0 END
               AND NOT EXISTS (SELECT 1 FROM channel_terminal_delivery_outbox o WHERE o.task_id=t.task_id)
         )
         SELECT task_id,channel,updated_at,error,state FROM attention
         ORDER BY updated_at DESC,task_id LIMIT 20",
    )?;
    let rows = query.query_map(rusqlite::params![principal, user_key, cutoff], |row| {
        let error: Option<String> = row.get(3)?;
        let status: String = row.get(4)?;
        Ok(DeliveryAttentionItem {
            task_id: row.get(0)?,
            channel: row.get(1)?,
            updated_at: row.get(2)?,
            action: delivery_attention_action(error.as_deref(), &status),
        })
    })?;
    rows.collect()
}

async fn delivery_attention(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let cutoff = now_unix_seconds().saturating_sub(7 * 86400);
    match tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let db = state.core.db.get()?;
        let items =
            collect_delivery_attention(&db, &identity.principal_id, &identity.user_key, cutoff)?;
        Ok(json!({"schema_version":1,"items":items}))
    })
    .await
    {
        Ok(Ok(report)) => crate::api_ok(report),
        _ => crate::api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "delivery_attention_unavailable",
        ),
    }
}

#[cfg(test)]
#[test]
fn delivery_attention_includes_only_current_owner_and_unresolved_failures() -> rusqlite::Result<()>
{
    assert_eq!(delivery_attention_action(Some("channel_delivery_confirmation_required"), "failed"), "verify_receipt");
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE tasks(task_id TEXT,channel TEXT,status TEXT,principal_id TEXT,user_key TEXT);
         INSERT INTO tasks VALUES ('mine','wechat','succeeded','owner','key'),
             ('foreign','wechat','succeeded','other','key'),
             ('settled','wechat','succeeded','owner','key'),
             ('legacy','wechat','succeeded',NULL,'key');
         CREATE TABLE channel_terminal_delivery_outbox(task_id TEXT,state TEXT,updated_at_ts INTEGER,last_error_code TEXT);
         INSERT INTO channel_terminal_delivery_outbox VALUES
             ('mine','failed',11,'channel_delivery_scope_mismatch'),
             ('foreign','failed',11,'channel_delivery_scope_mismatch'),
             ('settled','completed',10,NULL);
         CREATE TABLE scheduled_job_runs(task_id TEXT,updated_at TEXT,result_json TEXT);",
    )?;
    let failed = json!({"notification":{"delivery_status":"failed","error_code":"channel.provider.unknown"}}).to_string();
    for task in ["mine", "legacy", "settled"] {
        db.execute(
            "INSERT INTO scheduled_job_runs VALUES(?1,'10',?2)",
            rusqlite::params![task, failed],
        )?;
    }
    let rows = collect_delivery_attention(&db, "owner", "key", 8)?;
    assert_eq!(
        rows.iter()
            .map(|row| (&*row.task_id, row.action))
            .collect::<Vec<_>>(),
        [("mine", "review_binding"), ("legacy", "verify_receipt")]
    );
    Ok(())
}
