use super::*;

#[path = "verification_resume_answer_repair_tests.rs"]
mod answer_repair_tests;

fn bound() -> (AppState, ClaimedTask, crate::task_lifecycle::TaskCheckpoint) {
    let state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let task = ClaimedTask {
        claim_attempt: 1,
        task_id: uuid::Uuid::new_v4().to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: json!({"text":"fixture"}).to_string(),
    };
    let mut loop_state = LoopState::default();
    loop_state
        .successful_action_fingerprints
        .insert("completed-write".into(), 1);
    let mut journal = crate::finalize::build_from_loop_state(
        &task,
        "fixture",
        &loop_state,
        None,
        None,
        true,
        "candidate",
        TaskJournalFinalStatus::Success,
    );
    journal.record_answer_verification(
        AnswerVerificationOutcome::Unavailable {
            error_code: "answer_verifier_provider_unavailable",
            retryable: true,
        },
        "candidate",
    );
    let mut value = verification_checkpoint_payload(&task, &loop_state)["task_checkpoint"].clone();
    bind_checkpoint(&state, &task, &journal, &mut value);
    (state, task, serde_json::from_value(value).unwrap())
}

#[test]
fn exact_candidate_request_revision_and_evidence_are_required() {
    let (_, task, cp) = bound();
    assert_eq!(
        binding_matches(&cp, &task, "fixture", &Value::Null),
        Some("candidate".into())
    );
    assert!(binding_matches(&cp, &task, "changed request", &Value::Null).is_none());
    assert!(binding_matches(
        &cp,
        &task,
        "fixture",
        &json!({"instruction_revision":2,"execution_epoch":1})
    )
    .is_none());
    let mut corrupt = cp.clone();
    corrupt.boundary_context["verification_resume"]["candidate"] = json!("changed");
    assert!(binding_matches(&corrupt, &task, "fixture", &Value::Null).is_none());
    let mut corrupt = cp.clone();
    corrupt.completed_side_effect_refs.clear();
    assert!(binding_matches(&corrupt, &task, "fixture", &Value::Null).is_none());
    let mut corrupt = cp.clone();
    corrupt.boundary_context["agent_loop_resume_state"]["round_traces"] = json!([{"round_no":99}]);
    assert!(binding_matches(&corrupt, &task, "fixture", &Value::Null).is_none());
    let mut changed = task.clone();
    changed.payload_json = json!({"text":"new"}).to_string();
    assert!(binding_matches(&cp, &changed, "fixture", &Value::Null).is_none());
}

#[test]
fn incomplete_step_evidence_returns_to_planning_without_claiming_verification() {
    let (_, task, mut cp) = bound();
    cp.boundary_context["verification_resume"]["complete_step_evidence"] = json!(false);
    assert!(binding_matches(&cp, &task, "fixture", &Value::Null).is_none());
}

#[test]
fn verification_checkpoint_clones_share_the_private_snapshot() {
    let (_, task, _) = bound();
    let journal = crate::finalize::build_from_loop_state(
        &task,
        "fixture",
        &LoopState::default(),
        None,
        None,
        true,
        "answer",
        TaskJournalFinalStatus::Success,
    );
    let cloned = journal.clone();
    assert!(std::sync::Arc::ptr_eq(
        journal.answer_verification_checkpoint.as_ref().unwrap(),
        cloned.answer_verification_checkpoint.as_ref().unwrap()
    ));
}

