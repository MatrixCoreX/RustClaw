use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::{AppState, ClaimedTask};

const EVENT_SCHEMA_VERSION: u64 = 1;
const EVENT_REPLAY_LIMIT: u64 = 1024;
const EVENT_MAX_BYTES: usize = 64 * 1024;
const NOTIFIER_CAPACITY: usize = 256;
const MAX_NOTIFIER_TASKS: usize = 4096;

const INIT_TASK_EVENT_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS task_event_stream (
    task_id       TEXT NOT NULL,
    seq           INTEGER NOT NULL,
    event_hash    TEXT NOT NULL,
    event_json    TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (task_id, seq),
    UNIQUE (task_id, event_hash)
);
DROP INDEX IF EXISTS idx_task_event_stream_task_seq;
CREATE INDEX IF NOT EXISTS idx_task_event_stream_skill_activity
    ON task_event_stream(
        json_extract(event_json, '$.payload.skill'),
        task_id,
        created_at_ms
    )
    WHERE json_extract(event_json, '$.event_kind') = 'tool_finished';
CREATE TABLE IF NOT EXISTS task_event_archive (
    task_id                TEXT NOT NULL,
    seq                    INTEGER NOT NULL,
    event_hash             TEXT NOT NULL,
    previous_event_hash    TEXT,
    event_json             TEXT NOT NULL,
    payload_schema_version INTEGER NOT NULL,
    redaction_policy       TEXT NOT NULL,
    created_at_ms          INTEGER NOT NULL,
    PRIMARY KEY (task_id, seq),
    UNIQUE (task_id, event_hash)
);
DROP INDEX IF EXISTS idx_task_event_archive_task_seq;
CREATE INDEX IF NOT EXISTS idx_task_event_archive_skill_activity
    ON task_event_archive(
        json_extract(event_json, '$.payload.skill'),
        task_id,
        created_at_ms
    )
    WHERE json_extract(event_json, '$.event_kind') = 'tool_finished';
CREATE TABLE IF NOT EXISTS task_event_snapshots (
    task_id            TEXT NOT NULL,
    snapshot_seq       INTEGER NOT NULL,
    source_seq_start   INTEGER NOT NULL,
    source_seq_end     INTEGER NOT NULL,
    source_event_count INTEGER NOT NULL,
    source_hash        TEXT NOT NULL,
    snapshot_hash      TEXT NOT NULL,
    snapshot_json      TEXT NOT NULL,
    created_at_ms      INTEGER NOT NULL,
    PRIMARY KEY (task_id, snapshot_seq)
);
DROP INDEX IF EXISTS idx_task_event_snapshots_task_seq;
CREATE TABLE IF NOT EXISTS task_event_artifacts (
    task_id       TEXT NOT NULL,
    artifact_id   TEXT NOT NULL,
    payload_json  TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (task_id, artifact_id)
);
"#;

// Keep the broader activity indexes for other readers. These narrower indexes
// let execution-history membership checks avoid loading large event JSON values.
// The predicates must stay identical to the corresponding history SQL terms.
pub(crate) const SKILL_EXECUTION_INDEX_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS idx_task_event_stream_skill_execution
    ON task_event_stream(
        json_extract(event_json, '$.payload.skill'), created_at_ms, task_id
    )
    WHERE json_extract(event_json, '$.event_kind') = 'tool_finished'
      AND COALESCE(json_extract(event_json, '$.payload.requested_action_ref'), '')
          != (json_extract(event_json, '$.payload.skill') || '.capabilities');
CREATE INDEX IF NOT EXISTS idx_task_event_archive_skill_execution
    ON task_event_archive(
        json_extract(event_json, '$.payload.skill'), created_at_ms, task_id
    )
    WHERE json_extract(event_json, '$.event_kind') = 'tool_finished'
      AND COALESCE(json_extract(event_json, '$.payload.requested_action_ref'), '')
          != (json_extract(event_json, '$.payload.skill') || '.capabilities');
"#;

pub(crate) fn ensure_event_schema(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute_batch(INIT_TASK_EVENT_SQL)?;
    crate::task_event_storage_maintenance::ensure_schema(db)?;
    db.execute_batch(SKILL_EXECUTION_INDEX_SQL)
}

#[derive(Clone)]
pub(crate) struct TaskEventNotifier {
    senders: Arc<Mutex<HashMap<String, broadcast::Sender<u64>>>>,
}

