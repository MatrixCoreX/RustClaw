use super::{build_attempt_ledger_compact, build_attempt_ledger_snapshot};
use serde_json::Value;

fn ledger_value(ledger: &str) -> Value {
    serde_json::from_str(ledger).expect("attempt ledger should be valid JSON")
}

#[test]
fn attempt_ledger_checkpoint_keeps_all_records_while_prompt_view_is_explicitly_partial() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    for index in 0..25 {
        super::record_attempt(
            &mut loop_state,
            "fs_search",
            &format!("query=fixture-{index}"),
            crate::executor::StepExecutionStatus::Ok,
            &format!("result-{index}"),
            None,
            "completed",
        );
    }

    let snapshot = build_attempt_ledger_snapshot(&loop_state).expect("canonical ledger");
    assert_eq!(snapshot.as_array().map(Vec::len), Some(25));
    assert_eq!(snapshot[0]["attempt_id"], "a1");
    assert_eq!(snapshot[24]["attempt_id"], "a25");

    let prompt_view = ledger_value(&build_attempt_ledger_compact(&loop_state));
    assert_eq!(prompt_view["complete"], false);
    assert_eq!(prompt_view["original_count"], 25);
    assert_eq!(prompt_view["returned_count"], 10);
    assert_eq!(prompt_view["recent_attempts"][0]["attempt_id"], "a16");
    assert_eq!(
        prompt_view["canonical_location"],
        "task_checkpoint.attempt_ledger"
    );
}

#[test]
fn attempt_ledger_renders_failed_step_with_retry_hint() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "s1".to_string(),
            skill: "fs_search".to_string(),
            status: crate::executor::StepExecutionStatus::Error,
            output: None,
            error: Some("__RC_SKILL_ERROR__:{\"error_code\":\"not_found\"}".to_string()),
            started_at: 1,
            finished_at: 2,
        });
    let ledger = build_attempt_ledger_compact(&loop_state);
    assert!(ledger.contains("\"tool_or_skill\":\"fs_search\""));
    assert!(ledger.contains("\"error_code\":\"not_found\""));
    assert!(ledger.contains("\"retryable\":true"));
    assert!(ledger.contains("do_not_retry_same_target"));
    let value = ledger_value(&ledger);
    assert_eq!(
        value
            .pointer("/0/repair_signal/source")
            .and_then(serde_json::Value::as_str),
        Some("executor")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/owner_layer")
            .and_then(serde_json::Value::as_str),
        Some("execution_loop")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/status_code")
            .and_then(serde_json::Value::as_str),
        Some("not_found")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/repair_class")
            .and_then(serde_json::Value::as_str),
        Some("loop_bounded_recovery")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/next_recovery_kind")
            .and_then(serde_json::Value::as_str),
        Some("wait_background")
    );
    assert_eq!(
        value
            .pointer("/0/recovery_action")
            .and_then(serde_json::Value::as_str),
        Some("replan_changed_action_or_args")
    );
    assert!(value
        .pointer("/0/repair_signal/forbidden_repeat_fingerprint")
        .and_then(serde_json::Value::as_str)
        .is_some());
}

#[test]
fn attempt_ledger_prefers_recorded_args_summary() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    super::record_attempt(
        &mut loop_state,
        "run_cmd",
        "command=pwd cwd=/tmp",
        crate::executor::StepExecutionStatus::Ok,
        "/tmp",
        None,
        "completed",
    );
    let ledger = build_attempt_ledger_compact(&loop_state);
    assert!(ledger.contains("\"args_summary\":\"command=pwd cwd=/tmp\""));
    assert!(ledger.contains("\"retryable\":false"));
    assert!(!ledger.contains("not_recorded_in_step_result"));
}

