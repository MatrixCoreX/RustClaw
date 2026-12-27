//! Soft limits extend the next resource check, never an execution lease.
//! They never convert a pending effect into a fresh action.
use serde_json::{json, Value};
const MIB: u64 = 1024 * 1024;

pub(crate) fn plan(
    state: &crate::AppState,
    task: &str,
    attempts: u32,
    base: i64,
    diagnostic: Option<&Value>,
) -> (i64, Value) {
    // Covering index only: do not materialize old JSON or compressed blobs.
    let bytes = if attempts >= 4 {
        state.core.db.get().ok().and_then(|db|db.query_row(
        "SELECT coalesce(sum(payload_bytes),0) FROM (SELECT payload_bytes FROM task_event_artifacts INDEXED BY idx_event_task_logical_bytes WHERE task_id=?1 ORDER BY payload_bytes DESC LIMIT 1024)",
          [task], |r|r.get::<_,u64>(0)).ok())
    } else {
        None
    };
    budget(attempts, base, bytes, diagnostic)
}

fn budget(attempts: u32, base: i64, bytes: Option<u64>, diag: Option<&Value>) -> (i64, Value) {
    let member = |key: &str| diag?.get("memory")?.get(key)?.as_u64();
    let short = member("required_bytes")
        .zip(member("available_bytes"))
        .is_some_and(|(need, free)| {
            need.saturating_add(member("safety_reserve_bytes").unwrap_or(0)) > free
        });
    let large = bytes.is_some_and(|n| n >= 64 * MIB);
    let repeated = attempts >= 20;
    // Back off only for repeated admissions under current pressure. A longer delay
    // requested by the caller still wins. Do not change the checkpoint,
    // execution lease, authorization, or user cancellation path.
    let extended = repeated && (large || short) && attempts >= 40;
    let delay = if extended {
        let periods = i64::from(attempts / 20).min(3);
        base.max(300 * periods)
    } else if attempts < 4 {
        base
    } else if repeated && (short || large) {
        base.max(300)
    } else if repeated || large {
        base.max(120)
    } else if short {
        base.max(60)
    } else {
        base
    };
    (
        delay,
        json!({"schema_version":1,"attempts":attempts,"logical_bytes_lower_bound":bytes,
        "large_history":large,"memory_shortfall":short,"sustained_wait":repeated,
        "extended_backoff":extended, "base_seconds":base,"next_retry_seconds":delay}),
    )
}

#[cfg(test)]
#[path = "resource_wait_budget_tests.rs"]
mod tests;
