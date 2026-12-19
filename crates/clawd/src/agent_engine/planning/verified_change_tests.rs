use super::*;

#[test]
fn verified_change_handoff_needs_current_success_and_a_prior_edit() {
    let mut state = LoopState::new();
    let step = |id: &str, skill: &str, output: &str| crate::executor::StepExecutionResult {
        step_id: id.into(),
        skill: skill.into(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(output.into()),
        error: None,
        started_at: 0,
        finished_at: 0,
    };
    state.executed_step_results.push(step(
        "step_2",
        "run_cmd",
        r#"{"command":"python3 -m unittest","exit_code":0}"#,
    ));
    let mut entry = crate::agent_engine::attempt_ledger::AttemptLedgerEntry::default();
    entry.execution_step_id = Some("step_2".into());
    entry.status = "ok".into();
    entry.exit_code = Some(0);
    state.attempt_ledger_entries.push(entry);
    assert!(verified_change_handoff(&state).is_none());
    state.executed_step_results.insert(0,step("step_1","fs_basic",r#"{"extra":{"action":"write_text","path":"src/lib.rs","resolved_path":"/workspace/src/lib.rs"}}"#));
    assert_eq!(
        verified_change_handoff(&state).unwrap()["next_step"],
        "summarize"
    );
    state.attempt_ledger_entries[0].exit_code = Some(1);
    assert!(verified_change_handoff(&state).is_none());
    state.attempt_ledger_entries[0].exit_code = Some(0);
    state.pending_user_input_required = true;
    assert!(verified_change_handoff(&state).is_none());
    state.pending_user_input_required = false;
    state.executed_step_results.push(step(
        "step_3",
        "fs_basic",
        r#"{"extra":{"action":"write_text","path":"src/lib.rs"}}"#,
    ));
    assert!(verified_change_handoff(&state).is_none());
}