#[test]
fn successful_recorded_attempt_keeps_observed_output_out_of_control_fields() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let structured_looking_log = crate::skills::structured_skill_error_from_parts(
        "background_job",
        "async_job_expired",
        "not_ready",
        None,
        Some(serde_json::json!({
            "error_code": "provider_retryable_response",
            "provider": "fixture-provider",
            "missing_evidence_fields": ["poll_result"]
        })),
    );
    super::record_attempt_with_retry_instruction(
        &mut loop_state,
        "fs_basic",
        "action=read_text_range mode=tail n=2",
        crate::executor::StepExecutionStatus::Ok,
        &structured_looking_log,
        Some("unclassified_error"),
        "step_completed_with_observation",
        Some("poll the provider again"),
    );

    let value = ledger_value(&build_attempt_ledger_compact(&loop_state));
    assert_eq!(
        value.pointer("/0/status").and_then(Value::as_str),
        Some("ok")
    );
    assert!(value.pointer("/0/error_code").is_some_and(Value::is_null));
    assert!(value.pointer("/0/error_code").is_some_and(Value::is_null));
    assert!(value.pointer("/0/exit_code").is_some_and(Value::is_null));
    assert_eq!(
        value
            .pointer("/0/missing_evidence")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    assert!(value
        .pointer("/0/verifier_reason_code")
        .is_some_and(Value::is_null));
    assert_eq!(
        value.pointer("/0/retryable").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        value.pointer("/0/recovery_action").and_then(Value::as_str),
        Some("none")
    );
    assert!(value
        .pointer("/0/retry_instruction")
        .is_some_and(Value::is_null));
    assert!(value
        .pointer("/0/contract_policy")
        .is_some_and(Value::is_null));
    assert!(value
        .pointer("/0/repair_signal")
        .is_some_and(Value::is_null));
}

#[test]
fn successful_fallback_attempt_keeps_observed_output_out_of_control_fields() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let structured_looking_log = crate::skills::structured_skill_error_from_parts(
        "background_job",
        "async_job_expired",
        "not_ready",
        None,
        Some(serde_json::json!({
            "error_code": "provider_retryable_response",
            "provider": "fixture-provider",
            "missing_evidence_fields": ["poll_result"]
        })),
    );
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "s1".to_string(),
            skill: "fs_basic".to_string(),
            status: crate::executor::StepExecutionStatus::Ok,
            output: Some(structured_looking_log),
            error: None,
            started_at: 1,
            finished_at: 2,
        });

    let value = ledger_value(&build_attempt_ledger_compact(&loop_state));
    assert!(value.pointer("/0/error_code").is_some_and(Value::is_null));
    assert!(value.pointer("/0/error_code").is_some_and(Value::is_null));
    assert!(value.pointer("/0/exit_code").is_some_and(Value::is_null));
    assert_eq!(
        value
            .pointer("/0/missing_evidence")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    assert!(value
        .pointer("/0/contract_policy")
        .is_some_and(Value::is_null));
    assert!(value
        .pointer("/0/repair_signal")
        .is_some_and(Value::is_null));
}

#[test]
fn attempt_ledger_records_verifier_retry_instruction() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    super::record_attempt_with_retry_instruction(
        &mut loop_state,
        "answer_verifier",
        "missing_evidence_fields=content_excerpt",
        crate::executor::StepExecutionStatus::Error,
        "only returned step status",
        Some("answer_incomplete"),
        "answer lacks project article content",
        Some("Read README.md and Cargo.toml, then synthesize the requested article."),
    );
    let ledger = build_attempt_ledger_compact(&loop_state);
    assert!(ledger.contains("\"tool_or_skill\":\"answer_verifier\""));
    assert!(ledger.contains("\"retry_instruction\""));
    assert!(ledger.contains("Read README.md and Cargo.toml"));
    let value = ledger_value(&ledger);
    assert_eq!(
        value
            .pointer("/0/action_ref")
            .and_then(serde_json::Value::as_str),
        Some("answer_verifier")
    );
    assert_eq!(
        value
            .pointer("/0/missing_evidence/0")
            .and_then(serde_json::Value::as_str),
        Some("content_excerpt")
    );
    assert_eq!(
        value
            .pointer("/0/verifier_reason_code")
            .and_then(serde_json::Value::as_str),
        Some("answer_incomplete")
    );
    assert_eq!(
        value
            .pointer("/0/retry_allowed")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        value
            .pointer("/0/recovery_action")
            .and_then(serde_json::Value::as_str),
        Some("collect_missing_evidence")
    );
    let args_fingerprint = value
        .pointer("/0/args_fingerprint")
        .and_then(serde_json::Value::as_str)
        .expect("args fingerprint");
    assert_eq!(args_fingerprint.len(), 16);
    assert!(args_fingerprint.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert!(value
        .pointer("/0/forbidden_repeat_signature")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| value.starts_with("answer_verifier:")));
    assert_eq!(
        value
            .pointer("/0/repair_signal/source")
            .and_then(serde_json::Value::as_str),
        Some("answer_verifier")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/owner_layer")
            .and_then(serde_json::Value::as_str),
        Some("answer_verifier")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/missing_fields/0")
            .and_then(serde_json::Value::as_str),
        Some("content_excerpt")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/retryable")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/repair_class")
            .and_then(serde_json::Value::as_str),
        Some("loop_bounded_recovery")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/next_recovery_kind")
            .and_then(serde_json::Value::as_str),
        Some("synthesize_answer")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/missing_evidence/0")
            .and_then(serde_json::Value::as_str),
        Some("content_excerpt")
    );
}

