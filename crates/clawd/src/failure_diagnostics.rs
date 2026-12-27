//! Preserve only typed, approved diagnostics across dispatch and terminal projection.
use serde_json::{json, Value};
pub(crate) fn filtered(record: &Value, phase: &str) -> Value {
    let mut detail = json!({"schema_version":1,"phase":phase});
    if let Some(code) = record.get("error_code").and_then(Value::as_str) {
        let category = match code {
            "administrator_token_budget_exhausted"
            | "model_output_policy_limit"
            | "task_budget_ledger_unavailable" => Some("budget"),
            "provider_window_exhausted"
            | "provider_retryable_response"
            | "provider_quota_exhausted"
            | "provider_rate_limited" => Some("provider"),
            "worker_lease_lost" | "tool_timeout_without_async_resume" | "confirmation_timeout" => {
                Some("execution")
            }
            "verifier_unrecoverable" | "schema_validation_failed" => Some("verification"),
            _ => None,
        };
        if let Some(category) = category {
            detail["category"] = json!(category);
            detail["source_error_code"] = json!(code);
            if let Some(retryable) = record.get("retryable").and_then(Value::as_bool) {
                detail["source_retryable"] = json!(retryable);
            }
            for field in ["remaining_tokens", "required_token_bound"] {
                if category == "budget" {
                    if let Some(count) = record.get(field).and_then(Value::as_u64) {
                        detail[field] = json!(count);
                    }
                }
            }
        }
    }
    detail
}
pub(crate) fn project(projection: &Value, result: &Value) -> Option<Value> {
    let record = projection.get("failure_detail");
    if let Some(d) = record {
        if let Some(phase @ ("answer" | "execution")) = d.get("phase").and_then(Value::as_str) {
            let safe = filtered(
                &json!({"error_code":d.get("source_error_code"),
                "retryable":d.get("source_retryable").and_then(Value::as_bool),
                "required_token_bound":d.get("required_token_bound").and_then(Value::as_u64),
                "remaining_tokens":d.get("remaining_tokens").and_then(Value::as_u64)}),
                phase,
            );
            if safe.get("category").is_some() {
                return Some(safe);
            }
        }
    }
    if result
        .pointer("/task_journal/summary/answer_verifier_summary/pass")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Some(
            json!({"schema_version":1,"phase":"answer","category":"verification","source_error_code":"answer_verifier_rejected"}),
        );
    }
    None
}

#[cfg(test)]
#[path = "failure_diagnostics_tests.rs"]
mod tests;
