use std::sync::Arc;
use std::time::Duration;

use claw_core::config::AppConfig;
use tokio::sync::{oneshot, Semaphore};
use tracing::{info, warn};

use crate::providers::build_llm_http_client;
use crate::providers::client::ProviderErrorKind;
use crate::runtime::TaskProviderBlocker;
use crate::{AppState, ClaimedTask, LlmProviderRuntime};
pub(crate) use claw_core::provider_failure_policy::PROVIDER_QUOTA_TERMINATED;
use claw_core::skill_registry::{SkillResourceClass, SkillResourceRequest};

#[path = "llm_gateway_call.rs"]
mod call;

#[path = "llm_gateway_interrupt.rs"]
mod interrupt;

#[path = "llm_gateway_model_turn.rs"]
mod model_turn;
pub(crate) use model_turn::run_native_model_turn_with_fallback;

const TASK_LLM_COST_POLICY_BLOCKED_ERR: &str = "llm_cost_policy_blocked";
const NO_ELIGIBLE_LLM_PROVIDER_ERR: &str = "no_eligible_llm_provider";
pub(crate) const NATIVE_INPUT_TOO_LARGE_ERR: &str = "native_input_estimate_exceeds_context";
pub(crate) const CONTEXT_LENGTH_EXCEEDED_ERR: &str = "context_length_exceeded";
pub(crate) const NATIVE_OUTPUT_LIMIT_EXHAUSTED_ERR: &str = "native_model_output_limit_exhausted";
pub(crate) const CONVERSATION_INPUT_INTERRUPTED_ERR: &str = "conversation_input_interrupted";
const LLM_RESOURCE_ADMISSION_WAIT_ERR: &str = "llm_resource_admission_wait";
const LLM_RESOURCE_ADMISSION_RETRY_SECONDS: u64 = 15;

/// The planner may omit native-only allocations when the entire task pool
/// is text-only. Admission and the final capability check stay in the gateway.
pub(crate) fn has_native_tools(providers: &[Arc<LlmProviderRuntime>]) -> bool {
    providers.iter().any(|provider| provider.model_capabilities().native_tools)
}

pub(crate) fn acquire_llm_resource_lease(
    state: &AppState,
    task: &ClaimedTask,
) -> Result<crate::resource_scheduler::ResourceLease, String> {
    let request = SkillResourceRequest {
        class: SkillResourceClass::ProviderQuota,
        cpu_cores: 1,
        memory_mb: 64,
        network_slots: 1,
        provider_slots: 1,
        ..SkillResourceRequest::default()
    };
    match state
        .skill_rt
        .skill_concurrency_gates
        .resource_broker()
        .try_acquire(
            Some(&request),
            state.skill_rt.skill_global_max_concurrency.max(1),
        ) {
        Ok(lease) => Ok(lease),
        Err(grant) => {
            let wait_reason = grant
                .wait_reason
                .unwrap_or("resource_admission_unavailable");
            state.note_task_provider_blocker(
                &task.task_id,
                TaskProviderBlocker {
                    provider: "resource_broker".to_string(),
                    status_code: wait_reason.to_string(),
                    retry_after_seconds: LLM_RESOURCE_ADMISSION_RETRY_SECONDS,
                    external_provider_blocked: false,
                    message_key: "clawd.task.resource_waiting".to_string(),
                },
            );
            let _ = crate::task_event_transport::publish_claimed_event(
                state,
                task,
                "resource_admission",
                serde_json::json!({
                    "schema_version": 1,
                    "source": "resource_broker",
                    "phase_key": "resource_waiting",
                    "progress_kind": "poll_status",
                    "resource_scope": "llm_model_turn",
                    "wait_reason": wait_reason,
                    "resource_grant": grant.projection,
                    "can_pause": true,
                    "can_cancel": true,
                }),
            );
            Err(LLM_RESOURCE_ADMISSION_WAIT_ERR.to_string())
        }
    }
}

