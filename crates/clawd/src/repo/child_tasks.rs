#![allow(dead_code)]

#[path = "child_task_execution_receipts.rs"]
mod execution_receipts;
#[path = "child_task_result_contract.rs"]
mod result_contract;
#[path = "child_task_terminal_failure.rs"]
mod terminal_failure;
use result_contract::validated_child_structured_result;
pub(crate) use result_contract::{
    bounded_argument_schema_matches, bounded_argument_schema_supported,
    bounded_argument_schema_validation_issues, child_evidence_contract_valid,
    child_evidence_refs_valid, child_machine_result_valid_for_task,
    child_result_candidate_validation_issues, child_result_contract_failure,
    child_result_contract_for_task, child_result_contract_supported,
    child_result_contract_validation_issues, child_result_encoding_repairable,
};

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::{
    child_task_contract::{
        child_scheduler_decision, merge_child_task_results, ChildExecutionState,
        ChildTaskPermissionProfile, ChildTaskSpec, ChildThreadState, CHILD_TASK_SCHEMA_VERSION,
    },
    now_ts, now_ts_u64, AppState, ClaimedTask,
};

#[derive(Debug, Clone)]
pub(crate) struct ChildTaskParentContext {
    pub(crate) parent_task_id: String,
    pub(crate) user_id: i64,
    pub(crate) chat_id: i64,
    pub(crate) user_key: Option<String>,
    pub(crate) channel: String,
    pub(crate) external_user_id: Option<String>,
    pub(crate) external_chat_id: Option<String>,
    pub(crate) execution_policy_stamp: Option<Value>,
    pub(crate) interactive_approval_available: bool,
}

pub(crate) fn parent_interactive_approval_available(payload_json: &str) -> bool {
    let payload = serde_json::from_str::<Value>(payload_json).unwrap_or(Value::Null);
    if payload
        .get("schedule_triggered")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return false;
    }
    payload
        .pointer("/child_execution/interactive_approval_available")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