impl Default for TaskEventNotifier {
    fn default() -> Self {
        Self {
            senders: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl TaskEventNotifier {
    pub(crate) fn subscribe(&self, task_id: &str) -> broadcast::Receiver<u64> {
        self.sender(task_id).subscribe()
    }

    pub(crate) fn notify(&self, task_id: &str, seq: u64) {
        let _ = self.sender(task_id).send(seq);
    }

    fn sender(&self, task_id: &str) -> broadcast::Sender<u64> {
        let mut senders = self.senders.lock().unwrap();
        if let Some(sender) = senders.get(task_id) {
            return sender.clone();
        }
        if senders.len() >= MAX_NOTIFIER_TASKS {
            let removable = senders
                .iter()
                .find_map(|(id, sender)| (sender.receiver_count() == 0).then(|| id.clone()));
            if let Some(id) = removable {
                senders.remove(&id);
            }
        }
        let (sender, _) = broadcast::channel(NOTIFIER_CAPACITY);
        senders.insert(task_id.to_string(), sender.clone());
        sender
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ReplayBatch {
    pub(crate) events: Vec<Value>,
    pub(crate) cursor_expired: bool,
    pub(crate) archive_recovered: bool,
    pub(crate) replay_source: &'static str,
    pub(crate) oldest_seq: Option<u64>,
    pub(crate) newest_seq: Option<u64>,
    pub(crate) latest_snapshot: Option<Value>,
}

pub(crate) fn publish_event(
    state: &AppState,
    task_id: &str,
    event_kind: &str,
    payload: Value,
) -> anyhow::Result<Option<Value>> {
    publish_event_internal(state, task_id, event_kind, payload, None)
}

pub(crate) fn publish_claimed_event(
    state: &AppState,
    task: &ClaimedTask,
    event_kind: &str,
    payload: Value,
) -> anyhow::Result<Option<Value>> {
    publish_event_internal(state, &task.task_id, event_kind, payload, Some(task))
}

fn publish_event_internal(
    state: &AppState,
    task_id: &str,
    event_kind: &str,
    payload: Value,
    active_claim: Option<&ClaimedTask>,
) -> anyhow::Result<Option<Value>> {
    let _result_write_guard =
        match crate::task_result_retention::write_gate::try_begin_writing(state, task_id) {
            Ok(guard) => guard,
            Err(error) if error.is::<crate::task_result_retention::write_gate::RetiredResult>() => {
                return Ok(None)
            }
            Err(error) => return Err(error),
        };
    if let Some(task) = active_claim {
        if !crate::repo::is_task_claim_active(state, task_id, task.claim_attempt)? {
            let db = state.core.db.get().context("task event claim db pool")?;
            return Err(crate::repo::worker_task_write_rejection(
                &db,
                state,
                task_id,
                task.claim_attempt,
                "publish_claimed_task_event",
                &["running"],
            ));
        }
    }
    let event_kind = normalize_machine_token(event_kind).context("invalid task event kind")?;
    let mut payload = payload;
    let generated_operation_progress = payload
        .as_object()
        .is_some_and(|object| !object.contains_key("operation_progress"));
    crate::long_task_progress::attach_operation_progress_to_event_payload(&mut payload);
    let redacted_fields = redact_event_value(&mut payload, None, 0);
    let timestamp_ms = now_ms();
    let mut context = event_context(&payload);
    context.fill_missing(task_payload_event_context(state, task_id));
    let fingerprint_payload = event_fingerprint_payload(&payload, generated_operation_progress);
    let (payload, artifact_refs) =
        persist_large_payload_if_needed(state, task_id, &event_kind, payload, timestamp_ms)?;
    let fingerprint_source = json!({
        "event_kind": event_kind,
        "payload": fingerprint_payload,
        "thread_id": context.thread_id,
        "session_id": context.session_id,
        "parent_task_id": context.parent_task_id,
        "child_task_id": context.child_task_id,
    });
    let event_hash = value_hash(&fingerprint_source)?;

    let (event, committed_seq) = crate::sqlite_busy_retry::with_sqlite_busy_retry(
        crate::sqlite_busy_retry::SqliteBusyRetryPolicy::default(),
        || {
            let mut db = state.core.db.get().context("task_event_db_pool")?;
            ensure_event_schema(&db)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if crate::task_result_retention::is_retired(state, &tx, task_id)? {
                // A producer may have read the old result before ACK retirement.
                // Do not re-create payloads or replay state after that commit.
                tx.execute(
                    "DELETE FROM task_event_artifacts WHERE task_id=?1",
                    [task_id],
                )?;
                tx.commit()?;
                return Ok((None, None));
            }
            if let Some(task) = active_claim {
                let claim_is_active = tx
                    .query_row(
                        "SELECT 1
                         FROM tasks
                         WHERE task_id = ?1
                           AND status = 'running'
                           AND lease_owner = ?2
                           AND claim_attempt = ?3
                         LIMIT 1",
                        params![task_id, state.worker.worker_id.as_str(), task.claim_attempt],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                if !claim_is_active {
                    return Err(crate::repo::worker_task_write_rejection(
                        &tx,
                        state,
                        task_id,
                        task.claim_attempt,
                        "publish_claimed_task_event",
                        &["running"],
                    ));
                }
            }
            crate::task_event_archive::backfill_hot_suffix(&tx, task_id)?;
            if let Some(existing) = tx
                .query_row(
                    "SELECT event_json, storage_version, storage_blob
                     FROM task_event_archive
                     WHERE task_id = ?1 AND event_hash = ?2",
                    params![task_id, event_hash],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<Vec<u8>>>(2)?,
                        ))
                    },
                )
                .optional()?
            {
                tx.commit()?;
                return Ok((
                    Some(crate::event_json_chunks::read(
                        &db,
                        &existing.0,
                        existing.1,
                        existing.2.as_deref(),
                    )?),
                    None,
                ));
            }
            let seq = tx.query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1
                 FROM task_event_archive
                 WHERE task_id = ?1",
                params![task_id],
                |row| row.get::<_, u64>(0),
            )?;
            let previous_event_hash = crate::task_event_archive::previous_event_hash(&tx, task_id)?;
            let event = json!({
                "schema_version": EVENT_SCHEMA_VERSION,
                "payload_schema_version": EVENT_SCHEMA_VERSION,
                "seq": seq,
                "timestamp_ms": timestamp_ms,
                "task_id": task_id,
                "thread_id": context.thread_id,
                "session_id": context.session_id,
                "parent_task_id": context.parent_task_id,
                "child_task_id": context.child_task_id,
                "event_kind": event_kind,
                "event_type": event_kind,
                "event_hash": event_hash,
                "previous_event_hash": previous_event_hash,
                "payload": payload,
                "redaction": {
                    "applied": redacted_fields > 0,
                    "field_count": redacted_fields,
                },
                "artifact_refs": artifact_refs,
            });
            let serialized = serde_json::to_string(&event)?;
            tx.execute(
                "INSERT INTO task_event_stream(task_id, seq, event_hash, event_json, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![task_id, seq, event_hash, serialized, timestamp_ms],
            )?;
            crate::task_event_archive::insert_event(
                &tx,
                task_id,
                seq,
                &event_hash,
                previous_event_hash.as_deref(),
                &event_kind,
                &serialized,
                timestamp_ms,
            )?;
            tx.execute(
                "DELETE FROM task_event_stream WHERE task_id = ?1 AND seq <= ?2",
                params![task_id, seq.saturating_sub(EVENT_REPLAY_LIMIT)],
            )?;
            tx.commit()?;
            Ok((Some(event), Some(seq)))
        },
    )?;
    if let Some(seq) = committed_seq {
        state.metrics.task_event_notifier.notify(task_id, seq);
    }
    Ok(event)
}

fn event_fingerprint_payload(payload: &Value, generated_operation_progress: bool) -> Value {
    let mut fingerprint_payload = payload.clone();
    if generated_operation_progress {
        if let Some(progress) = fingerprint_payload
            .get_mut("operation_progress")
            .and_then(Value::as_object_mut)
        {
            progress.insert("heartbeat_at".to_string(), Value::Null);
        }
    }
    fingerprint_payload
}

pub(crate) fn replay_events_after(
    state: &AppState,
    task_id: &str,
    cursor: u64,
) -> anyhow::Result<ReplayBatch> {
    let mut db = state.core.db.get().context("task_event_db_pool")?;
    ensure_event_schema(&db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    crate::task_event_archive::backfill_hot_suffix(&tx, task_id)?;
    tx.commit()?;
    let hot_oldest_seq = db.query_row(
        "SELECT MIN(seq) FROM task_event_stream WHERE task_id = ?1",
        params![task_id],
        |row| row.get::<_, Option<u64>>(0),
    )?;
    let archived =
        crate::task_event_archive::replay_after(&db, task_id, cursor, EVENT_REPLAY_LIMIT)?;
    if archived.oldest_seq.is_some() {
        let cursor_expired = archived
            .oldest_seq
            .is_some_and(|oldest| cursor > 0 && cursor < oldest - 1);
        let effective_cursor = if cursor_expired {
            archived.oldest_seq.unwrap_or(1).saturating_sub(1)
        } else {
            cursor
        };
        let archived = if effective_cursor == cursor {
            archived
        } else {
            crate::task_event_archive::replay_after(
                &db,
                task_id,
                effective_cursor,
                EVENT_REPLAY_LIMIT,
            )?
        };
        let archive_recovered = !cursor_expired
            && cursor > 0
            && hot_oldest_seq.is_none_or(|oldest| cursor < oldest.saturating_sub(1));
        return Ok(ReplayBatch {
            events: archived.events,
            cursor_expired,
            archive_recovered,
            replay_source: "archive",
            oldest_seq: archived.oldest_seq,
            newest_seq: archived.newest_seq,
            latest_snapshot: archived.latest_snapshot,
        });
    }
    let (oldest_seq, newest_seq) = db.query_row(
        "SELECT MIN(seq), MAX(seq) FROM task_event_stream WHERE task_id = ?1",
        params![task_id],
        |row| Ok((row.get::<_, Option<u64>>(0)?, row.get::<_, Option<u64>>(1)?)),
    )?;
    let cursor_expired = oldest_seq.is_some_and(|oldest| cursor > 0 && cursor < oldest - 1);
    let effective_cursor = if cursor_expired {
        oldest_seq.unwrap_or(1).saturating_sub(1)
    } else {
        cursor
    };
    let mut statement = db.prepare(
        "SELECT event_json FROM task_event_stream
         WHERE task_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3",
    )?;
    let rows = statement.query_map(
        params![task_id, effective_cursor, EVENT_REPLAY_LIMIT],
        |row| row.get::<_, String>(0),
    )?;
    let mut events = Vec::new();
    for row in rows {
        if let Ok(event) = serde_json::from_str::<Value>(&row?) {
            events.push(event);
        }
    }
    Ok(ReplayBatch {
        events,
        cursor_expired,
        archive_recovered: false,
        replay_source: "hot",
        oldest_seq,
        newest_seq,
        latest_snapshot: None,
    })
}

pub(crate) fn latest_skill_progress_event(
    state: &AppState,
    task_id: &str,
) -> anyhow::Result<Option<Value>> {
    let db = state.core.db.get().context("task progress event db pool")?;
    ensure_event_schema(&db)?;
    let archived = db
        .query_row(
            "SELECT 1 FROM task_event_archive WHERE task_id=?1 LIMIT 1",
            [task_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let (table, version, blob) = if archived {
        ("task_event_archive", "storage_version", "storage_blob")
    } else {
        ("task_event_stream", "0", "NULL")
    };
    let mut statement = db.prepare(&format!(
        "SELECT event_json, {version}, {blob} FROM {table} WHERE task_id = ?1 ORDER BY seq DESC LIMIT ?2"
    ))?;
    let rows = statement.query_map(params![task_id, EVENT_REPLAY_LIMIT], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<Vec<u8>>>(2)?,
        ))
    })?;
    for row in rows {
        let (raw, version, blob) = row?;
        let event = crate::event_json_chunks::read(&db, &raw, version, blob.as_deref())?;
        if event.get("event_type").and_then(Value::as_str) != Some("skill_progress") {
            continue;
        }
        let payload = event.get("payload");
        if payload
            .and_then(|value| value.get("schema_version"))
            .and_then(Value::as_u64)
            != Some(1)
            || payload
                .and_then(|value| value.get("source"))
                .and_then(Value::as_str)
                != Some("skill_progress")
            || payload
                .and_then(|value| value.get("data_only"))
                .and_then(Value::as_bool)
                != Some(true)
        {
            continue;
        }
        return Ok(Some(event));
    }
    Ok(None)
}

pub(crate) fn read_event_artifact(
    state: &AppState,
    task_id: &str,
    artifact_id: &str,
) -> anyhow::Result<Option<Value>> {
    if !valid_artifact_id(artifact_id) {
        return Ok(None);
    }
    let db = state.core.db.get().context("task event artifact db pool")?;
    ensure_event_schema(&db)?;
    let payload = db
        .query_row(
            "SELECT payload_json, storage_version, storage_blob FROM task_event_artifacts
             WHERE task_id = ?1 AND artifact_id = ?2",
            params![task_id, artifact_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                ))
            },
        )
        .optional()?;
    payload
        .map(|(raw, version, blob)| {
            let bytes = crate::event_artifact_delta::decode(
                &db,
                task_id,
                artifact_id,
                &raw,
                version,
                blob.as_deref(),
            )?;
            Ok(serde_json::from_str(&bytes)?)
        })
        .transpose()
}

