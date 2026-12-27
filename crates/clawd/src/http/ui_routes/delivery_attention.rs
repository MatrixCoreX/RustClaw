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
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_hint: Option<&'static str>,
    reviewed: bool,
    #[serde(skip)]
    failure: String,
    #[serde(skip)]
    delivery_state: String,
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
    attention_rows(db, principal, user_key, cursor, None)
}

fn attention_rows(
    db: &rusqlite::Connection,
    principal: &str,
    user_key: &str,
    cursor: &DeliveryAttentionQuery,
    target: Option<&str>,
) -> rusqlite::Result<Vec<DeliveryAttentionItem>> {
    let mut query = db.prepare_cached(
        "WITH owned AS (
             SELECT task_id, channel, status FROM tasks
             WHERE (principal_id=?1 OR (principal_id IS NULL AND user_key=?2))
               AND (?6 IS NULL OR task_id=?6) AND channel IN ('wechat','whatsapp','telegram','feishu','lark')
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
         SELECT task_id,channel,updated_at,error,state,
             EXISTS(SELECT 1 FROM task_delivery_reviews r WHERE r.principal_id=?1
               AND r.task_id=a.task_id AND r.channel=a.channel AND r.delivery_ts=a.updated_at
               AND r.failure_code=COALESCE(a.error,'') AND r.delivery_state=a.state)
         FROM attention a
         WHERE ?3 IS NULL OR updated_at < ?3 OR (updated_at = ?3 AND task_id > ?4)
         ORDER BY updated_at DESC,task_id LIMIT ?5",
    )?;
    let rows = query.query_map(
        rusqlite::params![
            principal,
            user_key,
            cursor.before_ts,
            cursor.before_task_id,
            (DELIVERY_ATTENTION_PAGE_SIZE + 1) as i64,
            target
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
                recovery_hint: None,
                reviewed: row.get(5)?,
                failure: error.unwrap_or_default(),
                delivery_state: status,
            })
        },
    )?;
    rows.collect()
}

// Read-only guidance for a bounded number of already owner-scoped rows.
// Never send a receipt digest to the list, or use the hint to authorize a retry.
fn wechat_hint(view: &Value) -> Option<&'static str> {
    if view["status"] != "failed" {
        return None;
    }
    match view["wechat_context_refreshed"].as_bool()? {
        false => Some("refresh_context"),
        true if view["can_reconcile"] == true
            && view["retryable_count"].as_u64().unwrap_or(0) > 0
            && view["unknown_count"] == 0
            && view["accepted_count"] == 0 =>
        {
            Some("review_retry")
        }
        _ => None,
    }
}

fn scoped_hint(hint: Option<&'static str>, allowed: bool) -> Option<&'static str> {
    hint.map(|value| if allowed { value } else { "result_only" })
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
        let now = crate::now_ts_u64() as i64;
        for item in items
            .iter_mut()
            .filter(|i| {
                !i.reviewed
                    && i.channel == "wechat"
                    && i.provider_rejected
                    && i.delivery_state == "failed"
            })
            .take(4)
        {
            if let Ok(view) = crate::repo::channel_delivery_receipt::reconciliation::inspect(
                &db,
                &item.task_id,
                now,
            ) {
                item.recovery_hint = wechat_hint(&view);
            }
        }
        // Binding lookup also uses the pool. Never hold one connection waiting for another.
        drop(db);
        for item in items.iter_mut().filter(|item| item.recovery_hint.is_some()) {
            item.recovery_hint = scoped_hint(
                item.recovery_hint,
                super::task_delivery::may_offer_reconciliation(&state, &headers, &item.task_id),
            );
        }
        Ok(json!({"schema_version":2,"items":items,"has_more":has_more}))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewChange {
    task_id: String,
    updated_at: i64,
    channel: String,
    action: String,
    provider_rejected: bool,
    reviewed: bool,
}

// Archiving is personal organization. It grants no delivery permission,
// never updates receipts, and must not mask a newer failure.
fn change_review(
    db: &mut rusqlite::Connection,
    principal: &str,
    key: &str,
    request: &ReviewChange,
) -> rusqlite::Result<bool> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(item) = attention_rows(
        &tx,
        principal,
        key,
        &DeliveryAttentionQuery::default(),
        Some(&request.task_id),
    )?
    .pop() else {
        return Ok(false);
    };
    if item.channel != request.channel
        || item.updated_at != request.updated_at
        || item.provider_rejected != request.provider_rejected
        || item.action != request.action
    {
        return Ok(false);
    }
    if request.reviewed {
        tx.execute("INSERT INTO task_delivery_reviews(principal_id,task_id,channel,delivery_ts,failure_code,delivery_state)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(principal_id,task_id) DO UPDATE SET channel=excluded.channel,delivery_ts=excluded.delivery_ts,
             failure_code=excluded.failure_code,delivery_state=excluded.delivery_state",
            rusqlite::params![principal,item.task_id,item.channel,item.updated_at,item.failure,item.delivery_state])?;
        tx.execute("DELETE FROM task_delivery_reviews WHERE principal_id=?1 AND task_id IN
            (SELECT task_id FROM task_delivery_reviews WHERE principal_id=?1 ORDER BY delivery_ts DESC,task_id LIMIT -1 OFFSET 1024)", [principal])?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM task_delivery_reviews WHERE principal_id=?1 AND task_id=?2)",
            (principal,&request.task_id),|r|r.get::<_,bool>(0))? {return Ok(false);}
    } else {
        tx.execute(
            "DELETE FROM task_delivery_reviews WHERE principal_id=?1 AND task_id=?2",
            (principal, &request.task_id),
        )?;
    }
    tx.commit()?;
    Ok(true)
}

async fn review_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ReviewChange>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    let identity = match require_ui_identity(&state, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if input.task_id.trim().is_empty() || input.task_id.len() > 256 || input.updated_at < 0 {
        return crate::api_err(StatusCode::BAD_REQUEST, "delivery_review_invalid");
    }
    match tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let mut db = state.core.db.get()?;
        Ok(change_review(
            &mut db,
            &identity.principal_id,
            &identity.user_key,
            &input,
        )?)
    })
    .await
    {
        Ok(Ok(true)) => crate::api_ok(json!({"saved":true})),
        Ok(Ok(false)) => crate::api_err(StatusCode::CONFLICT, "delivery_review_stale"),
        _ => crate::api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "delivery_review_unavailable",
        ),
    }
}

#[cfg(test)]
mod delivery_attention_tests {
    include!("delivery_attention_tests.rs");
}
