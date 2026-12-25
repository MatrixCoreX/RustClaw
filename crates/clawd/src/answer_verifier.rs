use std::collections::BTreeSet;

use crate::{AppState, ClaimedTask};
use serde::Deserialize;

const ANSWER_VERIFIER_PROMPT_LOGICAL_PATH: &str = "prompts/answer_verifier_prompt.md";
#[path = "answer_verifier_control_envelope.rs"]
mod answer_verifier_control_envelope;
#[path = "answer_verifier_delivery_exact.rs"]
mod answer_verifier_delivery_exact;
#[path = "answer_verifier_evidence_policy.rs"]
mod answer_verifier_evidence_policy;
#[path = "answer_verifier_runtime.rs"]
mod answer_verifier_runtime;
#[path = "answer_verifier_scalar.rs"]
mod answer_verifier_scalar;

use answer_verifier_delivery_exact::*;
use answer_verifier_evidence_policy::*;
#[cfg(test)]
pub(crate) use answer_verifier_runtime::local_missing_evidence_verifier_gap;
use answer_verifier_runtime::*;
pub(crate) use answer_verifier_runtime::child_result_evidence::{
    attach_child_output_contract, retry_preserves_child_contract,
};
pub(crate) use answer_verifier_runtime::{
    bounded_retry_evidence, post_write_content_evidence_missing_before_verifier, repair_sources,
    verify_answer_observe_only, ANSWER_VERIFIER_RETRY_TRACE_MAX_BYTES,
};
use answer_verifier_scalar::*;
#[path = "answer_verification.rs"]
mod answer_verification;
pub(crate) use answer_verification::{
    AnswerVerificationOutcome, AnswerVerificationRecord, AnswerVerificationStatus,
};
#[path = "answer_verification_recovery.rs"]
mod answer_verification_recovery;
pub(crate) use answer_verification_recovery::checkpoint_unavailable_verification;

#[derive(Debug, Clone)]
pub(crate) struct AnswerContract {
    pub(crate) request_text: String,
    pub(crate) output_contract: crate::IntentOutputContract,
}

impl AnswerContract {
    pub(crate) fn new(
        request_text: impl Into<String>,
        output_contract: crate::IntentOutputContract,
    ) -> Self {
        Self {
            request_text: request_text.into(),
            output_contract,
        }
    }

    pub(crate) fn output_contract_is_unclassified(&self) -> bool {
        self.output_contract.does_not_request_exact_command_output()
    }