#[cfg(test)]
pub(crate) fn publish_journal_snapshot(
    state: &AppState,
    journal: &crate::task_journal::TaskJournal,
) -> anyhow::Result<usize> {
    publish_journal_snapshot_internal(state, journal, None)
}

fn publish_claimed_journal_snapshot(
    state: &AppState,
    task: &ClaimedTask,
    journal: &crate::task_journal::TaskJournal,
) -> anyhow::Result<usize> {
    publish_journal_snapshot_internal(state, journal, Some(task))
}

fn publish_journal_snapshot_internal(
    state: &AppState,
    journal: &crate::task_journal::TaskJournal,
    active_claim: Option<&ClaimedTask>,
) -> anyhow::Result<usize> {
    let Some(task_id) = journal.task_id.as_deref() else {
        return Ok(0);
    };
    let mut published = 0;
    for event in journal.event_stream_snapshot() {
        let Some(kind) = event.get("event_type").and_then(Value::as_str) else {
            continue;
        };
        // Historical journals used `task_final` for the end of one agent
        // execution, including executions that handed an async job back to the
        // task runtime. Public task streams reserve `task_final` for the
        // database-backed terminal task projection below.
        let kind = persisted_journal_public_event_kind(kind);
        let payload = event.get("payload").cloned().unwrap_or(Value::Null);
        let before = replay_events_after(state, task_id, 0)?
            .newest_seq
            .unwrap_or(0);
        let result = match active_claim {
            Some(task) => publish_claimed_event(state, task, kind, payload)?,
            None => publish_event(state, task_id, kind, payload)?,
        };
        let after = result
            .as_ref()
            .and_then(|value| value.get("seq"))
            .and_then(Value::as_u64)
            .unwrap_or(before);
        published += usize::from(after > before);
    }
    Ok(published)
}