// Ownership comes from the persisted parent, never a child-supplied payload.
pub(super) fn persisted_parent_scope(
    db: &rusqlite::Connection,
    parent_task_id: &str,
    user_id: i64,
    chat_id: i64,
    user_key: Option<&str>,
) -> anyhow::Result<(Option<String>, crate::memory::settings::ChildMemoryPolicy)> {
    let row = db
        .query_row(
            "SELECT user_id, chat_id, user_key, principal_id, payload_json FROM tasks WHERE task_id = ?1",
            params![parent_task_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("parent_task_missing"))?;
    if row.0 != user_id || row.1 != chat_id || row.2.as_deref() != user_key {
        anyhow::bail!("child_parent_actor_mismatch");
    }
    Ok((
        row.3,
        crate::memory::settings::ChildMemoryPolicy::from_parent(&row.4)?,
    ))
}

pub(crate) fn enqueue_child_task_specs(
    state: &AppState,
    parent: &ChildTaskParentContext,
    specs: &[ChildTaskSpec],
    max_parallel: usize,
    recursion_depth: usize,
    max_spawn_depth: usize,
) -> anyhow::Result<Value> {
    enqueue_with_join(
        state,
        parent,
        specs,
        max_parallel,
        recursion_depth,
        max_spawn_depth,
        None,
    )
}

pub(crate) fn background_join(
    db: &rusqlite::Connection,
    parent: &str,
) -> anyhow::Result<Option<(usize, u64)>> {
    db.query_row(
        "SELECT step_number,join_wait_ms FROM child_background_joins WHERE parent_task_id=?1",
        [parent],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn enqueue_with_join(
    state: &AppState,
    parent: &ChildTaskParentContext,
    specs: &[ChildTaskSpec],
    max_parallel: usize,
    recursion_depth: usize,
    max_spawn_depth: usize,
    background: Option<(usize, u64)>,
) -> anyhow::Result<Value> {
    let scheduler_boundary = child_scheduler_decision(
        specs.len(),
        specs.len().max(1),
        recursion_depth,
        max_spawn_depth,
    );
    if scheduler_boundary
        .get("scheduled_child_count")
        .and_then(Value::as_u64)
        .unwrap_or_default()
        == 0
    {
        return Ok(json!({
            "schema_version": CHILD_TASK_SCHEMA_VERSION,
            "parent_task_id": parent.parent_task_id,
            "status": "not_scheduled",
            "queued_child_count": 0,
            "child_task_ids": [],
            "scheduler": scheduler_boundary,
        }));
    }
    let now = now_ts();
    let mut db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let preliminary = super::child_task_graph::prepare_child_task_graph(specs, max_parallel)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (principal_id, memory_policy) = persisted_parent_scope(
        &tx,
        &parent.parent_task_id,
        parent.user_id,
        parent.chat_id,
        parent.user_key.as_deref(),
    )?;
    let open_count =
        super::child_task_graph::session_open_thread_count(&tx, &preliminary.session_ref)?;
    let available_session_slots = preliminary.session_open_capacity.saturating_sub(open_count);
    let graph = super::child_task_graph::prepare_child_task_graph_with_ready_slots(
        specs,
        max_parallel,
        available_session_slots,
    )?;
    super::task_admission::require_queue_slots(&tx, state.worker.queue_limit, specs.len())?;
    let mut scheduler = graph_scheduler_projection(&graph, scheduler_boundary);
    if let Some(object) = scheduler.as_object_mut() {
        object.insert("session_ref".to_string(), json!(graph.session_ref));
        object.insert(
            "session_open_capacity".to_string(),
            json!(graph.session_open_capacity),
        );
        object.insert("session_open_count".to_string(), json!(open_count));
        object.insert(
            "session_available_count".to_string(),
            json!(available_session_slots),
        );
        object.insert("main_agent_counted".to_string(), json!(false));
    }
    super::child_task_graph::persist_child_task_graph(&tx, &graph, &now)?;
    let mut queued_child_ids = Vec::new();
    let mut queued_model_policies = Vec::new();
    for spec in specs {
        if spec.parent_task_id != parent.parent_task_id {
            anyhow::bail!("child_parent_mismatch");
        }
        let mut payload = child_task_payload(
            state,
            spec,
            parent.execution_policy_stamp.as_ref(),
            parent.interactive_approval_available,
        )?;
        memory_policy.apply(&mut payload);
        queued_model_policies.push(json!({
            "child_task_id": spec.child_task_id,
            "role": spec.role,
            "resolved_model_policy": payload.get("resolved_model_policy"),
        }));
        let readiness = graph
            .nodes
            .iter()
            .find(|node| node.spec.child_task_id == spec.child_task_id)
            .map(|node| node.readiness)
            .unwrap_or("blocked_capacity");
        let result_json = queued_child_task_result_with_readiness(spec, readiness);
        tx.execute(
            "INSERT INTO tasks (
                task_id, user_id, chat_id, user_key, channel, external_user_id,
                external_chat_id, message_id, kind, payload_json, status,
                result_json, error_text, created_at, updated_at, principal_id
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'ask', ?8, 'queued', ?9, NULL, ?10, ?10, ?11)",
            params![
                spec.child_task_id,
                parent.user_id,
                parent.chat_id,
                parent.user_key,
                parent.channel,
                parent.external_user_id,
                parent.external_chat_id,
                payload.to_string(),
                result_json.to_string(),
                now,
                principal_id,
            ],
        )?;
        queued_child_ids.push(spec.child_task_id.clone());
    }
    if let Some((step, ms)) = background {
        anyhow::ensure!(
            specs.iter().all(|s| s.permission_profile
                == crate::child_task_contract::ChildTaskPermissionProfile::ReadOnly),
            "child_overlap_requires_read_only"
        );
        tx.execute(
            "INSERT INTO child_background_joins VALUES(?1,?2,?3)",
            params![parent.parent_task_id, step, ms],
        )?;
        scheduler["join_mode"] = json!("background");
    }
    append_parent_child_enqueue_progress(&tx, parent, &queued_child_ids, &scheduler, &now)?;
    tx.commit()?;
    let graph_snapshot = super::child_task_graph::graph_snapshot(&db, &parent.parent_task_id)?;
    drop(db);
    if let Some(snapshot) = graph_snapshot.as_ref() {
        let _ = crate::task_event_transport::publish_event(
            state,
            &parent.parent_task_id,
            "subagent_graph",
            snapshot.clone(),
        );
    }
    for policy in &queued_model_policies {
        let _ = crate::task_event_transport::publish_event(
            state,
            &parent.parent_task_id,
            "subagent_started",
            json!({
                "schema_version": CHILD_TASK_SCHEMA_VERSION,
                "status": "queued",
                "child_task_id": policy.get("child_task_id"),
                "child_run_id": policy.get("child_task_id"),
                "role": policy.get("role"),
                "resolved_model_policy": policy.get("resolved_model_policy"),
            }),
        );
    }
    Ok(json!({
        "schema_version": CHILD_TASK_SCHEMA_VERSION,
        "parent_task_id": parent.parent_task_id,
        "status": "scheduled",
        "queued_child_count": queued_child_ids.len(),
        "child_task_ids": queued_child_ids,
        "scheduler": scheduler,
        "child_task_graph": graph_snapshot,
        "resolved_model_policies": queued_model_policies,
    }))
}

pub(crate) fn start_inline_child_task(
    state: &AppState,
    parent: &ChildTaskParentContext,
    spec: &ChildTaskSpec,
) -> anyhow::Result<(ClaimedTask, Value)> {
    if spec.parent_task_id != parent.parent_task_id {
        anyhow::bail!("child_parent_mismatch");
    }
    let graph = super::child_task_graph::prepare_child_task_graph(std::slice::from_ref(spec), 1)?;
    let mut payload = child_task_payload(
        state,
        spec,
        parent.execution_policy_stamp.as_ref(),
        parent.interactive_approval_available,
    )?;
    let mut result_json = queued_child_task_result(spec);
    result_json["source"] = json!("inline_child_task_start");
    result_json["task_lifecycle"]["state"] = json!("running");
    result_json["task_lifecycle"]["state_source"] = json!("inline_child_task_start");

    let now = now_ts();
    let claimed_at = now_ts_u64() as i64;
    let lease_expires_at = crate::repo::worker_task_lease_expires_at(state, claimed_at);
    let mut db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let tx = db.transaction()?;
    let (principal_id, memory_policy) = persisted_parent_scope(
        &tx,
        &parent.parent_task_id,
        parent.user_id,
        parent.chat_id,
        parent.user_key.as_deref(),
    )?;
    memory_policy.apply(&mut payload);
    super::child_task_graph::persist_child_task_graph(&tx, &graph, &now)?;
    tx.execute(
        "INSERT INTO tasks (
            task_id, user_id, chat_id, user_key, channel, external_user_id,
            external_chat_id, message_id, kind, payload_json, status,
            result_json, error_text, created_at, updated_at, lease_owner,
            lease_expires_at, claim_attempt, claimed_at, principal_id
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'ask', ?8, 'running',
            ?9, NULL, ?10, ?10, ?11, ?12, 1, ?13, ?14
         )",
        params![
            spec.child_task_id,
            parent.user_id,
            parent.chat_id,
            parent.user_key,
            parent.channel,
            parent.external_user_id,
            parent.external_chat_id,
            payload.to_string(),
            result_json.to_string(),
            now,
            state.worker.worker_id,
            lease_expires_at,
            claimed_at,
            principal_id,
        ],
    )?;
    tx.execute(
        "UPDATE child_task_graph_nodes
         SET readiness = 'running', updated_at = ?2
         WHERE child_task_id = ?1 AND readiness IN ('ready', 'running')",
        params![spec.child_task_id, now],
    )?;
    tx.commit()?;
    let graph_snapshot = super::child_task_graph::graph_snapshot(&db, &parent.parent_task_id)?;
    drop(db);
    if let Some(snapshot) = graph_snapshot {
        let _ = crate::task_event_transport::publish_event(
            state,
            &parent.parent_task_id,
            "subagent_graph",
            snapshot,
        );
    }
    let _ = crate::task_event_transport::publish_event(
        state,
        &parent.parent_task_id,
        "subagent_started",
        json!({
            "schema_version": CHILD_TASK_SCHEMA_VERSION,
            "status": "running",
            "child_task_id": spec.child_task_id,
            "child_run_id": spec.child_task_id,
            "role": spec.role,
            "resolved_model_policy": payload.get("resolved_model_policy"),
        }),
    );

    Ok((
        ClaimedTask {
            claim_attempt: 1,
            task_id: spec.child_task_id.clone(),
            user_id: parent.user_id,
            chat_id: parent.chat_id,
            user_key: parent.user_key.clone(),
            channel: parent.channel.clone(),
            external_user_id: parent.external_user_id.clone(),
            external_chat_id: parent.external_chat_id.clone(),
            kind: "ask".to_string(),
            payload_json: payload.to_string(),
        },
        payload,
    ))
}

fn graph_scheduler_projection(
    graph: &super::child_task_graph::PreparedChildTaskGraph<'_>,
    mut boundary: Value,
) -> Value {
    let ready_child_task_ids = graph
        .nodes
        .iter()
        .filter(|node| node.readiness == "ready")
        .map(|node| node.spec.child_task_id.clone())
        .collect::<Vec<_>>();
    let blocked_child_tasks = graph
        .nodes
        .iter()
        .filter(|node| node.readiness != "ready")
        .map(|node| {
            json!({
                "child_task_id": node.spec.child_task_id,
                "readiness": node.readiness,
            })
        })
        .collect::<Vec<_>>();
    if let Some(object) = boundary.as_object_mut() {
        object.insert("decision".to_string(), json!("persisted_graph"));
        object.insert(
            "scheduled_child_count".to_string(),
            json!(graph.nodes.len()),
        );
        object.insert(
            "ready_child_count".to_string(),
            json!(ready_child_task_ids.len()),
        );
        object.insert(
            "blocked_child_count".to_string(),
            json!(blocked_child_tasks.len()),
        );
        object.insert(
            "ready_child_task_ids".to_string(),
            json!(ready_child_task_ids),
        );
        object.insert(
            "blocked_child_tasks".to_string(),
            json!(blocked_child_tasks),
        );
        object.insert(
            "dependency_edge_count".to_string(),
            json!(graph.edges.len()),
        );
        object.insert("path_ownership_enforced".to_string(), Value::Bool(true));
    }
    boundary
}

fn schedule_child_specs<'a>(
    specs: &'a [ChildTaskSpec],
    max_parallel: usize,
    recursion_depth: usize,
) -> (Vec<&'a ChildTaskSpec>, Value) {
    let base = child_scheduler_decision(specs.len(), max_parallel, recursion_depth, 2);
    let total_capacity = base
        .get("scheduled_child_count")
        .and_then(Value::as_u64)
        .unwrap_or_default() as usize;
    if total_capacity == 0 {
        return (Vec::new(), base);
    }

    let mut scheduled_specs = Vec::new();
    let mut skipped = Vec::new();
    let mut group_counts: HashMap<String, usize> = HashMap::new();
    let mut profile_counts: HashMap<String, usize> = HashMap::new();
    for spec in specs {
        let role = machine_token(&spec.role);
        let permission_profile = spec.permission_profile.as_str();
        let group_key = format!("{role}:{permission_profile}");
        let profile_key = permission_profile.to_string();
        let group_capacity =
            child_profile_group_capacity(spec.permission_profile, total_capacity).max(1);
        let group_count = *group_counts.get(&group_key).unwrap_or(&0);
        let profile_count = *profile_counts.get(&profile_key).unwrap_or(&0);
        if scheduled_specs.len() >= total_capacity {
            skipped.push(child_schedule_skip_projection(
                spec,
                "child_parallel_capacity_exceeded",
                &group_key,
                group_capacity,
            ));
            continue;
        }
        if group_count >= group_capacity {
            skipped.push(child_schedule_skip_projection(
                spec,
                "child_role_profile_capacity_exceeded",
                &group_key,
                group_capacity,
            ));
            continue;
        }
        if profile_count >= group_capacity {
            skipped.push(child_schedule_skip_projection(
                spec,
                "child_profile_capacity_exceeded",
                &format!("profile:{profile_key}"),
                group_capacity,
            ));
            continue;
        }
        scheduled_specs.push(spec);
        group_counts.insert(group_key, group_count + 1);
        profile_counts.insert(profile_key, profile_count + 1);
    }

    let mut scheduler = base;
    if let Some(obj) = scheduler.as_object_mut() {
        obj.insert(
            "role_profile_boundaries_applied".to_string(),
            Value::Bool(true),
        );
        obj.insert(
            "scheduled_child_count".to_string(),
            json!(scheduled_specs.len()),
        );
        obj.insert("skipped_child_count".to_string(), json!(skipped.len()));
        obj.insert(
            "scheduled_child_task_ids".to_string(),
            json!(scheduled_specs
                .iter()
                .map(|spec| spec.child_task_id.clone())
                .collect::<Vec<_>>()),
        );
        obj.insert("skipped_child_tasks".to_string(), Value::Array(skipped));
        if !obj
            .get("skipped_child_tasks")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            obj.insert(
                "decision".to_string(),
                json!("role_profile_bounded_partial"),
            );
            obj.insert(
                "reason_code".to_string(),
                json!("child_role_profile_or_parallel_capacity_exceeded"),
            );
        }
    }
    (scheduled_specs, scheduler)
}

