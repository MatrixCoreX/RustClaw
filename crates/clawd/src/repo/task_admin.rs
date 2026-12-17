use std::collections::HashSet;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};

use crate::{now_ts, AppState};

#[path = "task_cancel_graph.rs"]
mod graph_cancellation;

const TASK_CANCELLED_SOURCE: &str = "task_admin_cancel";
const TASK_CANCELLED_MESSAGE_KEY: &str = "clawd.task.cancelled";
const CHILD_TASK_PARENT_CANCELLED_REASON: &str = "parent_cancelled";
const CHILD_TASK_PARENT_CANCELLED_MESSAGE_KEY: &str = "clawd.task.parent_cancelled";
const TASK_CONTROL_SOURCE: &str = "task_control";
const TASK_CONTROL_KIND_PAUSE: &str = "pause";
const TASK_CONTROL_KIND_RESUME: &str = "resume";
const TASK_CONTROL_STATUS_PENDING: &str = "pending";
const TASK_PAUSED_MESSAGE_KEY: &str = "clawd.task.pause_requested";
const TASK_RESUMED_MESSAGE_KEY: &str = "clawd.task.resume_requested";
const TASK_CANCEL_ACCEPTED_MESSAGE_KEY: &str = "channel.control.cancel_accepted";
const TASK_CANCEL_REQUESTED_MESSAGE_KEY: &str = "channel.control.cancel_requested";
const TASK_CANCEL_SETTLED_MESSAGE_KEY: &str = "channel.control.cancel_settled";
const MAX_RESUME_USER_MESSAGE_CHARS: usize = 8_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskAdminTarget {
    pub(crate) task_id: String,
    pub(crate) user_id: i64,
    pub(crate) chat_id: i64,
    pub(crate) user_key: Option<String>,
    pub(crate) channel: String,
    pub(crate) status: String,
}

struct CancelTaskRecord {
    task_id: String,
    result_json: Option<String>,
}

struct CancelSettlementOutcome {
    settled: bool,
    reply_item: Option<super::conversation_reply_items::ConversationReplyItem>,
}

