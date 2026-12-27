use super::super::TempDirGuard;
use super::*;
use crate::repo::deferred_dispatch_checkpoint_result;

#[test]
fn delayed_async_poll_projection_accepts_due_times_without_replaying_effects() {
    for scheduled_at in [0, -1, 9_999, 10_002, 10_100] {
        let state = state_with_tasks_table();
        let now = 10_000;
        let task_id = "delayed-poll";
        let checkpoint_id = "delayed-checkpoint";
        let seed = terminal_projection_seed(
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_rescheduled",
            now,
        );
        insert_task(&state, task_id, "running", Some(&seed), now);
        activate_resume_owner(&state, task_id, checkpoint_id, now, now + 30);
        claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
            &state,
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_rescheduled",
            now + 1,
            20,
        )
        .expect("claim projection")
        .expect("valid owner");
        let payload = json!({
            "schema_version": 1, "task_id": task_id, "checkpoint_id": checkpoint_id,
            "executor_state": "executing_async_poll", "executor_action": "poll_async_job",
            "executor_status": "async_poll_adapter_pending",
            "dispatch_state": "ready_to_poll_async_job",
            "executor_result_status": "async_poll_rescheduled",
            "result_projection_state": "project_async_poll_rescheduled",
            "next_check_after": scheduled_at,
        });
        let record = || {
            record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
                &state,
                CLAIM_ATTEMPT,
                task_id,
                checkpoint_id,
                "executing_async_poll",
                "poll_async_job",
                "async_poll_adapter_pending",
                "ready_to_poll_async_job",
                "async_poll_rescheduled",
                &payload,
                now + 2,
            )
            .expect("project result")
        };
        let accepted = record();
        assert_eq!(accepted, scheduled_at > 0);
        if accepted {
            let result = stored_result_json(&state, task_id);
            assert_eq!(
                result["task_lifecycle"]["next_check_after"],
                scheduled_at.max(now + 2)
            );
            assert_eq!(
                result["task_lifecycle"]["resume_executor"]["executor_state"],
                "poll_scheduled"
            );
            assert_eq!(
                result["task_checkpoint"]["completed_side_effect_refs"],
                seed["task_checkpoint"]["completed_side_effect_refs"]
            );
            assert!(!record(), "one projection claim cannot be consumed twice");
        }
    }
}

#[test]
fn reclaiming_expired_async_poll_executor_renews_parent_resume_lease() {
    let state = state_with_tasks_table();
    let now = 10_000;
    let lease_seconds = 30;
    let task_id = "async-poll-expired-parent-lease";
    let checkpoint_id = "ckpt-async-expired-parent-lease";
    let result = json!({
        "task_lifecycle": {
            "schema_version": 1,
            "state": "running",
            "checkpoint_id": checkpoint_id,
            "next_check_after": now - 10,
            "resume_claim": {
                "schema_version": 1,
                "owner": state.worker.worker_id,
                "owner_layer": "worker_recovery",
                "checkpoint_id": checkpoint_id,
                "claimed_at": now - 60,
                "expires_at": now - 1
            },
            "resume_executor": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "resume_trigger": "async_job_poll",
                "resume_directive": "poll_async_job",
                "job_id": "local_process:completed-job",
                "poll_after_seconds": 5,
                "expires_at": now + 300
            },
            "resume_executor_claim": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "claimed_at": now - 60,
                "expires_at": now - 1
            }
        },
        "task_checkpoint": checkpoint_json(
            checkpoint_id,
            vec!["run_skill:media_download:async_job:local_process:completed-job"]
        )
    });
    insert_task(&state, task_id, "running", Some(&result), now - 60);
    {
        let db = state.core.db.get().expect("get db");
        db.execute(
            "UPDATE tasks
             SET lease_owner = ?2,
                 lease_expires_at = ?3
             WHERE task_id = ?1",
            rusqlite::params![task_id, state.worker.worker_id, now - 1],
        )
        .expect("expire parent task lease");
    }

    let claimed = claim_ready_paused_checkpoint_resume_executor_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        now,
        lease_seconds,
    )
    .expect("reclaim expired async poll executor")
    .expect("executor reclaimed");
    assert_eq!(claimed.executor_state, "executing_async_poll");

    let stored = stored_result_json(&state, task_id);
    assert_eq!(
        stored["task_lifecycle"]["resume_claim"]["expires_at"],
        now + lease_seconds
    );
    assert_eq!(stored["task_lifecycle"]["resume_claim"]["renewed_at"], now);
    assert_eq!(
        stored["task_lifecycle"]["resume_claim"]["claim_attempt"],
        CLAIM_ATTEMPT
    );
    let task_lease_expires_at: i64 = state
        .core
        .db
        .get()
        .expect("get db")
        .query_row(
            "SELECT lease_expires_at FROM tasks WHERE task_id = ?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("read renewed task lease");
    assert_eq!(task_lease_expires_at, now + lease_seconds);

    let execution_plan = json!({
        "schema_version": 1,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "executor_state": claimed.executor_state,
        "executor_action": "poll_async_job",
        "resume_directive": "poll_async_job",
        "resume_trigger": "async_job_poll",
        "job_id": "local_process:completed-job"
    });
    assert!(record_paused_checkpoint_resume_execution_plan_internal(
        &state,
        CLAIM_ATTEMPT,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        &execution_plan,
        now + 1,
    )
    .expect("record recovered async poll plan"));
    let planned = list_planned_paused_checkpoint_resume_executions_internal(&state, now + 2, 10)
        .expect("list recovered execution plans");
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].task_id, task_id);
}