fn child_profile_group_capacity(
    permission_profile: ChildTaskPermissionProfile,
    total_capacity: usize,
) -> usize {
    match permission_profile {
        ChildTaskPermissionProfile::ReadOnly | ChildTaskPermissionProfile::LocalTempWorkspace => {
            total_capacity
        }
        ChildTaskPermissionProfile::RemoteExecutor => total_capacity.min(2),
        ChildTaskPermissionProfile::LocalCurrentWorkspace
        | ChildTaskPermissionProfile::LocalWorktree => 1,
    }
}

fn child_schedule_skip_projection(
    spec: &ChildTaskSpec,
    reason_code: &str,
    group_key: &str,
    group_capacity: usize,
) -> Value {
    json!({
        "child_task_id": spec.child_task_id,
        "role": machine_token(&spec.role),
        "permission_profile": spec.permission_profile.as_str(),
        "reason_code": reason_code,
        "group_key": group_key,
        "group_capacity": group_capacity,
    })
}

pub(crate) fn is_child_subagent_payload(payload: &Value) -> bool {
    payload.get("task_role").and_then(Value::as_str) == Some("subagent_child")
        && payload
            .get("child_task_contract")
            .is_some_and(Value::is_object)
}

pub(crate) fn refresh_stored_child_terminal_projection(
    state: &AppState,
    task_id: &str,
) -> anyhow::Result<bool> {
    let payload = {
        let db = state
            .core
            .db
            .get()
            .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
        db.query_row(
            "SELECT payload_json FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![task_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    };
    let Some(payload) = payload else {
        return Ok(false);
    };
    record_child_task_terminal_projection(state, task_id, &payload)
}

pub(crate) fn record_child_task_terminal_projection(
    state: &AppState,
    task_id: &str,
    payload: &Value,
) -> anyhow::Result<bool> {
    if !is_child_subagent_payload(payload) {
        return Ok(false);
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let row = db
        .query_row(
            "SELECT status, result_json, error_text FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![task_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((status, raw_result_json, error_text)) = row else {
        return Ok(false);
    };
    if !matches!(
        status.as_str(),
        "succeeded" | "failed" | "timeout" | "canceled"
    ) {
        return Ok(false);
    }
    let mut result_json = raw_result_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}));
    if !result_json.is_object() {
        result_json = json!({
            "observed_result_json": result_json,
        });
    }
    terminal_failure::attach(&mut result_json, &status, error_text.as_deref());
    let mut child_result = child_task_result_projection(&status, payload, &result_json);
    if let Some(charged) =
        crate::task_budget_contract::model_admission::charged_tokens(&db, task_id)?
    {
        let observed = child_result
            .pointer("/budget_consumed/tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        child_result["budget_consumed"]["tokens"] = json!(observed.max(charged));
        child_result["token_budget_accounting"] = json!({"schema_version":1,"charged_tokens":charged,
            "observed_usage_tokens":observed,"additional_budget_charge_tokens":charged.saturating_sub(observed)});
    }
    let lifecycle = child_terminal_lifecycle_projection(&status, payload, &result_json);
    let Some(obj) = result_json.as_object_mut() else {
        return Ok(false);
    };
    obj.insert("child_task_result".to_string(), child_result.clone());
    obj.insert("task_lifecycle".to_string(), lifecycle);
    obj.insert(
        "child_task_id".to_string(),
        child_result["child_task_id"].clone(),
    );
    obj.insert(
        "parent_task_id".to_string(),
        child_result["parent_task_id"].clone(),
    );
    obj.insert("required".to_string(), child_result["required"].clone());
    obj.insert("status".to_string(), child_result["status"].clone());
    db.execute(
        "UPDATE tasks
         SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status = ?4",
        params![task_id, result_json.to_string(), now_ts(), status],
    )?;
    if let Some(parent_task_id) = child_result
        .get("parent_task_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        let graph_snapshot = super::child_task_graph::record_child_graph_terminal(
            &db,
            parent_task_id,
            task_id,
            &status,
            &now_ts(),
        )?;
        let parent_merge = refresh_parent_child_task_merge_from_db(&db, parent_task_id)?;
        drop(db);
        if parent_merge.as_ref().is_some_and(|merge| {
            matches!(
                merge
                    .pointer("/parent_continuation/status")
                    .and_then(Value::as_str),
                Some("ready" | "blocked")
            )
        }) {
            let _ = super::task_admin::resume_task_with_input(
                state,
                super::task_admin::TaskResumeControlInput {
                    task_id: parent_task_id.to_string(),
                    checkpoint_id: None,
                    resume_trigger: crate::task_lifecycle::ResumeTrigger::WorkerRecovery,
                    resume_reason: Some("child_tasks_settled".to_string()),
                    user_message: None,
                    new_constraints: None,
                },
            )?;
        }
        if let Some(snapshot) = graph_snapshot {
            let _ = crate::task_event_transport::publish_event(
                state,
                parent_task_id,
                "subagent_graph",
                snapshot.clone(),
            );
            let _ = crate::task_event_transport::publish_event(
                state,
                task_id,
                "subagent_node",
                json!({
                    "schema_version": CHILD_TASK_SCHEMA_VERSION,
                    "parent_task_id": parent_task_id,
                    "child_task_id": task_id,
                    "graph": snapshot,
                }),
            );
        }
    }
    Ok(true)
}

