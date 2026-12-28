use super::*;

fn step(id: &str, output: &str) -> crate::executor::StepExecutionResult {
    crate::executor::StepExecutionResult {
        step_id: id.to_string(),
        skill: "fixture".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(output.to_string()),
        error: None,
        started_at: 1,
        finished_at: 2,
    }
}

#[test]
fn merge_preserves_each_isolated_read_delta_in_order() {
    let baseline = LoopState::new();
    let mut target = baseline.clone();
    let mut first = baseline.clone();
    first.tool_calls_total = 1;
    first.total_steps_executed = 1;
    first.executed_step_results.push(step("step_1", "first"));
    first
        .successful_action_fingerprints
        .insert("first".to_string(), 1);
    let mut second = baseline.clone();
    second.tool_calls_total = 1;
    second.total_steps_executed = 1;
    second.executed_step_results.push(step("step_2", "second"));
    second
        .successful_action_fingerprints
        .insert("second".to_string(), 1);

    merge_child_read_state(&mut target, &baseline, first);
    merge_child_read_state(&mut target, &baseline, second);

    assert_eq!(target.tool_calls_total, 2);
    assert_eq!(target.total_steps_executed, 2);
    assert_eq!(target.executed_step_results.len(), 2);
    assert_eq!(
        target.executed_step_results[0].output.as_deref(),
        Some("first")
    );
    assert_eq!(
        target.executed_step_results[1].output.as_deref(),
        Some("second")
    );
    assert_eq!(target.successful_action_fingerprints.len(), 2);
}

#[test]
fn read_batch_width_respects_runtime_skill_capacity() {
    assert_eq!(bounded_parallel_read_width(4, 1), 1);
    assert_eq!(bounded_parallel_read_width(4, 2), 2);
    assert_eq!(bounded_parallel_read_width(2, 8), 2);
    assert_eq!(bounded_parallel_read_width(3, 0), 1);
}

