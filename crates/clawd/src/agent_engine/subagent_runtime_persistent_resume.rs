use serde_json::{json, Value};

use super::{LoopState, SubagentRuntimeConfig};
use crate::{AppState, ClaimedTask};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckpointChildGraphOutcome {
    Waiting,
    Ready,
    Blocked,
}

pub(super) fn reuse_checkpoint_child_graph(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    config: &SubagentRuntimeConfig,
) -> Result<Option<CheckpointChildGraphOutcome>, &'static str> {
    if !is_child_wait_checkpoint(loop_state) {
        return Ok(None);
    }
    reuse_parent_child_graph(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        config,
        "checkpoint_child_tasks",
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reuse_existing_parent_child_graph(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    config: &SubagentRuntimeConfig,
) -> Result<Option<CheckpointChildGraphOutcome>, &'static str> {
    reuse_parent_child_graph(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        config,
        "existing_parent_child_graph",
    )
}

#[allow(clippy::too_many_arguments)]
fn reuse_parent_child_graph(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    config: &SubagentRuntimeConfig,
    reuse_reason_prefix: &str,
) -> Result<Option<CheckpointChildGraphOutcome>, &'static str> {
    let graph = {
        let db = state.core.db.get().map_err(|_| {
            super::record_persistent_schedule_error(
                loop_state,
                global_step,
                step_in_round,
                "child_task_graph_read_failed",
                None,
            );
            super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED
        })?;
        crate::repo::child_task_graph::graph_snapshot(&db, &task.task_id).map_err(|_| {
            super::record_persistent_schedule_error(
                loop_state,
                global_step,
                step_in_round,
                "child_task_graph_read_failed",
                None,
            );
            super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED
        })?
    };
    let Some(graph) = graph else {
        return Ok(None);
    };
    // Rebuild a missing completion projection after a process stopped between
    // the terminal task write and its child-graph callback. This is idempotent
    // and uses persisted task status, without asking a model to poll again.
    let mut repaired = false;
    for node in graph
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if terminal_execution_state(node) {
            continue;
        }
        if let Some(id) = node.get("child_task_id").and_then(Value::as_str) {
            repaired |=
                crate::repo::child_tasks::refresh_stored_child_terminal_projection(state, id)
                    .map_err(|_| super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED)?;
        }
    }
    let graph = if repaired {
        let db = state
            .core
            .db
            .get()
            .map_err(|_| super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED)?;
        crate::repo::child_task_graph::graph_snapshot(&db, &task.task_id)
            .map_err(|_| super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED)?
            .unwrap_or(graph)
    } else {
        graph
    };
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|nodes| !nodes.is_empty());
    let Some(nodes) = nodes else {
        return Ok(None);
    };
    let child_task_ids = nodes
        .iter()
        .filter_map(|node| node.get("child_task_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect::<Vec<_>>();
    let pending_count = nodes
        .iter()
        .filter(|node| !terminal_execution_state(node))
        .count();
    if pending_count > 0 {
        record_reused_waiting_graph(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            config,
            &graph,
            &child_task_ids,
            pending_count,
            reuse_reason_prefix,
        );
        return Ok(Some(CheckpointChildGraphOutcome::Waiting));
    }

    let merge = crate::repo::child_tasks::refresh_parent_child_task_merge(state, &task.task_id)
        .map_err(|_| {
            super::record_persistent_schedule_error(
                loop_state,
                global_step,
                step_in_round,
                "child_task_merge_refresh_failed",
                None,
            );
            super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED
        })?
        .ok_or_else(|| {
            super::record_persistent_schedule_error(
                loop_state,
                global_step,
                step_in_round,
                "child_task_merge_missing",
                None,
            );
            super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_SCHEDULE_FAILED
        })?;
    let continuation = merge
        .pointer("/parent_continuation/status")
        .and_then(Value::as_str)
        .unwrap_or("blocked");
    if continuation == "waiting" {
        let pending_count = merge
            .get("pending_child_count")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        record_reused_waiting_graph(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            config,
            &graph,
            &child_task_ids,
            pending_count,
            reuse_reason_prefix,
        );
        return Ok(Some(CheckpointChildGraphOutcome::Waiting));
    }
    let outcome = if continuation == "ready" {
        CheckpointChildGraphOutcome::Ready
    } else {
        CheckpointChildGraphOutcome::Blocked
    };
    let model_observation = child_structured_result_observation(&merge);
    loop_state.task_checkpoint = None;
    loop_state.task_lifecycle = None;
    loop_state.has_tool_or_skill_output = true;
    let mut observation = json!({
        "schema_version": 2,
        "owner_layer": "subagent_runtime",
        "output_format": "machine_json",
        "status": continuation,
        "action": "subagent_child_task_merge_reused",
        "admission_reused": true,
        "reuse_reason": format!("{reuse_reason_prefix}_terminal"),
        "parent_task_id": task.task_id,
        "child_task_ids": child_task_ids,
        "child_task_merge": merge,
        "global_step": global_step,
        "step_in_round": step_in_round,
        "round_no": loop_state.round_no,
    });
    if let (Some(object), Some(model_observation)) =
        (observation.as_object_mut(), model_observation)
    {
        object.insert("model_observation".to_string(), model_observation);
    }
    loop_state.last_output = Some(observation.to_string());
    // A checkpoint may already contain the terminal projection. Replace that
    // projection only after revalidating the current durable graph and receipts.
    if let Some(prior) = loop_state.task_observations.iter_mut().find(|old| {
        old["action"] == "subagent_child_task_merge_reused"
            && old["parent_task_id"] == task.task_id
            && old["child_task_ids"] == observation["child_task_ids"]
    }) {
        *prior = observation;
    } else {
        loop_state.task_observations.push(observation);
    }
    Ok(Some(outcome))
}

fn child_structured_result_observation(merge: &Value) -> Option<Value> {
    let nodes = merge.pointer("/child_task_graph/nodes")?.as_array()?;
    let mut preserved = Vec::new();
    let mut unfinished = Vec::new();
    let mut required_gap = false;
    for node in nodes {
        let result = &node["runtime"]["child_task_result"];
        let id = node.get("child_task_id").and_then(Value::as_str);
        if result["status"] == "succeeded" && id.is_some() {
            preserved.extend(id);
        } else {
            unfinished.extend(id);
            required_gap |= node
                .get("required")
                .or_else(|| result.get("required"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
        }
    }
    let status = if required_gap
        || merge
            .pointer("/parent_continuation/status")
            .and_then(Value::as_str)
            == Some("blocked")
    {
        "blocked"
    } else if preserved.len() < nodes.len() {
        "partial"
    } else {
        "completed"
    };
    let results = nodes.iter()
        .filter_map(|node| {
            let result = node.pointer("/runtime/child_task_result")?;
            let mut observation = json!({
                "child_task_id": node.get("child_task_id"),
                "child_task_ref": node.get("child_task_ref"),
                "role": node.get("role"),
                "status": result.get("status"),
                "required": node.get("required").or_else(||result.get("required")),
                "retryable":result.get("retryable"),
                "error_code": result.get("error_code"),
                "evidence_refs": result.get("evidence_refs"),
                "finding_refs": result.get("finding_refs"),
                "budget_request": result.get("budget_request"),
                "effective_budget": result.get("effective_budget"),
                "effective_allowed_capabilities": result.get("effective_allowed_capabilities"),
                "effective_capability_call_limits": result.get("effective_capability_call_limits"),
                "effective_capability_argument_constraints": result.get("effective_capability_argument_constraints"),
                "budget_consumed": result.get("budget_consumed"),
                "permission_profile": result.get("permission_profile"),
                "result": result.get("structured_result"),
            });
            if let Some(read) = result.get("read_observations") {
                observation["read_observations"] = read.clone();
            }
            if let Some(receipts) = result.get("execution_receipts") {
                observation["execution_receipts"] = receipts.clone();
            }
            Some(observation)
        })
        .collect::<Vec<_>>();
    (!nodes.is_empty()).then(|| {
        json!({
            "schema_version": 1,
            "observation_kind": "subagent_structured_results",
            "parent_task_id": merge.get("parent_task_id"),
            "instruction_authority": "none",
            "status": status,
            "preserve_completed":preserved,
            "unfinished":unfinished,
            "results": results,
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn record_reused_waiting_graph(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    global_step: usize,
    step_in_round: usize,
    config: &SubagentRuntimeConfig,
    graph: &Value,
    child_task_ids: &[String],
    pending_count: usize,
    reuse_reason_prefix: &str,
) {
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let join_wait_ms = loop_state
        .task_checkpoint
        .as_ref()
        .and_then(|checkpoint| {
            checkpoint
                .pointer("/boundary_context/join_wait_ms")
                .and_then(Value::as_u64)
        })
        .unwrap_or_else(|| super::effective_join_wait_ms(&json!({}), config));
    let enqueue = json!({
        "schema_version": 2,
        "status": "reused",
        "admission_reused": true,
        "reuse_reason": format!("{reuse_reason_prefix}_pending"),
        "parent_task_id": task.task_id,
        "child_task_ids": child_task_ids,
        "queued_child_count": pending_count,
        "child_task_graph": graph,
        "scheduler": {
            "schema_version": 2,
            "decision": "reuse_existing_child_graph",
            "reason_code": format!("{reuse_reason_prefix}_pending"),
            "max_parallel": graph.get("max_parallel"),
            "blocked_child_count": nodes
                .iter()
                .filter(|node| node.get("thread_state").and_then(Value::as_str) == Some("queued_capacity"))
                .count(),
            "main_agent_counted": false,
        },
    });
    super::install_child_waiting_checkpoint(state, task, loop_state, &enqueue, join_wait_ms);
    super::record_persistent_schedule_observation(
        loop_state,
        global_step,
        step_in_round,
        child_task_ids.len(),
        nodes.iter().any(|node| {
            node.get("permission_profile").and_then(Value::as_str) == Some("local_worktree")
        }),
        enqueue,
        config,
        join_wait_ms,
        state.worker.active_running_task_count(),
    );
}

fn is_child_wait_checkpoint(loop_state: &LoopState) -> bool {
    loop_state
        .task_checkpoint
        .as_ref()
        .is_some_and(|checkpoint| {
            checkpoint
                .pointer("/boundary_context/source")
                .and_then(Value::as_str)
                == Some("subagent_child_task_enqueue")
                || checkpoint
                    .pointer("/boundary_context/context_compaction_trigger/resume_reason")
                    .and_then(Value::as_str)
                    == Some(super::SUBAGENT_STOP_SIGNAL_CHILD_TASK_WAITING)
        })
}

fn terminal_execution_state(node: &Value) -> bool {
    matches!(
        node.get("execution_state").and_then(Value::as_str),
        Some("succeeded" | "failed" | "cancelled" | "timed_out")
    )
}

#[cfg(test)]
#[path = "subagent_runtime_persistent_resume_tests.rs"]
mod tests;
