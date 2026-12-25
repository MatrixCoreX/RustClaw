const DELIVERY_ATTENTION_PAGE_SIZE: usize = 20;

#[derive(Deserialize, Default)]
struct DeliveryAttentionQuery {
    before_ts: Option<i64>,
    before_task_id: Option<String>,
}

#[derive(Serialize)]
struct DeliveryAttentionItem {
    task_id: String,
    channel: String,
    updated_at: i64,
    action: &'static str,
    provider_rejected: bool,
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
    cursor: &DeliveryAttentionQuery,
) -> rusqlite::Result<Vec<DeliveryAttentionItem>> {
    let mut query = db.prepare_cached(
        "WITH owned AS (
             SELECT task_id, channel, status FROM tasks
             WHERE (principal_id=?1 OR (principal_id IS NULL AND user_key=?2))
               AND channel IN ('wechat','whatsapp','telegram','feishu','lark')
         ), attention AS (
             SELECT t.task_id,t.channel,o.updated_at_ts AS updated_at,o.last_error_code AS error,o.state AS state
             FROM channel_terminal_delivery_outbox o JOIN owned t ON t.task_id=o.task_id
             WHERE o.state IN ('failed','query_required')
             UNION ALL
             SELECT t.task_id,t.channel,CAST(r.updated_at AS INTEGER),
                    json_extract(r.result_json,'$.notification.error_code'),
                    json_extract(r.result_json,'$.notification.delivery_status')
             FROM scheduled_job_runs r JOIN owned t ON t.task_id=r.task_id
             WHERE t.status='succeeded'
               AND r.rowid=(SELECT r2.rowid FROM scheduled_job_runs r2
                 WHERE r2.task_id=t.task_id ORDER BY CAST(r2.updated_at AS INTEGER) DESC,r2.rowid DESC LIMIT 1)
               AND CASE WHEN json_valid(r.result_json) THEN
                   json_extract(r.result_json,'$.notification.delivery_status') IN ('failed','query_required')
               ELSE 0 END
               AND NOT EXISTS (SELECT 1 FROM channel_terminal_delivery_outbox o WHERE o.task_id=t.task_id)
         )
         SELECT task_id,channel,updated_at,error,state FROM attention
         WHERE ?3 IS NULL OR updated_at < ?3 OR (updated_at = ?3 AND task_id > ?4)
         ORDER BY updated_at DESC,task_id LIMIT ?5",
    )?;
    let rows = query.query_map(
        rusqlite::params![
            principal,
            user_key,
            cursor.before_ts,
            cursor.before_task_id,
            (DELIVERY_ATTENTION_PAGE_SIZE + 1) as i64
        ],
        |row| {
            let error: Option<String> = row.get(3)?;
            let status: String = row.get(4)?;
            Ok(DeliveryAttentionItem {
                task_id: row.get(0)?,
                channel: row.get(1)?,
                updated_at: row.get(2)?,
                action: delivery_attention_action(error.as_deref(), &status),
                provider_rejected: error.as_deref() == Some("channel.provider.not_accepted"),
            })
        },
    )?;
    rows.collect()
}

async fn delivery_attention(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(cursor): Query<DeliveryAttentionQuery>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    if cursor.before_ts.is_some() != cursor.before_task_id.is_some()
        || cursor.before_ts.is_some_and(|ts| ts < 0)
        || cursor
            .before_task_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.len() > 256)
    {
        return crate::api_err(StatusCode::BAD_REQUEST, "delivery_attention_cursor_invalid");
    }
    match tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let db = state.core.db.get()?;
        let mut items =
            collect_delivery_attention(&db, &identity.principal_id, &identity.user_key, &cursor)?;
        let has_more = items.len() > DELIVERY_ATTENTION_PAGE_SIZE;
        items.truncate(DELIVERY_ATTENTION_PAGE_SIZE);
        Ok(json!({"schema_version":1,"items":items,"has_more":has_more}))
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
mod delivery_attention_tests {
    include!("delivery_attention_tests.rs");
}
