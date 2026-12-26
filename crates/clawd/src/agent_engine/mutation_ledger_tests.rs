use super::{
    automatic_reconciliation_projection, complete_mutation_execution,
    load_task_mutation_reconciliation_directive, prepare_mutation_execution,
    record_completed_without_replay, safe_mutation_outcome_projection,
    settle_verified_not_applied_mutation, MutationExecutionGuard,
};

fn task_fixture() -> crate::ClaimedTask {
    crate::ClaimedTask {
        claim_attempt: 1,
        task_id: "task-mutation-policy".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "ui".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

fn insert_active_task_claim(state: &crate::AppState, task: &crate::ClaimedTask) {
    let db = state.core.db.get().expect("test db");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tasks (
            task_id TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL,
            result_json TEXT,
            updated_at INTEGER NOT NULL,
            lease_owner TEXT,
            claim_attempt INTEGER NOT NULL DEFAULT 0
        );",
    )
    .expect("create task progress table");
    crate::ensure_task_lease_schema(&db).expect("upgrade task lease schema");
    db.execute(
        "INSERT OR REPLACE INTO tasks (
            task_id, status, result_json, updated_at, lease_owner, claim_attempt
         ) VALUES (?1, 'running', NULL, 0, ?2, ?3)",
        rusqlite::params![
            task.task_id,
            state.worker.worker_id.as_str(),
            task.claim_attempt
        ],
    )
    .expect("insert active task claim");
}

#[test]
fn observation_does_not_create_mutation_ledger_entry() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let outcome = prepare_mutation_execution(
        &state,
        &task_fixture(),
        "fs_basic",
        &serde_json::json!({"action": "read_text_range", "path": "README.md"}),
        "skill:fs_basic:read",
        crate::execution_recipe::ActionEffect::observe(),
    )
    .expect("prepare observation");
    assert!(matches!(outcome, MutationExecutionGuard::NotRequired));
}

#[test]
fn unclassified_mutation_fails_closed_into_ledger() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let outcome = prepare_mutation_execution(
        &state,
        &task,
        "fs_basic",
        &serde_json::json!({"action": "append_text", "path": "notes.txt"}),
        "skill:fs_basic:append",
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare mutation");
    assert!(matches!(outcome, MutationExecutionGuard::Acquired(_)));
}

