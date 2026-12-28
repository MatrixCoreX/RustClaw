use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use claw_core::model_turn::{ModelTurnEvent, ModelTurnRequest, ModelTurnResponse};
use serde_json::json;
use tracing::{info, warn};

use super::{
    llm_cost_policy_allows, record_llm_cost, start_llm_task_lease_heartbeat,
    stop_llm_task_lease_heartbeat, touch_llm_task_lease, NO_ELIGIBLE_LLM_PROVIDER_ERR,
    TASK_LLM_COST_POLICY_BLOCKED_ERR,
};
use crate::providers::client::ProviderErrorKind;
use crate::runtime::TaskProviderBlocker;
use crate::{AppState, ClaimedTask};

const MODEL_DELTA_ARCHIVE_SAMPLE_INTERVAL: u64 = 64;

#[path = "llm_gateway_output_recovery.rs"]
mod output_recovery;
pub(crate) use output_recovery::run_native_model_turn_with_fallback;

#[derive(Default)]
struct ModelTurnEventArchiveProjection {
    delta_count: u64,
}

impl ModelTurnEventArchiveProjection {
    fn should_publish(&mut self, event: &ModelTurnEvent) -> bool {
        match event {
            ModelTurnEvent::Started { .. } => {
                self.delta_count = 0;
                true
            }
            ModelTurnEvent::TextDelta { .. } | ModelTurnEvent::ToolCallDelta { .. } => {
                self.delta_count = self.delta_count.saturating_add(1);
                self.delta_count == 1
                    || self
                        .delta_count
                        .is_multiple_of(MODEL_DELTA_ARCHIVE_SAMPLE_INTERVAL)
            }
            ModelTurnEvent::ToolCall { .. }
            | ModelTurnEvent::Usage { .. }
            | ModelTurnEvent::Finished { .. }
            | ModelTurnEvent::Interrupted { .. } => true,
        }
    }
}

