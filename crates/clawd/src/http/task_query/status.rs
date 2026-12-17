use super::*;
use claw_core::types::TaskStatus;

const STATUS_QUERY: &str = r#"
WITH active AS (
    SELECT status, user_key, channel, CAST(updated_at AS INTEGER) AS updated_at,
           CASE WHEN json_valid(result_json) THEN result_json ELSE '{}' END AS result
    FROM tasks WHERE task_id = ?1
), lifecycle AS (
    SELECT status, user_key, channel, updated_at,
           CASE WHEN json_type(result, '$.task_lifecycle') = 'object'
                THEN '$.task_lifecycle' ELSE '$.task_journal.summary.task_lifecycle' END AS path,
           result
    FROM active
)
SELECT status, user_key, channel, updated_at,
       json_object(
           'state', substr(json_extract(result,path || '.state'),1,96),
           'can_poll', CASE json_type(result,path || '.can_poll') WHEN 'true' THEN 1 WHEN 'false' THEN 0 END,
           'can_cancel', CASE json_type(result,path || '.can_cancel') WHEN 'true' THEN 1 WHEN 'false' THEN 0 END,
           'next_check_after', CAST(json_extract(result,path || '.next_check_after') AS INTEGER),
           'resume_reason', substr(json_extract(result,path || '.resume_reason'),1,96),
           'waiting_reason_code', substr(json_extract(result,path || '.waiting_reason_code'),1,96),
           'message_key', substr(json_extract(result,path || '.message_key'),1,96))
FROM lifecycle
"#;

pub(super) fn get(
    state: &AppState,
    headers: &HeaderMap,
    task_id: &crate::task_read_id::TaskReadId,
    include_progress: bool,
) -> (StatusCode, Json<ApiResponse<TaskQueryResponse>>) {
    use rusqlite::OptionalExtension;

    let loaded = state.core.db.get().ok().and_then(|db| {
        db.query_row(STATUS_QUERY, [task_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .optional()
        .ok()
    });
    let Some(loaded) = loaded else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, "task_status_unavailable");
    };
    let Some((db_status, owner, channel, updated_at, fields)) = loaded else {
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
    let result = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&fields)
        .ok()
        .filter(|lifecycle| lifecycle["state"].is_string())
        .map(|mut lifecycle| {
            lifecycle.retain(|_, value| !value.is_null());
            for field in ["can_poll", "can_cancel"] {
                if let Some(value) = lifecycle.get_mut(field) {
                    *value = json!(value.as_i64() == Some(1));
                }
            }
            json!({"task_lifecycle": lifecycle})
        });
    let lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(
        &db_status,
        result.as_ref(),
        updated_at,
    );
    let status = crate::parse_task_status(&db_status);
    let task_id = task_id.to_string();
    let (skill_progress, task_plan) =
        if include_progress && matches!(status, TaskStatus::Queued | TaskStatus::Running) {
            let skill_progress =
                crate::task_event_transport::latest_skill_progress_event(state, &task_id)
                    .ok()
                    .flatten();
            let task_plan = skill_progress.as_ref().and_then(|_| {
                crate::repo::task_plan::read_task_plan_query_projection(state, &task_id)
                    .ok()
                    .flatten()
            });
            (skill_progress, task_plan)
        } else {
            (None, None)
        };
    api_ok(TaskQueryResponse {
        task_id,
        status,
        execution_state: Some(crate::task_lifecycle::task_execution_state_from_lifecycle(
            &lifecycle,
        )),
        goal: None,
        task_plan,
        skill_progress,
        result_json: None,
        error_text: None,
        lifecycle: Some(lifecycle),
    })
}
