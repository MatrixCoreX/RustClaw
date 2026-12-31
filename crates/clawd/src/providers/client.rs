//! Provider 调用入口（dispatcher） + 协议中性的公共类型与 HTTP 客户端构造。
//!
//! Phase 2.3：每种协议的实际请求 / 解析逻辑放在独立子模块：
//! - [`super::openai_compat`]
//! - [`super::google_gemini`]
//! - [`super::anthropic_claude`]
//!
//! 加新协议时：写一个新模块 + 在 [`call_provider`] 加一行分支即可。

use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use serde_json::Value;

use claw_core::model_turn::{ModelTurnEvent, ModelTurnRequest, ModelTurnResponse, ModelTurnUsage};

pub(crate) use claw_core::provider_failure_policy::ProviderFailureClass as ProviderErrorKind;

use crate::{LlmProviderRuntime, LLM_RETRY_TIMES};

/// 连接池里每个 host 最大闲置连接数。LLM 调用高峰期常见 2-4 家 provider 同时打，
/// 90 足以吃掉短时突发，同时避免闲置太多句柄。
const LLM_POOL_MAX_IDLE_PER_HOST: usize = 90;

/// 闲置连接最长保留时间；超过则关闭，防止 provider 端静默断开后下次调用仍复用
/// 死连接导致一次额外 retry。
const LLM_POOL_IDLE_TIMEOUT_SECS: u64 = 90;

/// TCP keep-alive 心跳间隔；对长 idle 的 LLM 流式/长文本请求能降低 NAT
/// 或中间网关静默断链导致的"首次失败 + 再 retry"开销。
const LLM_TCP_KEEPALIVE_SECS: u64 = 60;
const LLM_RATE_LIMIT_RETRY_TIMES_ENV_SUFFIX: &str = "LLM_RATE_LIMIT_RETRY_TIMES";
const DEFAULT_LLM_RATE_LIMIT_RETRY_TIMES: usize = 4;
const MAX_LLM_RATE_LIMIT_RETRY_TIMES: usize = 8;

// Reserve most of the request budget for generation. A stalled new connection
// should not hold a worker for the entire turn. Keep short deadlines intact.
fn provider_connect_timeout(request_seconds: u64) -> Duration {
    let request = request_seconds.max(1);
    Duration::from_secs(request.div_ceil(4).max(5).min(request))
}