#[test]
fn attempt_ledger_marks_policy_block_non_retryable() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    super::record_attempt(
        &mut loop_state,
        "db_basic",
        "sql=DROP TABLE users",
        crate::executor::StepExecutionStatus::Error,
        "",
        Some("unsafe_sql"),
        "unsafe SQL requires refusal or confirmation",
    );
    let ledger = build_attempt_ledger_compact(&loop_state);
    assert!(ledger.contains("\"error_code\":\"unsafe_sql\""));
    assert!(ledger.contains("\"retryable\":false"));
}

#[test]
fn attempt_ledger_marks_contract_rejections_non_retryable() {
    for (kind, hint) in [
        (
            "contract_action_rejected",
            "do_not_repeat_rejected_action; choose_contract_allowed_action_or_replan",
        ),
        (
            "contract_arg_rejected",
            "do_not_repeat_missing_target_binding; bind_target_or_ask_for_clarification",
        ),
    ] {
        let mut loop_state = crate::agent_engine::LoopState::new();
        super::record_attempt(
            &mut loop_state,
            "fs_basic",
            "action=read_text_range",
            crate::executor::StepExecutionStatus::Error,
            "",
            Some(kind),
            "contract preflight rejected the action",
        );
        let ledger = build_attempt_ledger_compact(&loop_state);
        assert!(ledger.contains(&format!("\"error_code\":\"{kind}\"")));
        assert!(ledger.contains("\"retryable\":false"));
        assert!(ledger.contains(hint));
    }
}

#[test]
fn attempt_ledger_exposes_contract_policy_decision_for_repair_prompt() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let err = crate::skills::structured_skill_error_from_parts(
        "run_cmd",
        "contract_action_rejected",
        "action `run_cmd` is rejected by contract `generic_path_content`",
        None,
        Some(serde_json::json!({
            "decision": "rejected_forbidden",
            "policy_decision": "deny",
            "action": "run_cmd",
            "original_action_ref": "run_cmd",
            "replacement_action_ref": "fs_basic.list_dir",
            "contract_match": "generic_path_content",
            "preferred_actions": ["fs_basic.list_dir"],
            "required_evidence": ["candidates"],
            "final_answer_shape": "exact_list",
            "permission_decision": {
                "allowed": false,
                "denied_by_policy": true,
                "owner_layer": "skill_execution_preflight"
            },
        })),
    );
    loop_state
        .executed_step_results
        .push(crate::executor::StepExecutionResult {
            step_id: "s1".to_string(),
            skill: "run_cmd".to_string(),
            status: crate::executor::StepExecutionStatus::Error,
            output: None,
            error: Some(err),
            started_at: 1,
            finished_at: 2,
        });

    let ledger = build_attempt_ledger_compact(&loop_state);

    assert!(ledger.contains("\"contract_policy\""));
    assert!(ledger.contains("\"decision\":\"rejected_forbidden\""));
    assert!(ledger.contains("\"policy_decision\":\"deny\""));
    assert!(ledger.contains("\"preferred_actions\""));
    assert!(ledger.contains("fs_basic.list_dir"));
    let value = ledger_value(&ledger);
    assert_eq!(
        value
            .pointer("/0/error_code")
            .and_then(serde_json::Value::as_str),
        Some("contract_action_rejected")
    );
    assert_eq!(
        value
            .pointer("/0/missing_evidence/0")
            .and_then(serde_json::Value::as_str),
        Some("candidates")
    );
    assert_eq!(
        value
            .pointer("/0/retry_allowed")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        value
            .pointer("/0/recovery_action")
            .and_then(serde_json::Value::as_str),
        Some("choose_contract_allowed_action")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/failure_attribution")
            .and_then(serde_json::Value::as_str),
        Some("contract_gap")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/repair_class")
            .and_then(serde_json::Value::as_str),
        Some("permission_contract_repair")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/next_recovery_kind")
            .and_then(serde_json::Value::as_str),
        Some("needs_user")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/failed_action_ref")
            .and_then(serde_json::Value::as_str),
        Some("run_cmd")
    );
    assert_eq!(
        value
            .pointer(
                "/0/repair_signal/repair_envelope/contract_failure_policy/replacement_action_ref"
            )
            .and_then(serde_json::Value::as_str),
        Some("fs_basic.list_dir")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/permission_decision/denied_by_policy")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/missing_fields/0")
            .and_then(serde_json::Value::as_str),
        Some("candidates")
    );
}