    pub(crate) fn effective_output_contract(&self) -> crate::IntentOutputContract {
        self.output_contract.clone()
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub(crate) struct AnswerVerifierOut {
    #[serde(default)]
    pub(crate) pass: bool,
    #[serde(default)]
    pub(crate) missing_evidence_fields: Vec<String>,
    #[serde(default)]
    pub(crate) answer_incomplete_reason: String,
    #[serde(default)]
    pub(crate) should_retry: bool,
    #[serde(default)]
    pub(crate) retry_instruction: String,
    #[serde(default)]
    pub(crate) confidence: f64,
}

impl AnswerVerifierOut {
    pub(crate) fn normalized(mut self) -> Self {
        self.confidence = self.confidence.clamp(0.0, 1.0);
        self.missing_evidence_fields = self
            .missing_evidence_fields
            .into_iter()
            .map(|field| field.trim().to_string())
            .filter(|field| !field.is_empty())
            .collect();
        self.retry_instruction = self.retry_instruction.trim().to_string();
        self.answer_incomplete_reason = self.answer_incomplete_reason.trim().to_string();
        self
    }

    pub(crate) fn high_confidence_gap(&self) -> bool {
        !self.pass && self.should_retry && self.confidence >= 0.55
    }

    pub(crate) fn exact_user_literal_retry_candidate(&self) -> Option<String> {
        const MAX_EXACT_LITERAL_CHARS: usize = 4_096;

        if !self.high_confidence_gap()
            || self.missing_evidence_fields.as_slice() != ["output_format"]
        {
            return None;
        }
        let envelope = serde_json::from_str::<serde_json::Value>(&self.retry_instruction).ok()?;
        let object = envelope.as_object()?;
        if object.len() != 3
            || object
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
                != Some(1)
            || object
                .get("repair_kind")
                .and_then(serde_json::Value::as_str)
                != Some("exact_user_literal")
        {
            return None;
        }
        let candidate = object
            .get("required_exact_answer")
            .and_then(serde_json::Value::as_str)?;
        if candidate.is_empty()
            || candidate != candidate.trim()
            || candidate.chars().count() > MAX_EXACT_LITERAL_CHARS
            || candidate.chars().any(char::is_control)
        {
            return None;
        }
        Some(candidate.to_string())
    }
}

pub(crate) fn should_verify_answer(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    answer_text: &str,
) -> bool {
    let candidate = answer_text.trim();
    if candidate.is_empty() {
        return false;
    }
    if matches!(
        journal.final_status,
        Some(crate::task_journal::TaskJournalFinalStatus::Clarify)
    ) {
        return false;
    }
    if finalizer_terminal_blocker_can_skip_answer_verifier(route_result, journal) {
        return false;
    }
    if terminal_answer_only_can_skip_answer_verifier(route_result, journal) {
        return false;
    }
    if structured_machine_projection_can_skip_answer_verifier(route_result, journal, candidate) {
        return false;
    }
    evidence_policy_requires_observation(route_result)
        || !journal.step_results.is_empty()
        || route_result.output_contract.requests_exact_command_output()
}

fn terminal_answer_has_no_tool_observations(journal: &crate::task_journal::TaskJournal) -> bool {
    journal.step_results.iter().all(|step| {
        matches!(step.skill.as_str(), "respond" | "synthesize_answer")
            && step.status == crate::executor::StepExecutionStatus::Ok
            && step.error_excerpt.is_none()
    })
}

fn evidence_policy_requires_observation(route_result: &AnswerContract) -> bool {
    route_result.output_contract.requires_content_evidence
        || route_result.output_contract.delivery_required
        || !route_result
            .output_contract
            .selection
            .output_field_labels
            .is_empty()
        || !crate::evidence_policy::required_evidence_fields_for_output_contract(
            &route_result.output_contract,
        )
        .is_empty()
}

fn terminal_answer_only_can_skip_answer_verifier(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
) -> bool {
    journal.capability_results.is_empty()
        && !evidence_policy_requires_observation(route_result)
        && !route_result.output_contract.requests_exact_command_output()
        && route_result.output_contract.locator_kind == crate::OutputLocatorKind::None
        && route_result.output_contract.locator_hint.trim().is_empty()
        && terminal_answer_has_no_tool_observations(journal)
}

pub(crate) fn structurally_satisfies_answer_contract(
    route_result: &AnswerContract,
    journal: &crate::task_journal::TaskJournal,
    candidate_answer: &str,
) -> bool {
    if let Some(shape) = crate::evidence_policy::final_answer_shape_for_output_contract(
        &route_result.output_contract,
    ) {
        if shape.class() == crate::evidence_policy::FinalAnswerShapeClass::ScalarValue {
            return evidence_policy_scalar_answer_is_grounded_in_successful_observation(
                route_result,
                journal,
                candidate_answer,
            );
        }
        if shape.class() == crate::evidence_policy::FinalAnswerShapeClass::StrictList {
            return evidence_policy_strict_list_answer_is_grounded_in_successful_observation(
                route_result,
                journal,
                candidate_answer,
            );
        }
        if shape.class() == crate::evidence_policy::FinalAnswerShapeClass::SinglePath {
            return evidence_policy_single_path_answer_is_grounded_in_successful_observation(
                route_result,
                journal,
                candidate_answer,
            );
        }
        if shape.class() == crate::evidence_policy::FinalAnswerShapeClass::DeliveryArtifact {
            return evidence_policy_delivery_artifact_answer_is_grounded_in_successful_observation(
                route_result,
                journal,
                candidate_answer,
            );
        }
    }
    if route_requires_single_file_delivery(route_result)
        && candidate_answer_has_grounded_existing_file_token(journal, candidate_answer)
    {
        return true;
    }
    if exact_bounded_read_answer_is_exact_successful_observation(
        route_result,
        journal,
        candidate_answer,
    ) {
        return true;
    }
    if exact_observation_answer_is_exact_successful_observation(
        route_result,
        journal,
        candidate_answer,
    ) {
        return true;
    }
    scalar_answer_is_grounded_in_successful_observation(route_result, journal, candidate_answer)
}

#[cfg(test)]
#[path = "answer_verifier_tests.rs"]
mod tests;
