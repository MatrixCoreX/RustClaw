use serde_json::json;

fn seeded_claimed_dispatch() -> crate::repo::ClaimedDispatchedPausedCheckpointResumeExecution {
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "task-seeded-terminal".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: Some("test-key".to_string()),
        channel: "telegram".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: json!({"text": "continue"}).to_string(),
    };
    let checkpoint = crate::task_lifecycle::TaskCheckpoint {
        schema_version: 1,
        checkpoint_id: "ckpt-seeded-terminal".to_string(),
        boundary_context: json!({"route_gate_kind": "execute"}),
        last_successful_round: Some(1),
        last_successful_step: Some("step_1".to_string()),
        pending_action: None,
        observations: Vec::new(),
        capability_results: Vec::new(),
        evidence_refs: Vec::new(),
        artifact_refs: Vec::new(),
        completed_side_effect_refs: vec!["write_file:tmp/report.txt".to_string()],
        budget: crate::task_lifecycle::CheckpointBudgetCounters {
            round: 1,
            step: 1,
            llm_calls: 2,
            tool_calls: 1,
            elapsed_ms: 100,
            llm_elapsed_ms: 100,
            tool_elapsed_ms: 0,
        },
        attempt_ledger: None,
        pending_async_job: None,
        repair_signal: None,
        resume_entrypoint: crate::task_lifecycle::ResumeEntrypoint::NextPlannerRound,
    };
    crate::repo::ClaimedDispatchedPausedCheckpointResumeExecution {
        task,
        task_id: "task-seeded-terminal".to_string(),
        checkpoint_id: "ckpt-seeded-terminal".to_string(),
        executor_state: "executing_planner_resume".to_string(),
        executor_action: "run_seeded_agent_loop".to_string(),
        executor_status: "seeded_loop_requires_provider_window".to_string(),
        dispatch_state: "ready_to_run_seeded_agent_loop".to_string(),
        dispatch_execution_state: "claimed_to_run_seeded_agent_loop".to_string(),
        resume_trigger: "worker_recovery".to_string(),
        resume_directive: "run_next_planner_round".to_string(),
        lease_expires_at: 100,
        handoff_claim_expires_at: 90,
        dispatch_claim_expires_at: 80,
        execution_plan: json!({
            "executor_action": "run_seeded_agent_loop",
            "checkpoint_id": "ckpt-seeded-terminal"
        }),
        dispatch_payload: json!({
            "dispatch_state": "ready_to_run_seeded_agent_loop",
            "checkpoint_id": "ckpt-seeded-terminal"
        }),
        dispatch_claim: json!({
            "dispatch_execution_state": "claimed_to_run_seeded_agent_loop",
            "checkpoint_id": "ckpt-seeded-terminal"
        }),
        task_checkpoint: checkpoint,
    }
}

#[test]
fn seeded_terminal_payload_preserves_host_reply_origin_without_changing_the_answer() {
    let claimed = seeded_claimed_dispatch();
    for is_llm in [true, false] {
        let reply = if is_llm {
            crate::AskReply::llm("Observed result".into())
        } else {
            crate::AskReply::non_llm("Observed result".into())
        };
        let result = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(reply),
        )
        .unwrap();
        assert_eq!(result["answer_is_llm_reply"], is_llm);
        assert_eq!(
            result["final_result_json"],
            json!({"text":"Observed result"})
        );
        assert!(result.get("text").is_none());
    }
}