#[test]
fn attempt_ledger_exposes_structured_error_code_and_exit_code() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let err = crate::skills::structured_skill_error_from_parts(
        "run_cmd",
        "command_failed",
        "command failed",
        None,
        Some(serde_json::json!({
            "error_code": "exit_status",
            "exit_code": 127,
            "missing_evidence_fields": ["command_output"]
        })),
    );
    super::record_attempt(
        &mut loop_state,
        "run_cmd",
        "command=missing-bin",
        crate::executor::StepExecutionStatus::Error,
        "",
        None,
        &err,
    );

    let ledger = build_attempt_ledger_compact(&loop_state);
    let value = ledger_value(&ledger);

    assert_eq!(
        value
            .pointer("/0/error_code")
            .and_then(serde_json::Value::as_str),
        Some("command_failed")
    );
    assert_eq!(
        value
            .pointer("/0/exit_code")
            .and_then(serde_json::Value::as_i64),
        Some(127)
    );
    assert_eq!(
        value
            .pointer("/0/missing_evidence/0")
            .and_then(serde_json::Value::as_str),
        Some("command_output")
    );
    assert_eq!(
        value
            .pointer("/0/recovery_action")
            .and_then(serde_json::Value::as_str),
        Some("collect_missing_evidence")
    );
}

#[test]
fn attempt_ledger_preserves_host_machine_error_envelope_code() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let err = serde_json::json!({
        "error_code": "resource_admission_unavailable",
        "extra": {
            "error_code": "resource_admission_unavailable",
            "message_key": "clawd.execution.resource_admission_unavailable",
            "retryable": true,
            "wait_reason": "memory_unavailable"
        },
        "reason_code": "structured_skill_error"
    })
    .to_string();
    super::record_attempt(
        &mut loop_state,
        "filesystem.read_text_range",
        "action=read_range",
        crate::executor::StepExecutionStatus::Error,
        "",
        None,
        &err,
    );

    let value = ledger_value(&build_attempt_ledger_compact(&loop_state));
    assert_eq!(
        value.pointer("/0/error_code").and_then(Value::as_str),
        Some("resource_admission_unavailable")
    );
    assert_eq!(
        value.pointer("/0/retryable").and_then(Value::as_bool),
        Some(true)
    );
}

#[test]
fn attempt_ledger_exposes_provider_status_in_repair_envelope() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let err = crate::skills::structured_skill_error_from_parts(
        "image_generate",
        "provider_retryable_response",
        "provider retryable response",
        None,
        Some(serde_json::json!({
            "provider": "minimax",
            "provider_error_class": "rate_limited",
            "external_provider_blocked": true,
            "retry_after_seconds": 60
        })),
    );
    super::record_attempt(
        &mut loop_state,
        "image_generate",
        "action=generate",
        crate::executor::StepExecutionStatus::Error,
        "",
        None,
        &err,
    );

    let ledger = build_attempt_ledger_compact(&loop_state);
    let value = ledger_value(&ledger);

    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/repair_class")
            .and_then(serde_json::Value::as_str),
        Some("loop_bounded_recovery")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/next_recovery_kind")
            .and_then(serde_json::Value::as_str),
        Some("wait_background")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/provider_status/provider")
            .and_then(serde_json::Value::as_str),
        Some("minimax")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/provider_status/status_code")
            .and_then(serde_json::Value::as_str),
        Some("rate_limited")
    );
    assert_eq!(
        value
            .pointer("/0/repair_signal/repair_envelope/provider_status/retry_after_seconds")
            .and_then(serde_json::Value::as_i64),
        Some(60)
    );
    assert_eq!(
        value
            .pointer("/0/recovery_action")
            .and_then(serde_json::Value::as_str),
        Some("wait_background")
    );
}

