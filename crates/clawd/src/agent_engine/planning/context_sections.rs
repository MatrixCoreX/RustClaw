//! Project trusted template sections before substituting any user or tool data.
//! Unknown markers and malformed pairs retain their contents.
use super::LoopState;
use crate::turn_boundary_envelope::{TurnBoundaryEnvelope, TurnInputMaterialization};

// Preserve the full request. Only an exact duplicate in the trusted
// two-section layout may be replaced, before any template substitution.
pub(super) fn project_goal<'a>(template: &str, request: &str, goal: &'a str) -> &'a str {
    const REFERENCE: &str = "Same as CURRENT_USER_REQUEST.";
    if goal.len() <= REFERENCE.len() * 4 || goal != request {
        return goal;
    }
    if template.contains("### CURRENT_USER_REQUEST\n__USER_REQUEST__")
        && template.contains("### CURRENT_GOAL\n__GOAL__")
    {
        return REFERENCE;
    }
    if template.contains("\nGoal/context:\n__GOAL__\n")
        && (template.contains("\nUser request:\n__USER_REQUEST__\n")
            || template.contains("\nOriginal user request:\n__USER_REQUEST__\n"))
    {
        return "Same as the user request below.";
    }
    goal
}

pub(super) struct Sections {
    observations: bool,
    child_contract: bool,
    materialized: bool,
    handoff: bool,
    delegated: bool,
}

impl Sections {
    pub(super) fn new(
        state: &LoopState,
        envelope: Option<&TurnBoundaryEnvelope>,
        child_contract: bool,
        handoff: bool,
    ) -> Self {
        Self {
            observations: state.round_no > 1
                || state.last_output.is_some()
                // Boot diagnostics and initial context inventories alone do not
                // need the instructions for recovering prior execution evidence.
                || state.task_observations.iter().any(|item| {
                    item.get("error_code").is_some()
                        || item.get("model_feedback").is_some()
                        || item.get("recovery_action").is_some()
                        || item.get("side_effect_applied").is_some()
                })
                || !state.attempt_ledger_entries.is_empty()
                || !state.executed_step_results.is_empty()
                || !state.capability_results.is_empty()
                || !state.round_traces.is_empty()
                // The first bound input has revision one even before any
                // action. Only a later revision can represent an amendment.
                || state.conversation_input_revision > 1,
            child_contract,
            materialized: !envelope.is_some_and(|e| {
                e.input_materialization == TurnInputMaterialization::RawText
                    && e.attachment_refs.is_empty()
            }),
            handoff,
            delegated: state
                .task_observations
                .iter()
                .any(|o| o["owner_layer"] == "subagent_runtime"),
        }
    }

    pub(super) fn project(&self, template: &str) -> String {
        let mut result = template.to_owned();
        for (tag, include) in [
            ("observations", self.observations),
            ("ledger_help", self.observations),
            ("execution_review", self.observations),
            // A new unobserved turn cannot cite a completed result or repair
            // a prior plan. Retain the rules for children and handoffs too.
            (
                "observed_fields_help",
                self.observations || self.child_contract || self.handoff || self.delegated,
            ),
            (
                "plan_update_help",
                self.observations || self.child_contract || self.handoff || self.delegated,
            ),
            ("delegated_results", self.delegated || self.handoff),
            ("child_contract", self.child_contract),
            ("materialized", self.materialized),
            ("handoff", self.handoff),
        ] {
            let begin = format!("<!-- context:{tag} -->");
            let end = format!("<!-- /context:{tag} -->");
            if result.matches(&begin).count() != 1 || result.matches(&end).count() != 1 {
                continue;
            }
            if let Some((prefix, after)) = result.split_once(&begin) {
                if let Some((body, suffix)) = after.split_once(&end) {
                    let content = if include { body } else { "" };
                    result = format!("{prefix}{content}{suffix}");
                }
            }
        }
        result
    }
}

#[cfg(test)]
#[path = "context_sections_tests.rs"]
mod tests;

// Only host-produced, current-revision diagnostics can populate this prompt.
// Do not forward a rejected call, tool output, or any raw error prose.
pub(super) fn append_scope_repair(prompt: &mut String, state: &LoopState) {
    let Some(step) = state.executed_step_results.last() else {
        return;
    };
    if step.skill != crate::agent_engine::skill_execution::SUBAGENT_SKILL || step.is_ok() {
        return;
    }
    let Some(record) = step
        .output
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
    else {
        return;
    };
    if record["owner_layer"] != "subagent_runtime"
        || record["error_code"]
            != super::super::subagent_runtime::SUBAGENT_STOP_SIGNAL_INVALID_ARGUMENT_CONSTRAINTS
        || record["failure_phase"] != "pre_dispatch"
        || record["input_revision"].as_u64() != Some(state.conversation_input_revision)
        || record["provider_called"] != false
        || record["side_effect_applied"] != false
    {
        return;
    }
    let hints: Vec<_> = record["field_issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["reason"] == "enum_value_incompatible_with_capability_type"
                || item["reason"] == "expected_numeric_keyword"
        })
        .take(16)
        .map(|item| {
            let mut hint =
                serde_json::json!({"path":item["path"],"expected_type":item["expected_type"]});
            if item["reason"] == "expected_numeric_keyword" {
                if let Some(number) = item.get("suggested_value").and_then(|v| v.as_i64()) {
                    hint["suggested_value"] = number.into();
                }
            } else if let Some(values) = item.get("suggested_enum") {
                hint["suggested_enum"] = values.clone();
            }
            hint
        })
        .collect();
    if !hints.is_empty() {
        let data =
            serde_json::json!({"repeat_identical_request":false,"field_issues":hints}).to_string();
        if data.len() <= 8192 {
            prompt.push_str(&format!("\n\nchild_scope_repair_v1={data}"));
        }
    }
}