#[tokio::test]
async fn provider_recovery_resumes_persisted_verification_without_replaying_tools() {
    use axum::response::IntoResponse;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    let available = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let ready = available.clone();
    let counter = calls.clone();
    let app=axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
        let ready=ready.clone();let counter=counter.clone();
        async move {
            counter.fetch_add(1,Ordering::SeqCst);
            // A planner call would contain tools; only the verifier is permitted.
            assert!(body.get("tools").is_none());
            if !ready.load(Ordering::SeqCst) {
                return (axum::http::StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")], axum::Json(json!({"error":{"code":"rate_limit_exceeded","type":"rate_limit_error"}}))).into_response();
            }
            let verdict=json!({"operation_checks":[],"output_field_checks":[],"pass":true,"missing_evidence_fields":[],"answer_incomplete_reason":"","should_retry":false,"retry_instruction":"","confidence":0.99});
            (axum::http::StatusCode::OK,axum::Json(json!({"choices":[{"message":{"role":"assistant","content":verdict.to_string()},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}))).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    struct Server(tokio::task::JoinHandle<()>);
    impl Drop for Server {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _server = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap()
    }));
    let mut state = AppState::test_default_with_fixture_provider()
        .with_seeded_db_schema()
        .with_prompt_layers_installed();
    let mut provider =
        crate::providers::fixture_replay::build_fixture_replay_runtime("verification-fixture");
    let p = Arc::get_mut(&mut provider).unwrap();
    p.config.provider_type = "openai_compat".into();
    p.config.base_url = base;
    p.client = reqwest::Client::builder().no_proxy().build().unwrap();
    state.core.llm_providers = vec![provider];
    state.core.active_provider_type = Some("openai_compat".into());
    state.seed_test_auth_identity("verification-owner", "admin");
    let identity = crate::resolve_auth_identity_by_key(&state, "verification-owner")
        .unwrap()
        .unwrap();
    let (_, mut task, _) = bound();
    task.user_key = Some(identity.user_key.clone());
    state.core.db.get().unwrap().execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at,lease_owner,claim_attempt) VALUES (?1,1,2,?2,?3,'ui','ask',?4,'running','1','1',?5,1)",rusqlite::params![task.task_id,identity.user_key,identity.principal_id,task.payload_json,state.worker.worker_id]).unwrap();
    let mut prior = LoopState::default();
    prior
        .round_traces
        .push(crate::task_journal::TaskJournalRoundTrace {
            round_no: 1,
            plan_result: Some(crate::PlanResult {
                goal: "fixture".into(),
                missing_slots: Vec::new(),
                needs_confirmation: false,
                output_contract: None,
                steps: Vec::new(),
                planner_notes: String::new(),
                plan_kind: crate::PlanKind::Single,
                raw_plan_text: String::new(),
            }),
            ..Default::default()
        });
    prior.tool_calls_total = 1;
    prior.total_steps_executed = 1;
    prior
        .successful_action_fingerprints
        .insert("completed-write".into(), 1);
    prior
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".into(),
            skill: "fs_basic".into(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(r#"{"extra":{"action":"stat","exists":true}}"#.into()),
            error: None,
            started_at: 1,
            finished_at: 2,
        });
    let mut journal = crate::finalize::build_from_loop_state(
        &task,
        "fixture",
        &prior,
        None,
        None,
        true,
        "candidate",
        TaskJournalFinalStatus::Success,
    );
    journal.record_answer_verification(
        AnswerVerificationOutcome::Unavailable {
            error_code: "answer_verifier_provider_unavailable",
            retryable: true,
        },
        "candidate",
    );
    // Exercise the real provider-blocker handoff, not a manually bound shortcut.
    let source = AskReply::non_llm("candidate".into()).with_task_journal(journal);
    state.note_task_provider_blocker(
        &task.task_id,
        crate::TaskProviderBlocker {
            provider: "verification-fixture".into(),
            status_code: "provider_transport_error".into(),
            retry_after_seconds: 1,
            external_provider_blocked: true,
            message_key: "agent.answer_verification.unavailable".into(),
        },
    );
    assert!(
        super::super::model_blocker_checkpoint::checkpoint_blocked_model_error(
            &state, &task, &mut prior,
        )
        .unwrap()
    );
    let handoff = super::super::loop_control::checkpoint_handoff_reply_with_verification(
        &state, &task, "fixture", &prior, None, &source,
    );
    // Enter the real outer finalizer. A generic waiting checkpoint must not
    // short-circuit persistence before the verification binding is prepared.
    crate::finalize::finalize_ask_result(
        &state,
        &task,
        &json!({"text":"fixture"}),
        "fixture",
        "fixture",
        None,
        "fixture",
        None,
        &[],
        None,
        Ok(handoff),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let persisted: String = state
        .core
        .db
        .get()
        .unwrap()
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id=?1",
            [&task.task_id],
            |row| row.get(0),
        )
        .unwrap();
    let persisted: Value = serde_json::from_str(&persisted).unwrap();
    let cp = crate::task_lifecycle::task_checkpoint_from_result_json(&persisted)
        .expect("production checkpoint decoder must recover the persisted verification binding");
    let checkpoint = serde_json::to_value(&cp).unwrap();
    assert!(checkpoint["boundary_context"]["verification_resume"].is_object());
    assert_eq!(
        checkpoint["boundary_context"]["agent_loop_resume_state"]["stage"],
        "verification"
    );
    assert_eq!(
        checkpoint["boundary_context"]["verification_resume"]["candidate"],
        "candidate"
    );
    // Model the next worker claim after the production persistence path released it.
    task.claim_attempt += 1;
    assert_eq!(state.core.db.get().unwrap().execute(
        "UPDATE tasks SET lease_owner=?2,lease_expires_at=?3,claim_attempt=?4 WHERE task_id=?1 AND lease_owner IS NULL",
        rusqlite::params![task.task_id,state.worker.worker_id,i64::MAX,task.claim_attempt],
    ).unwrap(),1);
    let waiting = try_resume(&state, &task, "fixture", None, &cp, &mut prior)
        .await
        .unwrap()
        .unwrap();
    assert!(waiting.text.is_empty());
    let persisted = waiting.task_journal.unwrap().task_checkpoint.unwrap();
    // Serialize/deserialize the durable checkpoint, not the live in-memory binding.
    let cp = serde_json::from_slice(&serde_json::to_vec(&persisted).unwrap()).unwrap();
    // A provider becoming ready does not cancel its previous Retry-After.
    // Keep the same runtime and cross the cooldown before resuming verification.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let breaker = &state.core.llm_providers[0].breaker;
    let throttled = breaker.snapshot();
    assert_eq!(throttled.state, "open");
    assert_eq!(throttled.current_cooldown_ms, 60_000);
    assert!(throttled.remaining_cooldown_ms > 0);
    available.store(true, Ordering::SeqCst);
    breaker.expire_cooldown_for_test();
    let reply = run_agent_with_tools_seeded(&state, &task, "fixture", "fixture", None, &cp, &[])
        .await
        .unwrap();
    assert_eq!(reply.text, "candidate");
    let journal = reply.task_journal.as_ref().unwrap();
    assert_eq!(journal.step_results.len(), 1);
    assert_eq!(journal.rounds.len(), 1);
    assert_eq!(journal.rounds[0].round_no, 1);
    assert_eq!(
        journal.to_trace_json()["rounds"][0]["decision_envelope"]["source"],
        "planner_round_action"
    );
    assert_eq!(
        journal.answer_verification.as_ref().unwrap().status,
        crate::answer_verifier::AnswerVerificationStatus::Passed
    );
    assert_eq!(prior.tool_calls_total, 1);
    assert_eq!(
        prior.successful_action_fingerprints.get("completed-write"),
        Some(&1)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(breaker.snapshot().state, "closed");
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE auth_keys SET enabled=0 WHERE user_key=?1",
            [&identity.user_key],
        )
        .unwrap();
    assert_eq!(
        try_resume(&state, &task, "fixture", None, &cp, &mut prior)
            .await
            .err()
            .unwrap(),
        "verification_resume_authorization_revoked"
    );
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE tasks SET status='canceled' WHERE task_id=?1",
            [&task.task_id],
        )
        .unwrap();
    assert!(try_resume(&state, &task, "fixture", None, &cp, &mut prior)
        .await
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

async fn format_retry_scenario(invalid_calls: usize, invalid_audit: bool) {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
        let count = count.clone();
        async move {
            assert!(body.get("tools").is_none(), "resume must not invoke a planner/tool turn");
            let call = count.fetch_add(1, Ordering::SeqCst);
            if call > 0 {
                let prompt = body["messages"].as_array().unwrap().iter()
                    .filter_map(|message| message["content"].as_str())
                    .collect::<Vec<_>>().join("\n");
                assert!(prompt.contains("\"verification_retry_context\""));
                assert!(prompt.contains(&format!("\"invalid_response_count\":{call}")),
                    "the verifier must receive the persisted attempt count");
            }
            let mut verdict = json!({"operation_checks":[],"output_field_checks":[],"pass":true,
                "missing_evidence_fields":[],"answer_incomplete_reason":"","should_retry":false,
                "retry_instruction":"","confidence":0.99});
            if invalid_audit {
                verdict["operation_checks"] = json!([{
                    "requested_operation":"Observe the expected nonzero child probe",
                    "required_dispatches":[{"action_type":"call_capability","action_ref":"system.run_command"}],
                    "evidence_step_ids":["step_1"],"method_observed":call>invalid_calls,
                    "result_observed":true,"blocked":call<=invalid_calls,
                }]);
            } else if call <= invalid_calls {
                verdict["unexpected_field"] = json!(true);
            }
            axum::Json(json!({"choices":[{"message":{"role":"assistant","content":verdict.to_string()},
                "finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    struct Server(tokio::task::JoinHandle<()>);
    impl Drop for Server {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _server = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap()
    }));
    let mut state = AppState::test_default_with_fixture_provider()
        .with_seeded_db_schema()
        .with_prompt_layers_installed();
    let mut provider = crate::providers::fixture_replay::build_fixture_replay_runtime(
        "verification-format-fixture",
    );
    let p = Arc::get_mut(&mut provider).unwrap();
    p.config.provider_type = "openai_compat".into();
    p.config.base_url = base;
    p.client = reqwest::Client::builder().no_proxy().build().unwrap();
    state.core.llm_providers = vec![provider];
    state.core.active_provider_type = Some("openai_compat".into());
    state.seed_test_auth_identity("verification-owner", "admin");
    let identity = crate::resolve_auth_identity_by_key(&state, "verification-owner")
        .unwrap()
        .unwrap();
    let (_, mut task, _) = bound();
    task.user_key = Some(identity.user_key.clone());
    state.core.db.get().unwrap().execute("INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at,lease_owner,claim_attempt) VALUES (?1,1,2,?2,?3,'ui','ask',?4,'running','1','1',?5,1)",rusqlite::params![task.task_id,identity.user_key,identity.principal_id,task.payload_json,state.worker.worker_id]).unwrap();
    let mut prior = LoopState::default();
    prior
        .successful_action_fingerprints
        .insert("completed-write".into(), 1);
    prior.tool_calls_total = 1;
    prior
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "step_1".into(),
            skill: "fs_basic".into(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(r#"{"extra":{"action":"stat","exists":true}}"#.into()),
            error: None,
            started_at: 1,
            finished_at: 2,
        });
    if invalid_audit {
        prior.executed_step_results[0].skill = "run_cmd".into();
        prior.executed_step_results[0].output = Some(
            json!({
                "extra":{"exit_code":0,"stdout":"{\"returncode\":1}"}
            })
            .to_string(),
        );
        prior.task_observations.push(json!({
            "schema_version":1,"owner_layer":"task_journal",
            "observation_kind":"checkpoint_step_provenance","step_id":"step_1",
            "requested_action_type":"call_capability","requested_capability":"system.run_command",
            "resolved_capability":"system.run_command","resolved_tool_or_skill":"run_cmd",
            "dispatch_executed":true,
        }));
    }
    let seed = verification_checkpoint_payload(&task, &prior)["task_checkpoint"].clone();
    let seed = serde_json::from_value(seed).unwrap();
    let plan = crate::PlanResult {
        goal: "fixture".into(),
        missing_slots: Vec::new(),
        needs_confirmation: false,
        output_contract: None,
        steps: vec![crate::PlanStep {
            step_id: "reply".into(),
            action_type: "respond".into(),
            skill: "respond".into(),
            args: json!({"content":"candidate"}),
            depends_on: Vec::new(),
            why: String::new(),
        }],
        planner_notes: String::new(),
        plan_kind: crate::PlanKind::Single,
        raw_plan_text: String::new(),
    };
    // Exercise late verification in the actual seeded loop. Its reply goes
    // straight to resume projection, without the outer ask finalizer.
    let handoff = super::super::loop_control::run_agent_with_loop_seeded_direct_plan(
        &state,
        &task,
        "fixture",
        "fixture",
        None,
        &seed,
        &plan,
        &[],
    )
    .await
    .unwrap();
    assert!(handoff.text.is_empty());
    let journal = handoff.task_journal.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(journal.answer_verification_checkpoint_prepared);
    assert_eq!(journal.task_lifecycle.as_ref().unwrap()["state"], "waiting");
    assert_eq!(journal.step_results.len(), 2);
    let mut checkpoint: crate::task_lifecycle::TaskCheckpoint =
        serde_json::from_value(journal.task_checkpoint.unwrap()).unwrap();
    // The seeded loop really executes the terminal respond action. Preserve
    // its receipt along with the earlier write across every verifier retry.
    assert_eq!(
        checkpoint.completed_side_effect_refs,
        vec!["completed-write", "respond:candidate"]
    );
    for attempt in 0..2 {
        let reply = run_agent_with_tools_seeded(
            &state,
            &task,
            "fixture",
            "fixture",
            None,
            &checkpoint,
            &[],
        )
        .await
        .unwrap();
        let journal = reply.task_journal.as_ref().unwrap();
        assert_eq!(journal.step_results.len(), 2);
        if attempt >= invalid_calls {
            assert_eq!(reply.text, "candidate");
            assert_eq!(
                journal.answer_verification.as_ref().unwrap().status,
                crate::answer_verifier::AnswerVerificationStatus::Passed
            );
            break;
        }
        assert!(reply.text.is_empty());
        let expected_count = attempt + 2;
        assert_eq!(
            journal.task_checkpoint.as_ref().unwrap()["boundary_context"]["verification_retry"]
                ["invalid_response_count"],
            expected_count
        );
        crate::finalize::finalize_ask_result(
            &state,
            &task,
            &json!({}),
            "fixture",
            "fixture context",
            None,
            "fixture",
            None,
            &[],
            None,
            Ok(reply),
        )
        .await
        .unwrap();
        let stored: String = state
            .core
            .db
            .get()
            .unwrap()
            .query_row(
                "SELECT result_json FROM tasks WHERE task_id=?1",
                [&task.task_id],
                |row| row.get(0),
            )
            .unwrap();
        let stored: Value = serde_json::from_str(&stored).unwrap();
        checkpoint = crate::task_lifecycle::task_checkpoint_from_result_json(&stored).unwrap();
        assert_eq!(
            checkpoint.boundary_context["verification_retry"]["invalid_response_count"],
            expected_count
        );
        assert_eq!(
            checkpoint.completed_side_effect_refs,
            vec!["completed-write", "respond:candidate"]
        );
        assert!(checkpoint.pending_action.is_none());
        if expected_count == 3 {
            let lifecycle = &stored["task_journal"]["summary"]["task_lifecycle"];
            assert_eq!(lifecycle["state"], "needs_user");
            assert!(lifecycle["next_check_after"].is_null());
            assert_eq!(
                lifecycle["reason_code"],
                "answer_verifier_response_retry_exhausted"
            );
            assert!(crate::repo::claim_due_paused_checkpoint_task_internal(
                &state,
                &task.task_id,
                &checkpoint.checkpoint_id,
                crate::now_ts_u64() as i64 + 86_400,
                30,
            )
            .unwrap()
            .is_none());
        } else {
            assert!(
                !crate::repo::is_task_claim_active(&state, &task.task_id, task.claim_attempt)
                    .unwrap()
            );
            let due = stored["task_journal"]["summary"]["task_lifecycle"]["next_check_after"]
                .as_i64()
                .unwrap();
            assert!(crate::repo::claim_due_paused_checkpoint_task_internal(
                &state,
                &task.task_id,
                &checkpoint.checkpoint_id,
                due - 1,
                30,
            )
            .unwrap()
            .is_none());
            let claimed = crate::repo::claim_due_paused_checkpoint_task_internal(
                &state,
                &task.task_id,
                &checkpoint.checkpoint_id,
                due,
                30,
            )
            .unwrap()
            .expect("due verification checkpoint must acquire a fresh worker claim");
            assert_eq!(claimed.claim_attempt, task.claim_attempt + 1);
            task.claim_attempt = claimed.claim_attempt;
            checkpoint = claimed.task_checkpoint;
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn invalid_verifier_response_recovers_after_checkpoint_without_replaying_tools() {
    format_retry_scenario(1, false).await;
}

#[tokio::test]
async fn repeated_invalid_verifier_responses_stop_automatic_resume_after_restart() {
    format_retry_scenario(2, false).await;
}

#[tokio::test]
async fn invalid_verifier_audit_recovers_without_rewriting_answer_or_replaying_tools() {
    format_retry_scenario(1, true).await;
}

#[tokio::test]
async fn repeated_invalid_verifier_audits_exhaust_the_same_persisted_retry_budget() {
    format_retry_scenario(2, true).await;
}

#[test]
fn admitted_children_inherit_parent_principal_for_strict_resume_authorization() {
    use crate::child_task_contract::{
        ChildTaskBudget, ChildTaskMergePolicy, ChildTaskPermissionProfile, ChildTaskSpec,
    };
    let mut state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    state.reload_ctx.config_path_for_reload = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs/config.toml")
        .display()
        .to_string();
    state.seed_test_auth_identity("child-owner", "admin");
    let identity = crate::resolve_auth_identity_by_key(&state, "child-owner")
        .unwrap()
        .unwrap();
    let (_, mut parent, _) = bound();
    parent.user_key = Some(identity.user_key.clone());
    state.core.db.get().unwrap().execute(
        "INSERT INTO tasks(task_id,user_id,chat_id,user_key,principal_id,channel,kind,payload_json,status,created_at,updated_at) VALUES (?1,1,2,?2,?3,'ui','ask',?4,'running','1','1')",
        rusqlite::params![parent.task_id, identity.user_key, identity.principal_id, parent.payload_json]).unwrap();
    let context = crate::repo::child_tasks::ChildTaskParentContext {
        parent_task_id: parent.task_id.clone(),
        user_id: 1,
        chat_id: 2,
        user_key: parent.user_key.clone(),
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        execution_policy_stamp: None,
        interactive_approval_available: true,
    };
    let spec = |id: &str| ChildTaskSpec {
        parent_task_id: parent.task_id.clone(),
        child_task_id: id.into(),
        role: "explorer".into(),
        scope: json!({"objective":"fixture"}),
        permission_profile: ChildTaskPermissionProfile::ReadOnly,
        required: true,
        budget: ChildTaskBudget::readonly_default(),
        result_contract: json!({"output_format":"machine_json"}),
        merge_policy: ChildTaskMergePolicy::StructuredFindings,
    };
    let batch = spec("principal-batch");
    crate::repo::child_tasks::enqueue_child_task_specs(&state, &context, &[batch], 1, 1, 2)
        .unwrap();
    let (inline, _) = crate::repo::child_tasks::start_inline_child_task(
        &state,
        &context,
        &spec("principal-inline"),
    )
    .unwrap();
    let mut queued = inline.clone();
    queued.task_id = "principal-batch".into();
    assert!(authorized(&state, &queued));
    assert!(authorized(&state, &inline));
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE tasks SET status='failed' WHERE task_id=?1",
            [&queued.task_id],
        )
        .unwrap();
    let retry = crate::repo::retry_child_task_with_revised_goal(
        &state,
        &parent.task_id,
        &queued.task_id,
        "fixture revised",
    )
    .unwrap()
    .unwrap();
    queued.task_id = retry.child_task_id;
    assert!(authorized(&state, &queued));
    // No payload owner, forged context, or another key may widen the persisted owner.
    let mut forged = context.clone();
    forged.user_key = Some("another-owner".into());
    assert!(crate::repo::child_tasks::enqueue_child_task_specs(
        &state,
        &forged,
        &[spec("principal-forged")],
        1,
        1,
        2
    )
    .is_err());
    let mut other = queued.clone();
    other.user_key = Some("another-owner".into());
    assert!(!authorized(&state, &other));
    state
        .core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE auth_keys SET enabled=0 WHERE user_key=?1",
            [&identity.user_key],
        )
        .unwrap();
    assert!(!authorized(&state, &queued));
    assert!(!authorized(&state, &inline));
}
