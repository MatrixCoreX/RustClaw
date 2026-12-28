use super::*;
use crate::agent_engine::checkpoint_resume_state::{
    build_checkpoint_resume_state, restore_checkpoint_resume_state, AgentCheckpointStage,
};

fn actions_with_tail() -> Vec<AgentAction> {
    let mut actions = read_actions();
    actions.insert(
        3,
        AgentAction::CallCapability {
            capability: "batch.read".into(),
            args: serde_json::json!({"path":"d"}),
        },
    );
    actions
}

#[tokio::test]
async fn reverse_completion_resumes_only_rejected_slots_then_unstarted_tail() {
    let actions = actions_with_tail();
    let mut target = LoopState::new();
    target.history_compact.push("history".into());
    let base = target.read_baseline();
    let gates: Vec<_> = (0..4)
        .map(|i| tokio::sync::Semaphore::new(usize::from(i == 3)))
        .collect();
    let calls = std::cell::RefCell::new(Vec::new());
    let finished = std::cell::RefCell::new(Vec::new());
    let futures = (0..4).map(|idx| {
        let calls = &calls;
        let gates = &gates;
        let actions = &actions;
        let finished = &finished;
        let mut branch = base.clone();
        async move {
            gates[idx].acquire().await.unwrap().forget();
            assert_eq!(branch.history_compact.len(), 1);
            finished.borrow_mut().push(idx);
            if idx > 0 {
                gates[idx - 1].add_permits(1);
            }
            if idx % 2 == 0 {
                let wait = waiting_read(idx, actions);
                branch.resource_wait_replay_action = wait.resource_wait_replay_action;
                branch.resource_wait_attempts = wait.resource_wait_attempts;
            } else {
                let AgentAction::CallCapability { args, .. } = &actions[idx] else {
                    unreachable!()
                };
                calls
                    .borrow_mut()
                    .push(args["path"].as_str().unwrap().to_owned());
                branch.history_compact.push(format!("read-{idx}"));
                branch.capability_results.push(
                    claw_core::capability_result::CapabilityResultEnvelope::ok(
                        "batch.read",
                        None,
                        args.clone(),
                    ),
                );
                branch
                    .executed_step_results
                    .push(step(&format!("read-{idx}"), "ok"));
                branch.tool_calls_total += 1;
                branch.total_steps_executed += 1;
            }
            branch
        }
    });
    let results = join_all(futures).await;
    assert_eq!(finished.into_inner(), [3, 2, 1, 0]);
    assert_eq!(*calls.borrow(), ["d", "b"]);
    let mut waits = ReadWaits::default();
    for (idx, mut child) in results.into_iter().enumerate() {
        if child.resource_wait_replay_action.is_some() {
            waits.record(idx, &mut child);
        }
        merge_child_read_state(&mut target, &base, child);
    }
    drop(base);
    target.complete_read_batch();
    assert!(waits.install_if_clear(
        &mut target,
        &actions,
        4,
        None,
        "independent_read_batch_observed"
    ));
    assert_eq!(target.tool_calls_total, 2);
    assert_eq!(target.total_steps_executed, 2);
    assert_eq!(target.resource_wait_attempts, 3);
    assert_eq!(&target.history_compact[..], ["history", "read-1", "read-3"]);
    target.task_checkpoint = Some(serde_json::json!({
        "schema_version": 1, "checkpoint_id": "ordered", "boundary_context": {},
        "budget": {"round": 1, "step": 2, "llm_calls": 1, "tool_calls": 2, "elapsed_ms": 1},
        "resume_entrypoint": "next_planner_round"
    }));
    crate::agent_engine::support::refresh_agent_loop_checkpoint_snapshot(&mut target);
    let checkpoint = serde_json::from_value(target.task_checkpoint.take().unwrap()).unwrap();
    let mut seeded = LoopState::new();
    crate::agent_engine::seed_loop_state_from_task_checkpoint(&mut seeded, &checkpoint);
    let paths = seeded
        .capability_results
        .iter()
        .map(|entry| entry.data["path"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(paths, ["b", "d"]);
    assert_eq!(seeded.tool_calls_total, 2);
    assert_eq!(seeded.total_steps_executed, 2);

    let saved = build_checkpoint_resume_state(&target, AgentCheckpointStage::ToolExecution);
    let mut restored = LoopState::new();
    restore_checkpoint_resume_state(
        &mut restored,
        &serde_json::json!({"agent_loop_resume_state":saved}),
    );
    assert_eq!(&restored.history_compact[..], &target.history_compact[..]);
    let replay = target.resource_wait_replay_action.unwrap();
    let pool = crate::db_init::test_pool();
    pool.get()
        .unwrap()
        .execute_batch(
            "CREATE TABLE tasks(task_id TEXT PRIMARY KEY, status TEXT);
       INSERT INTO tasks VALUES('batch','running');",
        )
        .unwrap();
    let binding = serde_json::json!({"registry_generation":5,"skill_name":replay.tool_or_skill});
    crate::repo::replace_current_task_checkpoint_action(
        &pool,
        "batch",
        "wait",
        &replay.tool_or_skill,
        &replay.action_ref,
        &replay.args,
        None,
        Some(&serde_json::to_value(&replay.continuation_actions).unwrap()),
        Some(&binding),
        None,
        7,
        3,
    )
    .unwrap();
    drop(replay);
    let stored = crate::repo::load_task_checkpoint_action(&pool, "batch", "wait")
        .unwrap()
        .unwrap();
    assert_eq!(stored.execution_binding, Some(binding));
    assert_eq!(
        (stored.instruction_revision, stored.execution_epoch),
        (7, 3)
    );
    assert_eq!(restored.resource_wait_attempts, 3);
    assert_eq!(restored.executed_step_results.len(), 2);
    let plan = crate::agent_engine::checkpoint_action_plan(
        &stored.tool_or_skill,
        &stored.action_ref,
        stored.args,
        restored.executed_step_results.len(),
        None,
        serde_json::from_value(stored.continuation_actions.unwrap()).unwrap(),
    );
    for step in plan.steps {
        let Some(AgentAction::CallCapability { args, capability }) = step.to_agent_action() else {
            panic!("unexpected action")
        };
        assert_eq!(capability, "batch.read");
        calls
            .borrow_mut()
            .push(args["path"].as_str().unwrap().to_owned());
    }
    assert_eq!(calls.into_inner(), ["d", "b", "a", "c", "tail"]);
}

#[test]
fn retries_cannot_replace_a_cancellation_or_approval() {
    let actions = actions_with_tail();
    for (reason, error, pending) in [
        ("approval_required", None, false),
        ("cancelled", None, false),
        ("independent_read_batch_observed", Some("cancelled"), false),
        ("independent_read_batch_observed", None, true),
    ] {
        let mut target = LoopState::new();
        target.pending_user_input_required = pending;
        let mut waits = ReadWaits::default();
        waits.record(0, &mut waiting_read(0, &actions));
        assert!(!waits.install_if_clear(&mut target, &actions, 4, error, reason));
        assert!(target.resource_wait_replay_action.is_none());
        assert_eq!(target.resource_wait_attempts, 0);
    }
}
