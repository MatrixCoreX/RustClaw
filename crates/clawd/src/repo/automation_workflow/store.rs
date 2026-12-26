use std::time::Duration;

use anyhow::{anyhow, Result};
use claw_core::types::AuthIdentity;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    step_arguments, validate_capabilities, validate_shape, Definition, ResolvedStep, WorkflowError,
};
use crate::AppState;

#[path = "graph_store.rs"]
mod graph_store;

const MAX_WORKFLOWS: u32 = 64;
const ADVANCE_BATCH: usize = 8;
const RECONCILE_INTERVAL: Duration = Duration::from_secs(10);
const BUSY_RETRY_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))
        .map_err(Into::into)
}

pub(crate) fn save(
    state: &AppState,
    identity: &AuthIdentity,
    id: Option<Uuid>,
    revision: u32,
    definition: Definition,
) -> Result<Value> {
    validate_shape(&definition).map_err(contract_error)?;
    validate_capabilities(state, &definition).map_err(contract_error)?;
    let now = crate::now_ts_u64();
    let next_run = definition
        .interval_minutes
        .map(|minutes| now + u64::from(minutes) * 60);
    let schedule_actor = next_run.map(|_| actor_digest(&identity.user_key));
    let raw = serde_json::to_string(&definition)?;
    let mut db = state.core.db.get()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (id, revision) =
        match id {
            None if revision == 0 => {
                let count: u32 = tx.query_row(
                    "SELECT count(*) FROM saved_workflows WHERE owner=?1",
                    [&identity.principal_id],
                    |row| row.get(0),
                )?;
                if count >= MAX_WORKFLOWS {
                    return Err(anyhow!("workflow_definition_limit"));
                }
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO saved_workflows VALUES (?1,?2,1,?3,?4,?5,?6)",
                    params![
                        id,
                        identity.principal_id,
                        raw,
                        next_run,
                        schedule_actor,
                        now
                    ],
                )?;
                (id, 1)
            }
            Some(id) => {
                let id = id.to_string();
                let changed = tx.execute(
                "UPDATE saved_workflows SET revision=revision+1,definition_json=?4,next_run_at=?5,
                  schedule_actor_digest=?6,updated_at=?7 WHERE id=?1 AND owner=?2 AND revision=?3",
                params![id,identity.principal_id,revision,raw,next_run,schedule_actor,now])?;
                if changed == 0 {
                    load_definition(&tx, &identity.principal_id, &id)?;
                    return Err(anyhow!("workflow_revision_conflict"));
                }
                (id, revision.saturating_add(1))
            }
            _ => return Err(anyhow!("workflow_revision_conflict")),
        };
    tx.commit()?;
    state.worker.supervision.saved_workflow_wakeup.notify_one();
    Ok(json!({"id":id,"revision":revision,"definition":definition,"next_run_at":next_run}))
}

pub(crate) fn list(state: &AppState, owner: &str) -> Result<Value> {
    let db = state.core.db.get()?;
    let mut stmt = db.prepare(
        "SELECT id,revision,definition_json,next_run_at FROM saved_workflows WHERE owner=?1 ORDER BY updated_at DESC,id LIMIT 64"
    )?;
    let records = stmt.query_map([owner], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<u64>>(3)?,
        ))
    })?;
    let mut items = Vec::new();
    for record in records {
        let (id, revision, raw, next_run) = record?;
        items.push(json!({"id":id,"revision":revision,"definition":serde_json::from_str::<Definition>(&raw)?,"next_run_at":next_run}));
    }
    Ok(json!({"schema_version":1,"items":items}))
}

struct StoredDefinition {
    revision: u32,
    definition: Definition,
}

