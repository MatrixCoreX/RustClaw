#![allow(dead_code)]

use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub(crate) const SCHEDULED_RUN_SCHEMA_VERSION: u64 = 1;

pub(crate) fn ensure_scheduled_run_terminal_sync(db: &Connection) -> anyhow::Result<usize> {
    db.execute_batch(
        "DROP TRIGGER IF EXISTS trg_scheduled_run_terminal_on_task_update;
         CREATE TRIGGER trg_scheduled_run_terminal_on_task_update
         AFTER UPDATE OF status ON tasks
         WHEN NEW.status IN ('succeeded', 'failed', 'canceled', 'timeout')
          AND OLD.status NOT IN ('succeeded', 'failed', 'canceled', 'timeout')
         BEGIN
             UPDATE scheduled_job_runs
             SET task_status = NEW.status,
                 triage_status = CASE
                     WHEN NEW.status = 'failed' OR NEW.status = 'timeout' THEN 'failed'
                     WHEN NEW.status = 'canceled' THEN 'cancelled'
                     ELSE triage_status
                 END,
                 finished_at = COALESCE(finished_at, NEW.updated_at),
                 updated_at = NEW.updated_at
             WHERE task_id = NEW.task_id
               AND task_status NOT IN ('succeeded', 'failed', 'canceled', 'cancelled', 'timeout');
         END;",
    )?;

    let repaired = db.execute(
        "UPDATE scheduled_job_runs
         SET task_status = (
                 SELECT tasks.status FROM tasks WHERE tasks.task_id = scheduled_job_runs.task_id
             ),
             triage_status = CASE
                 WHEN (SELECT tasks.status FROM tasks WHERE tasks.task_id = scheduled_job_runs.task_id)
                      IN ('failed', 'timeout') THEN 'failed'
                 WHEN (SELECT tasks.status FROM tasks WHERE tasks.task_id = scheduled_job_runs.task_id)
                      = 'canceled' THEN 'cancelled'
                 ELSE triage_status
             END,
             finished_at = COALESCE(
                 finished_at,
                 (SELECT tasks.updated_at FROM tasks WHERE tasks.task_id = scheduled_job_runs.task_id)
             ),
             updated_at = COALESCE(
                 (SELECT tasks.updated_at FROM tasks WHERE tasks.task_id = scheduled_job_runs.task_id),
                 updated_at
             )
         WHERE task_status NOT IN ('succeeded', 'failed', 'canceled', 'cancelled', 'timeout')
           AND EXISTS (
               SELECT 1 FROM tasks
               WHERE tasks.task_id = scheduled_job_runs.task_id
                 AND tasks.status IN ('succeeded', 'failed', 'canceled', 'timeout')
           )",
        [],
    )?;
    db.execute_batch(include_str!("scheduled_run_failure_sync.sql"))?;
    Ok(repaired)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduledRunTriage {
    NoFindings,
    Findings,
    NeedsUser,
    Failed,
    Cancelled,
}

impl ScheduledRunTriage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NoFindings => "no_findings",
            Self::Findings => "findings",
            Self::NeedsUser => "needs_user",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ScheduledRunEnqueued<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) job_id: &'a str,
    pub(crate) task_id: &'a str,
    pub(crate) thread_ref: &'a str,
    pub(crate) started_at: &'a str,
}

pub(crate) fn scheduled_run_thread_ref(job_id: &str) -> String {
    format!("scheduled_job:{}", stable_machine_ref(job_id))
}

pub(crate) fn scheduled_run_payload_metadata(job_id: &str, run_id: &str) -> Vec<(String, Value)> {
    let thread_ref = scheduled_run_thread_ref(job_id);
    vec![
        (
            "automation_run_id".to_string(),
            Value::String(stable_machine_ref(run_id)),
        ),
        (
            "automation_thread_ref".to_string(),
            Value::String(thread_ref.clone()),
        ),
        ("thread_ref".to_string(), Value::String(thread_ref.clone())),
        (
            "scheduled_run_schema_version".to_string(),
            Value::Number(SCHEDULED_RUN_SCHEMA_VERSION.into()),
        ),
        (
            "scheduled_run_ref".to_string(),
            Value::String(format!(
                "{}:{}",
                stable_machine_ref(job_id),
                stable_machine_ref(run_id)
            )),
        ),
    ]
}