fn async_poll_claimed_dispatch(
    expires_at: Option<i64>,
) -> crate::repo::ClaimedDispatchedPausedCheckpointResumeExecution {
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "task-async-poll".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: Some("test-key".to_string()),
        channel: "telegram".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: json!({"text": "continue"}).to_string(),
    };
    let checkpoint = crate::task_lifecycle::TaskCheckpoint {
        schema_version: 1,
        checkpoint_id: "ckpt-async-poll".to_string(),
        boundary_context: json!({"route_gate_kind": "execute"}),
        last_successful_round: Some(1),
        last_successful_step: Some("step_1".to_string()),
        pending_action: None,
        observations: Vec::new(),
        capability_results: Vec::new(),
        evidence_refs: Vec::new(),
        artifact_refs: Vec::new(),
        completed_side_effect_refs: Vec::new(),
        budget: crate::task_lifecycle::CheckpointBudgetCounters {
            round: 1,
            step: 1,
            llm_calls: 2,
            tool_calls: 1,
            elapsed_ms: 100,
            llm_elapsed_ms: 100,
            tool_elapsed_ms: 0,
        },
        attempt_ledger: None,
        pending_async_job: Some(crate::task_lifecycle::AsyncJobRef {
            job_id: "job-async-poll".to_string(),
            status: crate::task_lifecycle::AsyncJobStatus::Running,
            poll_after_seconds: 7,
            expires_at: expires_at.unwrap_or(2_000),
            runtime_deadline_at: None,
            retention_deadline_at: expires_at.or(Some(2_000)),
            cancel_ref: "cancel:job-async-poll".to_string(),
            message_key: "tool.msg.job.running".to_string(),
        }),
        repair_signal: None,
        resume_entrypoint: crate::task_lifecycle::ResumeEntrypoint::PollAsyncJob,
    };
    let mut execution_plan = json!({
        "executor_action": "poll_async_job",
        "checkpoint_id": "ckpt-async-poll",
        "job_id": "job-async-poll",
        "poll_after_seconds": 7,
        "cancel_ref": "cancel:job-async-poll",
        "message_key": "tool.msg.job.running"
    });
    if let Some(expires_at) = expires_at {
        execution_plan["expires_at"] = json!(expires_at);
    }
    crate::repo::ClaimedDispatchedPausedCheckpointResumeExecution {
        task,
        task_id: "task-async-poll".to_string(),
        checkpoint_id: "ckpt-async-poll".to_string(),
        executor_state: "executing_async_poll".to_string(),
        executor_action: "poll_async_job".to_string(),
        executor_status: "async_poll_adapter_pending".to_string(),
        dispatch_state: "ready_to_poll_async_job".to_string(),
        dispatch_execution_state: "claimed_to_poll_async_job".to_string(),
        resume_trigger: "worker_recovery".to_string(),
        resume_directive: "poll_async_job".to_string(),
        lease_expires_at: 100,
        handoff_claim_expires_at: 90,
        dispatch_claim_expires_at: 80,
        execution_plan,
        dispatch_payload: json!({
            "dispatch_state": "ready_to_poll_async_job",
            "checkpoint_id": "ckpt-async-poll",
            "job_id": "job-async-poll",
        }),
        dispatch_claim: json!({
            "dispatch_execution_state": "claimed_to_poll_async_job",
            "checkpoint_id": "ckpt-async-poll"
        }),
        task_checkpoint: checkpoint,
    }
}

fn finalize_claimed_dispatch(
    final_result_json: Option<serde_json::Value>,
) -> crate::repo::ClaimedDispatchedPausedCheckpointResumeExecution {
    let mut claimed = seeded_claimed_dispatch();
    claimed.executor_state = "executing_finalize".to_string();
    claimed.executor_action = "verify_and_finalize".to_string();
    claimed.executor_status = "checkpoint_finalize_executor_pending".to_string();
    claimed.dispatch_state = "ready_to_verify_and_finalize".to_string();
    claimed.dispatch_execution_state = "claimed_to_verify_and_finalize".to_string();
    claimed.resume_directive = "verify_and_finalize".to_string();
    claimed.task_checkpoint.resume_entrypoint =
        crate::task_lifecycle::ResumeEntrypoint::VerifyAndFinalize;
    claimed.execution_plan = json!({
        "executor_action": "verify_and_finalize",
        "checkpoint_id": "ckpt-seeded-terminal"
    });
    if let Some(final_result_json) = final_result_json {
        claimed.execution_plan["final_result_json"] = final_result_json;
    }
    claimed.dispatch_payload = json!({
        "dispatch_state": "ready_to_verify_and_finalize",
        "checkpoint_id": "ckpt-seeded-terminal"
    });
    claimed.dispatch_claim = json!({
        "dispatch_execution_state": "claimed_to_verify_and_finalize",
        "checkpoint_id": "ckpt-seeded-terminal"
    });
    claimed
}