#[test]
fn committed_terminal_termination_reenters_builtin_for_fresh_terminal_state() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let args = serde_json::json!({
        "action": "terminal_terminate",
        "session_id": "session-1"
    });
    let fingerprint = "skill:run_cmd:terminal_terminate:session-1";
    let first = prepare_mutation_execution(
        &state,
        &task,
        "run_cmd",
        &args,
        fingerprint,
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare first terminal termination");
    let MutationExecutionGuard::Acquired(lease) = first else {
        panic!("first terminal termination must acquire the mutation ledger");
    };
    assert!(complete_mutation_execution(
        &state,
        &lease,
        r#"{"status":"ok","action":"terminal_terminate"}"#,
        Some(&serde_json::json!({
            "schema_version": 1,
            "source": "run_cmd",
            "action": "terminal_terminate",
            "status": "ok"
        })),
        &crate::execution_recipe::ValidationObservation::Passed,
        false,
    ));

    let replay = prepare_mutation_execution(
        &state,
        &task,
        "run_cmd",
        &args,
        fingerprint,
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare repeated terminal termination");

    assert!(matches!(replay, MutationExecutionGuard::NotRequired));
}

#[test]
fn policy_blocked_mutation_is_recorded_as_not_applied() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let outcome = prepare_mutation_execution(
        &state,
        &task,
        "schedule",
        &serde_json::json!({"action": "create", "text": "fixture"}),
        "skill:schedule:create:policy-blocked",
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare mutation");
    let MutationExecutionGuard::Acquired(lease) = outcome else {
        panic!("expected acquired mutation");
    };
    let error = crate::skills::policy_block_error(
        "skill_policy_denied",
        vec!["skill: schedule".to_string()],
        vec!["policy=tools_policy".to_string()],
    );

    assert!(settle_verified_not_applied_mutation(&state, &lease, &error));
    let db = state.core.db.get().expect("test db");
    let (phase, reconciliation): (String, String) = db
        .query_row(
            "SELECT phase, reconciliation_json FROM task_mutation_ledger WHERE task_id = ?1 AND fingerprint_hash = ?2",
            rusqlite::params![task.task_id, lease.record.fingerprint_hash],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("load reconciled mutation");
    assert_eq!(phase, "intent_recorded");
    let reconciliation: serde_json::Value =
        serde_json::from_str(&reconciliation).expect("reconciliation json");
    assert_eq!(reconciliation["disposition"], "not_applied");
    assert_eq!(reconciliation["reason_code"], "skill_policy_denied");
}

#[test]
fn structured_pre_dispatch_failure_is_recorded_as_not_applied() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let outcome = prepare_mutation_execution(
        &state,
        &task,
        "schedule",
        &serde_json::json!({"action": "create", "text": "fixture"}),
        "skill:schedule:create:pre-dispatch",
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare mutation");
    let MutationExecutionGuard::Acquired(lease) = outcome else {
        panic!("expected acquired mutation");
    };
    let error = crate::skills::structured_skill_error_from_parts(
        "schedule",
        "schedule_needs_more_info",
        "schedule input is incomplete",
        None,
        Some(serde_json::json!({
            "retryable": true,
            "failure_phase": "pre_dispatch",
            "side_effect_applied": false,
            "recovery_action": "replan_arguments"
        })),
    );

    assert!(settle_verified_not_applied_mutation(&state, &lease, &error));
    let db = state.core.db.get().expect("test db");
    let (phase, reconciliation): (String, String) = db
        .query_row(
            "SELECT phase, reconciliation_json FROM task_mutation_ledger WHERE task_id = ?1 AND fingerprint_hash = ?2",
            rusqlite::params![task.task_id, lease.record.fingerprint_hash],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("load reconciled mutation");
    assert_eq!(phase, "intent_recorded");
    let reconciliation: serde_json::Value =
        serde_json::from_str(&reconciliation).expect("reconciliation json");
    assert_eq!(reconciliation["disposition"], "not_applied");
    assert_eq!(reconciliation["failure_phase"], "pre_dispatch");
    assert_eq!(reconciliation["reason_code"], "schedule_needs_more_info");
}

#[test]
fn execution_no_effect_proof_requires_known_phase_and_explicit_false() {
    for (phase, applied, accepted) in [
        ("execution_no_effect", false, true),
        ("execution_no_effect", true, false),
        ("unknown_phase", false, false),
    ] {
        let state = crate::AppState::test_default_with_fixture_provider();
        let task = task_fixture();
        insert_active_task_claim(&state, &task);
        let MutationExecutionGuard::Acquired(lease) = prepare_mutation_execution(
            &state,
            &task,
            "fixture_writer",
            &serde_json::json!({"action":"write"}),
            "fixture:write:no-effect",
            crate::execution_recipe::ActionEffect::mutate(),
        )
        .expect("prepare mutation") else {
            panic!("expected mutation lease")
        };
        let error = crate::skills::structured_skill_error_from_parts(
            "fixture_writer",
            "input_missing",
            "fixture rejection",
            None,
            Some(
                serde_json::json!({"failure_phase":phase,"side_effect_applied":applied,"retryable":false}),
            ),
        );
        assert_eq!(
            settle_verified_not_applied_mutation(&state, &lease, &error),
            accepted
        );
        let db = state.core.db.get().unwrap();
        let reconciliation: Option<String> = db.query_row(
            "SELECT reconciliation_json FROM task_mutation_ledger WHERE task_id=?1 AND fingerprint_hash=?2",
            rusqlite::params![task.task_id, lease.record.fingerprint_hash], |row| row.get(0),
        ).unwrap();
        if accepted {
            let value: serde_json::Value = serde_json::from_str(&reconciliation.unwrap()).unwrap();
            assert_eq!(value["disposition"], "not_applied");
            assert_eq!(value["failure_phase"], "execution_no_effect");
        } else {
            assert!(reconciliation.is_none());
        }
    }
}

#[test]
fn workspace_occurrence_mismatch_is_recorded_as_not_applied() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let outcome = prepare_mutation_execution(
        &state,
        &task,
        "workspace_patch",
        &serde_json::json!({
            "action": "replace_text",
            "path": "src/lib.rs",
            "old_text": "old",
            "new_text": "new",
            "replace_all": true,
            "expected_occurrences": 3
        }),
        "skill:workspace_patch:replace-text-mismatch",
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare mutation");
    let MutationExecutionGuard::Acquired(lease) = outcome else {
        panic!("expected acquired mutation");
    };
    let error = crate::skills::structured_skill_error_from_parts(
        "workspace_patch",
        "replacement_occurrence_mismatch",
        "replacement occurrence mismatch",
        None,
        Some(serde_json::json!({
            "retryable": true,
            "failure_phase": "pre_dispatch",
            "side_effect_applied": false,
            "recovery_action": "replan_arguments"
        })),
    );

    assert!(settle_verified_not_applied_mutation(&state, &lease, &error));
    let db = state.core.db.get().expect("test db");
    let (phase, reconciliation): (String, String) = db
        .query_row(
            "SELECT phase, reconciliation_json FROM task_mutation_ledger WHERE task_id = ?1 AND fingerprint_hash = ?2",
            rusqlite::params![task.task_id, lease.record.fingerprint_hash],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("load reconciled mutation");
    assert_eq!(phase, "intent_recorded");
    let reconciliation: serde_json::Value =
        serde_json::from_str(&reconciliation).expect("reconciliation json");
    assert_eq!(reconciliation["disposition"], "not_applied");
    assert_eq!(
        reconciliation["reason_code"],
        "replacement_occurrence_mismatch"
    );
}

#[test]
fn ordinary_mutation_error_does_not_claim_not_applied() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let outcome = prepare_mutation_execution(
        &state,
        &task,
        "schedule",
        &serde_json::json!({"action": "create", "text": "fixture"}),
        "skill:schedule:create:ordinary-error",
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare mutation");
    let MutationExecutionGuard::Acquired(lease) = outcome else {
        panic!("expected acquired mutation");
    };

    assert!(!settle_verified_not_applied_mutation(
        &state,
        &lease,
        "provider_transport_failed"
    ));
    let db = state.core.db.get().expect("test db");
    let phase: String = db
        .query_row(
            "SELECT phase FROM task_mutation_ledger WHERE task_id = ?1 AND fingerprint_hash = ?2",
            rusqlite::params![task.task_id, lease.record.fingerprint_hash],
            |row| row.get(0),
        )
        .expect("load mutation phase");
    assert_eq!(phase, "attempt_started");
}

#[test]
fn mutation_projection_keeps_async_resume_contract_and_drops_user_content() {
    let projection = safe_mutation_outcome_projection(Some(&serde_json::json!({
        "source": "fixture",
        "status": "accepted",
        "text": "must not persist",
        "secret": "must not persist",
        "pending_async_job": {
            "job_id": "provider:video_generate:minimax:job-1",
            "provider": "minimax",
            "status": "accepted",
            "poll_after_seconds": 5,
            "expires_at": 2_000_000_000,
            "cancel_ref": "provider:video_generate:minimax:job-1",
            "message_key": "clawd.task.async_job_pending",
            "poll_adapter": {
                "kind": "media_job_poll",
                "skill_name": "video_generate",
                "args": {
                    "action": "poll",
                    "task_id": "job-1",
                    "job_id": "provider:video_generate:minimax:job-1",
                    "output_path": "video/job-1.mp4",
                    "prompt": "must not persist",
                    "api_key": "must not persist",
                    "command": "must not persist"
                }
            }
        }
    })))
    .expect("safe projection");

    assert_eq!(
        projection["structured_extra"]["pending_async_job"]["job_id"],
        "provider:video_generate:minimax:job-1"
    );
    assert_eq!(
        projection["structured_extra"]["poll_adapter"]["args"]["output_path"],
        "video/job-1.mp4"
    );
    let serialized = projection.to_string();
    assert!(!serialized.contains("must not persist"));
    assert!(!serialized.contains("api_key"));
    assert!(!serialized.contains("prompt"));
    assert!(!serialized.contains("command"));
}

#[test]
fn mutation_projection_keeps_exact_replace_receipt_without_diff_content() {
    let projection = safe_mutation_outcome_projection(Some(&serde_json::json!({
        "schema_version": 1,
        "source": "workspace_replace",
        "status": "ok",
        "action": "replace_text",
        "checkpoint_id": "mutation_123",
        "mutation_id": "sha256:mutation",
        "before_sha256": "sha256:before",
        "after_sha256": "sha256:after",
        "occurrence_count": 1,
        "replacement_count": 1,
        "reversible": true,
        "changed_byte_range": {
            "before_start": 2,
            "before_end": 5,
            "after_start": 2,
            "after_end": 7
        },
        "path": "secret-project-name.txt",
        "diff_preview": "must not persist"
    })))
    .expect("safe projection");

    assert_eq!(
        projection["structured_extra"]["checkpoint_id"],
        "mutation_123"
    );
    assert_eq!(
        projection["structured_extra"]["changed_byte_range"]["after_end"],
        7
    );
    assert!(projection["structured_extra"].get("path").is_none());
    assert!(projection["structured_extra"].get("diff_preview").is_none());
    assert!(!projection.to_string().contains("must not persist"));
}

#[test]
fn registry_reconciliation_projection_keeps_authoritative_receipt_only() {
    let projection = automatic_reconciliation_projection(
        "publish.reconcile",
        "generic_publisher",
        serde_json::json!({
            "disposition": "applied",
            "operation_id": "operation-1",
            "result_ref": "receipt-v1:synthetic",
            "action_ref": "publish.create",
            "target_ref": "owner/repository#object/1",
            "after_version": "version-1",
            "evidence_digest": "sha256:abc",
            "untrusted_text": "must not persist"
        })
        .as_object()
        .expect("object"),
    );
    assert_eq!(projection["disposition"], "applied");
    assert_eq!(projection["result_ref"], "receipt-v1:synthetic");
    assert_eq!(
        projection["structured_extra"]["action_ref"],
        "publish.create"
    );
    assert!(projection["structured_extra"]
        .get("untrusted_text")
        .is_none());
}

#[test]
fn completed_async_mutation_rebuilds_waiting_checkpoint_without_replay() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state.round_no = 1;
    let record = crate::repo::TaskMutationRecord {
        task_id: task.task_id.clone(),
        fingerprint_hash: "fingerprint-hash".to_string(),
        action_ref: "skill:run_cmd:action:async_start".to_string(),
        phase: crate::repo::task_mutation_ledger::TaskMutationPhase::Committed,
        idempotency_key: "stable-idempotency-key".to_string(),
        attempt_no: 1,
        receipt: safe_mutation_outcome_projection(Some(&serde_json::json!({
            "pending_async_job": {
                "job_id": "local_process:/tmp/agent-runtime-job-1",
                "status": "accepted",
                "poll_after_seconds": 1,
                "expires_at": 2_000_000_000,
                "cancel_ref": "local_process:/tmp/agent-runtime-job-1",
                "message_key": "clawd.task.async_job_pending"
            }
        }))),
        verification: Some(serde_json::json!({
            "schema_version": 1,
            "status": "passed"
        })),
        reconciliation: None,
    };

    let outcome = record_completed_without_replay(
        &state,
        &task,
        &mut loop_state,
        &record,
        "skill:run_cmd:async_start",
        "run_cmd",
        &serde_json::json!({"action": "async_start"}),
        1,
        1,
    )
    .expect("rebuild async checkpoint");

    assert_eq!(
        outcome.stop_signal.as_deref(),
        Some("async_job_checkpoint_waiting")
    );
    assert!(!outcome.continue_in_round);
    assert_eq!(loop_state.capability_results.len(), 1);
    assert_eq!(
        loop_state.capability_results[0].action.as_deref(),
        Some("async_start")
    );
    assert_eq!(
        loop_state
            .task_checkpoint
            .as_ref()
            .and_then(|value| value.pointer("/pending_async_job/job_id"))
            .and_then(serde_json::Value::as_str),
        Some("local_process:/tmp/agent-runtime-job-1")
    );
    assert_eq!(
        loop_state
            .output_vars
            .get("agent_loop.mutation_replay_suppressed")
            .map(String::as_str),
        Some("true")
    );
    let replay_output = &loop_state.capability_results[0].data["output"];
    assert_eq!(replay_output["idempotency_replay"], true);
    assert_eq!(
        replay_output["recorded_result"]["structured_extra"]["pending_async_job"]["job_id"],
        "local_process:/tmp/agent-runtime-job-1"
    );
}

#[test]
fn structured_reconciliation_commits_applied_effect_without_replaying_action() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    let args = serde_json::json!({
        "action": "append_text",
        "path": "notes.txt",
        "content": "one"
    });
    let fingerprint = "skill:fs_basic:append:notes";
    let first = prepare_mutation_execution(
        &state,
        &task,
        "fs_basic",
        &args,
        fingerprint,
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("prepare first mutation");
    let MutationExecutionGuard::Acquired(lease) = first else {
        panic!("expected acquired mutation");
    };
    super::mark_mutation_execution_uncertain(&state, &lease);

    let result = serde_json::json!({
        "task_lifecycle": {
            "resume_input": {
                "new_constraints": {
                    "mutation_reconciliation": {
                        "schema_version": 1,
                        "fingerprint_hash": lease.record.fingerprint_hash,
                        "disposition": "applied",
                        "status_code": "provider_operation_found",
                        "receipt_ref": "provider-operation-42",
                        "text": "must not drive reconciliation",
                        "secret": "must not persist"
                    }
                }
            }
        }
    });
    {
        let db = state.core.db.get().expect("test db");
        db.execute(
            "UPDATE tasks SET result_json = ?2 WHERE task_id = ?1",
            rusqlite::params![task.task_id, result.to_string()],
        )
        .expect("store reconciliation input");
    }

    let resumed = prepare_mutation_execution(
        &state,
        &task,
        "fs_basic",
        &args,
        fingerprint,
        crate::execution_recipe::ActionEffect::mutate(),
    )
    .expect("apply reconciliation");
    let MutationExecutionGuard::Completed(record) = resumed else {
        panic!("applied reconciliation must suppress original replay");
    };
    assert_eq!(
        record.phase,
        crate::repo::task_mutation_ledger::TaskMutationPhase::Committed
    );
    assert_eq!(
        record
            .reconciliation
            .as_ref()
            .and_then(|value| value.get("receipt_ref"))
            .and_then(serde_json::Value::as_str),
        Some("provider-operation-42")
    );
    let serialized = record
        .reconciliation
        .expect("reconciliation projection")
        .to_string();
    assert!(!serialized.contains("must not drive reconciliation"));
    assert!(!serialized.contains("must not persist"));
}

#[test]
fn prose_resume_input_cannot_resolve_mutation_without_machine_directive() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let task = task_fixture();
    insert_active_task_claim(&state, &task);
    {
        let db = state.core.db.get().expect("test db");
        db.execute(
            "UPDATE tasks SET result_json = ?2 WHERE task_id = ?1",
            rusqlite::params![
                task.task_id,
                serde_json::json!({
                    "task_lifecycle": {
                        "resume_input": {
                            "user_message": "applied, please continue",
                            "new_constraints": {
                                "mutation_reconciliation": {
                                    "fingerprint_hash": "different-fingerprint",
                                    "disposition": "applied"
                                }
                            }
                        }
                    }
                })
                .to_string()
            ],
        )
        .expect("store prose resume input");
    }

    let directive =
        load_task_mutation_reconciliation_directive(&state, &task, "expected-fingerprint")
            .expect("load directive");
    assert!(directive.is_none());
}