pub(crate) fn publish_loop_state_snapshot(
    state: &AppState,
    task: &ClaimedTask,
    user_text: &str,
    loop_state: &crate::agent_engine::LoopState,
) {
    let mut journal = crate::task_journal::TaskJournal::for_task(&task.task_id, "ask", user_text);
    journal.rounds = loop_state.round_traces.clone();
    for step in &loop_state.executed_step_results {
        journal.push_step_result(step);
    }
    journal.task_observations = loop_state.task_observations.to_vec();
    journal.task_lifecycle = loop_state.task_lifecycle.clone();
    journal.task_checkpoint = loop_state.task_checkpoint.clone();
    if let Some(contract) = loop_state.output_contract.as_ref() {
        journal.record_output_contract(contract);
    }
    if let Err(error) = publish_claimed_journal_snapshot(state, task, &journal) {
        tracing::warn!(
            "task event snapshot publish failed task_id={} error={}",
            task.task_id,
            crate::truncate_for_log(&error.to_string())
        );
    }
}

fn persisted_journal_public_event_kind(kind: &str) -> &str {
    if kind == "task_final" {
        "agent_execution_final"
    } else {
        kind
    }
}

pub(crate) fn publish_persisted_task_events(state: &AppState, task_id: &str) {
    let Ok(id) = crate::task_read_id::TaskReadId::try_from(task_id.to_string()) else {
        return;
    };
    let Ok(Some((task, _, _))) = crate::repo::get_task_query_record(state, &id) else {
        return;
    };
    let Some(events) = task
        .result_json
        .as_ref()
        .and_then(|value| value.pointer("/task_journal/trace/event_stream"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for event in events {
        let Some(kind) = event.get("event_type").and_then(Value::as_str) else {
            continue;
        };
        let kind = persisted_journal_public_event_kind(kind);
        let payload = event.get("payload").cloned().unwrap_or(Value::Null);
        if let Err(error) = publish_event(state, task_id, kind, payload) {
            tracing::warn!(
                "persisted task event publish failed task_id={} error={}",
                task_id,
                crate::truncate_for_log(&error.to_string())
            );
            break;
        }
    }
}

pub(crate) fn publish_task_status_projection(state: &AppState, task_id: &str) {
    let Ok(id) = crate::task_read_id::TaskReadId::try_from(task_id.to_string()) else {
        return;
    };
    let Ok(Some((task, _, _))) = crate::repo::get_task_query_record(state, &id) else {
        return;
    };
    let status = serde_json::to_value(&task.status).unwrap_or(Value::Null);
    let execution_state = serde_json::to_value(task.execution_state).unwrap_or(Value::Null);
    let payload = json!({
        "status": status,
        "execution_state": execution_state,
        "lifecycle": task.lifecycle,
    });
    if let Err(error) = publish_event(state, task_id, "task_state", payload.clone()) {
        tracing::warn!(
            "task status event publish failed task_id={} error={}",
            task_id,
            crate::truncate_for_log(&error.to_string())
        );
        return;
    }
    let cancellation_settlement_pending =
        matches!(task.status, claw_core::types::TaskStatus::Canceled)
            && crate::task_lifecycle::cancellation_settlement_pending(
                "canceled",
                task.result_json.as_ref(),
            );
    if matches!(
        task.status,
        claw_core::types::TaskStatus::Succeeded
            | claw_core::types::TaskStatus::Failed
            | claw_core::types::TaskStatus::Canceled
            | claw_core::types::TaskStatus::Timeout
    ) && !cancellation_settlement_pending
    {
        let artifacts = crate::task_artifacts::manifests_from_result(task.result_json.as_ref());
        let final_payload = if artifacts.is_empty() {
            payload
        } else {
            let artifact_payload = json!({"artifacts": artifacts});
            let _ = publish_event(state, task_id, "task_artifacts", artifact_payload.clone());
            let mut payload = payload;
            if let (Some(target), Some(source)) =
                (payload.as_object_mut(), artifact_payload.as_object())
            {
                target.extend(source.clone());
            }
            payload
        };
        let _ = publish_event(state, task_id, "task_final", final_payload);
    }
}

#[derive(Clone, Default)]
struct EventContext {
    thread_id: Option<String>,
    session_id: Option<String>,
    parent_task_id: Option<String>,
    child_task_id: Option<String>,
}

impl EventContext {
    fn fill_missing(&mut self, fallback: Self) {
        if self.thread_id.is_none() {
            self.thread_id = fallback.thread_id;
        }
        if self.session_id.is_none() {
            self.session_id = fallback.session_id;
        }
        if self.parent_task_id.is_none() {
            self.parent_task_id = fallback.parent_task_id;
        }
        if self.child_task_id.is_none() {
            self.child_task_id = fallback.child_task_id;
        }
    }
}

fn event_context(payload: &Value) -> EventContext {
    EventContext {
        thread_id: first_string(payload, &["thread_id", "thread_ref"]),
        session_id: first_string(payload, &["session_id", "session_ref"]),
        parent_task_id: first_string(payload, &["parent_task_id", "parent_id"]),
        child_task_id: first_string(payload, &["child_task_id", "child_run_id"]),
    }
}

fn task_payload_event_context(state: &AppState, task_id: &str) -> EventContext {
    let Ok(db) = state.core.db.get() else {
        return EventContext::default();
    };
    let payload = db
        .query_row(
            "SELECT payload_json FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![task_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    payload.as_ref().map(event_context).unwrap_or_default()
}

fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    let object = value.as_object()?;
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .filter(|value| valid_event_context_ref(value))
            .map(str::to_string)
    })
}

