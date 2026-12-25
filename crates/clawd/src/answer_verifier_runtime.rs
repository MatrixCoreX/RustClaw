use super::*;

#[path = "answer_verifier_runtime/artifact_size_claims.rs"]
mod artifact_size_claims;
#[path = "answer_verifier_runtime/citation_audit.rs"]
mod citation_audit;
pub(crate) use citation_audit::repair_sources;

// Insert values only into the trusted template. Evidence containing a literal
// placeholder remains byte-for-byte intact and cannot alter another input.
fn render_verifier_inputs(template: &str, inputs: &[(&str, &str)]) -> String {
    static FIELD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"__[A-Z_]+__").expect("verifier field syntax")
    });
    FIELD
        .replace_all(
            &crate::prompt_utils::project_prompt_template(template),
            |hit: &regex::Captures<'_>| {
                let name = hit.get(0).expect("matched field").as_str();
                inputs
                    .iter()
                    .find_map(|(key, value)| (*key == name).then_some(*value))
                    .unwrap_or(name)
                    .to_owned()
            },
        )
        .into_owned()
}

#[path = "answer_verifier_runtime/child_result_evidence.rs"]
pub(super) mod child_result_evidence;
#[path = "answer_verifier_runtime/compacted_machine_ref_gap.rs"]
mod compacted_machine_ref_gap;
#[path = "answer_verifier_runtime/delivery_manifest_gap.rs"]
mod delivery_manifest_gap;
#[path = "answer_verifier_runtime/transcript_delivery.rs"]
mod transcript_delivery;
#[path = "answer_verifier_runtime/operation_audit.rs"]
mod operation_audit;
#[path = "answer_verifier_runtime/prompt_evidence_blocks.rs"]
mod prompt_evidence_blocks;
pub(crate) use prompt_evidence_blocks::{
    bounded_retry_evidence, ANSWER_VERIFIER_RETRY_TRACE_MAX_BYTES,
};
#[path = "answer_verifier_runtime/structured_read_scalar_gap.rs"]
mod structured_read_scalar_gap;

use compacted_machine_ref_gap::local_compacted_machine_ref_answer_verifier_gap;
pub(super) use prompt_evidence_blocks::{
    current_context_prompt_block, evidence_policy_context_prompt_block,
    execution_evidence_prompt_block, output_contract_prompt_block,
};
pub(super) use structured_read_scalar_gap::{
    read_range_excerpt_without_line_prefixes,
    scalar_field_value_gap_is_grounded_in_structured_read,
    structured_read_output_contains_scalar_answer,
};

