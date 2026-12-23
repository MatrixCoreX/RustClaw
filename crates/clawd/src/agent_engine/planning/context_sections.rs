//! Project trusted template sections before substituting any user or tool data.
//! Unknown markers and malformed pairs retain their contents.
use super::LoopState;
use crate::turn_boundary_envelope::{TurnBoundaryEnvelope, TurnInputMaterialization};

pub(super) struct Sections {
    observations: bool,
    child_contract: bool,
    materialized: bool,
    handoff: bool,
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
                || !state.task_observations.is_empty()
                || !state.attempt_ledger_entries.is_empty()
                || !state.executed_step_results.is_empty()
                || !state.capability_results.is_empty()
                || !state.round_traces.is_empty()
                || state.conversation_input_revision > 0,
            child_contract,
            materialized: !envelope.is_some_and(|e| {
                e.input_materialization == TurnInputMaterialization::RawText
                    && e.attachment_refs.is_empty()
            }),
            handoff,
        }
    }

    pub(super) fn project(&self, template: &str) -> String {
        let mut result = template.to_owned();
        for (tag, include) in [
            ("observations", self.observations),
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
