//! Bound consecutive pre-dispatch type failures. Never count unrelated steps,
//! changed diagnostics, or a previous instruction revision against a repair.
use super::{LoopState, Value};

pub(super) fn exhausted(state: &LoopState, issues: &[Value]) -> bool {
    if !issues
        .iter()
        .any(|i| i["reason"] == "enum_value_incompatible_with_capability_type")
    {
        return false;
    }
    repeated(
        state,
        issues,
        super::super::SUBAGENT_STOP_SIGNAL_INVALID_ARGUMENT_CONSTRAINTS,
    )
}

pub(super) fn repeated(state: &LoopState, issues: &[Value], code: &str) -> bool {
    let mut failures = state.executed_step_results.iter().rev();
    (0..2).all(|_| {
        let Some(step) = failures.next() else {
            return false;
        };
        if step.skill != crate::agent_engine::skill_execution::SUBAGENT_SKILL || step.is_ok() {
            return false;
        }
        let Some(previous) = step
            .output
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        else {
            return false;
        };
        previous["owner_layer"] == "subagent_runtime"
            && previous["error_code"] == code
            && previous["failure_phase"] == "pre_dispatch"
            && previous["input_revision"].as_u64() == Some(state.conversation_input_revision)
            && previous["field_issues"].as_array().map(Vec::as_slice) == Some(issues)
    })
}

#[test]
fn repeated_type_rejection_stops_only_after_two_failed_steps_in_the_same_revision() {
    use serde_json::json;
    let mut state = LoopState::new();
    let issues = [json!({"path":"/children/0/a/enum",
        "reason":"enum_value_incompatible_with_capability_type","suggested_enum":[1]})];
    for i in 0..2 {
        assert!(!exhausted(&state, &issues));
        state
            .executed_step_results
            .push(crate::executor::StepExecutionResult {
                step_id: format!("step_{i}"),
                skill: crate::agent_engine::skill_execution::SUBAGENT_SKILL.into(),
                status: crate::executor::StepExecutionStatus::Error,
                output: Some(
                    json!({"owner_layer":"subagent_runtime","failure_phase":"pre_dispatch",
                "error_code":"subagent_argument_constraints_invalid","field_issues":issues,
                "input_revision":state.conversation_input_revision})
                    .to_string(),
                ),
                error: None,
                started_at: 0,
                finished_at: 0,
            });
    }
    assert!(exhausted(&state, &issues));
    assert!(!exhausted(
        &state,
        &[json!({"reason":"enum_value_incompatible_with_capability_type","suggested_enum":[2]})]
    ));
    state.conversation_input_revision += 1;
    assert!(!exhausted(&state, &issues));
    state.conversation_input_revision -= 1;
    state.executed_step_results.last_mut().unwrap().status =
        crate::executor::StepExecutionStatus::Ok;
    assert!(!exhausted(&state, &issues));
}
