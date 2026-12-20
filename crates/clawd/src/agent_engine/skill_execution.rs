use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::{
    build_resume_context_error, classify_skill_failure_recovery, ensure_task_running,
    register_failed_step_output, register_failed_step_structured_error_fields,
    register_file_path_output, register_step_output, remember_written_file_alias,
    AgentLoopGuardPolicy, AppState, ClaimedTask, LoopState, SkillActionOutcome,
    WriteFileEffectivePath, TASK_CANCELED_ERR,
};
use crate::repo;

#[path = "child_task_execution_policy.rs"]
pub(super) mod child_task_execution_policy;
#[path = "skill_execution_auto_sudo.rs"]
mod skill_execution_auto_sudo;
#[path = "skill_execution_evidence.rs"]
mod skill_execution_evidence;
#[path = "skill_execution_observations.rs"]
mod skill_execution_observations;
#[path = "skill_execution_preflight.rs"]
mod skill_execution_preflight;
#[path = "skill_execution_subagent.rs"]
mod skill_execution_subagent;
#[path = "skill_output_contract.rs"]
mod skill_output_contract;

use child_task_execution_policy::{
    child_capability_budget_error, child_task_execution_policy_error,
};
#[cfg(test)]
use skill_execution_auto_sudo::build_auto_sudo_retry_args;
use skill_execution_auto_sudo::{
    publish_failure_recovery_progress, skill_error_observation_or_raw, skill_error_progress_token,
    try_auto_sudo_retry_after_permission_denied,
};
#[cfg(test)]
use skill_execution_evidence::admitted_extra_field_exists;
use skill_execution_evidence::{
    matrix_admitted_external_evidence_output, merge_isolation_artifact_refs,
    register_structured_extra_file_path_outputs, skill_extra_requests_user_input,
    structured_extra_evidence_output,
};
#[cfg(test)]
use skill_execution_observations::record_post_tool_use_observation;
use skill_execution_observations::{
    log_step_journal_summary, record_hook_evaluation_observation,
    record_mcp_tool_execution_observation, record_permission_request_hook,
    record_post_tool_use_hook_observations,
};
use skill_execution_preflight::{
    capability_isolation_artifact_refs, capability_isolation_policy_error,
    cross_task_private_artifact_argument_error, evidence_policy_action_policy_error,
    handle_preflight_argument_failure, structured_observation_path_argument_error,
    unresolved_runtime_template_argument_error,
};
pub(super) use skill_execution_subagent::record_subagent_step_execution as record_resumed_subagent_step;
pub(super) use skill_execution_subagent::{resumed_subagent_step_number, SUBAGENT_SKILL};
use skill_execution_subagent::{
    normalize_subagent_stop_signal, record_subagent_hook_stage, record_subagent_step_execution,
};
pub(crate) use skill_output_contract::validate_skill_output_contract;
use skill_output_contract::{enforce_skill_output_contract, skill_input_contract_error};

pub(super) fn validate_skill_input_contract_for_runtime(
    state: &AppState,
    normalized_skill: &str,
    args: &Value,
) -> Result<(), String> {
    skill_input_contract_error(state, normalized_skill, args).map_or(Ok(()), Err)
}

async fn run_with_tool_budget_timeout<F>(
    tool_timeout: Option<(u64, &'static str)>,
    cancellation: Option<CancellationToken>,
    execute: F,
) -> Result<String, String>
where
    F: Future<Output = Result<String, String>>,
{
    let bounded_execute = async move {
        let Some((timeout_seconds, timeout_class)) = tool_timeout else {
            return execute.await;
        };
        match tokio::time::timeout(Duration::from_secs(timeout_seconds), execute).await {
            Ok(result) => result,
            Err(_) => Err(json!({
                "schema_version": 1,
                "status_code": "agent_tool_timeout",
                "error_code": "agent_tool_timeout",
                "timeout_class": timeout_class,
                "timeout_seconds": timeout_seconds,
                "resumable": false,
            })
            .to_string()),
        }
    };
    if let Some(cancellation) = cancellation {
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(TASK_CANCELED_ERR.to_string()),
            result = bounded_execute => result,
        }
    } else {
        bounded_execute.await
    }
}

async fn run_mcp_tool_observation(
    state: &AppState,
    task: &ClaimedTask,
    capability: &str,
    args: Value,
) -> Result<(String, Value), String> {
    let scope = crate::capability_map::TaskMcpScope::resolve(state, task);
    let outcome = state
        .core
        .mcp_runtime
        .call_scoped(
            capability,
            args,
            state.worker.task_cancellation_token(&task.task_id),
            |name| scope.allows(name),
        )
        .await
        .map_err(|error| {
            json!({
                "error_code": error.code(),
                "message_key": error.code(),
                "adapter_kind": "mcp_tool",
            })
            .to_string()
        })?;
    let outcome_json = serde_json::to_value(&outcome).map_err(|_| {
        json!({
            "error_code": "mcp_result_serialize_failed",
            "message_key": "mcp_result_serialize_failed",
            "adapter_kind": "mcp_tool",
        })
        .to_string()
    })?;
    let raw = serde_json::to_string(&outcome).map_err(|_| {
        json!({
            "error_code": "mcp_result_serialize_failed",
            "message_key": "mcp_result_serialize_failed",
            "adapter_kind": "mcp_tool",
        })
        .to_string()
    })?;
    Ok((
        raw,
        json!({
            "adapter_kind": "mcp_tool",
            "mcp_result": outcome_json,
        }),
    ))
}

#[cfg(test)]
use skill_execution_preflight::{
    contains_unresolved_runtime_template_arg, preflight_failure_metadata,
    preflight_permission_decision,
};

fn remember_skill_metadata(loop_state: &mut LoopState, normalized_skill: &str) {
    loop_state
        .output_vars
        .insert("last_skill_name".to_string(), normalized_skill.to_string());
}

fn capability_result_name_for_action<'a>(
    action: &'a crate::AgentAction,
    normalized_skill: &'a str,
) -> &'a str {
    match action {
        crate::AgentAction::CallCapability { capability, .. } => capability,
        _ => normalized_skill,
    }
}

fn successful_action_resolves_resource_wait(
    loop_state: &LoopState,
    normalized_skill: &str,
    action_args: &Value,
) -> bool {
    loop_state
        .resource_wait_replay_action
        .as_ref()
        .is_some_and(|pending| {
            pending.tool_or_skill == normalized_skill && pending.args == *action_args
        })
}