#[test]
fn async_poll_retry_plan_clears_stale_projection_before_terminal_poll() {
    let state = state_with_tasks_table();
    let now = 10_000;
    let checkpoint_id = "ckpt-async-retry";
    let task_id = "async-retry-terminal";
    let stale_retry = json!({
        "task_lifecycle": {
            "schema_version": 1,
            "state": "background",
            "checkpoint_id": checkpoint_id,
            "resume_reason": "async_poll_rescheduled",
            "resume_due": true,
            "resume_wait_seconds": 0,
            "next_check_after": now,
            "resume_executor": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "executor_state": "poll_scheduled",
                "resume_trigger": "worker_recovery",
                "resume_directive": "poll_async_job",
                "job_id": "local_process:retry-job",
                "poll_after_seconds": 1,
                "expires_at": now + 300,
                "cancel_ref": "local_process:/tmp/retry-job",
                "message_key": "clawd.task.async_job_pending",
                "executor_result_status": "async_poll_rescheduled",
                "result_projection_state": "project_async_poll_rescheduled"
            },
            "resume_execution_plan": {
                "schema_version": 1,
                "task_id": task_id,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job"
            },
            "resume_executor_handoff": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending"
            },
            "resume_executor_handoff_dispatch": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job"
            },
            "resume_executor_dispatch_result": {
                "schema_version": 1,
                "task_id": task_id,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_rescheduled",
                "result_projection_state": "project_async_poll_rescheduled",
                "recorded_at": now - 1
            },
            "resume_executor_result_projection": {
                "schema_version": 1,
                "task_id": task_id,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_rescheduled",
                "result_projection_state": "project_async_poll_rescheduled",
                "projection_result_status": "rescheduled",
                "projected_at": now - 1
            }
        },
        "task_checkpoint": checkpoint_json(
            checkpoint_id,
            vec!["run_skill:run_cmd:async_job:local_process:retry-job"]
        )
    });
    insert_task(&state, task_id, "running", Some(&stale_retry), now - 10);
    activate_resume_owner(&state, task_id, checkpoint_id, now, now + 31);

    let claimed_executor = claim_ready_paused_checkpoint_resume_executor_internal(
        &state,
        task_id,
        checkpoint_id,
        "poll_scheduled",
        now + 1,
        30,
    )
    .expect("claim retry executor")
    .expect("retry executor claimed");
    let plan_payload = json!({
        "schema_version": 1,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "executor_action": "poll_async_job",
        "executor_state": claimed_executor.executor_state,
        "resume_directive": claimed_executor.resume_directive,
        "resume_trigger": claimed_executor.resume_trigger,
        "job_id": "local_process:retry-job",
        "poll_after_seconds": 1,
        "expires_at": now + 300,
        "cancel_ref": "local_process:/tmp/retry-job",
        "message_key": "clawd.task.async_job_pending"
    });
    assert!(record_paused_checkpoint_resume_execution_plan_internal(
        &state,
        CLAIM_ATTEMPT,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        &plan_payload,
        now + 2,
    )
    .expect("record retry plan"));
    let plan_recorded = stored_result_json(&state, task_id);
    let plan_lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(
        "running",
        Some(&plan_recorded),
        None,
    );
    for key in [
        "resume_executor_handoff",
        "resume_executor_handoff_dispatch",
        "resume_executor_dispatch_result",
        "resume_executor_result_projection",
    ] {
        assert!(
            plan_lifecycle.get(key).is_none(),
            "new execution plan must clear stale {key}"
        );
    }
    assert!(plan_lifecycle["resume_executor"]
        .get("executor_result_status")
        .is_none());

    let handoff_payload = json!({
        "schema_version": 1,
        "checkpoint_id": checkpoint_id,
        "executor_state": "executing_async_poll",
        "executor_action": "poll_async_job",
        "executor_status": "async_poll_adapter_pending"
    });
    assert!(record_planned_paused_checkpoint_resume_handoff_internal(
        &state,
        CLAIM_ATTEMPT,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        &handoff_payload,
        now + 3,
    )
    .expect("record retry handoff"));
    claim_handoff_paused_checkpoint_resume_execution_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        now + 4,
        20,
    )
    .expect("claim retry handoff")
    .expect("retry handoff claimed");
    let dispatch_payload = json!({
        "schema_version": 1,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "executor_state": "executing_async_poll",
        "executor_action": "poll_async_job",
        "executor_status": "async_poll_adapter_pending",
        "dispatch_state": "ready_to_poll_async_job"
    });
    assert!(
        record_claimed_handoff_paused_checkpoint_resume_dispatch_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            &dispatch_payload,
            now + 5,
        )
        .expect("record retry dispatch")
    );
    claim_dispatched_paused_checkpoint_resume_execution_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        now + 6,
        20,
    )
    .expect("claim retry dispatch")
    .expect("retry dispatch claimed");
    let completed_payload = json!({
        "schema_version": 1,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "executor_state": "executing_async_poll",
        "executor_action": "poll_async_job",
        "executor_status": "async_poll_adapter_pending",
        "dispatch_state": "ready_to_poll_async_job",
        "executor_result_status": "async_poll_completed",
        "result_projection_state": "project_async_poll_completed",
        "final_result_json": {
            "status": "ok",
            "output": "APP_ASYNC_RETRY_DONE"
        }
    });
    assert!(
        record_claimed_dispatched_paused_checkpoint_resume_execution_result_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            &completed_payload,
            now + 7,
        )
        .expect("record terminal retry result")
    );
    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now + 8,
        20,
    )
    .expect("claim terminal projection")
    .expect("terminal projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_completed",
            &completed_payload,
            now + 9,
        )
        .expect("record terminal projection")
    );

    let (status, error_text, result) = stored_task_status_error_result(&state, task_id);
    assert_eq!(status, "succeeded");
    assert_eq!(error_text, None);
    assert_eq!(result["output"], "APP_ASYNC_RETRY_DONE");
    assert_eq!(result["task_lifecycle"]["state"], "succeeded");
}

