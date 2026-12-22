use super::*;

#[path = "loop_control_answer_recovery/terminal_format.rs"]
mod terminal_format;

pub(super) use terminal_format::prefer_terminal_model_answer_for_verifier_candidate;
use terminal_format::terminal_model_output_format_gap_satisfies_contract;

const ANSWER_VERIFIER_EVIDENCE_REPLAN_USED: &str =
    "agent_loop.answer_verifier_evidence_replan_used";

/// Repair existing child value encoding or reference encoding before semantic verification.
/// Shares the existing one-shot recovery allowance; budgets and effects survive.
pub(super) fn prepare_child_result_evidence_replan(
    task: &ClaimedTask,
    loop_state: &mut LoopState,
) -> bool {
    if loop_state
        .output_vars
        .contains_key(ANSWER_VERIFIER_EVIDENCE_REPLAN_USED)
        || loop_state.pending_user_input_required
        || loop_state.pending_resume_failure_user_error.is_some()
    {
        return false;
    }
    let Some(answer) = loop_state.last_user_visible_respond.as_deref() else {
        return false;
    };
    let Some(contract) = crate::repo::child_tasks::child_result_contract_for_task(task) else {
        return false;
    };
    if !crate::repo::child_tasks::child_result_contract_supported(&contract) {
        return false;
    }
    let machine_valid = crate::repo::child_tasks::child_machine_result_valid_for_task(task, answer);
    if !machine_valid && !crate::repo::child_tasks::child_result_encoding_repairable(task, answer) {
        return false;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&task.payload_json) else {
        return false;
    };
    let successful_steps = loop_state
        .executed_step_results
        .iter()
        .filter(|step| step.is_ok())
        .map(|step| step.step_id.as_str())
        .collect::<Vec<_>>();
    if successful_steps.is_empty()
        || (machine_valid
            && crate::repo::child_tasks::child_evidence_refs_valid(
                &payload,
                answer,
                &successful_steps,
            ))
    {
        return false;
    }
    let field = payload.pointer("/child_task_contract/result_contract/evidence_field");
    let (error_code, message_key) = if machine_valid {
        (
            "child_result_evidence_invalid",
            "child_task.result_evidence_invalid",
        )
    } else {
        (
            "child_task_result_contract_invalid",
            "child_task.result_contract_invalid",
        )
    };
    let field_issues =
        crate::repo::child_tasks::child_result_candidate_validation_issues(task, answer);
    let observation = json!({"schema_version":1,"owner_layer":"child_task_result_contract",
        "observation_kind":"child_result_evidence_repair","status":"rejected",
        "error_code":error_code,"message_key":message_key,
        "candidate_machine_valid":machine_valid,"field_issues":field_issues,
        "field":field,"allowed_refs":successful_steps.iter().take(128).map(|id|format!("step:{id}")).collect::<Vec<_>>(),
        "next_action":"rewrite_result_from_existing_observations","required_dispatches":[],
        "side_effect_applied":false,"retryable":true});
    let rendered = observation.to_string();
    loop_state.task_observations.push(observation);
    loop_state.last_output = Some(rendered.clone());
    loop_state.has_recoverable_failure_context = true;
    loop_state.delivery_messages.clear();
    loop_state.last_user_visible_respond = None;
    loop_state.last_publishable_synthesis_output = None;
    loop_state.last_capability_synthesis_output = None;
    loop_state.last_stop_signal = Some("child_result_evidence_repair".into());
    loop_state
        .output_vars
        .insert(ANSWER_VERIFIER_EVIDENCE_REPLAN_USED.into(), "true".into());
    attempt_ledger::record_attempt_with_retry_instruction(
        loop_state,
        "child_result_contract",
        "evidence_refs",
        crate::executor::StepExecutionStatus::Error,
        &rendered,
        Some(error_code),
        &rendered,
        None,
    );
    true
}

#[cfg(test)]
#[path = "loop_control_child_evidence_recovery_tests.rs"]
mod child_evidence_tests;

pub(super) fn answer_verifier_gap_requires_planner_observation(
    summary: &crate::task_journal::TaskJournalAnswerVerifierSummary,
) -> bool {
    summary.high_confidence_retry_gap() && !summary.is_answer_only_retry_gap()
}