async fn handle_skill_step_success(
    state: &AppState,
    task: &ClaimedTask,
    loop_state: &mut LoopState,
    fingerprint: &str,
    step_execution: &crate::executor::StepExecutionResult,
    global_step: usize,
    step_in_round: usize,
    normalized_skill: &str,
    action_trace_kind: &str,
    args_summary: &str,
    action_args: &Value,
    out: &str,
    action_effect: crate::execution_recipe::ActionEffect,
    validation_observation: crate::execution_recipe::ValidationObservation,
    structured_extra: Option<&Value>,
    write_file_effective_path: Option<&WriteFileEffectivePath>,
    read_file_requested_path: Option<&str>,
) -> Result<SkillActionOutcome, String> {
    ensure_task_running(state, task)?;
    remember_skill_metadata(loop_state, normalized_skill);
    crate::execution_recipe::apply_target_scope_progress(
        &mut loop_state.execution_recipe,
        state,
        normalized_skill,
        action_args,
        true,
    );
    if let Some((original_path, _effective_path, user_visible_path)) = write_file_effective_path {
        remember_written_file_alias(loop_state, original_path, user_visible_path);
        register_file_path_output(
            loop_state,
            global_step,
            step_in_round,
            &format!("skill.{normalized_skill}"),
            user_visible_path,
        );
    } else if let Some(path) = read_file_requested_path {
        register_file_path_output(
            loop_state,
            global_step,
            step_in_round,
            &format!("skill.{normalized_skill}"),
            path,
        );
    }
    register_structured_extra_file_path_outputs(
        loop_state,
        global_step,
        step_in_round,
        normalized_skill,
        structured_extra,
    );
    crate::append_subtask_result(
        &mut loop_state.subtask_results,
        global_step,
        &format!("skill({normalized_skill})"),
        true,
        out,
    );
    let mut stop_signal = None;
    let mut mark_successful_fingerprint = true;
    match &validation_observation {
        crate::execution_recipe::ValidationObservation::Passed => {
            record_latest_validation_result(
                loop_state,
                normalized_skill,
                action_args,
                global_step,
                step_in_round,
                "passed",
                "validation_passed",
                action_effect,
            );
            crate::execution_recipe::apply_action_effect_success(
                &mut loop_state.execution_recipe,
                action_effect,
            );
            super::maybe_publish_execution_recipe_phase_hint(state, task, loop_state);
        }
        crate::execution_recipe::ValidationObservation::Failed(detail) => {
            record_latest_validation_result(
                loop_state,
                normalized_skill,
                action_args,
                global_step,
                step_in_round,
                "failed",
                "validation_failed",
                action_effect,
            );
            crate::execution_recipe::apply_action_effect_failure(
                &mut loop_state.execution_recipe,
                action_effect,
            );
            register_failed_step_output(
                loop_state,
                global_step,
                step_in_round,
                &format!("skill.{normalized_skill}"),
                &format!("skill({normalized_skill})"),
                detail,
            );
            super::maybe_publish_execution_recipe_phase_hint(state, task, loop_state);
            loop_state.history_compact.push(format!(
                "round={} step={} skill={} validation_failed={}",
                loop_state.round_no,
                step_in_round,
                normalized_skill,
                crate::truncate_for_agent_trace(detail)
            ));
            mark_successful_fingerprint = false;
            if loop_state.execution_recipe.is_active() {
                stop_signal = Some(
                    crate::execution_recipe::stop_signal_for_validation_failure(
                        &loop_state.execution_recipe,
                    )
                    .to_string(),
                );
            } else if validation_failure_requires_workspace_repair(loop_state, action_effect) {
                loop_state.has_recoverable_failure_context = true;
                stop_signal = Some("recoverable_failure_continue_round".to_string());
            }
        }
        crate::execution_recipe::ValidationObservation::Inconclusive => {
            record_latest_validation_result(
                loop_state,
                normalized_skill,
                action_args,
                global_step,
                step_in_round,
                "inconclusive",
                "validation_inconclusive",
                action_effect,
            );
            crate::execution_recipe::apply_action_effect_failure(
                &mut loop_state.execution_recipe,
                action_effect,
            );
            register_failed_step_output(
                loop_state,
                global_step,
                step_in_round,
                &format!("skill.{normalized_skill}"),
                &format!("skill({normalized_skill})"),
                "validation result was inconclusive",
            );
            super::maybe_publish_execution_recipe_phase_hint(state, task, loop_state);
            if action_effect.validates {
                loop_state.history_compact.push(format!(
                    "round={} step={} skill={} validation_inconclusive",
                    loop_state.round_no, step_in_round, normalized_skill
                ));
                mark_successful_fingerprint = false;
                if loop_state.execution_recipe.is_active() {
                    stop_signal = Some(
                        crate::execution_recipe::stop_signal_for_validation_failure(
                            &loop_state.execution_recipe,
                        )
                        .to_string(),
                    );
                } else if validation_failure_requires_workspace_repair(loop_state, action_effect) {
                    loop_state.has_recoverable_failure_context = true;
                    stop_signal = Some("recoverable_failure_continue_round".to_string());
                }
            } else {
                crate::execution_recipe::apply_action_effect_success(
                    &mut loop_state.execution_recipe,
                    crate::execution_recipe::ActionEffect {
                        observes: action_effect.observes,
                        mutates: action_effect.mutates,
                        validates: false,
                    },
                );
            }
        }
    }
    let (ledger_status, ledger_error_kind, ledger_reason) = match &validation_observation {
        crate::execution_recipe::ValidationObservation::Passed => (
            crate::executor::StepExecutionStatus::Ok,
            None,
            "completed_with_observation",
        ),
        crate::execution_recipe::ValidationObservation::Failed(detail) => (
            crate::executor::StepExecutionStatus::Error,
            Some("validation_failed"),
            detail.as_str(),
        ),
        crate::execution_recipe::ValidationObservation::Inconclusive if action_effect.validates => {
            (
                crate::executor::StepExecutionStatus::Error,
                Some("validation_inconclusive"),
                "validation result was inconclusive",
            )
        }
        crate::execution_recipe::ValidationObservation::Inconclusive => (
            crate::executor::StepExecutionStatus::Ok,
            None,
            "completed_with_inconclusive_non_validation_observation",
        ),
    };
    let current_result = loop_state.capability_results.last().filter(|result| {
        result.provenance.get("step_id").and_then(Value::as_str)
            == Some(step_execution.step_id.as_str())
    });
    let ledger_job_id = current_result
        .and_then(|result| result.continuation.as_ref())
        .filter(|continuation| {
            continuation.kind == claw_core::capability_result::ContinuationKind::Poll
        })
        .and_then(|continuation| continuation.reference.clone());
    let ledger_observed_output =
        current_result.and_then(super::observed_output::structured_capability_observation);
    super::attempt_ledger::record_attempt(
        loop_state,
        normalized_skill,
        args_summary,
        ledger_status,
        ledger_observed_output.as_deref().unwrap_or(out),
        ledger_error_kind,
        ledger_reason,
    );
    if matches!(ledger_status, crate::executor::StepExecutionStatus::Ok)
        && successful_action_resolves_resource_wait(loop_state, normalized_skill, action_args)
    {
        loop_state.resource_wait_attempts = 0;
        loop_state.resource_wait_replay_action = None;
    }
    if let Some(entry) = loop_state.attempt_ledger_entries.last_mut() {
        entry.execution_step_id = Some(step_execution.step_id.clone());
        entry.async_job_id = ledger_job_id;
        if step_execution.is_ok()
            && entry.async_job_id.is_none()
            && entry.status == "ok"
            && step_execution.skill == crate::skills::RUN_COMMAND_SKILL
        {
            entry.exit_code = step_execution
                .output
                .as_deref()
                .and_then(|output| serde_json::from_str::<serde_json::Value>(output).ok())
                .and_then(|value| value.get("exit_code")?.as_i64());
        }
        if entry.async_job_id.is_some() {
            entry.status = "waiting".to_string();
            entry.why_not_satisfied = "async_job_pending".to_string();
        }
    }
    let had_observed_output = !out.trim().is_empty();
    if had_observed_output {
        loop_state.has_tool_or_skill_output = true;
        let hint = if args_summary.is_empty() {
            super::encode_progress_i18n(
                "telegram.progress.skill_completed",
                &[("skill", normalized_skill)],
            )
        } else {
            super::encode_progress_i18n(
                "telegram.progress.skill_completed_with_args",
                &[("skill", normalized_skill), ("args_summary", args_summary)],
            )
        };
        super::append_progress_hint(state, task, &mut loop_state.progress_messages, hint);
    }
    register_step_output(
        loop_state,
        global_step,
        step_in_round,
        &format!("skill.{normalized_skill}"),
        out,
    );
    if mark_successful_fingerprint {
        *loop_state
            .successful_action_fingerprints
            .entry(fingerprint.to_string())
            .or_insert(0) += 1;
    } else {
        *loop_state
            .failed_action_fingerprints
            .entry(fingerprint.to_string())
            .or_insert(0) += 1;
    }
    if matches!(ledger_status, crate::executor::StepExecutionStatus::Ok)
        && had_observed_output
        && skill_extra_requests_user_input(structured_extra)
    {
        loop_state.pending_user_input_required = true;
        loop_state.last_user_visible_respond = Some(out.to_string());
        super::append_delivery_message(
            &task.task_id,
            &mut loop_state.delivery_messages,
            out.to_string(),
        );
        loop_state.history_compact.push(format!(
            "round={} step={} skill={} requires_user_input",
            loop_state.round_no, step_in_round, normalized_skill
        ));
        stop_signal = Some("skill_requires_user_input".to_string());
    }
    info!(
        "executor_result_ok task_id={} round={} step={} type={} output={} trace_only=raw_not_delivery",
        task.task_id,
        loop_state.round_no,
        step_in_round,
        action_trace_kind,
        crate::truncate_for_log(out)
    );
    loop_state.history_compact.push(format!(
        "round={} step={} skill={} ok",
        loop_state.round_no, step_in_round, normalized_skill
    ));
    debug!(
        "step_execution_result step_id={} skill={} status={} started_at={} finished_at={}",
        step_execution.step_id,
        step_execution.skill,
        step_execution.status.as_str(),
        step_execution.started_at,
        step_execution.finished_at
    );
    let isolation_artifact_refs =
        capability_isolation_artifact_refs(state, &task.task_id, normalized_skill, action_args);
    let evidence_output = matrix_admitted_external_evidence_output(
        state,
        normalized_skill,
        action_args,
        out,
        structured_extra,
    )
    .or_else(|| structured_extra_evidence_output(out, structured_extra));
    let evidence_output =
        merge_isolation_artifact_refs(evidence_output, out, &isolation_artifact_refs);
    let journal_step_execution = evidence_output
        .map(|evidence_output| crate::executor::StepExecutionResult {
            output: Some(evidence_output),
            ..step_execution.clone()
        })
        .unwrap_or_else(|| step_execution.clone());
    loop_state
        .executed_step_results
        .push(journal_step_execution.clone());
    log_step_journal_summary(
        task,
        loop_state.round_no,
        step_in_round,
        action_trace_kind,
        loop_state
            .execution_recipe
            .is_active()
            .then(|| loop_state.execution_recipe.phase_summary_line())
            .as_deref(),
        &journal_step_execution,
    );
    if stop_signal.is_none() {
        stop_signal = super::async_start_checkpoint::publish_pending_async_job_start_checkpoint(
            state,
            task,
            loop_state,
            normalized_skill,
            global_step,
            step_in_round,
            structured_extra,
        )?;
    }
    // Raw skill output stays trace/evidence unless the skill explicitly marks it as a user-input prompt.
    let ended_with_user_visible_output =
        stop_signal.as_deref() == Some("skill_requires_user_input");
    Ok(SkillActionOutcome {
        ended_with_user_visible_output,
        stop_signal,
        continue_in_round: false,
    })
}

