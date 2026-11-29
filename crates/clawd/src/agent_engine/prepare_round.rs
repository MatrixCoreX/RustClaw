use tracing::info;

use super::{AgentLoopGuardPolicy, AgentRunContext, LoopState};
use crate::{AgentAction, AppState, ClaimedTask, PlanResult};

pub(super) struct PreparedRoundActions {
    pub(super) actions: Vec<AgentAction>,
    pub(super) action_conversation_relations: Vec<Option<String>>,
    pub(super) plan_result: PlanResult,
    pub(super) verify_result: crate::verifier::VerifyResult,
    pub(super) effective_output_contract: Option<crate::IntentOutputContract>,
}

fn build_round_verify_summary(
    verify_result: &crate::verifier::VerifyResult,
) -> crate::task_journal::TaskJournalVerifySummary {
    crate::task_journal::TaskJournalVerifySummary {
        mode: verify_result.mode,
        approved: verify_result.approved,
        blocked_reason: verify_result.blocked_reason.clone(),
        shadow_blocked_reason: verify_result.shadow_blocked_reason.clone(),
        permission_decision: verify_result.permission_decision.clone(),
        needs_confirmation: verify_result.needs_confirmation,
        issues: verify_result
            .issues
            .iter()
            .map(|issue| crate::task_journal::TaskJournalVerifyIssue {
                step_id: issue.step_id.clone(),
                kind: issue.kind,
                detail: issue.detail.clone(),
                missing_fields: issue.missing_fields.clone(),
            })
            .collect(),
    }
}

fn production_verify_mode() -> crate::verifier::VerifyMode {
    crate::verifier::VerifyMode::Enforce
}

fn select_effective_output_contract(
    committed: Option<&crate::IntentOutputContract>,
    proposed: Option<&crate::IntentOutputContract>,
) -> Option<crate::IntentOutputContract> {
    match (committed, proposed) {
        (None, None) => None,
        (Some(contract), None) | (None, Some(contract)) => Some(contract.clone()),
        (Some(committed), Some(proposed)) => {
            let mut effective = committed.clone();
            if effective.response_shape == crate::OutputResponseShape::Free
                && proposed.response_shape != crate::OutputResponseShape::Free
            {
                effective.response_shape = proposed.response_shape;
            }
            if effective.exact_sentence_count.is_none() {
                effective.exact_sentence_count = proposed.exact_sentence_count;
            }
            effective.requires_content_evidence |= proposed.requires_content_evidence;
            effective.delivery_required |= proposed.delivery_required;
            if effective.locator_kind == crate::OutputLocatorKind::None {
                effective.locator_kind = proposed.locator_kind;
            }
            if effective.delivery_intent == crate::OutputDeliveryIntent::None {
                effective.delivery_intent = proposed.delivery_intent;
            }
            if effective.locator_hint.trim().is_empty() {
                effective.locator_hint = proposed.locator_hint.clone();
            }
            if effective
                .selection
                .structured_field_selector
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                if effective.selection.output_field_labels.is_empty() {
                    effective.selection.structured_field_selector =
                        proposed.selection.structured_field_selector.clone();
                }
            }
            if effective.selection.output_field_labels.is_empty()
                && effective.selection.structured_field_selector.is_none()
            {
                effective.selection.output_field_labels =
                    proposed.selection.output_field_labels.clone();
            }
            if !effective.selection.list_selector.target_kind_specified
                && proposed.selection.list_selector.target_kind_specified
            {
                effective.selection.list_selector.target_kind =
                    proposed.selection.list_selector.target_kind;
                effective.selection.list_selector.target_kind_specified = true;
            }
            if effective.selection.list_selector.limit.is_none() {
                effective.selection.list_selector.limit = proposed.selection.list_selector.limit;
            }
            if effective.selection.list_selector.sort_by.is_none() {
                effective.selection.list_selector.sort_by =
                    proposed.selection.list_selector.sort_by.clone();
            }
            if effective.selection.list_selector.include_metadata.is_none() {
                effective.selection.list_selector.include_metadata =
                    proposed.selection.list_selector.include_metadata;
            }
            if effective.selection.list_selector.include_hidden.is_none() {
                effective.selection.list_selector.include_hidden =
                    proposed.selection.list_selector.include_hidden;
            }
            Some(effective)
        }
    }
}