#[test]
fn failed_seeded_loop_projection_keeps_latest_journal_instead_of_checkpoint() {
    let state = state_with_tasks_table();
    let now = 9_000;
    let task_id = "terminal-seeded-failure";
    let checkpoint_id = "ckpt-terminal-seeded-failure";
    let executor_state = "executing_planner_resume";
    let executor_action = "run_seeded_agent_loop";
    let executor_status = "seeded_loop_requires_provider_window";
    let dispatch_state = "ready_to_run_seeded_agent_loop";
    let result_status = "seeded_loop_failed";
    let mut seed = terminal_projection_seed(
        task_id,
        checkpoint_id,
        executor_state,
        executor_action,
        executor_status,
        dispatch_state,
        result_status,
        now,
    );
    seed["task_journal"] = json!({"summary": {"task_metrics": {"llm_calls_per_task": 3}}});
    insert_task(&state, task_id, "running", Some(&seed), now);
    activate_resume_owner(&state, task_id, checkpoint_id, now, now + 30);
    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        task_id,
        checkpoint_id,
        executor_state,
        executor_action,
        executor_status,
        dispatch_state,
        result_status,
        now + 1,
        10,
    )
    .unwrap()
    .expect("failed seeded loop projection claimed");
    let trace = json!({
        "summary": {
            "final_status": "failure", "answer_verifier_summary": {"pass": false},
            "task_metrics": {"llm_calls_per_task": 12}
        },
        "trace": {"step_results": [{"step_id": "step_3", "skill": "read_text_range", "status": "ok"}]}
    });
    let payload = json!({
        "schema_version": 1, "task_id": task_id, "checkpoint_id": checkpoint_id,
        "executor_state": executor_state, "executor_action": executor_action,
        "executor_status": executor_status, "dispatch_state": dispatch_state,
        "executor_result_status": result_status,
        "result_projection_state": "project_seeded_loop_failed",
        "error_code": "seeded_loop_answer_marked_failed",
        "message_key": "clawd.task.seeded_loop_answer_marked_failed",
        "failure_result_json": {
            "text": "partial result", "task_journal": trace
        }
    });
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            executor_state,
            executor_action,
            executor_status,
            dispatch_state,
            result_status,
            &payload,
            now + 2,
        )
        .unwrap()
    );
    let (status, error, result) = stored_task_status_error_result(&state, task_id);
    assert_eq!(status, "failed");
    assert_eq!(error.as_deref(), Some("seeded_loop_answer_marked_failed"));
    assert_eq!(result["status"], "error");
    assert_eq!(result["text"], "partial result");
    assert_eq!(result["failure_detail"]["category"], "verification");
    assert_eq!(
        result["task_journal"]["summary"]["task_metrics"]["llm_calls_per_task"],
        12
    );
    assert_eq!(
        result["task_journal"]["trace"]["step_results"],
        trace["trace"]["step_results"]
    );
    assert_eq!(
        result["task_journal"]["summary"]["answer_verifier_summary"]["pass"],
        false
    );
    assert_eq!(result["task_lifecycle"]["state"], "failed");
}