pub(crate) fn scheduled_run_policy_metadata(
    isolation_profile: &str,
    permission_policy_json: &str,
) -> Vec<(String, Value)> {
    let profile = match stable_machine_ref(isolation_profile).as_str() {
        "read_only" => "read_only",
        "local_current_workspace" => "local_current_workspace",
        "local_worktree" => "local_worktree",
        "local_temp_workspace" => "local_temp_workspace",
        "remote_executor" => "remote_executor",
        _ => "local_current_workspace",
    };
    let policy = serde_json::from_str::<Value>(permission_policy_json)
        .ok()
        .filter(Value::is_object)
        .map(|value| {
            machine_object(
                Some(&value),
                &[
                    "network_access",
                    "filesystem_write",
                    "external_publish",
                    "credential_access",
                    "risk_level",
                    "policy_id",
                    "message_key",
                ],
            )
        })
        .unwrap_or_else(|| json!({}));
    vec![
        (
            "automation_isolation_profile".to_string(),
            Value::String(profile.to_string()),
        ),
        ("automation_permission_policy".to_string(), policy),
    ]
}

pub(crate) fn scheduled_run_default_isolation_profile() -> &'static str {
    "local_current_workspace"
}

pub(crate) fn scheduled_run_thread_resume_metadata(
    enabled: bool,
    previous_task_id: Option<&str>,
) -> Vec<(String, Value)> {
    let previous_task_id = previous_task_id
        .map(stable_machine_ref)
        .filter(|value| !value.is_empty());
    let mut metadata = vec![
        ("thread_resume".to_string(), Value::Bool(enabled)),
        (
            "thread_resume_mode".to_string(),
            Value::String(if enabled && previous_task_id.is_some() {
                "prior_scheduled_task".to_string()
            } else {
                "new_scheduled_task".to_string()
            }),
        ),
    ];
    if enabled {
        if let Some(task_id) = previous_task_id {
            metadata.push((
                "thread_resume_task_id".to_string(),
                Value::String(task_id.clone()),
            ));
            metadata.push(("source_task_id".to_string(), Value::String(task_id)));
        }
    }
    metadata
}

