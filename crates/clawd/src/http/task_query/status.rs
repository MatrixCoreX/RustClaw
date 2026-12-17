use super::*;

const STATUS_QUERY: &str = r#"
WITH active AS (
    SELECT status, user_key, channel, CAST(updated_at AS INTEGER) AS updated_at,
           CASE WHEN json_valid(result_json) THEN result_json ELSE '{}' END AS result
    FROM tasks WHERE task_id = ?1
), lifecycle AS (
    SELECT status, user_key, channel, updated_at,
           coalesce(json_extract(result, '$.task_lifecycle.state'),
                    json_extract(result, '$.task_journal.summary.task_lifecycle.state')) AS state,
           coalesce(json_extract(result, '$.task_lifecycle.can_poll'),
                    json_extract(result, '$.task_journal.summary.task_lifecycle.can_poll')) AS can_poll,
           coalesce(json_extract(result, '$.task_lifecycle.can_cancel'),
                    json_extract(result, '$.task_journal.summary.task_lifecycle.can_cancel')) AS can_cancel,
           coalesce(json_extract(result, '$.task_lifecycle.next_check_after'),
                    json_extract(result, '$.task_journal.summary.task_lifecycle.next_check_after')) AS next_check
    FROM active
)
SELECT status, user_key, channel, updated_at, substr(state, 1, 96),
       can_poll IN (0, 1) AND can_poll = 1, can_cancel IN (0, 1) AND can_cancel = 1,
       CAST(next_check AS INTEGER)
FROM lifecycle
"#;

pub(super) fn get(
    state: &AppState,
    headers: &HeaderMap,
    task_id: &crate::task_read_id::TaskReadId,
) -> (StatusCode, Json<ApiResponse<TaskQueryResponse>>) {
    use rusqlite::OptionalExtension;

    let loaded = state.core.db.get().ok().and_then(|db| {
        db.query_row(STATUS_QUERY, [task_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<bool>>(5)?,
                row.get::<_, Option<bool>>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ))
        })
        .optional()
        .ok()
    });
    let Some(loaded) = loaded else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, "task_status_unavailable");
    };
    let Some((db_status, owner, channel, updated_at, state_token, can_poll, can_cancel, next)) =
        loaded
    else {
        return api_err(StatusCode::NOT_FOUND, "Task not found");
    };
    match check_task_view_access(
        state,
        owner.as_deref(),
        &channel,
        auth_key_from_headers(headers),
    ) {
        Ok(()) => {}
        Err(TaskViewerAccessError::AuthLookup(_)) => {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, "Auth lookup failed");
        }
        Err(TaskViewerAccessError::TaskOwnerMismatch) => {
            return api_err(StatusCode::UNAUTHORIZED, "task_owner_mismatch");
        }
        Err(TaskViewerAccessError::InvalidUserKey) => {
            return api_err(StatusCode::UNAUTHORIZED, "auth_key_invalid");
        }
    }
    let result = state_token.map(|token| {
        let mut lifecycle = serde_json::Map::from_iter([("state".into(), json!(token))]);
        if let Some(value) = can_poll {
            lifecycle.insert("can_poll".into(), json!(value));
        }
        if let Some(value) = can_cancel {
            lifecycle.insert("can_cancel".into(), json!(value));
        }
        if let Some(value) = next {
            lifecycle.insert("next_check_after".into(), json!(value));
        }
        json!({"task_lifecycle": lifecycle})
    });
    let lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(
        &db_status,
        result.as_ref(),
        updated_at,
    );
    api_ok(TaskQueryResponse {
        task_id: task_id.to_string(),
        status: crate::parse_task_status(&db_status),
        execution_state: Some(crate::task_lifecycle::task_execution_state_from_lifecycle(
            &lifecycle,
        )),
        goal: None,
        task_plan: None,
        skill_progress: None,
        result_json: None,
        error_text: None,
        lifecycle: Some(lifecycle),
    })
}