fn llm_cost_policy_allows(
    state: &AppState,
    task: &ClaimedTask,
    provider: Option<&str>,
    prompt_source: &str,
) -> bool {
    match state.evaluate_llm_cost_budget(task, provider) {
        Ok(snapshot) => {
            if snapshot.hard_exceeded {
                warn!(
                    "{} [LLM_CALL] stage=cost_policy_block task_id={} provider={} prompt_source={} status={} observed_cost_usd_nanos={} hard_limit_usd_nanos={}",
                    crate::highlight_tag("llm"),
                    task.task_id,
                    provider.unwrap_or("provider_set"),
                    prompt_source,
                    snapshot.status,
                    snapshot.task_known_cost_usd_nanos,
                    snapshot.hard_task_limit_usd_nanos.unwrap_or(0),
                );
                false
            } else {
                true
            }
        }
        Err(err) => {
            warn!(
                "{} [LLM_CALL] stage=cost_policy_observation_error task_id={} provider={} prompt_source={} error={}",
                crate::highlight_tag("llm"),
                task.task_id,
                provider.unwrap_or("provider_set"),
                prompt_source,
                crate::truncate_for_log(&err),
            );
            true
        }
    }
}

// Pass only the serialized size to blocking admission. The prompt and tool
// schemas stay on the request path and are never copied into a worker job.
pub(crate) async fn prepare_model_call(
    state: &AppState,
    task: &ClaimedTask,
    input_bytes: usize,
    label: &'static str,
    source: &str,
    mut hints: crate::ChatRequestHints,
) -> Result<crate::ChatRequestHints, String> {
    let (state, task, source) = (state.clone(), task.clone(), source.to_owned());
    tokio::task::spawn_blocking(move || {
        state.restore_task_llm_call_count_from_cost_ledger(&task.task_id);
        if !llm_cost_policy_allows(&state, &task, None, &source) {
            return Err(TASK_LLM_COST_POLICY_BLOCKED_ERR.to_string());
        }
        hints.host_admission = Some(crate::task_budget_contract::model_admission::prepare_bytes(
            &state,
            &task,
            input_bytes,
            label,
            &mut hints,
        )?);
        Ok(hints)
    })
    .await
    .map_err(|_| "task_budget_ledger_unavailable".to_string())?
}

async fn record_llm_cost(
    state: &AppState,
    task: &ClaimedTask,
    record: crate::providers::LlmCallCostRecord,
    prompt_source: &str,
) {
    let (state, task, prompt_source) = (state.clone(), task.clone(), prompt_source.to_owned());
    if tokio::task::spawn_blocking(move || {
        let provider = record.provider.clone();
        if let Err(err) = state.note_task_llm_cost_record(&task, record) {
            warn!(
                "{} [LLM_CALL] stage=cost_ledger_write_error task_id={} prompt_source={} error={}",
                crate::highlight_tag("llm"),
                task.task_id,
                prompt_source,
                crate::truncate_for_log(&err),
            );
        }
        let _ = state.evaluate_llm_cost_budget(&task, Some(&provider));
    })
    .await
    .is_err()
    {
        warn!("model cost worker stopped");
    }
}

async fn touch_llm_task_lease(
    state: &AppState,
    task_id: &str,
    claim_attempt: i64,
    prompt_label: &str,
    stage: &str,
) {
    let state = state.clone();
    let task_id = task_id.to_owned();
    let label = prompt_label.to_owned();
    let stage = stage.to_owned();
    if tokio::task::spawn_blocking(move || {
        touch_lease_blocking(&state, &task_id, claim_attempt, &label, &stage)
    })
    .await
    .is_err()
    {
        warn!("model lease worker stopped");
    }
}

fn touch_lease_blocking(
    state: &AppState,
    task_id: &str,
    claim_attempt: i64,
    prompt_label: &str,
    stage: &str,
) {
    match crate::repo::touch_running_task(state, task_id, claim_attempt) {
        Ok(true) => {}
        Ok(false) => warn!(
            "{} [LLM_CALL] stage=lease_touch_skipped task_id={} prompt_label={} touch_stage={} reason=task_not_running",
            crate::highlight_tag("llm"),
            task_id,
            prompt_label,
            stage
        ),
        Err(err) => warn!(
            "{} [LLM_CALL] stage=lease_touch_failed task_id={} prompt_label={} touch_stage={} err={}",
            crate::highlight_tag("llm"),
            task_id,
            prompt_label,
            stage,
            err
        ),
    }
}

