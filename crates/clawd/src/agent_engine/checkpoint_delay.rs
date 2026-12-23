//! Queue eligibility after an authorized checkpoint. This never grants a new
//! budget, skips admission, or retries a pending external action.
use crate::task_budget_contract::{BudgetDecision, TaskBudgetSlice};
use claw_core::adaptive_limits::{LimitRecovery, LimitUnit};

pub(super) fn retry_seconds(
    reason: &str,
    resource_attempts: u32,
    slice: Option<&TaskBudgetSlice>,
) -> i64 {
    const DEFAULT: i64 = 60;
    if reason == "resource_admission_wait" {
        return super::resource_wait_retry_after_seconds(resource_attempts);
    }
    let Some(slice) = slice else { return DEFAULT };
    if reason != "task_budget_slice_exhausted"
        || slice.last_decision != BudgetDecision::CheckpointRequeue
        || slice.progress.stagnation_count != 0
        || !slice.progress.observed_progress()
        || slice.last_limit_hit.as_ref().is_some_and(|hit| {
            hit.terminal
                || hit.unit != LimitUnit::Calls
                || hit.recovery != LimitRecovery::CheckpointRequeue
        })
    {
        return DEFAULT;
    }
    // Yield the worker even when the queue is empty. Repeated continuations
    // back off, so stale evidence cannot cause a tight reclaim loop.
    (1_i64 << slice.continuation_index.min(6)).min(DEFAULT)
}

#[cfg(test)]
#[path = "checkpoint_delay_tests.rs"]
mod tests;
