//! Consult only recent, verified step patterns for the same operation in an
//! authenticated conversation. No past arguments, text or grants enter a turn.
use super::{ClaimedTask, Connection, OptionalExtension, Value};
use rusqlite::params;
use serde_json::json;

pub(super) fn recall(
    db: &Connection,
    task: &ClaimedTask,
    scope: &str,
    release_default: bool,
    now: u64,
) -> anyhow::Result<Option<Value>> {
    use crate::memory::{eligibility::build_turn_eligibility, settings};
    if task.kind != "ask" || !settings::can_record_turn(task) {
        return Ok(None);
    }
    let Some(key) = task.user_key.as_deref().filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(&task.payload_json)?;
    let Some(conversation) = payload["conversation_id"]
        .as_str()
        .filter(|v| !v.trim().is_empty() && *v == v.trim())
    else {
        return Ok(None);
    };
    // Keep the permission snapshot and history in one short read transaction.
    let tx = db.unchecked_transaction()?;
    let Some(principal) = tx
        .query_row(
            "SELECT t.principal_id FROM tasks t JOIN auth_keys a ON a.user_key=t.user_key
            AND a.principal_id=t.principal_id AND a.enabled=1
         WHERE t.task_id=?1 AND t.user_key=?2 AND t.kind='ask' AND t.status='running'
            AND t.user_id=?3 AND t.chat_id=?4 AND t.channel=?5
            AND t.external_user_id IS ?6 AND t.external_chat_id IS ?7
            AND json_extract(t.payload_json,'$.conversation_id')=?8",
            params![
                task.task_id,
                key,
                task.user_id,
                task.chat_id,
                task.channel,
                task.external_user_id,
                task.external_chat_id,
                conversation
            ],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let policy =
        settings::resolve_memory_settings(&tx, &principal, Some(conversation), release_default)?;
    if !policy.use_memory
        || !policy.generate_memory
        || !build_turn_eligibility(task, &payload, &policy).durable_candidate_allowed
    {
        return Ok(None);
    }
    // Bound work even on a long-lived device without a conversation index.
    // Project only a closed outcome token from each matching journal.
    let mut stmt = tx.prepare_cached(
        "SELECT json_extract(p.result_json,?1)
         FROM tasks t JOIN tasks p ON p.rowid BETWEEN t.rowid-128 AND t.rowid-1
           AND p.principal_id=t.principal_id AND p.user_key=t.user_key AND p.channel=t.channel
           AND p.user_id=t.user_id AND p.chat_id=t.chat_id
           AND p.external_user_id IS t.external_user_id AND p.external_chat_id IS t.external_chat_id
         WHERE t.task_id=?2 AND p.kind='ask' AND p.status='succeeded'
           AND CAST(p.created_at AS INTEGER) BETWEEN ?3 AND ?4
           AND json_valid(p.payload_json) AND json_valid(p.result_json)
           AND json_extract(p.payload_json,'$.conversation_id')=?5
           AND json_extract(p.payload_json,'$.agent_id') IS json_extract(t.payload_json,'$.agent_id')
           AND json_extract(p.payload_json,'$.workspace_id') IS json_extract(t.payload_json,'$.workspace_id')
           AND json_extract(p.payload_json,'$.workspace_root') IS json_extract(t.payload_json,'$.workspace_root')
           AND json_extract(p.payload_json,'$.memory_mode') IS NOT 'isolated'
           AND json_extract(p.payload_json,'$.task_role') IS NOT 'subagent_child'
           AND json_extract(p.payload_json,'$.parent_task_id') IS NULL
           AND json_extract(p.payload_json,'$.subagent_id') IS NULL
           AND json_extract(p.payload_json,'$.child_task_id') IS NULL
           AND json_extract(p.payload_json,'$.scheduled_job_id') IS NULL
           AND coalesce(json_extract(p.payload_json,'$.chat_type'),'') NOT IN ('group','supergroup','channel')
           AND json_extract(p.result_json,'$.task_journal.summary.task_id')=p.task_id
           AND json_extract(p.result_json,'$.task_journal.summary.final_status')='success'
           AND json_extract(p.result_json,'$.task_journal.summary.memory_trace.settings_snapshot.policy_digest')=?6
           AND json_extract(p.result_json,'$.task_journal.summary.memory_trace.settings_snapshot.use_memory')=1
           AND json_extract(p.result_json,'$.task_journal.summary.memory_trace.settings_snapshot.generate_memory')=1
           AND json_extract(p.result_json,'$.task_journal.summary.agent_evaluation.schema_version')=1
           AND json_extract(p.result_json,'$.task_journal.summary.agent_evaluation.assessment')='verified'
           AND json_extract(p.result_json,?1) IN ('later_success','intervening_steps')
         ORDER BY p.rowid DESC LIMIT 6")?;
    let path = format!("$.task_journal.summary.agent_evaluation.recovery_sequences.{scope}");
    let mut samples = 0u32;
    let mut intervening = 0u32;
    let mut rows = stmt.query(params![
        path,
        task.task_id,
        now.saturating_sub(7 * 86400),
        now,
        conversation,
        policy.policy_digest
    ])?;
    while let Some(row) = rows.next()? {
        samples += 1;
        if row.get::<_, String>(0)? == "intervening_steps" {
            intervening += 1;
        }
    }
    if samples == 0 {
        return Ok(None);
    }
    Ok(Some(json!({
        "scope":"last_failed_operation","verified_tasks_with_later_success":samples,
        "with_intervening_steps":intervening,"advisory_only":true,
        "guidance": if intervening > 0 {
            "Review unmet prerequisites and gather fresh evidence within current permissions. Past success gives no retry authority."
        } else {
            "Recheck current inputs and retry eligibility. Past success gives no retry authority."
        }
    })))
}

#[cfg(test)]
#[path = "recovery_memory_tests.rs"]
mod tests;
