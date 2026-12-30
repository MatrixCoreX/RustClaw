//! A read-only assessment of recorded facts. It never changes completion,
//! authorization, billing or the verifier's result.
use super::{TaskJournal, TaskJournalFinalStatus};
use crate::answer_verifier::AnswerVerificationStatus;
use crate::executor::StepExecutionStatus;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(crate) fn skill_scope(skill: &str) -> Option<String> {
    let key = skill.trim();
    if key.is_empty()
        || key.len() > 160
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return None;
    }
    Some(format!("{:x}", Sha256::digest(key.as_bytes())))
}

fn verified(journal: &TaskJournal) -> bool {
    matches!(journal.final_status, Some(TaskJournalFinalStatus::Success))
        && journal.task_metrics.delivery_consistent != Some(false)
        && journal
            .final_answer
            .as_deref()
            .filter(|a| !a.trim().is_empty())
            .is_some_and(|answer| {
                journal.answer_verification.as_ref().is_some_and(|v| {
                    v.status == AnswerVerificationStatus::Passed && v.matches(answer)
                })
            })
}

// One record per skill. A later success is evidence of a sequence, never
// proof that a repeat is safe or that the intervening step caused success.
fn recovery_sequences(journal: &TaskJournal) -> BTreeMap<String, &'static str> {
    let mut failed = BTreeMap::new();
    let mut sequences = BTreeMap::new();
    for (index, step) in journal.step_results.iter().enumerate() {
        let key = step.skill.trim();
        match step.status {
            StepExecutionStatus::Error => {
                failed.insert(key, index);
                sequences.remove(key);
            }
            StepExecutionStatus::Ok => {
                if let Some(previous) = failed.remove(key) {
                    let pattern = if previous + 1 == index {
                        "later_success"
                    } else {
                        "intervening_steps"
                    };
                    sequences.insert(key, pattern);
                }
            }
        }
    }
    sequences
        .into_iter()
        .filter_map(|(key, pattern)| Some((skill_scope(key)?, pattern)))
        .collect()
}

pub(super) fn summarize(journal: &TaskJournal) -> Value {
    let metrics = &journal.task_metrics;
    let counts = metrics.by_prompt.as_ref();
    let first = |public: bool| {
        counts?
            .values()
            .filter_map(|b| {
                if public {
                    b.first_public_delta
                } else {
                    b.first_native_delta
                }
            })
            .min_by_key(|(index, _)| *index)
            .map(|(index, ms)| json!({"call_index":index,"elapsed_ms":ms}))
    };
    let sum = |select: fn(&crate::LlmPromptBucket) -> u64| {
        counts.map(|m| m.values().map(select).fold(0u64, u64::saturating_add))
    };
    let cost = metrics.llm_cost_summary.as_ref();
    let usage = cost.filter(|c| c.usage_record_count > 0).map(|c| {
        json!({
            "reported_input_tokens":c.input_tokens,"reported_output_tokens":c.output_tokens,
            "records_with_usage":c.usage_record_count,"provider_records":c.provider_record_count,
            "calls_observed":c.covered_logical_call_count,
        })
    });
    let failed = journal
        .step_results
        .iter()
        .filter(|s| s.status == StepExecutionStatus::Error)
        .count();
    let passed = verified(journal);
    let snapshot = journal
        .memory_trace
        .as_ref()
        .and_then(|v| v.get("settings_snapshot"));
    let sequences = if passed
        && failed > 0
        && snapshot.is_some_and(|s| {
            s["use_memory"] == true
                && s["generate_memory"] == true
                && s["policy_digest"].as_str().is_some_and(|v| !v.is_empty())
        }) {
        recovery_sequences(journal)
    } else {
        BTreeMap::new()
    };
    let assessment = match journal.final_status {
        Some(TaskJournalFinalStatus::Success) if passed => "verified",
        Some(TaskJournalFinalStatus::Success) if metrics.delivery_consistent == Some(false) => {
            "delivery_mismatch"
        }
        Some(TaskJournalFinalStatus::Success) => "unverified",
        Some(TaskJournalFinalStatus::Clarify) => "needs_input",
        Some(TaskJournalFinalStatus::Failure | TaskJournalFinalStatus::ResumeFailure) => "failed",
        None => "pending",
    };
    json!({
        "schema_version":1,"assessment":assessment,
        "answer_verification":journal.answer_verification.as_ref().map(|v|v.status),
        "steps_ok":journal.step_results.len()-failed,"steps_failed":failed,
        "rounds":journal.rounds.len(),"recovery_sequences":sequences,
        "model_calls":metrics.llm_calls_per_task,"model_elapsed_ms":metrics.llm_elapsed_ms_per_task,
        "provider_retries":sum(|b|b.provider_retry_count),"provider_fallbacks":sum(|b|b.provider_fallback_count),
        "first_native_delta":first(false),"first_public_delta":first(true),
        "usage":usage,"cost_status":cost.map(|c|&c.status),
        "estimated_cost_usd_nanos":cost.filter(|c|c.status=="known").map(|c|c.estimated_cost_usd_nanos),
    })
}

#[cfg(test)]
#[path = "evaluation_tests.rs"]
mod tests;
