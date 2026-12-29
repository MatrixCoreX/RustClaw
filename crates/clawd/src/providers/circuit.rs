//! Per-provider circuit breaker (Phase 2.1)
//!
//! 目标：在 fallback 循环里避免对一个已知"持续失败"的 provider 反复施压。
//!
//! 状态机：
//! ```text
//!     Closed (正常)
//!       │  连续失败 >= FAILURE_THRESHOLD
//!       ▼
//!     Open (拒绝调用，等待 cooldown)
//!       │  cooldown 到期
//!       ▼
//!     HalfOpen (放行 1 次试探)
//!       │ 成功 → Closed
//!       │ 失败 → Open + cooldown × 2（封顶 MAX_COOLDOWN_MS）
//! ```
//!
//! - 只对**真正访问 provider 的失败**计数（即 [`call_provider_with_retry`] 内部
//!   重试耗尽后仍 Err 的情况）。retry 内部的瞬时失败不算独立失败。
//! - 没用 `tokio::sync::RwLock`：状态切换很轻（4 字段），用 `parking_lot::Mutex`
//!   级别的 `std::sync::Mutex` 即可，且能在非 async 上下文里同步检查。
//! - 默认对所有 provider 适用，**不可关闭**。如未来需要按 provider 关闭，加
//!   `breaker_disabled: bool` 字段即可。

use std::sync::Mutex;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// 连续 N 次失败触发 Open。
const FAILURE_THRESHOLD: u32 = 3;

/// 首次进入 Open 的 cooldown（毫秒）。
const INITIAL_COOLDOWN_MS: u64 = 60_000;

/// cooldown 上限（毫秒）。指数退避封顶，避免坏 provider 永远被屏蔽。
const MAX_COOLDOWN_MS: u64 = 300_000;
const TRIAL_RECHECK_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Closed,
    Open,
    HalfOpen,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
            Self::HalfOpen => "half_open",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct CircuitBreakerSnapshot {
    pub(crate) state: String,
    pub(crate) consecutive_failures: u32,
    pub(crate) current_cooldown_ms: u64,
    pub(crate) remaining_cooldown_ms: u64,
}

#[derive(Debug)]
struct Inner {
    generation: u64,
    state: State,
    consecutive_failures: u32,
    /// 当前应该等待的 cooldown 长度（指数退避后的值）。
    current_cooldown_ms: u64,
    /// Open 状态进入时刻；HalfOpen / Closed 时为 None。
    opened_at: Option<Instant>,
    /// Effective delay for this open period only. Never use a server hint
    /// to seed the exponential backoff for a later transport failure.
    requested_delay_ms: Option<u64>,
}

impl Inner {
    fn cooldown_ms(&self) -> u64 {
        self.requested_delay_ms.unwrap_or(self.current_cooldown_ms)
    }