fn llm_lease_heartbeat_interval_secs(state: &AppState) -> u64 {
    state
        .worker
        .worker_task_heartbeat_seconds
        .max(5)
        .saturating_div(2)
        .clamp(5, 30)
}

fn start_llm_task_lease_heartbeat(
    state: AppState,
    task_id: String,
    claim_attempt: i64,
    prompt_label: &'static str,
) -> oneshot::Sender<()> {
    let interval_secs = llm_lease_heartbeat_interval_secs(&state);
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(interval_secs)) => {
                    touch_llm_task_lease(
                        &state,
                        &task_id,
                        claim_attempt,
                        prompt_label,
                        "provider_wait",
                    ).await;
                }
                _ = &mut stop_rx => {
                    break;
                }
            }
        }
    });
    stop_tx
}

/// Phase 1.5: 把 `prompt_source`（可能很长且带文件路径/版本/vendor 修饰）
/// 收敛成短 label，作为 per-task LLM 指标的 by-prompt 分桶 key。
///
/// 规则：按 `prompt_source` 包含的特征字符串归类。任何无法识别的归到
/// `"other"`，避免分桶炸开成无穷多 key。
///
/// 这套 label 是诊断维度（"哪个 prompt 把单任务额度烧光了"），不参与
/// 预算判断，所以稳定优先于精确——后续新增 prompt 模板时可以直接补一行。
pub(crate) fn classify_prompt_source(prompt_source: &str) -> &'static str {
    let s = prompt_source.to_ascii_lowercase();
    // 顺序很重要：更具体的匹配放前面，避免被宽泛规则吃掉。
    if s.contains("context_compaction") {
        "context_compaction"
    } else if s.contains("plan_repair") || s.contains("native_plan_contract_repair") {
        "plan_repair"
    } else if s.contains("native_action_protocol") || s.contains("native_turn_context") {
        "plan"
    } else if s.contains("single_step_planner")
        || s.contains("single_plan_execution")
        || s.contains("loop_incremental_plan")
        || s.contains("plan_")
    {
        "plan"
    } else if s.contains("delivery_text_classifier") {
        "delivery_classifier"
    } else if s.contains("direct_classifier") {
        "direct_classifier"
    } else if s.contains("observed_answer_fallback") || s.contains("observed_") {
        "observed"
    } else if s.contains("user_response_composer") {
        "user_response_composer"
    } else if s.contains("user_response_contract_validator") {
        "user_response_validator"
    } else if s.contains("clarify_question") {
        "clarify"
    } else if s.contains("schedule_intent") {
        "schedule"
    } else if s.contains("command_intent") || s.contains("nl2cmd") {
        "nl2cmd"
    } else if s.contains("memory_") || s.contains("memory_extract") || s.contains("memory_judge") {
        "memory"
    } else if s.contains("transcript_revision_prompt") {
        "transcript_review"
    } else if s.contains("verifier") || s.contains("verify_") {
        "verifier"
    } else if s.contains("chat_") || s.contains("chat:") || s.contains("chat_template") {
        "chat"
    } else if s.contains("semantic_judge") {
        "semantic_judge"
    } else {
        "other"
    }
}

pub(crate) fn build_providers(config: &AppConfig) -> Vec<Arc<LlmProviderRuntime>> {
    let (provider_override, model_override) =
        claw_core::llm_provider_descriptors::process_overrides();
    build_providers_with_overrides(
        config,
        provider_override.as_deref(),
        model_override.as_deref(),
        true,
        None,
    )
}

pub(crate) fn build_providers_for_selection(
    config: &AppConfig,
    provider_override: Option<&str>,
    model_override: Option<&str>,
) -> Vec<Arc<LlmProviderRuntime>> {
    build_providers_with_overrides(config, provider_override, model_override, false, None)
}

