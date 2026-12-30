use super::*;
use crate::answer_verifier::AnswerVerificationOutcome;
use crate::task_journal::TaskJournalStepTrace;

fn sample() -> TaskJournal {
    let mut journal = TaskJournal::default();
    journal.record_final_status(TaskJournalFinalStatus::Success);
    journal.record_final_answer("private answer");
    journal.record_answer_verification(AnswerVerificationOutcome::Passed(None), "private answer");
    journal.record_memory_trace(json!({"settings_snapshot":{"policy_digest":"fixture","use_memory":true,"generate_memory":true}}));
    for (id, key, status) in [
        ("1", "sample", StepExecutionStatus::Error),
        ("2", "inspect", StepExecutionStatus::Ok),
        ("3", "sample", StepExecutionStatus::Ok),
    ] {
        journal.step_results.push(TaskJournalStepTrace::new(
            id,
            key,
            status,
            Some("private result".into()),
            None,
        ));
    }
    journal
}

#[test]
fn evaluation_is_bound_to_the_verified_answer_and_eligible_history() {
    let mut journal = sample();
    let key = skill_scope("sample").unwrap();
    let result = journal.attach_to_result(json!({}));
    let summary = &result["task_journal"]["summary"]["agent_evaluation"];
    assert_eq!(summary["assessment"], "verified");
    assert_eq!(summary["steps_failed"], 1);
    assert_eq!(summary["steps_ok"], 2);
    assert_eq!(summary["recovery_sequences"][&key], "intervening_steps");
    assert!(!summary.to_string().contains("private"));
    assert!(summary["usage"].is_null());
    assert!(summary["estimated_cost_usd_nanos"].is_null());
    journal.memory_trace = None;
    assert_eq!(summarize(&journal)["recovery_sequences"], json!({}));
    journal.record_final_answer("changed");
    assert_eq!(summarize(&journal)["assessment"], "unverified");
    let mut journal = sample();
    journal.record_answer_verification(
        AnswerVerificationOutcome::Unavailable {
            error_code: "temporary",
            retryable: true,
        },
        "private answer",
    );
    assert_eq!(summarize(&journal)["recovery_sequences"], json!({}));
    journal.record_final_status(TaskJournalFinalStatus::Failure);
    assert_eq!(summarize(&journal)["assessment"], "failed");
}

#[test]
fn stream_latencies_survive_checkpoint_without_synthesizing_missing_samples() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let id = "timing";
    let index = state.note_task_llm_call_with_label_and_prompt_size(id, "plan", 800);
    state.note_stream_latency(id, index, 51, false);
    state.note_stream_latency(id, index, 86, false);
    let mut journal = TaskJournal::default();
    journal.record_llm_by_prompt(state.task_llm_by_prompt(id));
    assert_eq!(summarize(&journal)["first_native_delta"]["elapsed_ms"], 51);
    assert!(summarize(&journal)["first_public_delta"].is_null());
    state.note_stream_latency(id, index, 118, true);
    let checkpoint = state.task_llm_metrics_checkpoint_json(id);
    let restored = crate::AppState::test_default_with_fixture_provider();
    restored.restore_task_llm_metrics_from_checkpoint(id, &checkpoint);
    journal.record_llm_by_prompt(restored.task_llm_by_prompt(id));
    assert_eq!(summarize(&journal)["first_public_delta"]["elapsed_ms"], 118);
    assert_eq!(
        summarize(&journal)["first_native_delta"]["call_index"],
        index
    );
}