fn load_definition(db: &Connection, owner: &str, id: &str) -> Result<StoredDefinition> {
    let (revision, raw): (u32, String) = db
        .query_row(
            "SELECT revision,definition_json FROM saved_workflows WHERE owner=?1 AND id=?2",
            params![owner, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow!("workflow_not_found"))?;
    Ok(StoredDefinition {
        revision,
        definition: serde_json::from_str(&raw)?,
    })
}

pub(crate) fn start(
    state: &AppState,
    identity: &AuthIdentity,
    id: Uuid,
    request: Uuid,
) -> Result<Value> {
    let mut db = state.core.db.get()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let run_id = start_locked(state, &tx, identity, &id.to_string(), &request.to_string())?;
    let result = run_projection(&tx, &identity.principal_id, &run_id)?;
    tx.commit()?;
    Ok(result)
}

fn start_locked(
    state: &AppState,
    tx: &Transaction<'_>,
    identity: &AuthIdentity,
    workflow: &str,
    request: &str,
) -> Result<String> {
    let owner = &identity.principal_id;
    let snapshot = load_definition(tx, owner, workflow)?;
    if let Some(run_id) = tx.query_row(
        "SELECT id FROM saved_workflow_runs WHERE workflow_id=?1 AND owner=?2 AND request_id=?3",
        params![workflow,owner,request], |row| row.get::<_,String>(0)
    ).optional()? {
        return Ok(run_id);
    }
    let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM saved_workflow_runs WHERE workflow_id=?1 AND status='running')",
        [workflow], |row| row.get(0))?;
    if active {
        return Err(anyhow!("workflow_already_running"));
    }
    let now = crate::now_ts_u64();
    let run_id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO saved_workflow_runs(id,workflow_id,owner,request_id,revision,definition_json,status,step_index,created_at,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,'running',0,?7,?7)",
        params![run_id,workflow,owner,request,snapshot.revision,serde_json::to_string(&snapshot.definition)?,now],
    )?;
    if snapshot.definition.version == 2 {
        graph_store::start_graph(state, tx, &run_id, &snapshot.definition, identity)?;
    } else {
        submit_step(state, tx, &run_id, &snapshot.definition, 0, identity, None)?;
    }
    Ok(run_id)
}

#[derive(Debug)]
struct Run {
    definition: Definition,
    status: String,
    index: usize,
    actor_task: Option<String>,
    retry_safe: bool,
}

fn load_run(db: &Connection, owner: &str, id: &str) -> Result<Run> {
    let (raw, status, index, actor_task, retry_safe) = db.query_row(
        "SELECT definition_json,status,step_index,active_task_id,retry_safe FROM saved_workflow_runs WHERE id=?1 AND owner=?2",
        params![id,owner], |row| Ok((row.get::<_,String>(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
    ).optional()?.ok_or_else(|| anyhow!("workflow_run_not_found"))?;
    Ok(Run {
        definition: serde_json::from_str(&raw)?,
        status,
        index,
        actor_task,
        retry_safe,
    })
}

pub(crate) fn retry(
    state: &AppState,
    identity: &AuthIdentity,
    id: Uuid,
    request: Uuid,
) -> Result<Value> {
    let id = id.to_string();
    let request = request.to_string();
    let owner = &identity.principal_id;
    let mut db = state.core.db.get()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let run = load_run(&tx, owner, &id)?;
    let replayed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM saved_workflow_attempts WHERE run_id=?1 AND retry_request_id=?2)",
        params![id,request], |row| row.get(0)
    )?;
    if !replayed {
        if run.status != "failed" || !run.retry_safe {
            return Err(anyhow!("workflow_retry_unavailable"));
        }
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM saved_workflow_runs WHERE status='running'
             AND workflow_id=(SELECT workflow_id FROM saved_workflow_runs WHERE id=?1))",
            [&id],
            |row| row.get(0),
        )?;
        if active {
            return Err(anyhow!("workflow_already_running"));
        }
        if run.definition.version == 2 {
            graph_store::retry_graph(state, &tx, &id, &run, identity, &request)?;
        } else {
            submit_step(
                state,
                &tx,
                &id,
                &run.definition,
                run.index,
                identity,
                Some(&request),
            )?;
        }
    }
    let result = run_projection(&tx, owner, &id)?;
    tx.commit()?;
    Ok(result)
}