pub(crate) fn build_selected_providers(
    state: &AppState,
    config: &AppConfig,
    provider: &str,
    model: &str,
) -> Vec<Arc<LlmProviderRuntime>> {
    build_providers_with_overrides(
        config,
        Some(provider),
        Some(model),
        false,
        Some(&state.metrics.selected_runtime_pool),
    )
}

pub(crate) fn build_provider_runtime(
    config: claw_core::config::LlmProviderConfig,
    pricing: Option<claw_core::config::LlmModelPricingConfig>,
) -> Option<Arc<LlmProviderRuntime>> {
    let client = build_llm_http_client(config.timeout_seconds).ok()?;
    let semaphore = Arc::new(Semaphore::new(config.max_concurrency.max(1)));
    Some(Arc::new(LlmProviderRuntime {
        config,
        pricing,
        latency: Arc::new(crate::providers::LlmProviderLatencyTracker::default()),
        client,
        semaphore,
        breaker: Arc::new(crate::providers::CircuitBreaker::new()),
    }))
}

fn build_providers_with_overrides(
    config: &AppConfig,
    provider_override: Option<&str>,
    model_override: Option<&str>,
    log_env_overrides: bool,
    pool: Option<&crate::task_model_selection::SelectedRuntimePool>,
) -> Vec<Arc<LlmProviderRuntime>> {
    if log_env_overrides {
        if let Some(model) = model_override {
            info!("Model override enabled: {}", model);
        }
        if let Some(name) = provider_override {
            info!("Provider override enabled: {}", name);
        }
    }
    let providers: Vec<_> = claw_core::llm_provider_descriptors::effective_provider_configs(
        &config.llm,
        provider_override,
        model_override,
    )
    .into_iter()
    .filter_map(|runtime_cfg| {
        let pricing = crate::providers::resolve_model_pricing(
            &config.llm.pricing,
            &runtime_cfg.name,
            &runtime_cfg.provider_type,
            &runtime_cfg.model,
        );
        match pool {
            Some(pool) => pool.resolve(runtime_cfg, pricing),
            None => build_provider_runtime(runtime_cfg, pricing),
        }
    })
    .collect();
    if providers.is_empty() {
        if let Some(name) = provider_override {
            warn!("Provider override not found in config: {}", name);
        }
    }
    providers
}

pub(crate) async fn run_with_fallback_with_prompt_source(
    state: &AppState,
    task: &ClaimedTask,
    prompt: &str,
    prompt_source: &str,
) -> Result<String, String> {
    run_with_fallback_with_hints(
        state,
        task,
        prompt,
        prompt_source,
        crate::ChatRequestHints::default(),
    )
    .await
}

pub(crate) async fn run_with_fallback_with_hints(
    state: &AppState,
    task: &ClaimedTask,
    prompt: &str,
    prompt_source: &str,
    mut hints: crate::ChatRequestHints,
) -> Result<String, String> {
    crate::task_model_selection::apply_task_model_policy_hints(task, &mut hints);
    let task_providers = state.task_llm_providers(task);
    run_with_fallback_on_providers_with_hints(
        state,
        task,
        prompt,
        prompt_source,
        hints,
        task_providers,
    )
    .await
}

pub(crate) async fn run_with_fallback_on_providers_with_hints(
    state: &AppState,
    task: &ClaimedTask,
    prompt: &str,
    prompt_source: &str,
    hints: crate::ChatRequestHints,
    providers: Vec<Arc<LlmProviderRuntime>>,
) -> Result<String, String> {
    run_with_provider_resource(state, task, prompt, prompt_source, hints, providers, None)
        .await
        .and_then(|(text, reason)| {
            if text.is_empty() && reason == claw_core::model_turn::ModelFinishReason::Length {
                Err("model_output_truncated".to_owned())
            } else {
                Ok(text)
            }
        })
}

