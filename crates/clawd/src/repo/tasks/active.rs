use rusqlite::params;
use serde_json::Value;

use super::{
    append_checkpoint_resume_directive_lifecycle_fields, append_task_lease_lifecycle_fields,
    normalized_optional_task_id, summarize_active_task_payload,
};
use crate::{now_ts, ActiveTaskItem, AppState};

#[cfg(test)]
const ACTIVE_TASK_INTERNAL_LIMIT: usize = 256;
const ACTIVE_TASK_PAGE_MAX: usize = 256;

pub(crate) struct ActiveTaskPage {
    pub(crate) tasks: Vec<ActiveTaskItem>,
    pub(crate) total: usize,
    pub(crate) running: usize,
    pub(crate) queued: usize,
    pub(crate) limit: usize,
    pub(crate) offset: usize,
    pub(crate) has_more: bool,
}

#[cfg(test)]
pub(crate) fn list_active_tasks_internal(
    state: &AppState,
    user_id: i64,
    chat_id: i64,
    exclude_task_id: Option<&str>,
) -> anyhow::Result<Vec<ActiveTaskItem>> {
    Ok(list_active_tasks_scoped_page_internal(
        state,
        Some(user_id),
        Some(chat_id),
        None,
        exclude_task_id,
        ACTIVE_TASK_INTERNAL_LIMIT,
        0,
    )?
    .tasks)
}

#[cfg(test)]
pub(crate) fn list_active_tasks_for_user_internal(
    state: &AppState,
    user_id: i64,
    exclude_task_id: Option<&str>,
) -> anyhow::Result<Vec<ActiveTaskItem>> {
    Ok(list_active_tasks_scoped_page_internal(
        state,
        Some(user_id),
        None,
        None,
        exclude_task_id,
        ACTIVE_TASK_INTERNAL_LIMIT,
        0,
    )?
    .tasks)
}

#[cfg(test)]
pub(crate) fn list_all_active_tasks_internal(
    state: &AppState,
    exclude_task_id: Option<&str>,
) -> anyhow::Result<Vec<ActiveTaskItem>> {
    Ok(list_active_tasks_scoped_page_internal(
        state,
        None,
        None,
        None,
        exclude_task_id,
        ACTIVE_TASK_INTERNAL_LIMIT,
        0,
    )?
    .tasks)
}