#[test]
fn quota_seeded_failure_projection_retains_terminal_notice_authority_without_a_resume_checkpoint() {
    let state = state_with_tasks_table();
    let now = 9_000;
    let task_id = "terminal-quota-failure";
    let checkpoint_id = "ckpt-terminal-quota-failure";
    let seed = terminal_projection_seed(
        task_id,
        checkpoint_id,
        "executing_planner_resume",
        "run_seeded_agent_loop",
        "seeded_loop_requires_provider_window",
        "ready_to_run_seeded_agent_loop",
        "seeded_loop_failed",
        now,
    );
    insert_task(&state, task_id, "running", Some(&seed), now);
    activate_resume_owner(&state, task_id, checkpoint_id, now, now + 30);
    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_planner_resume",
        "run_seeded_agent_loop",
        "seeded_loop_requires_provider_window",
        "ready_to_run_seeded_agent_loop",
        "seeded_loop_failed",
        now + 1,
        10,
    )
    .unwrap()
    .unwrap();
    let lifecycle = json!({"schema_version":1,"state":"failed",
        "reason_code":claw_core::provider_failure_policy::PROVIDER_QUOTA_TERMINATED,
        "message_key":"provider.quota_exhausted", "retryable":false,"can_cancel":false,
        "provider_status":{"status_code":"quota_exhausted","external_provider_blocked":true}});
    let text = claw_core::provider_failure_policy::ProviderFailureClass::QuotaExhausted
        .terminal_notice_text()
        .unwrap();
    let mut journal = crate::task_journal::TaskJournal::for_task(task_id, "ask", "fixture");
    journal.record_task_lifecycle(lifecycle.clone());
    journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Failure);
    journal.record_llm_calls_per_task(2);
    let final_result = journal.attach_to_result(json!({"text":text}));
    let payload = json!({"schema_version":1,"task_id":task_id,"checkpoint_id":checkpoint_id,
        "executor_state":"executing_planner_resume","executor_action":"run_seeded_agent_loop",
        "executor_status":"seeded_loop_requires_provider_window", "dispatch_state":"ready_to_run_seeded_agent_loop",
        "executor_result_status":"seeded_loop_failed", "result_projection_state":"project_seeded_loop_failed",
        "error_code":"seeded_loop_answer_marked_failed", "message_key":"clawd.task.seeded_loop_answer_marked_failed",
        "failure_result_json":final_result});
    state.note_task_provider_quota_exhausted(task_id, "fixture".into());
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_planner_resume",
            "run_seeded_agent_loop",
            "seeded_loop_requires_provider_window",
            "ready_to_run_seeded_agent_loop",
            "seeded_loop_failed",
            &payload,
            now + 2
        )
        .unwrap()
    );
    let (status, _, result) = stored_task_status_error_result(&state, task_id);
    assert_eq!(status, "failed");
    assert_eq!(result["text"], text);
    assert_eq!(
        crate::visible_text::quota_terminal_notice(Some(&result)),
        Some(text)
    );
    assert_eq!(
        result["task_lifecycle"]["provider_status"],
        lifecycle["provider_status"]
    );
    assert!(result["task_checkpoint"].is_null());
    assert!(result["task_journal"]["summary"]["task_checkpoint"].is_null());
    assert_eq!(
        result["task_journal"]["summary"]["task_metrics"]["llm_calls_per_task"],
        2
    );
    assert!(state.task_provider_quota_exhausted(task_id).is_none());
}

