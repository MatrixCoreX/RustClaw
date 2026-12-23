use super::*;
const TEMPLATE: &str =
    include_str!("../../../../../prompts/layers/overlays/native_turn_context.md");

#[test]
fn projection_keeps_inputs_and_recovers_contracts_on_later_turns() {
    let mut sections = Sections {
        observations: false,
        child_contract: false,
        materialized: false,
        handoff: false,
    };
    let first = sections.project(TEMPLATE);
    assert!(first.len() + 2500 < TEMPLATE.len());
    for field in [
        "__USER_REQUEST__",
        "__LAST_ROUND_OUTPUT__",
        "__ATTEMPT_LEDGER__",
        "__GOAL__",
        "__HISTORY_COMPACT__",
    ] {
        assert!(first.contains(field));
    }
    assert!(!first.contains("completed_action_result_reused"));
    assert!(!first.contains("child_result_contract_v1"));
    sections.observations = true;
    sections.child_contract = true;
    sections.handoff = true;
    let restored = sections.project(TEMPLATE);
    assert!(restored.contains("completed_action_result_reused"));
    assert!(restored.contains("child_result_contract_v1"));
    assert!(restored.contains("verified_change_handoff_v1"));
    let incomplete = "keep <!-- context:materialized -->everything";
    assert_eq!(sections.project(incomplete), incomplete);
}