pub(crate) async fn verify_answer_observe_only(
    state: &AppState,
    task: &ClaimedTask,
    user_request: &str,
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> AnswerVerificationOutcome {
    if let Some(gap) = delivery_manifest_gap::missing_delivery_manifest_gap(
        state.skill_rt.files_root(),
        &state.skill_rt.workspace_root,
        &task.task_id,
        route_result,
        journal,
        candidate_answer,
    ) {
        return AnswerVerificationOutcome::from_verdict(gap);
    }
    if transcript_delivery::verify_exact_transcript_delivery(state, task, route_result, journal, candidate_answer) {
        return AnswerVerificationOutcome::Passed(None);
    }
    if let Some(local_gap) =
        local_compacted_machine_ref_answer_verifier_gap(journal, candidate_answer)
    {
        tracing::warn!(
            task_id = %task.task_id,
            missing_evidence_fields = ?local_gap.missing_evidence_fields,
            answer_incomplete_reason = %local_gap.answer_incomplete_reason,
            retry_instruction = %local_gap.retry_instruction,
            "answer_verifier_local_compacted_machine_ref_gap"
        );
        return AnswerVerificationOutcome::from_verdict(local_gap);
    }
    let citations = citation_audit::citations(candidate_answer, journal);
    if citations.is_empty() && !should_verify_answer(route_result, journal, candidate_answer) {
        return AnswerVerificationOutcome::NotRequired;
    }
    if let Some(local_gap) =
        local_missing_evidence_verifier_gap_for_answer(route_result, journal, candidate_answer)
    {
        tracing::warn!(
            task_id = %task.task_id,
            missing_evidence_fields = ?local_gap.missing_evidence_fields,
            answer_incomplete_reason = %local_gap.answer_incomplete_reason,
            retry_instruction = %local_gap.retry_instruction,
            "answer_verifier_local_missing_evidence_gap"
        );
        return AnswerVerificationOutcome::from_verdict(local_gap);
    }
    if citations.is_empty()
        && structural_satisfaction_can_skip_verifier(route_result, journal, candidate_answer)
    {
        tracing::info!(
            task_id = %task.task_id,
            "answer_verifier_skipped_structural_satisfaction"
        );
        return AnswerVerificationOutcome::Passed(None);
    }
    let resolved = match crate::bootstrap::load_required_prompt_template_for_state_with_meta(
        state,
        ANSWER_VERIFIER_PROMPT_LOGICAL_PATH,
    ) {
        Ok(resolved) => resolved,
        Err(err) => {
            tracing::info!(
                "answer_verifier prompt_missing task_id={} err={}",
                task.task_id,
                err
            );
            return AnswerVerificationOutcome::Unavailable {
                error_code: "answer_verifier_prompt_unavailable",
                retryable: false,
            };
        }
    };
    let evidence_policy_context_prompt = evidence_policy_context_prompt_block(route_result);
    let user_request_for_prompt = answer_verifier_user_request_for_prompt(task, user_request);
    let request_language_hint =
        crate::language_policy::task_response_language_hint(state, task, user_request);
    let prompt = render_verifier_inputs(
        &resolved.template,
        &[
            (
                "__VERIFIER_INPUT_SIZES__",
                &format!(
                    "[{},{}]",
                    user_request_for_prompt.trim().len(),
                    candidate_answer.trim().len()
                ),
            ),
            ("__USER_REQUEST__", user_request_for_prompt.trim()),
            ("__REQUEST_LANGUAGE_HINT__", request_language_hint.as_str()),
            (
                "__EVIDENCE_POLICY_CONTEXT__",
                &evidence_policy_context_prompt,
            ),
            (
                "__OUTPUT_CONTRACT__",
                &child_result_evidence::output_contract_for_task(
                    route_result,
                    task,
                    journal,
                    candidate_answer,
                ),
            ),
            (
                "__EXECUTION_EVIDENCE__",
                &execution_evidence_prompt_block(journal),
            ),
            (
                "__CURRENT_CONTEXT__",
                &current_context_prompt_block(journal),
            ),
            (
                "__AGENT_RUNTIME_IDENTITY__",
                state.agent_runtime_identity_label(),
            ),
            (
                "__CITATION_EVIDENCE__",
                &serde_json::to_string(&citations).expect("serializable citations"),
            ),
            ("__CANDIDATE_ANSWER__", candidate_answer.trim()),
        ],
    );
    crate::log_prompt_render_with_version(
        state,
        &task.task_id,
        "answer_verifier_prompt",
        &resolved.source,
        resolved.version.as_deref(),
        None,
    );
    let prompt_source = resolved.source;
    let mut hints = crate::ChatRequestHints::default();
    crate::task_model_selection::apply_task_model_policy_hints(task, &mut hints);
    let (llm_out, finish) = match crate::llm_gateway::run_with_provider_resource(
        state,
        task,
        &prompt,
        &prompt_source,
        hints,
        state.task_llm_providers(task),
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(err) => {
            tracing::info!(task_id = %task.task_id, %err, "answer_verifier_provider_failed");
            return AnswerVerificationOutcome::Unavailable {
                error_code: "answer_verifier_provider_unavailable",
                retryable: true,
            };
        }
    };
    let parsed = if citations.is_empty() {
        crate::prompt_utils::validate_against_schema::<operation_audit::ModelVerifierOut>(
            &llm_out, crate::prompt_utils::PromptSchemaId::AnswerVerifier,
        ).map(|validated| {
            if !validated.raw_parse_ok || validated.schema_normalized {
                tracing::info!(task_id = %task.task_id, raw_parse_ok = validated.raw_parse_ok,
                    schema_normalized = validated.schema_normalized, "answer_verifier_schema_parse_recovery");
            }
            validated.value
        })
    } else {
        if finish != claw_core::model_turn::ModelFinishReason::Stop {
            return AnswerVerificationOutcome::Unavailable {
                error_code: "answer_verifier_response_invalid",
                retryable: true,
            };
        }
        crate::prompt_utils::validate_complete_schema::<operation_audit::ModelVerifierOut>(
            &llm_out,
            crate::prompt_utils::PromptSchemaId::AnswerVerifier,
        )
    };
    let validation = match parsed {
        Ok(mut model) => {
            // Quotes from the draft identify what needs editing. Other verifier
            // prose must never enter the synthesis request as an instruction.
            let spans: Vec<_> = model
                .unsupported_claims
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && s.len() <= 1024 && candidate_answer.contains(*s))
                .take(8)
                .map(str::to_owned)
                .collect();
            let missing = citation_audit::missing_checks(&citations, &model.citation_checks);
            if !missing.is_empty() {
                // A structurally complete answer can still misstate a cited fact.
                return AnswerVerificationOutcome::from_verdict(AnswerVerifierOut {
                    pass: false,
                    missing_evidence_fields: vec!["unsupported_claims".into()],
                    answer_incomplete_reason: "citation_evidence_incomplete".into(),
                    retry_instruction: serde_json::json!({"repair_kind":"revise_unsupported_claims","citations":missing,"candidate_spans":spans,
                        "verifier_guidance":model.verdict.retry_instruction}).to_string(),
                    should_retry: true,
                    confidence: 1.0,
                });
            }
            let output_field_checks = operation_audit::host_output_field_checks(
                &route_result.output_contract,
                candidate_answer,
            );
            // Exact visible labels are a host-owned structured contract. The
            // verifier may audit them, but it cannot create new label
            // obligations by interpreting prose from the user request.
            model.output_field_checks = output_field_checks.clone();
            let grounded_file_sizes = citations.is_empty()
                && model.operation_checks.iter().any(|check| {
                    check.applicable
                        && !check.blocked
                        && check.result_observed
                        && !check.evidence_step_ids.is_empty()
                })
                && artifact_size_claims::all_claims_grounded(
                    &task.task_id,
                    journal,
                    candidate_answer,
                    &model.unsupported_claims,
                );
            let mut verdict = operation_audit::validate_operation_audit(model, journal);
            if !verdict.pass && !spans.is_empty() {
                verdict.retry_instruction = serde_json::json!({
                    "repair_kind":"revise_unsupported_claims", "candidate_spans":spans,
                    "verifier_guidance":verdict.retry_instruction,
                })
                .to_string();
            }
            if verdict.answer_incomplete_reason == "verification_audit_invalid" {
                // A contradictory audit is a verifier protocol failure, not
                // evidence that the candidate or completed operations are wrong.
                tracing::warn!(task_id = %task.task_id, "answer_verifier_operation_audit_invalid");
                return AnswerVerificationOutcome::Unavailable {
                    error_code: "answer_verifier_response_invalid",
                    retryable: true,
                };
            }
            let verdict = operation_audit::validate_output_field_audit(
                verdict,
                &output_field_checks,
                candidate_answer,
            );
            if grounded_file_sizes
                && !verdict.pass
                && verdict.missing_evidence_fields.as_slice() == ["unsupported_claims"]
            {
                tracing::info!(
                    task_id = %task.task_id,
                    "answer_verifier_artifact_size_gap_refuted_by_host"
                );
                return AnswerVerificationOutcome::Passed(None);
            }
            verdict
        }
        Err(err) => {
            tracing::info!(
                "answer_verifier schema_validation_failed task_id={} err={}",
                task.task_id,
                err
            );
            return AnswerVerificationOutcome::Unavailable {
                error_code: "answer_verifier_response_invalid",
                retryable: true,
            };
        }
    };
    if validation.high_confidence_gap()
        && !verifier_gap_requires_visible_answer_repair(&validation, !citations.is_empty())
        && structurally_satisfies_answer_contract(route_result, journal, candidate_answer)
    {
        tracing::info!(
            task_id = %task.task_id,
            answer_incomplete_reason = %validation.answer_incomplete_reason,
            "answer_verifier_gap_suppressed_structural_satisfaction"
        );
        return AnswerVerificationOutcome::Passed(None);
    }
    if validation.high_confidence_gap() {
        tracing::warn!(
            task_id = %task.task_id,
            missing_evidence_fields = ?validation.missing_evidence_fields,
            answer_incomplete_reason = %validation.answer_incomplete_reason,
            should_retry = validation.should_retry,
            retry_instruction = %validation.retry_instruction,
            confidence = validation.confidence,
            "answer_verifier_observed_gap"
        );
    }
    AnswerVerificationOutcome::from_verdict(validation)
}