pub(crate) async fn run_with_provider_resource(
    state: &AppState,
    task: &ClaimedTask,
    prompt: &str,
    prompt_source: &str,
    hints: crate::ChatRequestHints,
    providers: Vec<Arc<LlmProviderRuntime>>,
    admitted: Option<&crate::resource_scheduler::ResourceLease>,
) -> Result<(String, claw_core::model_turn::ModelFinishReason), String> {
    if state.task_provider_quota_exhausted(&task.task_id).is_some() {
        return Err(PROVIDER_QUOTA_TERMINATED.to_string());
    }
    let _prompt_debug_enabled = state.policy.routing.debug_log_prompt;
    if providers.is_empty() {
        return Err("No available LLM provider configured".to_string());
    }
    state.clear_task_provider_blocker(&task.task_id);
    state.clear_task_cost_blocker(&task.task_id);
    let _resource_lease = match admitted {
        Some(_) => None,
        None => Some(acquire_llm_resource_lease(state, task)?),
    };
    let prompt_label = classify_prompt_source(prompt_source);
    let hints = prepare_model_call(
        state,
        task,
        prompt.len(),
        prompt_label,
        prompt_source,
        hints,
    )
    .await?;
    let routing_plan = crate::providers::route_providers(providers, prompt, &hints);
    state.note_task_provider_routing_plan_with_label(
        &task.task_id,
        prompt_label,
        routing_plan.evaluations,
    );
    let providers = routing_plan.providers;
    if providers.is_empty() {
        return Err(NO_ELIGIBLE_LLM_PROVIDER_ERR.to_string());
    }
    let mut call = call::ModelCall::new(state, task, prompt_label, prompt_source, prompt.len());
    let call_started_at = std::time::Instant::now();

    let mut last_error = "unknown llm error".to_string();
    let mut attempted_provider_count = 0_u64;
    let mut context_length_error_count = 0_u64;
    let conversation_interrupt = state.worker.model_turn_interrupt_token(&task.task_id);

    for provider in &providers {
        let vendor = crate::llm_vendor_name(provider);
        let model = provider.config.model.as_str();
        let model_kind = crate::llm_model_kind(provider);
        let provider_name = format!("{}:{}", provider.config.name, provider.config.model);

        let Some((breaker_attempt, logical_call_index)) =
            call.begin(provider, &provider_name).await?
        else {
            continue;
        };
        attempted_provider_count = attempted_provider_count.saturating_add(1);

        info!(
            "{} [LLM_CALL] stage=request task_id={} user_id={} chat_id={} vendor={} model={} model_kind={} provider={} prompt_source={}",
            crate::highlight_tag("llm"),
            task.task_id,
            task.user_id,
            task.chat_id,
            vendor,
            model,
            model_kind,
            provider_name,
            prompt_source
        );

        let provider_started_at = std::time::Instant::now();
        let attempts_before = hints
            .host_admission
            .as_ref()
            .map_or(0, |guard| guard.attempts_started());
        let provider_call =
            crate::call_provider_with_retry_with_hints(provider.clone(), prompt, &hints);
        let provider_result = tokio::select! {
            biased;
            interrupted = interrupt::wait(state.worker.task_cancellation_token(&task.task_id), &conversation_interrupt) => {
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
                    serde_json::json!({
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
                    ).await;
                }
                state.note_task_llm_elapsed_with_label(
                    &task.task_id,
                    prompt_label,
                    call_started_at.elapsed().as_millis() as u64,
                );
                return Err(interrupted.reason().to_string());
            }
            result = provider_call => result,
        };
        match provider_result {
            Ok(output) => {
                provider
                    .latency
                    .note_sample(provider_started_at.elapsed().as_millis() as u64);
                touch_llm_task_lease(
                    state,
                    &task.task_id,
                    task.claim_attempt,
                    prompt_label,
                    "provider_success",
                )
                .await;
                state.note_task_provider_attempts_with_label(
                    &task.task_id,
                    prompt_label,
                    output.attempts,
                    output.retryable_error_count,
                    output.last_retry_error_kind,
                    None,
                );
                let (cleaned_text, sanitized) =
                    crate::maybe_sanitize_llm_text_output(vendor, &output.text);
                if sanitized {
                    warn!(
                        "{} [LLM_CALL] stage=cleanup task_id={} user_id={} chat_id={} vendor={} model={} model_kind={} provider={} prompt_source={} note=removed_think_block",
                        crate::highlight_tag("llm"),
                        task.task_id,
                        task.user_id,
                        task.chat_id,
                        vendor,
                        model,
                        model_kind,
                        provider_name,
                        prompt_source
                    );
                }
                info!(
                    "{} [LLM_CALL] stage=response task_id={} user_id={} chat_id={} vendor={} model={} model_kind={} provider={} prompt_source={} response={}",
                    crate::highlight_tag("llm"),
                    task.task_id,
                    task.user_id,
                    task.chat_id,
                    vendor,
                    model,
                    model_kind,
                    provider_name,
                    prompt_source,
                    crate::truncate_for_log(&cleaned_text)
                );
                crate::append_model_io_log(
                    state,
                    task,
                    provider,
                    logical_call_index,
                    "ok",
                    prompt_source,
                    prompt,
                    &output.request_payload,
                    Some(&output.raw_response),
                    Some(&cleaned_text),
                    output.usage.as_ref(),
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
                        output.usage.as_ref(),
                        provider.pricing.as_ref(),
                    ),
                    prompt_source,
                )
                .await;
                let _ = crate::insert_audit_log(
                    state,
                    Some(task.user_id),
                    "run_llm",
                    Some(
                        &serde_json::json!({
                            "task_id": task.task_id,
                            "chat_id": task.chat_id,
                            "vendor": vendor,
                            "provider": provider.config.name,
                            "model": provider.config.model,
                            "model_kind": model_kind,
                            "status": "ok"
                        })
                        .to_string(),
                    ),
                    None,
                );
                state.note_task_llm_elapsed_with_label(
                    &task.task_id,
                    prompt_label,
                    call_started_at.elapsed().as_millis() as u64,
                );
                breaker_attempt.note_success();
                state.note_task_provider_breaker_snapshot_with_label(
                    &task.task_id,
                    prompt_label,
                    &provider_name,
                    provider.breaker.snapshot(),
                );
                crate::runtime::provider_diagnostics::clear();
                state.clear_task_provider_blocker(&task.task_id);
                touch_llm_task_lease(
                    state,
                    &task.task_id,
                    task.claim_attempt,
                    prompt_label,
                    "call_success",
                )
                .await;
                return Ok((cleaned_text, output.finish_reason));
            }
            Err(err) => {
                if err.host_admission_blocked {
                    return Err(err.message);
                }
                crate::runtime::provider_diagnostics::record(err.kind, err.retryable);
                if err.kind == ProviderErrorKind::ContextLengthExceeded {
                    context_length_error_count = context_length_error_count.saturating_add(1);
                }
                touch_llm_task_lease(
                    state,
                    &task.task_id,
                    task.claim_attempt,
                    prompt_label,
                    "provider_error",
                )
                .await;
                let error_kind = err.observability_kind();
                call.record_failure(provider, &provider_name, breaker_attempt, &err);
                state.note_task_provider_attempts_with_label(
                    &task.task_id,
                    prompt_label,
                    err.attempts,
                    err.retryable_error_count,
                    None,
                    Some(error_kind),
                );
                last_error =
                    format!("provider={provider_name} error_kind={error_kind} failed: {err}");
                warn!(
                    "{} [LLM_CALL] stage=error task_id={} user_id={} chat_id={} vendor={} model={} model_kind={} provider={} prompt_source={} error_kind={} error={}",
                    crate::highlight_tag("llm"),
                    task.task_id,
                    task.user_id,
                    task.chat_id,
                    vendor,
                    model,
                    model_kind,
                    provider_name,
                    prompt_source,
                    error_kind,
                    crate::truncate_for_log(&last_error)
                );
                crate::append_model_io_log(
                    state,
                    task,
                    provider,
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
                )
                .await;
                let _ = crate::insert_audit_log(
                    state,
                    Some(task.user_id),
                    "run_llm",
                    Some(
                        &serde_json::json!({
                            "task_id": task.task_id,
                            "chat_id": task.chat_id,
                            "vendor": vendor,
                            "provider": provider.config.name,
                            "model": provider.config.model,
                            "model_kind": model_kind,
                            "status": "failed",
                            "error_code": error_kind
                        })
                        .to_string(),
                    ),
                    Some(&last_error),
                );
                warn!("{last_error}");
            }
        }
    }

    state.note_task_llm_elapsed_with_label(
        &task.task_id,
        prompt_label,
        call_started_at.elapsed().as_millis() as u64,
    );
    if attempted_provider_count > 0 {
        touch_llm_task_lease(
            state,
            &task.task_id,
            task.claim_attempt,
            prompt_label,
            "call_failed",
        )
        .await;
    }
    call.finish_failure(attempted_provider_count);
    let skipped_providers = &call.skipped;
    if attempted_provider_count == 0 && !skipped_providers.is_empty() {
        // 全员被 breaker 拦下，所有 provider 当前都在 cooldown。
        // 这种情况要给一个**明确的可识别错误**，让上游日志/指标里能看见
        // "短时间集中失败"信号，而不是含糊的 "unknown llm error"。
        let detail = skipped_providers
            .iter()
            .map(|(provider, remaining_ms)| format!("{provider}(cooldown_ms={remaining_ms})"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "all llm providers in circuit-breaker cooldown: {detail}"
        ));
    }
    if !skipped_providers.is_empty() {
        // 至少有一个 provider 真的被打了（且全失败），但同时也跳过了若干在
        // cooldown 里的 provider。把跳过列表追加到 last_error 便于排障。
        let skipped_detail = skipped_providers
            .iter()
            .map(|(provider, remaining_ms)| format!("{provider}(cooldown_ms={remaining_ms})"))
            .collect::<Vec<_>>()
            .join(", ");
        last_error = format!("{last_error}; skipped_in_cooldown=[{}]", skipped_detail);
    }
    if attempted_provider_count > 0 && context_length_error_count == attempted_provider_count {
        return Err(CONTEXT_LENGTH_EXCEEDED_ERR.to_string());
    }
    if state.task_provider_quota_exhausted(&task.task_id).is_some() {
        return Err(PROVIDER_QUOTA_TERMINATED.to_string());
    }
    Err(last_error)
}