pub(crate) fn record_child_task_execution_scope(
    state: &AppState,
    task_id: &str,
    projection: &Value,
) -> anyhow::Result<bool> {
    if !projection.is_object() {
        return Ok(false);
    }
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    let row = db
        .query_row(
            "SELECT status, result_json FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![task_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((status, raw_result_json)) = row else {
        return Ok(false);
    };
    if !matches!(
        status.as_str(),
        "succeeded" | "failed" | "timeout" | "canceled"
    ) {
        return Ok(false);
    }
    let mut result_json = raw_result_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}));
    if !result_json.is_object() {
        result_json = json!({"observed_result_json": result_json});
    }
    let Some(obj) = result_json.as_object_mut() else {
        return Ok(false);
    };
    obj.insert("child_task_execution_scope".to_string(), projection.clone());
    let changed = db.execute(
        "UPDATE tasks
         SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status = ?4",
        params![task_id, result_json.to_string(), now_ts(), status],
    )?;
    Ok(changed == 1)
}

pub(crate) fn refresh_parent_child_task_merge(
    state: &AppState,
    parent_task_id: &str,
) -> anyhow::Result<Option<Value>> {
    let db = state
        .core
        .db
        .get()
        .map_err(|e| anyhow::anyhow!("db pool: {e}"))?;
    refresh_parent_child_task_merge_from_db(&db, parent_task_id)
}

