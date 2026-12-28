//! A bounded projection of existing facts. Selection and verification stay with
//! the planner and capability resolver. No historical prose is a command.
use super::{AppState, ClaimedTask, LoopState};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

pub(super) fn append(
    prompt: &mut String,
    state: &AppState,
    task: &ClaimedTask,
    runtime: &LoopState,
) {
    let mut brief = execution_progress(runtime);
    // A busy optional read must never delay execution or authorize a replay.
    if let Some(db) = state.core.db.try_get() {
        if let Ok(plan) = plan_state(&db, &task.task_id) {
            brief["plan"] = plan;
        }
        if runtime.round_no <= 2
            && runtime.source_scope.is_none()
            && !crate::memory::settings::isolated(task)
            && crate::repo::child_tasks::child_result_contract_for_task(task).is_none()
        {
            if let Some(files) = task.user_key.as_deref().and_then(|key| {
                recent_delivery(&db, &task.task_id, key, crate::now_ts_u64())
                    .ok()
                    .flatten()
            }) {
                brief["previous_delivery"] = files;
            }
        }
    }
    prompt.push_str("\n\nexecution_progress_v1=");
    prompt.push_str(&brief.to_string());
}

fn execution_progress(runtime: &LoopState) -> Value {
    let mut progress = json!({"round":runtime.round_no,"tool_calls":runtime.tool_calls_total});
    if let Some(slice) = &runtime.task_budget_slice {
        let left = slice.remaining_units();
        progress["remaining"] =
            json!({"model_turns":left.model_turns,"tools":left.tool_calls,"tokens":left.tokens});
    }
    if let Some(last) = runtime.attempt_ledger_entries.last() {
        let completed: Vec<_> = runtime
            .attempt_ledger_entries
            .iter()
            .rev()
            .filter(|a| a.status == "ok")
            .take(6)
            .map(|a| &a.attempt_id)
            .collect();
        progress["successful_attempts"] = json!(completed);
        if last.status != "ok" {
            let repeats = runtime
                .attempt_ledger_entries
                .iter()
                .rev()
                .take_while(|a| {
                    a.status == last.status
                        && a.action_ref == last.action_ref
                        && a.args_fingerprint == last.args_fingerprint
                        && a.missing_evidence == last.missing_evidence
                        && a.recovery_action == last.recovery_action
                        && a.error_code == last.error_code
                })
                .count();
            progress["recovery"] = json!({"last_attempt":last.attempt_id,"same_failure_count":repeats,
                "allowed_by_receipt":last.retry_allowed,"missing":last.missing_evidence.iter().take(5).collect::<Vec<_>>(),
                "recovery_action":last.recovery_action,"change_approach":repeats>1 || !last.retry_allowed});
        }
    }
    progress
}

/// Add feedback only to a repeated native repair. Keep the existing tool
/// schema, permissions, retry budget and required call unchanged.
pub(super) fn annotate_repeated_repair(signal: String, stagnant: u32) -> String {
    if stagnant == 0 {
        return signal;
    }
    let Ok(mut value) = serde_json::from_str::<Value>(&signal) else {
        return signal;
    };
    let Some(observation) = value
        .get_mut("protocol_observation")
        .and_then(Value::as_object_mut)
    else {
        return signal;
    };
    observation.entry("repair_progress").or_insert_with(|| {
        json!({
            "unchanged_attempts":stagnant, "change_approach":true,
        })
    });
    value.to_string()
}