fn valid_event_context_ref(value: &str) -> bool {
    value.len() <= 256
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':'))
}

fn persist_large_payload_if_needed(
    state: &AppState,
    task_id: &str,
    event_kind: &str,
    payload: Value,
    timestamp_ms: u64,
) -> anyhow::Result<(Value, Vec<Value>)> {
    let _result_write_guard =
        crate::task_result_retention::write_gate::try_begin_writing(state, task_id)?;
    let serialized = serde_json::to_vec(&payload)?;
    if serialized.len() <= EVENT_MAX_BYTES {
        let artifact_refs = collect_artifact_refs(&payload);
        return Ok((payload, artifact_refs));
    }
    let artifact_id = format!("task_event_payload_{}", bytes_hash(&serialized));
    let stored = crate::event_json_storage::encode(std::str::from_utf8(&serialized)?, false)?;
    let db = state.core.db.get().context("task event artifact db pool")?;
    ensure_event_schema(&db)?;
    let stored = crate::event_artifact_delta::choose(
        &db,
        task_id,
        &artifact_id,
        std::str::from_utf8(&serialized)?,
        stored,
        i64::MAX,
    )?;
    db.execute(
        "INSERT OR IGNORE INTO task_event_artifacts
         (task_id, artifact_id, payload_json, payload_bytes, created_at_ms, storage_version, storage_blob)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            task_id,
            artifact_id,
            stored.json,
            serialized.len() as u64,
            timestamp_ms,
            stored.version,
            stored.blob
        ],
    )?;
    let artifact_ref = json!({
        "artifact_id": artifact_id,
        "kind": "task_event_payload",
        "event_kind": event_kind,
        "payload_bytes": serialized.len(),
    });
    Ok((
        json!({
            "payload_omitted": true,
            "artifact_ref": artifact_ref,
        }),
        vec![artifact_ref],
    ))
}