#[test]
fn terminal_dispatch_result_projection_updates_task_status_with_machine_payload() {
    let state = state_with_tasks_table();
    let now = 9_000;
    let completed_seed = terminal_projection_seed(
        "terminal-completed",
        "ckpt-terminal-completed",
        "executing_finalize",
        "verify_and_finalize",
        "checkpoint_finalize_executor_pending",
        "ready_to_verify_and_finalize",
        "finalize_completed",
        now,
    );
    let failed_seed = terminal_projection_seed(
        "terminal-failed",
        "ckpt-terminal-failed",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_failed",
        now,
    );
    let cancelled_seed = terminal_projection_seed(
        "terminal-cancelled",
        "ckpt-terminal-cancelled",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_cancelled",
        now,
    );
    insert_task(
        &state,
        "terminal-completed",
        "running",
        Some(&completed_seed),
        now,
    );
    insert_task(
        &state,
        "terminal-failed",
        "running",
        Some(&failed_seed),
        now,
    );
    insert_task(
        &state,
        "terminal-cancelled",
        "running",
        Some(&cancelled_seed),
        now,
    );
    activate_resume_owner(
        &state,
        "terminal-completed",
        "ckpt-terminal-completed",
        now,
        now + 30,
    );
    activate_resume_owner(
        &state,
        "terminal-failed",
        "ckpt-terminal-failed",
        now,
        now + 30,
    );
    activate_resume_owner(
        &state,
        "terminal-cancelled",
        "ckpt-terminal-cancelled",
        now,
        now + 30,
    );

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        "terminal-completed",
        "ckpt-terminal-completed",
        "executing_finalize",
        "verify_and_finalize",
        "checkpoint_finalize_executor_pending",
        "ready_to_verify_and_finalize",
        "finalize_completed",
        now + 1,
        10,
    )
    .expect("claim completed projection")
    .expect("completed projection claimed");
    let completed_claimed = stored_result_json(&state, "terminal-completed");
    let completed_claimed_lifecycle = crate::task_lifecycle::task_query_lifecycle_projection(
        "running",
        Some(&completed_claimed),
        None,
    );
    assert_eq!(
        completed_claimed_lifecycle["resume_executor_dispatch_result"]["projection_pending_reason"],
        "terminal_projection_pending"
    );
    assert_eq!(
        completed_claimed_lifecycle["resume_executor_result_projection_claim"]
            ["projection_pending_reason"],
        "terminal_projection_pending"
    );
    assert!(
        !record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "terminal-completed",
            "ckpt-terminal-completed",
            "executing_finalize",
            "verify_and_finalize",
            "checkpoint_finalize_executor_pending",
            "ready_to_verify_and_finalize",
            "finalize_completed",
            &json!({
                "schema_version": 1,
                "task_id": "terminal-completed",
                "checkpoint_id": "ckpt-terminal-completed",
                "executor_state": "executing_finalize",
                "executor_action": "verify_and_finalize",
                "executor_status": "checkpoint_finalize_executor_pending",
                "dispatch_state": "ready_to_verify_and_finalize",
                "executor_result_status": "finalize_completed",
                "result_projection_state": "project_finalize_completed"
            }),
            now + 2,
        )
        .expect("record incomplete completed projection"),
        "completed terminal projection must carry final_result_json"
    );
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "terminal-completed",
            "ckpt-terminal-completed",
            "executing_finalize",
            "verify_and_finalize",
            "checkpoint_finalize_executor_pending",
            "ready_to_verify_and_finalize",
            "finalize_completed",
            &json!({
                "schema_version": 1,
                "task_id": "terminal-completed",
                "checkpoint_id": "ckpt-terminal-completed",
                "executor_state": "executing_finalize",
                "executor_action": "verify_and_finalize",
                "executor_status": "checkpoint_finalize_executor_pending",
                "dispatch_state": "ready_to_verify_and_finalize",
                "executor_result_status": "finalize_completed",
                "result_projection_state": "project_finalize_completed",
                "final_result_json": {
                    "answer_text": "ok",
                    "answer_messages": []
                }
            }),
            now + 3,
        )
        .expect("record completed projection")
    );
    let (completed_status, completed_error, completed_result) =
        stored_task_status_error_result(&state, "terminal-completed");
    assert_eq!(completed_status, "succeeded");
    assert_eq!(completed_error, None);
    assert_eq!(completed_result["answer_text"], "ok");
    assert_eq!(completed_result["task_lifecycle"]["state"], "succeeded");
    assert_eq!(
        completed_result["task_lifecycle"]["resume_executor_result_projection"]
            ["projection_result_status"],
        "terminal_completed"
    );

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        "terminal-failed",
        "ckpt-terminal-failed",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_failed",
        now + 4,
        10,
    )
    .expect("claim failed projection")
    .expect("failed projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "terminal-failed",
            "ckpt-terminal-failed",
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_failed",
            &json!({
                "schema_version": 1,
                "task_id": "terminal-failed",
                "checkpoint_id": "ckpt-terminal-failed",
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_failed",
                "result_projection_state": "project_async_poll_failed",
                "error_code": "async_poll_expired",
                "message_key": "clawd.task.async_poll_expired"
            }),
            now + 5,
        )
        .expect("record failed projection")
    );
    let (failed_status, failed_error, failed_result) =
        stored_task_status_error_result(&state, "terminal-failed");
    assert_eq!(failed_status, "failed");
    assert_eq!(failed_error.as_deref(), Some("async_poll_expired"));
    assert_eq!(failed_result["status"], "error");
    assert_eq!(failed_result["error_code"], "async_poll_expired");
    assert_eq!(
        failed_result["message_key"],
        "clawd.task.async_poll_expired"
    );
    assert_eq!(failed_result["task_lifecycle"]["state"], "failed");
    assert_eq!(
        failed_result["task_lifecycle"]["resume_executor_result_projection"]
            ["projection_result_status"],
        "terminal_failed"
    );

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        "terminal-cancelled",
        "ckpt-terminal-cancelled",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_cancelled",
        now + 6,
        10,
    )
    .expect("claim cancelled projection")
    .expect("cancelled projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "terminal-cancelled",
            "ckpt-terminal-cancelled",
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_cancelled",
            &json!({
                "schema_version": 1,
                "task_id": "terminal-cancelled",
                "checkpoint_id": "ckpt-terminal-cancelled",
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_cancelled",
                "result_projection_state": "project_async_poll_cancelled",
                "message_key": "clawd.task.cancelled",
                "cancellation_result_json": {
                    "schema_version": 1,
                    "adapter_kind": "local_process_poll",
                    "status": "accepted",
                    "cancel_ref": "local_process:/tmp/cancelled-job"
                }
            }),
            now + 7,
        )
        .expect("record cancelled projection")
    );
    let (cancelled_status, cancelled_error, cancelled_result) =
        stored_task_status_error_result(&state, "terminal-cancelled");
    assert_eq!(cancelled_status, "canceled");
    assert_eq!(cancelled_error.as_deref(), Some("user_cancelled"));
    assert_eq!(cancelled_result["status"], "cancelled");
    assert_eq!(cancelled_result["message_key"], "clawd.task.cancelled");
    assert_eq!(cancelled_result["task_lifecycle"]["state"], "cancelled");
    assert_eq!(
        cancelled_result["task_lifecycle"]["resume_executor_result_projection"]
            ["projection_result_status"],
        "terminal_cancelled"
    );
}

#[test]
fn terminal_async_poll_projection_preserves_visible_ask_reply() {
    let state = state_with_tasks_table();
    let now = 9_500;
    let mut seed = terminal_projection_seed(
        "ask-visible-terminal",
        "ckpt-ask-visible-terminal",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now,
    );
    seed["text"] = json!("checkpoint_id=ckpt-ask-visible-terminal");
    seed["messages"] = json!(["checkpoint_id=ckpt-ask-visible-terminal"]);
    insert_task(&state, "ask-visible-terminal", "running", Some(&seed), now);
    activate_resume_owner(
        &state,
        "ask-visible-terminal",
        "ckpt-ask-visible-terminal",
        now,
        now + 30,
    );

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        "ask-visible-terminal",
        "ckpt-ask-visible-terminal",
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now + 1,
        10,
    )
    .expect("claim completed projection")
    .expect("completed projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "ask-visible-terminal",
            "ckpt-ask-visible-terminal",
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_completed",
            &json!({
                "schema_version": 1,
                "task_id": "ask-visible-terminal",
                "checkpoint_id": "ckpt-ask-visible-terminal",
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_completed",
                "result_projection_state": "project_async_poll_completed",
                "final_result_json": {
                    "status": "ok",
                    "output": "APP_ASYNC_SMOKE"
                }
            }),
            now + 2,
        )
        .expect("record completed projection")
    );

    let (status, error_text, result) =
        stored_task_status_error_result(&state, "ask-visible-terminal");
    assert_eq!(status, "succeeded");
    assert_eq!(error_text, None);
    assert_eq!(
        result["messages"][0],
        "checkpoint_id=ckpt-ask-visible-terminal"
    );
    assert_eq!(result.get("output"), None);
    assert_eq!(result["task_lifecycle"]["state"], "succeeded");
    assert_eq!(
        result["task_lifecycle"]["resume_executor_result_projection"]["final_result_json"]
            ["output"],
        "APP_ASYNC_SMOKE"
    );
}