#[test]
fn resumed_rejected_answer_without_retry_permission_projects_failure_for_main_and_child() {
    let claimed = seeded_claimed_dispatch();
    for payload in [
        json!({"text":"inspect"}),
        json!({"task_role":"subagent_child","child_task_contract":{"scope":{}}}),
    ] {
        let mut journal =
            crate::task_journal::TaskJournal::for_task("task-seeded-terminal", "ask", "inspect");
        journal.record_final_answer("candidate");
        journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Success);
        journal.record_answer_verification(
            crate::answer_verifier::AnswerVerificationOutcome::Failed(
                crate::answer_verifier::AnswerVerifierOut {
                    pass: false,
                    should_retry: false,
                    confidence: 0.99,
                    ..Default::default()
                },
            ),
            "candidate",
        );
        let mut reply = crate::AskReply::non_llm("candidate".into()).with_task_journal(journal);
        crate::finalize::enforce_terminal_ask_reply_status(true, &payload.to_string(), &mut reply);
        assert!(reply.should_fail_task);
        let result = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(reply),
        )
        .unwrap();
        assert_eq!(result["executor_result_status"], "seeded_loop_failed");
        assert_eq!(result["failure_result_json"]["text"], "candidate");
        assert_eq!(
            result["failure_result_json"]["task_journal"]["summary"]["final_status"],
            "failure"
        );
        assert_eq!(
            result["failure_result_json"]["task_journal"]["summary"]["answer_verification"]
                ["status"],
            "failed"
        );
    }
}

#[test]
fn resumed_child_clarification_is_unfinished_while_main_clarification_can_complete() {
    let claimed = seeded_claimed_dispatch();
    for child in [false, true] {
        let payload = if child {
            json!({"task_role":"subagent_child","child_task_contract":{"scope":{}}})
        } else {
            json!({"text":"inspect"})
        };
        let mut journal =
            crate::task_journal::TaskJournal::for_task("task-seeded-terminal", "ask", "inspect");
        journal.record_final_answer("need input");
        journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Clarify);
        let mut reply = crate::AskReply::non_llm("need input".into()).with_task_journal(journal);
        crate::finalize::enforce_terminal_ask_reply_status(true, &payload.to_string(), &mut reply);
        assert_eq!(reply.should_fail_task, child);
        if child {
            let error: serde_json::Value =
                serde_json::from_str(reply.error_text.as_ref().unwrap()).unwrap();
            assert_eq!(error["error_code"], "child_task_needs_parent_input");
        }
        let result = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(reply),
        )
        .unwrap();
        assert_eq!(
            result["executor_result_status"],
            if child {
                "seeded_loop_failed"
            } else {
                "seeded_loop_completed"
            }
        );
    }
}

#[test]
fn resumed_child_cannot_complete_with_prose_when_parent_requires_machine_fields() {
    let claimed = seeded_claimed_dispatch();
    let payload = json!({"task_role":"subagent_child","child_task_contract":{
        "scope":{},"result_contract":{"output_format":"machine_json","required_keys":["name","line"]}
    }});
    for (answer, should_fail) in [
        ("name is Panel on line 9", true),
        (r#"{"name":"Panel","line":9}"#, false),
    ] {
        let mut journal =
            crate::task_journal::TaskJournal::for_task("task-seeded-terminal", "ask", "inspect");
        journal.record_final_answer(answer);
        journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Success);
        journal.record_answer_verification(
            crate::answer_verifier::AnswerVerificationOutcome::Passed(Some(
                crate::answer_verifier::AnswerVerifierOut {
                    pass: true,
                    confidence: 0.99,
                    ..Default::default()
                },
            )),
            answer,
        );
        let mut reply = crate::AskReply::non_llm(answer.into()).with_task_journal(journal);
        crate::finalize::enforce_terminal_ask_reply_status(true, &payload.to_string(), &mut reply);
        assert_eq!(reply.should_fail_task, should_fail);
        if should_fail {
            let error: serde_json::Value =
                serde_json::from_str(reply.error_text.as_ref().unwrap()).unwrap();
            assert_eq!(error["error_code"], "child_task_result_contract_invalid");
        }
        let result = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(reply),
        )
        .unwrap();
        assert_eq!(
            result["executor_result_status"],
            if should_fail {
                "seeded_loop_failed"
            } else {
                "seeded_loop_completed"
            }
        );
    }
}