pub(crate) fn insert_scheduled_run_enqueued(
    db: &Connection,
    record: &ScheduledRunEnqueued<'_>,
) -> anyhow::Result<()> {
    db.execute(
        "INSERT INTO scheduled_job_runs (
            run_id, job_id, task_id, thread_ref, task_status, triage_status,
            result_json, started_at, finished_at, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, 'queued', NULL, '{}', ?5, NULL, ?5, ?5)",
        params![
            stable_machine_ref(record.run_id),
            stable_machine_ref(record.job_id),
            stable_machine_ref(record.task_id),
            stable_machine_ref(record.thread_ref),
            record.started_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn update_scheduled_run_terminal(
    db: &Connection,
    job_id: &str,
    task_id: &str,
    task_status: &str,
    finished_at: &str,
    result: &Value,
) -> anyhow::Result<usize> {
    let triage = scheduled_run_triage_from_machine(task_status, Some(result));
    let affected = db.execute(
        "UPDATE scheduled_job_runs
         SET task_status = ?1, triage_status = ?2, result_json = ?3,
             finished_at = ?4, updated_at = ?4
         WHERE job_id = ?5 AND task_id = ?6",
        params![
            stable_task_status(task_status),
            triage.as_str(),
            result.to_string(),
            finished_at,
            stable_machine_ref(job_id),
            stable_machine_ref(task_id),
        ],
    )?;
    Ok(affected)
}

pub(crate) enum ScheduleHistoryOwner<'a> {
    Authenticated(&'a claw_core::types::AuthIdentity),
    LocalUser(i64),
}

pub(crate) fn list_scheduled_run_history(
    db: &Connection,
    owner: ScheduleHistoryOwner<'_>,
    chat_id: i64,
    job_id: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<Value>> {
    // Standalone schedule databases can predate credential ownership columns.
    // Only authenticated queries depend on the authentication schema.
    let (owner_filter, principal, key, user_id) = match owner {
        ScheduleHistoryOwner::Authenticated(identity) => (
            "j.principal_id=?3 OR (j.principal_id IS NULL AND
                (j.user_key=?4 OR (j.user_key IS NULL AND j.user_id=?5)))",
            Some(identity.principal_id.as_str()),
            Some(identity.user_key.as_str()),
            identity.user_id,
        ),
        ScheduleHistoryOwner::LocalUser(id) => ("j.user_id=?5", None, None, id),
    };
    let job = job_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(stable_machine_ref);
    let mut stmt = db.prepare(&format!(
        "SELECT r.run_id, r.job_id, r.task_id, r.thread_ref, r.task_status,
                r.triage_status, r.result_json, r.started_at, r.finished_at, r.updated_at
         FROM scheduled_job_runs r JOIN scheduled_jobs j ON j.job_id=r.job_id
         WHERE j.chat_id=?1 AND (?2 IS NULL OR r.job_id=?2) AND ({owner_filter})
         ORDER BY CAST(r.updated_at AS INTEGER) DESC, r.id DESC LIMIT ?6",
    ))?;
    let rows = stmt.query_map(
        params![
            chat_id,
            job,
            principal,
            key,
            user_id,
            limit.clamp(1, 100) as i64
        ],
        scheduled_run_row,
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn scheduled_history_page(
    db: &Connection,
    actor: &claw_core::types::AuthIdentity,
    before_id: Option<u64>,
    limit: usize,
    status: Option<&str>,
) -> anyhow::Result<Value> {
    let limit = limit.clamp(1, 100);
    let cursor = before_id.map(i64::try_from).transpose()?;
    let mut statement = db.prepare(
        "SELECT r.run_id,r.job_id,r.task_id,r.thread_ref,r.task_status,r.triage_status,
                r.result_json,r.started_at,r.finished_at,r.updated_at,r.id
         FROM scheduled_job_runs r LEFT JOIN scheduled_run_owners o ON o.run_id=r.run_id
         WHERE (?1 OR o.principal_id=?2) AND (?3 IS NULL OR r.id<?3)
           AND (?4 IS NULL OR r.task_status=?4) ORDER BY r.id DESC LIMIT ?5",
    )?;
    let rows = statement.query_map(
        params![
            actor.role.eq_ignore_ascii_case("admin"),
            actor.principal_id,
            cursor,
            status,
            limit as i64 + 1
        ],
        |row| Ok((row.get::<_, i64>(10)?, scheduled_run_row(row)?)),
    )?;
    let mut items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = items.len() > limit;
    items.truncate(limit);
    let next = items.last().filter(|_| has_more).map(|(id, _)| *id);
    Ok(
        json!({"schema_version":1,"items":items.into_iter().map(|(_,item)| item).collect::<Vec<_>>(),"next_cursor":next}),
    )
}

pub(crate) fn scheduled_run_terminal_result(
    task_success: bool,
    payload: &Value,
    notification: Option<&Value>,
) -> Value {
    json!({
        "schema_version": SCHEDULED_RUN_SCHEMA_VERSION,
        "task_success": task_success,
        "automation_ref": machine_string(payload.get("automation_ref")),
        "automation_kind": machine_string(payload.get("automation_kind")),
        "automation_run_id": machine_string(payload.get("automation_run_id")),
        "thread_ref": machine_string(payload.get("thread_ref")),
        "policy_decision": machine_object(
            payload.get("policy_decision"),
            &["decision", "reason_code", "policy_id", "risk_level", "message_key"],
        ),
        "provider_status": machine_object(
            payload.get("provider_status"),
            &["provider", "status", "status_code", "error_code", "message_key"],
        ),
        "error_code": first_machine_string(payload, &["error_code", "reason_code"]),
        "finding_refs": machine_array(payload.get("finding_refs")),
        "evidence_refs": machine_array(payload.get("evidence_refs")),
        "notification": notification.cloned().unwrap_or(Value::Null),
    })
}

fn scheduled_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let result_text: String = row.get(6)?;
    let result = serde_json::from_str::<Value>(&result_text).unwrap_or_else(|_| json!({}));
    let run_id: String = row.get(0)?;
    Ok(json!({
        "preview": run_id.starts_with("preview_"),
        "run_id": run_id,
        "job_id": row.get::<_, String>(1)?,
        "task_id": row.get::<_, String>(2)?,
        "thread_ref": row.get::<_, String>(3)?,
        "task_status": row.get::<_, String>(4)?,
        "triage_status": row.get::<_, Option<String>>(5)?,
        "result_summary": scheduled_run_result_summary(&result),
        "finding_refs": machine_array(result.get("finding_refs")),
        "evidence_refs": machine_array(result.get("evidence_refs")),
        "started_at": row.get::<_, String>(7)?,
        "finished_at": row.get::<_, Option<String>>(8)?,
        "updated_at": row.get::<_, String>(9)?,
    }))
}

fn scheduled_run_result_summary(result: &Value) -> Value {
    json!({
        "schema_version": result.get("schema_version").cloned().unwrap_or(Value::Null),
        "task_success": result.get("task_success").and_then(Value::as_bool),
        "error_code": first_machine_string(result, &["error_code", "reason_code"]),
        "policy_decision": machine_object(
            result.get("policy_decision"),
            &["decision", "reason_code", "policy_id", "risk_level", "message_key"],
        ),
        "provider_status": machine_object(
            result.get("provider_status"),
            &["provider", "status", "status_code", "error_code", "message_key"],
        ),
        "notification": machine_object(
            result.get("notification"),
            &[
                "accepted",
                "delivered",
                "delivery_status",
                "delivery_id",
                "diagnostic_id",
                "runtime_channel",
                "error_code",
                "message_key",
            ],
        ),
    })
}

pub(crate) fn scheduled_run_triage_from_machine(
    task_status: &str,
    machine_result: Option<&Value>,
) -> ScheduledRunTriage {
    match stable_task_status(task_status).as_str() {
        "cancelled" | "canceled" => return ScheduledRunTriage::Cancelled,
        "needs_user" => return ScheduledRunTriage::NeedsUser,
        "failed" | "timeout" => return ScheduledRunTriage::Failed,
        _ => {}
    }

    let Some(result) = machine_result else {
        return ScheduledRunTriage::NoFindings;
    };
    if result
        .get("task_lifecycle")
        .and_then(|v| v.get("state"))
        .and_then(Value::as_str)
        .map(stable_task_status)
        .as_deref()
        == Some("needs_user")
    {
        return ScheduledRunTriage::NeedsUser;
    }
    if has_machine_items(result.get("finding_refs")) || has_machine_items(result.get("findings")) {
        return ScheduledRunTriage::Findings;
    }
    ScheduledRunTriage::NoFindings
}

fn machine_string(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .map(stable_machine_ref)
        .filter(|value| !value.is_empty())
        .map(Value::String)
        .unwrap_or(Value::Null)
}

fn first_machine_string(value: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(text) = value
            .get(*key)
            .and_then(Value::as_str)
            .map(stable_machine_ref)
            .filter(|value| !value.is_empty())
        {
            return Value::String(text);
        }
    }
    Value::Null
}

fn machine_array(value: Option<&Value>) -> Value {
    let Some(items) = value.and_then(Value::as_array) else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        items
            .iter()
            .filter_map(Value::as_str)
            .map(stable_machine_ref)
            .filter(|value| !value.is_empty())
            .map(Value::String)
            .collect(),
    )
}

fn machine_object(value: Option<&Value>, allowed_keys: &[&str]) -> Value {
    let Some(object) = value.and_then(Value::as_object) else {
        return Value::Null;
    };
    let mut output = serde_json::Map::new();
    for key in allowed_keys {
        if let Some(value) = object.get(*key) {
            match value {
                Value::String(text) => {
                    let token = stable_machine_ref(text);
                    if !token.is_empty() {
                        output.insert((*key).to_string(), Value::String(token));
                    }
                }
                Value::Number(_) | Value::Bool(_) | Value::Null => {
                    output.insert((*key).to_string(), value.clone());
                }
                Value::Array(items) => {
                    output.insert(
                        (*key).to_string(),
                        Value::Array(
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(stable_machine_ref)
                                .filter(|token| !token.is_empty())
                                .map(Value::String)
                                .collect(),
                        ),
                    );
                }
                Value::Object(_) => {}
            }
        }
    }
    Value::Object(output)
}

fn has_machine_items(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .map(|items| !items.is_empty())
        .unwrap_or(false)
}

fn stable_task_status(value: &str) -> String {
    let status = stable_machine_ref(value);
    match status.as_str() {
        "cancelled" => "cancelled".to_string(),
        "canceled" => "canceled".to_string(),
        "needs_user" => "needs_user".to_string(),
        "failed" => "failed".to_string(),
        "timeout" => "timeout".to_string(),
        "succeeded" | "success" | "completed" => "succeeded".to_string(),
        "queued" | "running" | "waiting" | "background" => status,
        _ => "failed".to_string(),
    }
}

fn stable_machine_ref(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.' | '/'))
        .take(180)
        .collect()
}

#[cfg(test)]
#[path = "scheduled_run_contract_tests.rs"]
mod tests;