#[test]
fn parallel_dispatch_future_keeps_nested_runner_state_off_the_thread_stack() {
    let state = AppState::test_default_with_fixture_provider();
    let task = ClaimedTask {
        claim_attempt: 1,
        task_id: "batch-stack-budget".into(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: "{}".into(),
    };
    let policy = super::super::support::load_agent_loop_guard_policy(&state);
    let mut loop_state = LoopState::new();
    let future = dispatch_independent_read_batch(
        &state,
        &task,
        "inspect",
        "inspect",
        &[],
        &[],
        &mut loop_state,
        &policy,
        &[],
        0,
        None,
    );
    let bytes = std::mem::size_of_val(&future);
    assert!(
        bytes < 128 * 1024,
        "parallel dispatcher future grew to {bytes} bytes"
    );
}

fn read_actions() -> Vec<AgentAction> {
    ["a", "b", "c", "tail"]
        .into_iter()
        .map(|path| AgentAction::CallCapability {
            capability: "batch.read".to_string(),
            args: serde_json::json!({"path": path}),
        })
        .collect()
}

fn waiting_read(index: usize, actions: &[AgentAction]) -> LoopState {
    let AgentAction::CallCapability { capability, args } = &actions[index] else {
        unreachable!()
    };
    let mut child = LoopState::new();
    child.resource_wait_attempts = 3;
    child.resource_wait_replay_action = Some(super::super::ResourceWaitReplayAction {
        tool_or_skill: "batch_fixture".into(),
        action_ref: capability.clone(),
        args: args.clone(),
        continuation_actions: actions[index + 1..].to_vec(),
    });
    child
}

#[test]
fn parallel_wait_skips_successful_siblings_and_preserves_the_unstarted_tail() {
    let actions = read_actions();
    for indices in [vec![0], vec![1], vec![0, 2]] {
        let mut target = LoopState::new();
        target.resource_wait_attempts = 2;
        let mut waits = ReadWaits::default();
        for &idx in &indices {
            waits.record(idx, &mut waiting_read(idx, &actions));
        }
        assert!(waits.install(&mut target, &actions, 3));
        assert_eq!(target.resource_wait_attempts, 3);
        let pending = target.resource_wait_replay_action.unwrap();
        assert_eq!(
            pending.args["path"],
            if indices[0] == 0 { "a" } else { "b" }
        );
        let paths = pending
            .continuation_actions
            .iter()
            .map(|a| match a {
                AgentAction::CallCapability { args, .. } => args["path"].as_str().unwrap(),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            if indices.len() == 1 {
                vec!["tail"]
            } else {
                vec!["c", "tail"]
            }
        );
    }
}

#[test]
fn parallel_wait_rejects_a_partial_binding() {
    let actions = read_actions();
    let mut waits = ReadWaits::default();
    let mut target = LoopState::new();
    waits.record(0, &mut waiting_read(0, &actions));
    waits.record(1, &mut LoopState::new());
    assert!(!waits.install(&mut target, &actions, 3));
    assert!(target.resource_wait_replay_action.is_none());
}

#[cfg(feature = "read-batch-measurements")]
#[path = "parallel_read_measurements_tests.rs"]
mod measurements;

#[path = "parallel_read_recovery_tests.rs"]
mod ordered_recovery;

#[test]
fn parallel_reads_share_structured_evidence_then_move_private_outputs() {
    use claw_core::capability_result::CapabilityResultEnvelope;

    let result = |body: &str| {
        CapabilityResultEnvelope::ok("batch.read", None, serde_json::json!({"output":body}))
    };
    let mut target = LoopState::new();
    target.capability_results.push(result("previous"));
    let old = target.capability_results[0].data["output"]
        .as_str()
        .unwrap()
        .as_ptr();
    let base = target.read_baseline();
    let mut child = base.clone();
    let sibling = base.clone();
    assert_eq!(
        child.capability_results[0].data["output"]
            .as_str()
            .unwrap()
            .as_ptr(),
        old
    );
    let body = "payload".repeat(4096);
    child.capability_results.push(result(&body));
    child.executed_step_results.push(step("step_1", &body));
    child.output_vars.insert("key".into(), body.clone());
    child.last_output = Some(body.clone());
    let evidence = child.capability_results.last().unwrap().data["output"]
        .as_str()
        .unwrap()
        .as_ptr();
    let step_body = child
        .executed_step_results
        .last()
        .unwrap()
        .output
        .as_ref()
        .unwrap()
        .as_ptr();
    let variable = child.output_vars["key"].as_ptr();
    let output = child.last_output.as_ref().unwrap().as_ptr();
    merge_child_read_state(&mut target, &base, child);
    assert_eq!(sibling.capability_results.len(), 1);
    assert_eq!(sibling.capability_results[0].data["output"], "previous");
    drop((base, sibling));
    target.complete_read_batch();
    assert_eq!(target.capability_results.len(), 2);
    assert_eq!(
        target.capability_results[0].data["output"]
            .as_str()
            .unwrap()
            .as_ptr(),
        old
    );
    assert_eq!(
        target.capability_results[1].data["output"]
            .as_str()
            .unwrap()
            .as_ptr(),
        evidence
    );
    assert_eq!(
        target.executed_step_results[0]
            .output
            .as_ref()
            .unwrap()
            .as_ptr(),
        step_body
    );
    assert_eq!(target.output_vars["key"].as_ptr(), variable);
    assert_eq!(target.last_output.unwrap().as_ptr(), output);
}

#[test]
fn changing_pressure_between_chunks_never_skips_or_replays_a_read() {
    use claw_core::host_resources::ResourcePressureState::*;
    let inputs = [
        (Normal, 3),
        (Compact, 6),
        (Constrained, 5),
        (Critical, 0),
        (Normal, 8),
    ];
    let mut next = 0;
    let mut ids = Vec::new();
    let mut widths = Vec::new();
    for (pressure, permits) in inputs {
        let width = next_read_width(13 - next, permits, pressure);
        widths.push(width);
        ids.extend(next..next + width);
        next += width;
    }
    assert_eq!(widths, [3, 3, 1, 1, 5]);
    assert_eq!(ids, (0..13).collect::<Vec<_>>());
    assert_eq!(next_read_width(0, 4, Normal), 0);
    assert_eq!(next_read_width(8, 0, Critical), 1);
    assert_eq!(next_read_width(9, 5, Compact), 3);
}