fn validation_failure_requires_workspace_repair(
    loop_state: &LoopState,
    action_effect: crate::execution_recipe::ActionEffect,
) -> bool {
    action_effect.validates
        && (loop_state.last_written_file_path.is_some()
            || !loop_state.written_file_aliases.is_empty())
}

fn record_latest_validation_result(
    loop_state: &mut LoopState,
    normalized_skill: &str,
    args: &Value,
    global_step: usize,
    step_in_round: usize,
    status: &'static str,
    status_code: &'static str,
    action_effect: crate::execution_recipe::ActionEffect,
) {
    if !action_effect.validates {
        return;
    }
    let verification_scope = args
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(|_| "command")
        .unwrap_or("capability");
    loop_state.latest_validation_result = Some(json!({
        "schema_version": 1,
        "source": "agent_loop_step_validation",
        "status": status,
        "status_code": status_code,
        "verification_scope": verification_scope,
        "skill": normalized_skill,
        "global_step": global_step,
        "step_in_round": step_in_round,
    }));
}

fn invalidate_latest_validation_after_mutation_attempt(
    loop_state: &mut LoopState,
    action_effect: crate::execution_recipe::ActionEffect,
) {
    if action_effect.mutates {
        loop_state.latest_validation_result = None;
    }
}

fn validation_observation_with_process_status(
    normalized_skill: &str,
    args: &Value,
    process_succeeded: bool,
    observation: crate::execution_recipe::ValidationObservation,
) -> crate::execution_recipe::ValidationObservation {
    if matches!(
        observation,
        crate::execution_recipe::ValidationObservation::Inconclusive
    ) && process_succeeded
        && normalized_skill == "run_cmd"
        && args
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(crate::execution_recipe::run_cmd_successful_exit_is_validation)
    {
        crate::execution_recipe::ValidationObservation::Passed
    } else {
        observation
    }
}

fn resource_wait_replay_action(
    state: &AppState,
    actions: &[crate::AgentAction],
    idx: usize,
    normalized_skill: &str,
    recovery_args: Option<&Value>,
) -> Option<super::ResourceWaitReplayAction> {
    let action = actions.get(idx)?;
    let (action_ref, args) = match action {
        crate::AgentAction::CallCapability { capability, args } => {
            (capability.trim().to_string(), args.clone())
        }
        crate::AgentAction::CallSkill { args, .. } | crate::AgentAction::CallTool { args, .. } => {
            let args = recovery_args.unwrap_or(args);
            let action_token = args
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let action_ref = state
                .skill_manifest(normalized_skill)
                .and_then(|manifest| {
                    claw_core::skill_registry::select_planner_capability_mapping(
                        &manifest.planner_capabilities,
                        action_token,
                    )
                    .map(|mapping| mapping.name.trim().to_string())
                })
                .filter(|value| !value.is_empty())?;
            (action_ref, args.clone())
        }
        _ => return None,
    };
    if action_ref.is_empty() || !args.is_object() {
        return None;
    }
    Some(super::ResourceWaitReplayAction {
        tool_or_skill: normalized_skill.to_string(),
        action_ref,
        args,
        continuation_actions: actions.iter().skip(idx + 1).cloned().collect(),
    })
}