fn refresh_parent_child_task_merge_from_db(
    db: &rusqlite::Connection,
    parent_task_id: &str,
) -> anyhow::Result<Option<Value>> {
    let parent_row = db
        .query_row(
            "SELECT status, result_json FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![parent_task_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((parent_status, raw_parent_result)) = parent_row else {
        return Ok(None);
    };
    if !matches!(parent_status.as_str(), "queued" | "running") {
        return Ok(None);
    }
    let mut parent_result = raw_parent_result
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}));
    if !parent_result.is_object() {
        parent_result = json!({});
    }
    let child_task_ids = parent_child_task_ids(&parent_result);
    if child_task_ids.is_empty() {
        return Ok(None);
    }

    let mut child_results = Vec::new();
    let mut pending_child_ids = Vec::new();
    let mut missing_child_ids = Vec::new();
    for child_task_id in &child_task_ids {
        let child_row = db
            .query_row(
                "SELECT status, result_json FROM tasks WHERE task_id = ?1 LIMIT 1",
                params![child_task_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        let Some((child_status, raw_child_result)) = child_row else {
            missing_child_ids.push(child_task_id.clone());
            continue;
        };
        if !matches!(
            child_status.as_str(),
            "succeeded" | "failed" | "timeout" | "canceled"
        ) {
            pending_child_ids.push(child_task_id.clone());
            continue;
        }
        let Some(child_result) = raw_child_result
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|value| value.get("child_task_result").cloned())
            .filter(Value::is_object)
        else {
            pending_child_ids.push(child_task_id.clone());
            continue;
        };
        child_results.push(child_result);
    }

    let merge = merge_child_task_results(parent_task_id, &child_results);
    settle_parent_child_budget_allocations(&mut parent_result, &child_results);
    let pending_count = pending_child_ids.len();
    let missing_count = missing_child_ids.len();
    let continuation_status = if pending_count > 0 || missing_count > 0 {
        "waiting"
    } else if merge
        .get("parent_can_continue")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "ready"
    } else {
        "blocked"
    };
    let reason_code = match continuation_status {
        "waiting" => "child_tasks_pending",
        "ready" => "child_tasks_merged",
        _ => "required_child_failed",
    };
    let newly_auto_closed_child_count = if pending_count == 0 && missing_count == 0 {
        super::child_task_graph::close_terminal_threads_after_parent_merge(
            db,
            parent_task_id,
            &now_ts(),
        )?
    } else {
        0
    };
    let auto_closed_child_count = parent_result
        .pointer("/child_task_merge/auto_closed_child_count")
        .and_then(Value::as_u64)
        .unwrap_or_default()
        .saturating_add(newly_auto_closed_child_count as u64);
    let graph_snapshot = super::child_task_graph::graph_snapshot(db, parent_task_id)?;
    let projection = json!({
        "schema_version": CHILD_TASK_SCHEMA_VERSION,
        "source": "child_task_parent_merge",
        "parent_task_id": parent_task_id,
        "child_task_ids": child_task_ids,
        "terminal_child_count": child_results.len(),
        "pending_child_count": pending_count,
        "missing_child_count": missing_count,
        "auto_closed_child_count": auto_closed_child_count,
        "newly_auto_closed_child_count": newly_auto_closed_child_count,
        "pending_child_ids": pending_child_ids,
        "missing_child_ids": missing_child_ids,
        "merge": merge,
        "child_task_graph": graph_snapshot,
        "parent_continuation": {
            "status": continuation_status,
            "reason_code": reason_code,
            "can_continue": continuation_status == "ready",
        },
    });
    let obj = parent_result
        .as_object_mut()
        .expect("object after normalization");
    obj.insert("child_task_merge".to_string(), projection.clone());
    db.execute(
        "UPDATE tasks
         SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status IN ('queued', 'running')",
        params![parent_task_id, parent_result.to_string(), now_ts()],
    )?;
    Ok(Some(projection))
}