fn collect_artifact_refs(payload: &Value) -> Vec<Value> {
    let mut refs = Vec::new();
    collect_named_values(payload, "artifact_refs", &mut refs, 0);
    refs.truncate(64);
    refs
}

fn collect_named_values(value: &Value, key: &str, out: &mut Vec<Value>, depth: usize) {
    if depth > 8 || out.len() >= 64 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (name, child) in map {
                if name == key {
                    if let Some(items) = child.as_array() {
                        out.extend(items.iter().take(64 - out.len()).cloned());
                    }
                } else {
                    collect_named_values(child, key, out, depth + 1);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_named_values(item, key, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn redact_event_value(value: &mut Value, parent_key: Option<&str>, depth: usize) -> usize {
    if depth > 16 {
        *value = json!({ "redacted": true, "reason_code": "event_depth_limit" });
        return 1;
    }
    if parent_key.is_some_and(is_sensitive_key) {
        *value = json!({ "redacted": true, "reason_code": "sensitive_field" });
        return 1;
    }
    match value {
        Value::Object(map) => map
            .iter_mut()
            .map(|(key, child)| redact_event_value(child, Some(key), depth + 1))
            .sum(),
        Value::Array(items) => items
            .iter_mut()
            .map(|item| redact_event_value(item, parent_key, depth + 1))
            .sum(),
        Value::String(text) if secret_like_value(text) => {
            *value = json!({ "redacted": true, "reason_code": "secret_like_value" });
            1
        }
        _ => 0,
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key.trim().to_ascii_lowercase().replace('-', "_");
    const EXACT: &[&str] = &[
        "api_key",
        "authorization",
        "cookie",
        "credential",
        "credentials",
        "password",
        "passphrase",
        "private_key",
        "raw_llm_request",
        "raw_llm_response",
        "raw_prompt",
        "raw_request",
        "raw_response",
        "refresh_token",
        "secret",
        "token",
    ];
    EXACT.contains(&normalized.as_str())
        || normalized.ends_with("_api_key")
        || normalized.ends_with("_password")
        || normalized.ends_with("_secret")
        || normalized.ends_with("_token")
}

fn secret_like_value(value: &str) -> bool {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.contains(claw_core::secrets::SECRET_TOKEN_REFERENCE_PREFIX)
        || lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || ["sk-", "tp-", "ghp_", "github_pat_", "xoxb-", "xoxp-"]
            .iter()
            .any(|prefix| lower.starts_with(prefix) && trimmed.len() >= prefix.len() + 12)
}

fn normalize_machine_token(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    (!value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some(value)
}

fn valid_artifact_id(value: &str) -> bool {
    let Some(hash) = value.strip_prefix("task_event_payload_") else {
        return false;
    };
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn value_hash(value: &Value) -> anyhow::Result<String> {
    Ok(bytes_hash(&serde_json::to_vec(value)?))
}

fn bytes_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[cfg(test)]
#[path = "task_event_transport_tests.rs"]
mod tests;