async fn run_native_model_turn_attempt(
    state: &AppState,
    task: &ClaimedTask,
    prompt: &str,
    prompt_source: &str,
    request: &ModelTurnRequest,
    mut hints: crate::ChatRequestHints,
) -> Result<Option<ModelTurnResponse>, String> {
    if state.task_provider_quota_exhausted(&task.task_id).is_some() {
        return Err(super::PROVIDER_QUOTA_TERMINATED.to_string());
    }
    let task_providers = state.task_llm_providers(task);
    if !task_providers
        .iter()
        .any(|provider| provider.model_capabilities().native_tools)
    {
        return Ok(None);
    }
    state.clear_task_provider_blocker(&task.task_id);
    state.clear_task_cost_blocker(&task.task_id);
    let _resource_lease = super::acquire_llm_resource_lease(state, task)?;
    state.restore_task_llm_call_count_from_cost_ledger(&task.task_id);
    if !llm_cost_policy_allows(state, task, None, prompt_source) {
        return Err(TASK_LLM_COST_POLICY_BLOCKED_ERR.to_string());
    }
    let prompt_label = super::classify_prompt_source(prompt_source);
    hints.requires_native_tools = true;
    hints.timeout_seconds = hints.timeout_seconds.or_else(|| {
        request
            .metadata
            .get("provider_timeout_seconds")
            .and_then(serde_json::Value::as_u64)
    });
    crate::task_model_selection::apply_task_model_policy_hints(task, &mut hints);
    let serialized_input =
        serde_json::to_string(request).map_err(|_| "model_request_serialization_failed")?;
    hints.host_admission = Some(crate::task_budget_contract::model_admission::prepare(
        state,
        task,
        &serialized_input,
        prompt_label,
        &mut hints,
    )?);
    // Match host admission: the prompt alone omits tool definitions and
    // response schemas, which can be larger than the conversation itself.
    let routing_plan = crate::providers::route_providers(task_providers, &serialized_input, &hints);
    let input_too_large = routing_plan.can_retry_shorter_input(&hints);
    drop(serialized_input);
    state.note_task_provider_routing_plan_with_label(
        &task.task_id,
        prompt_label,
        routing_plan.evaluations,
    );
    if input_too_large {
        return Err(super::NATIVE_INPUT_TOO_LARGE_ERR.to_string());
    }
    if routing_plan.providers.is_empty() {
        return Err(NO_ELIGIBLE_LLM_PROVIDER_ERR.to_string());
    }
    state.note_task_llm_call_with_label_and_prompt_size(&task.task_id, prompt_label, prompt.len());
    let logical_call_index = state.task_llm_call_count(&task.task_id);

    touch_llm_task_lease(
        state,
        &task.task_id,
        task.claim_attempt,
        prompt_label,
        "native_turn_start",
    );
    let mut heartbeat_stop = Some(start_llm_task_lease_heartbeat(
        state.clone(),
        task.task_id.clone(),
        task.claim_attempt,
        prompt_label,
    ));
    let call_started_at = std::time::Instant::now();
    let mut last_error = NO_ELIGIBLE_LLM_PROVIDER_ERR.to_string();
    let mut recoverable_blocker = None;
    let mut attempted_provider_count = 0_u64;
    let mut context_length_error_count = 0_u64;
    let mut quota_error_count = 0_u64;
    let mut quota_provider = None;
    let mut skipped_providers = Vec::new();
    let model_event_index = Arc::new(AtomicU64::new(0));
    let conversation_interrupt = state.worker.model_turn_interrupt_token(&task.task_id);

    for provider in routing_plan.providers {
        let provider_name = format!("{}:{}", provider.config.name, provider.config.model);
        let breaker_attempt = provider.breaker.before_attempt();
        match breaker_attempt.decision {
            crate::providers::AttemptDecision::SkipCooldown { remaining_ms }
            | crate::providers::AttemptDecision::SkipTrialInFlight {
                retry_after_ms: remaining_ms,
            } => {
                skipped_providers.push((provider_name, remaining_ms));
                continue;
            }
            crate::providers::AttemptDecision::Allow
            | crate::providers::AttemptDecision::AllowTrial => {}
        }
        if !llm_cost_policy_allows(
            state,
            task,
            Some(provider.config.name.as_str()),
            prompt_source,
        ) {
            stop_llm_task_lease_heartbeat(&mut heartbeat_stop);
            return Err(TASK_LLM_COST_POLICY_BLOCKED_ERR.to_string());
        }
        let provider_started_at = std::time::Instant::now();
        attempted_provider_count = attempted_provider_count.saturating_add(1);
        info!(
            "{} [MODEL_TURN] stage=request task_id={} provider={} prompt_source={} native_tools=true",
            crate::highlight_tag("llm"),
            task.task_id,
            provider_name,
            prompt_source
        );
        let event_state = state.clone();
        let event_task = task.clone();
        let event_provider = provider_name.clone();
        let event_index = model_event_index.clone();
        let event_archive_projection =
            Arc::new(Mutex::new(ModelTurnEventArchiveProjection::default()));
        let presentation_observer = Arc::new(
            crate::assistant_presentation_stream::NativePresentationObserver::new(
                state.clone(),
                task.clone(),
                provider_name.clone(),
                logical_call_index,
            ),
        );
        let event_sink: crate::providers::client::ModelTurnEventSink =
            Arc::new(move |event: ModelTurnEvent| {
                let index = event_index.fetch_add(1, Ordering::Relaxed) + 1;
                let archive_event = event_archive_projection
                    .lock()
                    .map(|mut projection| projection.should_publish(&event))
                    .unwrap_or(true);
                if archive_event {
                    publish_model_turn_event(
                        &event_state,
                        &event_task,
                        &event_provider,
                        index,
                        &event,
                    );
                }
                presentation_observer.observe(&event);
            });
        let attempts_before = hints
            .host_admission
            .as_ref()
            .map_or(0, |guard| guard.attempts_started());
        let provider_turn = crate::providers::call_model_turn_with_retry(
            provider.clone(),
            request,
            &hints,
            Some(event_sink),
        );
        let provider_result = tokio::select! {
            biased;
            interrupted = super::interrupt::wait(state.worker.task_cancellation_token(&task.task_id), &conversation_interrupt) => {
                stop_llm_task_lease_heartbeat(&mut heartbeat_stop);
                crate::assistant_presentation::abort_active_answer(
                    state,
                    task,
                    interrupted.reason(),
                    interrupted.message_key(),
                    true,
                );
                let _ = crate::task_event_transport::publish_claimed_event(
                    state,
                    task,
                    "model_turn_interrupted",
                    json!({
                        "schema_version": 1,
                        "reason_code": interrupted.reason(),
                        "logical_call_index": logical_call_index,
                        "provider": provider_name,
                        "usage_status": "unknown",
                    }),
                );
                let interrupted_attempts = hints.host_admission.as_ref()
                    .map_or(0, |guard| guard.attempts_started()).saturating_sub(attempts_before);
                if interrupted_attempts > 0 {
                    record_llm_cost(
                        state,
                        task,
                        crate::providers::build_cost_record(
                            logical_call_index,
                            prompt_label,
                            &provider.config.name,
                            &provider.config.model,
                            interrupted.cost_status(),
                            interrupted_attempts as usize,
                            None,
                            provider.pricing.as_ref(),
                        ),
                        prompt_source,
                    );
                }
                state.note_task_llm_elapsed_with_label(
                    &task.task_id,
                    prompt_label,
                    call_started_at.elapsed().as_millis() as u64,
                );
                return Err(interrupted.reason().to_string());
            }
            result = provider_turn => result,
        };
        match provider_result {
            Ok(mut output) => {
                provider
                    .latency
                    .note_sample(provider_started_at.elapsed().as_millis() as u64);
                breaker_attempt.note_success();
                state.note_task_provider_attempts_with_label(
                    &task.task_id,
                    prompt_label,
                    output.attempts,
                    output.retryable_error_count,
                    output.last_retry_error_kind,
                    None,
                );
                let vendor = crate::llm_vendor_name(&provider);
                let (cleaned_text, sanitized) =
                    crate::maybe_sanitize_llm_text_output(vendor, &output.turn.text);
                output.turn.text = cleaned_text;
                let clean_response = model_turn_log_response(&output.turn);
                // Every event has already reached the presentation observer and the
                // bounded task-event projection. Keeping token deltas in the next
                // planner state only duplicates provider data and amplifies memory.
                output.turn.events.clear();
                crate::append_model_io_log(
                    state,
                    task,
                    &provider,
                    logical_call_index,
                    "ok",
                    prompt_source,
                    prompt,
                    &output.request_payload,
                    Some(&output.raw_response),
                    Some(&clean_response),
                    output.turn.usage.as_ref(),
                    sanitized,
                    None,
                );
                record_llm_cost(
                    state,
                    task,
                    crate::providers::build_cost_record(
                        logical_call_index,
                        prompt_label,
                        &provider.config.name,
                        &provider.config.model,
                        "ok",
                        output.attempts,
                        output.turn.usage.as_ref(),
                        provider.pricing.as_ref(),
                    ),
                    prompt_source,
                );
                state.note_task_llm_elapsed_with_label(
                    &task.task_id,
                    prompt_label,
                    call_started_at.elapsed().as_millis() as u64,
                );
                state.clear_task_provider_blocker(&task.task_id);
                stop_llm_task_lease_heartbeat(&mut heartbeat_stop);
                touch_llm_task_lease(
                    state,
                    &task.task_id,
                    task.claim_attempt,
                    prompt_label,
                    "native_turn_success",
                );
                return Ok(Some(output.turn));
            }
            Err(err) => {
                if err.host_admission_blocked {
                    stop_llm_task_lease_heartbeat(&mut heartbeat_stop);
                    return Err(err.message);
                }
                if err.kind == ProviderErrorKind::QuotaExhausted {
                    quota_error_count = quota_error_count.saturating_add(1);
                    quota_provider = Some(provider.config.name.clone());
                }
                if err.kind == ProviderErrorKind::ContextLengthExceeded {
                    context_length_error_count = context_length_error_count.saturating_add(1);
                }
                provider
                    .latency
                    .note_sample(provider_started_at.elapsed().as_millis() as u64);
                let error_kind = err.observability_kind();
                if err.should_trip_breaker() {
                    breaker_attempt.note_failure();
                } else if err.should_reset_breaker() {
                    breaker_attempt.note_success();
                }
                if let Some(retry_after_seconds) = err.background_wait_seconds() {
                    recoverable_blocker = Some(TaskProviderBlocker {
                        provider: provider.config.name.clone(),
                        status_code: error_kind.to_string(),
                        retry_after_seconds,
                        external_provider_blocked: true,
                        message_key: provider_message_key(err.kind).to_string(),
                    });
                }
                state.note_task_provider_attempts_with_label(
                    &task.task_id,
                    prompt_label,
                    err.attempts,
                    err.retryable_error_count,
                    None,
                    Some(error_kind),
                );
                crate::append_model_io_log(
                    state,
                    task,
                    &provider,
                    logical_call_index,
                    "failed",
                    prompt_source,
                    prompt,
                    &err.request_payload,
                    err.raw_response.as_deref(),
                    None,
                    err.usage.as_ref(),
                    false,
                    Some(&err.message),
                );
                record_llm_cost(
                    state,
                    task,
                    crate::providers::build_cost_record(
                        logical_call_index,
                        prompt_label,
                        &provider.config.name,
                        &provider.config.model,
                        "failed",
                        err.attempts,
                        err.usage.as_ref(),
                        provider.pricing.as_ref(),
                    ),
                    prompt_source,
                );
                last_error =
                    format!("provider={provider_name} error_kind={error_kind} failed: {err}");
                warn!("{last_error}");
            }
        }
    }

    if attempted_provider_count == 0 {
        recoverable_blocker = super::provider_circuit_wait_blocker(&skipped_providers);
    }
    if attempted_provider_count > 0 && quota_error_count == attempted_provider_count {
        if skipped_providers.is_empty() {
            state.note_task_provider_quota_exhausted(&task.task_id, quota_provider.unwrap());
            recoverable_blocker = None;
        } else {
            recoverable_blocker = super::provider_circuit_wait_blocker(&skipped_providers);
        }
    }
    if let Some(blocker) = recoverable_blocker {
        state.note_task_provider_blocker(&task.task_id, blocker);
    }
    state.note_task_llm_elapsed_with_label(
        &task.task_id,
        prompt_label,
        call_started_at.elapsed().as_millis() as u64,
    );
    stop_llm_task_lease_heartbeat(&mut heartbeat_stop);
    if state.task_provider_quota_exhausted(&task.task_id).is_some() {
        return Err(super::PROVIDER_QUOTA_TERMINATED.to_string());
    }
    if attempted_provider_count > 0 && context_length_error_count == attempted_provider_count {
        return Err(super::CONTEXT_LENGTH_EXCEEDED_ERR.to_string());
    }
    Err(last_error)
}

