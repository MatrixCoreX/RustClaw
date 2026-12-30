//! A single gateway call can have multiple provider attempts. A route
//! rejected by the circuit or by cost policy is not a model call.
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::providers::client::{ProviderError, ProviderErrorKind};
use crate::providers::{circuit::CircuitAttempt, AttemptDecision};
use crate::runtime::TaskProviderBlocker;
use crate::{AppState, ClaimedTask, LlmProviderRuntime};

use super::{
    llm_cost_policy_allows, start_llm_task_lease_heartbeat, touch_lease_blocking,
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
    wait: Option<TaskProviderBlocker>,
    quota_errors: u64,
    quota_provider: Option<String>,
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
            wait: None,
            quota_errors: 0,
            quota_provider: None,
            skipped: Vec::new(),
        }
    }

    pub(super) async fn begin<'p>(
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
        let state = self.state.clone();
        let task = self.task.clone();
        let provider_name = provider.config.name.clone();
        let source = self.source.to_string();
        let label = self.label;
        let allowed = tokio::task::spawn_blocking(move || {
            let allowed = llm_cost_policy_allows(&state, &task, Some(&provider_name), &source);
            let phase = if allowed {
                "provider_attempt_start"
            } else {
                "cost_policy_wait"
            };
            touch_lease_blocking(&state, &task.task_id, task.claim_attempt, label, phase);
            allowed
        })
        .await
        .map_err(|_| "task_budget_ledger_unavailable".to_owned())?;
        if !allowed {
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

    pub(super) fn record_failure(
        &mut self,
        provider: &LlmProviderRuntime,
        name: &str,
        attempt: CircuitAttempt<'_>,
        error: &ProviderError,
    ) {
        attempt.note_error(error);
        let snapshot = provider.breaker.snapshot();
        let cooldown = snapshot.remaining_cooldown_ms.div_ceil(1_000);
        self.state.note_task_provider_breaker_snapshot_with_label(
            &self.task.task_id,
            self.label,
            name,
            snapshot,
        );
        if error.kind == ProviderErrorKind::QuotaExhausted {
            self.quota_errors += 1;
            self.quota_provider = Some(provider.config.name.clone());
            return;
        }
        let Some(seconds) = error.background_wait_seconds() else {
            return;
        };
        let retry_after_seconds = seconds.max(cooldown);
        // Do not let the last provider in a fallback chain mask an earlier
        // opportunity to resume. Each provider also enforces its own delay.
        if self
            .wait
            .as_ref()
            .is_some_and(|wait| wait.retry_after_seconds <= retry_after_seconds)
        {
            return;
        }
        let message_key = match error.kind {
            ProviderErrorKind::RateLimited => "provider.rate_limited",
            _ => "provider.temporarily_unavailable",
        };
        self.wait = Some(TaskProviderBlocker {
            provider: provider.config.name.clone(),
            status_code: error.observability_kind().to_string(),
            retry_after_seconds,
            external_provider_blocked: true,
            message_key: message_key.to_string(),
        });
    }

    pub(super) fn finish_failure(&mut self, attempts: u64) {
        let all_quota = attempts > 0 && attempts == self.quota_errors;
        if all_quota && self.skipped.is_empty() {
            if let Some(provider) = self.quota_provider.take() {
                self.state
                    .note_task_provider_quota_exhausted(&self.task.task_id, provider);
            }
            return;
        }
        if attempts > 0 && !all_quota && self.wait.is_none() {
            return;
        }
        let next_wait = self
            .wait
            .take()
            .into_iter()
            .chain(super::provider_circuit_wait_blocker(&self.skipped))
            .min_by_key(|wait| wait.retry_after_seconds);
        if let Some(blocker) = next_wait {
            self.state
                .note_task_provider_blocker(&self.task.task_id, blocker);
        }
    }
}