#[test]
fn attempt_ledger_exposes_provider_unsupported_machine_fields() {
    let mut loop_state = crate::agent_engine::LoopState::new();
    let err = crate::skills::structured_skill_error_from_parts(
        "video_generate",
        "provider_unsupported",
        "provider_unsupported",
        None,
        Some(serde_json::json!({
            "provider_supported": false,
            "unsupported_reason": "video_generation_not_supported",
            "message_key": "clawd.provider.video_generation_not_supported"
        })),
    );
    super::record_attempt(
        &mut loop_state,
        "video_generate",
        "action=generate",
        crate::executor::StepExecutionStatus::Error,
        "",
        None,
        &err,
    );

    let ledger = build_attempt_ledger_compact(&loop_state);
    let value = ledger_value(&ledger);
    let provider_status = value
        .pointer("/0/repair_signal/repair_envelope/provider_status")
        .expect("provider_status");
    assert_eq!(provider_status["provider_supported"], false);
    assert_eq!(
        provider_status["unsupported_reason"],
        "video_generation_not_supported"
    );
    assert_eq!(
        provider_status["message_key"],
        "clawd.provider.video_generation_not_supported"
    );
}

#[test]
fn attempt_ledger_marks_terminal_failures_non_retryable() {
    for kind in [
        "confirmed_not_found",
        "invalid_credentials",
        "credential_missing",
        "auth_failed",
        "missing_input",
    ] {
        let mut loop_state = crate::agent_engine::LoopState::new();
        super::record_attempt(
            &mut loop_state,
            "tool",
            "target=x",
            crate::executor::StepExecutionStatus::Error,
            "",
            Some(kind),
            "terminal failure",
        );
        let ledger = build_attempt_ledger_compact(&loop_state);
        assert!(ledger.contains(&format!("\"error_code\":\"{kind}\"")));
        assert!(ledger.contains("\"retryable\":false"));
        let value = ledger_value(&ledger);
        let expected = match kind {
            "invalid_credentials" | "credential_missing" | "auth_failed" => "external_blocker",
            "missing_input" => "needs_user",
            _ => "terminal_failure",
        };
        assert_eq!(
            value
                .pointer("/0/recovery_action")
                .and_then(serde_json::Value::as_str),
            Some(expected)
        );
    }
}

#[test]
fn compact_prompt_ledger_keeps_canonical_values_and_literal_bytes() {
    let mut state = crate::agent_engine::LoopState::new();
    super::record_attempt(
        &mut state,
        "fixture.read",
        "path=fixture.txt",
        crate::executor::StepExecutionStatus::Ok,
        "first\nsecond\tvalue\n",
        None,
        "completed",
    );
    let canonical = build_attempt_ledger_snapshot(&state).unwrap();
    let prompt = build_attempt_ledger_compact(&state);
    assert_eq!(ledger_value(&prompt), canonical);
    assert!(prompt.len() < serde_json::to_string_pretty(&canonical).unwrap().len());
}

#[test]
fn parallel_attempts_and_legacy_collisions_survive_repeated_checkpoint_restore() {
    let baseline = crate::agent_engine::LoopState::new();
    let mut merged = baseline.clone();
    for step in ["step_1", "step_2", "step_3"] {
        let mut child = baseline.clone();
        super::record_attempt(
            &mut child,
            "read",
            "same args",
            crate::executor::StepExecutionStatus::Ok,
            step,
            None,
            "completed",
        );
        child.attempt_ledger_entries[0].execution_step_id = Some(step.into());
        super::merge_parallel_attempts(&mut merged, &baseline, child.attempt_ledger_entries);
    }
    let mut snapshot = build_attempt_ledger_snapshot(&merged).unwrap();
    for i in 0usize..3 {
        assert_eq!(snapshot[i]["attempt_id"], format!("a{}", i + 1));
    }
    snapshot[1]["attempt_id"] = Value::from("a1");
    snapshot[2]["attempt_id"] = Value::from("a4");
    let mut restored = baseline.clone();
    for _ in 0..2 {
        super::restore_attempt_ledger_snapshot(&mut restored, &snapshot);
    }
    super::record_attempt(
        &mut restored,
        "read",
        "last",
        crate::executor::StepExecutionStatus::Ok,
        "final",
        None,
        "completed",
    );
    let entries = &restored.attempt_ledger_entries;
    assert_eq!(
        entries
            .iter()
            .map(|e| e.attempt_id.as_str())
            .collect::<Vec<_>>(),
        ["a1", "a5", "a4", "a6"]
    );
    assert_eq!(entries[1].execution_step_id.as_deref(), Some("step_2"));
    assert_eq!(entries[1].observed_output, "step_2");
}