fn provider_circuit_wait_blocker(skipped: &[(String, u64)]) -> Option<TaskProviderBlocker> {
    let retry_after_seconds = skipped
        .iter()
        .map(|(_, milliseconds)| milliseconds.saturating_add(999) / 1_000)
        .min()?
        .max(1);
    Some(TaskProviderBlocker {
        provider: "provider_set".to_string(),
        status_code: "provider_circuit_open".to_string(),
        retry_after_seconds,
        external_provider_blocked: true,
        message_key: "provider.temporarily_unavailable".to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectedLlmConnection {
    pub(crate) vendor: String,
    pub(crate) provider_type: String,
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) api_key: String,
    pub(crate) hosted_relay: bool,
}

pub(crate) fn selected_llm_connection(
    state: &AppState,
    task: Option<&ClaimedTask>,
) -> Option<SelectedLlmConnection> {
    let providers = task
        .map(|task| state.task_llm_providers(task))
        .unwrap_or_else(|| state.core.llm_providers.clone());
    providers.first().map(|provider| SelectedLlmConnection {
        vendor: crate::llm_vendor_name(provider).to_string(),
        provider_type: provider.config.provider_type.clone(),
        base_url: provider.config.base_url.clone(),
        model: provider.config.model.clone(),
        // Keep the same broker-first/config-fallback source used by normal
        // model calls. The runner converts this into scoped child tokens.
        api_key: provider.api_key().to_string(),
        hosted_relay: provider.config.params.device_key_enrollment,
    })
}

#[cfg(test)]
#[path = "llm_gateway_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "llm_gateway_cancellation_tests.rs"]
mod cancellation_tests;