#[test]
fn terminal_seeded_loop_projection_materializes_async_artifact_without_model_token() {
    let mut memory_fixture = crate::memory::capacity_test_fixtures::Fixture::file();
    let key = memory_fixture.key.clone();
    let principal = memory_fixture.principal.clone();
    let state = memory_fixture.state_mut();
    state.policy.memory.long_term_enabled = true;
    state.policy.memory.enable_preference_extraction = true;
    state.policy.memory.llm_preference_fallback_enabled = true;
    let workspace = TempDirGuard::new("seeded_terminal_artifact");
    state.skill_rt.workspace_root = workspace.path.clone();
    let actor = crate::resolve_auth_identity_by_key(state, &key)
        .unwrap()
        .unwrap();
    let own = state.identity_files_root(&actor).unwrap();
    let source_video = own.join("downloads").join("shared-video.mp4");
    std::fs::create_dir_all(source_video.parent().expect("video parent"))
        .expect("create video parent");
    std::fs::write(&source_video, b"video fixture").expect("write source video");
    let now = 9_600;
    let task_id = "ask-seeded-terminal";
    let checkpoint_id = "agent-loop:ask-seeded-terminal:round-1:step-1:confirmation";
    let mut seed = terminal_projection_seed(
        task_id,
        checkpoint_id,
        "executing_planner_resume",
        "run_seeded_agent_loop",
        "seeded_loop_requires_provider_window",
        "ready_to_run_seeded_agent_loop",
        "seeded_loop_completed",
        now,
    );
    seed["text"] = json!("old confirmation reply");
    seed["messages"] = json!(["old confirmation reply"]);
    seed["task_journal"] = json!({
        "summary": {
            "coding_workflow": {
                "changed_file_count": 2,
                "changed_files": ["src/lib.rs", "tests/lib.rs"],
                "verification_command_count": 1,
                "verification_commands": ["cargo test"],
                "verification_status": "verified"
            }
        },
        "trace": {
            "coding_workflow": {
                "changed_file_count": 2,
                "changed_files": ["src/lib.rs", "tests/lib.rs"],
                "verification_command_count": 1,
                "verification_commands": ["cargo test"],
                "verification_status": "verified"
            }
        }
    });
    insert_task(&state, task_id, "running", Some(&seed), now);
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE tasks SET user_key=?2,principal_id=?3 WHERE task_id=?1",
            rusqlite::params![task_id, key, principal],
        )
        .unwrap();
    activate_resume_owner(&state, task_id, checkpoint_id, now, now + 30);

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_planner_resume",
        "run_seeded_agent_loop",
        "seeded_loop_requires_provider_window",
        "ready_to_run_seeded_agent_loop",
        "seeded_loop_completed",
        now + 1,
        10,
    )
    .expect("claim seeded projection")
    .expect("seeded projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_planner_resume",
            "run_seeded_agent_loop",
            "seeded_loop_requires_provider_window",
            "ready_to_run_seeded_agent_loop",
            "seeded_loop_completed",
            &json!({
                "schema_version": 1,
                "task_id": task_id,
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_planner_resume",
                "executor_action": "run_seeded_agent_loop",
                "executor_status": "seeded_loop_requires_provider_window",
                "dispatch_state": "ready_to_run_seeded_agent_loop",
                "executor_result_status": "seeded_loop_completed",
                "result_projection_state": "project_seeded_loop_completed",
                "answer_is_llm_reply": false,
                "final_result_json": {
                    "text": "new resumed result",
                    "messages": ["new resumed result"],
                    "task_journal": {
                        "summary": {
                            "coding_workflow": {
                                "changed_file_count": 0,
                                "changed_files": [],
                                "verification_command_count": 0,
                                "verification_commands": [],
                                "verification_status": "not_applicable"
                            }
                        },
                        "trace": {
                            "coding_workflow": {
                                "changed_file_count": 0,
                                "changed_files": [],
                                "verification_command_count": 0,
                                "verification_commands": [],
                                "verification_status": "not_applicable"
                            },
                            "capability_results": [{"status": "waiting"}],
                            "task_checkpoint": {"boundary_context": {
                                "async_job_terminal_observation": {
                                    "schema_version": 1,
                                    "source": "async_job_completion_checkpoint",
                                    "status": "succeeded",
                                    "final_result_json": {"extra": {
                                        "delivery": {
                                            "deliver_to_user": true,
                                            "intent": "artifact"
                                        },
                                        "artifacts": [{
                                            "path": source_video,
                                            "filename": "shared-video.mp4",
                                            "mime_type": "video/mp4",
                                            "size_bytes": 13
                                        }]
                                    }}
                                }
                            }}
                        }
                    }
                }
            }),
            now + 2,
        )
        .expect("record seeded terminal projection")
    );

    let (status, error_text, result) = stored_task_status_error_result(&state, task_id);
    assert_eq!(status, "succeeded");
    assert_eq!(error_text, None);
    assert_eq!(result["text"], "new resumed result");
    assert_eq!(result["messages"][0], "new resumed result");
    assert_eq!(
        result["task_journal"]["summary"]["coding_workflow"]["verification_status"],
        "verified"
    );
    assert_eq!(
        result["task_journal"]["trace"]["coding_workflow"]["changed_files"],
        json!(["src/lib.rs", "tests/lib.rs"])
    );
    let artifacts = result["artifacts"]
        .as_array()
        .expect("terminal projection should materialize task artifacts");
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0]["filename"], "shared-video.mp4");
    assert_eq!(artifacts[0]["kind"], "video");
    assert_eq!(artifacts[0]["mime_type"], "video/mp4");
    assert!(artifacts[0]["download_url"]
        .as_str()
        .is_some_and(|url| url.starts_with(&format!("/v1/tasks/{task_id}/artifacts/"))));
    assert!(artifacts[0]["preview_url"].as_str().is_some());
    let manifest: crate::task_artifacts::TaskArtifactManifest =
        serde_json::from_value(artifacts[0].clone()).expect("artifact manifest");
    let delivered =
        crate::task_artifacts::validated_delivery_artifact_path(&workspace.path, task_id, &manifest)
            .expect("delivered artifact path");
    assert_eq!(
        std::fs::read(delivered).expect("read delivered video"),
        b"video fixture"
    );
    let db = state.core.db.get().unwrap();
    let source_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM memory_source_events WHERE source_task_id=?1 AND principal_id=?2",
            rusqlite::params![task_id, principal],
            |row| row.get(0),
        )
        .unwrap();
    let job_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM memory_jobs WHERE source_task_id=?1 AND principal_id=?2",
            rusqlite::params![task_id, principal],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((source_count, job_count), (2, 2));
    let assistant: String = db
        .query_row(
            "SELECT content FROM memories WHERE principal_id=?1 AND role='assistant'",
            [principal],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(assistant, "new resumed result");
}