async fn build_verifier_gate_response(
    state: &AppState,
    task: &ClaimedTask,
    user_text: &str,
    resolved_user_intent: &str,
    verify_result: &crate::verifier::VerifyResult,
    plan_result: &PlanResult,
    executed_steps: &[crate::executor::StepExecutionResult],
) -> String {
    let language_hint = crate::language_policy::task_response_language_hint(state, task, user_text);
    let first_issue_kind = verify_result
        .issues
        .first()
        .map(|issue| issue.kind.as_str())
        .unwrap_or("none");
    let needs_confirmation = verifier_gate_needs_confirmation(verify_result);
    let needs_clarify = verifier_gate_needs_clarification(verify_result);
    let (reason_code, missing_slots, response_shape, fallback_source) = if needs_confirmation {
        (
            "execution_confirmation_required",
            vec!["explicit_user_confirmation".to_string()],
            "one_short_confirmation_question",
            crate::fallback::ClarifyFallbackSource::VerifyRejected,
        )
    } else if needs_clarify {
        (
            "execution_clarification_required",
            verifier_gate_missing_slots(verify_result),
            "one_short_clarification",
            crate::fallback::ClarifyFallbackSource::VerifyRejected,
        )
    } else {
        (
            "execution_precheck_blocked",
            Vec::new(),
            "brief_failure_with_next_step",
            crate::fallback::ClarifyFallbackSource::PolicyBlock,
        )
    };
    let mut observed_facts = vec![
        format!("verification_issue_kind: {first_issue_kind}"),
        format!("verification_issue_count: {}", verify_result.issues.len()),
        format!("needs_confirmation: {needs_confirmation}"),
        format!("needs_clarification: {needs_clarify}"),
        verifier_gate_execution_evidence(verify_result, plan_result, executed_steps).to_string(),
    ];
    if verify_result
        .blocked_reason
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        observed_facts.push("blocked_reason_present: true".to_string());
    }
    let contract = crate::fallback::UserResponseContract::verifier_gate(
        reason_code,
        user_text,
        resolved_user_intent,
        missing_slots,
        observed_facts,
        response_shape,
        &language_hint,
    );
    crate::fallback::compose_user_response_from_contract(state, task, &contract, fallback_source)
        .await
}

fn verifier_gate_execution_evidence(
    verify_result: &crate::verifier::VerifyResult,
    plan_result: &PlanResult,
    executed_steps: &[crate::executor::StepExecutionResult],
) -> serde_json::Value {
    // Keep action identities and statuses, not raw arguments, outputs or secrets.
    let affected_steps: Vec<_> = verify_result
        .issues
        .iter()
        .take(16)
        .map(|issue| {
            let step = plan_result
                .steps
                .iter()
                .find(|step| step.step_id == issue.step_id);
            serde_json::json!({
                "step_id": issue.step_id,
                "issue_kind": issue.kind.as_str(),
                "subject": step.map(|step| step.skill.as_str()),
                "action": step.and_then(|step| step.args.get("action")).and_then(|v| v.as_str()),
            })
        })
        .collect();
    let recent_executed_steps: Vec<_> = executed_steps
        .iter()
        .rev()
        .take(16)
        .rev()
        .map(|step| {
            serde_json::json!({
                "step_id": step.step_id,
                "subject": step.skill,
                "status": step.status.as_str(),
            })
        })
        .collect();
    serde_json::json!({
        "verification_evidence": {
            "schema_version": 1,
            "blocked_reason": verify_result.blocked_reason,
            "affected_steps": affected_steps,
            "executed_step_count": executed_steps.len(),
            "successful_step_count": executed_steps.iter().filter(|step| step.is_ok()).count(),
            "recent_executed_steps": recent_executed_steps,
        }
    })
}

fn verifier_gate_needs_confirmation(verify_result: &crate::verifier::VerifyResult) -> bool {
    verify_result.issues.iter().any(|issue| {
        matches!(
            issue.kind,
            crate::verifier::VerifyIssueKind::ConfirmationRequired
        )
    })
}

pub(super) fn verifier_confirmation_gate_requires_checkpoint(
    verify_result: &crate::verifier::VerifyResult,
) -> bool {
    matches!(verify_result.mode, crate::verifier::VerifyMode::Enforce)
        && verify_result.approved
        && verify_result.needs_confirmation
        && verifier_gate_needs_confirmation(verify_result)
}

fn verifier_gate_needs_clarification(verify_result: &crate::verifier::VerifyResult) -> bool {
    verify_result.issues.iter().any(|issue| {
        matches!(
            issue.kind,
            crate::verifier::VerifyIssueKind::BoundaryClarifyRequired
                | crate::verifier::VerifyIssueKind::MissingRequiredArg
        )
    })
}

fn verifier_gate_missing_slots(verify_result: &crate::verifier::VerifyResult) -> Vec<String> {
    let mut slots = Vec::new();
    for issue in &verify_result.issues {
        let slot = match issue.kind {
            crate::verifier::VerifyIssueKind::BoundaryClarifyRequired => {
                "execution_target_or_boundary"
            }
            crate::verifier::VerifyIssueKind::MissingRequiredArg => "required_execution_argument",
            _ => continue,
        };
        if !slots.iter().any(|existing| existing == slot) {
            slots.push(slot.to_string());
        }
    }
    if slots.is_empty() {
        slots.push("execution_target_or_boundary".to_string());
    }
    slots
}