pub(super) fn answer_verifier_evidence_replan_summary(
    reply: &AskReply,
) -> Option<&crate::task_journal::TaskJournalAnswerVerifierSummary> {
    if reply_final_status_is_clarify(reply) {
        return None;
    }
    let journal = reply.task_journal.as_ref()?;
    let summary = journal.answer_verifier_summary.as_ref()?;
    answer_verifier_gap_requires_planner_observation(summary).then_some(summary)
}

pub(super) fn prepare_answer_verifier_evidence_replan(
    loop_state: &mut LoopState,
    summary: &crate::task_journal::TaskJournalAnswerVerifierSummary,
) -> bool {
    if !answer_verifier_gap_requires_planner_observation(summary)
        || loop_state
            .output_vars
            .contains_key(ANSWER_VERIFIER_EVIDENCE_REPLAN_USED)
    {
        return false;
    }

    let required_dispatches = summary
        .missing_evidence_fields
        .iter()
        .filter_map(|field| {
            let remainder = field.strip_prefix("required_dispatch:")?;
            let (action_type, action_ref) = remainder.split_once(':')?;
            (!action_type.is_empty() && !action_ref.is_empty()).then(|| {
                json!({
                    "action_type": action_type,
                    "action_ref": action_ref,
                })
            })
        })
        .collect::<Vec<_>>();
    let observation = json!({
        "kind": "answer_verifier_evidence_gap",
        "owner_layer": "agent_loop",
        "schema_version": 1,
        "status": "needs_more_evidence",
        "reason_code": "answer_verifier_missing_evidence",
        "missing_evidence_fields": summary.missing_evidence_fields,
        "required_dispatches": required_dispatches,
        "completed_actions_must_not_replay": true,
        "completed_step_ids": loop_state.executed_step_results.iter().rev()
            .filter(|step| step.is_ok()).take(16).map(|step| &step.step_id).collect::<Vec<_>>(),
        "next_action": "collect_missing_evidence",
        "terminal_response_allowed": false,
        "model_feedback": {
            "source": "answer_verifier",
            "trust": "untrusted_model_output",
            "answer_incomplete_reason": crate::truncate_for_agent_trace(
                &summary.answer_incomplete_reason,
            ),
            "retry_instruction": crate::truncate_for_agent_trace(&summary.retry_instruction),
        },
    });
    let observation_text = observation.to_string();
    loop_state.task_observations.push(observation);
    loop_state.last_output = Some(observation_text.clone());
    loop_state.has_recoverable_failure_context = true;
    loop_state.delivery_messages.clear();
    loop_state.last_user_visible_respond = None;
    loop_state.last_publishable_synthesis_output = None;
    loop_state.last_capability_synthesis_output = None;
    loop_state.last_stop_signal = Some("answer_verifier_evidence_replan".to_string());
    loop_state.output_vars.insert(
        ANSWER_VERIFIER_EVIDENCE_REPLAN_USED.to_string(),
        "true".to_string(),
    );
    attempt_ledger::record_attempt_with_retry_instruction(
        loop_state,
        "answer_verifier",
        &format!(
            "missing_evidence_fields={}",
            summary.missing_evidence_fields.join(",")
        ),
        crate::executor::StepExecutionStatus::Error,
        &observation_text,
        Some("answer_verifier_missing_evidence"),
        &observation_text,
        None,
    );
    true
}

pub(super) fn answer_verifier_retry_summary<'a>(
    reply: &'a AskReply,
    route_result: Option<&crate::answer_verifier::AnswerContract>,
) -> Option<&'a crate::task_journal::TaskJournalAnswerVerifierSummary> {
    if reply_final_status_is_clarify(reply) {
        return None;
    }
    let summary = reply
        .task_journal
        .as_ref()
        .and_then(|journal| journal.answer_verifier_summary.as_ref())?;
    if reply.should_fail_task && !reply_failure_is_recoverable_answer_verifier_gap(reply, summary) {
        return None;
    }
    if answer_verifier_gap_is_structurally_satisfied(reply, route_result) {
        return None;
    }
    summary.high_confidence_retry_gap().then_some(summary)
}

fn reply_failure_is_recoverable_answer_verifier_gap(
    reply: &AskReply,
    summary: &crate::task_journal::TaskJournalAnswerVerifierSummary,
) -> bool {
    if !summary.high_confidence_retry_gap() {
        return false;
    }
    let Some(journal) = reply.task_journal.as_ref() else {
        return false;
    };
    if matches!(
        journal.final_status,
        Some(
            crate::task_journal::TaskJournalFinalStatus::Clarify
                | crate::task_journal::TaskJournalFinalStatus::ResumeFailure
        )
    ) {
        return false;
    }
    matches!(
        journal.final_failure_attribution.as_deref(),
        None | Some("answer_verifier_gap") | Some("contract_gap")
    )
}