fn parent_child_task_ids(parent_result: &Value) -> Vec<String> {
    let mut child_task_ids = Vec::new();
    append_child_task_id_array(parent_result.get("child_task_ids"), &mut child_task_ids);
    append_child_task_id_array(
        parent_result
            .get("child_task_enqueue")
            .and_then(|value| value.get("child_task_ids")),
        &mut child_task_ids,
    );
    append_nested_child_task_ids(parent_result, &mut child_task_ids, 0);
    let superseded = parent_result
        .get("superseded_child_task_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<std::collections::HashSet<_>>();
    child_task_ids.retain(|task_id| !superseded.contains(task_id.as_str()));
    child_task_ids
}

fn append_nested_child_task_ids(value: &Value, output: &mut Vec<String>, depth: usize) {
    let _ = depth;
    match value {
        Value::Object(map) => {
            append_child_task_id_array(map.get("child_task_ids"), output);
            append_child_task_id_array(
                map.get("child_task_enqueue")
                    .and_then(|value| value.get("child_task_ids")),
                output,
            );
            for child in map.values() {
                append_nested_child_task_ids(child, output, depth + 1);
            }
        }
        Value::Array(items) => {
            for item in items {
                append_nested_child_task_ids(item, output, depth + 1);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn append_child_task_id_array(value: Option<&Value>, output: &mut Vec<String>) {
    let Some(items) = value.and_then(Value::as_array) else {
        return;
    };
    for item in items {
        let Some(task_id) = item.as_str().and_then(machine_task_id) else {
            continue;
        };
        if !output.iter().any(|existing| existing == &task_id) {
            output.push(task_id);
        }
    }
}

fn machine_task_id(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return None;
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.' | '/'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn machine_token(value: &str) -> String {
    let token: String = value
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.' | '/'))
        .take(160)
        .collect();
    if token.is_empty() {
        "unspecified".to_string()
    } else {
        token
    }
}

fn child_task_result_projection(status: &str, payload: &Value, result_json: &Value) -> Value {
    let contract = payload.get("child_task_contract").unwrap_or(&Value::Null);
    let child_task_id = contract
        .get("child_task_id")
        .and_then(Value::as_str)
        .or_else(|| payload.get("child_task_id").and_then(Value::as_str))
        .unwrap_or_default();
    let parent_task_id = contract
        .get("parent_task_id")
        .and_then(Value::as_str)
        .or_else(|| payload.get("parent_task_id").and_then(Value::as_str))
        .unwrap_or_default();
    let role = contract
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let required = contract
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status = child_terminal_status(status);
    let failure = (status != "succeeded")
        .then(|| terminal_failure::from_result(result_json))
        .flatten();
    let budget_allocation_id = contract
        .pointer("/scope/budget_allocation_id")
        .and_then(Value::as_str);
    let mut evidence_refs = vec![format!("task:{child_task_id}:result_json")];
    let mut artifact_refs = Vec::new();
    let verification_artifact = child_verification_artifact(child_task_id, result_json);
    let structured_result = (status == "succeeded")
        .then(|| validated_child_structured_result(payload, result_json))
        .flatten();
    for pointer in [
        "/child_task_execution_scope/patch_artifact/patch_ref",
        "/child_task_execution_scope/artifact_refs/0/cleanup_ref",
    ] {
        if let Some(reference) = result_json
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            evidence_refs.push(reference.to_string());
            artifact_refs.push(reference.to_string());
        }
    }
    if verification_artifact.is_some() {
        let reference = format!("task:{child_task_id}:verification");
        evidence_refs.push(reference.clone());
        artifact_refs.push(reference);
    }
    let mut projection = json!({
        "schema_version": CHILD_TASK_SCHEMA_VERSION,
        "parent_task_id": parent_task_id,
        "child_task_id": child_task_id,
        "role": role,
        "required": required,
        "status": status,
        "permission_profile": contract
            .get("permission_profile")
            .and_then(Value::as_str)
            .unwrap_or("read_only"),
        "merge_policy": contract
            .get("merge_policy")
            .and_then(Value::as_str)
            .unwrap_or("structured_findings"),
        "error_code": if status == "succeeded" {
            Value::Null
        } else {
            failure.as_ref().and_then(|value| value.get("error_code")).or_else(|| result_json
                .get("error_code")
                .or_else(|| result_json.get("status_code")))
                .cloned()
                .unwrap_or_else(|| json!("child_task_terminal_not_succeeded"))
        },
        "message_key": if status == "succeeded" {
            json!("clawd.child_task.succeeded")
        } else {
            failure.as_ref().and_then(|value| value.get("message_key")).or_else(|| result_json.get("message_key"))
                .cloned()
                .unwrap_or_else(|| json!("clawd.child_task.not_succeeded"))
        },
        "retryable": failure.as_ref().and_then(|value| value.get("retryable")).or_else(|| result_json.get("retryable")).and_then(Value::as_bool).unwrap_or(
            matches!(status, "failed" | "timed_out" | "cancelled")
        ),
        "evidence_refs": evidence_refs,
        "artifact_refs": artifact_refs,
        "verification_artifact": verification_artifact,
        "budget_allocation_id": budget_allocation_id,
        "budget_consumed": child_budget_consumed(result_json),
        "budget_request": contract.pointer("/scope/budget_request"),
        "effective_budget": contract.get("budget"),
        "effective_allowed_capabilities": contract.pointer("/scope/allowed_capabilities"),
        "effective_capability_call_limits": contract.pointer("/scope/capability_call_limits"),
        "effective_capability_argument_constraints": contract.pointer("/scope/capability_argument_constraints"),
        "finding_refs": if structured_result.is_some() {
            json!([format!("child_task:{child_task_id}:structured_result")])
        } else {
            json!([])
        },
    });
    if let (Some(object), Some(structured_result)) = (projection.as_object_mut(), structured_result)
    {
        object.insert("structured_result".to_string(), structured_result);
    }
    if status == "succeeded"
        && contract["permission_profile"] == "read_only"
        && projection["structured_result"].is_object()
    {
        if let Some(read) = result_json
            .pointer("/task_journal/child_read_observations")
            .filter(|v| {
                v["task_id"] == child_task_id
                    && v["schema_version"] == 1
                    && v["parent_task_id"] == parent_task_id
                    && v["instruction_authority"] == "none"
            })
        {
            projection["read_observations"] = read.clone();
        }
    }
    if let Some(receipts) = execution_receipts::project(child_task_id, result_json) {
        projection["execution_receipts"] = receipts;
    }
    projection
}

fn child_budget_consumed(result_json: &Value) -> Value {
    let summary = result_json
        .pointer("/task_journal/summary")
        .or_else(|| result_json.pointer("/final_result_json/task_journal/summary"))
        .unwrap_or(result_json);
    let metrics = summary.get("task_metrics").unwrap_or(&Value::Null);
    let model_turns = metrics
        .get("llm_calls_per_task")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // Debug step arrays can be compacted; the host cumulative count remains exact.
    let tool_calls = summary
        .pointer("/cost_budget/observed/tool_calls")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            result_json
                .pointer("/task_journal/trace/step_results")
                .or_else(|| {
                    result_json.pointer("/final_result_json/task_journal/trace/step_results")
                })
                .or_else(|| summary.get("step_results"))
                .and_then(Value::as_array)
                .map_or(0, |steps| {
                    steps
                        .iter()
                        .filter(|step| {
                            matches!(
                                step.get("requested_action_type")
                                    .and_then(Value::as_str)
                                    .or_else(|| step.get("action_kind").and_then(Value::as_str)),
                                Some("call_capability" | "call_tool" | "call_skill")
                            )
                        })
                        .count() as u64
                })
        });
    let llm_cost = metrics.get("llm_cost").unwrap_or(&Value::Null);
    let tokens = llm_cost
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(
            llm_cost
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
    let elapsed_ms = metrics
        .get("llm_elapsed_ms_per_task")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    json!({
        "model_turns": model_turns,
        "tool_calls": tool_calls,
        "tokens": tokens,
        "elapsed_ms": elapsed_ms,
    })
}

fn settle_parent_child_budget_allocations(parent_result: &mut Value, child_results: &[Value]) {
    let pointer = if parent_result
        .pointer("/task_checkpoint/boundary_context/task_budget_slice")
        .is_some()
    {
        "/task_checkpoint/boundary_context/task_budget_slice"
    } else {
        "/final_result_json/task_checkpoint/boundary_context/task_budget_slice"
    };
    let Some(slice_value) = parent_result.pointer_mut(pointer) else {
        return;
    };
    let Some(mut slice) =
        crate::task_budget_contract::TaskBudgetSlice::from_machine_json(slice_value)
    else {
        return;
    };
    for result in child_results {
        let Some(allocation_id) = result.get("budget_allocation_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(consumed) = result.get("budget_consumed").cloned().and_then(|value| {
            serde_json::from_value::<crate::task_budget_contract::BudgetUnits>(value).ok()
        }) else {
            continue;
        };
        slice.settle_allocation(allocation_id, consumed);
    }
    *slice_value = slice.to_machine_json();
}

fn child_verification_artifact(child_task_id: &str, result_json: &Value) -> Option<Value> {
    let workflow = result_json
        .pointer("/task_journal/summary/coding_workflow")
        .filter(|value| value.is_object())?;
    Some(json!({
        "schema_version": 1,
        "kind": "child_task_verification",
        "source": "task_journal_coding_workflow",
        "source_ref": format!("task:{child_task_id}:task_journal.coding_workflow"),
        "verification_status": workflow
            .get("verification_status")
            .cloned()
            .unwrap_or_else(|| json!("not_observed")),
        "verification_command_count": workflow
            .get("verification_command_count")
            .cloned()
            .unwrap_or_else(|| json!(0)),
        "verification_commands": workflow
            .get("verification_commands")
            .cloned()
            .unwrap_or_else(|| json!([])),
        "failure_kind_count": workflow
            .get("failure_kind_count")
            .cloned()
            .unwrap_or_else(|| json!(0)),
        "failure_kinds": workflow
            .get("failure_kinds")
            .cloned()
            .unwrap_or_else(|| json!([])),
        "changed_file_count": workflow
            .get("changed_file_count")
            .cloned()
            .unwrap_or_else(|| json!(0)),
        "changed_files": workflow
            .get("changed_files")
            .cloned()
            .unwrap_or_else(|| json!([])),
        "checkpoint_refs": workflow
            .get("checkpoint_refs")
            .cloned()
            .unwrap_or_else(|| json!([])),
        "validation_gate": workflow
            .get("validation_gate")
            .cloned()
            .unwrap_or(Value::Null),
    }))
}

fn child_terminal_lifecycle_projection(
    status: &str,
    payload: &Value,
    result_json: &Value,
) -> Value {
    let contract = payload.get("child_task_contract").unwrap_or(&Value::Null);
    let runtime_deadline_ms = contract
        .pointer("/budget/runtime_deadline_ms")
        .and_then(Value::as_u64)
        .or_else(|| {
            (contract
                .get("schema_version")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                == 1)
                .then(|| {
                    contract
                        .pointer("/budget/timeout_ms")
                        .and_then(Value::as_u64)
                })
                .flatten()
        });
    let mut lifecycle = json!({
        "schema_version": CHILD_TASK_SCHEMA_VERSION,
        "state": child_lifecycle_state(status),
        "thread_state": ChildThreadState::Done.as_str(),
        "execution_state": child_execution_state(status),
        "state_source": "child_task_terminal_projection",
        "parent_task_id": contract
            .get("parent_task_id")
            .and_then(Value::as_str)
            .or_else(|| payload.get("parent_task_id").and_then(Value::as_str))
            .unwrap_or_default(),
        "child_task_id": contract
            .get("child_task_id")
            .and_then(Value::as_str)
            .or_else(|| payload.get("child_task_id").and_then(Value::as_str))
            .unwrap_or_default(),
        "role": contract
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        "required": contract
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "can_poll": false,
        "can_cancel": false,
        "can_pause": false,
        "can_steer": false,
        "can_retry": matches!(status, "failed" | "timeout" | "canceled"),
        "runtime_deadline_ms": runtime_deadline_ms,
        "runtime_deadline_source": if runtime_deadline_ms.is_some() {
            if contract.get("schema_version").and_then(Value::as_u64).unwrap_or(1) == 1 {
                "v1_budget_timeout_ms"
            } else {
                "explicit_runtime_deadline"
            }
        } else {
            "none"
        },
        "tool_timeout": null,
        "stall_timeout": null,
        "lease_expires_at": null,
        "retention_expires_at": null,
    });
    let previous = result_json.get("task_lifecycle").unwrap_or(&Value::Null);
    if let Some(object) = lifecycle.as_object_mut() {
        for field in [
            "timeout_class",
            "timeout_source",
            "tool_timeout",
            "stall_timeout",
            "lease_expires_at",
            "retention_expires_at",
            "cancel_source",
            "runtime_deadline_at",
        ] {
            if let Some(value) = previous.get(field).filter(|value| !value.is_null()) {
                object.insert(field.to_string(), value.clone());
            }
        }
        if status == "canceled" && object.get("cancel_source").is_none() {
            object.insert(
                "cancel_source".to_string(),
                result_json
                    .get("terminal_reason")
                    .cloned()
                    .unwrap_or_else(|| json!("user_cancelled")),
            );
        }
    }
    lifecycle
}

fn child_terminal_status(status: &str) -> &'static str {
    match status {
        "succeeded" => "succeeded",
        "canceled" => "cancelled",
        "timeout" => "timed_out",
        "failed" => "failed",
        _ => "unknown",
    }
}

fn child_lifecycle_state(status: &str) -> &'static str {
    match status {
        "succeeded" => "succeeded",
        "canceled" => "cancelled",
        "timeout" => "timed_out",
        "failed" => "failed",
        _ => "unknown",
    }
}

