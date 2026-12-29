//! A single gateway call can have multiple provider attempts. A route
//! rejected by the circuit or by cost policy is not a model call.
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::providers::{circuit::CircuitAttempt, AttemptDecision};
use crate::{AppState, ClaimedTask, LlmProviderRuntime};

use super::{
    llm_cost_policy_allows, start_llm_task_lease_heartbeat, touch_llm_task_lease,
    TASK_LLM_COST_POLICY_BLOCKED_ERR,
};

pub(super) struct ModelCall<'a> {
    state: &'a AppState,
    task: &'a ClaimedTask,
    label: &'static str,
    source: &'a str,
    prompt_bytes: usize,
    // Dropping the sender also terminates the heartbeat on cancellation.
    active: Option<(u64, oneshot::Sender<()>)>,
    pub(super) skipped: Vec<(String, u64)>,
}

impl<'a> ModelCall<'a> {
    pub(super) fn new(
        state: &'a AppState,
        task: &'a ClaimedTask,
        label: &'static str,
        source: &'a str,
        prompt_bytes: usize,
    ) -> Self {
        Self {
            state,
            task,
            label,
            source,
            prompt_bytes,
            active: None,
            skipped: Vec::new(),
        }
    }

    pub(super) fn begin<'p>(
        &mut self,
        provider: &'p LlmProviderRuntime,
        name: &str,
    ) -> Result<Option<(CircuitAttempt<'p>, u64)>, String> {
        let attempt = provider.breaker.before_attempt();
        let task_id = &self.task.task_id;
        let trial = match attempt.decision {
            AttemptDecision::Allow => false,
            AttemptDecision::AllowTrial => true,
            AttemptDecision::SkipCooldown { remaining_ms }
            | AttemptDecision::SkipTrialInFlight {
                retry_after_ms: remaining_ms,
            } => {
                self.state.note_task_provider_route_with_label(
                    task_id,
                    self.label,
                    name,
                    false,
                    false,
                    true,
                    false,
                    provider.breaker.snapshot(),
                );
                warn!(
                    task_id,
                    provider = name,
                    prompt_source = self.source,
                    retry_after_ms = remaining_ms,
                    "provider circuit skip"
                );
                self.skipped.push((name.to_owned(), remaining_ms));
                return Ok(None);
            }
        };
        if !llm_cost_policy_allows(
            self.state,
            self.task,
            Some(&provider.config.name),
            self.source,
        ) {
            touch_llm_task_lease(
                self.state,
                task_id,
                self.task.claim_attempt,
                self.label,
                "cost_policy_wait",
            );
            return Err(TASK_LLM_COST_POLICY_BLOCKED_ERR.to_string());
        }
        self.state.note_task_provider_route_with_label(
            task_id,
            self.label,
            name,
            true,
            self.active.is_some(),
            false,
            trial,
            provider.breaker.snapshot(),
        );
        if trial {
            info!(
                task_id,
                provider = name,
                prompt_source = self.source,
                "provider circuit trial"
            );
        }
        touch_llm_task_lease(
            self.state,
            task_id,
            self.task.claim_attempt,
            self.label,
            "provider_attempt_start",
        );
        let (index, _) = self.active.get_or_insert_with(|| {
            let index = self.state.note_task_llm_call_with_label_and_prompt_size(
                task_id,
                self.label,
                self.prompt_bytes,
            );
            self.state
                .note_task_prompt_size_with_label(task_id, self.label, self.prompt_bytes);
            let heartbeat = start_llm_task_lease_heartbeat(
                self.state.clone(),
                task_id.clone(),
                self.task.claim_attempt,
                self.label,
            );
            (index, heartbeat)
        });
        Ok(Some((attempt, *index)))
    }
}