fn verifier_gate_should_stop_round(verify_result: &crate::verifier::VerifyResult) -> bool {
    if matches!(verify_result.mode, crate::verifier::VerifyMode::Enforce)
        && (!verify_result.approved || verify_result.needs_confirmation)
    {
        return true;
    }
    verifier_gate_needs_clarification(verify_result)
}

fn verifier_gate_requires_immediate_response(
    verify_result: &crate::verifier::VerifyResult,
) -> bool {
    verifier_gate_should_stop_round(verify_result)
        && !super::loop_control::plan_verifier_rejection_is_repairable(verify_result)
}

fn planner_user_text<'a>(
    _agent_run_context: Option<&'a AgentRunContext>,
    current_loop_input: &'a str,
) -> &'a str {
    // The loop input starts with the original user request and gains durable
    // conversation-input/control envelopes as the task runs. The context
    // snapshot is intentionally not authoritative after the loop starts.
    current_loop_input
}

fn execution_action_for_verified_step(
    original_plan: &PlanResult,
    verified_step: &crate::PlanStep,
    original_capability_step_index: Option<usize>,
) -> Option<AgentAction> {
    if let Some(original_step) = original_capability_step_index
        .and_then(|index| original_plan.steps.get(index))
        .filter(|step| {
            step.step_id == verified_step.step_id && step.action_type == "call_capability"
        })
    {
        return original_step.to_agent_action();
    }
    verified_step.to_agent_action()
}

fn verified_execution_actions(
    original_plan: &PlanResult,
    verify_result: &crate::verifier::VerifyResult,
) -> Vec<AgentAction> {
    if !verify_result.rewritten_steps.is_empty() {
        return verify_result
            .rewritten_steps
            .iter()
            .filter_map(crate::PlanStep::to_agent_action)
            .collect();
    }
    verify_result
        .approved_steps
        .iter()
        .filter_map(|step| {
            let original_capability_step_index = verify_result
                .capability_resolutions
                .iter()
                .find(|resolution| resolution.plan_step_id == step.step_id)
                .map(|resolution| resolution.plan_step_index);
            execution_action_for_verified_step(original_plan, step, original_capability_step_index)
        })
        .collect()
}

fn verified_action_conversation_relations(
    verify_result: &crate::verifier::VerifyResult,
) -> Vec<Option<String>> {
    let steps = if !verify_result.rewritten_steps.is_empty() {
        &verify_result.rewritten_steps
    } else {
        &verify_result.approved_steps
    };
    steps
        .iter()
        .filter_map(|step| {
            step.to_agent_action().map(|_| {
                (step.action_type == "respond")
                    .then(|| {
                        step.args
                            .get("conversation_relation")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                    })
                    .flatten()
            })
        })
        .collect()
}