fn child_execution_state(status: &str) -> &'static str {
    match status {
        "succeeded" => ChildExecutionState::Succeeded.as_str(),
        "canceled" => ChildExecutionState::Cancelled.as_str(),
        "timeout" => ChildExecutionState::TimedOut.as_str(),
        "failed" => ChildExecutionState::Failed.as_str(),
        _ => ChildExecutionState::Failed.as_str(),
    }
}

fn child_task_payload(
    state: &AppState,
    spec: &ChildTaskSpec,
    execution_policy_stamp: Option<&Value>,
    interactive_approval_available: bool,
) -> anyhow::Result<Value> {
    let objective =
        child_task_objective(spec).ok_or_else(|| anyhow::anyhow!("child_objective_missing"))?;
    let mut payload = json!({
        "text": objective,
        "task_role": "subagent_child",
        "parent_task_id": spec.parent_task_id,
        "child_task_id": spec.child_task_id,
        "child_task_contract": spec.to_json(),
        "child_execution": {
            "schema_version": CHILD_TASK_SCHEMA_VERSION,
            "result_projection_version": 2,
            "entrypoint": "agent_loop",
            "permission_profile": spec.permission_profile.as_str(),
            "required": spec.required,
            "merge_policy": spec.merge_policy.as_str(),
            "interactive_approval_available": interactive_approval_available,
        },
    });
    let raw_policy = spec
        .scope
        .get("model_policy")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let policy = crate::agent_runtime_contract::parse_model_policy(raw_policy)
        .map_err(|code| anyhow::anyhow!(code))?;
    let config = claw_core::config::AppConfig::load(&state.reload_ctx.config_path_for_reload)?;
    let resolved = crate::agent_runtime_contract::resolve_model_policy(&config.llm, &policy)
        .map_err(|code| anyhow::anyhow!(code))?;
    let resolved_value = serde_json::to_value(&resolved)?;
    if let Some(object) = payload.as_object_mut() {
        object.insert(
            "_agent_model_selection".to_string(),
            json!({
                "schema_version": 1,
                "provider": resolved.provider,
                "model": resolved.model,
                "authority": "server_validated_model_catalog",
            }),
        );
        object.insert("resolved_model_policy".to_string(), resolved_value);
    }
    if let (Some(object), Some(stamp)) = (payload.as_object_mut(), execution_policy_stamp) {
        object.insert(
            crate::task_execution_policy::POLICY_PAYLOAD_FIELD.to_string(),
            stamp.clone(),
        );
    }
    Ok(payload)
}