#[test]
fn seeded_agent_loop_terminal_payload_is_machine_only_for_success_and_failure() {
    let claimed = seeded_claimed_dispatch();
    let mut journal =
        crate::task_journal::TaskJournal::for_task("task-seeded-terminal", "ask", "continue");
    journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Success);
    let success = crate::AskReply::non_llm("ok".to_string())
        .with_messages(vec!["observed_step".to_string()])
        .with_task_journal(journal);

    let payload = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
        &claimed,
        Ok(success),
    )
    .expect("seeded loop success payload");
    assert_eq!(payload["executor_result_status"], "seeded_loop_completed");
    assert!(payload.get("text").is_none());
    assert!(payload.get("error_text").is_none());
    assert_eq!(payload["final_result_json"]["text"], "ok");
    assert_eq!(payload["final_result_json"]["messages"][0], "observed_step");
    assert!(
        payload["final_result_json"].get("task_journal").is_some(),
        "success payload should preserve journal evidence for projection"
    );

    let failed = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
        &claimed,
        Err("provider raw failure must not be copied".to_string()),
    )
    .expect("seeded loop failure payload");
    assert_eq!(failed["executor_result_status"], "seeded_loop_failed");
    assert_eq!(failed["error_code"], "seeded_loop_runtime_error");
    assert_eq!(
        failed["message_key"],
        "clawd.task.seeded_loop_runtime_error"
    );
    assert!(failed.get("text").is_none());
    assert!(failed.get("error_text").is_none());
    assert!(failed.get("raw_error").is_none());
}

#[test]
fn seeded_agent_loop_failed_reply_preserves_new_evidence_and_call_count() {
    let claimed = seeded_claimed_dispatch();
    let mut journal = crate::task_journal::TaskJournal::for_task(
        &claimed.task_id,
        "ask",
        "verify the exact content",
    );
    journal.record_final_status(crate::task_journal::TaskJournalFinalStatus::Failure);
    journal.record_llm_calls_per_task(12);
    journal.push_step_result(&crate::executor::StepExecutionResult {
        step_id: "step_3".to_string(),
        skill: "read_text_range".to_string(),
        status: crate::executor::StepExecutionStatus::Ok,
        output: Some(json!({"content_bytes": 18}).to_string()),
        error: None,
        started_at: 10,
        finished_at: 11,
    });
    journal.record_answer_verifier_summary(crate::answer_verifier::AnswerVerifierOut {
        pass: false,
        missing_evidence_fields: vec!["requested_result".to_string()],
        answer_incomplete_reason: "requested_result_not_observed".to_string(),
        should_retry: false,
        retry_instruction: String::new(),
        confidence: 0.93,
    });
    let expected = journal.attach_to_result(json!({"text": "partial result"}));
    let reply = crate::AskReply::non_llm("partial result".to_string())
        .with_task_journal(journal)
        .with_failure("raw internal error must not leak");
    let payload = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
        &claimed,
        Ok(reply),
    )
    .unwrap();
    assert_eq!(payload["executor_result_status"], "seeded_loop_failed");
    assert_eq!(payload["error_code"], "seeded_loop_answer_marked_failed");
    assert_eq!(payload["source_error_present"], true);
    assert_eq!(payload["failure_result_json"], expected);
    assert!(payload.get("final_result_json").is_none());
    assert!(!payload
        .to_string()
        .contains("raw internal error must not leak"));
}