impl CancelSettlementOutcome {
    fn pending() -> Self {
        Self {
            settled: false,
            reply_item: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TaskControlUpdate {
    pub(crate) task_id: String,
    pub(crate) checkpoint_id: String,
    pub(crate) lifecycle: Value,
    pub(crate) control_seq: Option<i64>,
    pub(crate) control_status: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TaskResumeControlInput {
    pub(crate) task_id: String,
    pub(crate) checkpoint_id: Option<String>,
    pub(crate) resume_trigger: crate::task_lifecycle::ResumeTrigger,
    pub(crate) resume_reason: Option<String>,
    pub(crate) user_message: Option<String>,
    pub(crate) new_constraints: Option<Value>,
}

pub(crate) fn cancel_tasks_for_user_chat(
    state: &AppState,
    user_id: i64,
    chat_id: i64,
    exclude_task_id: Option<&str>,
) -> anyhow::Result<i64> {
    cancel_tasks_for_user_chat_scope(state, user_id, chat_id, None, exclude_task_id)
}

pub(crate) fn cancel_tasks_for_session(
    state: &AppState,
    anchor: &TaskAdminTarget,
) -> anyhow::Result<i64> {
    cancel_tasks_for_user_chat_scope(
        state,
        anchor.user_id,
        anchor.chat_id,
        Some(&anchor.channel),
        Some(&anchor.task_id),
    )
}

fn cancel_tasks_for_user_chat_scope(
    state: &AppState,
    user_id: i64,
    chat_id: i64,
    channel: Option<&str>,
    exclude_task_id: Option<&str>,
) -> anyhow::Result<i64> {
    let now = now_ts();
    let mut db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let exclude_task_id = normalized_optional_task_id(exclude_task_id);
    let records = {
        let mut stmt = db.prepare(
            "SELECT task_id, result_json
             FROM tasks
             WHERE user_id = ?1
               AND chat_id = ?2
               AND status IN ('queued', 'running')
               AND (?3 IS NULL OR task_id <> ?3)
               AND (?4 IS NULL OR channel = ?4)",
        )?;
        let records = stmt
            .query_map(
                params![user_id, chat_id, exclude_task_id.as_deref(), channel],
                |row| {
                    Ok(CancelTaskRecord {
                        task_id: row.get(0)?,
                        result_json: row.get(1)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        records
    };
    let (affected, reply_items) = cancel_task_records(state, &mut db, records, &now)?;
    drop(db);
    publish_control_reply_items(state, reply_items);
    Ok(affected)
}

pub(crate) fn cancel_one_task_for_user_chat(
    state: &AppState,
    user_id: i64,
    chat_id: i64,
    task_id: &str,
) -> anyhow::Result<i64> {
    let now = now_ts();
    let mut db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let records = {
        let mut stmt = db.prepare(
            "SELECT task_id, result_json
             FROM tasks
             WHERE user_id = ?1
               AND chat_id = ?2
               AND task_id = ?3
               AND status IN ('queued', 'running')",
        )?;
        let records = stmt
            .query_map(params![user_id, chat_id, task_id], |row| {
                Ok(CancelTaskRecord {
                    task_id: row.get(0)?,
                    result_json: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        records
    };
    let (affected, reply_items) = cancel_task_records(state, &mut db, records, &now)?;
    drop(db);
    publish_control_reply_items(state, reply_items);
    Ok(affected)
}

pub(crate) fn get_task_admin_target(
    state: &AppState,
    task_id: &str,
) -> anyhow::Result<Option<TaskAdminTarget>> {
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let mut stmt = db.prepare(
        "SELECT task_id, user_id, chat_id, user_key, channel, status
         FROM tasks
         WHERE task_id = ?1
         LIMIT 1",
    )?;
    let target = stmt
        .query_row(params![task_id], |row| {
            Ok(TaskAdminTarget {
                task_id: row.get(0)?,
                user_id: row.get(1)?,
                chat_id: row.get(2)?,
                user_key: row.get(3)?,
                channel: row.get(4)?,
                status: row.get(5)?,
            })
        })
        .optional()?;
    Ok(target)
}

pub(crate) fn cancel_task_by_id(state: &AppState, task_id: &str) -> anyhow::Result<i64> {
    let now = now_ts();
    let mut db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let records = {
        let mut stmt = db.prepare(
            "SELECT task_id, result_json
             FROM tasks
             WHERE task_id = ?1
               AND status IN ('queued', 'running')",
        )?;
        let records = stmt
            .query_map(params![task_id], |row| {
                Ok(CancelTaskRecord {
                    task_id: row.get(0)?,
                    result_json: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        records
    };
    let (affected, reply_items) = cancel_task_records(state, &mut db, records, &now)?;
    drop(db);
    publish_control_reply_items(state, reply_items);
    if affected > 0 {
        state.worker.supervision.saved_workflow_wakeup.notify_one();
        let _ = super::child_tasks::refresh_stored_child_terminal_projection(state, task_id)?;
    }
    Ok(affected)
}

pub(crate) fn cancel_child_tasks_for_parent(
    state: &AppState,
    parent_task_id: &str,
) -> anyhow::Result<Value> {
    let child_task_ids = {
        let db = state
            .core
            .db
            .get()
            .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
        super::child_task_graph::active_child_task_ids(&db, parent_task_id)?
    };
    let mut cancelled = 0_i64;
    for child_task_id in &child_task_ids {
        cancelled = cancelled.saturating_add(cancel_task_by_id(state, child_task_id)?);
    }
    let _ = super::child_tasks::refresh_parent_child_task_merge(state, parent_task_id)?;
    let graph = {
        let db = state
            .core
            .db
            .get()
            .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
        super::child_task_graph::graph_snapshot(&db, parent_task_id)?
    };
    Ok(json!({
        "schema_version": crate::child_task_contract::CHILD_TASK_SCHEMA_VERSION,
        "status": "child_stop_all_applied",
        "parent_task_id": parent_task_id,
        "target_child_count": child_task_ids.len(),
        "cancelled_child_count": cancelled,
        "already_stopped_count": child_task_ids.len().saturating_sub(cancelled as usize),
        "child_task_ids": child_task_ids,
        "child_task_graph": graph,
    }))
}

pub(crate) fn close_child_task_thread(
    state: &AppState,
    parent_task_id: &str,
    child_task_id: &str,
) -> anyhow::Result<Option<Value>> {
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let now = now_ts();
    let graph =
        super::child_task_graph::close_child_thread(&db, parent_task_id, child_task_id, &now)?;
    Ok(graph.map(|graph| {
        json!({
            "schema_version": crate::child_task_contract::CHILD_TASK_SCHEMA_VERSION,
            "status": "child_thread_closed",
            "parent_task_id": parent_task_id,
            "child_task_id": child_task_id,
            "closed_at": now,
            "child_task_graph": graph,
        })
    }))
}

pub(crate) fn resume_task_with_input(
    state: &AppState,
    input: TaskResumeControlInput,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    if input
        .user_message
        .as_deref()
        .is_some_and(|value| value.trim().chars().count() > MAX_RESUME_USER_MESSAGE_CHARS)
    {
        anyhow::bail!("resume_user_message_too_large");
    }
    let now_ts = crate::now_ts_u64() as i64;
    let update = update_paused_checkpoint_schedule(
        state,
        &input.task_id,
        now_ts,
        Some(now_ts),
        TASK_RESUMED_MESSAGE_KEY,
        Some(&input),
    )?;
    if update.is_some() {
        let steering = {
            let db = state
                .core
                .db
                .get()
                .map_err(|error| anyhow::anyhow!("db pool: {error}"))?;
            super::child_task_graph::record_child_graph_steering(
                &db,
                &input.task_id,
                input.checkpoint_id.as_deref(),
                input.resume_trigger.status_code(),
                input.user_message.as_deref(),
                input.new_constraints.as_ref(),
                &now_ts.to_string(),
            )?
        };
        if let Some(directive) = steering.as_ref() {
            publish_child_steering_event(state, directive);
        }
    }
    Ok(update)
}

fn publish_child_steering_event(state: &AppState, directive: &Value) {
    let payload = child_steering_event_payload(directive);
    let Some(parent_task_id) = payload
        .get("parent_task_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    else {
        return;
    };
    let Some(child_task_id) = payload
        .get("child_task_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    else {
        return;
    };
    let _ = crate::task_event_transport::publish_event(
        state,
        &parent_task_id,
        "subagent_steering",
        payload.clone(),
    );
    let _ = crate::task_event_transport::publish_event(
        state,
        &child_task_id,
        "subagent_steering",
        payload,
    );
}

fn child_steering_event_payload(directive: &Value) -> Value {
    json!({
        "schema_version": 1,
        "directive": "steer_child",
        "parent_task_id": directive.get("parent_task_id").and_then(Value::as_str),
        "child_task_id": directive.get("child_task_id").and_then(Value::as_str),
        "steering_version": directive.get("steering_version").and_then(Value::as_u64),
        "checkpoint_id": directive.get("checkpoint_id").and_then(Value::as_str),
        "resume_trigger": directive.get("resume_trigger").and_then(Value::as_str),
        "has_user_message": directive.get("user_message").is_some_and(|value| !value.is_null()),
        "has_new_constraints": directive.get("new_constraints").is_some_and(|value| !value.is_null()),
    })
}

#[cfg(test)]
pub(crate) fn pause_task_by_id(
    state: &AppState,
    task_id: &str,
    pause_seconds: u64,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    pause_task_by_id_with_control(state, task_id, Some(pause_seconds), None, None)
}

#[cfg(test)]
pub(crate) fn pause_task_until_resumed(
    state: &AppState,
    task_id: &str,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    pause_task_by_id_with_control(state, task_id, None, None, None)
}

pub(crate) fn pause_task_by_id_with_control(
    state: &AppState,
    task_id: &str,
    pause_seconds: Option<u64>,
    expected_control_seq: Option<i64>,
    idempotency_key: Option<&str>,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    let now_ts = crate::now_ts_u64() as i64;
    let pause_seconds = pause_seconds.map(|seconds| seconds.clamp(1, 604_800) as i64);
    let resume_after = pause_seconds.map(|seconds| now_ts.saturating_add(seconds));
    let resume_policy = if pause_seconds.is_some() {
        "scheduled"
    } else {
        "manual"
    };
    let directive = super::task_control_mailbox::enqueue_task_control(
        state,
        super::task_control_mailbox::EnqueueTaskControl {
            task_id: task_id.to_string(),
            action: TASK_CONTROL_KIND_PAUSE.to_string(),
            issued_by: "task_control_api".to_string(),
            payload: json!({
                "resume_policy": resume_policy,
                "pause_seconds": pause_seconds,
                "resume_after": resume_after,
            }),
            idempotency_key: idempotency_key.map(ToOwned::to_owned).or_else(|| {
                Some(format!(
                    "pause:{task_id}:{now_ts}:{resume_policy}:{}",
                    pause_seconds.unwrap_or_default()
                ))
            }),
            expected_control_seq,
        },
    )?;
    let Some(directive) = directive else {
        return Ok(None);
    };
    if let Some(mut update) = update_paused_checkpoint_schedule(
        state,
        task_id,
        now_ts,
        resume_after,
        TASK_PAUSED_MESSAGE_KEY,
        None,
    )? {
        let _ = super::task_control_mailbox::apply_task_control_directive(
            state,
            task_id,
            directive.control_seq,
            "pause_checkpoint_rescheduled",
        )?;
        update.control_seq = Some(directive.control_seq);
        update.control_status = "applied".to_string();
        return Ok(Some(update));
    }
    mark_running_task_pause_requested(state, task_id, &directive, pause_seconds, resume_after)
}

pub(crate) fn steer_task_by_id(
    state: &AppState,
    task_id: &str,
    user_message: Option<&str>,
    new_constraints: Option<&Value>,
    expected_control_seq: Option<i64>,
    idempotency_key: Option<&str>,
) -> anyhow::Result<Option<super::task_control_mailbox::TaskControlDirective>> {
    if user_message
        .is_some_and(|message| message.trim().chars().count() > MAX_RESUME_USER_MESSAGE_CHARS)
    {
        anyhow::bail!("task_steering_message_too_large");
    }
    let payload = json!({
        "user_message": user_message.map(str::trim).filter(|value| !value.is_empty()),
        "new_constraints": new_constraints,
    });
    super::task_control_mailbox::enqueue_task_control(
        state,
        super::task_control_mailbox::EnqueueTaskControl {
            task_id: task_id.to_string(),
            action: "steer".to_string(),
            issued_by: "task_control_api".to_string(),
            payload,
            idempotency_key: idempotency_key.map(ToOwned::to_owned),
            expected_control_seq,
        },
    )
}

fn mark_running_task_pause_requested(
    state: &AppState,
    task_id: &str,
    directive: &super::task_control_mailbox::TaskControlDirective,
    pause_seconds: Option<i64>,
    resume_after: Option<i64>,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    let db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("db pool: {error}"))?;
    let row = db
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id = ?1 AND status = 'running' LIMIT 1",
            params![task_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    let Some(raw_result) = row else {
        return Ok(None);
    };
    let mut result = raw_result
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut lifecycle = json!({
        "schema_version": 1,
        "state": "pause_requested",
        "source": TASK_CONTROL_SOURCE,
        "message_key": TASK_PAUSED_MESSAGE_KEY,
        "can_cancel": true,
        "can_pause": false,
        "requested_at": directive.issued_at,
        "resume_policy": if pause_seconds.is_some() { "scheduled" } else { "manual" },
        "manual_resume_required": pause_seconds.is_none(),
        "pause_seconds": pause_seconds,
        "resume_after": resume_after,
        "control_request": {
            "schema_version": 1,
            "kind": TASK_CONTROL_KIND_PAUSE,
            "status": TASK_CONTROL_STATUS_PENDING,
            "control_seq": directive.control_seq,
            "control_id": directive.control_id,
            "payload_digest": directive.payload_digest,
        }
    });
    if let Some(object) = lifecycle.as_object_mut() {
        object.retain(|_, value| !value.is_null());
    }
    result["task_lifecycle"] = lifecycle.clone();
    let changed = db.execute(
        "UPDATE tasks SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status = 'running'
           AND COALESCE(result_json, '') = COALESCE(?4, '')",
        params![task_id, result.to_string(), now_ts(), raw_result],
    )?;
    Ok((changed == 1).then(|| TaskControlUpdate {
        task_id: task_id.to_string(),
        checkpoint_id: String::new(),
        lifecycle,
        control_seq: Some(directive.control_seq),
        control_status: "pending".to_string(),
    }))
}

fn cancel_task_records(
    state: &AppState,
    db: &mut Connection,
    records: Vec<CancelTaskRecord>,
    now: &str,
) -> anyhow::Result<(
    i64,
    Vec<super::conversation_reply_items::ConversationReplyItem>,
)> {
    crate::repo::conversation_inputs::ensure_conversation_input_schema(db)?;
    super::conversation_reply_items::ensure_conversation_reply_item_schema(db)?;
    let mut visited = HashSet::new();
    let mut reply_items = Vec::new();
    let reason = crate::task_lifecycle::TerminalFailureReason::UserCancelled.status_code();
    let affected = cancel_task_records_with_reason(
        state,
        db,
        records,
        now,
        reason,
        TASK_CANCELLED_MESSAGE_KEY,
        &mut visited,
        &mut reply_items,
    )?;
    Ok((affected, reply_items))
}

fn cancel_task_records_with_reason(
    state: &AppState,
    db: &mut Connection,
    records: Vec<CancelTaskRecord>,
    now: &str,
    reason: &str,
    message_key: &str,
    visited: &mut HashSet<String>,
    reply_items: &mut Vec<super::conversation_reply_items::ConversationReplyItem>,
) -> anyhow::Result<i64> {
    let now_ts = now.parse::<i64>().unwrap_or_default();
    let mut affected = 0_i64;
    let mut child_task_ids = Vec::new();
    for record in records {
        if !visited.insert(record.task_id.clone()) {
            continue;
        }
        append_child_task_ids_from_result(record.result_json.as_deref(), &mut child_task_ids);
        let cancel_adapter_result = cancel_adapter_result_from_task_result(
            record.result_json.as_deref(),
            now_ts,
            state.skill_rt.cmd_terminate_grace_seconds,
        );
        let result_json = cancelled_task_result_json(
            record.result_json.as_deref(),
            reason,
            now_ts,
            cancel_adapter_result.as_ref(),
            message_key,
        );
        let (count, mut persisted_items) = {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let count = tx.execute(
                "UPDATE tasks
                 SET status = 'canceled',
                     error_text = ?1,
                     result_json = ?2,
                     updated_at = ?3
                 WHERE task_id = ?4
                   AND status IN ('queued', 'running')",
                params![reason, result_json.to_string(), now, record.task_id],
            )?;
            let mut persisted_items = Vec::new();
            if count > 0 {
                child_task_ids.extend(graph_cancellation::unfinished_child_task_ids(
                    &tx,
                    &record.task_id,
                )?);
                crate::repo::conversation_inputs::defer_pending_conversation_inputs_for_cancel_in_db(
                    &tx,
                    &record.task_id,
                )?;
                let parent_graph_cancelled = super::child_task_graph::mark_parent_graph_cancelled(
                    &tx,
                    &record.task_id,
                    now,
                )?;
                if !parent_graph_cancelled {
                    let _ = super::child_task_graph::record_child_graph_task_terminal(
                        &tx,
                        &record.task_id,
                        "canceled",
                        now,
                    )?;
                }
                for (stage, message_key, deliver_to_channel) in [
                    ("accepted", TASK_CANCEL_ACCEPTED_MESSAGE_KEY, false),
                    ("stop_requested", TASK_CANCEL_REQUESTED_MESSAGE_KEY, true),
                ] {
                    if let Some(persisted) = super::conversation_reply_items::persist_control_status_reply_item_if_owned_in_db(
                        &tx,
                        &record.task_id,
                        stage,
                        message_key,
                        &std::collections::BTreeMap::new(),
                        deliver_to_channel,
                    )? {
                        if persisted.inserted {
                            persisted_items.push(persisted.item);
                        }
                    }
                }
            }
            tx.commit()?;
            (count, persisted_items)
        };
        affected += count as i64;
        if count > 0 {
            reply_items.append(&mut persisted_items);
            crate::conversation_input_event_transport::notify(state);
            state.worker.cancel_active_task(&record.task_id);
            if let Some(item) =
                settle_cancelled_task_if_ready_in_db(state, db, &record.task_id, now_ts)?.reply_item
            {
                reply_items.push(item);
            }
        }
    }
    let child_records = cancellable_child_task_records(db, &child_task_ids, visited)?;
    if !child_records.is_empty() {
        affected += cancel_task_records_with_reason(
            state,
            db,
            child_records,
            now,
            CHILD_TASK_PARENT_CANCELLED_REASON,
            CHILD_TASK_PARENT_CANCELLED_MESSAGE_KEY,
            visited,
            reply_items,
        )?;
    }
    Ok(affected)
}

fn publish_control_reply_items(
    state: &AppState,
    items: Vec<super::conversation_reply_items::ConversationReplyItem>,
) {
    for item in items {
        super::conversation_reply_items::publish_conversation_reply_item_event(state, &item);
        if item.lifecycle_stage == "settled" {
            crate::task_event_transport::publish_task_status_projection(state, &item.task_id);
        }
    }
}

pub(crate) fn reconcile_cancelled_task_settlements(
    state: &AppState,
    limit: usize,
) -> anyhow::Result<usize> {
    let mut db = state
        .core
        .db
        .get()
        .map_err(|error| anyhow::anyhow!("db pool: {error}"))?;
    let task_ids = {
        let mut statement = db.prepare(
            "SELECT task_id FROM tasks
             WHERE status = 'canceled'
               AND json_valid(result_json)
               AND json_extract(result_json, '$.task_lifecycle.state') = 'cancel_requested'
             ORDER BY updated_at ASC LIMIT ?1",
        )?;
        let rows = statement
            .query_map(params![limit.clamp(1, 256)], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let now_ts = crate::now_ts_u64() as i64;
    let mut settled_count = 0usize;
    let mut settled_items = Vec::new();
    for task_id in task_ids {
        let outcome = settle_cancelled_task_if_ready_in_db(state, &mut db, &task_id, now_ts)?;
        settled_count += usize::from(outcome.settled);
        if let Some(item) = outcome.reply_item {
            settled_items.push(item);
        }
    }
    drop(db);
    publish_control_reply_items(state, settled_items);
    Ok(settled_count)
}

fn settle_cancelled_task_if_ready_in_db(
    state: &AppState,
    db: &rusqlite::Connection,
    task_id: &str,
    now_ts: i64,
) -> anyhow::Result<CancelSettlementOutcome> {
    if state.worker.task_runtime_is_registered(task_id) {
        return Ok(CancelSettlementOutcome::pending());
    }
    let raw_result = db
        .query_row(
            "SELECT result_json FROM tasks
             WHERE task_id = ?1 AND status = 'canceled' LIMIT 1",
            params![task_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let Some(raw_result) = raw_result else {
        return Ok(CancelSettlementOutcome::pending());
    };
    let mut result = serde_json::from_str::<Value>(&raw_result).unwrap_or_else(|_| json!({}));
    if result
        .pointer("/task_lifecycle/state")
        .and_then(Value::as_str)
        != Some("cancel_requested")
        || !cancel_adapter_has_settled(&result)
    {
        return Ok(CancelSettlementOutcome::pending());
    }
    if let Some(lifecycle) = result
        .get_mut("task_lifecycle")
        .and_then(Value::as_object_mut)
    {
        lifecycle.insert("state".to_string(), json!("cancelled"));
        lifecycle.insert("settled_at".to_string(), json!(now_ts));
        lifecycle.insert("message_key".to_string(), json!(TASK_CANCELLED_MESSAGE_KEY));
    }
    let changed = db.execute(
        "UPDATE tasks SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status = 'canceled' AND result_json = ?4",
        params![task_id, result.to_string(), now_ts.to_string(), raw_result],
    )?;
    if changed != 1 {
        return Ok(CancelSettlementOutcome::pending());
    }
    match super::conversation_reply_items::persist_control_status_reply_item_if_owned_in_db(
        db,
        task_id,
        "settled",
        TASK_CANCEL_SETTLED_MESSAGE_KEY,
        &std::collections::BTreeMap::new(),
        false,
    ) {
        Ok(Some(persisted)) => Ok(CancelSettlementOutcome {
            settled: true,
            reply_item: persisted.inserted.then_some(persisted.item),
        }),
        Ok(None) => Ok(CancelSettlementOutcome {
            settled: true,
            reply_item: None,
        }),
        Err(error) => Err(error),
    }
}

fn cancel_adapter_has_settled(result: &Value) -> bool {
    let Some(adapter) = result.get("cancel_adapter_result") else {
        return true;
    };
    let status = adapter
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match adapter.get("adapter_kind").and_then(Value::as_str) {
        Some("local_process_poll") => match status {
            "already_terminal" | "accepted" | "already_requested" => adapter
                .get("job_dir")
                .and_then(Value::as_str)
                .map(Path::new)
                .is_some_and(local_process_cancel_has_settled),
            _ => false,
        },
        Some(_) => false,
        None => false,
    }
}

fn local_process_cancel_has_settled(job_dir: &Path) -> bool {
    let Some(pid) = crate::local_process_job::read_pid(job_dir) else {
        return false;
    };
    crate::local_process_job::process_identity_state(job_dir, pid).alive() == Some(false)
}

fn cancellable_child_task_records(
    db: &Connection,
    child_task_ids: &[String],
    visited: &HashSet<String>,
) -> anyhow::Result<Vec<CancelTaskRecord>> {
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    let mut stmt = db.prepare(
        "SELECT task_id, result_json
         FROM tasks
         WHERE task_id = ?1
           AND status IN ('queued', 'running')",
    )?;
    for child_task_id in child_task_ids {
        if visited.contains(child_task_id) || !seen.insert(child_task_id.clone()) {
            continue;
        }
        let record = stmt
            .query_row(params![child_task_id], |row| {
                Ok(CancelTaskRecord {
                    task_id: row.get(0)?,
                    result_json: row.get(1)?,
                })
            })
            .optional()?;
        if let Some(record) = record {
            records.push(record);
        }
    }
    Ok(records)
}

fn append_child_task_ids_from_result(raw_result_json: Option<&str>, output: &mut Vec<String>) {
    let Some(value) = raw_result_json.and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    else {
        return;
    };
    append_child_task_ids_from_value(&value, output, 0);
}

fn append_child_task_ids_from_value(value: &Value, output: &mut Vec<String>, depth: usize) {
    if depth > 8 || output.len() >= 128 {
        return;
    }
    match value {
        Value::Object(map) => {
            if let Some(child_task_id) = map
                .get("child_task_id")
                .and_then(Value::as_str)
                .and_then(machine_child_task_id)
            {
                output.push(child_task_id);
            }
            if let Some(items) = map.get("child_task_ids").and_then(Value::as_array) {
                for item in items.iter().take(128usize.saturating_sub(output.len())) {
                    if let Some(child_task_id) = item.as_str().and_then(machine_child_task_id) {
                        output.push(child_task_id);
                    }
                }
            }
            for value in map.values() {
                append_child_task_ids_from_value(value, output, depth + 1);
            }
        }
        Value::Array(items) => {
            for item in items {
                append_child_task_ids_from_value(item, output, depth + 1);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn machine_child_task_id(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 160
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.'))
    {
        return None;
    }
    Some(value.to_string())
}

fn cancelled_task_result_json(
    raw_result_json: Option<&str>,
    reason: &str,
    now_ts: i64,
    cancel_adapter_result: Option<&Value>,
    message_key: &str,
) -> Value {
    let mut result = raw_result_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = result.as_object_mut() {
        obj.insert("status_code".to_string(), json!(reason));
        obj.insert("error_code".to_string(), json!(reason));
        obj.insert("terminal_reason".to_string(), json!(reason));
        obj.insert("message_key".to_string(), json!(message_key));
        obj.insert(
            "task_lifecycle".to_string(),
            json!({
                "schema_version": 1,
                "state": "cancel_requested",
                "source": TASK_CANCELLED_SOURCE,
                "terminal_reason": reason,
                "cancel_source": reason,
                "message_key": message_key,
                "cancel_adapter_kind": cancel_adapter_result
                    .and_then(|value| value.get("adapter_kind"))
                    .and_then(Value::as_str),
                "can_cancel": false,
                "cancelled_at": now_ts,
            }),
        );
        if let Some(cancel_adapter_result) = cancel_adapter_result.cloned() {
            obj.insert(
                "cancel_adapter_result".to_string(),
                cancel_adapter_result.clone(),
            );
            if let Some(lifecycle) = obj.get_mut("task_lifecycle").and_then(Value::as_object_mut) {
                lifecycle.insert("cancel_adapter_result".to_string(), cancel_adapter_result);
            }
        }
    }
    result
}

pub(crate) fn parent_terminal_child_cancel_result(
    raw_result_json: Option<&str>,
    child_projection: &Value,
    reason: &str,
    now_ts: i64,
    terminate_grace_seconds: u64,
    runtime_registered: bool,
) -> Value {
    let cancel_adapter_result =
        cancel_adapter_result_from_task_result(raw_result_json, now_ts, terminate_grace_seconds);
    let mut result = cancelled_task_result_json(
        raw_result_json,
        reason,
        now_ts,
        cancel_adapter_result.as_ref(),
        CHILD_TASK_PARENT_CANCELLED_MESSAGE_KEY,
    );
    if let (Some(result), Some(projection)) = (result.as_object_mut(), child_projection.as_object())
    {
        for (key, value) in projection {
            result.insert(key.clone(), value.clone());
        }
        if let Some(lifecycle) = result
            .get_mut("task_lifecycle")
            .and_then(Value::as_object_mut)
        {
            lifecycle.insert("source".to_string(), json!("child_task_graph"));
            lifecycle.insert("parent_terminal_reason".to_string(), json!(reason));
        }
    }
    if !runtime_registered && cancel_adapter_has_settled(&result) {
        if let Some(lifecycle) = result
            .get_mut("task_lifecycle")
            .and_then(Value::as_object_mut)
        {
            lifecycle.insert("state".to_string(), json!("cancelled"));
            lifecycle.insert("settled_at".to_string(), json!(now_ts));
        }
    }
    result
}

fn cancel_adapter_result_from_task_result(
    raw_result_json: Option<&str>,
    now_ts: i64,
    terminate_grace_seconds: u64,
) -> Option<Value> {
    let result = raw_result_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object)?;
    let cancel_ref = task_cancel_ref(&result)?;
    if cancel_ref.starts_with("local_process:") {
        return Some(cancel_local_process_job(
            cancel_ref,
            now_ts,
            terminate_grace_seconds,
        ));
    }
    if provider_cancel_ref_kind(cancel_ref).is_some() {
        return Some(provider_cancel_adapter_required_result(
            &result, cancel_ref, now_ts,
        ));
    }
    None
}

fn task_cancel_ref(result: &Value) -> Option<&str> {
    [
        "/task_checkpoint/pending_async_job/cancel_ref",
        "/task_checkpoint/pending_async_job/cancel_token",
        "/task_lifecycle/cancel_ref",
        "/task_lifecycle/cancel_token",
        "/task_journal/summary/task_checkpoint/pending_async_job/cancel_ref",
        "/task_journal/summary/task_checkpoint/pending_async_job/cancel_token",
        "/task_journal/summary/task_lifecycle/cancel_ref",
        "/task_journal/summary/task_lifecycle/cancel_token",
        "/task_journal/trace/task_checkpoint/pending_async_job/cancel_ref",
        "/task_journal/trace/task_checkpoint/pending_async_job/cancel_token",
        "/task_journal/trace/task_lifecycle/cancel_ref",
        "/task_journal/trace/task_lifecycle/cancel_token",
        "/cancel_ref",
        "/cancel_token",
    ]
    .into_iter()
    .filter_map(|pointer| result.pointer(pointer))
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|value| !value.is_empty())
}

fn provider_cancel_adapter_required_result(result: &Value, cancel_ref: &str, now_ts: i64) -> Value {
    let adapter_kind = task_cancel_adapter_kind(result, cancel_ref);
    let contract = provider_cancel_contract(cancel_ref);
    json!({
        "schema_version": 1,
        "adapter_kind": adapter_kind,
        "status": "requires_provider_adapter",
        "cancel_ref": cancel_ref,
        "cancelled_at": now_ts,
        "message_key": TASK_CANCELLED_MESSAGE_KEY,
        "error_code": "provider_cancel_adapter_missing",
        "provider_cancel_contract": contract,
    })
}

fn task_cancel_adapter_kind(result: &Value, cancel_ref: &str) -> &'static str {
    [
        "/task_checkpoint/pending_async_job/poll_adapter/adapter_kind",
        "/task_checkpoint/pending_async_job/poll_adapter/kind",
        "/task_lifecycle/async_timeout_policy/adapter_kind",
        "/task_lifecycle/poll_adapter_kind",
    ]
    .into_iter()
    .filter_map(|pointer| result.pointer(pointer))
    .filter_map(Value::as_str)
    .map(str::trim)
    .find_map(known_async_cancel_adapter_kind)
    .or_else(|| inferred_cancel_adapter_kind(cancel_ref))
    .unwrap_or("remote_job_poll")
}

fn known_async_cancel_adapter_kind(value: &str) -> Option<&'static str> {
    match value {
        "http_job_poll" => Some("http_job_poll"),
        "mcp_job_poll" => Some("mcp_job_poll"),
        "media_job_poll" => Some("media_job_poll"),
        "browser_job_poll" => Some("browser_job_poll"),
        "remote_job_poll" => Some("remote_job_poll"),
        _ => None,
    }
}

fn inferred_cancel_adapter_kind(cancel_ref: &str) -> Option<&'static str> {
    match provider_cancel_ref_kind(cancel_ref)? {
        "http" => Some("http_job_poll"),
        "mcp" => Some("mcp_job_poll"),
        "media" | "provider" => Some("media_job_poll"),
        "browser" => Some("browser_job_poll"),
        "remote" => Some("remote_job_poll"),
        _ => None,
    }
}

fn provider_cancel_ref_kind(cancel_ref: &str) -> Option<&'static str> {
    let cancel_ref = cancel_ref.trim();
    for (prefix, kind) in [
        ("provider:", "provider"),
        ("http:", "http"),
        ("mcp:", "mcp"),
        ("media:", "media"),
        ("browser:", "browser"),
        ("remote:", "remote"),
    ] {
        if cancel_ref.starts_with(prefix) {
            return Some(kind);
        }
    }
    None
}

fn provider_cancel_contract(cancel_ref: &str) -> Value {
    let kind = provider_cancel_ref_kind(cancel_ref).unwrap_or("unknown");
    let parts = cancel_ref
        .split(':')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1,
        "cancel_ref_kind": kind,
        "action": parts.get(1).copied(),
        "provider": parts.get(2).copied(),
        "job_id": parts.get(3).copied(),
        "required_adapter_fields": ["adapter_kind", "cancel_ref", "job_id"],
    })
}

fn cancel_local_process_job(cancel_ref: &str, now_ts: i64, terminate_grace_seconds: u64) -> Value {
    let Some(job_dir_raw) = cancel_ref.strip_prefix("local_process:").map(str::trim) else {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "failed",
            Some("local_process_cancel_ref_invalid"),
            None,
        );
    };
    if job_dir_raw.is_empty() {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "failed",
            Some("local_process_cancel_ref_invalid"),
            None,
        );
    }
    let job_dir = Path::new(job_dir_raw);
    if !job_dir.is_dir() {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "failed",
            Some("local_process_cancel_job_dir_missing"),
            Some(job_dir),
        );
    }
    if job_dir.join("exit_code").exists() && local_process_cancel_has_settled(job_dir) {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "already_terminal",
            None,
            Some(job_dir),
        );
    }
    if job_dir.join("cancel_requested_at").exists() {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "already_requested",
            None,
            Some(job_dir),
        );
    }
    let pid = match crate::local_process_job::read_pid(job_dir) {
        Some(pid) => pid,
        None => {
            return local_process_cancel_result(
                cancel_ref,
                now_ts,
                "failed",
                Some("local_process_cancel_pid_invalid"),
                Some(job_dir),
            );
        }
    };
    let identity_state = crate::local_process_job::process_identity_state(job_dir, pid);
    if identity_state != crate::local_process_job::ProcessIdentityState::AliveVerified {
        return local_process_cancel_result(
            cancel_ref,
            now_ts,
            "failed",
            Some(match identity_state {
                crate::local_process_job::ProcessIdentityState::IdentityMismatch => {
                    "local_process_cancel_identity_mismatch"
                }
                crate::local_process_job::ProcessIdentityState::Missing => {
                    "local_process_cancel_process_missing"
                }
                _ => "local_process_cancel_identity_unavailable",
            }),
            Some(job_dir),
        );
    }
    let status = crate::local_process_job::terminate_verified_process_group(job_dir, pid, "TERM");
    if status {
        let _ = crate::local_process_job::write_atomic(
            &job_dir.join("terminate_grace_seconds"),
            &terminate_grace_seconds.max(1).to_string(),
        );
        let _ = crate::local_process_job::write_atomic(&job_dir.join("cancel_signal"), "TERM");
        let _ = crate::local_process_job::write_atomic(
            &job_dir.join("cancel_requested_at"),
            &now_ts.to_string(),
        );
        crate::local_process_job::schedule_kill_after_grace(job_dir, pid, terminate_grace_seconds);
    }
    let mut result = local_process_cancel_result(
        cancel_ref,
        now_ts,
        if status { "accepted" } else { "failed" },
        (!status).then_some("local_process_cancel_signal_failed"),
        Some(job_dir),
    );
    if let Some(obj) = result.as_object_mut() {
        obj.insert("pid".to_string(), json!(pid));
        obj.insert("signal".to_string(), json!("TERM"));
        obj.insert("signal_scope".to_string(), json!("process_group_or_pid"));
        obj.insert(
            "terminate_grace_seconds".to_string(),
            json!(terminate_grace_seconds.max(1)),
        );
    }
    result
}

fn local_process_cancel_result(
    cancel_ref: &str,
    now_ts: i64,
    status: &str,
    error_code: Option<&str>,
    job_dir: Option<&Path>,
) -> Value {
    let mut result = json!({
        "schema_version": 1,
        "adapter_kind": "local_process_poll",
        "status": status,
        "cancel_ref": cancel_ref,
        "cancelled_at": now_ts,
        "message_key": TASK_CANCELLED_MESSAGE_KEY,
    });
    if let Some(obj) = result.as_object_mut() {
        if let Some(error_code) = error_code {
            obj.insert("error_code".to_string(), json!(error_code));
        }
        if let Some(job_dir) = job_dir {
            obj.insert(
                "job_dir".to_string(),
                json!(job_dir.to_string_lossy().to_string()),
            );
        }
    }
    result
}

fn update_paused_checkpoint_schedule(
    state: &AppState,
    task_id: &str,
    now_ts: i64,
    next_check_after: Option<i64>,
    message_key: &str,
    resume_input: Option<&TaskResumeControlInput>,
) -> anyhow::Result<Option<TaskControlUpdate>> {
    let task_id = task_id.trim();
    if task_id.is_empty() {
        return Ok(None);
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let raw_result_json = db
        .query_row(
            "SELECT result_json
             FROM tasks
             WHERE task_id = ?1
               AND status = 'running'
             LIMIT 1",
            params![task_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let Some(raw_result_json) = raw_result_json else {
        return Ok(None);
    };
    let mut result_json = match serde_json::from_str::<Value>(&raw_result_json) {
        Ok(value) if value.is_object() => value,
        _ => return Ok(None),
    };
    let readiness = crate::task_lifecycle::paused_checkpoint_resume_readiness(&result_json, now_ts);
    if matches!(
        &readiness,
        crate::task_lifecycle::PausedCheckpointResumeReadiness::NotPaused
            | crate::task_lifecycle::PausedCheckpointResumeReadiness::InvalidPausedCheckpoint
            | crate::task_lifecycle::PausedCheckpointResumeReadiness::MissingTaskCheckpoint { .. }
            | crate::task_lifecycle::PausedCheckpointResumeReadiness::InvalidTaskCheckpoint { .. }
            | crate::task_lifecycle::PausedCheckpointResumeReadiness::CheckpointMismatch { .. }
            | crate::task_lifecycle::PausedCheckpointResumeReadiness::ActiveResumeLease { .. }
    ) {
        return Ok(None);
    }
    let checkpoint_id = match readiness {
        crate::task_lifecycle::PausedCheckpointResumeReadiness::ManualResumeRequired {
            checkpoint_id,
            ..
        }
        | crate::task_lifecycle::PausedCheckpointResumeReadiness::WaitingNotDue {
            checkpoint_id,
            ..
        }
        | crate::task_lifecycle::PausedCheckpointResumeReadiness::Ready { checkpoint_id, .. } => {
            checkpoint_id
        }
        _ => return Ok(None),
    };
    if let Some(expected_checkpoint_id) = resume_input
        .and_then(|input| input.checkpoint_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if expected_checkpoint_id != checkpoint_id {
            return Ok(None);
        }
    }
    if resume_input.is_some()
        && pending_manual_resume_request_without_claim(&result_json, &checkpoint_id)
    {
        return Ok(None);
    }
    let mut lifecycle =
        crate::task_lifecycle::task_query_lifecycle_projection("running", Some(&result_json), None);
    let Some(obj) = lifecycle.as_object_mut() else {
        return Ok(None);
    };
    obj.insert("source".to_string(), json!(TASK_CONTROL_SOURCE));
    if let Some(next_check_after) = next_check_after {
        obj.insert("state".to_string(), json!("waiting"));
        obj.insert("next_check_after".to_string(), json!(next_check_after));
        obj.insert(
            "resume_due".to_string(),
            json!(next_check_after.saturating_sub(now_ts) == 0),
        );
        obj.insert(
            "resume_wait_seconds".to_string(),
            json!(next_check_after.saturating_sub(now_ts).max(0)),
        );
        obj.insert(
            "resume_policy".to_string(),
            json!(if resume_input.is_some() {
                "explicit_resume"
            } else {
                "scheduled"
            }),
        );
        obj.remove("manual_resume_required");
        obj.remove("resume_after");
    } else {
        obj.insert("state".to_string(), json!("needs_user"));
        obj.insert("resume_due".to_string(), json!(false));
        obj.insert("resume_wait_seconds".to_string(), json!(0));
        obj.insert("resume_policy".to_string(), json!("manual"));
        obj.insert("manual_resume_required".to_string(), json!(true));
        obj.remove("next_check_after");
        obj.remove("next_poll_after");
        obj.remove("resume_after");
    }
    obj.insert("message_key".to_string(), json!(message_key));
    obj.insert(
        "control_request".to_string(),
        json!({
            "schema_version": 1,
            "kind": if resume_input.is_some() {
                TASK_CONTROL_KIND_RESUME
            } else {
                TASK_CONTROL_KIND_PAUSE
            },
            "status": TASK_CONTROL_STATUS_PENDING,
            "requested_at": now_ts,
            "trigger": resume_input
                .map(|input| input.resume_trigger.status_code())
                .unwrap_or(crate::task_lifecycle::ResumeTrigger::UserFollowup.status_code()),
            "checkpoint_id": checkpoint_id,
        }),
    );
    if let Some(resume_input) = resume_input {
        obj.insert(
            "resume_input".to_string(),
            task_resume_control_input_json(resume_input, &checkpoint_id),
        );
    }
    result_json["task_lifecycle"] = lifecycle.clone();
    let updated_result_json = result_json.to_string();
    let changed = db.execute(
        "UPDATE tasks
         SET result_json = ?2,
             updated_at = ?3
         WHERE task_id = ?1
           AND status = 'running'
           AND result_json = ?4",
        params![
            task_id,
            updated_result_json,
            now_ts.to_string(),
            raw_result_json
        ],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(TaskControlUpdate {
        task_id: task_id.to_string(),
        checkpoint_id,
        lifecycle,
        control_seq: None,
        control_status: TASK_CONTROL_STATUS_PENDING.to_string(),
    }))
}

fn pending_manual_resume_request_without_claim(result: &Value, checkpoint_id: &str) -> bool {
    let Some(lifecycle) = result.get("task_lifecycle").and_then(Value::as_object) else {
        return false;
    };
    let same_checkpoint = lifecycle
        .get("checkpoint_id")
        .and_then(Value::as_str)
        .map(str::trim)
        == Some(checkpoint_id);
    let control_request = lifecycle.get("control_request").and_then(Value::as_object);
    let pending_resume = control_request
        .and_then(|request| request.get("kind"))
        .and_then(Value::as_str)
        .map(str::trim)
        == Some(TASK_CONTROL_KIND_RESUME)
        && control_request
            .and_then(|request| request.get("status"))
            .and_then(Value::as_str)
            .map(str::trim)
            == Some(TASK_CONTROL_STATUS_PENDING);
    let claim_exists = lifecycle
        .get("resume_claim")
        .and_then(Value::as_object)
        .is_some_and(|claim| {
            claim
                .get("checkpoint_id")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(checkpoint_id)
        });
    same_checkpoint && pending_resume && !claim_exists
}

fn task_resume_control_input_json(input: &TaskResumeControlInput, checkpoint_id: &str) -> Value {
    let mut payload = json!({
        "schema_version": 1,
        "task_id": input.task_id.trim(),
        "checkpoint_id": checkpoint_id,
        "resume_trigger": input.resume_trigger.status_code(),
        "user_message_present": input
            .user_message
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty()),
        "user_message_char_count": input
            .user_message
            .as_deref()
            .map(str::trim)
            .map(|value| value.chars().count())
            .unwrap_or(0),
    });
    if let Some(obj) = payload.as_object_mut() {
        if let Some(reason) = input
            .resume_reason
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            obj.insert("resume_reason".to_string(), json!(reason));
        }
        if let Some(user_message) = input
            .user_message
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            obj.insert("user_message".to_string(), json!(user_message));
        }
        if let Some(constraints) = input.new_constraints.as_ref() {
            obj.insert("new_constraints".to_string(), constraints.clone());
        }
    }
    payload
}

fn normalized_optional_task_id(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
#[path = "task_admin_tests.rs"]
mod tests;