fn submit_step(
    state: &AppState,
    tx: &Transaction<'_>,
    run: &str,
    definition: &Definition,
    index: usize,
    actor: &AuthIdentity,
    retry_request: Option<&str>,
) -> Result<()> {
    let step = definition
        .steps
        .get(index)
        .ok_or_else(|| anyhow!("workflow_step_missing"))?;
    let result = step_arguments(step, |reference| {
        let index = definition
            .steps
            .iter()
            .take(index)
            .position(|step| step.id == reference)
            .ok_or(WorkflowError("workflow_step_input_missing"))?;
        previous_output(tx, run, &actor.principal_id, index)
            .map_err(|_| WorkflowError("workflow_step_input_unavailable"))
    })
    .and_then(|args| super::resolve_step(state, step, args));
    let resolved = match result {
        Ok(resolved) => resolved,
        Err(error) => {
            set_failed(tx, run, index, error.0, true)?;
            return Ok(());
        }
    };
    require_slot(state, tx)?;
    queue_resolved_step(tx, run, index, actor, retry_request, resolved)?;
    Ok(())
}

fn require_slot(state: &AppState, tx: &Transaction<'_>) -> Result<()> {
    crate::repo::task_admission::require_queue_slots(tx, state.worker.queue_limit, 1).map_err(
        |error| {
            if error.is::<crate::repo::task_admission::TaskQueueFull>() {
                anyhow!("workflow_queue_full")
            } else {
                error
            }
        },
    )
}

fn queue_resolved_step(
    tx: &Transaction<'_>,
    run: &str,
    index: usize,
    actor: &AuthIdentity,
    retry_request: Option<&str>,
    resolved: ResolvedStep,
) -> Result<String> {
    let task = Uuid::new_v4().to_string();
    let mut payload = json!({"skill_name":resolved.skill,"args":resolved.args,"channel":"ui","workflow_run_id":run});
    crate::task_execution_policy::stamp_authenticated_submission_policy(
        &mut payload,
        Some(actor),
        None,
        Some("ask"),
    )
    .map_err(|error| anyhow!(error.as_token()))?;
    let now = crate::now_ts_u64();
    tx.execute(
        "INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,'ui','run_skill',?6,'queued',?7,?7)",
        params![task,actor.user_id,actor.chat_id,actor.user_key,actor.principal_id,payload.to_string(),now.to_string()],
    )?;
    tx.execute(
        "INSERT INTO saved_workflow_attempts VALUES(?1,?2,?3,?4)",
        params![run, index, task, retry_request],
    )?;
    tx.execute(
        "UPDATE saved_workflow_runs SET status='running',step_index=?2,active_task_id=?3,error_code=NULL,retry_safe=?4,updated_at=?5 WHERE id=?1",
        params![run,index,task,resolved.retry_safe,now],
    )?;
    Ok(task)
}

fn previous_output(db: &Connection, run: &str, owner: &str, index: usize) -> Result<Value> {
    let raw = db.query_row(
        "SELECT t.result_json FROM saved_workflow_attempts a JOIN tasks t ON t.task_id=a.task_id
         WHERE a.run_id=?1 AND a.step_index=?2 AND t.principal_id=?3 AND t.status='succeeded'
         ORDER BY a.rowid DESC LIMIT 1",
        params![run,index,owner], |row| row.get::<_,Option<String>>(0)
    ).optional()?.flatten().ok_or_else(|| anyhow!("workflow_step_input_unavailable"))?;
    let result: Value = serde_json::from_str(&raw)?;
    let data = result
        .pointer("/task_journal/trace/capability_results/0/data")
        .cloned()
        .unwrap_or(Value::Null);
    let artifacts = crate::task_artifacts::manifests_from_result(Some(&result));
    Ok(json!({"data":data,"artifacts":artifacts}))
}