#[test]
fn seeded_agent_loop_with_new_checkpoint_is_deferred_not_terminal() {
    let claimed = seeded_claimed_dispatch();
    let mut journal =
        crate::task_journal::TaskJournal::for_task("task-seeded-terminal", "ask", "continue");
    journal.record_task_lifecycle(json!({
        "schema_version": 1,
        "state": "background",
        "checkpoint_id": "ckpt-seeded-next",
        "resume_reason": "provider_window",
        "next_check_after": 9_999_999_999_i64
    }));
    let mut next_checkpoint = claimed.task_checkpoint.clone();
    next_checkpoint.checkpoint_id = "ckpt-seeded-next".to_string();
    journal.record_task_checkpoint(next_checkpoint.to_machine_json());
    let reply = crate::AskReply::non_llm("waiting".to_string())
        .with_task_journal(journal)
        .with_failure("provisional reply must not terminate a valid checkpoint");
    assert!(
        super::dispatch_result::seeded_terminal_journal_record(&claimed.task_id, &reply).is_none()
    );

    let payload = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
        &claimed,
        Ok(reply),
    )
    .expect("seeded loop deferred payload");
    assert_eq!(payload["executor_result_status"], "seeded_loop_deferred");
    assert!(payload.get("error_code").is_none());
    assert_eq!(payload["deferred_checkpoint_id"], "ckpt-seeded-next");
    assert_eq!(payload["deferred_lifecycle_state"], "background");
    assert_eq!(
        payload["final_result_json"]["task_journal"]["summary"]["task_checkpoint"]["checkpoint_id"],
        "ckpt-seeded-next"
    );
    assert!(payload.get("text").is_none());
    assert!(payload.get("error_text").is_none());
}

#[test]
fn seeded_terminal_journal_keeps_digest_bound_execution_streams_before_projection() {
    let claimed = seeded_claimed_dispatch();
    for failed in [false, true] {
        let mut journal =
            crate::task_journal::TaskJournal::for_task(&claimed.task_id, "ask", "fixture");
        for n in 0..20 {
            journal.push_step_result(&crate::executor::StepExecutionResult {
                step_id: format!("step_{n}"),
                skill: "fixture_tool".to_string(),
                status: crate::executor::StepExecutionStatus::Ok,
                output: Some(json!({"items": vec!["x".repeat(500); 80]}).to_string()),
                error: None,
                started_at: n,
                finished_at: n + 1,
            });
        }
        let expected = journal.to_log_json();
        let mut answer = crate::AskReply::non_llm("fixture".to_string()).with_task_journal(journal);
        answer.should_fail_task = failed;
        let (phase, record) =
            super::dispatch_result::seeded_terminal_journal_record(&claimed.task_id, &answer)
                .unwrap();
        assert_eq!(phase, if failed { "failure" } else { "finalize" });
        assert_eq!(record, expected);
        let payload = super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(answer),
        )
        .unwrap();
        let field = if failed {
            "failure_result_json"
        } else {
            "final_result_json"
        };
        let meta = &payload[field]["task_journal"]["trace"]["trace_storage"];
        assert_eq!(meta["truncated"], true);
        for name in ["step_results", "capability_results"] {
            let raw = serde_json::to_vec(&record["trace"][name]).unwrap();
            let hash = raw.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            });
            assert_eq!(meta["evidence_streams"][name], format!("fnv64:{hash:016x}"));
        }
    }
}

#[test]
fn seeded_terminal_journal_rejects_missing_or_foreign_identity() {
    let mut answer = crate::AskReply::non_llm("fixture".to_string());
    assert!(super::dispatch_result::seeded_terminal_journal_record("task", &answer).is_none());
    for (id, kind) in [("other", "ask"), ("task", "run_skill")] {
        answer.task_journal = Some(crate::task_journal::TaskJournal::for_task(
            id, kind, "fixture",
        ));
        assert!(super::dispatch_result::seeded_terminal_journal_record("task", &answer).is_none());
    }
}