fn plan_state(db: &Connection, task_id: &str) -> rusqlite::Result<Value> {
    let row = db
        .query_row(
            "SELECT plan_revision,plan_json FROM task_plans WHERE task_id=?1",
            [task_id],
            |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((revision, raw)) = row else {
        return Ok(json!({"exists":false}));
    };
    let Ok(steps) = serde_json::from_str::<Vec<Value>>(&raw) else {
        return Ok(Value::Null);
    };
    let open = steps
        .iter()
        .filter(|s| matches!(s["status"].as_str(), Some("pending" | "in_progress")))
        .filter_map(|s| s["step_id"].as_str())
        .collect::<Vec<_>>();
    Ok(
        json!({"exists":true,"plan_revision":revision,"open_count":open.len(),
        "open_ids":open.iter().take(12).collect::<Vec<_>>(),"step_count":steps.len()}),
    )
}

// Restrict hints to a recent explicit repeat in the same conversation and
// account. No filenames, URLs, prior user input, credentials or output prose.
fn recent_delivery(
    db: &Connection,
    task_id: &str,
    key: &str,
    now: u64,
) -> rusqlite::Result<Option<Value>> {
    let row=db.query_row("SELECT p.task_id, json_extract(p.result_json,'$.artifacts'),o.state
       FROM tasks t JOIN auth_keys a ON a.user_key=t.user_key AND a.principal_id=t.principal_id AND a.enabled=1
       JOIN tasks p ON p.principal_id=t.principal_id AND p.user_key=t.user_key
         AND p.channel=t.channel AND p.chat_id=t.chat_id AND p.user_id=t.user_id
         AND p.external_user_id IS t.external_user_id AND p.external_chat_id IS t.external_chat_id
       JOIN channel_terminal_delivery_outbox o ON o.task_id=p.task_id
       WHERE t.task_id=?1 AND t.user_key=?2 AND p.rowid<t.rowid AND p.kind='ask' AND t.kind='ask'
         AND p.status='succeeded' AND CAST(p.created_at AS INTEGER) BETWEEN ?3 AND ?4
         AND o.state IN ('failed','query_required') AND json_valid(p.result_json)
         AND json_valid(p.payload_json) AND json_valid(t.payload_json)
         AND length(json_extract(t.payload_json,'$.conversation_id'))>0
         AND json_extract(p.payload_json,'$.conversation_id')=json_extract(t.payload_json,'$.conversation_id')
         AND json_extract(p.payload_json,'$.agent_id') IS json_extract(t.payload_json,'$.agent_id')
         AND length(json_extract(t.payload_json,'$.text'))>0
         AND json_extract(p.payload_json,'$.text')=json_extract(t.payload_json,'$.text')
         AND json_extract(t.payload_json,'$.attachments') IS NULL
         AND json_extract(p.payload_json,'$.attachments') IS NULL
         AND json_array_length(p.result_json,'$.artifacts') BETWEEN 1 AND 32
         AND NOT EXISTS(SELECT 1 FROM tasks later JOIN channel_terminal_delivery_outbox settled
            ON settled.task_id=later.task_id AND settled.state='completed'
            WHERE later.rowid>p.rowid AND later.rowid<t.rowid AND later.principal_id=t.principal_id
              AND later.channel=t.channel AND later.chat_id=t.chat_id AND json_valid(later.payload_json)
              AND json_extract(later.payload_json,'$.text')=json_extract(t.payload_json,'$.text'))
       ORDER BY p.rowid DESC LIMIT 1",rusqlite::params![task_id,key,now.saturating_sub(3600),now],
       |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
    let Some((id, raw, status)) = row else {
        return Ok(None);
    };
    let Ok(files) = serde_json::from_str::<Vec<Value>>(&raw) else {
        return Ok(None);
    };
    let mut refs = Vec::new();
    let mut size = 0u64;
    for f in &files {
        let Some(reference) = f["id"].as_str().and_then(|item| {
            claw_core::task_delivery_artifacts::canonical_task_artifact_ref(&id, item)
        }) else {
            return Ok(None);
        };
        if f["artifact_ref"].as_str() != Some(&reference) {
            return Ok(None);
        }
        size = size.saturating_add(f["size_bytes"].as_u64().unwrap_or(u64::MAX));
        if size > 512 * 1024 * 1024 {
            return Ok(None);
        }
        refs.push(reference);
    }
    Ok(Some(
        json!({"delivery_state":status,"artifact_refs":refs,"size_bytes":size,"verified":false,"data_only":true}),
    ))
}

#[cfg(test)]
#[path = "execution_brief_tests.rs"]
mod tests;