fn model_turn_log_response(turn: &ModelTurnResponse) -> String {
    if turn.tool_calls.is_empty() {
        return turn.text.clone();
    }
    json!({
        "text": turn.text,
        "tool_calls": turn.tool_calls,
        "finish_reason": turn.finish_reason,
    })
    .to_string()
}

fn provider_message_key(kind: ProviderErrorKind) -> &'static str {
    match kind {
        ProviderErrorKind::QuotaExhausted => "provider.quota_exhausted",
        ProviderErrorKind::RateLimited => "provider.rate_limited",
        _ => "provider.temporarily_unavailable",
    }
}

fn publish_model_turn_event(
    state: &AppState,
    task: &ClaimedTask,
    provider: &str,
    model_event_index: u64,
    event: &ModelTurnEvent,
) {
    let payload = model_turn_event_payload(provider, model_event_index, event);
    if let Err(error) =
        crate::task_event_transport::publish_claimed_event(state, task, "model_turn", payload)
    {
        warn!(
            "model_turn_event_publish_failed task_id={} error={}",
            task.task_id,
            crate::truncate_for_log(&error.to_string())
        );
    }
}

fn model_turn_event_payload(
    provider: &str,
    model_event_index: u64,
    event: &ModelTurnEvent,
) -> serde_json::Value {
    match event {
        ModelTurnEvent::Started { attempt } => {
            json!({"model_event_index": model_event_index, "provider": provider, "type": "started", "attempt": attempt})
        }
        ModelTurnEvent::TextDelta { text } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "text_delta",
            "text_delta_bytes": text.len()
        }),
        ModelTurnEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments_delta,
        } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "tool_call_delta",
            "tool_index": index,
            "tool_call_id": id,
            "tool_name": name,
            "arguments_delta_bytes": arguments_delta.len()
        }),
        ModelTurnEvent::ToolCall { call } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "tool_call",
            "tool_call_id": call.id,
            "tool_name": call.name
        }),
        ModelTurnEvent::Usage { usage } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "usage",
            "usage": usage
        }),
        ModelTurnEvent::Finished { reason } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "finished",
            "finish_reason": reason
        }),
        ModelTurnEvent::Interrupted { code, retryable } => json!({
            "model_event_index": model_event_index,
            "provider": provider,
            "type": "interrupted",
            "code": code,
            "retryable": retryable
        }),
    }
}

#[cfg(test)]
#[path = "llm_gateway_model_turn_tests.rs"]
mod tests;