/// 所有 LLM provider 共享的 `reqwest::Client` 构造器：
/// 统一设置超时 + 连接池 + TCP keep-alive，避免 `Client::new()` 裸建导致
/// 每次调用重新握手。`timeout_seconds` 为单次请求墙钟上限。
///
/// 注意：当前 reqwest 未启用 `http2` feature，这里只做 TCP 层 keep-alive；
/// 若后续启用 HTTP/2 feature 可在此补 `http2_keep_alive_interval`。
pub(crate) fn build_llm_http_client(timeout_seconds: u64) -> reqwest::Result<Client> {
    Client::builder()
        // Provider credentials and prompts belong only to the configured endpoint.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(provider_connect_timeout(timeout_seconds))
        .timeout(Duration::from_secs(timeout_seconds))
        .pool_max_idle_per_host(LLM_POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(Duration::from_secs(LLM_POOL_IDLE_TIMEOUT_SECS))
        .tcp_keepalive(Duration::from_secs(LLM_TCP_KEEPALIVE_SECS))
        .build()
}

pub(crate) type LlmUsageSnapshot = ModelTurnUsage;

#[derive(Debug, Clone)]
pub(crate) struct LlmProviderResponse {
    pub(crate) finish_reason: claw_core::model_turn::ModelFinishReason,
    pub(crate) text: String,
    pub(crate) request_payload: Value,
    pub(crate) raw_response: String,
    pub(crate) usage: Option<LlmUsageSnapshot>,
    pub(crate) attempts: usize,
    pub(crate) retryable_error_count: usize,
    pub(crate) last_retry_error_kind: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub(crate) struct ModelTurnProviderResponse {
    pub(crate) turn: ModelTurnResponse,
    pub(crate) request_payload: Value,
    pub(crate) raw_response: String,
    pub(crate) attempts: usize,
    pub(crate) retryable_error_count: usize,
    pub(crate) last_retry_error_kind: Option<&'static str>,
}

pub(crate) type ModelTurnEventSink = Arc<dyn Fn(ModelTurnEvent) + Send + Sync>;

#[derive(Debug, Clone)]
pub(crate) struct ProviderError {
    pub(crate) http_status: Option<u16>,
    pub(crate) host_admission_blocked: bool,
    /// Server not-before hint; yielded to the existing background checkpoint path.
    pub(super) retry_after_seconds: Option<u64>,
    pub(crate) retryable: bool,
    pub(crate) kind: ProviderErrorKind,
    pub(crate) message: String,
    pub(crate) request_payload: Value,
    pub(crate) raw_response: Option<String>,
    pub(crate) usage: Option<LlmUsageSnapshot>,
    pub(crate) attempts: usize,
    pub(crate) retryable_error_count: usize,
    breaker_impact: BreakerImpact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BreakerImpact {
    /// 基础设施层失败：网络抖动 / 超时 / 5xx，应该累计到 provider breaker。
    Failure,
    /// provider 已经正常返回了一个可解析的 HTTP 响应，说明链路是通的；
    /// 即使业务上失败（4xx/429/安全拦截/格式异常），也不该继续把 breaker 往 Open 推。
    Healthy,
    /// 本地或配置层错误，不足以说明 provider 健康或故障。
    Neutral,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl ProviderError {
    fn admission_blocked(message: String, attempts: usize, retryable_error_count: usize) -> Self {
        let mut error = Self::non_retryable(message, Value::Null);
        error.host_admission_blocked = true;
        error.attempts = attempts;
        error.retryable_error_count = retryable_error_count;
        error
    }
    pub(crate) fn is_rate_limited(&self) -> bool {
        self.kind == ProviderErrorKind::RateLimited
    }

    pub(crate) fn background_wait_seconds(&self) -> Option<u64> {
        self.kind
            .background_wait_seconds()
            .map(|default| self.retry_after_seconds.unwrap_or(default).max(1))
    }

    pub(super) fn timeout(message: String, request_payload: Value) -> Self {
        Self {
            retryable: true,
            kind: ProviderErrorKind::Timeout,
            message,
            request_payload,
            raw_response: None,
            usage: None,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Failure,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn retryable(message: String, request_payload: Value) -> Self {
        Self {
            retryable: true,
            kind: ProviderErrorKind::TransportRetryable,
            message,
            request_payload,
            raw_response: None,
            usage: None,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Failure,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn retryable_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: true,
            kind: ProviderErrorKind::ProviderRetryableResponse,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Failure,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn retryable_model_output_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: true,
            kind: ProviderErrorKind::ProviderRetryableResponse,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            // The provider answered successfully; only this model turn was malformed.
            breaker_impact: BreakerImpact::Healthy,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn non_retryable(message: String, request_payload: Value) -> Self {
        Self {
            retryable: false,
            kind: ProviderErrorKind::LocalNonRetryable,
            message,
            request_payload,
            raw_response: None,
            usage: None,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Neutral,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn non_retryable_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: false,
            kind: ProviderErrorKind::ProviderNonRetryableBusiness,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Healthy,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn context_length_exceeded_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: false,
            kind: ProviderErrorKind::ContextLengthExceeded,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Healthy,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn rate_limited_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: true,
            kind: ProviderErrorKind::RateLimited,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Healthy,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(super) fn quota_exhausted_with_response(
        message: String,
        request_payload: Value,
        raw_response: String,
        usage: Option<LlmUsageSnapshot>,
    ) -> Self {
        Self {
            retryable: false,
            kind: ProviderErrorKind::QuotaExhausted,
            message,
            request_payload,
            raw_response: Some(raw_response),
            usage,
            attempts: 1,
            retryable_error_count: 0,
            breaker_impact: BreakerImpact::Healthy,
            http_status: None,
            host_admission_blocked: false,
            retry_after_seconds: None,
        }
    }

    pub(crate) fn with_retry_metadata(
        mut self,
        attempts: usize,
        retryable_error_count: usize,
    ) -> Self {
        self.attempts = attempts.max(1);
        self.retryable_error_count = retryable_error_count;
        self
    }

    pub(crate) fn should_trip_breaker(&self) -> bool {
        self.breaker_impact == BreakerImpact::Failure
    }

    pub(crate) fn should_reset_breaker(&self) -> bool {
        self.breaker_impact == BreakerImpact::Healthy
    }

    pub(crate) fn observability_kind(&self) -> &'static str {
        self.kind.as_str()
    }
}

impl LlmProviderResponse {
    pub(crate) fn with_retry_metadata(
        mut self,
        attempts: usize,
        retryable_error_count: usize,
        last_retry_error_kind: Option<&'static str>,
    ) -> Self {
        self.attempts = attempts.max(1);
        self.retryable_error_count = retryable_error_count;
        self.last_retry_error_kind = last_retry_error_kind;
        self
    }
}

impl ModelTurnProviderResponse {
    fn with_retry_metadata(
        mut self,
        attempts: usize,
        retryable_error_count: usize,
        last_retry_error_kind: Option<&'static str>,
    ) -> Self {
        self.attempts = attempts.max(1);
        self.retryable_error_count = retryable_error_count;
        self.last_retry_error_kind = last_retry_error_kind;
        self
    }
}

/// Optional per-call generation hints (`temperature` / `max_tokens`).
///
/// 旧调用点（plan/normalizer 等）走默认 `ChatRequestHints::default()`：
/// 不主动设置 temperature/max_tokens，让 provider 走自己的默认值，与原行为一致。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LlmRoutingPreference {
    #[default]
    Balanced,
    // Non-default preferences are part of the provider-routing contract and
    // are currently exercised by routing-policy callers and tests.
    #[cfg_attr(not(test), allow(dead_code))]
    LowCost,
    #[cfg_attr(not(test), allow(dead_code))]
    LowLatency,
}

#[derive(Debug, Clone)]
pub(crate) struct ChatRequestHints {
    pub(crate) observed_http_status: Arc<std::sync::atomic::AtomicU16>,
    pub(crate) host_admission:
        Option<Arc<crate::task_budget_contract::model_admission::ModelAdmission>>,
    pub(crate) temperature: Option<f64>,
    pub(crate) max_tokens: Option<u64>,
    /// A recovery call must not silently shrink back to an exhausted output budget.
    pub(crate) minimum_output_tokens: Option<u64>,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) structured_verification: bool,
    pub(crate) timeout_seconds: Option<u64>,
    pub(crate) required_input_modalities: Vec<String>,
    pub(crate) minimum_context_window_tokens: Option<usize>,
    pub(crate) requires_native_tools: bool,
    pub(crate) routing_preference: LlmRoutingPreference,
}

impl Default for ChatRequestHints {
    fn default() -> Self {
        Self {
            observed_http_status: Arc::new(std::sync::atomic::AtomicU16::new(0)),
            host_admission: None,
            temperature: None,
            max_tokens: None,
            minimum_output_tokens: None,
            reasoning_effort: None,
            structured_verification: false,
            timeout_seconds: None,
            required_input_modalities: vec!["text".to_string()],
            minimum_context_window_tokens: None,
            requires_native_tools: false,
            routing_preference: LlmRoutingPreference::Balanced,
        }
    }
}

pub(crate) async fn call_provider_with_retry(
    provider: Arc<LlmProviderRuntime>,
    prompt: &str,
) -> Result<LlmProviderResponse, ProviderError> {
    call_provider_with_retry_with_hints(provider, prompt, &ChatRequestHints::default()).await
}

pub(crate) async fn call_provider_with_retry_with_hints(
    provider: Arc<LlmProviderRuntime>,
    prompt: &str,
    hints: &ChatRequestHints,
) -> Result<LlmProviderResponse, ProviderError> {
    let mut attempts = 0usize;
    let mut retryable_error_count = 0usize;
    let mut last_retry_error_kind = None;

    loop {
        attempts += 1;
        let mut attempt_hints = hints.clone();
        attempt_hints.observed_http_status = Arc::new(std::sync::atomic::AtomicU16::new(0));
        let attempt = if let Some(guard) = &hints.host_admission {
            Some(
                guard
                    .start_async(
                        &mut attempt_hints,
                        &provider.config.name,
                        &provider.config.model,
                    )
                    .await
                    .map_err(|code| {
                        ProviderError::admission_blocked(
                            code,
                            attempts.saturating_sub(1),
                            retryable_error_count,
                        )
                    })?,
            )
        } else {
            None
        };
        let result = call_provider(provider.clone(), prompt, &attempt_hints).await;
        if let Some(attempt) = attempt {
            let delay = result
                .as_ref()
                .err()
                .filter(|e| e.retryable && attempts <= retry_limit_for_provider_error(e))
                .map(|e| retry_delay_for_provider_error(e, attempts).as_millis() as u64)
                .unwrap_or(0);
            match &result {
                Ok(response) => {
                    attempt
                        .finish_async(
                            response.usage.as_ref(),
                            None,
                            0,
                            attempt_hints
                                .observed_http_status
                                .load(std::sync::atomic::Ordering::Relaxed),
                        )
                        .await
                }
                Err(error) => {
                    attempt
                        .finish_async(
                            error.usage.as_ref(),
                            Some(error),
                            delay,
                            attempt_hints
                                .observed_http_status
                                .load(std::sync::atomic::Ordering::Relaxed),
                        )
                        .await
                }
            }
        }
        match result {
            Ok(output) => {
                return Ok(output.with_retry_metadata(
                    attempts,
                    retryable_error_count,
                    last_retry_error_kind,
                ))
            }
            Err(err) if err.retryable => {
                retryable_error_count += 1;
                last_retry_error_kind = Some(err.observability_kind());
                let retry_limit = retry_limit_for_provider_error(&err);
                if attempts > retry_limit {
                    return Err(err.with_retry_metadata(attempts, retryable_error_count));
                }
                let delay = retry_delay_for_provider_error(&err, attempts);
                tokio::time::sleep(delay).await;
            }
            Err(err) => return Err(err.with_retry_metadata(attempts, retryable_error_count)),
        }
    }
}

pub(crate) async fn call_model_turn_with_retry(
    provider: Arc<LlmProviderRuntime>,
    request: &ModelTurnRequest,
    hints: &ChatRequestHints,
    event_sink: Option<ModelTurnEventSink>,
) -> Result<ModelTurnProviderResponse, ProviderError> {
    let mut attempts = 0usize;
    let mut retryable_error_count = 0usize;
    let mut last_retry_error_kind = None;

    loop {
        attempts += 1;
        let mut attempt_hints = hints.clone();
        attempt_hints.observed_http_status = Arc::new(std::sync::atomic::AtomicU16::new(0));
        let attempt = if let Some(guard) = &hints.host_admission {
            Some(
                guard
                    .start_async(
                        &mut attempt_hints,
                        &provider.config.name,
                        &provider.config.model,
                    )
                    .await
                    .map_err(|code| {
                        ProviderError::admission_blocked(
                            code,
                            attempts.saturating_sub(1),
                            retryable_error_count,
                        )
                    })?,
            )
        } else {
            None
        };
        if let Some(sink) = event_sink.as_ref() {
            sink(ModelTurnEvent::Started { attempt: attempts });
        }
        let result = call_model_turn(
            provider.clone(),
            request,
            &attempt_hints,
            event_sink.clone(),
        )
        .await;
        if let Some(attempt) = attempt {
            let delay = result
                .as_ref()
                .err()
                .filter(|e| e.retryable && attempts <= retry_limit_for_provider_error(e))
                .map(|e| retry_delay_for_provider_error(e, attempts).as_millis() as u64)
                .unwrap_or(0);
            match &result {
                Ok(response) => {
                    attempt
                        .finish_async(
                            response.turn.usage.as_ref(),
                            None,
                            0,
                            attempt_hints
                                .observed_http_status
                                .load(std::sync::atomic::Ordering::Relaxed),
                        )
                        .await
                }
                Err(error) => {
                    attempt
                        .finish_async(
                            error.usage.as_ref(),
                            Some(error),
                            delay,
                            attempt_hints
                                .observed_http_status
                                .load(std::sync::atomic::Ordering::Relaxed),
                        )
                        .await
                }
            }
        }
        match result {
            Ok(output) => {
                return Ok(output.with_retry_metadata(
                    attempts,
                    retryable_error_count,
                    last_retry_error_kind,
                ))
            }
            Err(err) if err.retryable => {
                if let Some(sink) = event_sink.as_ref() {
                    sink(ModelTurnEvent::Interrupted {
                        code: err.observability_kind().to_string(),
                        retryable: true,
                    });
                }
                retryable_error_count += 1;
                last_retry_error_kind = Some(err.observability_kind());
                let retry_limit = retry_limit_for_provider_error(&err);
                if attempts > retry_limit {
                    return Err(err.with_retry_metadata(attempts, retryable_error_count));
                }
                tokio::time::sleep(retry_delay_for_provider_error(&err, attempts)).await;
            }
            Err(err) => {
                if let Some(sink) = event_sink.as_ref() {
                    sink(ModelTurnEvent::Interrupted {
                        code: err.observability_kind().to_string(),
                        retryable: false,
                    });
                }
                return Err(err.with_retry_metadata(attempts, retryable_error_count));
            }
        }
    }
}

fn retry_limit_for_provider_error(err: &ProviderError) -> usize {
    retry_limit_for_provider_error_with_rate_limit_retries(err, configured_rate_limit_retry_times())
}

fn retry_limit_for_provider_error_with_rate_limit_retries(
    err: &ProviderError,
    rate_limit_retries: usize,
) -> usize {
    // Do not occupy a worker (or retry early) when the provider specifies a wait.
    // The gateway persists this hint in TaskProviderBlocker for background resume.
    if err.retry_after_seconds.is_some_and(|seconds| seconds > 0) {
        return 0;
    }
    if err.is_rate_limited() {
        rate_limit_retries.min(MAX_LLM_RATE_LIMIT_RETRY_TIMES)
    } else {
        LLM_RETRY_TIMES
    }
}

fn configured_rate_limit_retry_times() -> usize {
    let raw = claw_core::product_identity::env_string(LLM_RATE_LIMIT_RETRY_TIMES_ENV_SUFFIX).ok();
    effective_rate_limit_retry_times(raw.as_deref())
}

fn effective_rate_limit_retry_times(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|value| value.min(MAX_LLM_RATE_LIMIT_RETRY_TIMES))
        .unwrap_or(DEFAULT_LLM_RATE_LIMIT_RETRY_TIMES)
}

fn retry_delay_for_provider_error(err: &ProviderError, attempts: usize) -> Duration {
    if err.is_rate_limited() {
        return rate_limit_retry_delay(attempts);
    }
    Duration::from_millis(250 * attempts as u64)
}

fn rate_limit_retry_delay(attempts: usize) -> Duration {
    const SECONDS_BY_ATTEMPT: &[u64] = &[5, 15, 30, 60];
    let index = attempts.saturating_sub(1);
    let seconds = SECONDS_BY_ATTEMPT
        .get(index)
        .copied()
        .unwrap_or(*SECONDS_BY_ATTEMPT.last().unwrap_or(&60));
    Duration::from_secs(seconds)
}

/// Phase 2.3 完整版：LLM provider 抽象。
///
/// 每种线上协议实现这个 trait 一次，注册到 [`PROVIDER_IMPLS`] 静态数组里，
/// dispatcher [`call_provider`] 通过 `name()` 匹配分发。新接入一种协议时：
///   1. 在 `providers/` 下新建模块 `xxx.rs`，写 `pub(super) async fn call_xxx(..)`。
///   2. 加一个零字段 unit struct + impl `LlmProvider`。
///   3. 在 [`PROVIDER_IMPLS`] 数组追加引用。
///
/// 与之前纯 `match` 写法相比，这里多了一层 trait object 间接调用，但换来
/// 三个好处：
///   * 测试里可以 mock provider 实现而不用动 dispatcher。
///   * 协议列表 [`PROVIDER_IMPLS`] 一处可见，避免散在 dispatcher 内部。
///   * 未来要做"按协议聚合指标 / 按协议级别熔断策略"等横向逻辑时，可以在
///     trait 里加新方法集中实现，而不必改各个具体 fn。
///
/// 不引入 `async-trait` crate（避免新 crate 依赖），用 returning-boxed-future
/// 模式实现 trait object 安全的 async 方法。
pub(crate) type ProviderCallFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<LlmProviderResponse, ProviderError>> + Send>,
>;

pub(crate) type ModelTurnProviderCallFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<ModelTurnProviderResponse, ProviderError>> + Send>,
>;

pub(crate) trait LlmProvider: Send + Sync + 'static {
    /// 与 toml 里 `[[llm_providers]].type` / 内部 `LlmProviderConfig::provider_type`
    /// 完全一致的协议短名。dispatcher 用它做选择。
    fn name(&self) -> &'static str;

    /// 单次请求实现。`prompt` 与 `hints` 拷贝进 future 以满足 `'static` 约束
    /// （保留 `Arc<LlmProviderRuntime>` 走零拷贝）。
    fn call(
        &self,
        provider: Arc<LlmProviderRuntime>,
        prompt: String,
        hints: ChatRequestHints,
    ) -> ProviderCallFuture;

    fn call_turn(
        &self,
        _provider: Arc<LlmProviderRuntime>,
        _request: ModelTurnRequest,
        _hints: ChatRequestHints,
        _event_sink: Option<ModelTurnEventSink>,
    ) -> ModelTurnProviderCallFuture {
        let provider_type = self.name();
        Box::pin(async move {
            Err(ProviderError::non_retryable(
                format!("native_model_turn_unsupported provider_type={provider_type}"),
                Value::Null,
            ))
        })
    }
}

pub(crate) struct OpenAiCompatProvider;
pub(crate) struct GoogleGeminiProvider;
pub(crate) struct AnthropicClaudeProvider;

/// §7.5: fixture 回放 provider，零 HTTP，仅供 `cargo test` / nl-replay 使用。
/// 实际行为定义在 [`super::fixture_replay::FixtureReplayProvider`]，这里只
/// 把它纳入 [`PROVIDER_IMPLS`] 静态注册表，让生产 dispatcher 走正常路径。
pub(crate) use super::fixture_replay::FixtureReplayProvider;

impl LlmProvider for OpenAiCompatProvider {
    fn name(&self) -> &'static str {
        "openai_compat"
    }
    fn call(
        &self,
        provider: Arc<LlmProviderRuntime>,
        prompt: String,
        hints: ChatRequestHints,
    ) -> ProviderCallFuture {
        Box::pin(async move {
            super::openai_compat::call_openai_compat(provider, &prompt, &hints).await
        })
    }

    fn call_turn(
        &self,
        provider: Arc<LlmProviderRuntime>,
        request: ModelTurnRequest,
        hints: ChatRequestHints,
        event_sink: Option<ModelTurnEventSink>,
    ) -> ModelTurnProviderCallFuture {
        Box::pin(async move {
            super::openai_model_turn::call_openai_model_turn(provider, &request, &hints, event_sink)
                .await
        })
    }
}

impl LlmProvider for GoogleGeminiProvider {
    fn name(&self) -> &'static str {
        "google_gemini"
    }
    fn call(
        &self,
        provider: Arc<LlmProviderRuntime>,
        prompt: String,
        hints: ChatRequestHints,
    ) -> ProviderCallFuture {
        Box::pin(async move {
            super::google_gemini::call_google_gemini(provider, &prompt, &hints).await
        })
    }

    fn call_turn(
        &self,
        provider: Arc<LlmProviderRuntime>,
        request: ModelTurnRequest,
        hints: ChatRequestHints,
        event_sink: Option<ModelTurnEventSink>,
    ) -> ModelTurnProviderCallFuture {
        Box::pin(async move {
            super::gemini_model_turn::call_gemini_model_turn(provider, &request, &hints, event_sink)
                .await
        })
    }
}

impl LlmProvider for AnthropicClaudeProvider {
    fn name(&self) -> &'static str {
        "anthropic_claude"
    }
    fn call(
        &self,
        provider: Arc<LlmProviderRuntime>,
        prompt: String,
        hints: ChatRequestHints,
    ) -> ProviderCallFuture {
        Box::pin(async move {
            super::anthropic_claude::call_anthropic_claude(provider, &prompt, &hints).await
        })
    }

    fn call_turn(
        &self,
        provider: Arc<LlmProviderRuntime>,
        request: ModelTurnRequest,
        hints: ChatRequestHints,
        event_sink: Option<ModelTurnEventSink>,
    ) -> ModelTurnProviderCallFuture {
        Box::pin(async move {
            super::anthropic_model_turn::call_anthropic_model_turn(
                provider, &request, &hints, event_sink,
            )
            .await
        })
    }
}

/// 注册的 provider 列表。dispatcher 按顺序遍历找 `name()` 匹配项。
/// 加新协议时往这里追加一项。
pub(crate) static PROVIDER_IMPLS: &[&dyn LlmProvider] = &[
    &OpenAiCompatProvider,
    &GoogleGeminiProvider,
    &AnthropicClaudeProvider,
    &FixtureReplayProvider,
];

/// Provider 协议 dispatcher：通过 [`LlmProvider::name`] 匹配 trait object 实现。
async fn call_provider(
    provider: Arc<LlmProviderRuntime>,
    prompt: &str,
    hints: &ChatRequestHints,
) -> Result<LlmProviderResponse, ProviderError> {
    let provider_type = provider.config.provider_type.as_str();
    for impl_ref in PROVIDER_IMPLS {
        if impl_ref.name() == provider_type {
            let timeout_seconds = effective_provider_timeout_seconds(
                provider.config.timeout_seconds,
                hints.timeout_seconds,
            );
            return await_provider_call_with_timeout(
                provider_type,
                timeout_seconds,
                impl_ref.call(provider.clone(), prompt.to_string(), hints.clone()),
            )
            .await;
        }
    }
    Err(ProviderError::non_retryable(
        format!("unsupported provider type: {provider_type}"),
        Value::Null,
    ))
}

async fn call_model_turn(
    provider: Arc<LlmProviderRuntime>,
    request: &ModelTurnRequest,
    hints: &ChatRequestHints,
    event_sink: Option<ModelTurnEventSink>,
) -> Result<ModelTurnProviderResponse, ProviderError> {
    let provider_type = provider.config.provider_type.as_str();
    for impl_ref in PROVIDER_IMPLS {
        if impl_ref.name() == provider_type {
            let timeout_seconds = effective_provider_timeout_seconds(
                provider.config.timeout_seconds,
                hints.timeout_seconds,
            );
            return await_model_turn_call_with_timeout(
                provider_type,
                timeout_seconds,
                impl_ref.call_turn(provider.clone(), request.clone(), hints.clone(), event_sink),
            )
            .await;
        }
    }
    Err(ProviderError::non_retryable(
        format!("unsupported provider type: {provider_type}"),
        Value::Null,
    ))
}

fn effective_provider_timeout_seconds(
    configured_timeout_seconds: u64,
    request_timeout_seconds: Option<u64>,
) -> u64 {
    request_timeout_seconds
        .map(|requested| configured_timeout_seconds.max(1).min(requested.max(1)))
        .unwrap_or_else(|| configured_timeout_seconds.max(1))
}

async fn await_provider_call_with_timeout(
    provider_type: &str,
    timeout_seconds: u64,
    call: ProviderCallFuture,
) -> Result<LlmProviderResponse, ProviderError> {
    match tokio::time::timeout(Duration::from_secs(timeout_seconds.max(1)), call).await {
        Ok(result) => result,
        Err(_) => Err(ProviderError::timeout(
            format!(
                "provider_call_timeout provider_type={provider_type} timeout_seconds={}",
                timeout_seconds.max(1)
            ),
            Value::Null,
        )),
    }
}

async fn await_model_turn_call_with_timeout(
    provider_type: &str,
    timeout_seconds: u64,
    call: ModelTurnProviderCallFuture,
) -> Result<ModelTurnProviderResponse, ProviderError> {
    match tokio::time::timeout(Duration::from_secs(timeout_seconds.max(1)), call).await {
        Ok(result) => result,
        Err(_) => Err(ProviderError::timeout(
            format!(
                "provider_model_turn_timeout provider_type={provider_type} timeout_seconds={}",
                timeout_seconds.max(1)
            ),
            Value::Null,
        )),
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "client_transport_tests.rs"]
mod transport_tests;