#[test]
fn seeded_agent_loop_provider_wait_preserves_checkpoint_and_completed_effects() {
    let claimed = seeded_claimed_dispatch();
    let blocker = crate::TaskProviderBlocker {
        provider: "vendor-test".to_string(),
        status_code: "provider_retryable_response".to_string(),
        retry_after_seconds: 30,
        external_provider_blocked: true,
        message_key: "provider.temporarily_unavailable".to_string(),
    };

    let payload = super::dispatch_result::seeded_agent_loop_provider_wait_dispatch_result_payload(
        &claimed, &blocker, 1_000,
    )
    .expect("provider wait payload");

    assert_eq!(payload["executor_result_status"], "seeded_loop_deferred");
    assert_eq!(payload["deferred_checkpoint_id"], claimed.checkpoint_id);
    assert_eq!(payload["deferred_lifecycle_state"], "waiting");
    assert_eq!(
        payload["defer_reason_code"],
        "provider_blocker_wait_background"
    );
    assert_eq!(payload["retry_after_seconds"], 30);
    assert_eq!(payload["next_check_after"], 1_030);
    assert_eq!(payload["completed_side_effect_count"], 1);
    assert_eq!(
        payload["provider_status"]["status_code"],
        "provider_retryable_response"
    );
    assert!(payload.get("error_code").is_none());
    assert!(payload.get("text").is_none());
    assert!(payload.get("error_text").is_none());
}

#[test]
fn seeded_agent_loop_terminal_payload_rejects_text_leaks_in_claim_chain() {
    let mut claimed = seeded_claimed_dispatch();
    claimed.dispatch_claim = json!({"text": "leak"});
    assert!(
        super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &claimed,
            Ok(crate::AskReply::non_llm("ok".to_string())),
        )
        .is_none()
    );
}

#[test]
fn async_poll_dispatch_result_reschedules_and_renews_stale_retention() {
    let active = async_poll_claimed_dispatch(Some(1_050));
    let rescheduled = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &active, 1_000, 90,
    )
    .expect("active async poll payload");
    assert_eq!(
        rescheduled["executor_result_status"],
        "async_poll_rescheduled"
    );
    assert_eq!(rescheduled["next_check_after"], 1_050);
    assert_eq!(
        rescheduled["defer_reason_code"],
        "async_poll_adapter_pending"
    );
    assert!(rescheduled.get("text").is_none());
    assert!(rescheduled.get("error_text").is_none());

    let expired = async_poll_claimed_dispatch(Some(999));
    let renewed = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &expired, 1_000, 90,
    )
    .expect("stale retention is renewed");
    assert_eq!(renewed["executor_result_status"], "async_poll_rescheduled");
    assert_eq!(renewed["defer_reason_code"], "async_poll_adapter_pending");
    assert_eq!(renewed["retention_renewed"], true);
    assert_eq!(renewed["retention_deadline_at"], 1_360);
    assert_eq!(renewed["next_check_after"], 1_090);
    assert!(renewed.get("error_code").is_none());
    assert!(renewed.get("text").is_none());
    assert!(renewed.get("error_text").is_none());
}

#[test]
fn async_poll_dispatch_result_fails_missing_expiry_as_machine_contract_gap() {
    let invalid = async_poll_claimed_dispatch(None);
    let failed = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &invalid, 1_000, 90,
    )
    .expect("invalid async poll payload");
    assert_eq!(failed["executor_result_status"], "async_poll_failed");
    assert_eq!(failed["error_code"], "async_poll_invalid_contract");
    assert_eq!(
        failed["message_key"],
        "clawd.task.async_poll_invalid_contract"
    );
    assert!(failed.get("text").is_none());
    assert!(failed.get("error_text").is_none());
}