#[test]
fn terminal_agent_loop_async_poll_projection_replaces_waiting_visible_ask_reply() {
    let state = state_with_tasks_table();
    let now = 9_700;
    let checkpoint_id =
        "agent-loop:ask-machine-terminal:round-1:step-1:async-job:local_process:poll-1";
    let mut seed = terminal_projection_seed(
        "ask-machine-terminal",
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now,
    );
    seed["task_lifecycle"]["poll_ref"] = json!("local_process:poll-1");
    seed["task_lifecycle"]["next_check_after"] = json!(2);
    seed["task_lifecycle"]["async_job_message_key"] = json!("clawd.task.async_job_pending");
    seed["task_lifecycle"]["async_timeout_policy"] = json!({
        "schema_version": 1,
        "policy_source": "async_job_contract",
        "adapter_kind": "local_process_poll",
        "effective_deadline_ts": now + 600,
        "remaining_seconds": 600,
        "expired": false
    });
    seed["task_checkpoint"]["resume_entrypoint"] = json!("poll_async_job");
    seed["text"] = json!("checkpoint accepted but not terminal");
    seed["messages"] = json!(["checkpoint accepted but not terminal"]);
    insert_task(&state, "ask-machine-terminal", "running", Some(&seed), now);
    activate_resume_owner(&state, "ask-machine-terminal", checkpoint_id, now, now + 30);

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        "ask-machine-terminal",
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now + 1,
        10,
    )
    .expect("claim completed projection")
    .expect("completed projection claimed");
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            "ask-machine-terminal",
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_completed",
            &json!({
                "schema_version": 1,
                "task_id": "ask-machine-terminal",
                "checkpoint_id": checkpoint_id,
                "executor_state": "executing_async_poll",
                "executor_action": "poll_async_job",
                "executor_status": "async_poll_adapter_pending",
                "dispatch_state": "ready_to_poll_async_job",
                "executor_result_status": "async_poll_completed",
                "result_projection_state": "project_async_poll_completed",
                "final_result_json": {
                    "status": "ok",
                    "job_id": "local_process:poll-1",
                    "output": "APP_ASYNC_SMOKE"
                }
            }),
            now + 2,
        )
        .expect("record completed projection")
    );

    let (status, error_text, result) =
        stored_task_status_error_result(&state, "ask-machine-terminal");
    assert_eq!(status, "succeeded");
    assert_eq!(error_text, None);
    let reply = result["messages"][0].as_str().expect("machine reply");
    assert_ne!(reply, "checkpoint accepted but not terminal");
    assert!(reply.contains("checkpoint_id"));
    assert!(reply.contains("poll_ref"));
    assert!(reply.contains("next_check_after"));
    assert_eq!(result["machine_reply"]["checkpoint_id"], checkpoint_id);
    assert_eq!(result["machine_reply"]["poll_ref"], "local_process:poll-1");
    assert_eq!(result["machine_reply"]["next_check_after"], 2);
    assert_eq!(
        result["machine_reply"]["adapter_kind"],
        "local_process_poll"
    );
    assert_eq!(
        result["machine_reply"]["async_timeout_policy"]["adapter_kind"],
        "local_process_poll"
    );
    assert_eq!(
        result["machine_reply"]["final_result_json"]["output"],
        "APP_ASYNC_SMOKE"
    );
    assert_eq!(
        result["task_journal"]["trace"]["step_results"][0]["executed_skill"],
        "run_cmd"
    );
    assert_eq!(
        result["task_journal"]["summary"]["task_metrics"]["tool_calls"],
        1
    );
    assert_eq!(result["task_lifecycle"]["state"], "succeeded");
}