pub(crate) fn list_active_tasks_page_internal(
    state: &AppState,
    user_id: i64,
    chat_id: i64,
    exclude_task_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> anyhow::Result<ActiveTaskPage> {
    list_active_tasks_scoped_page_internal(
        state,
        Some(user_id),
        Some(chat_id),
        None,
        exclude_task_id,
        limit,
        offset,
    )
}

pub(crate) fn list_active_tasks_for_user_page_internal(
    state: &AppState,
    user_id: i64,
    exclude_task_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> anyhow::Result<ActiveTaskPage> {
    list_active_tasks_scoped_page_internal(
        state,
        Some(user_id),
        None,
        None,
        exclude_task_id,
        limit,
        offset,
    )
}

pub(crate) fn list_all_active_tasks_page_internal(
    state: &AppState,
    exclude_task_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> anyhow::Result<ActiveTaskPage> {
    list_active_tasks_scoped_page_internal(state, None, None, None, exclude_task_id, limit, offset)
}

pub(crate) fn list_active_tasks_for_session_page_internal(
    state: &AppState,
    anchor: &crate::TaskAdminTarget,
    limit: usize,
    offset: usize,
) -> anyhow::Result<ActiveTaskPage> {
    list_active_tasks_scoped_page_internal(
        state,
        Some(anchor.user_id),
        Some(anchor.chat_id),
        Some(&anchor.channel),
        Some(&anchor.task_id),
        limit,
        offset,
    )
}

fn list_active_tasks_scoped_page_internal(
    state: &AppState,
    user_id: Option<i64>,
    chat_id: Option<i64>,
    channel: Option<&str>,
    exclude_task_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> anyhow::Result<ActiveTaskPage> {
    let exclude_task_id = normalized_optional_task_id(exclude_task_id);
    let limit = limit.clamp(1, ACTIVE_TASK_PAGE_MAX);
    let offset = offset.min(100_000);
    let now = now_ts().parse::<i64>().unwrap_or_default();
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    // Bind totals and rows to the same snapshot while workers update their state.
    let snapshot = db.unchecked_transaction()?;
    let (running, queued) = snapshot.query_row(
        "SELECT COUNT(CASE WHEN status = 'running' THEN 1 END),
                COUNT(CASE WHEN status = 'queued' THEN 1 END)
         FROM tasks
         WHERE (?1 IS NULL OR user_id = ?1)
           AND (?2 IS NULL OR chat_id = ?2)
           AND status IN ('running', 'queued')
           AND (?3 IS NULL OR task_id <> ?3)
           AND (?4 IS NULL OR channel = ?4)",
        params![user_id, chat_id, exclude_task_id.as_deref(), channel],
        |row| Ok((row.get::<_, usize>(0)?, row.get::<_, usize>(1)?)),
    )?;
    let total = running + queued;
    let mut stmt = snapshot.prepare(
        "SELECT task_id, kind, payload_json, status, result_json,
                CAST(COALESCE(NULLIF(created_at, ''), '0') AS INTEGER) AS created_ts,
                CAST(COALESCE(NULLIF(updated_at, ''), created_at, '0') AS INTEGER) AS updated_ts,
                lease_owner,
                lease_expires_at,
                claim_attempt,
                claimed_at,
                channel,
                user_id,
                external_user_id
         FROM tasks
         WHERE (?1 IS NULL OR user_id = ?1)
           AND (?2 IS NULL OR chat_id = ?2)
           AND status IN ('running', 'queued')
           AND (?3 IS NULL OR task_id <> ?3)
           AND (?4 IS NULL OR channel = ?4)
         ORDER BY CASE status WHEN 'running' THEN 0 ELSE 1 END,
                  created_ts ASC,
                  task_id ASC
         LIMIT ?5 OFFSET ?6",
    )?;
    let rows = stmt.query_map(
        params![
            user_id,
            chat_id,
            exclude_task_id.as_deref(),
            channel,
            limit as i64,
            offset as i64
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, i64>(12)?,
                row.get::<_, Option<String>>(13)?,
            ))
        },
    )?;
    let mut out = Vec::new();
    for (idx, row) in rows.enumerate() {
        let (
            task_id,
            kind,
            payload_json,
            status,
            result_json_str,
            created_ts,
            updated_ts,
            lease_owner,
            lease_expires_at,
            claim_attempt,
            claimed_at,
            channel,
            source_user_id,
            external_user_id,
        ) = row?;
        let ref_ts = if updated_ts > 0 {
            updated_ts
        } else {
            created_ts
        };
        let age_seconds = if ref_ts > 0 { (now - ref_ts).max(0) } else { 0 };
        let summary = summarize_active_task_payload(&kind, &payload_json);
        let result_json = result_json_str
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let mut lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(
            &status,
            result_json.as_ref(),
            (updated_ts > 0).then_some(updated_ts),
        );
        append_task_lease_lifecycle_fields(
            &mut lifecycle,
            lease_owner.as_deref(),
            lease_expires_at,
            claim_attempt,
            claimed_at,
        );
        append_checkpoint_resume_directive_lifecycle_fields(&mut lifecycle, result_json.as_ref());
        let execution_state =
            crate::task_lifecycle::task_execution_state_from_lifecycle(&lifecycle);
        out.push(ActiveTaskItem {
            index: offset + idx + 1,
            task_id,
            kind,
            status,
            execution_state: serde_json::to_value(execution_state)
                .ok()
                .and_then(|value| value.as_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| "failed".to_string()),
            channel,
            source_user_id: source_user_id.to_string(),
            external_user_id: external_user_id.filter(|value| !value.trim().is_empty()),
            summary,
            age_seconds,
            lifecycle: Some(lifecycle),
        });
    }
    drop(stmt);
    snapshot.commit()?;
    Ok(ActiveTaskPage {
        running,
        queued,
        has_more: offset.saturating_add(out.len()) < total,
        tasks: out,
        total,
        limit,
        offset,
    })
}