    fn remaining_ms(&self, now: Instant) -> u64 {
        let Some(opened) = self.opened_at else {
            return 0;
        };
        let elapsed = now.saturating_duration_since(opened).as_millis();
        self.cooldown_ms()
            .saturating_sub(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

#[derive(Debug)]
pub(crate) struct CircuitBreaker {
    inner: Mutex<Inner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttemptDecision {
    /// 允许调用 provider。
    Allow,
    /// 允许调用 provider，但当前是试探调用（HalfOpen）。
    /// 可用于在日志里标记。
    AllowTrial,
    /// 当前 provider 处于 Open 状态且 cooldown 未到期，跳过。
    /// `remaining_ms` 是剩余冷却时间，便于 caller 打日志。
    SkipCooldown {
        remaining_ms: u64,
    },
    SkipTrialInFlight {
        retry_after_ms: u64,
    },
}

#[derive(Debug)]
pub(crate) struct CircuitAttempt<'a> {
    breaker: &'a CircuitBreaker,
    generation: Option<u64>,
    pub(crate) decision: AttemptDecision,
}

impl CircuitAttempt<'_> {
    pub(crate) fn note_success(mut self) {
        if let Some(generation) = self.generation.take() {
            self.breaker.finish_attempt(generation, true, None);
        }
    }

    pub(crate) fn note_error(mut self, error: &super::client::ProviderError) {
        use super::client::ProviderErrorKind;
        // Only provider-scoped throttling and temporary service failures
        // may defer future attempts. Quota and invalid input stay task-local.
        let wait_ms = match error.kind {
            ProviderErrorKind::RateLimited | ProviderErrorKind::ProviderRetryableResponse => error
                .retry_after_seconds
                .filter(|&s| s > 0)
                .map(|s| s.saturating_mul(1000)),
            _ => None,
        };
        if let (Some(wait_ms), Some(generation)) = (wait_ms, self.generation) {
            self.generation = None;
            self.breaker
                .finish_attempt(generation, !error.should_trip_breaker(), Some(wait_ms));
        } else if error.should_trip_breaker() {
            self.note_failure();
        } else if error.should_reset_breaker() {
            self.note_success();
        }
    }

    pub(crate) fn note_failure(mut self) {
        if let Some(generation) = self.generation.take() {
            self.breaker.finish_attempt(generation, false, None);
        }
    }
}

impl Drop for CircuitAttempt<'_> {
    fn drop(&mut self) {
        if self.decision != AttemptDecision::AllowTrial {
            return;
        }
        let Some(generation) = self.generation.take() else {
            return;
        };
        let Ok(mut inner) = self.breaker.inner.lock() else {
            return;
        };
        if inner.generation == generation && inner.state == State::HalfOpen {
            // Cancellation is not a provider failure, but must release its only trial.
            inner.state = State::Open;
            inner.generation = inner.generation.wrapping_add(1);
            inner.opened_at = Some(Instant::now());
        }
    }
}

impl CircuitBreaker {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                generation: 0,
                state: State::Closed,
                consecutive_failures: 0,
                current_cooldown_ms: INITIAL_COOLDOWN_MS,
                opened_at: None,
                requested_delay_ms: None,
            }),
        }
    }

    /// 在打 provider 之前调用：决定是否放行。
    /// 这一步可能有副作用：Open 且 cooldown 到期时会切到 HalfOpen。
    pub(crate) fn before_attempt(&self) -> CircuitAttempt<'_> {
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("circuit breaker mutex poisoned");
        let decision = match inner.state {
            State::Closed => AttemptDecision::Allow,
            State::HalfOpen => AttemptDecision::SkipTrialInFlight {
                retry_after_ms: TRIAL_RECHECK_MS,
            },
            State::Open => {
                let remaining_ms = inner.remaining_ms(now);
                if remaining_ms == 0 {
                    inner.requested_delay_ms = None;
                    inner.state = State::HalfOpen;
                    inner.generation = inner.generation.wrapping_add(1);
                    inner.opened_at = None;
                    AttemptDecision::AllowTrial
                } else {
                    AttemptDecision::SkipCooldown { remaining_ms }
                }
            }
        };
        CircuitAttempt {
            breaker: self,
            generation: matches!(
                decision,
                AttemptDecision::Allow | AttemptDecision::AllowTrial
            )
            .then_some(inner.generation),
            decision,
        }
    }

    /// Apply only the current generation's completed attempt, never a late predecessor.
    fn finish_attempt(&self, generation: u64, healthy: bool, wait_ms: Option<u64>) {
        let mut inner = self.inner.lock().expect("circuit breaker mutex poisoned");
        let now = Instant::now();
        if inner.generation != generation {
            // Concurrent replies from the generation that just opened this
            // circuit can extend its wait, never shorten or reopen a trial.
            if let Some(delay) = wait_ms {
                if inner.state == State::Open
                    && inner.generation == generation.wrapping_add(1)
                    && delay > inner.remaining_ms(now)
                {
                    inner.requested_delay_ms = Some(delay);
                    inner.opened_at = Some(now);
                }
            }
            return;
        }
        let was_trial = inner.state == State::HalfOpen;
        if healthy {
            inner.consecutive_failures = 0;
            inner.current_cooldown_ms = INITIAL_COOLDOWN_MS;
        } else {
            inner.consecutive_failures = inner.consecutive_failures.saturating_add(1);
        }
        let trip = !healthy && (was_trial || inner.consecutive_failures >= FAILURE_THRESHOLD);
        if !trip && wait_ms.is_none() {
            if was_trial {
                inner.generation = inner.generation.wrapping_add(1);
            }
            inner.state = State::Closed;
            inner.opened_at = None;
            return;
        }
        if trip && was_trial {
            inner.current_cooldown_ms = inner
                .current_cooldown_ms
                .saturating_mul(2)
                .min(MAX_COOLDOWN_MS);
        }
        let floor = if trip { inner.current_cooldown_ms } else { 0 };
        inner.requested_delay_ms = wait_ms.map(|delay| delay.max(floor));
        inner.state = State::Open;
        inner.generation = inner.generation.wrapping_add(1);
        inner.opened_at = Some(now);
    }

    /// Machine-only runtime snapshot for task telemetry and tests.
    pub(crate) fn snapshot(&self) -> CircuitBreakerSnapshot {
        let now = Instant::now();
        let inner = self.inner.lock().unwrap();
        CircuitBreakerSnapshot {
            state: inner.state.as_str().to_string(),
            consecutive_failures: inner.consecutive_failures,
            current_cooldown_ms: inner.cooldown_ms(),
            remaining_cooldown_ms: inner.remaining_ms(now),
        }
    }
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "circuit_tests.rs"]
mod tests;