pub(super) async fn prepare_round_actions(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    policy: &AgentLoopGuardPolicy,
    loop_state: &mut LoopState,
    agent_run_context: Option<&AgentRunContext>,
    initial_plan: Option<&crate::PlanResult>,
) -> Result<PreparedRoundActions, String> {
    let planner_user_text = planner_user_text(agent_run_context, user_text);
    let effective_goal = loop_state
        .execution_recipe
        .goal_overlay()
        .map(|overlay| format!("{goal}\n\n{overlay}"))
        .unwrap_or_else(|| goal.to_string());
    let plan_result = if let Some(initial_plan) = initial_plan {
        initial_plan.clone()
    } else if let Some(followup) =
        super::required_followups::next_bound_followup(&loop_state.capability_results)
    {
        // Machine-bound inputs are selected before requesting another model plan.
        // The resulting direct plan still goes through the ordinary verifier.
        super::direct_capability_plan(state, &followup.capability, followup.args)
    } else if super::required_followups::bound_followup_requires_failure_report(
        &loop_state.capability_results,
    ) {
        super::planning_actions::build_plan_result_with_notes(
            Some(state),
            &effective_goal,
            r#"{"plan_source":"bound_followup_failure"}"#,
            crate::PlanKind::Single,
            &[AgentAction::SynthesizeAnswer {
                evidence_refs: Vec::new(),
            }],
            "bound_followup_failure",
        )
    } else {
        super::planning::plan_round_actions(
            state,
            task,
            &effective_goal,
            planner_user_text,
            policy,
            loop_state,
            agent_run_context.and_then(|ctx| ctx.turn_analysis.as_ref()),
            agent_run_context.and_then(|ctx| ctx.boundary_envelope.as_ref()),
            agent_run_context.and_then(|ctx| ctx.auto_locator_path.as_deref()),
        )
        .await?
    };
    info!(
        "planner_result task_id={} round={} plan_kind={:?} goal={} step_count={} missing_slots={} needs_confirmation={} planner_notes={} raw_plan={}",
        task.task_id,
        loop_state.round_no,
        plan_result.plan_kind,
        crate::truncate_for_log(&plan_result.goal),
        plan_result.steps.len(),
        serde_json::to_string(&plan_result.missing_slots).unwrap_or_else(|_| "[]".to_string()),
        plan_result.needs_confirmation,
        crate::truncate_for_log(&plan_result.planner_notes),
        crate::truncate_for_log(&plan_result.raw_plan_text)
    );
    // The first accepted contract is a turn-level invariant. Later planner
    // rounds may complete the work, but must not relax a strict delivery shape.
    let effective_output_contract = select_effective_output_contract(
        loop_state.output_contract.as_ref(),
        plan_result.output_contract.as_ref(),
    );
    let verify_mode = production_verify_mode();
    let verify_result = crate::verifier::verify_plan(
        state,
        task,
        crate::verifier::VerifyInput {
            output_contract: effective_output_contract.as_ref(),
            request_text: Some(planner_user_text),
            context_bundle_summary: agent_run_context
                .and_then(|ctx| ctx.context_bundle_summary.as_deref()),
            plan_result: &plan_result,
            execution_recipe: loop_state.execution_recipe,
        },
        verify_mode,
    );
    info!(
        "verifier_result task_id={} round={} verifier_mode={:?} approved={} needs_confirmation={} issue_count={} blocked_reason={} shadow_blocked_reason={}",
        task.task_id,
        loop_state.round_no,
        verify_result.mode,
        verify_result.approved,
        verify_result.needs_confirmation,
        verify_result.issues.len(),
        crate::truncate_for_log(verify_result.blocked_reason.as_deref().unwrap_or("")),
        crate::truncate_for_log(verify_result.shadow_blocked_reason.as_deref().unwrap_or(""))
    );
    for issue in &verify_result.issues {
        info!(
            "verifier_issue task_id={} round={} step_id={} kind={:?} detail={}",
            task.task_id,
            loop_state.round_no,
            issue.step_id,
            issue.kind,
            crate::truncate_for_log(&issue.detail)
        );
    }
    let mut journal = crate::task_journal::TaskJournal::for_task(&task.task_id, "ask", user_text);
    journal.record_plan_result(&plan_result);
    journal.record_verify_result(&verify_result);
    let context_summary = agent_run_context
        .and_then(|ctx| ctx.context_bundle_summary.as_deref())
        .unwrap_or("<none>");
    journal.record_context_bundle_summary(format!(
        "round={} goal={} context={} recipe={}",
        loop_state.round_no,
        crate::truncate_for_log(goal),
        context_summary,
        loop_state.execution_recipe.phase_summary_line()
    ));
    info!(
        "task_journal_summary task_id={} kind=ask phase=plan_verify round={} {}",
        task.task_id,
        loop_state.round_no,
        journal.to_log_json()
    );
    let (actions, action_conversation_relations) =
        if verifier_confirmation_gate_requires_checkpoint(&verify_result) {
            (Vec::new(), Vec::new())
        } else if verifier_gate_requires_immediate_response(&verify_result) {
            let content = build_verifier_gate_response(
                state,
                task,
                planner_user_text,
                &plan_result.goal,
                &verify_result,
                &plan_result,
                &loop_state.executed_step_results,
            )
            .await;
            (vec![AgentAction::Respond { content }], vec![None])
        } else {
            let actions = verified_execution_actions(&plan_result, &verify_result);
            let relations = verified_action_conversation_relations(&verify_result);
            debug_assert_eq!(actions.len(), relations.len());
            (actions, relations)
        };
    Ok(PreparedRoundActions {
        actions,
        action_conversation_relations,
        plan_result,
        verify_result,
        effective_output_contract,
    })
}

pub(super) fn push_round_trace(
    loop_state: &mut LoopState,
    goal: &str,
    prepared_round: &PreparedRoundActions,
) {
    loop_state
        .round_traces
        .push(crate::task_journal::TaskJournalRoundTrace {
            round_no: loop_state.round_no,
            goal: goal.to_string(),
            execution_recipe_summary: loop_state
                .execution_recipe
                .is_active()
                .then(|| loop_state.execution_recipe.phase_summary_line()),
            plan_result: Some(prepared_round.plan_result.clone()),
            effective_output_contract: prepared_round.effective_output_contract.clone(),
            verify_result: Some(build_round_verify_summary(&prepared_round.verify_result)),
        });
}

#[cfg(test)]
#[path = "prepare_round_tests.rs"]
mod tests;
