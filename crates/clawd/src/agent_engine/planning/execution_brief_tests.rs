use super::*;
#[test]
fn same_conversation_failed_delivery_only_and_no_user_text_disclosure() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE auth_keys(user_key,principal_id,enabled);
 CREATE TABLE tasks(task_id,principal_id,user_key,channel,chat_id,user_id,external_user_id,external_chat_id,kind,status,created_at,payload_json,result_json);
 CREATE TABLE channel_terminal_delivery_outbox(task_id,state);
 INSERT INTO auth_keys VALUES('k','p',1);
 INSERT INTO tasks VALUES('130e3f1c-aa91-4bb5-b954-8f0a1de83b92','p','k','wechat',1,2,'x','y','ask','succeeded',101,'{\"conversation_id\":\"shared\",\"text\":\"private_input\"}','{\"artifacts\":[{\"id\":\"a_one\",\"artifact_ref\":\"artifact:task/130e3f1c-aa91-4bb5-b954-8f0a1de83b92/a_one\",\"size_bytes\":5}]}');
 INSERT INTO tasks SELECT 'new',principal_id,user_key,channel,chat_id,user_id,external_user_id,external_chat_id,kind,'running',201,payload_json,NULL FROM tasks;
 INSERT INTO channel_terminal_delivery_outbox SELECT task_id,'failed' FROM tasks WHERE status='succeeded';").unwrap();
    let hint = recent_delivery(&db, "new", "k", 202).unwrap().unwrap();
    assert_eq!(hint["size_bytes"], 5);
    assert!(!hint.to_string().contains("private_input"));
    assert!(recent_delivery(&db, "new", "foreign", 202)
        .unwrap()
        .is_none());
    assert!(recent_delivery(&db, "new", "k", 4000).unwrap().is_none());
    db.execute(
        "UPDATE tasks SET external_user_id='other' WHERE task_id='new'",
        [],
    )
    .unwrap();
    assert!(recent_delivery(&db, "new", "k", 202).unwrap().is_none());
}
#[test]
fn plan_progress_excludes_finished_steps_and_untrusted_titles() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE task_plans(task_id,plan_revision,plan_json); INSERT INTO task_plans VALUES('a',3,'[{\"step_id\":\"s1\",\"status\":\"completed\"},{\"step_id\":\"s2\",\"status\":\"in_progress\",\"title\":\"private\"}]');").unwrap();
    let p = plan_state(&db, "a").unwrap();
    assert_eq!(p["open_ids"], json!(["s2"]));
    assert_eq!(p["plan_revision"], 3);
    assert!(!p.to_string().contains("private"));
    assert_eq!(plan_state(&db, "b").unwrap()["exists"], false);
}
#[test]
fn repeated_blockers_signal_change_and_preserve_successes() {
    let mut state = LoopState::new();
    for (id, status) in [("1", "ok"), ("2", "error"), ("3", "error")] {
        state.attempt_ledger_entries.push(
            super::super::super::attempt_ledger::AttemptLedgerEntry {
                attempt_id: id.into(),
                status: status.into(),
                action_ref: "read".into(),
                ..Default::default()
            },
        );
    }
    let report = execution_progress(&state);
    assert_eq!(report["successful_attempts"], json!(["1"]));
    assert_eq!(report["recovery"]["change_approach"], true);
    assert_eq!(report["recovery"]["same_failure_count"], 2);
}

#[test]
fn contract_repair_window_is_bounded_even_without_a_budget_slice() {
    let mut state = LoopState::new();
    state.task_budget_slice = None;
    let progress = super::super::NativeRepairProgress::from_loop_state(&state);
    assert_eq!(progress.max_repair_calls, 3);
}

#[test]
fn different_arguments_and_changed_missing_evidence_are_distinct_recovery_attempts() {
    let mut state = LoopState::new();
    for (id, arg, missing) in [("1", "a", "x"), ("2", "b", "x"), ("3", "b", "y")] {
        state.attempt_ledger_entries.push(
            super::super::super::attempt_ledger::AttemptLedgerEntry {
                attempt_id: id.into(),
                status: "error".into(),
                action_ref: "read".into(),
                args_fingerprint: arg.into(),
                retry_allowed: true,
                missing_evidence: vec![missing.into()],
                ..Default::default()
            },
        );
        let report = execution_progress(&state);
        assert_eq!(report["recovery"]["same_failure_count"], 1);
        assert_eq!(report["recovery"]["change_approach"], false);
    }
}

#[test]
fn workload_follows_structured_work_and_recovers_after_a_correction() {
    let mut runtime = LoopState::new();
    let mut request = claw_core::model_turn::ModelTurnRequest::text("fixture");
    let plan = json!({"open_count":2});
    assert_eq!(Workload::assess(&runtime, None, false), Workload::Routine);
    assert_eq!(Workload::assess(&runtime, None, true), Workload::Analysis);
    assert_eq!(
        Workload::assess(&runtime, Some(&plan), false),
        Workload::Coordination
    );
    runtime.execution_recipe.validation_required = true;
    assert_eq!(
        Workload::assess(&runtime, None, false),
        Workload::Coordination
    );
    runtime.execution_recipe.saw_validation = true;
    runtime.consecutive_no_progress = 1;
    let repair = Workload::assess(&runtime, Some(&plan), false);
    assert_eq!(repair, Workload::Correction);
    repair.stamp(&mut request);
    assert_eq!(request.metadata["planner_effort_v1"], "high");
    runtime.consecutive_no_progress = 0;
    runtime.round_no = 3;
    runtime.has_recoverable_failure_context = true;
    runtime
        .attempt_ledger_entries
        .push(super::super::super::attempt_ledger::AttemptLedgerEntry {
            status: "ok".into(),
            ..Default::default()
        });
    let resumed = Workload::assess(&runtime, None, false);
    resumed.stamp(&mut request);
    assert_eq!(request.metadata["planner_effort_v1"], "medium");
}

#[test]
fn alternating_failures_request_a_change_until_a_matching_success() {
    let mut state = LoopState::new();
    for (id, action, status, count) in [
        ("1", "a", "error", 1),
        ("2", "b", "error", 1),
        ("3", "a", "error", 2),
        ("4", "a", "ok", 0),
        ("5", "a", "error", 1),
    ] {
        state.attempt_ledger_entries.push(
            super::super::super::attempt_ledger::AttemptLedgerEntry {
                attempt_id: id.into(),
                action_ref: action.into(),
                args_fingerprint: "args".into(),
                status: status.into(),
                retry_allowed: true,
                ..Default::default()
            },
        );
        let summary = execution_progress(&state);
        if count == 0 {
            assert!(summary.get("recovery").is_none());
        } else {
            assert_eq!(summary["recovery"]["same_failure_count"], count);
            assert_eq!(summary["recovery"]["avoid_unchanged_repeat"], count > 1);
            assert_eq!(summary["recovery"]["allowed_by_receipt"], true);
        }
    }
}