fn compact_repeated_resource_admission_results(
    loop_state: &mut LoopState,
    current_step: &crate::executor::StepExecutionResult,
) {
    if let Some(latest_index) = loop_state.capability_results.len().checked_sub(1) {
        let latest = &loop_state.capability_results[latest_index];
        if latest.error.as_ref().map(|error| error.code.as_str())
            == Some("resource_admission_unavailable")
        {
            let capability = latest.capability.clone();
            let action = latest.action.clone();
            let mut index = 0usize;
            loop_state.capability_results.retain(|result| {
                let is_same_wait = result.error.as_ref().map(|error| error.code.as_str())
                    == Some("resource_admission_unavailable")
                    && result.capability == capability
                    && result.action == action;
                let keep = !is_same_wait || index == latest_index;
                index += 1;
                keep
            });
        }
    }
    loop_state.executed_step_results.retain(|result| {
        result.skill != current_step.skill
            || !result
                .error
                .as_deref()
                .is_some_and(crate::skills::is_retryable_resource_admission_error)
    });
}

async fn handle_skill_step_failure(
    state: &AppState,
    task: &ClaimedTask,
    step_execution: &crate::executor::StepExecutionResult,
    actions: &[crate::AgentAction],
    round_steps: &[String],
    loop_state: &mut LoopState,
    idx: usize,
    global_step: usize,
    step_in_round: usize,
    goal: &str,
    user_text: &str,
    policy: &AgentLoopGuardPolicy,
    normalized_skill: &str,
    recovery_args: Option<&Value>,
    err: &str,
    action_trace_kind: &str,
) -> Result<Option<String>, String> {
    let error_observation = skill_error_observation_or_raw(normalized_skill, err);
    let progress_error = skill_error_progress_token(normalized_skill, err);
    let resource_admission_error = crate::skills::is_retryable_resource_admission_error(err);
    let ledger_args_summary = recovery_args
        .map(|args| {
            super::build_safe_skill_args_summary(args, super::PROGRESS_ARGS_SUMMARY_MAX_LEN)
        })
        .unwrap_or_default();
    super::attempt_ledger::record_attempt(
        loop_state,
        normalized_skill,
        &ledger_args_summary,
        crate::executor::StepExecutionStatus::Error,
        "",
        None,
        &error_observation,
    );
    if resource_admission_error {
        loop_state.resource_wait_attempts = loop_state.resource_wait_attempts.saturating_add(1);
        super::attempt_ledger::compact_repeated_resource_admission_attempts(loop_state);
        compact_repeated_resource_admission_results(loop_state, step_execution);
        loop_state.resource_wait_replay_action =
            resource_wait_replay_action(state, actions, idx, normalized_skill, recovery_args);
    } else {
        if let Some(fingerprint) = loop_state.last_actions_fingerprint.as_deref() {
            *loop_state
                .failed_action_fingerprints
                .entry(fingerprint.to_string())
                .or_insert(0) += 1;
        }
    }
    let effect = recovery_args
        .map(|args| {
            crate::execution_recipe::apply_target_scope_progress(
                &mut loop_state.execution_recipe,
                state,
                normalized_skill,
                args,
                false,
            );
            crate::execution_recipe::classify_skill_action_effect(state, normalized_skill, args)
        })
        .unwrap_or_default();
    crate::execution_recipe::apply_action_effect_failure(&mut loop_state.execution_recipe, effect);
    super::maybe_publish_execution_recipe_phase_hint(state, task, loop_state);
    crate::append_subtask_result(
        &mut loop_state.subtask_results,
        global_step,
        &format!("skill({normalized_skill})"),
        false,
        &error_observation,
    );
    info!(
        "executor_result_error task_id={} round={} step={} type={} error={}",
        task.task_id,
        loop_state.round_no,
        step_in_round,
        action_trace_kind,
        crate::truncate_for_log(&error_observation)
    );
    loop_state
        .executed_step_results
        .push(step_execution.clone());
    log_step_journal_summary(
        task,
        loop_state.round_no,
        step_in_round,
        action_trace_kind,
        loop_state
            .execution_recipe
            .is_active()
            .then(|| loop_state.execution_recipe.phase_summary_line())
            .as_deref(),
        step_execution,
    );
    if let Some(policy_block) = crate::skills::parse_policy_block_error(err) {
        register_failed_step_output(
            loop_state,
            global_step,
            step_in_round,
            &format!("skill.{normalized_skill}"),
            &format!("skill({normalized_skill})"),
            &error_observation,
        );
        let message =
            compose_policy_block_delivery(state, task, goal, user_text, &policy_block).await;
        super::append_delivery_message(&task.task_id, &mut loop_state.delivery_messages, message);
        loop_state.history_compact.push(format!(
            "round={} step={} skill={} policy_block reason={}",
            loop_state.round_no, step_in_round, normalized_skill, policy_block.reason_code
        ));
        return Ok(Some("policy_block_user_visible".to_string()));
    }
    if let Some(stop_reason) = try_auto_sudo_retry_after_permission_denied(
        state,
        task,
        loop_state,
        global_step,
        step_in_round,
        goal,
        user_text,
        normalized_skill,
        recovery_args,
        err,
    )
    .await?
    {
        return Ok(stop_reason);
    }
    if let Some(stop_reason) = classify_skill_failure_recovery(
        state,
        actions,
        idx,
        policy.max_actions_per_turn,
        normalized_skill,
        recovery_args,
        err,
    ) {
        let stop_reason = if crate::skills::is_retryable_resource_admission_error(err)
            && loop_state.resource_wait_replay_action.is_some()
        {
            "resource_admission_wait"
        } else {
            stop_reason
        };
        register_failed_step_output(
            loop_state,
            global_step,
            step_in_round,
            &format!("skill.{normalized_skill}"),
            &format!("skill({normalized_skill})"),
            &error_observation,
        );
        register_failed_step_structured_error_fields(
            loop_state,
            &format!("skill.{normalized_skill}"),
            err,
        );
        if resource_admission_error {
            loop_state.history_compact.push(format!(
                "round={} step={} skill={} error_code=resource_admission_unavailable recovery=wait_background",
                loop_state.round_no, step_in_round, normalized_skill
            ));
        } else {
            loop_state.history_compact.push(format!(
                "round={} step={} skill={} failed error={}",
                loop_state.round_no,
                step_in_round,
                normalized_skill,
                crate::truncate_for_agent_trace(&error_observation)
            ));
        }
        publish_failure_recovery_progress(
            state,
            task,
            loop_state,
            step_in_round,
            normalized_skill,
            &progress_error,
            stop_reason,
        );
        return Ok(Some(stop_reason.to_string()));
    }
    let resume_err = build_resume_context_error(
        state,
        task,
        actions,
        round_steps,
        user_text,
        goal,
        &loop_state.subtask_results,
        &loop_state.delivery_messages,
        step_in_round,
        &format!("skill({normalized_skill})"),
        &error_observation,
        Some(err),
    )
    .await;
    register_failed_step_output(
        loop_state,
        global_step,
        step_in_round,
        &format!("skill.{normalized_skill}"),
        &format!("skill({normalized_skill})"),
        &error_observation,
    );
    register_failed_step_structured_error_fields(
        loop_state,
        &format!("skill.{normalized_skill}"),
        err,
    );
    let Some((user_error, resume_payload)) = crate::parse_resume_context_error(&resume_err) else {
        return Err(resume_err);
    };
    loop_state.pending_resume_failure_user_error = Some(user_error);
    loop_state.pending_resume_context = Some(
        resume_payload
            .get("resume_context")
            .cloned()
            .unwrap_or(resume_payload),
    );
    loop_state.last_stop_signal = Some("resume_failure".to_string());
    Ok(Some("resume_failure".to_string()))
}