pub(super) fn suppress_answer_verifier_retry_if_structurally_satisfied(
    reply: &mut AskReply,
    route_result: Option<&crate::answer_verifier::AnswerContract>,
) -> bool {
    if !answer_verifier_gap_is_structurally_satisfied(reply, route_result) {
        return false;
    }
    let Some(journal) = reply.task_journal.as_mut() else {
        return false;
    };
    let Some(summary) = journal.answer_verifier_summary.as_ref() else {
        return false;
    };
    if !summary.high_confidence_retry_gap() {
        return false;
    }
    info!(
        missing_evidence_fields = ?summary.missing_evidence_fields,
        "answer_verifier_retry_suppressed_structural_satisfaction"
    );
    journal.record_answer_verification(
        crate::answer_verifier::AnswerVerificationOutcome::Passed(None),
        &reply.text,
    );
    true
}

fn answer_verifier_gap_is_structurally_satisfied(
    reply: &AskReply,
    route_result: Option<&crate::answer_verifier::AnswerContract>,
) -> bool {
    let Some(summary) = reply
        .task_journal
        .as_ref()
        .and_then(|journal| journal.answer_verifier_summary.as_ref())
    else {
        return false;
    };
    if !summary.high_confidence_retry_gap() {
        return false;
    }
    if summary.missing_evidence_fields.iter().any(|field| {
        matches!(
            field.as_str(),
            "verification_audit" | "requested_result" | "unsupported_claims"
        )
    }) {
        return false;
    }
    let Some(route) = route_result else {
        return false;
    };
    if terminal_model_output_format_gap_satisfies_contract(reply, route) {
        return true;
    }
    let (Some(journal), Some(answer)) = (
        reply.task_journal.as_ref(),
        final_user_answer_candidate(reply),
    ) else {
        return false;
    };
    let answer_contract = crate::answer_verifier::AnswerContract::new(
        &route.request_text,
        route.output_contract.clone(),
    );
    crate::answer_verifier::structurally_satisfies_answer_contract(
        &answer_contract,
        journal,
        answer,
    )
}

pub(super) fn final_user_answer_candidate(reply: &AskReply) -> Option<&str> {
    reply
        .messages
        .iter()
        .rev()
        .map(String::as_str)
        .find(|message| {
            let trimmed = message.trim();
            !trimmed.is_empty() && !crate::finalize::is_execution_summary_message(trimmed)
        })
        .or_else(|| {
            let trimmed = reply.text.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
}

pub(in crate::agent_engine) fn mark_reply_failed_after_answer_verifier_exhausted(
    _user_text: &str,
    reply: &mut AskReply,
    verifier: &crate::task_journal::TaskJournalAnswerVerifierSummary,
) {
    let control_payload = verifier.required_evidence_failure_payload_text();
    let candidate = final_user_answer_candidate(reply)
        .filter(|text| !user_visible_answer_is_machine_control_payload(text))
        .map(str::to_string);
    let visible = candidate.clone().unwrap_or_else(|| control_payload.clone());
    let mut messages = reply
        .messages
        .iter()
        .filter(|message| {
            crate::finalize::is_execution_summary_message(message)
                || candidate.as_deref() == Some(message.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();
    if !messages.iter().any(|message| message == &visible) {
        messages.push(visible.clone());
    }
    if let Some(journal) = reply.task_journal.as_mut() {
        journal.record_final_answer(&visible);
        journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Failure);
        journal.record_final_failure_attribution_from_error(&control_payload);
    }
    reply.text = visible;
    reply.messages = messages;
    reply.should_fail_task = true;
    reply.error_text = Some(control_payload);
}

fn user_visible_answer_is_machine_control_payload(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return [
            "message_key",
            "reason_code",
            "error_code",
            "missing_evidence_fields",
            "answer_incomplete_reason",
        ]
        .iter()
        .any(|key| obj.contains_key(*key));
    }
    trimmed.contains("message_key=answer_verifier_required_evidence_block")
        || trimmed.contains("reason_code=answer_verifier_required_evidence_block")
}
