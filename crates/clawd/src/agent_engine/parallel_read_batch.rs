use std::collections::HashMap;

use futures_util::future::join_all;

use super::{
    dispatch_round_action, ActionLoopDecision, AgentLoopGuardPolicy, AgentRunContext, LoopState,
};
use crate::{AgentAction, AppState, ClaimedTask};

pub(super) struct ParallelReadBatchResult {
    pub(super) executed_actions: usize,
    pub(super) ended_with_user_visible_output: bool,
    pub(super) stop_signal: String,
}

struct ChildReadResult {
    state: LoopState,
    executed_actions: usize,
    ended_with_user_visible_output: bool,
    decision: Result<ActionLoopDecision, String>,
}

fn append_delta<T>(target: &mut Vec<T>, baseline: &[T], child: Vec<T>) {
    target.extend(child.into_iter().skip(baseline.len()));
}

fn merge_count_deltas(
    target: &mut HashMap<String, usize>,
    baseline: &HashMap<String, usize>,
    child: HashMap<String, usize>,
) {
    for (key, child_count) in child {
        let delta = child_count.saturating_sub(baseline.get(&key).copied().unwrap_or_default());
        if delta > 0 {
            *target.entry(key).or_insert(0) += delta;
        }
    }
}

fn merge_child_read_state(target: &mut LoopState, baseline: &LoopState, child: LoopState) {
    target.tool_calls_total = target.tool_calls_total.saturating_add(
        child
            .tool_calls_total
            .saturating_sub(baseline.tool_calls_total),
    );
    target.total_steps_executed = target.total_steps_executed.saturating_add(
        child
            .total_steps_executed
            .saturating_sub(baseline.total_steps_executed),
    );
    target
        .loaded_capability_skills
        .extend(child.loaded_capability_skills);
    target
        .loaded_mcp_capabilities
        .extend(child.loaded_mcp_capabilities);
    for scope in child.active_capability_scopes {
        if !target.active_capability_scopes.contains(&scope) {
            target.active_capability_scopes.push(scope);
        }
    }
    append_delta(
        &mut target.progress_messages,
        &baseline.progress_messages,
        child.progress_messages,
    );
    append_delta(
        &mut target.delivery_messages,
        &baseline.delivery_messages,
        child.delivery_messages,
    );
    target
        .subtask_results
        .append_since(&baseline.subtask_results, child.subtask_results);
    target
        .history_compact
        .append_since(&baseline.history_compact, child.history_compact);
    super::attempt_ledger::merge_parallel_attempts(target, baseline, child.attempt_ledger_entries);
    target
        .capability_results
        .append_since(&baseline.capability_results, child.capability_results);
    target
        .executed_step_results
        .append_since(&baseline.executed_step_results, child.executed_step_results);
    append_delta(
        &mut target.round_traces,
        &baseline.round_traces,
        child.round_traces,
    );
    append_delta(
        &mut target.rollout_attribution,
        &baseline.rollout_attribution,
        child.rollout_attribution,
    );
    target
        .task_observations
        .append_since(&baseline.task_observations, child.task_observations);
    merge_count_deltas(
        &mut target.successful_action_fingerprints,
        &baseline.successful_action_fingerprints,
        child.successful_action_fingerprints,
    );
    merge_count_deltas(
        &mut target.failed_action_fingerprints,
        &baseline.failed_action_fingerprints,
        child.failed_action_fingerprints,
    );
    for (key, value) in child.output_vars {
        if baseline.output_vars.get(&key) != Some(&value) {
            target.output_vars.insert(key, value);
        }
    }
    for (key, value) in child.written_file_aliases {
        if baseline.written_file_aliases.get(&key) != Some(&value) {
            target.written_file_aliases.insert(key, value);
        }
    }

    if child.last_output != baseline.last_output {
        target.last_output = child.last_output;
    }
    if child.last_written_file_path != baseline.last_written_file_path {
        target.last_written_file_path = child.last_written_file_path;
    }
    if child.last_user_visible_respond != baseline.last_user_visible_respond {
        target.last_user_visible_respond = child.last_user_visible_respond;
    }
    if child.last_publishable_synthesis_output != baseline.last_publishable_synthesis_output {
        target.last_publishable_synthesis_output = child.last_publishable_synthesis_output;
    }
    if child.last_capability_synthesis_output != baseline.last_capability_synthesis_output {
        target.last_capability_synthesis_output = child.last_capability_synthesis_output;
    }
    if child.latest_validation_result != baseline.latest_validation_result {
        target.latest_validation_result = child.latest_validation_result;
    }
    if child.task_lifecycle != baseline.task_lifecycle {
        target.task_lifecycle = child.task_lifecycle;
    }
    if child.task_checkpoint != baseline.task_checkpoint {
        target.task_checkpoint = child.task_checkpoint;
    }
    if child.execution_recipe != baseline.execution_recipe {
        target.execution_recipe = child.execution_recipe;
    }
    target.has_tool_or_skill_output |= child.has_tool_or_skill_output;
    target.has_recoverable_failure_context |= child.has_recoverable_failure_context;
    target.pending_user_input_required |= child.pending_user_input_required;
}

#[derive(Default)]
struct ReadWaits {
    pending: Option<super::ResourceWaitReplayAction>,
    subsequent: Vec<usize>,
    attempts: u32,
    missing_binding: bool,
}