fn child_task_objective(spec: &ChildTaskSpec) -> Option<&str> {
    spec.scope
        .get("objective")
        .and_then(Value::as_str)
        .or_else(|| {
            spec.result_contract
                .get("objective")
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn queued_child_task_result(spec: &ChildTaskSpec) -> Value {
    queued_child_task_result_with_readiness(spec, "ready")
}

fn queued_child_task_result_with_readiness(spec: &ChildTaskSpec, readiness: &str) -> Value {
    let capacity_queued = readiness == "blocked_capacity";
    let dependency_queued = readiness == "blocked_dependency";
    json!({
        "schema_version": CHILD_TASK_SCHEMA_VERSION,
        "source": "child_task_enqueue",
        "message_key": "clawd.child_task.queued",
        "child_task": spec.to_json(),
        "task_lifecycle": {
            "schema_version": CHILD_TASK_SCHEMA_VERSION,
            "state": "queued",
            "thread_state": if capacity_queued {
                ChildThreadState::QueuedCapacity.as_str()
            } else if dependency_queued {
                ChildThreadState::Submitted.as_str()
            } else {
                ChildThreadState::Open.as_str()
            },
            "execution_state": if dependency_queued {
                ChildExecutionState::QueuedDependency.as_str()
            } else {
                ChildExecutionState::Queued.as_str()
            },
            "queue_reason": if capacity_queued {
                "session_or_parent_capacity"
            } else if dependency_queued {
                "dependency"
            } else {
                "ready"
            },
            "state_source": "child_task_enqueue",
            "runtime_deadline_ms": spec.budget.runtime_deadline_ms,
            "runtime_deadline_source": if spec.budget.runtime_deadline_ms.is_some() {
                "explicit_runtime_deadline"
            } else {
                "none"
            },
            "tool_timeout": null,
            "stall_timeout": null,
            "lease_expires_at": null,
            "retention_expires_at": null,
            "parent_task_id": spec.parent_task_id,
            "child_task_id": spec.child_task_id,
            "role": spec.role,
            "permission_profile": spec.permission_profile.as_str(),
            "required": spec.required,
            "can_poll": true,
            "can_cancel": true,
            "can_pause": false,
            "can_steer": false,
            "can_retry": false,
        },
    })
}

fn append_parent_child_enqueue_progress(
    db: &rusqlite::Connection,
    parent: &ChildTaskParentContext,
    queued_child_ids: &[String],
    scheduler: &Value,
    now: &str,
) -> anyhow::Result<()> {
    let raw_result_json: Option<String> = db
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id = ?1 LIMIT 1",
            params![parent.parent_task_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let mut result_json = raw_result_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}));
    if !result_json.is_object() {
        result_json = json!({});
    }
    let obj = result_json
        .as_object_mut()
        .expect("object after normalization");
    let mut child_task_ids = obj
        .get("child_task_ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for child_id in queued_child_ids {
        if !child_task_ids
            .iter()
            .any(|value| value.as_str() == Some(child_id.as_str()))
        {
            child_task_ids.push(Value::String(child_id.clone()));
        }
    }
    obj.insert("child_task_ids".to_string(), Value::Array(child_task_ids));
    obj.insert(
        "child_task_enqueue".to_string(),
        json!({
            "schema_version": CHILD_TASK_SCHEMA_VERSION,
            "parent_task_id": parent.parent_task_id,
            "queued_child_count": queued_child_ids.len(),
            "child_task_ids": queued_child_ids,
            "scheduler": scheduler,
        }),
    );
    db.execute(
        "UPDATE tasks
         SET result_json = ?2, updated_at = ?3
         WHERE task_id = ?1 AND status IN ('queued', 'running')",
        params![parent.parent_task_id, result_json.to_string(), now],
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "child_tasks_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "child_budget_accounting_tests.rs"]
mod budget_accounting_tests;