pub(super) fn structured_json_values_from_step_output(output: &str) -> Vec<serde_json::Value> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output.trim()) else {
        return Vec::new();
    };
    let mut values = vec![value.clone()];
    if let Some(extra) = value.get("extra") {
        values.push(extra.clone());
    }
    values
}

#[cfg(test)]
#[path = "answer_verifier_runtime/compacted_machine_ref_gap_tests.rs"]
mod compacted_machine_ref_gap_tests;

fn verifier_gap_requires_visible_answer_repair(
    validation: &AnswerVerifierOut,
    has_citations: bool,
) -> bool {
    has_citations
        || validation.missing_evidence_fields.iter().any(|field| {
            matches!(
                field.as_str(),
                "output_format"
                    | "unsupported_claims"
                    | "candidates"
                    | "requested_result"
                    | "verification_audit"
            )
        })
}

pub(super) fn answer_verifier_user_request_for_prompt(
    task: &ClaimedTask,
    user_request: &str,
) -> String {
    crate::language_policy::task_user_request_for_prompt(task, user_request)
}

pub(super) fn structural_satisfaction_can_skip_verifier(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> bool {
    if confirmed_missing_file_delivery_can_skip_answer_verifier(
        route_result,
        journal,
        candidate_answer,
    ) {
        return true;
    }
    if route_result.output_contract.requires_content_evidence
        && !route_result.output_contract.delivery_required
        && latest_missing_target_answer_mentions_observed_path(journal, candidate_answer)
    {
        return true;
    }
    local_missing_evidence_verifier_gap_for_answer(route_result, journal, candidate_answer)
        .is_none()
        && (finalizer_summary_can_skip_answer_verifier(route_result, journal)
            || structurally_satisfies_answer_contract(route_result, journal, candidate_answer))
}

pub(super) fn finalizer_summary_can_skip_answer_verifier(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    let Some(shape) = crate::evidence_policy::final_answer_shape_for_output_contract(
        &route_result.output_contract,
    ) else {
        return false;
    };
    if shape.allows_model_language() {
        return false;
    }
    let Some(summary) = journal.finalizer_summary.as_ref() else {
        return false;
    };
    summary.contract_ok
        && summary.grounded_ok == Some(true)
        && summary.format_ok == Some(true)
        && summary.completion_ok != Some(false)
        && summary.used_evidence_ids_count > 0
}

pub(super) fn finalizer_missing_target_can_skip_missing_evidence_gap(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    finalizer_summary_can_skip_answer_verifier(route_result, journal)
        && latest_non_control_step_is_missing_target(journal)
}

pub(super) fn finalizer_account_access_error_can_skip_missing_evidence_gap(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    if !route_result.output_contract.requires_content_evidence {
        return false;
    }
    let Some(summary) = journal.finalizer_summary.as_ref() else {
        return false;
    };
    summary.disposition == Some(crate::finalize::FinalizerDisposition::QualifiedCompletion)
        && summary.completion_ok == Some(true)
        && summary.grounded_ok == Some(true)
        && summary.format_ok != Some(false)
        && summary.used_evidence_ids_count > 0
        && latest_non_control_step_is_crypto_account_access_error(journal)
}

pub(super) fn finalizer_terminal_blocker_can_skip_answer_verifier(
    _route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    let Some(summary) = journal.finalizer_summary.as_ref() else {
        return false;
    };
    summary.disposition == Some(crate::finalize::FinalizerDisposition::QualifiedCompletion)
        && summary.contract_ok
        && summary.completion_ok == Some(true)
        && summary.grounded_ok == Some(true)
        && summary.format_ok != Some(false)
        && summary.used_evidence_ids_count > 0
        && latest_non_control_step_is_terminal_blocker(journal)
}

pub(super) fn latest_non_control_step_is_terminal_blocker(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    journal
        .step_results
        .iter()
        .rev()
        .find(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .is_some_and(|step| {
            step.status == crate::executor::StepExecutionStatus::Error
                && step
                    .error_excerpt
                    .as_deref()
                    .is_some_and(step_error_is_terminal_blocker)
        })
}

pub(super) fn latest_non_control_step_is_missing_target(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    journal
        .step_results
        .iter()
        .rev()
        .find(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .is_some_and(|step| {
            step.status == crate::executor::StepExecutionStatus::Error
                && step
                    .error_excerpt
                    .as_deref()
                    .is_some_and(step_error_is_missing_target)
        })
}

pub(super) fn step_error_is_missing_target(error: &str) -> bool {
    crate::skills::parse_structured_skill_error(error)
        .is_some_and(|structured| structured.error_code == "not_found")
        || error.trim().starts_with("__RC_READ_FILE_NOT_FOUND__:")
}

pub(super) fn step_error_is_terminal_blocker(error: &str) -> bool {
    if step_error_is_missing_target(error)
        || crate::skills::error_looks_like_os_permission_denied(error)
    {
        return true;
    }
    crate::skills::parse_structured_skill_error(error).is_some_and(|structured| {
        matches!(
            structured.error_code.as_str(),
            "permission_denied"
                | "policy_block"
                | "path_outside_workspace"
                | "invalid_credentials"
                | "credential_missing"
                | "auth_failed"
                | "login_required"
                | "display_unavailable"
                | "interactive_verification_timeout"
                | "interactive_verification_cancelled"
        )
    })
}

pub(super) fn latest_non_control_step_is_crypto_account_access_error(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    journal
        .step_results
        .iter()
        .rev()
        .find(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .is_some_and(|step| {
            step.status == crate::executor::StepExecutionStatus::Error
                && step.error_excerpt.as_deref().is_some_and(|error| {
                    crate::skills::is_crypto_account_access_error(&step.skill, error)
                })
        })
}

pub(crate) fn local_missing_evidence_verifier_gap(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> Option<AnswerVerifierOut> {
    let required_evidence_fields =
        crate::evidence_policy::required_evidence_fields_for_output_contract(
            &route_result.output_contract,
        );
    if required_evidence_fields.is_empty() {
        return None;
    }
    let coverage = crate::task_journal::evidence_coverage_for_output_contract(
        &route_result.effective_output_contract(),
        journal,
    );
    if coverage.is_complete() {
        return None;
    }
    if finalizer_missing_target_can_skip_missing_evidence_gap(route_result, journal) {
        return None;
    }
    if finalizer_account_access_error_can_skip_missing_evidence_gap(route_result, journal) {
        return None;
    }
    let missing = answer_verifier_blocking_missing_evidence(coverage.missing_evidence);
    if missing.is_empty() {
        return None;
    }
    let missing_fields = missing.join(",");
    Some(AnswerVerifierOut {
        pass: false,
        missing_evidence_fields: missing.clone(),
        answer_incomplete_reason: format!("missing_required_evidence:{missing_fields}"),
        should_retry: coverage.repair_eligible,
        retry_instruction: format!("collect_required_evidence_fields:{missing_fields}"),
        confidence: coverage.confidence,
    })
}

fn answer_verifier_blocking_missing_evidence(missing_evidence: Vec<String>) -> Vec<String> {
    missing_evidence
        .into_iter()
        .filter(|field| !field.trim().starts_with("negative_evidence("))
        .collect()
}

pub(super) fn local_missing_evidence_verifier_gap_for_answer(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> Option<AnswerVerifierOut> {
    let gap = local_missing_evidence_verifier_gap(route_result, journal)?;
    if missing_target_answer_is_grounded_in_latest_error(
        route_result,
        journal,
        candidate_answer,
        &gap,
    ) {
        return None;
    }
    if scalar_field_value_gap_is_grounded_in_structured_read(
        route_result,
        journal,
        candidate_answer,
        &gap,
    ) {
        return None;
    }
    if confirmed_missing_file_delivery_can_skip_answer_verifier(
        route_result,
        journal,
        candidate_answer,
    ) {
        return None;
    }
    if non_path_status_observation_can_skip_path_content_gap(route_result, journal, &gap) {
        return None;
    }
    Some(gap)
}

fn non_path_status_observation_can_skip_path_content_gap(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    gap: &AnswerVerifierOut,
) -> bool {
    if !route_result.output_contract.requires_content_evidence
        || route_result.output_contract.delivery_required
        || !route_result
            .output_contract
            .does_not_request_exact_command_output()
    {
        return false;
    }
    if !gap
        .missing_evidence_fields
        .iter()
        .any(|field| field == "path")
    {
        return false;
    }
    let non_control_steps: Vec<_> = journal
        .step_results
        .iter()
        .filter(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .collect();
    !non_control_steps.is_empty()
        && non_control_steps.iter().all(|step| {
            step.status == crate::executor::StepExecutionStatus::Ok
                && non_path_status_skill(step.skill.as_str())
                && step_output_has_status_observation(step.output_excerpt.as_deref())
        })
}

fn non_path_status_skill(skill: &str) -> bool {
    matches!(
        skill,
        "docker_basic"
            | "git_basic"
            | "health_check"
            | "http_basic"
            | "package_manager"
            | "process_basic"
            | "service_control"
            | "system_basic"
            | "task_control"
    )
}

fn step_output_has_status_observation(output: Option<&str>) -> bool {
    let Some(output) = output.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output) else {
        return false;
    };
    status_observation_value(&value)
}

fn status_observation_value(value: &serde_json::Value) -> bool {
    if value
        .get("available")
        .and_then(serde_json::Value::as_bool)
        .is_some()
        || value
            .get("command_succeeded")
            .and_then(serde_json::Value::as_bool)
            .is_some()
        || value
            .get("status")
            .and_then(serde_json::Value::as_str)
            .is_some()
        || value
            .get("field_value")
            .is_some_and(|field_value| !field_value.is_null())
        || value
            .get("count")
            .and_then(serde_json::Value::as_u64)
            .is_some()
    {
        return true;
    }
    value.get("extra").is_some_and(status_observation_value)
}

fn finalizer_grounded_machine_payload_can_skip_verifier(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    let Some(summary) = journal.finalizer_summary.as_ref() else {
        return false;
    };
    summary.disposition == Some(crate::finalize::FinalizerDisposition::QualifiedCompletion)
        && summary.contract_ok
        && summary.completion_ok != Some(false)
        && summary.grounded_ok == Some(true)
        && summary.format_ok != Some(false)
        && summary.used_evidence_ids_count > 0
}

pub(super) fn structured_machine_projection_can_skip_answer_verifier(
    _route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> bool {
    finalizer_grounded_machine_payload_can_skip_verifier(journal)
        && (is_structured_machine_projection(candidate_answer)
            || super::answer_verifier_control_envelope::control_machine_envelope_answer_can_skip_answer_verifier(candidate_answer))
}

pub(crate) fn post_write_content_evidence_missing_before_verifier(
    output_contract: &crate::IntentOutputContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    output_contract.requires_content_evidence
        && journal_has_code_write_validation_missing_readback(journal)
}

fn journal_has_code_write_validation_missing_readback(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    let (written_paths, readback_paths, validation_ok) =
        journal_code_write_readback_validation_state(journal);
    validation_ok
        && !written_paths.is_empty()
        && written_paths
            .iter()
            .any(|path| !readback_paths.contains(path))
}

fn journal_code_write_readback_validation_state(
    journal: &crate::task_journal::TaskJournal,
) -> (
    std::collections::BTreeSet<String>,
    std::collections::BTreeSet<String>,
    bool,
) {
    let mut latest_write_indices = std::collections::BTreeMap::<String, usize>::new();
    let mut readback_records = Vec::<(String, usize)>::new();
    let mut validation_indices = Vec::<usize>::new();
    let mut readback_paths = std::collections::BTreeSet::new();
    for (index, step) in journal.step_results.iter().enumerate() {
        if step.status != crate::executor::StepExecutionStatus::Ok {
            continue;
        }
        if step.skill == "run_cmd" {
            validation_indices.push(index);
            continue;
        }
        let Some(extra) = step_output_extra_object(step) else {
            continue;
        };
        let action = extra.get("action").and_then(serde_json::Value::as_str);
        let path = extra
            .get("resolved_path")
            .or_else(|| extra.get("effective_path"))
            .or_else(|| extra.get("path"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty());
        match (action, path) {
            (Some("write_text" | "append_text"), Some(path)) => {
                latest_write_indices.insert(normalize_code_evidence_path(path), index);
            }
            (Some("read_range" | "read_text_range"), Some(path))
                if extra
                    .get("excerpt")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|excerpt| !excerpt.trim().is_empty()) =>
            {
                readback_records.push((normalize_code_evidence_path(path), index));
            }
            _ => {}
        }
    }
    let written_paths = latest_write_indices
        .keys()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    for (written_path, write_index) in &latest_write_indices {
        if readback_records.iter().any(|(readback_path, read_index)| {
            *read_index > *write_index && code_evidence_paths_match(readback_path, written_path)
        }) {
            readback_paths.insert(written_path.clone());
        }
    }
    let validation_ok =
        latest_write_indices
            .values()
            .max()
            .copied()
            .is_some_and(|latest_write_index| {
                validation_indices
                    .iter()
                    .any(|validation_index| *validation_index > latest_write_index)
            });
    (written_paths, readback_paths, validation_ok)
}

fn normalize_code_evidence_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn code_evidence_paths_match(candidate: &str, expected: &str) -> bool {
    let candidate = normalize_code_evidence_path(candidate);
    let expected = normalize_code_evidence_path(expected);
    if candidate == expected {
        return true;
    }
    let (shorter, longer) = if candidate.len() <= expected.len() {
        (candidate.as_str(), expected.as_str())
    } else {
        (expected.as_str(), candidate.as_str())
    };
    !shorter.starts_with('/') && !shorter.is_empty() && longer.ends_with(&format!("/{shorter}"))
}

fn step_output_extra_object(
    step: &crate::task_journal::TaskJournalStepTrace,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let output = step.output_excerpt.as_deref()?.trim();
    let value = serde_json::from_str::<serde_json::Value>(output).ok()?;
    value
        .get("extra")
        .and_then(serde_json::Value::as_object)
        .or_else(|| value.as_object())
        .cloned()
}

fn is_structured_machine_projection(candidate_answer: &str) -> bool {
    if json_object_is_structured_machine_projection(candidate_answer) {
        return true;
    }
    let mut field_count = 0usize;
    let mut anchor_count = 0usize;
    for line in candidate_answer
        .trim()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || value.is_empty() || !is_machine_projection_key(key) {
            return false;
        }
        field_count += 1;
        if machine_projection_key_is_anchor(key) || machine_projection_value_is_structured(value) {
            anchor_count += 1;
        }
    }
    field_count >= 2 && anchor_count > 0
}

fn json_object_is_structured_machine_projection(candidate_answer: &str) -> bool {
    let Ok(serde_json::Value::Object(object)) =
        serde_json::from_str::<serde_json::Value>(candidate_answer.trim())
    else {
        return false;
    };
    if object.len() < 2 || object.len() > 24 {
        return false;
    }
    let mut anchor_count = 0usize;
    for (key, value) in &object {
        if !is_machine_projection_key(key) || !json_machine_projection_value_has_payload(value) {
            return false;
        }
        if machine_projection_key_is_anchor(key)
            || json_machine_projection_value_is_structured(value)
        {
            anchor_count += 1;
        }
    }
    anchor_count > 0
}

fn json_machine_projection_value_has_payload(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::String(text) => json_machine_projection_string_has_payload(text),
        serde_json::Value::Array(items) => {
            !items.is_empty() && items.iter().all(json_machine_projection_value_has_payload)
        }
        serde_json::Value::Object(object) => {
            !object.is_empty()
                && object
                    .values()
                    .all(json_machine_projection_value_has_payload)
        }
        serde_json::Value::Bool(_) | serde_json::Value::Number(_) => true,
    }
}

fn json_machine_projection_string_has_payload(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && !trimmed.contains("{{")
        && !matches!(trimmed, "<missing>" | "not_observed" | "null")
}

fn json_machine_projection_value_is_structured(value: &serde_json::Value) -> bool {
    matches!(
        value,
        serde_json::Value::Array(_) | serde_json::Value::Object(_)
    )
}

fn is_machine_projection_key(key: &str) -> bool {
    key.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '[' | ']'))
}

fn machine_projection_key_is_anchor(key: &str) -> bool {
    key.contains('.') || key.contains('[') || key.contains(']') || {
        matches!(
            key,
            "async_cancel_adapter_result"
                | "async_poll_adapter_result"
                | "dry_run"
                | "job_id"
                | "message_key"
                | "model"
                | "model_kind"
                | "output_path"
                | "planned_outputs"
                | "provider"
                | "status"
                | "task_id"
        )
    }
}

fn machine_projection_value_is_structured(value: &str) -> bool {
    value.starts_with('{') || value.starts_with('[')
}

pub(super) fn missing_target_answer_is_grounded_in_latest_error(
    route: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
    gap: &AnswerVerifierOut,
) -> bool {
    if !route.output_contract.requires_content_evidence
        || route.output_contract.delivery_required
        || !missing_gap_allows_negative_path_evidence(gap)
    {
        return false;
    }
    latest_missing_target_answer_mentions_observed_path(journal, candidate_answer)
}

fn latest_missing_target_answer_mentions_observed_path(
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> bool {
    let paths = latest_missing_target_paths(journal);
    !paths.is_empty()
        && paths
            .iter()
            .any(|path| candidate_answer_contains_machine_path(candidate_answer, path))
}

fn missing_gap_allows_negative_path_evidence(gap: &AnswerVerifierOut) -> bool {
    gap.missing_evidence_fields.iter().any(|field| {
        field == "content_excerpt"
            || field == "candidates"
            || field == "path"
            || field.contains("content_excerpt")
            || field.contains("candidates")
    })
}

fn confirmed_missing_file_delivery_can_skip_answer_verifier(
    route: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> bool {
    route.output_contract.delivery_required
        && route.output_contract.response_shape == crate::OutputResponseShape::FileToken
        && !candidate_answer_has_file_delivery_token(candidate_answer)
        && journal_has_confirmed_missing_file_delivery_evidence(journal)
}

fn candidate_answer_has_file_delivery_token(candidate_answer: &str) -> bool {
    candidate_answer
        .lines()
        .any(|line| crate::finalize::parse_delivery_file_token(line.trim()).is_some())
}

fn journal_has_confirmed_missing_file_delivery_evidence(
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    journal
        .step_results
        .iter()
        .rev()
        .filter(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .any(step_has_confirmed_missing_file_delivery_evidence)
}

fn step_has_confirmed_missing_file_delivery_evidence(
    step: &crate::task_journal::TaskJournalStepTrace,
) -> bool {
    step.output_excerpt
        .as_deref()
        .is_some_and(output_has_confirmed_missing_file_delivery_evidence)
        || step
            .error_excerpt
            .as_deref()
            .is_some_and(step_error_is_missing_target)
}

fn output_has_confirmed_missing_file_delivery_evidence(output: &str) -> bool {
    structured_json_values_from_step_output(output)
        .iter()
        .any(value_has_confirmed_missing_file_delivery_evidence)
}

fn value_has_confirmed_missing_file_delivery_evidence(value: &serde_json::Value) -> bool {
    if value.get("exists").and_then(serde_json::Value::as_bool) == Some(false) {
        return true;
    }
    let action = value.get("action").and_then(serde_json::Value::as_str);
    let count = value.get("count").and_then(serde_json::Value::as_u64);
    let has_empty_results = ["results", "matches"].iter().any(|field| {
        value
            .get(field)
            .and_then(serde_json::Value::as_array)
            .is_some_and(Vec::is_empty)
    });
    matches!(action, Some("find_name" | "find_path")) && count == Some(0) && has_empty_results
}

fn latest_missing_target_paths(journal: &crate::task_journal::TaskJournal) -> Vec<String> {
    journal
        .step_results
        .iter()
        .rev()
        .filter(|step| {
            !matches!(
                step.skill.as_str(),
                "respond" | "synthesize_answer" | "think" | "answer_verifier"
            )
        })
        .find_map(|step| {
            let paths = missing_target_paths_from_step_result(step);
            (!paths.is_empty()).then_some(paths)
        })
        .unwrap_or_default()
}

fn missing_target_paths_from_step_result(
    step: &crate::task_journal::TaskJournalStepTrace,
) -> Vec<String> {
    if step.status == crate::executor::StepExecutionStatus::Error {
        return step
            .error_excerpt
            .as_deref()
            .filter(|error| step_error_is_missing_target(error))
            .map(missing_target_paths_from_error)
            .unwrap_or_default();
    }
    if step.status != crate::executor::StepExecutionStatus::Ok {
        return Vec::new();
    }
    step.output_excerpt
        .as_deref()
        .map(missing_target_paths_from_output)
        .unwrap_or_default()
}

fn missing_target_paths_from_error(error: &str) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(path) = error.trim().strip_prefix("__RC_READ_FILE_NOT_FOUND__:") {
        push_non_empty_path(&mut paths, path);
    }
    if let Some(structured) = crate::skills::parse_structured_skill_error(error) {
        if let Some(extra) = structured.extra.as_ref() {
            collect_path_like_strings(extra, &mut paths);
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn missing_target_paths_from_output(output: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output.trim()) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    collect_missing_target_paths_from_json(&value, &mut paths);
    paths.sort();
    paths.dedup();
    paths
}

fn collect_missing_target_paths_from_json(value: &serde_json::Value, paths: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("exists").and_then(serde_json::Value::as_bool) == Some(false) {
                collect_path_like_strings(value, paths);
            }
            for value in map.values() {
                if let Some(text) = value.as_str() {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                        collect_missing_target_paths_from_json(&parsed, paths);
                    }
                }
                collect_missing_target_paths_from_json(value, paths);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_missing_target_paths_from_json(item, paths);
            }
        }
        _ => {}
    }
}

fn collect_path_like_strings(value: &serde_json::Value, paths: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                if matches!(
                    key.as_str(),
                    "path" | "resolved_path" | "target" | "locator" | "root"
                ) {
                    if let Some(path) = value.as_str() {
                        push_non_empty_path(paths, path);
                    }
                }
                collect_path_like_strings(value, paths);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_path_like_strings(item, paths);
            }
        }
        _ => {}
    }
}

fn push_non_empty_path(paths: &mut Vec<String>, path: &str) {
    let path = path.trim();
    if !path.is_empty() {
        paths.push(path.to_string());
    }
}

fn candidate_answer_contains_machine_path(candidate_answer: &str, path: &str) -> bool {
    !path.trim().is_empty() && candidate_answer.contains(path.trim())
}