async fn compose_policy_block_delivery(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    policy_block: &crate::skills::PolicyBlockError,
) -> String {
    let language_hint = crate::language_policy::task_response_language_hint(state, task, user_text);
    let default_text =
        crate::skills::policy_block_default_text(state, task, user_text, policy_block);
    let mut policy_boundary = policy_block.policy_boundary.clone();
    policy_boundary.push("blocked_action_execution_claim_allowed=false".to_string());
    policy_boundary.push("expose_raw_policy_payload=false".to_string());
    policy_boundary.push("expose_internal_action_names=false".to_string());
    let contract = crate::fallback::UserResponseContract::policy_block(
        &policy_block.reason_code,
        user_text,
        goal,
        policy_block.observed_facts.clone(),
        policy_boundary,
        &language_hint,
    );
    crate::fallback::compose_user_response_from_contract_with_default(
        state,
        task,
        &contract,
        crate::fallback::ClarifyFallbackSource::PolicyBlock,
        &default_text,
    )
    .await
}

pub(super) async fn execute_prepared_skill_action(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    actions: &[crate::AgentAction],
    round_steps: &[String],
    loop_state: &mut LoopState,
    policy: &AgentLoopGuardPolicy,
    idx: usize,
    action: &crate::AgentAction,
    requested_capability: Option<&str>,
    fingerprint: &str,
    global_step: usize,
    step_in_round: usize,
    normalized_skill: &str,
    child_policy_skill: &str,
    child_policy_args: &Value,
    exec_args: Value,
    recovery_args: Option<Value>,
    write_file_effective_path: Option<WriteFileEffectivePath>,
    read_file_requested_path: Option<String>,
    args_summary: String,
    action_trace_kind: &str,
) -> Result<SkillActionOutcome, String> {
    let classification_args = recovery_args.as_ref().unwrap_or(&exec_args);
    let result_capability = requested_capability
        .map(str::trim)
        .filter(|capability| !capability.is_empty())
        .unwrap_or_else(|| capability_result_name_for_action(action, normalized_skill));
    if let Some(reason_code) =
        crate::task_execution_policy::execution_policy_authorization_error(state, task)
    {
        let error = crate::skills::policy_block_error(
            reason_code,
            vec![format!("task_id: {}", task.task_id)],
            vec![
                "action=execute_agent_step".to_string(),
                "required_authority=enabled_admin_key".to_string(),
                format!(
                    "decision={}",
                    crate::policy_decision::PolicyDecision::Deny.as_token()
                ),
            ],
        );
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &error,
            action_trace_kind,
        );
    }
    if let Some(err) =
        child_task_execution_policy_error(state, task, child_policy_skill, child_policy_args)
            .or_else(|| {
                child_capability_budget_error(
                    state,
                    task,
                    loop_state,
                    child_policy_skill,
                    child_policy_args,
                )
            })
    {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if normalized_skill == "subagent" {
        record_subagent_hook_stage(
            state,
            task,
            loop_state,
            crate::agent_hooks::HookStage::SubagentStart,
            &exec_args,
            global_step,
            step_in_round,
            "started",
        )
        .await;
        let subagent_config = super::subagent_runtime::load_subagent_runtime_config(state);
        {
            let durable_outcome =
                if super::subagent_runtime::persistent_child_task_requested(&exec_args) {
                    super::subagent_runtime::record_persistent_child_task_from_args(
                        state,
                        task,
                        loop_state,
                        global_step,
                        step_in_round,
                        &exec_args,
                        &subagent_config,
                    )
                } else {
                    super::subagent_runtime::record_durable_readonly_child_task_from_args(
                        state,
                        task,
                        loop_state,
                        global_step,
                        step_in_round,
                        &exec_args,
                        &subagent_config,
                    )
                };
            let (stop_signal, step_error_signal) = match durable_outcome {
                Ok(signal) => (signal, None),
                Err(signal) => (Some(signal), Some(signal)),
            };
            record_subagent_step_execution(
                task,
                loop_state,
                global_step,
                step_in_round,
                &exec_args,
                action_trace_kind,
                step_error_signal,
                fingerprint,
            )?;
            record_subagent_hook_stage(
                state,
                task,
                loop_state,
                crate::agent_hooks::HookStage::SubagentStop,
                &exec_args,
                global_step,
                step_in_round,
                if step_error_signal.is_some() {
                    "error"
                } else {
                    "ok"
                },
            )
            .await;
            super::support::refresh_agent_loop_checkpoint_snapshot(loop_state);
            let (stop_signal, _recoverable) =
                normalize_subagent_stop_signal(stop_signal.map(str::to_string));
            return Ok(SkillActionOutcome {
                ended_with_user_visible_output: false,
                stop_signal,
                continue_in_round: false,
            });
        }
    }
    if let Some(err) = skill_input_contract_error(state, normalized_skill, &exec_args) {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if let Some(err) =
        capability_isolation_policy_error(state, normalized_skill, classification_args)
    {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if let Some(err) = evidence_policy_action_policy_error(
        state,
        loop_state,
        normalized_skill,
        classification_args,
        action_trace_kind,
    ) {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if let Some(err) = unresolved_runtime_template_argument_error(
        normalized_skill,
        &exec_args,
        classification_args,
    ) {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if let Some(err) = structured_observation_path_argument_error(normalized_skill, &exec_args) {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    if let Some(err) = cross_task_private_artifact_argument_error(
        normalized_skill,
        &task.task_id,
        user_text,
        &exec_args,
    ) {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    // An unavailable action can be proposed by a stale plan or on resume.
    // Preserve prior effects and let the planner close out using their receipts.
    if crate::skills::ensure_task_skill_access(state, task, normalized_skill, &exec_args).is_err() {
        let error = crate::skills::structured_skill_error_from_parts(
            normalized_skill,
            "skill_policy_denied",
            "skill_policy_denied",
            Some(std::env::consts::OS),
            Some(serde_json::json!({
                "reason_code": "skill_policy_denied",
                "message_key": "clawd.execution.skill_policy_denied",
                "failure_phase": "pre_dispatch",
                "side_effect_applied": false,
                "retryable": false,
                "decision": crate::policy_decision::PolicyDecision::Deny.as_token(),
            })),
        );
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &error,
            action_trace_kind,
        );
    }
    // An approval cannot override the host's sandbox denial. Record the
    // rejected dispatch with its actual step ID before considering approval.
    if let Some(error) =
        crate::skills::skill_sandbox_rejection(state, task, normalized_skill, &exec_args)
    {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &error,
            action_trace_kind,
        );
    }
    let pre_tool_use_evaluation = crate::agent_hooks::pre_tool_use_outcome_for_state(
        state,
        &task.task_id,
        normalized_skill,
        &exec_args,
    )
    .await;
    record_hook_evaluation_observation(
        loop_state,
        normalized_skill,
        global_step,
        step_in_round,
        &pre_tool_use_evaluation,
    );
    if pre_tool_use_evaluation.requires_confirmation() {
        let permission_evaluation = record_permission_request_hook(
            state,
            task,
            loop_state,
            normalized_skill,
            &pre_tool_use_evaluation.outcome.action_ref,
            global_step,
            step_in_round,
        )
        .await;
        if permission_evaluation.requires_background_wait() {
            super::support::publish_agent_loop_checkpoint_progress(
                state,
                task,
                loop_state,
                "hook_background_wait",
            );
            return Ok(SkillActionOutcome {
                ended_with_user_visible_output: false,
                stop_signal: Some("hook_background_wait".to_string()),
                continue_in_round: false,
            });
        }
        if permission_evaluation.outcome.decision_kind()
            == Some(crate::policy_decision::PolicyDecision::Deny)
        {
            if let Some(err) =
                crate::agent_hooks::structured_error_for_outcome(&permission_evaluation.outcome)
            {
                return handle_preflight_argument_failure(
                    state,
                    task,
                    loop_state,
                    global_step,
                    step_in_round,
                    normalized_skill,
                    classification_args,
                    &err,
                    action_trace_kind,
                );
            }
        }
        super::publish_agent_loop_user_input_checkpoint_progress(
            state,
            task,
            loop_state,
            "hook_confirmation_required",
            normalized_skill,
            &pre_tool_use_evaluation.outcome.action_ref,
            &exec_args,
            step_in_round,
            None,
        )?;
        return Ok(SkillActionOutcome {
            ended_with_user_visible_output: false,
            stop_signal: Some("hook_confirmation_required".to_string()),
            continue_in_round: false,
        });
    }
    if pre_tool_use_evaluation.requires_background_wait() {
        super::support::publish_agent_loop_checkpoint_progress(
            state,
            task,
            loop_state,
            "hook_background_wait",
        );
        return Ok(SkillActionOutcome {
            ended_with_user_visible_output: false,
            stop_signal: Some("hook_background_wait".to_string()),
            continue_in_round: false,
        });
    }
    if let Some(err) =
        crate::agent_hooks::structured_error_for_outcome(&pre_tool_use_evaluation.outcome)
    {
        return handle_preflight_argument_failure(
            state,
            task,
            loop_state,
            global_step,
            step_in_round,
            normalized_skill,
            classification_args,
            &err,
            action_trace_kind,
        );
    }
    let pinned_runner_execution_binding = take_checkpoint_runner_execution_binding(
        loop_state,
        normalized_skill,
        &pre_tool_use_evaluation.outcome.action_ref,
    )?;
    info!(
        "{} executor_step_execute task_id={} round={} step={} type={} skill={} args={}",
        crate::highlight_tag("skill"),
        task.task_id,
        loop_state.round_no,
        step_in_round,
        action_trace_kind,
        normalized_skill,
        crate::truncate_for_log(&exec_args.to_string())
    );
    let raw_action_effect = crate::execution_recipe::classify_skill_action_effect(
        state,
        normalized_skill,
        classification_args,
    );
    let mutation_guard = match super::mutation_ledger::prepare_mutation_execution(
        state,
        task,
        normalized_skill,
        classification_args,
        fingerprint,
        raw_action_effect,
    )? {
        super::mutation_ledger::MutationExecutionGuard::NotRequired => None,
        super::mutation_ledger::MutationExecutionGuard::Acquired(lease) => Some(lease),
        super::mutation_ledger::MutationExecutionGuard::Completed(record) => {
            return super::mutation_ledger::record_completed_without_replay(
                state,
                task,
                loop_state,
                &record,
                fingerprint,
                normalized_skill,
                classification_args,
                global_step,
                step_in_round,
            );
        }
        super::mutation_ledger::MutationExecutionGuard::Uncertain(record) => {
            return Ok(
                super::mutation_ledger::publish_uncertain_mutation_checkpoint(
                    state, task, loop_state, &record,
                ),
            );
        }
    };
    let structured_validation = Arc::new(Mutex::new(None::<Value>));
    let structured_extra = Arc::new(Mutex::new(None::<Value>));
    let output_contract_validation = Arc::new(Mutex::new(None::<Result<(), String>>));
    let structured_validation_slot = Arc::clone(&structured_validation);
    let structured_extra_slot = Arc::clone(&structured_extra);
    let exec_args_for_run = exec_args.clone();
    let mutation_execution_context =
        mutation_guard
            .as_ref()
            .map(|lease| crate::skills::SkillExecutionContext {
                action_ref: lease.record.action_ref.clone(),
                idempotency_key: lease.record.idempotency_key.clone(),
                attempt_no: lease.record.attempt_no,
            });
    let mcp_descriptor = state.mcp_tool(normalized_skill);
    let is_mcp_tool = mcp_descriptor.is_some();
    let mcp_started_at = is_mcp_tool.then(Instant::now);
    let declared_tool_timeout_seconds = mcp_descriptor
        .as_ref()
        .map(|descriptor| descriptor.timeout_seconds)
        .or_else(|| {
            state
                .skill_manifest(normalized_skill)
                .and_then(|manifest| manifest.timeout_seconds)
        })
        .unwrap_or_default();
    let tool_timeout = loop_state.task_budget_slice.as_ref().map(|slice| {
        let administrator_ceiling_seconds = slice
            .hard_ceilings
            .non_resumable_tool_runtime_ms
            .saturating_add(999)
            / 1_000;
        let timeout_seconds = slice
            .tool_call_timeout_seconds()
            .max(declared_tool_timeout_seconds)
            .min(administrator_ceiling_seconds.max(1));
        (timeout_seconds, slice.tool_timeout_class.as_str())
    });
    let execution_owns_cancellation = is_mcp_tool
        || state
            .skill_manifest(normalized_skill)
            .is_some_and(|manifest| {
                !matches!(manifest.kind, claw_core::skill_registry::SkillKind::Builtin)
                    || manifest.handles_task_cancellation
            });
    let tool_cancellation = (!execution_owns_cancellation)
        .then(|| state.worker.task_cancellation_token(&task.task_id))
        .flatten();
    let mut step_execution =
        crate::executor::execute_step(&format!("step_{global_step}"), action, || {
            let structured_validation_slot = Arc::clone(&structured_validation_slot);
            let structured_extra_slot = Arc::clone(&structured_extra_slot);
            let output_contract_validation = Arc::clone(&output_contract_validation);
            let exec_args_for_run = exec_args_for_run.clone();
            let mutation_execution_context = mutation_execution_context.clone();
            let pinned_runner_execution_binding = pinned_runner_execution_binding.clone();
            let execute = async move {
                if is_mcp_tool {
                    let (raw, extra) =
                        run_mcp_tool_observation(state, task, normalized_skill, exec_args_for_run)
                            .await?;
                    if let Ok(mut slot) = structured_extra_slot.lock() {
                        *slot = Some(extra);
                    }
                    return Ok(raw);
                }
                let outcome = crate::skills::run_skill_with_runner_outcome_with_context(
                    state,
                    task,
                    normalized_skill,
                    exec_args_for_run,
                    mutation_execution_context.as_ref(),
                    pinned_runner_execution_binding.as_ref(),
                )
                .await?;
                if let Ok(mut slot) = structured_validation_slot.lock() {
                    *slot = outcome.validation.clone();
                }
                if let Ok(mut slot) = structured_extra_slot.lock() {
                    *slot = outcome.extra.clone();
                }
                if let Ok(mut slot) = output_contract_validation.lock() {
                    *slot = outcome.output_contract_validation;
                }
                Ok(outcome.text)
            };
            async move {
                run_with_tool_budget_timeout(tool_timeout, tool_cancellation, execute).await
            }
        })
        .await;
    invalidate_latest_validation_after_mutation_attempt(loop_state, raw_action_effect);
    let structured_validation = structured_validation
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    let structured_extra = structured_extra.lock().ok().and_then(|slot| slot.clone());
    let output_contract_validation = output_contract_validation
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    if let Some(contract_error) = enforce_skill_output_contract(
        state,
        normalized_skill,
        &mut step_execution,
        structured_extra.as_ref(),
        output_contract_validation.as_ref(),
    ) {
        warn!(
            "skill_output_contract_rejected task_id={} round={} step={} skill={} err={}",
            task.task_id,
            loop_state.round_no,
            step_in_round,
            normalized_skill,
            crate::truncate_for_log(&contract_error)
        );
        loop_state.history_compact.push(format!(
            "round={} step={} skill={} output_contract_violation={}",
            loop_state.round_no,
            step_in_round,
            normalized_skill,
            crate::truncate_for_agent_trace(&contract_error)
        ));
    }
    let mcp_capabilities_loaded =
        if normalized_skill == crate::mcp_runtime::MCP_CATALOG_SEARCH_CAPABILITY {
            let loaded = super::capability_discovery::activate_mcp_search_results(
                state,
                task,
                loop_state,
                structured_extra.as_ref(),
            );
            if !loaded.is_empty() {
                loop_state.history_compact.push(format!(
                    "round={} step={} mcp_capabilities_loaded={}",
                    loop_state.round_no,
                    step_in_round,
                    loaded.join(",")
                ));
            }
            !loaded.is_empty()
        } else {
            false
        };
    if let (Some(descriptor), Some(started_at)) = (mcp_descriptor.as_ref(), mcp_started_at) {
        record_mcp_tool_execution_observation(
            state,
            task,
            loop_state,
            descriptor,
            &step_execution,
            structured_extra.as_ref(),
            started_at.elapsed(),
        );
    }
    record_post_tool_use_hook_observations(
        state,
        task,
        loop_state,
        normalized_skill,
        &exec_args,
        global_step,
        step_in_round,
        step_execution.status,
    )
    .await;
    let action_effect = crate::execution_recipe::effective_action_effect_for_recipe(
        loop_state.execution_recipe,
        raw_action_effect,
    );
    let validation_observation = if raw_action_effect.validates {
        let observation = crate::execution_recipe::assess_validation_output_with_structured(
            state,
            normalized_skill,
            classification_args,
            step_execution.output.as_deref().unwrap_or_default(),
            structured_validation.as_ref(),
        );
        validation_observation_with_process_status(
            normalized_skill,
            classification_args,
            step_execution.is_ok(),
            observation,
        )
    } else {
        crate::execution_recipe::ValidationObservation::Passed
    };
    let mutation_completion_persisted = match (&mutation_guard, step_execution.output.as_deref()) {
        (Some(lease), Some(output)) => super::mutation_ledger::complete_mutation_execution(
            state,
            lease,
            output,
            structured_extra.as_ref(),
            &validation_observation,
            raw_action_effect.validates,
        ),
        (Some(lease), None) => {
            super::mutation_ledger::mark_mutation_execution_uncertain(state, lease);
            false
        }
        (None, _) => true,
    };
    let mut capability_result = crate::capability_result::envelope_for_step_execution(
        result_capability,
        classification_args,
        &step_execution,
        structured_extra.as_ref(),
    )
    .map_err(|error| error.to_string())?;
    capability_result.effect = Some(
        if raw_action_effect.validates {
            "validate"
        } else if raw_action_effect.mutates {
            "mutate"
        } else {
            "observe"
        }
        .to_string(),
    );
    crate::capability_result::bind_artifacts_to_task(
        &mut capability_result,
        &task.task_id,
        &step_execution.step_id,
        loop_state
            .task_checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.pointer("/pending_async_job/retention_deadline_at"))
            .and_then(Value::as_i64),
    );
    if raw_action_effect.validates {
        capability_result.verification = serde_json::json!({
            "status": match &validation_observation {
                crate::execution_recipe::ValidationObservation::Passed => "passed",
                crate::execution_recipe::ValidationObservation::Failed(_) => "failed",
                crate::execution_recipe::ValidationObservation::Inconclusive => "inconclusive",
            },
        });
    }
    if let Some(provenance) = capability_result.provenance.as_object_mut() {
        provenance.insert("task_id".to_string(), json!(task.task_id));
        provenance.insert("action_fingerprint".to_string(), json!(fingerprint));
        if super::workspace_action_revision::local_primitive_path(
            state,
            &crate::AgentAction::CallSkill {
                skill: normalized_skill.to_string(),
                args: classification_args.clone(),
            },
        )
        .is_some()
        {
            provenance.insert("host_workspace_primitive".to_string(), json!(true));
        }
    }
    crate::capability_result::bind_workspace_write_receipt(
        &mut capability_result,
        classification_args,
    );
    capability_result
        .validate()
        .map_err(|error| error.to_string())?;
    loop_state.capability_results.push(capability_result);
    match step_execution.output.as_ref() {
        Some(out) => {
            let mut outcome = handle_skill_step_success(
                state,
                task,
                loop_state,
                fingerprint,
                &step_execution,
                global_step,
                step_in_round,
                normalized_skill,
                action_trace_kind,
                &args_summary,
                &exec_args,
                out,
                action_effect,
                validation_observation,
                structured_extra.as_ref(),
                write_file_effective_path.as_ref(),
                read_file_requested_path.as_deref(),
            )
            .await?;
            if !mutation_completion_persisted {
                if let Some(lease) = mutation_guard.as_ref() {
                    super::support::publish_agent_loop_mutation_reconciliation_checkpoint(
                        state,
                        task,
                        loop_state,
                        &lease.record.action_ref,
                        &lease.record.fingerprint_hash,
                        "started",
                    );
                    outcome.stop_signal = Some("mutation_reconciliation_required".to_string());
                    outcome.continue_in_round = false;
                }
            }
            if mcp_capabilities_loaded && outcome.stop_signal.is_none() {
                outcome.stop_signal = Some("mcp_capabilities_loaded".to_string());
                outcome.continue_in_round = false;
            }
            Ok(outcome)
        }
        None => {
            let err = step_execution.error.clone().unwrap_or_default();
            if err == crate::llm_gateway::CONVERSATION_INPUT_INTERRUPTED_ERR {
                let contract = super::capability_cancellation::cancellation_contract_for_execution(
                    state,
                    normalized_skill,
                    classification_args,
                    raw_action_effect.mutates,
                );
                let mut cancellation = contract.projection(
                    normalized_skill,
                    classification_args.get("action").and_then(Value::as_str),
                );
                if let Some(object) = cancellation.as_object_mut() {
                    object.insert("trigger".to_string(), json!("conversation_input_interrupt"));
                }
                let _ = crate::task_event_transport::publish_claimed_event(
                    state,
                    task,
                    "capability_cancellation",
                    cancellation.clone(),
                );
                loop_state.task_observations.push(cancellation);
                return Err(err);
            }
            let claim_active = repo::is_task_claim_active(state, &task.task_id, task.claim_attempt)
                .unwrap_or(true);
            if err == TASK_CANCELED_ERR || !claim_active {
                let contract = super::capability_cancellation::cancellation_contract_for_execution(
                    state,
                    normalized_skill,
                    classification_args,
                    raw_action_effect.mutates,
                );
                let cancellation = contract.projection(
                    normalized_skill,
                    classification_args.get("action").and_then(Value::as_str),
                );
                let _ = crate::task_event_transport::publish_claimed_event(
                    state,
                    task,
                    "capability_cancellation",
                    cancellation.clone(),
                );
                loop_state.task_observations.push(cancellation);
                return Err(TASK_CANCELED_ERR.to_string());
            }
            let mutation_not_dispatched = mutation_guard.as_ref().is_some_and(|lease| {
                super::mutation_ledger::settle_verified_not_applied_mutation(state, lease, &err)
            });
            if !mutation_not_dispatched {
                if let Some(lease) = mutation_guard.as_ref() {
                    match super::mutation_ledger::reconcile_uncertain_mutation_from_registry(
                        state,
                        task,
                        lease,
                        normalized_skill,
                        &exec_args,
                    )
                    .await
                    {
                        Ok(super::mutation_ledger::AutomaticMutationReconciliation::Applied(
                            record,
                        )) => {
                            return super::mutation_ledger::record_completed_without_replay(
                                state,
                                task,
                                loop_state,
                                &record,
                                fingerprint,
                                normalized_skill,
                                classification_args,
                                global_step,
                                step_in_round,
                            );
                        }
                        Ok(
                            super::mutation_ledger::AutomaticMutationReconciliation::NotApplied(
                                record,
                            ),
                        ) => {
                            super::support::publish_agent_loop_mutation_reconciliation_checkpoint(
                                state,
                                task,
                                loop_state,
                                &record.action_ref,
                                &record.fingerprint_hash,
                                "not_applied_reapproval_required",
                            );
                            return Ok(SkillActionOutcome {
                                ended_with_user_visible_output: false,
                                stop_signal: Some("mutation_reapproval_required".to_string()),
                                continue_in_round: false,
                            });
                        }
                        Ok(
                            super::mutation_ledger::AutomaticMutationReconciliation::StillUnknown(
                                _,
                            )
                            | super::mutation_ledger::AutomaticMutationReconciliation::NotDeclared,
                        )
                        | Err(_) => {}
                    }
                }
            }
            let failure_outcome = handle_skill_step_failure(
                state,
                task,
                &step_execution,
                actions,
                round_steps,
                loop_state,
                idx,
                global_step,
                step_in_round,
                goal,
                user_text,
                policy,
                normalized_skill,
                recovery_args.as_ref().or(Some(&exec_args)),
                &err,
                action_trace_kind,
            )
            .await?;
            if let Some(lease) = mutation_guard.as_ref() {
                if mutation_not_dispatched {
                    return match failure_outcome {
                        Some(stop_reason)
                            if stop_reason == "recoverable_failure_continue_in_round" =>
                        {
                            Ok(SkillActionOutcome {
                                ended_with_user_visible_output: false,
                                stop_signal: None,
                                continue_in_round: true,
                            })
                        }
                        Some(stop_reason) => Ok(SkillActionOutcome {
                            ended_with_user_visible_output: false,
                            stop_signal: Some(stop_reason),
                            continue_in_round: false,
                        }),
                        None => Ok(SkillActionOutcome {
                            ended_with_user_visible_output: false,
                            stop_signal: None,
                            continue_in_round: false,
                        }),
                    };
                }
                super::support::publish_agent_loop_mutation_reconciliation_checkpoint(
                    state,
                    task,
                    loop_state,
                    &lease.record.action_ref,
                    &lease.record.fingerprint_hash,
                    "uncertain",
                );
                return Ok(SkillActionOutcome {
                    ended_with_user_visible_output: false,
                    stop_signal: Some("mutation_reconciliation_required".to_string()),
                    continue_in_round: false,
                });
            }
            match failure_outcome {
                Some(stop_reason) if stop_reason == "recoverable_failure_continue_in_round" => {
                    Ok(SkillActionOutcome {
                        ended_with_user_visible_output: false,
                        stop_signal: None,
                        continue_in_round: true,
                    })
                }
                Some(stop_reason) => Ok(SkillActionOutcome {
                    ended_with_user_visible_output: false,
                    stop_signal: Some(stop_reason),
                    continue_in_round: false,
                }),
                None => Ok(SkillActionOutcome {
                    ended_with_user_visible_output: false,
                    stop_signal: None,
                    continue_in_round: false,
                }),
            }
        }
    }
}

fn take_checkpoint_runner_execution_binding(
    loop_state: &mut LoopState,
    normalized_skill: &str,
    action_ref: &str,
) -> Result<Option<Value>, String> {
    let Some(replay) = loop_state.checkpoint_action_replay.take() else {
        return Ok(None);
    };
    if replay.get("tool_or_skill").and_then(Value::as_str) != Some(normalized_skill)
        || replay.get("action_ref").and_then(Value::as_str) != Some(action_ref)
    {
        return Err("checkpoint_action_replay_target_mismatch".to_string());
    }
    let revision = replay
        .get("instruction_revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| "checkpoint_action_replay_revision_missing".to_string())?;
    let epoch = replay
        .get("execution_epoch")
        .and_then(Value::as_u64)
        .ok_or_else(|| "checkpoint_action_replay_epoch_missing".to_string())?;
    if revision != loop_state.conversation_input_revision
        || epoch != loop_state.conversation_execution_epoch
    {
        return Err("checkpoint_action_replay_conversation_version_changed".to_string());
    }
    Ok(replay
        .pointer("/execution_binding/runner_execution_binding")
        .filter(|value| value.is_object())
        .cloned())
}

#[cfg(test)]
#[path = "skill_execution_async_start_tests.rs"]
mod async_start_tests;
#[cfg(test)]
#[path = "child_task_execution_policy_tests.rs"]
mod child_task_policy_tests;
#[cfg(test)]
#[path = "skill_execution_hook_policy_tests.rs"]
mod hook_policy_tests;
#[cfg(test)]
#[path = "skill_execution_isolation_tests.rs"]
mod isolation_tests;
#[cfg(test)]
#[path = "skill_execution_mcp_tests.rs"]
mod mcp_tests;
#[cfg(test)]
#[path = "skill_execution_permission_tests.rs"]
mod permission_tests;
#[cfg(test)]
#[path = "skill_execution_preflight_dry_run_tests.rs"]
mod preflight_dry_run_tests;
#[cfg(test)]
#[path = "skill_execution_tests.rs"]
pub(super) mod tests;
#[cfg(test)]
#[path = "skill_execution_timeout_tests.rs"]
mod timeout_tests;