fn set_failed(db: &Connection, id: &str, index: usize, code: &str, retry_safe: bool) -> Result<()> {
    db.execute("UPDATE saved_workflow_runs SET status='failed',step_index=?2,error_code=?3,retry_safe=?4,updated_at=?5 WHERE id=?1",
        params![id,index,code,retry_safe,crate::now_ts_u64()])?;
    Ok(())
}

pub(crate) fn tick(state: &AppState) -> Result<Duration> {
    let mut db = state.core.db.get()?;
    let ready = {
        let mut stmt = db.prepare(
            "SELECT r.id,r.owner FROM saved_workflow_runs r LEFT JOIN tasks t ON t.task_id=r.active_task_id
             WHERE r.status='running' AND (
                t.task_id IS NULL OR t.status IN ('succeeded','failed','timeout')
                OR (t.status='canceled' AND CASE WHEN json_valid(t.result_json)
                    THEN json_extract(t.result_json, '$.task_lifecycle.state') IS NOT 'cancel_requested'
                    ELSE 1 END)
             )
             AND NOT EXISTS (
               SELECT 1 FROM saved_workflow_nodes n JOIN tasks peer ON peer.task_id=n.task_id
               WHERE n.run_id=r.id AND (peer.status NOT IN ('succeeded','failed','timeout','canceled')
                 OR (peer.status='canceled' AND CASE WHEN json_valid(peer.result_json)
                     THEN json_extract(peer.result_json,'$.task_lifecycle.state')='cancel_requested' ELSE 0 END))
             )
             ORDER BY CASE WHEN t.status='succeeded' AND json_valid(r.definition_json)
                      THEN r.step_index+1 < json_array_length(r.definition_json,'$.steps')
                      ELSE 0 END, r.updated_at, r.id LIMIT ?1"
        )?;
        let rows = stmt.query_map([ADVANCE_BATCH], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut retry_soon = ready.len() == ADVANCE_BATCH;
    for (id, owner) in ready {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match advance(state, &tx, &id, &owner) {
            Ok(()) => tx.commit()?,
            Err(error) if error.to_string() == "workflow_queue_full" => {
                retry_soon = true;
            }
            Err(error) => return Err(error),
        }
    }
    tick_schedules(state, &mut db)?;
    if retry_soon {
        return Ok(BUSY_RETRY_INTERVAL);
    }
    let next: Option<u64> = db.query_row(
        "SELECT min(next_run_at) FROM saved_workflows WHERE next_run_at IS NOT NULL",
        [],
        |row| row.get(0),
    )?;
    Ok(next.map_or(RECONCILE_INTERVAL, |deadline| {
        Duration::from_secs(deadline.saturating_sub(crate::now_ts_u64()))
            .clamp(BUSY_RETRY_INTERVAL, RECONCILE_INTERVAL)
    }))
}

fn advance(state: &AppState, tx: &Transaction<'_>, id: &str, owner: &str) -> Result<()> {
    let run = load_run(tx, owner, id)?;
    if run.status != "running" {
        return Ok(());
    }
    if run.definition.version == 2 {
        return graph_store::advance_graph(state, tx, id, owner, &run);
    }
    let task = run.actor_task.unwrap_or_default();
    let record = tx
        .query_row(
            "SELECT status,user_key,CASE WHEN status='canceled' THEN result_json END
             FROM tasks WHERE principal_id=?1 AND task_id=?2",
            params![owner, task],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((status, key, raw)) = record else {
        return set_failed(tx, id, run.index, "workflow_task_unavailable", false);
    };
    match status.as_str() {
        "failed" | "timeout" => {
            return set_failed(tx, id, run.index, "workflow_step_failed", run.retry_safe)
        }
        "canceled" => {
            let result = raw
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok());
            if crate::task_lifecycle::cancellation_settlement_pending(&status, result.as_ref()) {
                return Ok(());
            }
            return set_failed(tx, id, run.index, "workflow_step_canceled", false);
        }
        "succeeded" => {}
        _ => return Ok(()),
    }
    let index = run.index + 1;
    if index == run.definition.steps.len() {
        tx.execute("UPDATE saved_workflow_runs SET status='succeeded',retry_safe=0,updated_at=?2 WHERE id=?1", params![id,crate::now_ts_u64()])?;
        return Ok(());
    }
    let actor = match key {
        Some(key) => crate::repo::auth::resolve_auth_identity_on_connection(tx, &key)?,
        None => None,
    };
    let Some(actor) = actor.filter(|identity| identity.principal_id == owner) else {
        return set_failed(tx, id, index, "workflow_actor_unavailable", true);
    };
    submit_step(state, tx, id, &run.definition, index, &actor, None)
}

fn actor_digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

fn scheduled_actor(db: &Connection, owner: &str, digest: &str) -> Result<Option<AuthIdentity>> {
    let mut stmt =
        db.prepare("SELECT user_key FROM auth_keys WHERE principal_id=?1 AND enabled=1")?;
    let mut rows = stmt.query([owner])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        if actor_digest(&key) == digest {
            return crate::repo::auth::resolve_auth_identity_on_connection(db, &key);
        }
    }
    Ok(None)
}

fn tick_schedules(state: &AppState, db: &mut Connection) -> Result<()> {
    let now = crate::now_ts_u64();
    let due = {
        let mut stmt = db.prepare("SELECT id,owner FROM saved_workflows WHERE next_run_at<=?1 ORDER BY next_run_at LIMIT 8")?;
        let rows = stmt.query_map([now], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (workflow, owner) in due {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = tx.query_row(
            "SELECT next_run_at,schedule_actor_digest FROM saved_workflows WHERE id=?1 AND owner=?2 AND next_run_at<=?3",
            params![workflow,owner,now],|row| Ok((row.get::<_,u64>(0)?,row.get::<_,Option<String>>(1)?))
        ).optional()?;
        let Some((scheduled_at, fingerprint)) = row else {
            continue;
        };
        let actor = match fingerprint {
            Some(digest) => scheduled_actor(&tx, &owner, &digest)?,
            None => None,
        };
        let Some(actor) = actor.filter(|identity| identity.principal_id == owner) else {
            tx.execute(
                "UPDATE saved_workflows SET next_run_at=NULL WHERE id=?1",
                [&workflow],
            )?;
            tx.commit()?;
            continue;
        };
        let stored = load_definition(&tx, &owner, &workflow)?;
        match start_locked(
            state,
            &tx,
            &actor,
            &workflow,
            &format!("scheduled:{scheduled_at}"),
        ) {
            Ok(_) => {}
            Err(error) if error.to_string() == "workflow_already_running" => {}
            Err(error) if error.to_string() == "workflow_queue_full" => continue,
            Err(error) => return Err(error),
        }
        let next = stored
            .definition
            .interval_minutes
            .map(|minutes| now + u64::from(minutes) * 60);
        tx.execute(
            "UPDATE saved_workflows SET next_run_at=?2 WHERE id=?1",
            params![workflow, next],
        )?;
        tx.commit()?;
    }
    Ok(())
}

pub(crate) fn runs(state: &AppState, owner: &str, workflow: Uuid) -> Result<Value> {
    let mut db = state.core.db.get()?;
    let snapshot = db.transaction()?;
    let workflow = workflow.to_string();
    let next_run_at = snapshot
        .query_row(
            "SELECT next_run_at FROM saved_workflows WHERE owner=?1 AND id=?2",
            params![owner, workflow],
            |row| row.get::<_, Option<u64>>(0),
        )
        .optional()?
        .ok_or_else(|| anyhow!("workflow_not_found"))?;
    let ids = {
        let mut stmt = snapshot.prepare("SELECT id FROM saved_workflow_runs WHERE workflow_id=?1 AND owner=?2 ORDER BY created_at DESC,rowid DESC LIMIT 20")?;
        let rows = stmt.query_map(params![workflow, owner], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let items = ids
        .iter()
        .map(|id| run_projection(&snapshot, owner, id))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"schema_version":1,"items":items,"next_run_at":next_run_at}))
}

fn run_projection(db: &Connection, owner: &str, id: &str) -> Result<Value> {
    let run = load_run(db, owner, id)?;
    let (revision, error, created): (u32, Option<String>, u64) = db.query_row(
        "SELECT revision,error_code,created_at FROM saved_workflow_runs WHERE id=?1 AND owner=?2",
        params![id, owner],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let graph = run.definition.version == 2;
    let mut skipped = std::collections::HashSet::new();
    if graph {
        let mut query = db.prepare(
            "SELECT step_index FROM saved_workflow_nodes WHERE run_id=?1 AND task_id IS NULL",
        )?;
        for index in query.query_map([id], |row| row.get::<_, usize>(0))? {
            skipped.insert(index?);
        }
    }
    let mut stmt = db.prepare(
        "SELECT a.task_id,t.status,
                CASE WHEN (?5 OR t.task_id=?4) AND t.status IN ('queued','running','canceled') THEN t.result_json END
         FROM saved_workflow_attempts a LEFT JOIN tasks t ON t.task_id=a.task_id
         WHERE a.run_id=?1 AND a.step_index=?2 AND (t.principal_id=?3 OR t.task_id IS NULL)
         ORDER BY a.rowid DESC LIMIT 1",
    )?;
    let steps = run
        .definition
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| -> Result<Value> {
            let attempt = stmt
                .query_row(params![id, index, owner, run.actor_task, graph], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })
                .optional()?;
            let task_id = attempt
                .as_ref()
                .and_then(|(id, status, _)| status.as_ref().map(|_| id));
            let task_status = attempt
                .as_ref()
                .and_then(|(_, status, _)| status.as_deref());
            let status = if graph {
                if skipped.contains(&index) {
                    "skipped"
                } else if run.status == "failed"
                    && run.index == index
                    && task_status != Some("canceled")
                {
                    "failed"
                } else {
                    task_status.unwrap_or("pending")
                }
            } else if index < run.index || (index == run.index && run.status == "succeeded") {
                "succeeded"
            } else if index == run.index && run.status == "failed" {
                "failed"
            } else {
                task_status.unwrap_or("pending")
            };
            let lifecycle = attempt
                .as_ref()
                .filter(|(task, _, _)| {
                    run.status == "running" && (graph || run.actor_task.as_ref() == Some(task))
                })
                .and_then(|(_, db_status, raw)| {
                    let db_status = db_status.as_deref()?;
                    let result = raw
                        .as_deref()
                        .and_then(|raw| serde_json::from_str(raw).ok());
                    (matches!(db_status, "queued" | "running")
                        || crate::task_lifecycle::cancellation_settlement_pending(
                            db_status,
                            result.as_ref(),
                        ))
                    .then(|| workflow_step_lifecycle(db_status, result.as_ref()))
                });
            Ok(
                json!({"id":step.id,"name":step.name,"status":status,"task_id":task_id,
                "lifecycle":lifecycle}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"id":id,"workflow_name":run.definition.name,"revision":revision,"status":run.status,
        "step_index":run.index,"error_code":error,"can_retry":run.status=="failed"&&run.retry_safe,
        "created_at":created,"steps":steps}),
    )
}

fn workflow_step_lifecycle(db_status: &str, result: Option<&Value>) -> Value {
    let lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(db_status, result, None);
    json!({
        "state": lifecycle["state"],
        "can_cancel": lifecycle["can_cancel"],
        "message_key": lifecycle["message_key"],
        "resume_reason": lifecycle["resume_reason"],
        "resume_due": lifecycle["resume_due"],
        "next_action_kind": lifecycle["next_action_kind"],
    })
}

fn contract_error(error: WorkflowError) -> anyhow::Error {
    anyhow!(error.0)
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