#[test]
fn checkpoint_finalize_dispatch_result_uses_precomputed_final_result_or_machine_failure() {
    let completed = finalize_claimed_dispatch(Some(json!({
        "text": "precomputed final",
        "task_journal": {
            "summary": {
                "final_status": "success"
            }
        }
    })));
    let completed_payload =
        super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
            &completed, 1_000, 90,
        )
        .expect("finalize completed payload");
    assert_eq!(
        completed_payload["executor_result_status"],
        "finalize_completed"
    );
    assert_eq!(
        completed_payload["reason_code"],
        "checkpoint_finalize_completed"
    );
    assert_eq!(
        completed_payload["final_result_json"]["text"],
        "precomputed final"
    );
    assert!(completed_payload.get("text").is_none());
    assert!(completed_payload.get("error_text").is_none());

    let missing = finalize_claimed_dispatch(None);
    let failed = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &missing, 1_000, 90,
    )
    .expect("finalize missing result payload");
    assert_eq!(failed["executor_result_status"], "finalize_failed");
    assert_eq!(
        failed["error_code"],
        "checkpoint_finalize_missing_final_result"
    );
    assert_eq!(
        failed["message_key"],
        "clawd.task.checkpoint_finalize_missing_final_result"
    );
    assert!(failed.get("final_result_json").is_none());
    assert!(failed.get("text").is_none());
    assert!(failed.get("error_text").is_none());
}

#[test]
fn checkpoint_finalize_dispatch_result_projects_structured_observation_answer() {
    let mut from_journal = finalize_claimed_dispatch(None);
    from_journal.task_checkpoint.observations.push(json!({
        "source": "finalizer",
        "task_journal": {
            "summary": {
                "final_status": "success",
                "final_answer": "journal-backed final"
            }
        }
    }));
    let journal_payload = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &from_journal,
        1_000,
        90,
    )
    .expect("journal final answer payload");
    assert_eq!(
        journal_payload["executor_result_status"],
        "finalize_completed"
    );
    assert_eq!(
        journal_payload["final_result_json"]["text"],
        "journal-backed final"
    );
    assert!(
        journal_payload["final_result_json"]
            .get("task_journal")
            .is_some(),
        "task journal evidence should be preserved"
    );
    assert!(journal_payload.get("text").is_none());
    assert!(journal_payload.get("error_text").is_none());

    let mut from_answer = finalize_claimed_dispatch(None);
    from_answer.task_checkpoint.observations.push(json!({
        "source": "finalizer",
        "answer": {
            "text": "answer-object final",
            "messages": ["answer-object final"]
        }
    }));
    let answer_payload = super::dispatch_result::paused_checkpoint_resume_dispatch_result_payload(
        &from_answer,
        1_000,
        90,
    )
    .expect("answer object payload");
    assert_eq!(
        answer_payload["executor_result_status"],
        "finalize_completed"
    );
    assert_eq!(
        answer_payload["final_result_json"]["text"],
        "answer-object final"
    );
    assert_eq!(
        answer_payload["final_result_json"]["messages"][0],
        "answer-object final"
    );
    assert!(answer_payload.get("text").is_none());
    assert!(answer_payload.get("error_text").is_none());
}

#[test]
fn seeded_failure_preserves_safe_diagnostics_without_private_details() {
    let dispatch = |raw: String| {
        super::dispatch_result::seeded_agent_loop_terminal_dispatch_result_payload(
            &seeded_claimed_dispatch(),
            Err(raw),
        )
        .unwrap()
    };
    let failure = dispatch(
        json!({"error_code":"administrator_token_budget_exhausted",
        "retryable":false,"remaining_tokens":8000,"required_token_bound":56423,
        "error_text":"private-input","provider_url":"private-address"})
        .to_string(),
    );
    let detail = &failure["failure_detail"];
    assert_eq!(failure["error_code"], "seeded_loop_runtime_error");
    assert_eq!(detail["category"], "budget");
    assert_eq!(detail["required_token_bound"], 56423);
    assert_eq!(detail["source_retryable"], false);
    assert!(!failure.to_string().contains("private-"));
    for raw in [
        "private-input",
        r#"{"error_code":"private-input","retryable":true}"#,
    ] {
        let failure = dispatch(raw.into());
        assert!(!failure.to_string().contains("private-input"));
        assert_eq!(
            failure["failure_detail"],
            json!({"schema_version":1,"phase":"execution"})
        );
    }
}