#[test]
fn completed_agent_loop_async_poll_projects_successor_planner_checkpoint() {
    let state = state_with_tasks_table();
    let now = 9_800;
    let task_id = "ask-async-continuation";
    let checkpoint_id =
        "agent-loop:ask-async-continuation:round-1:step-1:async-job:provider:video:1";
    let successor_checkpoint_id = format!("{checkpoint_id}:completion");
    let mut seed = terminal_projection_seed(
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now,
    );
    seed["task_checkpoint"]["resume_entrypoint"] = json!("poll_async_job");
    insert_task(&state, task_id, "running", Some(&seed), now);
    activate_resume_owner(&state, task_id, checkpoint_id, now, now + 30);

    claim_recorded_paused_checkpoint_resume_dispatch_result_internal(
        &state,
        task_id,
        checkpoint_id,
        "executing_async_poll",
        "poll_async_job",
        "async_poll_adapter_pending",
        "ready_to_poll_async_job",
        "async_poll_completed",
        now + 1,
        10,
    )
    .expect("claim completion projection")
    .expect("completion projection claimed");
    let projection = json!({
        "schema_version": 1,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "executor_state": "executing_async_poll",
        "executor_action": "poll_async_job",
        "executor_status": "async_poll_adapter_pending",
        "dispatch_state": "ready_to_poll_async_job",
        "executor_result_status": "async_poll_completed",
        "result_projection_state": "project_async_poll_completed",
        "final_result_json": {
            "status": "Success",
            "file_id": "video-1"
        },
        "continuation_result_json": {
            "schema_version": 1,
            "task_lifecycle": {
                "schema_version": 1,
                "state": "background",
                "source": "async_job_completion_checkpoint",
                "resume_reason": "async_job_completed_continue_planning",
                "next_check_after": now + 2,
                "checkpoint_id": successor_checkpoint_id
            },
            "task_checkpoint": {
                "schema_version": 1,
                "checkpoint_id": successor_checkpoint_id,
                "boundary_context": {
                    "schema_version": 1,
                    "async_job_terminal_observation": {
                        "status": "succeeded",
                        "final_result_json": {
                            "status": "Success",
                            "file_id": "video-1"
                        }
                    }
                },
                "observations": [],
                "evidence_refs": [],
                "artifact_refs": [],
                "completed_side_effect_refs": ["video_generate:hash"],
                "budget": {
                    "round": 1,
                    "step": 1,
                    "llm_calls": 1,
                    "tool_calls": 1,
                    "elapsed_ms": 10
                },
                "resume_entrypoint": "next_planner_round"
            }
        }
    });
    assert!(
        record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal(
            &state,
            CLAIM_ATTEMPT,
            task_id,
            checkpoint_id,
            "executing_async_poll",
            "poll_async_job",
            "async_poll_adapter_pending",
            "ready_to_poll_async_job",
            "async_poll_completed",
            &projection,
            now + 2,
        )
        .expect("project successor checkpoint")
    );

    let (status, error_text, result) = stored_task_status_error_result(&state, task_id);
    assert_eq!(status, "running");
    assert_eq!(error_text, None);
    assert_eq!(result["task_lifecycle"]["state"], "background");
    assert_eq!(
        result["task_lifecycle"]["checkpoint_id"],
        successor_checkpoint_id
    );
    assert_eq!(
        result["task_checkpoint"]["resume_entrypoint"],
        "next_planner_round"
    );
    assert_eq!(
        result["task_lifecycle"]["resume_executor_result_projection"]["projection_result_status"],
        "rescheduled_checkpoint"
    );
    assert_eq!(
        result["task_journal"]["summary"]["task_metrics"]["tool_calls"],
        1
    );
}

#[test]
fn failed_agent_loop_async_poll_projects_recovery_checkpoint_instead_of_terminalizing() {
    let projection = json!({
        "executor_result_status": "async_poll_failed",
        "continuation_result_json": {
            "schema_version": 1,
            "task_lifecycle": {
                "schema_version": 1,
                "state": "background",
                "checkpoint_id": "agent-loop:task-1:failed:completion",
                "resume_reason": "async_job_failed_continue_recovery",
                "next_check_after": 100
            },
            "task_checkpoint": {
                "schema_version": 1,
                "checkpoint_id": "agent-loop:task-1:failed:completion",
                "boundary_context": {"schema_version": 1},
                "observations": [],
                "evidence_refs": [],
                "artifact_refs": [],
                "completed_side_effect_refs": [],
                "budget": {
                    "round": 1,
                    "step": 1,
                    "llm_calls": 1,
                    "tool_calls": 1,
                    "elapsed_ms": 10
                },
                "resume_entrypoint": "next_planner_round"
            }
        }
    });

    let (_, lifecycle, checkpoint) =
        deferred_dispatch_checkpoint_result(&projection, "agent-loop:task-1:failed")
            .expect("failed async capability should resume recovery planning");
    assert_eq!(lifecycle["state"], "background");
    assert_eq!(
        checkpoint.resume_entrypoint,
        crate::task_lifecycle::ResumeEntrypoint::NextPlannerRound
    );
}

#[path = "terminal_result_object_tests.rs"]
mod result_object_tests;