impl ReadWaits {
    fn record(&mut self, index: usize, child: &mut LoopState) {
        let Some(mut pending) = child.resource_wait_replay_action.take() else {
            self.missing_binding = true;
            return;
        };
        self.attempts = self.attempts.max(child.resource_wait_attempts);
        if self.pending.is_none() {
            // A child only knows its own outcome. Its tail may include
            // siblings that have already succeeded.
            pending.continuation_actions.clear();
            self.pending = Some(pending);
        } else {
            self.subsequent.push(index);
        }
    }

    fn install_if_clear(
        self,
        target: &mut LoopState,
        actions: &[AgentAction],
        batch_len: usize,
        error: Option<&str>,
        stop: &str,
    ) -> bool {
        error.is_none()
            && stop == "independent_read_batch_observed"
            && !target.pending_user_input_required
            && self.install(target, actions, batch_len)
    }

    fn install(self, target: &mut LoopState, actions: &[AgentAction], batch_len: usize) -> bool {
        let Some(mut pending) = self.pending else {
            return false;
        };
        if self.missing_binding
            || batch_len > actions.len()
            || self.subsequent.iter().any(|&i| i >= batch_len)
        {
            return false;
        }
        pending
            .continuation_actions
            .extend(self.subsequent.into_iter().map(|i| actions[i].clone()));
        pending
            .continuation_actions
            .extend_from_slice(&actions[batch_len..]);
        target.resource_wait_replay_action = Some(pending);
        // One wait cycle regardless of how many sibling reads were refused.
        target.resource_wait_attempts = target.resource_wait_attempts.max(self.attempts);
        true
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn dispatch_independent_read_batch(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    actions: &[AgentAction],
    round_steps: &[String],
    loop_state: &mut LoopState,
    policy: &AgentLoopGuardPolicy,
    fingerprints: &[String],
    batch_len: usize,
    agent_run_context: Option<&AgentRunContext>,
) -> Result<ParallelReadBatchResult, String> {
    let baseline = loop_state.read_baseline();
    let mut executed_actions = 0;
    let mut ended_with_user_visible_output = false;
    let mut stop_signal = "independent_read_batch_observed".to_string();
    let mut first_error = None;
    let mut waits = ReadWaits::default();
    let mut chunk_start = 0;
    while chunk_start < batch_len {
        // Sample the existing broker between chunks. Never interrupt a
        // running read or replace its admission decision with a permit guess.
        let width = next_read_width(
            batch_len - chunk_start,
            state.skill_rt.skill_semaphore.available_permits(),
            state
                .skill_rt
                .skill_concurrency_gates
                .resource_broker()
                .pressure_state(),
        );
        let chunk_end = chunk_start + width;
        let futures = (chunk_start..chunk_end).map(|idx| {
            let mut child_state = baseline.clone();
            let action = actions[idx].clone();
            let fingerprint = fingerprints[idx].clone();
            async move {
                let mut executed_actions = 0;
                let mut ended_with_user_visible_output = false;
                let decision = Box::pin(dispatch_round_action(
                    state,
                    task,
                    goal,
                    user_text,
                    actions,
                    round_steps,
                    &mut child_state,
                    policy,
                    idx,
                    &action,
                    &fingerprint,
                    baseline.total_steps_executed + idx + 1,
                    idx + 1,
                    &mut executed_actions,
                    &mut ended_with_user_visible_output,
                    agent_run_context,
                ))
                .await;
                ChildReadResult {
                    state: child_state,
                    executed_actions,
                    ended_with_user_visible_output,
                    decision,
                }
            }
        });
        // Children share immutable prefixes. Merge private deltas before
        // allocating the next chunk, always dispatching from the same baseline.
        for (offset, mut child) in join_all(futures).await.into_iter().enumerate() {
            executed_actions += child.executed_actions;
            ended_with_user_visible_output |= child.ended_with_user_visible_output;
            match child.decision {
                Ok(ActionLoopDecision::StopRound(reason))
                    if reason == "resource_admission_wait" =>
                {
                    waits.record(chunk_start + offset, &mut child.state);
                }
                Ok(ActionLoopDecision::StopRound(reason)) => stop_signal = reason,
                Ok(ActionLoopDecision::NextAction | ActionLoopDecision::ContinueRound) => {}
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
            merge_child_read_state(loop_state, &baseline, child.state);
        }
        chunk_start = chunk_end;
    }
    drop(baseline);
    loop_state.complete_read_batch();
    // Never replace a conflicting stop (approval, cancellation, async poll)
    // with a retry. Only replay reads that actually failed admission.
    if waits.install_if_clear(
        loop_state,
        actions,
        batch_len,
        first_error.as_deref(),
        &stop_signal,
    ) {
        stop_signal = "resource_admission_wait".to_string();
    }
    loop_state.last_actions_fingerprint = fingerprints.get(batch_len - 1).cloned();
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(ParallelReadBatchResult {
        executed_actions,
        ended_with_user_visible_output,
        stop_signal,
    })
}

fn next_read_width(
    remaining: usize,
    permits: usize,
    pressure: claw_core::host_resources::ResourcePressureState,
) -> usize {
    if remaining == 0 {
        return 0;
    }
    super::action_batch_contract::pressure_limited_width(
        bounded_parallel_read_width(remaining, permits),
        pressure,
    )
}

fn bounded_parallel_read_width(batch_len: usize, available_skill_permits: usize) -> usize {
    batch_len.min(available_skill_permits.max(1)).max(1)
}

#[cfg(test)]
#[path = "parallel_read_batch_tests.rs"]
mod tests;
